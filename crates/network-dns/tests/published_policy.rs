//! Whole-typed-policy carry in the DNS worker configuration.
//!
//! These are source-level and focused-test checks for the new
//! `Config::published_policy: Option<vantyr_network_policy::Policy>` carry: the field is
//! omitted when `None`, `compile` carries the controller policy as one typed
//! value, and `Config::policy_at` reproduces that value with its original
//! publication time. Bounds, legacy conflicts and the one shared evaluator are
//! exercised through the public `Config`/`compile`/`DnsServer` APIs only.
//!
//! This is **not** an acceptance or deployment claim. The small strict reader
//! below is a reduced model, not proof about the actual pre-field binary; real
//! old-worker refusal belongs to the exact-pre-field-source tests. No HTTP path
//! bound is changed here (the maintained 2048-byte limit is checked as-is).
//!
//! Assumptions about the not-yet-compiled parent API (stated so they can be
//! corrected without guessing): the JSON key is `published_policy`; `compile`
//! sets it to `Some(policy.clone())` and does **not** copy the policy's full
//! rules into the legacy `baseline`/`profiles`/`person_rules`/`exceptions`
//! fields; `policy_at` prefers the typed carry when present; raw outer bytes
//! are capped at 64 KiB for `None` and 128 KiB for `Some`, while the canonical
//! nested policy and the canonical local config (carry removed) are each
//! capped at 64 KiB, including in programmatic `validate()`.

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::net::{IpAddr, SocketAddr};
use std::str::FromStr;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use hickory_server::proto::op::{Message, ResponseCode};
use hickory_server::proto::rr::RecordType;
use serde::Deserialize;
use uuid::Uuid;
use vantyr_network_dns::{compile, Config, DnsServer, DurableOptions, MAX_CONFIG_BYTES};
use vantyr_network_policy::{
    evaluate, Action, ActionKind, Assignment, AssignmentRole, Assurance, Capability, Connection,
    ConnectionKind, ConnectionStatus, Decision, DecisionSource, Device, DeviceId, DeviceKind,
    DeviceProfileAssignments, Effect, EffectiveIdentity, EvaluationContext, Exception,
    ExceptionScope, Policy, Rule, RuleMatcher, Schedule, Session, SessionSource,
};

use support::{addresses, assert_code, assert_flags, tcp_query, test_config, udp_query};

const HOUSEHOLD: &str = support::HOUSEHOLD;
const MAPPED_DEVICE: &str = support::MAPPED_DEVICE;
/// A controller-known device that is deliberately absent from the local worker
/// inventory: the managed map must still carry its exact id.
const EXTRA_DEVICE: &str = "99999999-9999-4999-8999-999999999999";
const PERSON: &str = "22222222-3333-4444-5555-666666666666";
const APPROVER: &str = "33333333-4444-5555-6666-777777777777";
const RAW_CARRY_CAP: usize = 128 * 1024;
const CANONICAL_CAP: usize = 64 * 1024;

fn fresh() -> DateTime<Utc> {
    Utc::now()
}

fn household() -> Uuid {
    Uuid::parse_str(HOUSEHOLD).unwrap()
}

fn mapped() -> IpAddr {
    IpAddr::from_str("127.0.0.2").unwrap()
}

fn unknown() -> IpAddr {
    IpAddr::from_str("127.0.0.3").unwrap()
}

fn mapped_device() -> DeviceId {
    Uuid::parse_str(MAPPED_DEVICE).unwrap()
}

fn extra_device() -> DeviceId {
    Uuid::parse_str(EXTRA_DEVICE).unwrap()
}

fn person() -> Uuid {
    Uuid::parse_str(PERSON).unwrap()
}

fn approver() -> Uuid {
    Uuid::parse_str(APPROVER).unwrap()
}

fn base() -> Config {
    Config::parse(test_config(0, "").as_bytes()).unwrap()
}

fn base_value() -> serde_json::Value {
    serde_json::to_value(base()).unwrap()
}

/// A full, non-empty policy: HTTP matchers, person rules, an authorized
/// exception, and a managed map that includes a device absent from the local
/// inventory. IDs, reasons and a schedule are deliberately exact-value
/// material so a lossy rebuild cannot accidentally reproduce them.
fn sample_policy(published_at: DateTime<Utc>) -> Policy {
    let mut profiles = BTreeMap::new();
    profiles.insert(
        "adult".to_owned(),
        vec![
            Rule {
                id: "policy-adult-allow".into(),
                effect: Effect::Allow,
                matcher: RuleMatcher::DomainSuffix("example".into()),
                schedule: None,
                reason: "adult example".into(),
            },
            Rule {
                id: "policy-scheduled-deny".into(),
                effect: Effect::Deny,
                matcher: RuleMatcher::HostExact("scheduled.example".into()),
                schedule: Some(Schedule {
                    weekdays: vec![0, 6],
                    start_minute: 540,
                    end_minute: 1020,
                    timezone: "Australia/Sydney".into(),
                }),
                reason: "windowed deny".into(),
            },
            Rule {
                id: "policy-http-exact".into(),
                effect: Effect::Deny,
                matcher: RuleMatcher::HttpPathExact {
                    host: "social.example".into(),
                    path: "/feed/recent".into(),
                },
                schedule: None,
                reason: "http only".into(),
            },
            Rule {
                id: "policy-adult-deny-blocked".into(),
                effect: Effect::Deny,
                matcher: RuleMatcher::HostExact("blocked.lab.example".into()),
                schedule: None,
                reason: "blocked exact".into(),
            },
        ],
    );
    profiles.insert(
        "restricted".to_owned(),
        vec![Rule {
            id: "policy-restricted-deny".into(),
            effect: Effect::Deny,
            matcher: RuleMatcher::DomainSuffix("example".into()),
            schedule: None,
            reason: "restricted example".into(),
        }],
    );

    let mut person_rules = BTreeMap::new();
    person_rules.insert(
        person(),
        vec![Rule {
            id: "policy-person-allow".into(),
            effect: Effect::Allow,
            matcher: RuleMatcher::HostExact("blocked.lab.example".into()),
            schedule: None,
            reason: "verified person only".into(),
        }],
    );

    Policy {
        household_id: household(),
        revision: 7,
        baseline: vec![Rule {
            id: "policy-baseline".into(),
            effect: Effect::Deny,
            matcher: RuleMatcher::HostExact("malware.example".into()),
            schedule: None,
            reason: "safety baseline".into(),
        }],
        device_profiles: profiles,
        person_rules,
        exceptions: vec![Exception {
            id: "policy-exception".into(),
            approver: approver(),
            approved_at: published_at,
            scope: ExceptionScope::Person(person()),
            rules: vec![Rule {
                id: "policy-exception-allow".into(),
                effect: Effect::Allow,
                matcher: RuleMatcher::HostExact("blocked.lab.example".into()),
                schedule: None,
                reason: "temporary person access".into(),
            }],
            expires_at: published_at + ChronoDuration::hours(1),
            revoked_at: None,
        }],
        device_profile_assignments: Some(DeviceProfileAssignments {
            by_device: BTreeMap::from([
                (mapped_device(), "adult".to_owned()),
                (extra_device(), "adult".to_owned()),
            ]),
            fallback_profile: "restricted".to_owned(),
        }),
        default_effect: Effect::Deny,
        timezone: "Australia/Sydney".into(),
        stale_after_secs: 3600,
        event_retention_secs: 86_400,
        published_at,
    }
}

/// Hand-build the outer document so size and byte-omission tests do not depend
/// on the compiler having copied any particular legacy fields.
fn config_value_with(policy: &Policy) -> serde_json::Value {
    let mut value = base_value();
    value["household_id"] = serde_json::json!(policy.household_id.to_string());
    value["policy_revision"] = serde_json::json!(policy.revision);
    value["policy_published_at"] = serde_json::to_value(policy.published_at).unwrap();
    value["published_policy"] = serde_json::to_value(policy).unwrap();
    value["timezone"] = serde_json::json!(policy.timezone);
    value["stale_after_secs"] = serde_json::json!(policy.stale_after_secs);
    value["event_retention_secs"] = serde_json::json!(policy.event_retention_secs);
    value["baseline"] = serde_json::json!([]);
    value["profiles"] = serde_json::json!({});
    value.as_object_mut().unwrap().remove("person_rules");
    value.as_object_mut().unwrap().remove("exceptions");
    value
        .as_object_mut()
        .unwrap()
        .remove("device_profile_assignments");
    value
}

fn device(id: DeviceId, default_profile: &str) -> Device {
    Device {
        id,
        household_id: household(),
        label: "test device".into(),
        kind: DeviceKind::PersonalComputer,
        shared: false,
        default_profile: default_profile.to_owned(),
        capabilities: [Capability::DomainFiltering].into_iter().collect(),
    }
}

fn evaluate_dns(
    policy: &Policy,
    device: &Device,
    session: Option<&Session>,
    assignments: &[Assignment],
    name: &str,
) -> Decision {
    let now = fresh();
    let connection = Connection {
        id: device.id,
        device_id: device.id,
        kind: ConnectionKind::Dns,
        enrolled_identity: None,
        capabilities: [Capability::DomainFiltering].into_iter().collect(),
        last_seen: now,
        status: ConnectionStatus::Active,
    };
    let context = EvaluationContext {
        now,
        device,
        session,
        assignments,
        connections: std::slice::from_ref(&connection),
        action: Action::DnsResolve {
            name: name.to_owned(),
        },
        heartbeat_ttl_secs: 90,
    };
    evaluate(policy, &context)
}

async fn query(source: IpAddr, server: SocketAddr, name: &str, tcp: bool) -> Message {
    if tcp {
        tcp_query(source, server, name, RecordType::A).await
    } else {
        udp_query(source, server, name, RecordType::A).await
    }
}

// ---------------------------------------------------------------------------
// None: byte omission, old raw cap, old reconstruction semantics.
// ---------------------------------------------------------------------------

#[test]
fn none_omits_the_key_and_keeps_old_bytes_and_reconstruction() {
    let config = base();
    assert!(config.published_policy.is_none());
    let bytes = serde_json::to_vec(&config).unwrap();
    assert!(
        !String::from_utf8_lossy(&bytes).contains("published_policy"),
        "an absent carry must not change old bundle bytes"
    );
    assert_eq!(
        serde_json::to_vec(&Config::parse(&bytes).unwrap()).unwrap(),
        bytes
    );

    let stamp = fresh();
    let policy = config.policy_at(stamp);
    // Old reconstruction takes the revision and publication time from the
    // caller/config, never from a typed carry that is not there.
    assert_eq!(policy.revision, 7);
    assert_eq!(policy.published_at, stamp);
    assert!(policy.exceptions.is_empty());
    assert!(policy.person_rules.is_empty());

    // A `None` document is still bounded by the original 64 KiB raw cap, even
    // when the whitespace alone would have filled the larger outer allowance.
    let text = String::from_utf8(bytes).unwrap();
    let padded = format!("{}{}", text, " ".repeat(MAX_CONFIG_BYTES - text.len()));
    assert_eq!(padded.len(), MAX_CONFIG_BYTES);
    Config::parse(padded.as_bytes()).unwrap();
    assert!(Config::parse(format!("{padded} ").as_bytes()).is_err());
}

/// Reduced model only: a strict pre-field-shaped reader rejects the new key.
/// This is deliberately NOT proof about the real old binary; actual old-worker
/// live/durable refusal requires a separate exact pre-field-source gate.
#[test]
fn strict_reduced_reader_model_is_not_actual_old_reader_proof() {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ReducedOldReader {
        household_id: String,
    }

    let old = base_value();
    let mut with_carry = old.clone();
    with_carry["published_policy"] = serde_json::to_value(sample_policy(fresh())).unwrap();

    // Deliberately reduced documents: the point is only the unknown-key
    // behaviour of a strict reader, not a stand-in for the old config type.
    let old_minimal = serde_json::json!({ "household_id": HOUSEHOLD });
    let new_minimal = serde_json::json!({
        "household_id": HOUSEHOLD,
        "published_policy": with_carry["published_policy"].clone()
    });
    let read = serde_json::from_value::<ReducedOldReader>(old_minimal).unwrap();
    assert_eq!(read.household_id, HOUSEHOLD);
    assert!(serde_json::from_value::<ReducedOldReader>(new_minimal).is_err());
    // The reduced model says nothing about how the real pre-field worker
    // behaves; no acceptance claim is made here.
    assert!(old.get("published_policy").is_none());
}

// ---------------------------------------------------------------------------
// Some: whole typed carry, no duplicated legacy rules, exact-value roundtrip.
// ---------------------------------------------------------------------------

#[test]
fn compile_carries_the_whole_policy_without_duplicating_legacy_rules() {
    let policy = sample_policy(fresh());
    let compiled = compile(&base(), &policy).unwrap();
    assert_eq!(compiled.published_policy, Some(policy.clone()));
    assert_eq!(compiled.policy_at(policy.published_at), policy);
    // A different accessor time must not freshen the stored publication time.
    assert_eq!(
        compiled.policy_at(policy.published_at + ChronoDuration::days(3)),
        policy
    );
    assert_eq!(compiled.policy_published_at, Some(policy.published_at));

    // The full rules live once, in the typed carry: the canonical local config
    // (carry removed) contains none of the policy's unique ids.
    let mut local = serde_json::to_value(&compiled).unwrap();
    local.as_object_mut().unwrap().remove("published_policy");
    let local_text = local.to_string();
    for id in [
        "policy-baseline",
        "policy-adult-allow",
        "policy-scheduled-deny",
        "policy-http-exact",
        "policy-adult-deny-blocked",
        "policy-restricted-deny",
        "policy-person-allow",
        "policy-exception",
        "policy-exception-allow",
    ] {
        assert!(
            !local_text.contains(id),
            "policy rule '{id}' was duplicated into legacy fields"
        );
    }

    // Even a locally damaged legacy field cannot change what the typed carry
    // reproduces: it is the single source of truth, not a second rule store.
    let mut tampered = compiled.clone();
    tampered.baseline.clear();
    tampered.person_rules.clear();
    tampered.exceptions.clear();
    assert_eq!(tampered.policy_at(policy.published_at), policy);
}

#[test]
fn typed_roundtrip_preserves_exact_ids_reasons_schedules_and_publication_time() {
    let stamp = fresh();
    let policy = sample_policy(stamp);
    let compiled = compile(&base(), &policy).unwrap();
    let bytes = serde_json::to_vec(&compiled).unwrap();

    let on_wire: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        on_wire["published_policy"]["published_at"],
        serde_json::to_value(stamp).unwrap()
    );

    let reparsed = Config::parse(&bytes).unwrap();
    assert_eq!(reparsed.published_policy, Some(policy.clone()));
    let rebuilt = reparsed.policy_at(stamp + ChronoDuration::hours(5));
    assert_eq!(
        rebuilt, policy,
        "whole typed policy must round-trip exactly"
    );
    assert_eq!(rebuilt.published_at, stamp);

    assert_eq!(rebuilt.baseline[0].id, "policy-baseline");
    assert_eq!(rebuilt.baseline[0].reason, "safety baseline");
    let schedule = rebuilt.device_profiles["adult"][1]
        .schedule
        .as_ref()
        .unwrap();
    assert_eq!(schedule.weekdays, vec![0, 6]);
    assert_eq!((schedule.start_minute, schedule.end_minute), (540, 1020));
    assert_eq!(schedule.timezone, "Australia/Sydney");
    assert_eq!(
        rebuilt.device_profiles["adult"][2].matcher,
        RuleMatcher::HttpPathExact {
            host: "social.example".into(),
            path: "/feed/recent".into(),
        }
    );
    assert_eq!(rebuilt.person_rules[&person()][0].id, "policy-person-allow");
    assert_eq!(rebuilt.exceptions[0].id, "policy-exception");
    assert_eq!(rebuilt.exceptions[0].approver, approver());
    assert_eq!(rebuilt.exceptions[0].approved_at, stamp);
    assert_eq!(
        rebuilt.exceptions[0].expires_at,
        stamp + ChronoDuration::hours(1)
    );
    assert_eq!(rebuilt.exceptions[0].revoked_at, None);
    let assignments = rebuilt.device_profile_assignments.as_ref().unwrap();
    assert_eq!(assignments.by_device[&mapped_device()], "adult");
    assert_eq!(assignments.by_device[&extra_device()], "adult");
    assert_eq!(assignments.fallback_profile, "restricted");
}

#[test]
fn duplicate_legacy_conflicts_and_disagreeing_headers_reject_whole_candidate() {
    let policy = sample_policy(fresh());
    let compiled = compile(&base(), &policy).unwrap();
    let clean = serde_json::to_vec(&compiled).unwrap();

    // A legacy rule that duplicates a carried rule id with a conflicting
    // effect is not silently merged or preferred: the candidate is rejected.
    let mut value: serde_json::Value = serde_json::from_slice(&clean).unwrap();
    let mut conflicting = value["published_policy"]["baseline"][0].clone();
    conflicting["id"] = serde_json::json!("policy-adult-allow");
    conflicting["effect"] = serde_json::json!("allow");
    value["baseline"].as_array_mut().unwrap().push(conflicting);
    assert!(Config::parse(&serde_json::to_vec(&value).unwrap()).is_err());

    // Header fields that disagree with the carry are rejected as a whole, not
    // patched to whichever side happens to be read first.
    let mut value: serde_json::Value = serde_json::from_slice(&clean).unwrap();
    value["policy_published_at"] =
        serde_json::to_value(policy.published_at + ChronoDuration::hours(1)).unwrap();
    assert!(Config::parse(&serde_json::to_vec(&value).unwrap()).is_err());

    let mut value: serde_json::Value = serde_json::from_slice(&clean).unwrap();
    value["policy_revision"] = serde_json::json!(policy.revision + 1);
    assert!(Config::parse(&serde_json::to_vec(&value).unwrap()).is_err());

    let mut value: serde_json::Value = serde_json::from_slice(&clean).unwrap();
    value["household_id"] = serde_json::json!(Uuid::new_v4().to_string());
    assert!(Config::parse(&serde_json::to_vec(&value).unwrap()).is_err());
}

// ---------------------------------------------------------------------------
// Bounds: raw outer whitespace, canonical nested/local caps, programmatic
// validate, and the unchanged HTTP path limit.
// ---------------------------------------------------------------------------

#[test]
fn raw_whitespace_uses_the_larger_outer_cap_only_with_a_carry() {
    let policy = sample_policy(fresh());
    let compiled = compile(&base(), &policy).unwrap();
    let text = serde_json::to_string(&compiled).unwrap();
    let target = MAX_CONFIG_BYTES + 1024;
    assert!(text.len() < target);
    let padded = format!("{}{}", text, " ".repeat(target - text.len()));
    assert_eq!(padded.len(), target);
    Config::parse(padded.as_bytes()).unwrap();

    // The same raw size without the carry is over the old 64 KiB cap.
    let mut local = serde_json::to_value(&compiled).unwrap();
    local.as_object_mut().unwrap().remove("published_policy");
    let old_text = local.to_string();
    let old_padded = format!("{}{}", old_text, " ".repeat(target - old_text.len()));
    assert_eq!(old_padded.len(), target);
    assert!(Config::parse(old_padded.as_bytes()).is_err());
}

#[test]
fn raw_outer_over_the_larger_cap_is_rejected_even_with_a_carry() {
    let policy = sample_policy(fresh());
    let compiled = compile(&base(), &policy).unwrap();
    let text = serde_json::to_string(&compiled).unwrap();
    let padded = format!("{}{}", text, " ".repeat(RAW_CARRY_CAP + 16 - text.len()));
    assert!(padded.len() > RAW_CARRY_CAP);
    assert!(Config::parse(padded.as_bytes()).is_err());
}

#[test]
fn canonical_nested_policy_cap_is_enforced_by_parse_and_by_validate() {
    let mut over = sample_policy(fresh());
    let mut ok = over.clone();
    for index in 0..vantyr_network_dns::config::MAX_RULES_PER_PROFILE - 1 {
        let next = Rule {
            id: format!("budget-rule-{index}"),
            effect: Effect::Deny,
            matcher: RuleMatcher::HostExact("budget.example".into()),
            schedule: None,
            reason: "R".repeat(vantyr_network_dns::config::MAX_REASON_LEN),
        };
        over.baseline.push(next);
        if serde_json::to_vec(&over).unwrap().len() > CANONICAL_CAP {
            break;
        }
        ok = over.clone();
    }
    assert!(serde_json::to_vec(&ok).unwrap().len() <= CANONICAL_CAP);
    Config::parse(&serde_json::to_vec(&config_value_with(&ok)).unwrap()).unwrap();
    assert!(serde_json::to_vec(&over).unwrap().len() > CANONICAL_CAP);
    let bytes = serde_json::to_vec(&config_value_with(&over)).unwrap();
    assert!(
        bytes.len() < RAW_CARRY_CAP,
        "outer raw cap must not be the trigger"
    );
    assert!(Config::parse(&bytes)
        .unwrap_err()
        .to_string()
        .contains("canonical published_policy"));
    let direct: Config = serde_json::from_slice(&bytes).unwrap();
    assert!(direct
        .validate()
        .unwrap_err()
        .to_string()
        .contains("canonical published_policy"));
}

#[test]
fn canonical_local_cap_is_enforced_by_parse_and_by_validate() {
    let policy = sample_policy(fresh()); // small carry
    let mut value = config_value_with(&policy);
    let devices: Vec<serde_json::Value> = (0..256)
        .map(|i| {
            let id = Uuid::from_u128(0x0100_0000_0000_0000_0000_0000_0000_0000 + i as u128);
            let ips: Vec<String> = (0..16)
                .map(|j| format!("10.{}.{}.{}", i / 16, i % 16, j + 1))
                .collect();
            serde_json::json!({
                "id": id.to_string(),
                "label": "l".repeat(128),
                "default_profile": "restricted",
                "source_ips": ips
            })
        })
        .collect();
    value["devices"] = serde_json::json!(devices);
    let bytes = serde_json::to_vec(&value).unwrap();
    assert!(
        bytes.len() < RAW_CARRY_CAP,
        "outer raw cap must not be the trigger"
    );
    let mut local = value.clone();
    local.as_object_mut().unwrap().remove("published_policy");
    assert!(serde_json::to_vec(&local).unwrap().len() > CANONICAL_CAP);

    assert!(Config::parse(&bytes).is_err());
    let direct: Config = serde_json::from_slice(&bytes).unwrap();
    assert!(direct.validate().is_err());
}

#[test]
fn http_path_bound_is_unchanged_by_the_typed_carry() {
    assert_eq!(vantyr_network_dns::config::MAX_HTTP_PATH_LEN, 2048);

    // The maintained local validation still rejects a longer path.
    let mut local = base_value();
    local["profiles"]["adult"] = serde_json::json!([{
        "effect": "deny",
        "match": {"type": "http_path_exact", "host": "social.example", "path": format!("/{}", "p".repeat(2048))},
        "reason": "too long"
    }]);
    assert!(Config::parse(&serde_json::to_vec(&local).unwrap()).is_err());

    // The typed carry accepts the exact 2048-byte boundary and round-trips it
    // byte for byte; no path limit was widened or narrowed here.
    let mut policy = sample_policy(fresh());
    policy.device_profiles.get_mut("adult").unwrap()[2].matcher = RuleMatcher::HttpPathExact {
        host: "social.example".into(),
        path: format!("/{}", "p".repeat(2047)),
    };
    let parsed = Config::parse(&serde_json::to_vec(&config_value_with(&policy)).unwrap()).unwrap();
    assert_eq!(parsed.published_policy, Some(policy.clone()));
    assert_eq!(parsed.policy_at(policy.published_at), policy);
}

// ---------------------------------------------------------------------------
// Managed map: membership bypass only, retained bounds, unused bad references.
// ---------------------------------------------------------------------------

#[test]
fn none_still_requires_local_profile_membership() {
    let mut value = base_value();
    value["devices"][0]["default_profile"] = serde_json::json!("absent");
    assert!(Config::parse(&serde_json::to_vec(&value).unwrap()).is_err());

    let mut value = base_value();
    value["default_device_profile"] = serde_json::json!("absent");
    assert!(Config::parse(&serde_json::to_vec(&value).unwrap()).is_err());
}

#[test]
fn managed_carry_bypasses_only_membership_and_keeps_device_bounds() {
    let policy = sample_policy(fresh());
    let value = config_value_with(&policy);
    assert!(value.get("published_policy").is_some());

    // With the managed map carried, a legacy `default_profile` string is not a
    // selection input: membership is bypassed for both the device and the
    // default profile.
    let mut bypass = value.clone();
    bypass["devices"][0]["default_profile"] = serde_json::json!("absent-locally");
    bypass["default_device_profile"] = serde_json::json!("also-absent");
    Config::parse(&serde_json::to_vec(&bypass).unwrap()).unwrap();

    // Syntax, identity and count bounds are retained.
    let mut bad = bypass.clone();
    bad["devices"][0]["default_profile"] = serde_json::json!("");
    assert!(Config::parse(&serde_json::to_vec(&bad).unwrap()).is_err());

    let mut bad = bypass.clone();
    let duplicate_device = bad["devices"][0].clone();
    bad["devices"]
        .as_array_mut()
        .unwrap()
        .push(duplicate_device);
    assert!(Config::parse(&serde_json::to_vec(&bad).unwrap()).is_err());

    let mut bad = bypass.clone();
    bad["devices"][0]["source_ips"] =
        serde_json::json!((1..=17).map(|i| format!("127.1.0.{i}")).collect::<Vec<_>>());
    assert!(Config::parse(&serde_json::to_vec(&bad).unwrap()).is_err());

    // An assignment for a device outside the local inventory must still name a
    // real, deny-only-safe profile: unused bad references are rejected wholly.
    let mut bad_policy = policy.clone();
    bad_policy
        .device_profile_assignments
        .as_mut()
        .unwrap()
        .by_device
        .insert(extra_device(), "missing-profile".to_owned());
    assert!(Config::parse(&serde_json::to_vec(&config_value_with(&bad_policy)).unwrap()).is_err());
    assert!(compile(&base(), &bad_policy).is_err());
}

#[test]
fn compile_rejects_managed_profile_reference_conflicts_wholly() {
    // Undefined mapped profile.
    let mut policy = sample_policy(fresh());
    policy
        .device_profile_assignments
        .as_mut()
        .unwrap()
        .by_device
        .insert(mapped_device(), "missing".to_owned());
    assert!(compile(&base(), &policy).is_err());

    // A fallback that is not deny-only cannot be an unmapped-device profile.
    let mut policy = sample_policy(fresh());
    policy.device_profiles.get_mut("restricted").unwrap()[0].effect = Effect::Allow;
    assert!(compile(&base(), &policy).is_err());
}

// ---------------------------------------------------------------------------
// Evaluation: DNS never supplies a verified person; device exceptions do work.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn real_udp_tcp_never_promote_a_source_ip_to_a_verified_person() {
    let policy = sample_policy(fresh());
    let server = DnsServer::start(compile(&base(), &policy).unwrap())
        .await
        .unwrap();
    let addr = server.bind_addr();

    for tcp in [false, true] {
        let allowed = query(mapped(), addr, "www.lab.example.", tcp).await;
        assert_code(&allowed, ResponseCode::NoError);
        assert_flags(&allowed);
        assert!(!addresses(&allowed).is_empty());
        let observation = server.observations().last().unwrap().clone();
        assert_eq!(observation.reason_code, "device_profile_allow");
        assert_eq!(observation.source, DecisionSource::DeviceDefault);
        assert!(
            !matches!(observation.identity, EffectiveIdentity::VerifiedPerson(_)),
            "a source IP must never become a verified person"
        );

        // Both a person rule and a person-scoped exception would allow this
        // name for a verified session; DNS has none, so the device deny holds.
        let denied = query(mapped(), addr, "blocked.lab.example.", tcp).await;
        assert_code(&denied, ResponseCode::NXDomain);
        assert_flags(&denied);
        assert!(addresses(&denied).is_empty());
        let observation = server.observations().last().unwrap().clone();
        assert_eq!(observation.reason_code, "device_profile_deny");
        assert_ne!(observation.reason_code, "verified_person_allow");
        assert_ne!(observation.reason_code, "exception_allow");

        let unknown_device = query(unknown(), addr, "www.lab.example.", tcp).await;
        assert_code(&unknown_device, ResponseCode::NXDomain);
        let observation = server.observations().last().unwrap().clone();
        assert!(
            !matches!(observation.identity, EffectiveIdentity::VerifiedPerson(_)),
            "an unmapped source must not inherit an owner identity"
        );
    }
    server.stop().await;
}

#[test]
fn asserted_person_and_person_exception_cannot_grant_dns() {
    let policy = sample_policy(fresh());
    let device = device(mapped_device(), "adult");
    let assignment = Assignment {
        id: Uuid::new_v4(),
        person_id: person(),
        device_id: mapped_device(),
        role: AssignmentRole::Owner,
        active: true,
    };
    let now = fresh();
    let asserted = Session {
        id: Uuid::new_v4(),
        device_id: mapped_device(),
        verified_person: Some(person()),
        source: SessionSource::ParentAssertion,
        assurance: Assurance::Asserted,
        started_at: now - ChronoDuration::minutes(1),
        expires_at: now + ChronoDuration::minutes(15),
        revoked: false,
    };
    let decision = evaluate_dns(
        &policy,
        &device,
        Some(&asserted),
        std::slice::from_ref(&assignment),
        "blocked.lab.example.",
    );
    assert!(!decision.allow);
    assert_eq!(decision.source, DecisionSource::DeviceDefault);
    assert_eq!(decision.effective_identity, EffectiveIdentity::SharedDevice);
    assert_ne!(decision.reason_code, "verified_person_allow");
    assert_ne!(decision.reason_code, "exception_allow");

    // Even Verified assurance from a parent assertion is not a verified person.
    let mut strong_assertion = asserted.clone();
    strong_assertion.assurance = Assurance::Verified;
    let decision = evaluate_dns(
        &policy,
        &device,
        Some(&strong_assertion),
        std::slice::from_ref(&assignment),
        "blocked.lab.example.",
    );
    assert!(!decision.allow);
    assert!(!matches!(
        decision.effective_identity,
        EffectiveIdentity::VerifiedPerson(_)
    ));
}

#[test]
fn explicit_device_exception_keeps_its_existing_semantics() {
    let mut policy = sample_policy(fresh());
    policy.exceptions.push(Exception {
        id: "policy-device-exception".into(),
        approver: approver(),
        approved_at: policy.published_at,
        scope: ExceptionScope::DeviceAction {
            device_id: mapped_device(),
            action: ActionKind::Dns,
        },
        rules: vec![Rule {
            id: "policy-device-exception-allow".into(),
            effect: Effect::Allow,
            matcher: RuleMatcher::HostExact("blocked.lab.example".into()),
            schedule: None,
            reason: "explicit device exception".into(),
        }],
        expires_at: policy.published_at + ChronoDuration::hours(1),
        revoked_at: None,
    });
    let device = device(mapped_device(), "adult");
    let decision = evaluate_dns(&policy, &device, None, &[], "blocked.lab.example.");
    assert!(
        decision.allow,
        "a device-scoped exception is selectable in DNS; do not assume all exceptions are inert"
    );
    assert_eq!(decision.source, DecisionSource::AuthorizedException);
    assert_eq!(decision.reason_code, "exception_allow");

    // Expiry keeps its existing semantics: the same exception cannot grant.
    policy.exceptions.last_mut().unwrap().expires_at = policy.published_at;
    let decision = evaluate_dns(&policy, &device, None, &[], "blocked.lab.example.");
    assert!(!decision.allow);
    assert_ne!(decision.reason_code, "exception_allow");
}

// ---------------------------------------------------------------------------
// Publication time: no production freshening, including across restart.
// ---------------------------------------------------------------------------

#[test]
fn policy_at_never_freshens_the_stored_publication_time() {
    let stamp = fresh() - ChronoDuration::minutes(30);
    let policy = sample_policy(stamp);
    let compiled = compile(&base(), &policy).unwrap();
    for later in [
        stamp,
        stamp + ChronoDuration::days(1),
        stamp + ChronoDuration::days(400),
    ] {
        let rebuilt = compiled.policy_at(later);
        assert_eq!(rebuilt.published_at, stamp);
        assert_eq!(rebuilt, policy);
    }
    assert_eq!(compiled.published_policy.unwrap().published_at, stamp);
}

#[tokio::test]
async fn already_stale_carry_stays_stale_across_durable_restart_without_writes() {
    let published = fresh() - ChronoDuration::hours(2);
    let mut policy = sample_policy(published);
    policy.stale_after_secs = 3600;
    let compiled = compile(&base(), &policy).unwrap();
    let source = serde_json::to_vec(&compiled).unwrap();

    let dir = std::env::temp_dir().join(format!("vantyr-published-stale-{}", Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    let config_path = dir.join("dns.json");
    let state_path = dir.join("state.json");
    fs::write(&config_path, &source).unwrap();
    let options = || DurableOptions {
        state_path: state_path.clone(),
        worker_id: "published-stale".to_owned(),
        config_path: Some(config_path.clone()),
        now: fresh(),
        hooks: None,
    };

    let first = DnsServer::start_durable(options()).await.unwrap();
    assert_eq!(first.published_at(), published);
    let denied = udp_query(
        mapped(),
        first.bind_addr(),
        "www.lab.example.",
        RecordType::A,
    )
    .await;
    assert_code(&denied, ResponseCode::NXDomain);
    assert_eq!(
        first.observations().last().unwrap().reason_code,
        "stale_policy_fail_closed"
    );
    first.stop().await;

    let committed = fs::read(&state_path).unwrap();
    let on_disk: serde_json::Value = serde_json::from_slice(&committed).unwrap();
    assert_eq!(
        on_disk["policy"]["config"]["published_policy"]["published_at"],
        serde_json::to_value(published).unwrap(),
        "a restart must persist the original time, not a fresh one"
    );

    let restarted = DnsServer::start_durable(options()).await.unwrap();
    assert_eq!(restarted.published_at(), published);
    for tcp in [false, true] {
        let denied = query(mapped(), restarted.bind_addr(), "www.lab.example.", tcp).await;
        assert_code(&denied, ResponseCode::NXDomain);
        assert!(denied.answers.is_empty());
        assert_eq!(
            restarted.observations().last().unwrap().reason_code,
            "stale_policy_fail_closed"
        );
    }
    assert_eq!(fs::read(&state_path).unwrap(), committed);
    assert_eq!(fs::read(&config_path).unwrap(), source);
    restarted.stop().await;
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn durable_restart_preserves_paired_typed_carry_and_rejects_half_writes() {
    let policy = sample_policy(fresh());
    let compiled = compile(&base(), &policy).unwrap();
    let mut source = serde_json::to_vec(&compiled).unwrap();
    source.resize(MAX_CONFIG_BYTES + 1024, b' ');
    assert!(source.len() > MAX_CONFIG_BYTES && source.len() < RAW_CARRY_CAP);

    let dir = std::env::temp_dir().join(format!("vantyr-published-carry-{}", Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    let config_path = dir.join("dns.json");
    let state_path = dir.join("state.json");
    fs::write(&config_path, &source).unwrap();
    let options = || DurableOptions {
        state_path: state_path.clone(),
        worker_id: "published-carry".to_owned(),
        config_path: Some(config_path.clone()),
        now: fresh(),
        hooks: None,
    };

    let first = DnsServer::start_durable(options()).await.unwrap();
    assert_eq!(first.published_at(), policy.published_at);
    assert_code(
        &udp_query(
            mapped(),
            first.bind_addr(),
            "www.lab.example.",
            RecordType::A,
        )
        .await,
        ResponseCode::NoError,
    );
    let last_bind = first.bind_addr();
    first.stop().await;

    let on_disk: serde_json::Value =
        serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    assert_eq!(
        on_disk["policy"]["config"]["published_policy"],
        serde_json::to_value(&policy).unwrap(),
        "the durable bundle must carry the whole typed policy, not just a derived decision"
    );

    let restarted = DnsServer::start_durable(options()).await.unwrap();
    assert_eq!(restarted.published_at(), policy.published_at);
    assert_code(
        &udp_query(
            mapped(),
            restarted.bind_addr(),
            "www.lab.example.",
            RecordType::A,
        )
        .await,
        ResponseCode::NoError,
    );
    restarted.stop().await;

    // Mandatory paired carry: changing only the typed side of a committed
    // bundle must be rejected, without repairing files or binding a listener.
    let mut broken: serde_json::Value =
        serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    let mut changed_policy = policy.clone();
    changed_policy.baseline[0].reason = "valid changed content".into();
    let changed_digest = vantyr_network_dns::policy_digest(&changed_policy).unwrap();
    assert_ne!(
        changed_digest,
        vantyr_network_dns::policy_digest(&policy).unwrap()
    );
    let mut changed_config = compiled.clone();
    changed_config.published_policy = Some(changed_policy.clone());
    changed_config.validate().unwrap();
    // Both typed sides and their maintained digests are individually valid.
    // This bundle has no policy checksum envelope; prove the rejection is the
    // reconstruction equality check rather than a digest or shape error.
    let mismatch = vantyr_network_dns::Bundle::new(changed_config, policy.clone()).unwrap_err();
    assert!(mismatch.to_string().contains("policy content disagrees"));
    broken["policy"]["config"]["published_policy"] = serde_json::to_value(&changed_policy).unwrap();
    let broken_bytes = serde_json::to_vec(&broken).unwrap();
    fs::write(&state_path, &broken_bytes).unwrap();
    let rejected = DnsServer::start_durable(options())
        .await
        .err()
        .expect("half-write must be rejected");
    assert!(
        rejected.to_string().contains("policy content disagrees"),
        "unexpected rejection: {rejected}"
    );
    assert_eq!(fs::read(&state_path).unwrap(), broken_bytes);
    assert_eq!(fs::read(&config_path).unwrap(), source);
    assert!(tokio::net::TcpListener::bind(last_bind).await.is_ok());
    assert!(tokio::net::UdpSocket::bind(last_bind).await.is_ok());

    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn escaped_carry_key_uses_typed_member_detection_within_outer_bound() {
    let value = config_value_with(&sample_policy(fresh()));
    let json = serde_json::to_string(&value).unwrap();
    let mut escaped = json.replace("\"published_policy\"", "\"published\\u005fpolicy\"");
    assert_ne!(escaped, json);
    escaped.extend(std::iter::repeat_n(
        ' ',
        MAX_CONFIG_BYTES + 1 - escaped.len(),
    ));
    assert!(Config::parse(escaped.as_bytes()).is_ok());
}

#[test]
fn shared_non_config_file_reader_retains_legacy_limit() {
    let path = std::env::temp_dir().join(format!("vantyr-bounded-read-{}", Uuid::new_v4()));
    fs::write(&path, vec![b'x'; MAX_CONFIG_BYTES + 1]).unwrap();
    let result = vantyr_network_dns::config::read_bounded(&path);
    fs::remove_file(path).unwrap();
    assert!(result.is_err());
}

/// Protect the real process and test-only files if a bounded assertion fails.
#[cfg(unix)]
struct LargeConfigProcess {
    dir: std::path::PathBuf,
    child: Option<std::process::Child>,
}

#[cfg(unix)]
impl Drop for LargeConfigProcess {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn large_carried_config_bootstrap_sighup_and_restart_use_config_reader() {
    use std::process::{Command, Stdio};
    use std::time::Duration;

    let reservation = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = reservation.local_addr().unwrap();
    let udp_reservation = std::net::UdpSocket::bind(addr).unwrap();
    let mut local = base();
    local.bind.port = addr.port();
    let policy = sample_policy(fresh());
    let compiled = compile(&local, &policy).unwrap();
    let mut first_bytes = serde_json::to_vec(&compiled).unwrap();
    first_bytes.resize(MAX_CONFIG_BYTES + 1024, b' ');
    let dir = std::env::temp_dir().join(format!("vantyr-large-process-{}", Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    let config_path = dir.join("dns.json");
    let state_path = dir.join("state.json");
    fs::write(&config_path, &first_bytes).unwrap();
    let mut guard = LargeConfigProcess { dir, child: None };
    drop(udp_reservation);
    drop(reservation);

    for restart in [false, true] {
        guard.child = Some(
            Command::new(env!("CARGO_BIN_EXE_vantyr-dns"))
                .arg("--config")
                .arg(&config_path)
                .arg("--state")
                .arg(&state_path)
                .args(["--worker", "large-policy-process"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                assert!(
                    guard.child.as_mut().unwrap().try_wait().unwrap().is_none(),
                    "worker exited before listener readiness"
                );
                if tokio::net::TcpStream::connect(addr).await.is_ok() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("worker readiness deadline exceeded");
        if restart {
            assert_code(
                &query(mapped(), addr, "www.lab.example.", false).await,
                ResponseCode::NXDomain,
            );
            let snapshot: serde_json::Value =
                serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
            assert_eq!(
                snapshot["policy"]["policy"]["revision"],
                policy.revision + 1
            );
            assert_eq!(
                snapshot["policy"]["policy"]["published_at"],
                serde_json::to_value(policy.published_at).unwrap()
            );
            break;
        }
        assert_code(
            &query(mapped(), addr, "www.lab.example.", false).await,
            ResponseCode::NoError,
        );
        let mut next = policy.clone();
        next.revision += 1;
        next.device_profiles.get_mut("adult").unwrap().push(Rule {
            id: "reloaded-deny".into(),
            effect: Effect::Deny,
            matcher: RuleMatcher::HostExact("www.lab.example".into()),
            schedule: None,
            reason: "reloaded restriction".into(),
        });
        // Preserve the original timestamp; the test never rejuvenates age.
        let config = compile(&local, &next).unwrap();
        let mut next_bytes = serde_json::to_vec(&config).unwrap();
        next_bytes.resize(MAX_CONFIG_BYTES + 2048, b' ');
        fs::write(&config_path, &next_bytes).unwrap();
        assert!(Command::new("kill")
            .args(["-HUP", &guard.child.as_ref().unwrap().id().to_string()])
            .status()
            .unwrap()
            .success());
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let answer = query(mapped(), addr, "www.lab.example.", true).await;
                if answer.response_code == ResponseCode::NXDomain {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("large SIGHUP reload did not change the answer");
        assert_eq!(fs::read(&config_path).unwrap(), next_bytes);
        assert!(Command::new("kill")
            .args(["-INT", &guard.child.as_ref().unwrap().id().to_string()])
            .status()
            .unwrap()
            .success());
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(status) = guard.child.as_mut().unwrap().try_wait().unwrap() {
                    assert!(status.success());
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("worker did not shut down");
        guard.child = None;
    }
}

fn all_day_schedule(timezone: &str) -> Schedule {
    Schedule {
        weekdays: vec![0, 1, 2, 3, 4, 5, 6],
        start_minute: 0,
        end_minute: 1440,
        timezone: timezone.into(),
    }
}

#[test]
fn carried_timezones_validate_every_layer_including_unused_references() {
    assert!(vantyr_network_policy::eval::is_valid_timezone(
        "Australia/Sydney"
    ));
    assert!(!vantyr_network_policy::eval::is_valid_timezone(
        "Unknown/Nowhere"
    ));
    let mut good = sample_policy(fresh());
    good.timezone = "Australia/Sydney".into();
    Config::parse(&serde_json::to_vec(&config_value_with(&good)).unwrap()).unwrap();
    for layer in 0..5 {
        let mut bad = good.clone();
        match layer {
            0 => bad.timezone = "Unknown/Nowhere".into(),
            1 => bad.baseline[0].schedule = Some(all_day_schedule("Unknown/Nowhere")),
            2 => {
                let mut unused = bad.baseline[0].clone();
                unused.id = "unused-scheduled-deny".into();
                unused.schedule = Some(all_day_schedule("Unknown/Nowhere"));
                bad.device_profiles
                    .insert("unused-profile".into(), vec![unused]);
            }
            3 => {
                bad.person_rules.get_mut(&person()).unwrap()[0].schedule =
                    Some(all_day_schedule("Unknown/Nowhere"))
            }
            _ => bad.exceptions[0].rules[0].schedule = Some(all_day_schedule("Unknown/Nowhere")),
        }
        assert!(
            Config::parse(&serde_json::to_vec(&config_value_with(&bad)).unwrap()).is_err(),
            "invalid timezone accepted in layer {layer}"
        );
        assert!(compile(&base(), &bad).is_err());
    }
}

#[tokio::test]
async fn invalid_scheduled_baseline_deny_rejects_reload_and_keeps_lkg() {
    let good = sample_policy(fresh());
    let config = compile(&base(), &good).unwrap();
    let dir = std::env::temp_dir().join(format!("vantyr-zone-lkg-{}", Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    let config_path = dir.join("dns.json");
    let state_path = dir.join("state.json");
    let source = serde_json::to_vec(&config).unwrap();
    fs::write(&config_path, &source).unwrap();
    let server = DnsServer::start_durable(DurableOptions {
        state_path: state_path.clone(),
        worker_id: "timezone-lkg".into(),
        config_path: Some(config_path.clone()),
        now: fresh(),
        hooks: None,
    })
    .await
    .unwrap();
    let before = fs::read(&state_path).unwrap();
    let mut bad = good.clone();
    bad.revision += 1;
    bad.baseline.push(Rule {
        id: "scheduled-baseline-deny".into(),
        effect: Effect::Deny,
        matcher: RuleMatcher::HostExact("www.lab.example".into()),
        schedule: Some(all_day_schedule("Unknown/Nowhere")),
        reason: "must not disappear".into(),
    });
    // Characterize the counterexample: the engine treats the bad schedule as
    // inactive, so the device allow remains. Validation, not fallback timezone
    // or a second evaluator, must reject this candidate before publication.
    let decision = evaluate_dns(
        &bad,
        &device(mapped_device(), "adult"),
        None,
        &[],
        "www.lab.example.",
    );
    assert!(decision.allow);
    let bytes = serde_json::to_vec(&config_value_with(&bad)).unwrap();
    assert!(server.reload(&bytes, fresh()).is_err());
    assert_eq!(server.revision(), good.revision);
    assert_eq!(fs::read(&state_path).unwrap(), before);
    assert_eq!(fs::read(&config_path).unwrap(), source);
    assert_code(
        &query(mapped(), server.bind_addr(), "www.lab.example.", false).await,
        ResponseCode::NoError,
    );
    server.stop().await;
    fs::remove_dir_all(dir).unwrap();
}

/// Raw JSON fixtures preserve duplicate keys; never round-trip these through
/// serde_json::Value before the typed Policy/Config deserializer sees them.
fn policy_wire_with_replaced_field(policy: &Policy, field: &str, raw_value: &str) -> String {
    let mut value = serde_json::to_value(policy).unwrap();
    assert!(value.as_object_mut().unwrap().remove(field).is_some());
    let mut wire = serde_json::to_string(&value).unwrap();
    assert_eq!(wire.pop(), Some('}'));
    wire.push_str(&format!(
        ",{}:{raw_value}}}",
        serde_json::to_string(field).unwrap()
    ));
    wire
}

fn raw_duplicate_policy_maps(policy: &Policy) -> Vec<String> {
    let deny = Rule {
        id: "duplicate-deny".into(),
        effect: Effect::Deny,
        matcher: RuleMatcher::HostExact("www.lab.example".into()),
        schedule: None,
        reason: "must not be overwritten".into(),
    };
    let deny_list = serde_json::to_string(&vec![deny]).unwrap();
    let mut profiles = serde_json::to_string(&policy.device_profiles).unwrap();
    profiles.pop();
    let unused = format!("{profiles},\"unused-profile\":{deny_list},\"unused-profile\":[]}}");
    let mut profiles_without_adult = policy.device_profiles.clone();
    let allowed = serde_json::to_string(&profiles_without_adult.remove("adult").unwrap()).unwrap();
    let mut selected = serde_json::to_string(&profiles_without_adult).unwrap();
    selected.pop();
    let selected = format!("{selected},\"adult\":{deny_list},\"adult\":{allowed}}}");
    let person_key = person().to_string();
    let device_key = mapped_device().to_string();
    let mut cases = vec![
        policy_wire_with_replaced_field(policy, "device_profiles", &unused),
        policy_wire_with_replaced_field(policy, "device_profiles", &selected),
    ];
    for alias in [person_key.clone(), person().simple().to_string()] {
        let people = format!("{{\"{person_key}\":{deny_list},\"{alias}\":[]}}");
        cases.push(policy_wire_with_replaced_field(
            policy,
            "person_rules",
            &people,
        ));
    }
    for alias in [
        device_key.clone(),
        mapped_device().simple().to_string(),
        device_key.to_uppercase(),
    ] {
        let assignments = format!("{{\"by_device\":{{\"{device_key}\":\"restricted\",\"{alias}\":\"adult\"}},\"fallback_profile\":\"restricted\"}}");
        cases.push(policy_wire_with_replaced_field(
            policy,
            "device_profile_assignments",
            &assignments,
        ));
    }
    cases
}

fn config_wire_with_raw_policy(policy: &Policy, raw_policy: &str) -> Vec<u8> {
    let config = compile(&base(), policy).unwrap();
    let wire = serde_json::to_string(&config).unwrap();
    let needle = format!(
        "\"published_policy\":{}",
        serde_json::to_string(policy).unwrap()
    );
    assert!(wire.contains(&needle));
    wire.replacen(&needle, &format!("\"published_policy\":{raw_policy}"), 1)
        .into_bytes()
}

#[test]
fn raw_duplicate_policy_maps_and_typed_uuid_aliases_are_rejected() {
    let policy = sample_policy(fresh());
    for raw in raw_duplicate_policy_maps(&policy) {
        let error = serde_json::from_str::<Policy>(&raw).unwrap_err();
        assert!(error.to_string().contains("duplicate policy map key"));
        let error = Config::parse(&config_wire_with_raw_policy(&policy, &raw)).unwrap_err();
        assert!(error.to_string().contains("duplicate policy map key"));
    }
    for assignments in [None, policy.device_profile_assignments.clone()] {
        let mut valid = policy.clone();
        valid.device_profile_assignments = assignments;
        let bytes = serde_json::to_vec(&valid).unwrap();
        let parsed: Policy = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            serde_json::to_vec(&parsed).unwrap(),
            bytes,
            "unique-map validation must not change valid None/Some canonical bytes"
        );
    }
}

#[tokio::test]
async fn duplicate_map_reload_rejects_before_compile_and_preserves_lkg() {
    let good = sample_policy(fresh());
    let config = compile(&base(), &good).unwrap();
    let dir = std::env::temp_dir().join(format!("vantyr-duplicate-lkg-{}", Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    let config_path = dir.join("dns.json");
    let state_path = dir.join("state.json");
    let source = serde_json::to_vec(&config).unwrap();
    fs::write(&config_path, &source).unwrap();
    let server = DnsServer::start_durable(DurableOptions {
        state_path: state_path.clone(),
        worker_id: "duplicate-map-lkg".into(),
        config_path: Some(config_path.clone()),
        now: fresh(),
        hooks: None,
    })
    .await
    .unwrap();
    let before = fs::read(&state_path).unwrap();
    let mut candidate = good.clone();
    candidate.revision += 1;
    for raw in raw_duplicate_policy_maps(&candidate) {
        let bytes = config_wire_with_raw_policy(&candidate, &raw);
        let rejected = server
            .reload(&bytes, fresh())
            .expect_err("duplicate map must reject");
        assert!(rejected.to_string().contains("duplicate policy map key"));
        assert_eq!(server.revision(), good.revision);
        assert_eq!(fs::read(&state_path).unwrap(), before);
        assert_eq!(fs::read(&config_path).unwrap(), source);
    }
    assert_code(
        &query(mapped(), server.bind_addr(), "www.lab.example.", false).await,
        ResponseCode::NoError,
    );
    server.stop().await;
    fs::remove_dir_all(dir).unwrap();
}
