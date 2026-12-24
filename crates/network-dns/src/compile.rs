//! Pure compilation of a controller-authored core `Policy` into the one DNS
//! `Config` the worker already knows how to bundle and serve.
//!
//! Nothing here performs I/O, talks to a controller or claims enforcement. The
//! source policy is reused, never re-modelled: transport, local zones,
//! upstreams, deny mode and the weak source-IP device map come from the local
//! config, while revision, publication time, baseline, profiles, timezone,
//! staleness and event retention come from the controller policy. A candidate
//! is rejected unless `Config::policy_at` reproduces the WHOLE source policy —
//! consistency is never weakened to allow a merely similar rule set.

use std::fmt;

use vantyr_network_policy::{Effect, Exception, ExceptionScope, Policy, Rule, RuleMatcher};

use crate::config::{Config, ExceptionScopeSpec, ExceptionSpec, MatchSpec, RuleSpec, ScheduleSpec};

/// Why a controller policy cannot be enforced by this DNS worker. These are
/// capability limits, not transport failures.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CompileError {
    Unsupported(String),
    Invalid(String),
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(detail) => {
                write!(f, "DNS cannot enforce controller policy: {detail}")
            }
            Self::Invalid(detail) => write!(f, "compiled DNS config is invalid: {detail}"),
        }
    }
}

impl std::error::Error for CompileError {}

fn unsupported(detail: impl Into<String>) -> CompileError {
    CompileError::Unsupported(detail.into())
}

pub(crate) fn rule_spec(rule: &Rule) -> Result<RuleSpec, CompileError> {
    let matcher = match &rule.matcher {
        RuleMatcher::DomainSuffix(value) => MatchSpec::Suffix {
            value: value.clone(),
        },
        RuleMatcher::HostExact(value) => MatchSpec::Exact {
            value: value.clone(),
        },
        RuleMatcher::Any => MatchSpec::Any,
        // HTTP path rules are not evaluated by DNS, but they are carried
        // byte-for-byte so the whole controller policy survives compilation.
        // The shared matcher owns the HTTP-only action guard and the
        // segment-boundary semantics; nothing is reinterpreted here.
        RuleMatcher::HttpPathExact { host, path } => MatchSpec::HttpPathExact {
            host: host.clone(),
            path: path.clone(),
        },
        RuleMatcher::HttpPathPrefix { host, path } => MatchSpec::HttpPathPrefix {
            host: host.clone(),
            path: path.clone(),
        },
        // There is no verified classifier in this worker. Never drop or
        // reinterpret a category: refuse the whole policy instead.
        RuleMatcher::Category(_) => {
            return Err(unsupported("category matchers are not supported"));
        }
    };
    let schedule = rule.schedule.as_ref().map(|schedule| ScheduleSpec {
        weekdays: schedule.weekdays.clone(),
        start_minute: schedule.start_minute,
        end_minute: schedule.end_minute,
        timezone: schedule.timezone.clone(),
    });
    Ok(RuleSpec {
        id: Some(rule.id.clone()),
        effect: rule.effect,
        matcher,
        reason: Some(rule.reason.clone()),
        schedule,
    })
}

/// Carry one shared exception losslessly. The approver is persisted, never
/// invented from this worker's device inventory; the shared evaluator still
/// requires a verified person before a person-scoped exception can match.
pub(crate) fn exception_spec(exception: &Exception) -> Result<ExceptionSpec, CompileError> {
    let scope = match &exception.scope {
        ExceptionScope::Device(device_id) => ExceptionScopeSpec::Device {
            device_id: device_id.to_string(),
        },
        ExceptionScope::Person(person_id) => ExceptionScopeSpec::Person {
            person_id: person_id.to_string(),
        },
        ExceptionScope::DeviceAction { device_id, action } => ExceptionScopeSpec::DeviceAction {
            device_id: device_id.to_string(),
            action: *action,
        },
    };
    Ok(ExceptionSpec {
        id: exception.id.clone(),
        approver: exception.approver.to_string(),
        approved_at: exception.approved_at,
        scope,
        rules: exception
            .rules
            .iter()
            .map(rule_spec)
            .collect::<Result<Vec<_>, _>>()?,
        expires_at: exception.expires_at,
        revoked_at: exception.revoked_at,
    })
}

/// Compile the controller policy onto the worker's local transport config.
/// The local config is never allowed to override policy content: it only
/// supplies listener, upstreams, local zones, deny mode and device/IP mapping.
pub fn compile(base: &Config, policy: &Policy) -> Result<Config, CompileError> {
    // DNS sees only a source IP, so the shared evaluator can never activate a
    // person rule here. That is a decision-time fact, not a publication
    // boundary: the rules and authorized exceptions are carried losslessly and
    // the maintained evaluator keeps their baseline/exception/person
    // precedence for workers that do have verified sessions.
    policy
        .validate_device_profile_assignments()
        .map_err(unsupported)?;
    if policy.default_effect != Effect::Deny {
        return Err(unsupported("the household default effect must be deny"));
    }
    if policy
        .baseline
        .iter()
        .any(|rule| rule.effect != Effect::Deny)
    {
        return Err(unsupported(
            "the safety baseline may only contain deny rules",
        ));
    }

    // The old local-template membership check only applies when there are no
    // managed assignments. With assignments the shared evaluator's device
    // layer selects the profile from the map or the declared fallback, so a
    // legacy `default_profile` string is not a selection input. Profile name
    // syntax, device UUID uniqueness and every assignment reference are still
    // validated by `candidate.validate()` below.
    if policy.device_profile_assignments.is_none() {
        if !policy
            .device_profiles
            .contains_key(&base.default_device_profile)
        {
            return Err(unsupported(format!(
                "default profile '{}' is absent from the controller policy",
                base.default_device_profile
            )));
        }
        for device in &base.devices {
            if !policy.device_profiles.contains_key(&device.default_profile) {
                return Err(unsupported(format!(
                    "device '{}' uses profile '{}' which is absent from the controller policy",
                    device.id, device.default_profile
                )));
            }
        }
    }

    // Review every carried rule through the existing thin spec conversions so
    // an unsupported shape (notably a category matcher) is refused with an
    // Unsupported error. The converted specs are only used for this review:
    // the whole typed Policy is carried below, never re-modelled projections.
    for rule in &policy.baseline {
        rule_spec(rule)?;
    }
    for rules in policy.device_profiles.values() {
        for rule in rules {
            rule_spec(rule)?;
        }
    }
    for rules in policy.person_rules.values() {
        for rule in rules {
            rule_spec(rule)?;
        }
    }
    for exception in &policy.exceptions {
        exception_spec(exception)?;
    }

    let candidate = Config {
        device_dns: base.device_dns.clone(),
        client_access: base.client_access.clone(),
        household_id: policy.household_id.to_string(),
        policy_revision: policy.revision,
        policy_published_at: Some(policy.published_at),
        // The reviewed shared policy is the sole policy source. It is carried
        // verbatim so ids, schedules, reasons, person rules, exceptions and the
        // assignment map keep the exact bytes the controller published, as
        // does its original publication time (and therefore its digest).
        published_policy: Some(policy.clone()),
        timezone: policy.timezone.clone(),
        stale_after_secs: policy.stale_after_secs,
        event_retention_secs: Some(policy.event_retention_secs),
        // Preserved from the local, explicitly configured worker config.
        bind: base.bind.clone(),
        // Operator-local explicit self endpoints are transport/destination
        // settings too: a controller pull must never drop the denylist.
        additional_self_endpoints: base.additional_self_endpoints.clone(),
        // The encrypted listeners are transport identity owned by the operator,
        // never something a controller policy pull may add, drop or rewrite.
        dot_listener: base.dot_listener.clone(),
        doh_listener: base.doh_listener.clone(),
        h3_listener: base.h3_listener.clone(),
        doq_listener: base.doq_listener.clone(),
        // The fixed block page is operator-local transport config. A controller
        // pull may not add, drop, move or re-permission it, and may not couple
        // it to the controller's deny mode.
        sinkhole_page_listener: base.sinkhole_page_listener.clone(),
        deny: base.deny.clone(),
        upstreams: base.upstreams.clone(),
        encrypted_upstreams: base.encrypted_upstreams.clone(),
        // Per-suffix upstream routes are operator-local transport settings. A
        // controller pull must never drop or replace them. Their optional
        // fallbacks are the same operator-local transport setting.
        upstream_routes: base.upstream_routes.clone(),
        upstream_fallback: base.upstream_fallback.clone(),
        local_zones: base.local_zones.clone(),
        // Exact answer overrides are local operator settings. A controller
        // pull must never silently drop or replace them.
        rewrites: base.rewrites.clone(),
        // Global SafeSearch defaults and device overrides are operator settings.
        // A controller pull must preserve both (devices are cloned below).
        safe_search: base.safe_search.clone(),
        default_device_profile: base.default_device_profile.clone(),
        devices: base.devices.clone(),
        // Legacy projections stay empty so the carried policy is unambiguous
        // and serialisation never duplicates the full rule set.
        device_profile_assignments: None,
        person_rules: std::collections::BTreeMap::new(),
        exceptions: Vec::new(),
        // Current local filtering settings travel with every other local
        // field. A controller pull must never revert a local filter change.
        filter: base.filter.clone(),
        // Same for bounded cache/shaping settings: controller policy never
        // silently rewrites operator-local cache controls.
        cache: base.cache.clone(),
        upstream_selection: base.upstream_selection,
        private_reverse: base.private_reverse.clone(),
        // Admission is an operator-local, restart-fixed listener setting. A
        // controller pull must preserve it exactly so buckets are never reset.
        admission: base.admission.clone(),
        baseline: Vec::new(),
        profiles: std::collections::BTreeMap::new(),
    };
    candidate
        .validate()
        .map_err(|error| CompileError::Invalid(error.to_string()))?;

    // The bundle validator requires this equality. Do the check here too so a
    // mismatch is reported as an unsupported policy before anything is built
    // or persisted, and so no future config shortcut can quietly drop fields.
    if candidate.policy_at(policy.published_at) != *policy {
        return Err(unsupported(
            "compiled config does not reproduce the controller policy exactly",
        ));
    }
    Ok(candidate)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use std::collections::BTreeMap;
    use uuid::Uuid;

    const HOUSEHOLD: &str = "11111111-2222-3333-4444-555555555555";
    const DEVICE: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";

    fn base() -> Config {
        Config::parse(
            format!(
                r#"{{
                  "household_id": "{HOUSEHOLD}",
                  "policy_revision": 1,
                  "bind": {{ "address": "127.0.0.1", "port": 0 }},
                  "deny": {{ "mode": "refused" }},
                  "upstreams": ["127.0.0.1:5353"],
                  "local_zones": {{ "lab.example.": [] }},
                  "rewrites": [{{ "type": "a", "name": "override.example.", "ttl": 45, "addr": "192.0.2.40" }}],
                  "profiles": {{ "adult": [] }},
                  "default_device_profile": "adult",
                  "devices": [{{
                    "id": "{DEVICE}",
                    "default_profile": "adult",
                    "source_ips": ["127.0.0.2"]
                  }}]
                }}"#
            )
            .as_bytes(),
        )
        .unwrap()
    }

    fn sample_policy() -> Policy {
        let now = Utc.timestamp_opt(1_700_000_000, 0).unwrap();
        let mut profiles = BTreeMap::new();
        profiles.insert(
            "adult".to_owned(),
            vec![
                Rule {
                    id: "allow-example".into(),
                    effect: Effect::Allow,
                    matcher: RuleMatcher::DomainSuffix("example".into()),
                    schedule: Some(vantyr_network_policy::Schedule {
                        weekdays: vec![0, 6],
                        start_minute: 540,
                        end_minute: 1020,
                        timezone: "Australia/Sydney".into(),
                    }),
                    reason: "weekday access".into(),
                },
                Rule {
                    id: "deny-everything".into(),
                    effect: Effect::Deny,
                    matcher: RuleMatcher::Any,
                    schedule: None,
                    reason: String::new(),
                },
            ],
        );
        Policy {
            household_id: Uuid::parse_str(HOUSEHOLD).unwrap(),
            revision: 4,
            baseline: vec![Rule {
                id: "safety".into(),
                effect: Effect::Deny,
                matcher: RuleMatcher::HostExact("bad.example".into()),
                schedule: None,
                reason: "safety baseline".into(),
            }],
            device_profiles: profiles,
            person_rules: BTreeMap::new(),
            exceptions: Vec::new(),
            device_profile_assignments: None,
            default_effect: Effect::Deny,
            timezone: "Australia/Sydney".into(),
            stale_after_secs: 3600,
            event_retention_secs: 86_400,
            published_at: now,
        }
    }

    /// Everything except the policy's own fields is an operator setting. The
    /// whole serialized config is compared, so a field that `compile` forgets
    /// to carry fails here as soon as the fixture below sets it.
    #[test]
    fn compile_keeps_every_operator_setting_of_the_local_config() {
        let bind = |port: u16| serde_json::json!({"address": "127.0.0.1", "port": port});
        let https = |enabled: bool, port: u16| {
            serde_json::json!({
                "enabled": enabled,
                "bind": bind(port),
                "hostname": "dns.example.test",
                "path": "/dns-query",
                "cert_path": "/tmp/vantyr-doh-test.pem",
                "key_path": "/tmp/vantyr-doh-test.key"
            })
        };
        let tls = |port: u16| {
            serde_json::json!({
                "enabled": true,
                "bind": bind(port),
                "cert_path": "/tmp/vantyr-tls-test.pem",
                "key_path": "/tmp/vantyr-tls-test.key"
            })
        };
        let mut value = serde_json::to_value(base()).unwrap();
        for (key, setting) in [
            (
                "additional_self_endpoints",
                serde_json::json!(["10.77.0.53:53"]),
            ),
            (
                "admission",
                serde_json::json!({
                    "enabled": true, "queries_per_second": 7, "burst": 9,
                    "whitelist": ["127.0.0.9/32"], "any_guard": true
                }),
            ),
            (
                "cache",
                serde_json::json!({"max_entries": 17, "bogus_nxdomain_ips": ["192.0.2.77/24"]}),
            ),
            (
                "client_access",
                serde_json::json!({"blocked_clients": ["192.0.2.9"]}),
            ),
            (
                "device_dns",
                serde_json::json!({DEVICE: {
                    "client_addresses": ["127.0.0.2"], "upstream_settings": null,
                    "filtering_enabled": false, "log_queries": false, "safe_search": null
                }}),
            ),
            ("dot_listener", tls(15_354)),
            ("doq_listener", tls(15_355)),
            ("doh_listener", https(true, 15_356)),
            ("h3_listener", https(false, 15_357)),
            (
                "sinkhole_page_listener",
                serde_json::json!({"enabled": true, "bind": bind(15_358)}),
            ),
            (
                "filter",
                serde_json::json!({"inline_rules": {"custom": "||ads.example^"}}),
            ),
            (
                "private_reverse",
                serde_json::json!({
                    "target": {"mode": "plain", "upstreams": ["127.0.0.1:5401"]},
                    "zones": {"10.in-addr.arpa.": {"mode": "empty"}}
                }),
            ),
            (
                "safe_search",
                serde_json::json!({"enabled": true, "google": true}),
            ),
            (
                "upstream_fallback",
                serde_json::json!({"mode": "plain", "upstreams": ["127.0.0.1:5403"]}),
            ),
            (
                "upstream_routes",
                serde_json::json!([{
                    "suffix": "priv.example.",
                    "target": {"mode": "plain", "upstreams": ["127.0.0.1:5404"]},
                    "fallback": {"mode": "plain", "upstreams": ["127.0.0.1:5405"]}
                }]),
            ),
            (
                "upstream_selection",
                serde_json::json!({"strategy": "round_robin", "concurrency": 1}),
            ),
        ] {
            value[key] = setting;
        }
        value["devices"][0]["source_ranges"] = serde_json::json!(["127.0.0.0/24"]);
        value["devices"][0]["safe_search"] =
            serde_json::json!({"enabled": true, "bing": true, "youtube": "strict"});

        let mut encrypted = value.clone();
        encrypted["upstreams"] = serde_json::json!([]);
        encrypted["upstream_fallback"] = serde_json::Value::Null;
        encrypted["encrypted_upstreams"] = serde_json::json!([{
            "scheme": "dot", "bootstrap": "127.0.0.1", "port": 853,
            "server_name": "dns.example.test"
        }]);

        for local in [value, encrypted] {
            let base = Config::parse(&serde_json::to_vec(&local).unwrap()).unwrap();
            let compiled = compile(&base, &sample_policy()).unwrap();
            let operator_settings = |config: &Config| {
                let mut value = serde_json::to_value(config).unwrap();
                for policy_field in [
                    "baseline",
                    "event_retention_secs",
                    "policy_published_at",
                    "policy_revision",
                    "profiles",
                    "published_policy",
                    "stale_after_secs",
                    "timezone",
                ] {
                    value.as_object_mut().unwrap().remove(policy_field);
                }
                value
            };
            assert_eq!(operator_settings(&compiled), operator_settings(&base));
        }
    }

    #[test]
    fn category_rules_are_rejected_not_ignored() {
        let base = base();
        let mut policy = sample_policy();
        if let Some(rules) = policy.device_profiles.get_mut("adult") {
            rules[0].matcher = RuleMatcher::Category("social".into());
        }
        assert!(matches!(
            compile(&base, &policy),
            Err(CompileError::Unsupported(_))
        ));
    }

    #[test]
    fn managed_assignments_bypass_only_the_legacy_membership_check() {
        let mut base = base();
        base.profiles.insert("restricted".to_owned(), Vec::new());
        base.default_device_profile = "absent-locally".into();
        base.devices[0].default_profile = "also-absent".into();
        assert!(
            base.validate().is_err(),
            "control: legacy membership still checked"
        );
        base.device_profile_assignments = Some(vantyr_network_policy::DeviceProfileAssignments {
            by_device: BTreeMap::from([(Uuid::parse_str(DEVICE).unwrap(), "adult".into())]),
            fallback_profile: "restricted".into(),
        });
        base.validate().unwrap();
        // Syntax is still enforced: an empty mapped profile name is invalid
        // even though the membership check is bypassed.
        let mut bad = base.clone();
        let mut assignments = bad.device_profile_assignments.clone().unwrap();
        assignments
            .by_device
            .insert(Uuid::parse_str(DEVICE).unwrap(), String::new());
        bad.device_profile_assignments = Some(assignments);
        assert!(bad.validate().is_err());
    }

    #[test]
    fn missing_local_profiles_are_unsupported_and_default_stays_deny() {
        let mut base = base();
        let mut policy = sample_policy();
        policy.device_profiles.remove("adult");
        assert!(matches!(
            compile(&base, &policy),
            Err(CompileError::Unsupported(_))
        ));

        let mut policy = sample_policy();
        policy.default_effect = Effect::Allow;
        assert!(matches!(
            compile(&base, &policy),
            Err(CompileError::Unsupported(_))
        ));

        base.default_device_profile = "missing".into();
        assert!(base.validate().is_err());
    }
}
