//! Independent SOURCE tests for the NEW `proxy_delivery` DTO module.
//!
//! These tests are authored but UNRUN and UNCOMPILED. They exercise only the
//! closed wire/boundary contract: strict nested decode, independent size caps,
//! caller-computed digest equality, explicit enabled/disabled attachment rules,
//! pure mutation/ack input validation and configuration bounds.
//!
//! NO runtime SET/RENEW service, CAS allocator, revision/generation minting,
//! database, socket or credential authority is simulated here. A successful
//! `validate()` means the DTO is well formed and internally consistent, not
//! that a controller approved anything or that a worker applied or enforced it.
//!
//! The digest literals below are ONE FIXED TEST STRING reused on both sides of
//! equality checks. This is a pure equality fixture, explicitly NOT a
//! cryptographic proof and NOT a claim that any real SHA-256 was computed.

use std::collections::BTreeMap;
use std::num::NonZeroU32;

use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use uuid::Uuid;
use vantyr_network_policy::{Effect, Policy, Rule, RuleMatcher, Schedule};
use vantyr_network_runtime::proxy_control::{
    AuthenticatedScope, ControlError, DesiredBody, DesiredInspection, ListenerSlot, PolicyRef,
    ReadRequest, ReadResponse, ReporterEpoch, RuntimeId, StoredDesired, AUDIENCE, KIND,
    MAX_DESIRED_BYTES, READ_COMMAND,
};
use vantyr_network_runtime::proxy_delivery::{
    decode_delivery, decode_mutation, decode_mutation_ack, DeliveryValidationContext,
    DesiredMutationAck, IntentLeaseBounds, MutationOperation, MutationOutcome,
    RuntimeDesiredMutation, RuntimePolicyAttachment, RuntimeReadDelivery, MAX_DELIVERY_BYTES,
    MAX_MUTATION_ACK_BYTES, MAX_POLICY_BYTES,
};

// ─── Pure fixtures ────────────────────────────────────────────────────────────

fn digest() -> String {
    "a".repeat(64)
}

fn uid(value: u128) -> RuntimeId {
    RuntimeId::from_u128(value)
}

fn now() -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000, 0).unwrap()
}

fn scope() -> AuthenticatedScope {
    AuthenticatedScope {
        household_id: uid(1),
        gateway_id: uid(2),
        credential_id: uid(3),
    }
}

fn policy() -> Policy {
    Policy {
        household_id: uid(1),
        revision: 1,
        baseline: vec![Rule {
            id: "delivery-baseline".into(),
            effect: Effect::Deny,
            matcher: RuleMatcher::HostExact("malware.fixture.invalid".into()),
            schedule: Some(Schedule {
                weekdays: vec![0, 1, 2, 3, 4, 5, 6],
                start_minute: 0,
                end_minute: 1440,
                timezone: "UTC".into(),
            }),
            reason: "delivery fixture".into(),
        }],
        device_profiles: BTreeMap::new(),
        person_rules: BTreeMap::new(),
        exceptions: vec![],
        default_effect: Effect::Deny,
        timezone: "UTC".into(),
        stale_after_secs: 3600,
        event_retention_secs: 86400,
        published_at: now(),
        device_profile_assignments: None,
    }
}

fn desired(enabled: bool) -> StoredDesired {
    StoredDesired {
        household_id: uid(1),
        gateway_id: uid(2),
        revision: 1,
        generation: uid(4),
        slot: ListenerSlot::Primary,
        desired: DesiredBody {
            enabled,
            policy_ref: if enabled {
                Some(PolicyRef {
                    revision: 1,
                    sha256: digest(),
                })
            } else {
                None
            },
            inspection: DesiredInspection::Off {},
        },
        desired_sha256: "b".repeat(64),
        updated_at: now() - Duration::seconds(1),
        valid_until: now() + Duration::seconds(30),
    }
}

fn read() -> ReadRequest {
    ReadRequest {
        audience: AUDIENCE.into(),
        command: READ_COMMAND.into(),
        kind: KIND.into(),
        household_id: uid(1),
        gateway_id: uid(2),
        worker_instance_id: uid(5),
    }
}

fn epoch() -> ReporterEpoch {
    ReporterEpoch {
        household_id: uid(1),
        gateway_id: uid(2),
        credential_id: uid(3),
        worker_instance_id: uid(5),
        desired_generation: uid(4),
        report_epoch: uid(6),
        issued_at: now(),
        lease_expires_at: now() + Duration::seconds(30),
    }
}

fn attachment() -> RuntimePolicyAttachment {
    let policy = policy();
    RuntimePolicyAttachment {
        schema_version: 1,
        original_published_at: policy.published_at,
        policy,
        body_sha256: digest(),
        authority_valid_until: now() + Duration::seconds(20),
    }
}

fn enabled_delivery() -> RuntimeReadDelivery {
    RuntimeReadDelivery {
        runtime: ReadResponse {
            desired: desired(true),
            epoch: epoch(),
        },
        policy: Some(attachment()),
    }
}

fn validate_with(
    delivery: &RuntimeReadDelivery,
    caller_digest: Option<&str>,
) -> Result<(), ControlError> {
    let request = read();
    delivery.validate(DeliveryValidationContext {
        request: &request,
        scope: scope(),
        now: now(),
        canonical_policy_sha256: caller_digest,
    })
}

fn delivery_bytes(delivery: &RuntimeReadDelivery) -> Vec<u8> {
    serde_json::to_vec(delivery).unwrap()
}

fn set_mutation() -> RuntimeDesiredMutation {
    RuntimeDesiredMutation::Set {
        request_id: uid(8),
        expected_revision: 1,
        desired: desired(true).desired,
    }
}

fn renew_mutation() -> RuntimeDesiredMutation {
    RuntimeDesiredMutation::Renew {
        request_id: uid(9),
        expected_revision: 1,
        expected_generation: uid(4),
        desired_sha256: digest(),
        requested_valid_for_secs: 120,
    }
}

fn bounds() -> IntentLeaseBounds {
    IntentLeaseBounds {
        max_intent_secs: NonZeroU32::new(300).unwrap(),
        set_intent_secs: NonZeroU32::new(60).unwrap(),
    }
}

fn ack(operation: MutationOperation, outcome: MutationOutcome) -> DesiredMutationAck {
    DesiredMutationAck {
        request_id: uid(8),
        operation,
        outcome,
        revision: 2,
        generation: uid(9),
        desired_sha256: digest(),
        updated_at: now() - Duration::seconds(40),
        // Historical expiry: shape-valid, deliberately NOT currently live.
        valid_until: now() - Duration::seconds(10),
    }
}

/// Build a fresh ack with explicit recorded fences, so each negative case stays
/// independent of any derive or Copy implementation on the DTO.
fn ack_with_fences(
    operation: MutationOperation,
    outcome: MutationOutcome,
    updated_at: DateTime<Utc>,
    valid_until: DateTime<Utc>,
) -> DesiredMutationAck {
    DesiredMutationAck {
        request_id: uid(8),
        operation,
        outcome,
        revision: 2,
        generation: uid(9),
        desired_sha256: digest(),
        updated_at,
        valid_until,
    }
}

// ─── Delivery: attachment presence, digest and publish-time ──────────────────

#[test]
fn enabled_delivery_requires_attachment_and_caller_computed_digest() {
    let mut delivery = enabled_delivery();
    assert!(validate_with(&delivery, Some(&digest())).is_ok());

    // Enabled with no attachment is not a valid delivery.
    delivery.policy = None;
    assert!(validate_with(&delivery, Some(&digest())).is_err());

    // A valid shape without the caller-computed canonical digest is refused:
    // two matching wire strings are never accepted as proof by themselves.
    let delivery = enabled_delivery();
    assert!(validate_with(&delivery, None).is_err());
    assert!(validate_with(&delivery, Some(&"c".repeat(64))).is_err());

    // Attachment digest and desired policy ref must both equal the caller digest.
    let mut delivery = enabled_delivery();
    delivery.policy.as_mut().unwrap().body_sha256 = "d".repeat(64);
    assert!(validate_with(&delivery, Some(&digest())).is_err());

    let mut delivery = enabled_delivery();
    delivery
        .runtime
        .desired
        .desired
        .policy_ref
        .as_mut()
        .unwrap()
        .sha256 = "e".repeat(64);
    assert!(validate_with(&delivery, Some(&digest())).is_err());
}

#[test]
fn delivery_preserves_original_publish_time_and_attachment_schema() {
    let original = policy().published_at;
    let delivery = enabled_delivery();
    assert_eq!(
        delivery.policy.as_ref().unwrap().original_published_at,
        original
    );
    assert!(validate_with(&delivery, Some(&digest())).is_ok());

    // Rewriting the publish time, including to the delivery time, is refused.
    let mut delivery = enabled_delivery();
    delivery.policy.as_mut().unwrap().original_published_at = now() + Duration::seconds(1);
    assert!(validate_with(&delivery, Some(&digest())).is_err());

    // Only schema version 1 is admitted; nothing defaults.
    for bad_schema in [0_u32, 2] {
        let mut delivery = enabled_delivery();
        delivery.policy.as_mut().unwrap().schema_version = bad_schema;
        assert!(validate_with(&delivery, Some(&digest())).is_err());
    }
}

#[test]
fn disabled_delivery_forbids_any_attachment() {
    let mut delivery = RuntimeReadDelivery {
        runtime: ReadResponse {
            desired: desired(false),
            epoch: epoch(),
        },
        policy: None,
    };
    assert!(validate_with(&delivery, None).is_ok());
    assert!(validate_with(&delivery, Some(&digest())).is_ok());

    delivery.policy = Some(attachment());
    assert!(validate_with(&delivery, Some(&digest())).is_err());
}

#[test]
fn delivery_rejects_typed_policy_household_and_revision_mismatch() {
    let mut delivery = enabled_delivery();
    delivery.policy.as_mut().unwrap().policy.household_id = uid(99);
    assert_eq!(
        validate_with(&delivery, Some(&digest())),
        Err(ControlError::ScopeMismatch)
    );

    let mut delivery = enabled_delivery();
    delivery.policy.as_mut().unwrap().policy.revision = 2;
    assert_eq!(
        validate_with(&delivery, Some(&digest())),
        Err(ControlError::InvalidRevision)
    );
}

#[test]
fn delivery_rejects_stale_authority_and_foreign_scope() {
    let mut delivery = enabled_delivery();
    delivery.policy.as_mut().unwrap().authority_valid_until = now();
    assert!(validate_with(&delivery, Some(&digest())).is_err());

    let mut delivery = enabled_delivery();
    let desired_cap = delivery.runtime.desired.valid_until + Duration::seconds(1);
    delivery.policy.as_mut().unwrap().authority_valid_until = desired_cap;
    assert!(validate_with(&delivery, Some(&digest())).is_err());

    let mut delivery = enabled_delivery();
    let epoch_cap = delivery.runtime.epoch.lease_expires_at + Duration::seconds(1);
    delivery.policy.as_mut().unwrap().authority_valid_until = epoch_cap;
    assert!(validate_with(&delivery, Some(&digest())).is_err());

    let mut delivery = enabled_delivery();
    delivery.runtime.desired.valid_until = now();
    assert!(validate_with(&delivery, Some(&digest())).is_err());

    // Exact scope/epoch/desired checks remain the existing ReadResponse checks.
    let mut delivery = enabled_delivery();
    delivery.runtime.desired.household_id = uid(99);
    assert!(validate_with(&delivery, Some(&digest())).is_err());

    let mut delivery = enabled_delivery();
    delivery.runtime.epoch.desired_generation = uid(99);
    assert!(validate_with(&delivery, Some(&digest())).is_err());

    let mut request = read();
    request.command = "read_policy".into();
    let result = delivery.validate(DeliveryValidationContext {
        request: &request,
        scope: scope(),
        now: now(),
        canonical_policy_sha256: Some(&digest()),
    });
    assert!(result.is_err());
}

// ─── Delivery: decode caps and strict nested shapes ──────────────────────────

#[test]
fn decode_delivery_enforces_independent_raw_and_canonical_bounds() {
    let valid = enabled_delivery();
    assert!(decode_delivery(&delivery_bytes(&valid)).is_ok());

    // Raw aggregate cap is checked before any parsing.
    assert_eq!(
        decode_delivery(&vec![b' '; MAX_DELIVERY_BYTES + 1]).err(),
        Some(ControlError::BodyTooLarge)
    );

    // Canonical typed Policy cap is independent: raw stays under 96 KiB while
    // the canonical policy alone crosses 64 KiB. The whole candidate is refused.
    let mut large = policy();
    large.baseline[0].reason = "x".repeat(MAX_POLICY_BYTES + 1);
    let mut delivery = enabled_delivery();
    delivery.policy.as_mut().unwrap().policy = large;
    let raw = delivery_bytes(&delivery);
    assert!(
        raw.len() <= MAX_DELIVERY_BYTES,
        "raw cap must not be the trigger"
    );
    assert!(decode_delivery(&raw).is_err());
    assert_eq!(
        validate_with(&delivery, Some(&digest())),
        Err(ControlError::BodyTooLarge)
    );
}

/// A delivery JSON carrying every nested strict-adapter shape so each nested
/// type can be probed for unknown members independently.
fn rich_delivery_json() -> Value {
    let mut value = serde_json::to_value(enabled_delivery()).unwrap();
    let policy = &mut value["policy"]["policy"];
    policy["device_profiles"]["family"] = json!([{
        "id": "family-rule",
        "effect": "deny",
        "matcher": {"domain_suffix": "social.fixture.invalid"},
        "schedule": {
            "weekdays": [0], "start_minute": 0, "end_minute": 60, "timezone": "UTC"
        },
        "reason": "family"
    }]);
    policy["device_profile_assignments"] = json!({
        "by_device": {},
        "fallback_profile": "family"
    });
    policy["exceptions"] = json!([{
        "id": Uuid::from_u128(10).to_string(),
        "approver": Uuid::from_u128(11).to_string(),
        "approved_at": now(),
        "scope": {"device": Uuid::from_u128(12).to_string()},
        "rules": [],
        "expires_at": now() + Duration::seconds(60),
        "revoked_at": null
    }]);
    value
}

fn reject_unknown_at(path: &[&str]) {
    let mut value = rich_delivery_json();
    let pointer = format!("/{}", path.join("/"));
    let cursor = value.pointer_mut(&pointer).expect("known fixture path");
    cursor
        .as_object_mut()
        .expect("fixture object")
        .insert("unexpected_authority_field".into(), json!(true));
    let bytes = serde_json::to_vec(&value).unwrap();
    assert!(
        decode_delivery(&bytes).is_err(),
        "unknown field at {path:?} was accepted"
    );
}

#[test]
fn decode_delivery_rejects_unknown_members_in_every_nested_policy_shape() {
    // Reuse the same closed shape, one injected member per nested type.
    let control = rich_delivery_json();
    assert!(decode_delivery(&serde_json::to_vec(&control).unwrap()).is_ok());

    reject_unknown_at(&["policy", "policy"]); // Policy
    reject_unknown_at(&["policy", "policy", "device_profiles", "family", "0"]); // Rule
    reject_unknown_at(&[
        "policy",
        "policy",
        "device_profiles",
        "family",
        "0",
        "matcher",
    ]); // Matcher
    reject_unknown_at(&[
        "policy",
        "policy",
        "device_profiles",
        "family",
        "0",
        "schedule",
    ]); // Schedule
    reject_unknown_at(&["policy", "policy", "exceptions", "0"]); // Exception
    reject_unknown_at(&["policy", "policy", "exceptions", "0", "scope"]); // ExceptionScope
    reject_unknown_at(&["policy", "policy", "device_profile_assignments"]); // Assignments
}

#[test]
fn decode_delivery_rejects_duplicate_maps_and_typed_uuid_aliases() {
    let delivery = enabled_delivery();
    let raw = serde_json::to_string(&delivery).unwrap();

    // Two identical typed map keys must not silently replace the first value.
    let duplicate_profile = raw.replace(
        "\"device_profiles\":{}",
        "\"device_profiles\":{\"family\":[],\"family\":[]}",
    );
    assert_ne!(duplicate_profile, raw);
    assert!(decode_delivery(duplicate_profile.as_bytes()).is_err());

    // A UUID and its uppercase spelling are the SAME typed person key.
    let id = Uuid::from_u128(0xabcde);
    let alias = id.to_string().to_uppercase();
    assert_ne!(
        alias,
        id.to_string(),
        "fixture must use a distinct typed alias"
    );
    let duplicate_person = raw.replace(
        "\"person_rules\":{}",
        &format!("\"person_rules\":{{\"{id}\":[],\"{alias}\":[]}}"),
    );
    assert_ne!(duplicate_person, raw);
    assert!(decode_delivery(duplicate_person.as_bytes()).is_err());

    let rich = serde_json::to_string(&rich_delivery_json()).unwrap();
    let duplicate_device = rich.replace(
        "\"by_device\":{}",
        &format!("\"by_device\":{{\"{id}\":\"family\",\"{alias}\":\"other\"}}"),
    );
    assert_ne!(duplicate_device, rich);
    assert!(decode_delivery(duplicate_device.as_bytes()).is_err());
}

#[test]
fn decode_delivery_rejects_unknown_wrapper_and_control_members() {
    let mut value = serde_json::to_value(enabled_delivery()).unwrap();
    value["grant_installed"] = json!(true);
    assert!(decode_delivery(&serde_json::to_vec(&value).unwrap()).is_err());

    let mut value = serde_json::to_value(enabled_delivery()).unwrap();
    value["policy"]["authority_grant"] = json!("self-issued");
    assert!(decode_delivery(&serde_json::to_vec(&value).unwrap()).is_err());

    let mut value = serde_json::to_value(enabled_delivery()).unwrap();
    value["runtime"]["desired"]["listener_url"] = json!("https://untrusted.fixture.invalid");
    assert!(decode_delivery(&serde_json::to_vec(&value).unwrap()).is_err());

    let mut value = serde_json::to_value(enabled_delivery()).unwrap();
    value["runtime"]["epoch"]["verified"] = json!(true);
    assert!(decode_delivery(&serde_json::to_vec(&value).unwrap()).is_err());
}

// ─── Mutation: explicit, caller-bounded input validation only ────────────────

#[test]
fn intent_lease_bounds_require_positive_configured_values() {
    assert!(bounds().validate().is_ok());

    let mut equal = bounds();
    equal.set_intent_secs = equal.max_intent_secs;
    assert!(equal.validate().is_ok());

    // set duration above max is refused, never silently clamped.
    let mut invalid = bounds();
    invalid.set_intent_secs = NonZeroU32::new(301).unwrap();
    assert!(invalid.validate().is_err());
}

#[test]
fn set_mutation_rejects_nil_zero_and_contradictory_desired() {
    assert!(set_mutation().validate(bounds()).is_ok());

    let mut nil_id = set_mutation();
    if let RuntimeDesiredMutation::Set { request_id, .. } = &mut nil_id {
        *request_id = RuntimeId::nil();
    }
    assert!(nil_id.validate(bounds()).is_err());

    for revision in [0_i64, -1] {
        let mut bad = set_mutation();
        if let RuntimeDesiredMutation::Set {
            expected_revision, ..
        } = &mut bad
        {
            *expected_revision = revision;
        }
        assert!(bad.validate(bounds()).is_err());
    }

    // Enabled without a policy ref, and disabled with one, are both refused.
    let mut enabled_without_ref = set_mutation();
    if let RuntimeDesiredMutation::Set { desired, .. } = &mut enabled_without_ref {
        desired.policy_ref = None;
    }
    assert!(enabled_without_ref.validate(bounds()).is_err());

    let mut disabled_with_ref = set_mutation();
    if let RuntimeDesiredMutation::Set { desired, .. } = &mut disabled_with_ref {
        desired.enabled = false;
    }
    assert!(disabled_with_ref.validate(bounds()).is_err());

    // Managed inspection still needs non-nil, non-duplicate device ids.
    let mut nil_device = set_mutation();
    if let RuntimeDesiredMutation::Set { desired, .. } = &mut nil_device {
        desired.inspection = DesiredInspection::Managed {
            device_ids: vec![RuntimeId::nil()],
            expected_ca_sha256: "c".repeat(64),
        };
    }
    assert!(nil_device.validate(bounds()).is_err());
}

#[test]
fn renew_mutation_rejects_zero_overmax_bad_digest_and_nil_generation() {
    assert!(renew_mutation().validate(bounds()).is_ok());

    let mut zero = renew_mutation();
    if let RuntimeDesiredMutation::Renew {
        requested_valid_for_secs,
        ..
    } = &mut zero
    {
        *requested_valid_for_secs = 0;
    }
    assert!(zero.validate(bounds()).is_err());

    let mut over = renew_mutation();
    if let RuntimeDesiredMutation::Renew {
        requested_valid_for_secs,
        ..
    } = &mut over
    {
        *requested_valid_for_secs = 301;
    }
    assert!(over.validate(bounds()).is_err());

    let mut bad_digest = renew_mutation();
    if let RuntimeDesiredMutation::Renew { desired_sha256, .. } = &mut bad_digest {
        *desired_sha256 = "NOT-A-DIGEST".into();
    }
    assert!(bad_digest.validate(bounds()).is_err());

    let mut nil_generation = renew_mutation();
    if let RuntimeDesiredMutation::Renew {
        expected_generation,
        ..
    } = &mut nil_generation
    {
        *expected_generation = RuntimeId::nil();
    }
    assert!(nil_generation.validate(bounds()).is_err());
}

#[test]
fn decode_mutation_enforces_raw_cap_and_closed_operation_shape() {
    assert!(decode_mutation(&serde_json::to_vec(&set_mutation()).unwrap()).is_ok());
    assert!(decode_mutation(&serde_json::to_vec(&renew_mutation()).unwrap()).is_ok());

    assert_eq!(
        decode_mutation(&vec![b' '; MAX_DESIRED_BYTES + 1]).err(),
        Some(ControlError::BodyTooLarge)
    );

    let mut unknown_operation = serde_json::to_value(set_mutation()).unwrap();
    unknown_operation["operation"] = json!("resume");
    assert!(decode_mutation(&serde_json::to_vec(&unknown_operation).unwrap()).is_err());

    let mut unknown_field = serde_json::to_value(renew_mutation()).unwrap();
    unknown_field["applied"] = json!(true);
    assert!(decode_mutation(&serde_json::to_vec(&unknown_field).unwrap()).is_err());

    let mut missing = serde_json::to_value(renew_mutation()).unwrap();
    missing.as_object_mut().unwrap().remove("desired_sha256");
    assert!(decode_mutation(&serde_json::to_vec(&missing).unwrap()).is_err());
}

// ─── Compact ack: shape-only validation; no freshening in the DTO ────────────

#[test]
fn ack_validate_accepts_historical_expiry_but_rejects_bad_shape() {
    // The recorded ack stays acceptable as a historical receipt; validation is
    // shape-only and does not claim the intent is currently live or applied.
    let historical = ack(MutationOperation::Set, MutationOutcome::Changed);
    assert!(historical.valid_until < now());
    assert!(historical.validate().is_ok());

    let inverted = ack_with_fences(
        MutationOperation::Set,
        MutationOutcome::Changed,
        now() - Duration::seconds(40),
        now() - Duration::seconds(40),
    );
    assert!(inverted.validate().is_err());

    let mut nil_id = ack(MutationOperation::Set, MutationOutcome::Changed);
    nil_id.request_id = RuntimeId::nil();
    assert!(nil_id.validate().is_err());

    let mut bad_revision = ack(MutationOperation::Set, MutationOutcome::Changed);
    bad_revision.revision = 0;
    assert!(bad_revision.validate().is_err());

    let mut bad_digest = ack(MutationOperation::Set, MutationOutcome::Changed);
    bad_digest.desired_sha256 = "zz".into();
    assert!(bad_digest.validate().is_err());
}

#[test]
fn ack_validate_enforces_operation_outcome_pairs() {
    for (operation, outcome, valid) in [
        (MutationOperation::Set, MutationOutcome::Changed, true),
        (MutationOperation::Set, MutationOutcome::Unchanged, true),
        (MutationOperation::Renew, MutationOutcome::Renewed, true),
        (MutationOperation::Set, MutationOutcome::Renewed, false),
        (MutationOperation::Renew, MutationOutcome::Changed, false),
        (MutationOperation::Renew, MutationOutcome::Unchanged, false),
    ] {
        let result = ack(operation, outcome).validate();
        assert_eq!(
            result.is_ok(),
            valid,
            "unexpected operation/outcome pair acceptance"
        );
    }
}

#[test]
fn decode_mutation_ack_enforces_cap_and_preserves_recorded_timestamps() {
    let original = ack(MutationOperation::Renew, MutationOutcome::Renewed);
    let bytes = serde_json::to_vec(&original).unwrap();
    let decoded = decode_mutation_ack(&bytes).unwrap();
    // A replay of a compact ack keeps its ORIGINAL recorded fences; the DTO
    // never freshens them and makes no service/epoch claim.
    assert_eq!(decoded.updated_at, original.updated_at);
    assert_eq!(decoded.valid_until, original.valid_until);
    assert_eq!(decoded.revision, original.revision);
    assert_eq!(decoded.generation, original.generation);

    assert_eq!(
        decode_mutation_ack(&vec![b' '; MAX_MUTATION_ACK_BYTES + 1]).err(),
        Some(ControlError::BodyTooLarge)
    );

    let mut unknown = serde_json::to_value(&original).unwrap();
    unknown["listener_running"] = json!(true);
    assert!(decode_mutation_ack(&serde_json::to_vec(&unknown).unwrap()).is_err());

    let mut bad_outcome = serde_json::to_value(&original).unwrap();
    bad_outcome["outcome"] = json!("applied");
    assert!(decode_mutation_ack(&serde_json::to_vec(&bad_outcome).unwrap()).is_err());
}
