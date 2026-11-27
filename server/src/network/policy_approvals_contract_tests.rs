//! Pure wire-contract tests for the closed approval management intents.
//!
//! No database, worker, runtime or seeded OIDC fixture is involved: these only
//! exercise serde deserialization and the early `validate_intent` guards.
//! Identity, timestamps, revision and status are server-owned, so every
//! caller-supplied attempt to assert them is a rejection, and every
//! out-of-bound intent is a bad request before any ledger work can begin.

use serde_json::{json, Value};
use uuid::Uuid;

use super::policy_approvals_dto::{
    ApprovalChangeResponse, ApproveExceptionBody, DetachApprovalsBody, DetachApprovalsResponse,
    RevokeApprovalBody,
};
use crate::error::ApiError;

const NIL: &str = "00000000-0000-0000-0000-000000000000";
const ORIGIN: &str = "550e8400-e29b-41d4-a716-446655440000";
const SUBJECT: &str = "550e8400-e29b-41d4-a716-446655440001";
const APPROVAL: &str = "550e8400-e29b-41d4-a716-446655440002";

// ─── Raw wire fixtures ───────────────────────────────────────────────────────

/// `RuleMatcher` is an externally tagged enum with `snake_case` variants, so a
/// domain-suffix matcher is `{"domain_suffix": "..."}` and `Effect::Deny` is
/// the bare string `"deny"`. All required struct members are present.
fn rule(id: &str) -> Value {
    json!({
        "id": id,
        "effect": "deny",
        "matcher": {"domain_suffix": "example.com"},
        "schedule": null,
        "reason": ""
    })
}

fn rules(count: usize) -> Vec<Value> {
    (0..count).map(|i| rule(&format!("rule-{i}"))).collect()
}

fn distinct_ids(count: usize) -> Vec<String> {
    (0..count)
        .map(|i| format!("00000000-0000-4000-8000-{i:012x}"))
        .collect()
}

/// `ExceptionScope` is externally tagged with `snake_case` variants. This is
/// the `Device(Uuid)` form; other variants are built explicitly in the tests.
fn approve_body() -> Value {
    json!({
        "origin_session_id": ORIGIN,
        "scope": {"device": SUBJECT},
        "rules": rules(1),
        "duration_secs": 3600u64,
        "expected_revision": 1u64
    })
}

fn detach_body() -> Value {
    json!({
        "expected_revision": 1u64,
        "approval_ids": [APPROVAL]
    })
}

fn with(base: &Value, field: &str, value: Value) -> Value {
    let mut object = base.as_object().expect("base is an object").clone();
    object.insert(field.to_owned(), value);
    Value::Object(object)
}

fn without(base: &Value, field: &str) -> Value {
    let mut object = base.as_object().expect("base is an object").clone();
    object.remove(field);
    Value::Object(object)
}

/// Fields that would assert who approved, when, for how long, at which
/// revision, or under which dashboard/OIDC identity. None belongs in a request
/// body: the server derives all of it under the household lock.
fn forged_authority_fields() -> Vec<(&'static str, Value)> {
    vec![
        ("id", json!(APPROVAL)),
        ("caller_id", json!(ORIGIN)),
        ("approver", json!(ORIGIN)),
        ("approver_id", json!(ORIGIN)),
        ("approved_by", json!(ORIGIN)),
        ("approved_at", json!("2030-01-01T00:00:00Z")),
        ("expires_at", json!("2030-01-02T00:00:00Z")),
        ("revoked_at", json!("2030-01-03T00:00:00Z")),
        ("origin_expires_at", json!("2030-01-04T00:00:00Z")),
        ("revision", json!(1u64)),
        ("household_id", json!(ORIGIN)),
        ("session_id", json!(ORIGIN)),
        ("dashboard_session_id", json!(7)),
        ("dashboard_user", json!(ORIGIN)),
        ("person_id", json!(ORIGIN)),
        ("binding_id", json!(ORIGIN)),
        ("binding_generation", json!(1)),
        ("device_enrollment_id", json!(ORIGIN)),
        ("origin_device_id", json!(ORIGIN)),
        ("verification_method", json!("oidc_session")),
        ("status", json!("approved")),
        ("enforced", json!(true)),
        ("applied", json!(true)),
    ]
}

// ─── Assertions ──────────────────────────────────────────────────────────────

fn assert_bad_request(result: Result<(), ApiError>) {
    match result {
        Err(ApiError::BadRequest(_)) => {}
        other => panic!("expected BadRequest, got {other:?}"),
    }
}

fn assert_ok(result: Result<(), ApiError>) {
    assert!(result.is_ok(), "expected Ok, got {result:?}");
}

fn approve(value: Value) -> Result<(), ApiError> {
    let body: ApproveExceptionBody =
        serde_json::from_value(value).expect("approve wire shape must parse");
    body.validate_intent()
}

fn detach(value: Value) -> Result<(), ApiError> {
    let body: DetachApprovalsBody =
        serde_json::from_value(value).expect("detach wire shape must parse");
    body.validate_intent()
}

fn assert_no_claim_keys(value: &Value) {
    let mut keys: Vec<&str> = value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert!(!keys.iter().any(|k| k.contains("applied")));
    assert!(!keys.iter().any(|k| k.contains("enforced")));
    assert!(!keys.iter().any(|k| k.contains("new")));

    let text = serde_json::to_string(value).unwrap();
    assert!(!text.contains("applied"));
    assert!(!text.contains("enforced"));
    assert!(!text.contains("new_revision"));
    assert!(!text.contains("revision_created"));
}

// ─── Authority forgery / closed bodies ──────────────────────────────────────

#[test]
fn approve_body_rejects_every_forged_approval_metadata_field() {
    let base = approve_body();
    let control: ApproveExceptionBody = serde_json::from_value(base.clone()).unwrap();
    assert_ok(control.validate_intent());

    for (field, value) in forged_authority_fields() {
        let wire = with(&base, field, value);
        assert!(
            serde_json::from_value::<ApproveExceptionBody>(wire.clone()).is_err(),
            "closed approve body accepted forged field {field}: {wire}"
        );
    }
}

#[test]
fn detach_body_rejects_every_forged_approval_metadata_field() {
    let base = detach_body();
    let control: DetachApprovalsBody = serde_json::from_value(base.clone()).unwrap();
    assert_ok(control.validate_intent());

    for (field, value) in forged_authority_fields() {
        let wire = with(&base, field, value);
        assert!(
            serde_json::from_value::<DetachApprovalsBody>(wire.clone()).is_err(),
            "closed detach body accepted forged field {field}: {wire}"
        );
    }
}

#[test]
fn revoke_body_is_closed_to_a_single_expected_revision() {
    let parsed: RevokeApprovalBody = serde_json::from_value(json!({"expected_revision": 7u64}))
        .expect("a bare expected_revision is the whole revoke contract");
    assert_eq!(parsed.expected_revision, 7);

    // Omission and a second target-looking field are both refused: there is no
    // implicit approval id and no caller-chosen identity on a revoke.
    for wire in [
        json!({}),
        json!({"expected_revision": 7u64, "approval_id": APPROVAL}),
    ] {
        assert!(
            serde_json::from_value::<RevokeApprovalBody>(wire.clone()).is_err(),
            "closed revoke body accepted {wire}"
        );
    }

    let base = json!({"expected_revision": 7u64});
    for (field, value) in forged_authority_fields() {
        let wire = with(&base, field, value);
        assert!(
            serde_json::from_value::<RevokeApprovalBody>(wire.clone()).is_err(),
            "closed revoke body accepted forged field {field}: {wire}"
        );
    }
}

// ─── Origin / scope ──────────────────────────────────────────────────────────

#[test]
fn approve_requires_non_nil_origin_and_scope_subject_for_all_scope_variants() {
    // Control: all three externally tagged scope variants parse and validate.
    for scope in [
        json!({"device": SUBJECT}),
        json!({"person": SUBJECT}),
        json!({"device_action": {"device_id": SUBJECT, "action": "dns"}}),
    ] {
        assert_ok(approve(with(&approve_body(), "scope", scope)));
    }

    // A nil origin or a nil subject in any variant is refused before any
    // ledger write. DeviceAction must be checked on its device_id, not merely
    // on the outer tag.
    let mut wires = vec![with(&approve_body(), "origin_session_id", json!(NIL))];
    for scope in [
        json!({"device": NIL}),
        json!({"person": NIL}),
        json!({"device_action": {"device_id": NIL, "action": "dns"}}),
    ] {
        wires.push(with(&approve_body(), "scope", scope));
    }
    for wire in wires {
        assert_bad_request(approve(wire));
    }
}

#[test]
fn approve_rejects_unrecognised_scope_and_matcher_wire_shapes() {
    // Do not silently coerce a wrong enum representation into a grant.
    for scope in [
        json!("device"),
        json!({"device": 5}),
        json!({"unknown": SUBJECT}),
        json!({"device_action": {"device_id": SUBJECT}}),
        json!({"device_action": {"device_id": SUBJECT, "action": "bogus"}}),
    ] {
        let wire = with(&approve_body(), "scope", scope);
        assert!(
            serde_json::from_value::<ApproveExceptionBody>(wire.clone()).is_err(),
            "approve accepted malformed scope {wire}"
        );
    }

    for matcher in [
        json!("domain_suffix"),
        json!({"domain_suffix": 42}),
        json!({"bogus": "example.com"}),
    ] {
        let mut wire_rules = rules(1);
        wire_rules[0]["matcher"] = matcher.clone();
        let wire = with(&approve_body(), "rules", json!(wire_rules));
        assert!(
            serde_json::from_value::<ApproveExceptionBody>(wire.clone()).is_err(),
            "approve accepted malformed matcher {wire}"
        );
    }
}

#[test]
fn approve_requires_all_fields_with_their_declared_types() {
    let base = approve_body();
    for wire in [
        without(&base, "origin_session_id"),
        without(&base, "scope"),
        without(&base, "rules"),
        without(&base, "duration_secs"),
        without(&base, "expected_revision"),
        with(&base, "origin_session_id", Value::Null),
        with(&base, "duration_secs", json!("3600")),
        with(&base, "expected_revision", json!(-1)),
        with(&base, "rules", json!({})),
    ] {
        assert!(
            serde_json::from_value::<ApproveExceptionBody>(wire.clone()).is_err(),
            "approve accepted malformed body {wire}"
        );
    }
}

// ─── Bounds ──────────────────────────────────────────────────────────────────

#[test]
fn approve_rejects_out_of_bounds_revision_duration_and_rule_count() {
    let base = approve_body();

    // expected_revision must be positive and fit the BIGINT storage column.
    assert_bad_request(approve(with(&base, "expected_revision", json!(0u64))));
    assert_bad_request(approve(with(
        &base,
        "expected_revision",
        json!(9_223_372_036_854_775_808u64), // i64::MAX + 1
    )));
    assert_ok(approve(with(
        &base,
        "expected_revision",
        json!(9_223_372_036_854_775_807u64), // i64::MAX
    )));

    // duration_secs is 1..=86400.
    assert_bad_request(approve(with(&base, "duration_secs", json!(0u64))));
    assert_bad_request(approve(with(&base, "duration_secs", json!(86_401u64))));
    assert_ok(approve(with(&base, "duration_secs", json!(1u64))));
    assert_ok(approve(with(&base, "duration_secs", json!(86_400u64))));

    // rules is 1..=128.
    assert_bad_request(approve(with(&base, "rules", json!(rules(0)))));
    assert_bad_request(approve(with(&base, "rules", json!(rules(129)))));
    assert_ok(approve(with(&base, "rules", json!(rules(128)))));
}

#[test]
fn detach_requires_unique_non_nil_bounded_ids_and_a_valid_revision() {
    let base = detach_body();

    assert_bad_request(detach(with(&base, "approval_ids", json!(distinct_ids(65)))));
    assert_ok(detach(with(&base, "approval_ids", json!(distinct_ids(64)))));
    assert_bad_request(detach(with(
        &base,
        "approval_ids",
        json!(Vec::<String>::new()),
    )));
    assert_bad_request(detach(with(
        &base,
        "approval_ids",
        json!([APPROVAL, APPROVAL]),
    )));
    assert_bad_request(detach(with(&base, "approval_ids", json!([NIL]))));
    assert_ok(detach(base.clone()));

    assert_bad_request(detach(with(&base, "expected_revision", json!(0u64))));
    assert_bad_request(detach(with(
        &base,
        "expected_revision",
        json!(9_223_372_036_854_775_808u64),
    )));
    assert_ok(detach(with(
        &base,
        "expected_revision",
        json!(9_223_372_036_854_775_807u64),
    )));
}

#[test]
fn detach_requires_both_declared_fields() {
    let base = detach_body();
    for wire in [
        without(&base, "expected_revision"),
        without(&base, "approval_ids"),
        with(&base, "expected_revision", Value::Null),
        with(&base, "approval_ids", Value::Null),
        with(&base, "approval_ids", json!("not-an-array")),
        with(&base, "approval_ids", json!([5])),
        with(&base, "expected_revision", json!(-1)),
    ] {
        assert!(
            serde_json::from_value::<DetachApprovalsBody>(wire.clone()).is_err(),
            "detach accepted malformed body {wire}"
        );
    }
}

// ─── Responses: saved proposals, not applied policy ─────────────────────────

#[test]
fn approval_change_response_reports_saved_noop_without_fabricated_revision_or_claims() {
    let response = ApprovalChangeResponse {
        approval_id: Uuid::parse_str(APPROVAL).unwrap(),
        revision: 9,
        body_sha256: "b".repeat(64),
        status: "saved",
        policy_changed: false,
        ledger_changed: false,
    };
    let value = serde_json::to_value(&response).unwrap();
    assert_eq!(value["approval_id"], json!(APPROVAL));
    assert_eq!(value["revision"], 9);
    assert_eq!(value["status"], "saved");
    assert_eq!(value["policy_changed"], false);
    assert_eq!(value["ledger_changed"], false);

    let mut keys: Vec<&str> = value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "approval_id",
            "body_sha256",
            "ledger_changed",
            "policy_changed",
            "revision",
            "status",
        ]
    );
    assert_no_claim_keys(&value);
}

#[test]
fn detach_response_reports_saved_noop_without_fabricated_revision_or_claims() {
    let ids = distinct_ids(2);
    let response = DetachApprovalsResponse {
        revision: 9,
        body_sha256: "c".repeat(64),
        status: "saved",
        detached_ids: ids.iter().map(|id| Uuid::parse_str(id).unwrap()).collect(),
        policy_changed: false,
    };
    let value = serde_json::to_value(&response).unwrap();
    assert_eq!(value["revision"], 9);
    assert_eq!(value["status"], "saved");
    assert_eq!(value["policy_changed"], false);
    assert_eq!(value["detached_ids"][0], json!(ids[0]));
    assert_eq!(value["detached_ids"][1], json!(ids[1]));

    let mut keys: Vec<&str> = value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "body_sha256",
            "detached_ids",
            "policy_changed",
            "revision",
            "status",
        ]
    );
    assert_no_claim_keys(&value);
}
