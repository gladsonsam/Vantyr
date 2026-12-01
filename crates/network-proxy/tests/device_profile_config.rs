//! Source tests for the optional device-layer profile assignments on the proxy
//! worker's validated config. These exercise only the public `Config` API and
//! the shared `vantyr_network_policy` engine: the worker carries the typed selector
//! losslessly, validates it, and never builds a parallel device map or a person
//! rule. The shared model/evaluator half lands in the DNS-led batch, so these
//! tests are written against that API without modifying it here.

use std::str::FromStr;

use chrono::{DateTime, Duration, TimeZone, Utc};
use vantyr_network_policy::{
    evaluate, requires_http_inspection, Action, Assignment, AssignmentId, AssignmentRole,
    Assurance, Capability, DecisionSource, Device, DeviceId, DeviceKind, DeviceProfileAssignments,
    Effect, EffectiveIdentity, EvaluationContext, HouseholdId, PersonId, Session, SessionId,
    SessionSource,
};
use vantyr_network_proxy::Config;

const HOUSEHOLD_ID: &str = "11111111-2222-3333-4444-555555555555";
const DEVICE_A: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
const DEVICE_B: &str = "bbbbbbbb-cccc-dddd-eeee-ffffffffffff";
const CLIENT_A: &str = "22222222-3333-4444-5555-666666666666";
const CLIENT_B: &str = "33333333-4444-5555-6666-777777777777";
const TOKEN_B: &str = "vantyr-proxy-bootstrap-token-0002";

/// The exact config that produced the frozen pre-feature policy bytes below.
const LEGACY: &str = r#"{
    "household_id": "11111111-2222-3333-4444-555555555555",
    "policy_revision": 4,
    "profiles": { "restricted": [
        { "effect": "deny", "match": { "type": "suffix", "value": "blocked.example" }, "reason": "blocked" }
    ]},
    "default_device_profile": "restricted",
    "devices": [{ "id": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee", "default_profile": "restricted" }],
    "clients": [{
        "id": "22222222-3333-4444-5555-666666666666",
        "token": "vantyr-proxy-bootstrap-token-0001",
        "device_id": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"
    }]
}"#;

/// Canonical `Policy` bytes before the optional field existed. `None` plus the
/// shared `skip_serializing_if` must keep this byte-for-byte identical.
const LEGACY_POLICY_BYTES: &str = concat!(
    r#"{"household_id":"11111111-2222-3333-4444-555555555555","revision":4,"baseline":[],"#,
    r#""device_profiles":{"restricted":[{"id":"restricted-0","effect":"deny","#,
    r#""matcher":{"domain_suffix":"blocked.example"},"schedule":null,"reason":"blocked"}]},"#,
    r#""person_rules":{},"exceptions":[],"default_effect":"deny","timezone":"UTC","#,
    r#""stale_after_secs":86400,"event_retention_secs":86400,"#,
    r#""published_at":"2026-01-01T00:00:00Z"}"#
);

fn fixed_now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
}

fn parse(value: &serde_json::Value) -> Result<Config, anyhow::Error> {
    Config::parse(&serde_json::to_vec(value).unwrap())
}

fn assignments<D: AsRef<str>, P: AsRef<str>>(
    entries: &[(D, P)],
    fallback: &str,
) -> serde_json::Value {
    let mut by_device = serde_json::Map::new();
    for (device, profile) in entries {
        by_device.insert(
            device.as_ref().to_owned(),
            serde_json::json!(profile.as_ref()),
        );
    }
    serde_json::json!({ "by_device": by_device, "fallback_profile": fallback })
}

fn default_assignments() -> serde_json::Value {
    assignments(&[(DEVICE_A, "open"), (DEVICE_B, "restricted")], "fallback")
}

/// LEGACY plus the profiles/devices needed to exercise a managed selection.
/// `open` is an allow-capable profile, `fallback` is deny-only.
fn managed_json(managed: serde_json::Value) -> serde_json::Value {
    let mut value: serde_json::Value = serde_json::from_str(LEGACY).unwrap();
    value["profiles"]["open"] = serde_json::json!([
        { "effect": "allow", "match": { "type": "suffix", "value": "open.example" }, "reason": "open" },
        { "effect": "allow", "match": { "type": "suffix", "value": "social.example" }, "reason": "social" },
        { "effect": "allow", "match": { "type": "http_path_exact", "host": "social.example", "path": "/feed" }, "reason": "feed" },
        { "effect": "deny", "match": { "type": "http_path_exact", "host": "social.example", "path": "/admin" }, "reason": "admin" },
        { "effect": "deny", "match": { "type": "http_path_prefix", "host": "social.example", "path": "/blocked" }, "reason": "blocked path" }
    ]);
    value["profiles"]["fallback"] = serde_json::json!([
        { "effect": "deny", "match": { "type": "suffix", "value": "example" }, "reason": "fallback" }
    ]);
    value["devices"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "id": DEVICE_B, "default_profile": "restricted"
        }));
    value["clients"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "id": CLIENT_B, "token": TOKEN_B, "device_id": DEVICE_B
        }));
    value["device_profile_assignments"] = managed;
    value
}

fn client<'a>(config: &'a Config, id: &str) -> &'a vantyr_network_proxy::ClientConfig {
    config.clients.iter().find(|c| c.id == id).unwrap()
}

fn ctx<'a>(now: DateTime<Utc>, device: &'a Device, action: Action) -> EvaluationContext<'a> {
    EvaluationContext {
        now,
        device,
        session: None,
        assignments: &[],
        connections: &[],
        action,
        heartbeat_ttl_secs: Config::heartbeat_ttl_secs(),
    }
}

fn stray_device() -> Device {
    Device {
        id: DeviceId::new_v4(),
        household_id: HouseholdId::from_str(HOUSEHOLD_ID).unwrap(),
        label: "unmanaged".into(),
        kind: DeviceKind::Tv,
        shared: true,
        default_profile: "restricted".into(),
        capabilities: [Capability::DomainFiltering].into_iter().collect(),
    }
}

#[test]
fn none_preserves_legacy_policy_bytes_and_omits_the_new_field() {
    let config = Config::parse(LEGACY.as_bytes()).unwrap();
    assert!(config.device_profile_assignments.is_none());
    let policy = config.policy(fixed_now());
    let bytes = serde_json::to_string(&policy).unwrap();
    assert_eq!(
        bytes, LEGACY_POLICY_BYTES,
        "None must not change canonical policy bytes"
    );
    let wire: serde_json::Value = serde_json::from_str(&bytes).unwrap();
    assert!(wire.get("device_profile_assignments").is_none());
    assert_eq!(policy.default_effect, Effect::Deny);
    assert!(policy.person_rules.is_empty());
    assert!(policy.exceptions.is_empty());

    // An explicit JSON null is the same first-class "no managed selection".
    let mut value: serde_json::Value = serde_json::from_str(LEGACY).unwrap();
    value["device_profile_assignments"] = serde_json::Value::Null;
    assert!(parse(&value).unwrap().device_profile_assignments.is_none());
}

#[test]
fn some_assignments_are_carried_losslessly_into_the_built_policy() {
    let value = managed_json(default_assignments());
    let config = parse(&value).unwrap();
    let expected = DeviceProfileAssignments {
        by_device: [
            (DeviceId::from_str(DEVICE_A).unwrap(), "open".to_owned()),
            (
                DeviceId::from_str(DEVICE_B).unwrap(),
                "restricted".to_owned(),
            ),
        ]
        .into_iter()
        .collect(),
        fallback_profile: "fallback".to_owned(),
    };
    assert_eq!(config.device_profile_assignments.as_ref(), Some(&expected));

    let policy = config.policy(fixed_now());
    assert_eq!(
        policy.device_profile_assignments.as_ref(),
        Some(&expected),
        "policy(now) must carry the exact typed value"
    );
    assert!(
        policy.validate_device_profile_assignments().is_ok(),
        "a config-accepted assignment set must pass the shared validator"
    );

    let wire: serde_json::Value =
        serde_json::from_str(&serde_json::to_string(&policy).unwrap()).unwrap();
    assert_eq!(
        wire["device_profile_assignments"], value["device_profile_assignments"],
        "the field must survive serialization untouched"
    );
    assert_eq!(wire["household_id"], serde_json::json!(HOUSEHOLD_ID));
    assert_eq!(wire["revision"], serde_json::json!(4));
    assert_eq!(wire["default_effect"], serde_json::json!("deny"));
    assert_eq!(wire["timezone"], serde_json::json!("UTC"));
    assert_eq!(wire["event_retention_secs"], serde_json::json!(86400));
}

#[test]
fn managed_selector_drives_http_connect_and_path_rules() {
    let config = parse(&managed_json(default_assignments())).unwrap();
    let policy = config.policy(fixed_now());
    let now = fixed_now();
    let device_a = config.device_for(client(&config, CLIENT_A));
    assert_eq!(device_a.default_profile, "restricted");

    // The managed map, not the local default, selects the device-layer rules.
    let http = evaluate(
        &policy,
        &ctx(
            now,
            &device_a,
            Action::HttpRequest {
                host: "www.open.example".into(),
                path: "/".into(),
            },
        ),
    );
    assert!(http.allow);
    assert_eq!(http.source, DecisionSource::DeviceDefault);
    assert_eq!(http.applied_rule.as_deref(), Some("open-0"));

    // CONNECT carries an authority but no path: the domain rule still applies
    // while HTTP-only path rules cannot fire on it.
    let connect_ctx = ctx(
        now,
        &device_a,
        Action::HttpConnect {
            host: "social.example".into(),
        },
    );
    let connect = evaluate(&policy, &connect_ctx);
    assert!(
        connect.allow,
        "an HTTP-only path rule must not block an opaque CONNECT"
    );
    assert_eq!(connect.applied_rule.as_deref(), Some("open-1"));
    assert!(
        requires_http_inspection(&policy, &connect_ctx),
        "path rules in the effective managed profile still need inspection"
    );

    // The very same path rule does fire on a real HTTP request.
    let admin = evaluate(
        &policy,
        &ctx(
            now,
            &device_a,
            Action::HttpRequest {
                host: "social.example".into(),
                path: "/admin".into(),
            },
        ),
    );
    assert!(!admin.allow);
    assert_eq!(admin.applied_rule.as_deref(), Some("open-3"));

    let prefix = evaluate(
        &policy,
        &ctx(
            now,
            &device_a,
            Action::HttpRequest {
                host: "social.example".into(),
                path: "/blocked/x".into(),
            },
        ),
    );
    assert!(!prefix.allow);
    assert_eq!(prefix.applied_rule.as_deref(), Some("open-4"));

    // A DNS name is never matched by the HTTP-only matchers, even though the
    // domain allow still gives the same allow outcome.
    let dns = evaluate(
        &policy,
        &ctx(
            now,
            &device_a,
            Action::DnsResolve {
                name: "social.example".into(),
            },
        ),
    );
    assert!(dns.allow);
    assert_eq!(dns.applied_rule.as_deref(), Some("open-1"));
}

#[test]
fn fallback_applies_to_unmapped_and_unknown_devices() {
    // DEVICE_B is configured but deliberately absent from the map.
    let config = parse(&managed_json(assignments(
        &[(DEVICE_A, "open")],
        "fallback",
    )))
    .unwrap();
    let policy = config.policy(fixed_now());
    let now = fixed_now();
    let action = || Action::HttpRequest {
        host: "www.fallback.example".into(),
        path: "/".into(),
    };

    let device_b = config.device_for(client(&config, CLIENT_B));
    assert_eq!(device_b.default_profile, "restricted");
    let mapped_out = evaluate(&policy, &ctx(now, &device_b, action()));
    assert!(!mapped_out.allow);
    assert_eq!(mapped_out.source, DecisionSource::DeviceDefault);
    assert_eq!(mapped_out.applied_rule.as_deref(), Some("fallback-0"));

    // A device with no inventory entry at all falls back too; its local
    // default profile is never used as a second, parallel selector.
    let stray = stray_device();
    let unknown = evaluate(&policy, &ctx(now, &stray, action()));
    assert!(!unknown.allow);
    assert_eq!(unknown.applied_rule.as_deref(), Some("fallback-0"));
}

#[test]
fn managed_profiles_do_not_create_person_or_adult_upgrade() {
    let config = parse(&managed_json(default_assignments())).unwrap();
    let policy = config.policy(fixed_now());
    assert!(policy.person_rules.is_empty());
    assert!(policy.exceptions.is_empty());
    assert!(!policy.device_profiles.contains_key("adult"));
    assert!(!policy.device_profiles.contains_key("verified_adult"));

    let now = fixed_now();
    let device_a = config.device_for(client(&config, CLIENT_A));
    let person: PersonId = PersonId::new_v4();
    let session = Session {
        id: SessionId::new_v4(),
        device_id: device_a.id,
        verified_person: Some(person),
        source: SessionSource::AgentOsUser,
        assurance: Assurance::Verified,
        started_at: now - Duration::minutes(1),
        expires_at: now + Duration::minutes(15),
        revoked: false,
    };
    let assignment = Assignment {
        id: AssignmentId::new_v4(),
        person_id: person,
        device_id: device_a.id,
        role: AssignmentRole::Owner,
        active: true,
    };
    let mut context = ctx(
        now,
        &device_a,
        Action::HttpRequest {
            host: "www.open.example".into(),
            path: "/".into(),
        },
    );
    context.session = Some(&session);
    context.assignments = std::slice::from_ref(&assignment);

    let decision = evaluate(&policy, &context);
    assert!(decision.allow);
    assert_eq!(
        decision.effective_identity,
        EffectiveIdentity::VerifiedPerson(person),
        "the person is genuinely verified, with an active assignment"
    );
    assert_eq!(
        decision.source,
        DecisionSource::DeviceDefault,
        "a verified person must not turn a managed device profile into a person rule"
    );
    assert_eq!(decision.applied_rule.as_deref(), Some("open-0"));
}

#[test]
fn rejects_unknown_profile_nil_device_oversize_and_bad_fallback() {
    // A mapped profile that is not defined locally.
    let bad = managed_json(assignments(&[(DEVICE_A, "missing")], "fallback"));
    assert!(parse(&bad).is_err(), "undefined mapped profile accepted");

    // A global household map may include devices served by another worker.
    // Validate every referenced profile without inventing a local Device.
    let other_worker = DeviceId::new_v4().to_string();
    let global = managed_json(assignments(&[(other_worker.as_str(), "open")], "fallback"));
    let config = parse(&global).expect("global map must carry losslessly through a local subset");
    let policy = config.policy(fixed_now());
    assert_eq!(
        policy
            .device_profile_assignments
            .as_ref()
            .unwrap()
            .by_device
            .len(),
        1
    );
    assert_eq!(
        config.devices.len(),
        2,
        "nonlocal bindings do not create local devices"
    );
    let local = config.device_for(client(&config, CLIENT_A));
    let decision = evaluate(
        &policy,
        &ctx(
            fixed_now(),
            &local,
            Action::HttpRequest {
                host: "www.fallback.example".into(),
                path: "/".into(),
            },
        ),
    );
    assert!(!decision.allow);
    assert_eq!(decision.applied_rule.as_deref(), Some("fallback-0"));
    let bad = managed_json(assignments(
        &[(other_worker.as_str(), "missing")],
        "fallback",
    ));
    assert!(
        parse(&bad).is_err(),
        "unused nonlocal profile reference escaped validation"
    );

    // The nil id is never a real device.
    let nil = DeviceId::nil().to_string();
    let bad = managed_json(assignments(&[(nil.as_str(), "open")], "fallback"));
    assert!(parse(&bad).is_err(), "nil mapped device accepted");

    // Fallback must be an existing, deny-only, well-formed profile name.
    let bad = managed_json(assignments(&[(DEVICE_A, "open")], "missing"));
    assert!(parse(&bad).is_err(), "undefined fallback accepted");
    let bad = managed_json(assignments(&[(DEVICE_A, "open")], "open"));
    assert!(parse(&bad).is_err(), "an allow-capable fallback accepted");
    let bad = managed_json(assignments(&[(DEVICE_A, "open")], "bad name!"));
    assert!(parse(&bad).is_err(), "malformed fallback name accepted");

    // Both mapped and fallback names are bounded to 64 bytes.
    let long = "a".repeat(65);
    let bad = managed_json(assignments(&[(DEVICE_A, long.as_str())], "fallback"));
    assert!(
        parse(&bad).is_err(),
        "oversize mapped profile name accepted"
    );
    let bad = managed_json(assignments(&[(DEVICE_A, "open")], long.as_str()));
    assert!(parse(&bad).is_err(), "oversize fallback name accepted");

    // The shared 256-entry cap applies to the complete household map.
    let many: Vec<(String, String)> = (0..257)
        .map(|_| (DeviceId::new_v4().to_string(), "open".to_owned()))
        .collect();
    let bad = managed_json(assignments(&many, "fallback"));
    assert!(parse(&bad).is_err(), "oversize assignment map accepted");
}

#[test]
fn managed_selection_bypasses_only_obsolete_local_profile_membership() {
    let mut value = managed_json(default_assignments());
    value["default_device_profile"] = serde_json::json!("former-default");
    value["devices"][0]["default_profile"] = serde_json::json!("former-device");
    value["clients"][0]["profile"] = serde_json::json!("former-client");
    let config = parse(&value).unwrap();
    let device = config.device_for(client(&config, CLIENT_A));
    assert!(
        evaluate(
            &config.policy(fixed_now()),
            &ctx(
                fixed_now(),
                &device,
                Action::HttpConnect {
                    host: "open.example".into(),
                }
            )
        )
        .allow
    );
    let mut legacy = value.clone();
    legacy
        .as_object_mut()
        .unwrap()
        .remove("device_profile_assignments");
    assert!(parse(&legacy).is_err());
    for path in ["default_device_profile", "device", "client"] {
        let mut invalid = value.clone();
        match path {
            "device" => invalid["devices"][0]["default_profile"] = serde_json::json!(""),
            "client" => invalid["clients"][0]["profile"] = serde_json::json!("x".repeat(129)),
            _ => invalid["default_device_profile"] = serde_json::json!(""),
        }
        assert!(parse(&invalid).is_err());
    }
}
