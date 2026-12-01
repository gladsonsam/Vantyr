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

    #[test]
    fn compiled_config_reproduces_the_whole_core_policy_and_keeps_local_transport() {
        let base = base();
        let policy = sample_policy();
        let compiled = compile(&base, &policy).unwrap();
        assert_eq!(compiled.policy_at(policy.published_at), policy);
        assert_eq!(compiled.bind.address, base.bind.address);
        assert_eq!(compiled.deny, base.deny);
        assert_eq!(compiled.upstreams, base.upstreams);
        assert_eq!(compiled.upstream_routes, base.upstream_routes);
        assert_eq!(compiled.local_zones, base.local_zones);
        assert_eq!(compiled.rewrites, base.rewrites);
        assert_eq!(compiled.devices, base.devices);
        assert_eq!(compiled.event_retention_secs, Some(86_400));
    }

    #[test]
    fn controller_pull_preserves_explicit_upstream_routes() {
        let mut base = base();
        base.upstream_routes = vec![crate::config::RouteSpec {
            suffix: "priv.example.".into(),
            target: crate::config::RouteTarget::Plain {
                upstreams: vec!["127.0.0.1:5401".into()],
            },
            fallback: Some(crate::config::RouteTarget::Plain {
                upstreams: vec!["127.0.0.1:5402".into()],
            }),
        }];
        base.upstream_fallback = Some(crate::config::RouteTarget::Plain {
            upstreams: vec!["127.0.0.1:5403".into()],
        });
        let compiled = compile(&base, &sample_policy()).unwrap();
        assert_eq!(compiled.upstream_routes, base.upstream_routes);
        assert_eq!(compiled.upstream_fallback, base.upstream_fallback);
        assert!(!compiled.upstream_routes[0].target.is_default());
    }

    #[test]
    fn controller_pull_preserves_the_global_safe_search_opt_in() {
        let mut base = base();
        base.safe_search = crate::config::SafeSearchConfig {
            enabled: true,
            google: true,
            bing: false,
            youtube: crate::config::YouTubeSafeSearch::Off,
        };
        let compiled = compile(&base, &sample_policy()).unwrap();
        assert_eq!(compiled.safe_search, base.safe_search);
    }

    #[test]
    fn controller_pull_preserves_operator_local_device_safe_search_overrides() {
        let mut base = base();
        base.devices[0].safe_search = Some(crate::config::SafeSearchConfig {
            enabled: true,
            google: false,
            bing: true,
            youtube: crate::config::YouTubeSafeSearch::Strict,
        });
        let compiled = compile(&base, &sample_policy()).unwrap();
        assert_eq!(compiled.devices, base.devices);
        assert_eq!(compiled.devices[0].safe_search, base.devices[0].safe_search);
    }

    #[test]
    fn compiled_config_preserves_operator_dot_listener_transport() {
        let mut base = base();
        base.dot_listener = Some(crate::config::DotListenerConfig {
            enabled: true,
            bind: crate::config::BindConfig {
                address: "127.0.0.1".to_owned(),
                port: 15_354,
                allow_non_loopback: false,
                allow_wildcard: false,
            },
            cert_path: "/tmp/vantyr-dot-test.pem".to_owned(),
            key_path: "/tmp/vantyr-dot-test.key".to_owned(),
        });
        let compiled = compile(&base, &sample_policy()).unwrap();
        assert_eq!(compiled.dot_listener, base.dot_listener);
    }

    #[test]
    fn compiled_config_preserves_operator_block_page_listener() {
        let mut base = base();
        base.sinkhole_page_listener = Some(crate::config::SinkholePageListenerConfig {
            enabled: true,
            bind: crate::config::BindConfig {
                address: "127.0.0.1".to_owned(),
                port: 15_355,
                allow_non_loopback: false,
                allow_wildcard: false,
            },
            allow_privileged_port: false,
        });
        let compiled = compile(&base, &sample_policy()).unwrap();
        assert_eq!(compiled.sinkhole_page_listener, base.sinkhole_page_listener);
    }

    #[test]
    fn compiled_config_keeps_operator_source_ranges() {
        let mut base = base();
        base.devices[0].source_ranges = vec!["127.0.0.0/24".into()];
        let compiled = compile(&base, &sample_policy()).unwrap();
        assert_eq!(compiled.devices, base.devices);
        let (id, _) = compiled.device_for("127.0.0.40".parse().unwrap());
        assert_eq!(id.unwrap().to_string(), DEVICE);
    }

    #[test]
    fn unverifiable_grants_are_carried_losslessly_not_dropped() {
        let base = base();
        let mut policy = sample_policy();
        let person = Uuid::new_v4();
        policy.person_rules.insert(
            person,
            vec![Rule {
                id: "person-allow".into(),
                effect: Effect::Allow,
                matcher: RuleMatcher::HostExact("kid.example".into()),
                schedule: None,
                reason: "verified only".into(),
            }],
        );
        let approver = Uuid::new_v4();
        policy.exceptions.push(Exception {
            id: "exception".into(),
            approver,
            approved_at: policy.published_at,
            scope: vantyr_network_policy::ExceptionScope::DeviceAction {
                device_id: Uuid::parse_str(DEVICE).unwrap(),
                action: vantyr_network_policy::ActionKind::Dns,
            },
            rules: vec![Rule {
                id: "exception-allow".into(),
                effect: Effect::Allow,
                matcher: RuleMatcher::DomainSuffix("example".into()),
                schedule: None,
                reason: "temporary".into(),
            }],
            expires_at: policy.published_at + chrono::Duration::hours(1),
            revoked_at: None,
        });
        let compiled = compile(&base, &policy).unwrap();
        assert_eq!(compiled.policy_at(policy.published_at), policy);
        let carried = compiled.published_policy.as_ref().unwrap();
        assert!(carried.person_rules.contains_key(&person));
        assert_eq!(carried.exceptions.len(), 1);
        assert_eq!(carried.exceptions[0].approver, approver);
        // The legacy projections stay empty: the carried policy is the only
        // source of unverifiable grants.
        assert!(compiled.person_rules.is_empty());
        assert!(compiled.exceptions.is_empty());
        assert_eq!(
            compiled.policy_at(policy.published_at + chrono::Duration::days(1)),
            policy
        );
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
    fn http_path_rules_are_carried_byte_for_byte() {
        let base = base();
        let mut policy = sample_policy();
        if let Some(rules) = policy.device_profiles.get_mut("adult") {
            rules.push(Rule {
                id: "http-exact".into(),
                effect: Effect::Deny,
                matcher: RuleMatcher::HttpPathExact {
                    host: "social.example".into(),
                    path: "/feed/recent".into(),
                },
                schedule: None,
                reason: "http only".into(),
            });
            rules.push(Rule {
                id: "http-prefix".into(),
                effect: Effect::Deny,
                matcher: RuleMatcher::HttpPathPrefix {
                    host: "social.example".into(),
                    path: "/feed".into(),
                },
                schedule: None,
                reason: "http only".into(),
            });
        }
        let compiled = compile(&base, &policy).unwrap();
        assert_eq!(compiled.policy_at(policy.published_at), policy);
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
    fn invalid_assignment_references_reject_the_whole_candidate() {
        let base = base();
        let mut policy = sample_policy();
        policy
            .device_profiles
            .insert("restricted".to_owned(), Vec::new());
        policy.device_profile_assignments = Some(vantyr_network_policy::DeviceProfileAssignments {
            by_device: BTreeMap::from([(Uuid::new_v4(), "absent-profile".into())]),
            fallback_profile: "restricted".into(),
        });
        assert!(compile(&base, &policy).is_err());

        let mut policy = sample_policy();
        // "adult" contains an allow rule, so it cannot be the restrictive
        // fallback for an unmapped device.
        policy.device_profile_assignments = Some(vantyr_network_policy::DeviceProfileAssignments {
            by_device: BTreeMap::new(),
            fallback_profile: "adult".into(),
        });
        assert!(compile(&base, &policy).is_err());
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

    #[test]
    fn controller_pull_preserves_private_reverse_configuration() {
        let mut value = serde_json::to_value(base()).unwrap();
        value["private_reverse"] = serde_json::json!({
            "target":{"mode":"plain","upstreams":["127.0.0.1:5401"]},
            "zones":{"10.in-addr.arpa.":{"mode":"empty"}}
        });
        let base = Config::parse(&serde_json::to_vec(&value).unwrap()).unwrap();
        let compiled = compile(&base, &sample_policy()).unwrap();
        assert_eq!(compiled.private_reverse, base.private_reverse);
    }

    #[test]
    fn controller_pull_preserves_operator_upstream_selection() {
        let mut base = base();
        base.upstream_selection = crate::config::UpstreamSelectionConfig {
            strategy: crate::config::UpstreamStrategy::RoundRobin,
            concurrency: 1,
        };
        base.validate().unwrap();
        let compiled = compile(&base, &sample_policy()).unwrap();
        assert_eq!(compiled.upstream_selection, base.upstream_selection);
    }

    #[test]
    fn controller_pull_preserves_operator_admission() {
        let mut base = base();
        base.admission = crate::config::AdmissionConfig {
            enabled: true,
            queries_per_second: 7,
            burst: 9,
            whitelist: vec!["127.0.0.9/32".into()],
            any_guard: true,
            ..crate::config::AdmissionConfig::default()
        };
        base.validate().unwrap();
        let compiled = compile(&base, &sample_policy()).unwrap();
        assert_eq!(compiled.admission, base.admission);
    }
}
