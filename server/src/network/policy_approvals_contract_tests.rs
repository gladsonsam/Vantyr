//! Pure wire-contract tests for the closed approval management intents.
//!
//! No database, worker, runtime or seeded OIDC fixture is involved: these only
//! exercise serde deserialization and the early `validate_intent` guards.
//! Identity, timestamps, revision and status are server-owned, so every
//! caller-supplied attempt to assert them is a rejection, and every
//! out-of-bound intent is a bad request before any ledger work can begin.

use serde_json::{json, Value};

use super::policy_approvals_dto::{ApproveExceptionBody, DetachApprovalsBody, RevokeApprovalBody};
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
        ("approval_id", json!(APPROVAL)),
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

// ─── Authority forgery / closed bodies ──────────────────────────────────────

#[test]
fn bodies_reject_forged_metadata_and_a_missing_revision() {
    fn accepts<T: serde::de::DeserializeOwned>(wire: Value) -> bool {
        serde_json::from_value::<T>(wire).is_ok()
    }
    assert_ok(approve(approve_body()));
    assert_ok(detach(detach_body()));

    type Accepts = fn(Value) -> bool;
    let bodies: [(&str, Value, Accepts); 3] = [
        ("approve", approve_body(), accepts::<ApproveExceptionBody>),
        ("detach", detach_body(), accepts::<DetachApprovalsBody>),
        (
            "revoke",
            json!({ "expected_revision": 7u64 }),
            accepts::<RevokeApprovalBody>,
        ),
    ];
    for (name, base, accepts) in bodies {
        assert!(accepts(base.clone()), "{name}");
        for (field, value) in forged_authority_fields() {
            assert!(
                !accepts(with(&base, field, value)),
                "{name} accepted forged field {field}"
            );
        }
        assert!(
            !accepts(without(&base, "expected_revision")),
            "{name} accepted a missing expected_revision"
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
