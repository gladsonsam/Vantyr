//! Source-only tests for the optional controller-published policy on the proxy
//! worker's validated config. These tests are written but NOT executed by the
//! source implementation agent.
//!
//! The carried `Policy` is the single authority: `policy_at` returns it
//! verbatim (including its original publication time), no local rule may
//! contradict it, and no identity/approver claim is inferred from presence.

use std::str::FromStr;

use chrono::{DateTime, Duration, TimeZone, Utc};
use vantyr_network_policy::{
    evaluate, Assignment, AssignmentId, AssignmentRole, Assurance, DecisionSource, Device,
    DeviceId, EffectiveIdentity, EvaluationContext, HouseholdId, Policy, Session, SessionId,
    SessionSource,
};
use vantyr_network_proxy::config::{MAX_CONFIG_BYTES, MAX_OUTER_CONFIG_BYTES, MAX_REASON_LEN};
use vantyr_network_proxy::Config;

const HOUSEHOLD: &str = "11111111-2222-3333-4444-555555555555";
const DEVICE_A: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
const CLIENT_A: &str = "22222222-3333-4444-5555-666666666666";
const TOKEN_A: &str = "vantyr-proxy-bootstrap-token-0001";
const PERSON: &str = "44444444-5555-6666-7777-888888888888";
const NIL: &str = "00000000-0000-0000-0000-000000000000";

fn published_at() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
}

fn parse(value: &serde_json::Value) -> Result<Config, anyhow::Error> {
    Config::parse(&serde_json::to_vec(value).unwrap())
}

fn with_policy(mut local: serde_json::Value, policy: serde_json::Value) -> serde_json::Value {
    local["published_policy"] = policy;
    local
}

/// An ordinary, valid local config. Under a carried policy the one local
/// profile deliberately has an EMPTY rule list, as the conservative boundary
/// requires.
fn local_config() -> serde_json::Value {
    serde_json::json!({
        "household_id": HOUSEHOLD,
        "policy_revision": 7,
        "timezone": "UTC",
        "stale_after_secs": 3600,
        "profiles": { "restricted": [] },
        "default_device_profile": "restricted",
        "devices": [{ "id": DEVICE_A, "default_profile": "restricted" }],
        "clients": [{
            "id": CLIENT_A,
            "token": TOKEN_A,
            "device_id": DEVICE_A
        }]
    })
}

#[test]
fn home_saved_settings_keep_complete_policy_without_changing_published_contract() {
    let mut policy = full_policy_json();
    policy["stale_after_secs"] = serde_json::json!(0);
    let mut local = local_config();
    local["stale_after_secs"] = serde_json::json!(0);
    assert!(
        parse(&with_policy(local.clone(), policy.clone())).is_err(),
        "published policy cannot opt out of expiry"
    );
    let mut forged = local.clone();
    forged["saved_policy"] = policy.clone();
    assert!(
        parse(&forged).is_err(),
        "wire input cannot select the runtime-only purpose"
    );
    let typed: Policy = serde_json::from_value(policy.clone()).unwrap();
    let saved = parse(&local)
        .unwrap()
        .with_saved_policy(typed.clone())
        .unwrap();
    saved.validate().unwrap();
    assert_eq!(
        serde_json::to_vec(&saved.policy_at(Utc::now() + Duration::days(90))).unwrap(),
        serde_json::to_vec(&typed).unwrap()
    );
    assert!(
        parse(&with_policy(local_config(), full_policy_json()))
            .unwrap()
            .with_saved_policy(serde_json::from_value(policy).unwrap())
            .is_err(),
        "a published authority cannot silently become local saved settings"
    );
}

fn rule(id: &str, effect: &str, suffix: &str, reason: &str) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "effect": effect,
        "matcher": { "domain_suffix": suffix },
        "schedule": null,
        "reason": reason
    })
}

/// A full policy with baseline, device profiles, person rules, an exception,
/// managed assignments and a fixed original publication time.
fn full_policy_json() -> serde_json::Value {
    let at = published_at().to_rfc3339();
    let expires = (published_at() + Duration::minutes(30)).to_rfc3339();
    serde_json::json!({
        "household_id": HOUSEHOLD,
        "revision": 7,
        "baseline": [rule("baseline-malware", "deny", "malware.example", "safety")],
        "device_profiles": {
            "restricted": [
                rule("restricted-deny", "deny", "blocked.example", "blocked"),
                {
                    "id": "restricted-secret-path",
                    "effect": "deny",
                    "matcher": { "http_path_exact": { "host": "social.example", "path": "/oauth/token" } },
                    "schedule": null,
                    "reason": "canonical secret-looking path is still a valid rule"
                }
            ],
            "fallback": [rule("fallback-deny", "deny", "example", "fallback")]
        },
        "person_rules": {
            PERSON: [rule("parent-allow", "allow", "social.example", "verified parent")]
        },
        "exceptions": [{
            "id": "temporary-allow",
            "approver": PERSON,
            "approved_at": at,
            "scope": { "device": DEVICE_A },
            "rules": [rule("exception-allow", "allow", "games.example", "temporary")],
            "expires_at": expires,
            "revoked_at": null
        }],
        "default_effect": "deny",
        "timezone": "UTC",
        "stale_after_secs": 3600,
        "event_retention_secs": 86400,
        "published_at": at,
        "device_profile_assignments": {
            "by_device": { DEVICE_A: "restricted" },
            "fallback_profile": "fallback"
        }
    })
}

fn device(id: &str) -> Device {
    Device {
        id: DeviceId::from_str(id).unwrap(),
        household_id: HouseholdId::from_str(HOUSEHOLD).unwrap(),
        label: "test device".into(),
        kind: vantyr_network_policy::DeviceKind::PersonalComputer,
        shared: true,
        default_profile: "restricted".into(),
        capabilities: [vantyr_network_policy::Capability::DomainFiltering]
            .into_iter()
            .collect(),
    }
}

fn context<'a>(
    now: DateTime<Utc>,
    device: &'a Device,
    action: vantyr_network_policy::Action,
    session: Option<&'a Session>,
) -> EvaluationContext<'a> {
    EvaluationContext {
        now,
        device,
        session,
        assignments: &[],
        connections: &[],
        action,
        heartbeat_ttl_secs: Config::heartbeat_ttl_secs(),
    }
}

#[test]
fn full_policy_roundtrips_exactly_and_keeps_original_publication_time() {
    let value = with_policy(local_config(), full_policy_json());
    let config = parse(&value).unwrap();
    let expected: Policy = serde_json::from_value(full_policy_json()).unwrap();
    assert_eq!(config.published_policy.as_ref(), Some(&expected));

    // A carried policy ignores `now`: no restart or reload can freshen it.
    let later = Utc::now() + Duration::days(30);
    let at = config.policy_at(later);
    assert_eq!(at, expected);
    assert_eq!(at.published_at, published_at());
    // The legacy accessor delegates to the same typed authority.
    assert_eq!(config.policy(later), at);

    // Canonical bytes (the digest input) are identical on both sides.
    let expected_bytes = serde_json::to_vec(&expected).unwrap();
    assert_eq!(serde_json::to_vec(&at).unwrap(), expected_bytes);
    let wire: serde_json::Value = serde_json::from_slice(&expected_bytes).unwrap();
    assert_eq!(
        wire["published_at"],
        serde_json::to_value(published_at()).unwrap()
    );
    assert_eq!(wire["revision"], serde_json::json!(7));
    assert_eq!(
        wire["device_profile_assignments"],
        full_policy_json()["device_profile_assignments"]
    );
}

#[test]
fn none_keeps_legacy_build_and_the_old_parse_cap() {
    let local = local_config();
    let config = parse(&local).unwrap();
    assert!(config.published_policy.is_none());
    let now = published_at();
    let policy = config.policy_at(now);
    assert_eq!(policy.published_at, now);
    assert_eq!(config.policy(now), policy);
    assert!(policy.person_rules.is_empty());
    assert!(policy.exceptions.is_empty());
    assert!(policy.baseline.is_empty());

    // A legacy document over 64 KiB is rejected even though the raw outer cap
    // is 128 KiB. Whitespace is enough to cross the boundary.
    let mut padded = String::from_utf8(serde_json::to_vec(&local).unwrap()).unwrap();
    padded.insert_str(padded.len() - 1, &" ".repeat(MAX_CONFIG_BYTES));
    assert!(padded.len() > MAX_CONFIG_BYTES);
    assert!(padded.len() <= MAX_OUTER_CONFIG_BYTES);
    assert!(
        Config::parse(padded.as_bytes()).is_err(),
        "legacy bytes over 64 KiB must still be rejected"
    );
    let over_outer = format!("{{\"a\":\"{}\"}}", "x".repeat(MAX_OUTER_CONFIG_BYTES));
    assert!(Config::parse(over_outer.as_bytes()).is_err());
}

#[test]
fn legacy_none_nil_household_keeps_omission_and_exact_64kib_boundary() {
    let mut local = local_config();
    local["household_id"] = serde_json::json!(NIL);
    assert!(local.get("published_policy").is_none());
    let mut bytes = serde_json::to_vec(&local).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("published_policy"));
    let config = Config::parse(&bytes).unwrap();
    assert!(config.published_policy.is_none());
    assert!(config.policy_at(published_at()).household_id.is_nil());

    // JSON trailing whitespace counts toward the raw legacy budget.
    bytes.resize(MAX_CONFIG_BYTES, b' ');
    assert_eq!(bytes.len(), MAX_CONFIG_BYTES);
    assert!(Config::parse(&bytes).is_ok());
    bytes.push(b' ');
    assert!(Config::parse(&bytes).is_err());

    // The legacy compatibility case never permits a nil carried authority.
    let mut carried = full_policy_json();
    carried["household_id"] = serde_json::json!(NIL);
    assert!(parse(&with_policy(local.clone(), carried)).is_err());
    assert!(parse(&with_policy(local, full_policy_json())).is_err());
}

#[test]
fn some_policy_makes_a_valid_over_64kib_outer_document_acceptable() {
    // Grow the carried policy to just under its own 64 KiB canonical budget.
    // Each borrow is scoped to one statement so the measurement can read the
    // whole document without overlapping a mutable borrow.
    let mut policy = full_policy_json();
    loop {
        let len = serde_json::to_vec(&policy).unwrap().len();
        if len > MAX_CONFIG_BYTES - 512 {
            break;
        }
        let n = policy["device_profiles"]["restricted"]
            .as_array()
            .unwrap()
            .len();
        policy["device_profiles"]["restricted"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "id": format!("bulk-{n}"),
                "effect": "deny",
                "matcher": { "domain_suffix": "blocked.example" },
                "schedule": null,
                "reason": "x".repeat(MAX_REASON_LEN)
            }));
    }
    let policy_len = serde_json::to_vec(&policy).unwrap().len();
    assert!(policy_len <= MAX_CONFIG_BYTES, "policy alone must fit");

    let value = with_policy(local_config(), policy);
    let mut raw = serde_json::to_vec(&value).unwrap();
    while raw.len() <= MAX_CONFIG_BYTES {
        raw.insert(raw.len() - 1, b' ');
    }
    assert!(raw.len() > MAX_CONFIG_BYTES);
    assert!(raw.len() <= MAX_OUTER_CONFIG_BYTES);

    let config = Config::parse(&raw).unwrap();
    assert!(config.published_policy.is_some());
    // The ordinary local half, measured with the policy removed, is small.
    let mut local: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    local.as_object_mut().unwrap().remove("published_policy");
    assert!(serde_json::to_vec(&local).unwrap().len() <= MAX_CONFIG_BYTES);
}

#[test]
fn policy_local_and_outer_budgets_are_independent() {
    // (1) The policy alone overflows, with an ordinary local config.
    let mut big = full_policy_json();
    while serde_json::to_vec(&big).unwrap().len() <= MAX_CONFIG_BYTES {
        let n = big["device_profiles"]["restricted"]
            .as_array()
            .unwrap()
            .len();
        big["device_profiles"]["restricted"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "id": format!("over-{n}"),
                "effect": "deny",
                "matcher": { "domain_suffix": "blocked.example" },
                "schedule": null,
                "reason": "y".repeat(MAX_REASON_LEN)
            }));
    }
    let value = with_policy(local_config(), big);
    assert!(serde_json::to_vec(&value).unwrap().len() <= MAX_OUTER_CONFIG_BYTES);
    assert!(
        parse(&value).is_err(),
        "a 64 KiB policy cannot be smuggled into a 128 KiB outer document"
    );

    // (2) The local half overflows while the policy itself is small. All known
    // fields stay inside their own count/string caps.
    let mut local = local_config();
    let mut devices = Vec::new();
    for i in 1..=256u32 {
        devices.push(serde_json::json!({
            "id": format!("{:08x}-{:04x}-{:04x}-{:04x}-{:012x}", i, i, i, i, i),
            "default_profile": "restricted",
            "label": "d".repeat(128)
        }));
    }
    local["devices"] = serde_json::json!(devices);
    let mut clients = Vec::new();
    for i in 1..=64u32 {
        clients.push(serde_json::json!({
            "id": format!("{:08x}-{:04x}-{:04x}-{:04x}-{:012x}", i + 1000, i, i, i, i),
            "token": format!("vantyr-proxy-bootstrap-token-{i:04}"),
            "device_id": format!("{:08x}-{:04x}-{:04x}-{:04x}-{:012x}", 1u32, 1, 1, 1, 1)
        }));
    }
    local["clients"] = serde_json::json!(clients);
    let mut destinations = Vec::new();
    for i in 0..64u32 {
        destinations.push(serde_json::json!({
            "host": format!("{}{}", "a".repeat(240), format!("d{i}.example")),
            "port": 20000 + i
        }));
    }
    local["destinations"] = serde_json::json!(destinations);
    let value = with_policy(local, full_policy_json());
    let raw = serde_json::to_vec(&value).unwrap();
    assert!(raw.len() <= MAX_OUTER_CONFIG_BYTES);
    assert!(
        parse(&value).is_err(),
        "oversize local half must be rejected"
    );

    // (3) The raw outer document alone is over 128 KiB.
    let over = format!("{{\"a\":\"{}\"}}", "x".repeat(MAX_OUTER_CONFIG_BYTES));
    assert!(Config::parse(over.as_bytes()).is_err());
}

#[test]
fn duplicate_assignments_must_equal_the_carried_map_and_no_second_authority() {
    let policy = full_policy_json();
    let carried = policy["device_profile_assignments"].clone();

    // Equal duplicate is accepted.
    let mut local = local_config();
    local["device_profile_assignments"] = carried.clone();
    assert!(parse(&with_policy(local, policy.clone())).is_ok());

    // A different explicit map is a contradictory second authority.
    let mut local = local_config();
    let mut conflicting = carried.clone();
    conflicting["by_device"][DEVICE_A] = serde_json::json!("fallback");
    local["device_profile_assignments"] = conflicting;
    assert!(parse(&with_policy(local, policy.clone())).is_err());

    // An explicit local map with no carried map is also a second authority.
    let mut no_map = policy.clone();
    no_map
        .as_object_mut()
        .unwrap()
        .remove("device_profile_assignments");
    let mut local = local_config();
    local["device_profile_assignments"] = carried;
    assert!(parse(&with_policy(local, no_map)).is_err());
}

#[test]
fn local_rule_bearing_data_cannot_contradict_the_carried_policy() {
    let mut local = local_config();
    local["profiles"]["restricted"] = serde_json::json!([
        { "effect": "allow", "match": { "type": "suffix", "value": "anything.example" } }
    ]);
    assert!(parse(&with_policy(local, full_policy_json())).is_err());

    // A duplicate outer metadata field is also rejected.
    for (field, wrong) in [
        ("policy_revision", serde_json::json!(8)),
        ("timezone", serde_json::json!("Australia/Sydney")),
        ("stale_after_secs", serde_json::json!(7200)),
        (
            "household_id",
            serde_json::json!("99999999-9999-9999-9999-999999999999"),
        ),
    ] {
        let mut local = local_config();
        local[field] = wrong;
        assert!(
            parse(&with_policy(local, full_policy_json())).is_err(),
            "outer {field} must match the carried policy"
        );
    }
}

#[test]
fn invalid_person_exception_and_http_rules_are_rejected_but_canonical_secrets_are_not() {
    // Nil person key, nil approver, nil scope and bad time ordering.
    fn nil_person(p: &mut serde_json::Value) {
        let mut m = serde_json::Map::new();
        m.insert(
            NIL.to_owned(),
            serde_json::json!([rule("p", "allow", "example", "p")]),
        );
        p["person_rules"] = serde_json::Value::Object(m);
    }
    fn nil_approver(p: &mut serde_json::Value) {
        p["exceptions"][0]["approver"] = serde_json::json!(NIL);
    }
    fn nil_scope(p: &mut serde_json::Value) {
        p["exceptions"][0]["scope"] = serde_json::json!({ "device": NIL });
    }
    fn bad_expiry(p: &mut serde_json::Value) {
        let approved = p["exceptions"][0]["approved_at"].clone();
        p["exceptions"][0]["expires_at"] = approved;
    }
    fn allow_baseline(p: &mut serde_json::Value) {
        p["baseline"][0]["effect"] = serde_json::json!("allow");
    }
    for mutate in [
        nil_person as fn(&mut serde_json::Value),
        nil_approver,
        nil_scope,
        bad_expiry,
        allow_baseline,
    ] {
        let mut policy = full_policy_json();
        mutate(&mut policy);
        assert!(parse(&with_policy(local_config(), policy)).is_err());
    }

    // Canonical HTTP bytes only. Aliases and noncanonical hosts are refused.
    for (host, path) in [
        ("Social.Example", "/feed"),
        ("social.example", "/exa%6Dple"),
        ("social.example", "/a/../b"),
        ("social.example", "/a%2Fb"),
    ] {
        let mut policy = full_policy_json();
        policy["device_profiles"]["restricted"][1]["matcher"] =
            serde_json::json!({ "http_path_exact": { "host": host, "path": path } });
        assert!(
            parse(&with_policy(local_config(), policy)).is_err(),
            "accepted {host}{path}"
        );
    }
    // A canonical path that looks like a secret is still an ordinary policy
    // rule: the shared HTTP helper has no export secret-marker restriction.
    assert!(parse(&with_policy(local_config(), full_policy_json())).is_ok());
}

#[test]
fn stale_policy_and_expired_exceptions_fail_closed_without_person_upgrade() {
    let now = Utc.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).unwrap();
    let mut policy = full_policy_json();
    // A fresh-looking allow in the device profile makes the stale gate visible.
    policy["device_profiles"]["restricted"][0]["effect"] = serde_json::json!("allow");
    policy["stale_after_secs"] = serde_json::json!(60);
    policy["published_at"] = serde_json::json!((now - Duration::hours(2)).to_rfc3339());
    let mut local = local_config();
    local["stale_after_secs"] = serde_json::json!(60);
    let config = parse(&with_policy(local, policy)).unwrap();
    let built = config.policy_at(now);
    assert_eq!(built.published_at, now - Duration::hours(2));
    let dev = device(DEVICE_A);
    let d = evaluate(
        &built,
        &context(
            now,
            &dev,
            vantyr_network_policy::Action::HttpRequest {
                host: "www.blocked.example".into(),
                path: "/".into(),
            },
            None,
        ),
    );
    assert!(!d.allow, "a stale snapshot must not introduce a new allow");
    assert_eq!(d.source, DecisionSource::StalePolicyFailClosed);

    // An expired exception cannot open a name, and an ASSERTED session must not
    // turn a person rule into a verified identity upgrade.
    let mut policy = full_policy_json();
    policy["published_at"] = serde_json::json!(now.to_rfc3339());
    policy["exceptions"][0]["approved_at"] =
        serde_json::json!((now - Duration::minutes(10)).to_rfc3339());
    policy["exceptions"][0]["expires_at"] =
        serde_json::json!((now - Duration::minutes(1)).to_rfc3339());
    let config = parse(&with_policy(local_config(), policy)).unwrap();
    let built = config.policy_at(now);
    let dev = device(DEVICE_A);
    let expired = evaluate(
        &built,
        &context(
            now,
            &dev,
            vantyr_network_policy::Action::HttpRequest {
                host: "games.example".into(),
                path: "/".into(),
            },
            None,
        ),
    );
    assert!(!expired.allow, "an expired exception must not allow");
    assert_ne!(expired.source, DecisionSource::AuthorizedException);

    let asserted = Session {
        id: SessionId::new_v4(),
        device_id: dev.id,
        verified_person: Some(vantyr_network_policy::PersonId::from_str(PERSON).unwrap()),
        source: SessionSource::ParentAssertion,
        assurance: Assurance::Asserted,
        started_at: now - Duration::minutes(1),
        expires_at: now + Duration::minutes(15),
        revoked: false,
    };
    let assignment = Assignment {
        id: AssignmentId::new_v4(),
        person_id: vantyr_network_policy::PersonId::from_str(PERSON).unwrap(),
        device_id: dev.id,
        role: AssignmentRole::Owner,
        active: true,
    };
    let mut ctx = context(
        now,
        &dev,
        vantyr_network_policy::Action::HttpRequest {
            host: "www.social.example".into(),
            path: "/".into(),
        },
        Some(&asserted),
    );
    ctx.assignments = std::slice::from_ref(&assignment);
    let asserted_decision = evaluate(&built, &ctx);
    assert_ne!(
        asserted_decision.effective_identity,
        EffectiveIdentity::VerifiedPerson(
            vantyr_network_policy::PersonId::from_str(PERSON).unwrap()
        ),
        "an assertion must not become a verified person"
    );
    assert_ne!(asserted_decision.source, DecisionSource::VerifiedPerson);
}

#[test]
fn carried_metadata_is_not_replaced_with_legacy_retention_or_default() {
    let mut policy = full_policy_json();
    policy
        .as_object_mut()
        .unwrap()
        .remove("device_profile_assignments");
    policy["event_retention_secs"] = serde_json::json!(3600);
    policy["default_effect"] = serde_json::json!("allow");
    let expected: Policy = serde_json::from_value(policy.clone()).unwrap();
    let config = parse(&with_policy(local_config(), policy)).unwrap();
    assert_eq!(config.policy_at(Utc::now()), expected);
}

#[test]
fn inner_managed_map_allows_obsolete_local_labels_without_a_duplicate_map() {
    let mut local = local_config();
    local["default_device_profile"] = serde_json::json!("obsolete");
    local["devices"][0]["default_profile"] = serde_json::json!("obsolete");
    local["clients"][0]["profile"] = serde_json::json!("obsolete");
    let config = parse(&with_policy(local, full_policy_json())).unwrap();
    assert!(config.device_profile_assignments.is_none());
    assert!(config
        .policy_at(Utc::now())
        .device_profile_assignments
        .is_some());
}

#[test]
fn programmatic_local_growth_cannot_bypass_the_independent_byte_budget() {
    let mut config = parse(&with_policy(local_config(), full_policy_json())).unwrap();
    let template = config.devices[0].clone();
    for index in 1..256u128 {
        let mut device = template.clone();
        device.id = vantyr_network_policy::DeviceId::from_u128(index).to_string();
        device.label = Some("d".repeat(128));
        config.devices.push(device);
    }
    assert_eq!(config.devices.len(), 256);
    assert!(
        config.validate().is_err(),
        "programmatic input must obey the local byte cap"
    );
}

#[test]
fn carried_policy_rejects_unknown_iana_zones_in_every_rule_layer() {
    let bad_schedule = serde_json::json!({
        "weekdays": [0, 1, 2, 3, 4, 5, 6],
        "start_minute": 0,
        "end_minute": 1440,
        "timezone": "Mars/Olympus_Mons"
    });
    for location in [
        "policy",
        "baseline",
        "unused_profile",
        "person",
        "exception",
    ] {
        let mut policy = full_policy_json();
        if location == "policy" {
            policy["timezone"] = serde_json::json!("Mars/Olympus_Mons");
        } else {
            let target = match location {
                "baseline" => &mut policy["baseline"][0],
                "unused_profile" => {
                    policy["device_profiles"]["unused"] = serde_json::json!([rule(
                        "unused-deny",
                        "deny",
                        "unused.example",
                        "unused"
                    )]);
                    &mut policy["device_profiles"]["unused"][0]
                }
                "person" => &mut policy["person_rules"][PERSON][0],
                _ => &mut policy["exceptions"][0]["rules"][0],
            };
            target["schedule"] = bad_schedule.clone();
        }
        let mut local = local_config();
        local["timezone"] = policy["timezone"].clone();
        assert!(parse(&with_policy(local, policy)).is_err());
    }
    let mut policy = full_policy_json();
    policy["baseline"][0]["schedule"] = serde_json::json!({
        "weekdays": [0, 1, 2, 3, 4, 5, 6],
        "start_minute": 0,
        "end_minute": 1440,
        "timezone": "Australia/Sydney"
    });
    let expected: Policy = serde_json::from_value(policy.clone()).unwrap();
    let config = parse(&with_policy(local_config(), policy)).unwrap();
    assert_eq!(config.policy_at(Utc::now()), expected);
}

/// Preserve duplicate keys as raw input: a Value roundtrip would erase the
/// attack before the typed deserializer ever sees it.
#[test]
fn raw_carried_policy_maps_reject_duplicates_and_typed_uuid_aliases() {
    let mut policy = full_policy_json();
    policy["device_profiles"]["restricted"] = serde_json::json!([]);
    let ordinary = serde_json::to_string(&with_policy(local_config(), policy)).unwrap();
    assert!(Config::parse(ordinary.as_bytes()).is_ok());
    let earlier_deny = serde_json::to_string(&vec![rule(
        "earlier-deny",
        "deny",
        "example",
        "must not be overwritten",
    )])
    .unwrap();
    let cases = [
        ordinary.replacen(
            "\"device_profiles\":{",
            &format!("\"device_profiles\":{{\"restricted\":{earlier_deny},"),
            1,
        ),
        ordinary.replacen(
            "\"person_rules\":{",
            &format!("\"person_rules\":{{\"{PERSON}\":{earlier_deny},"),
            1,
        ),
        ordinary.replacen(
            "\"person_rules\":{",
            &format!(
                "\"person_rules\":{{\"{}\":{earlier_deny},",
                PERSON.to_uppercase()
            ),
            1,
        ),
        ordinary.replacen(
            "\"by_device\":{",
            &format!("\"by_device\":{{\"{DEVICE_A}\":\"fallback\","),
            1,
        ),
        ordinary.replacen(
            "\"by_device\":{",
            &format!(
                "\"by_device\":{{\"{}\":\"fallback\",",
                DEVICE_A.to_uppercase()
            ),
            1,
        ),
    ];
    let retained = Config::parse(ordinary.as_bytes()).unwrap();
    let prior = retained.policy_at(Utc::now());
    for raw in cases {
        assert_ne!(raw, ordinary, "fixture must inject a raw duplicate");
        let bytes_before = raw.as_bytes().to_vec();
        assert!(Config::parse(raw.as_bytes()).is_err());
        assert_eq!(raw.as_bytes(), bytes_before);
        assert_eq!(retained.policy_at(Utc::now()), prior);
    }
    // Rejection occurs in parsing; no listener or LKG store is started here.
}
