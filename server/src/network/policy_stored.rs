//! The one canonical structural decoder for immutable stored policy bytes.
//!
//! Dashboard current/history/diff reads, scoped worker reads and the approval
//! ledger path all decode a stored row through [`decode_stored_policy`]. It is a
//! pure structural check: typed schema, immutable metadata (household, revision,
//! publication time), exact canonical bytes, content digest and the full
//! internal structural validator. It deliberately has no caller-supplied
//! "authority" flag. Structural reconstruction cannot be downgraded by a
//! caller claiming a weaker layer set, and never supplies live authority:
//! serving or applying content still requires the locked service checks.
//!
//! Nothing in this module checks live approval state. An expired, revoked or
//! otherwise stale historical approval is still readable as stored content;
//! whether it may be applied is a separate decision made by the locked service.

use chrono::{DateTime, Utc};
use uuid::Uuid;
use vantyr_network_policy::Policy;

use crate::error::{ApiError, ApiResult};

use super::policy_dto::{
    build_authorized_policy, canonical_bytes, digest, PolicyDraft, PolicyField, MAX_POLICY_BYTES,
    POLICY_SCHEMA_VERSION,
};

/// Decode one stored policy row into the typed `Policy` it commits to.
///
/// The public `build_policy` guards stay closed to caller-supplied person,
/// exception and HTTP-path layers. This decoder reconstructs stored structure
/// with the internal builder and requires exact bytes and digest; it does not
/// authorize a caller to publish or apply the reconstructed policy.
/// Errors are `409`, matching the worker/approval contract; dashboard callers
/// map them to their own `404` read contract.
pub(super) fn decode_stored_policy(
    stored: &[u8],
    schema_version: i32,
    stored_published_at: DateTime<Utc>,
    checksum: &str,
    household_id: Uuid,
    revision: i64,
) -> ApiResult<Policy> {
    if schema_version != POLICY_SCHEMA_VERSION || stored.len() > MAX_POLICY_BYTES {
        return Err(ApiError::conflict("unsupported stored policy body"));
    }
    let policy: Policy = serde_json::from_slice(stored)
        .map_err(|_| ApiError::conflict("stored policy body is invalid"))?;
    if policy.household_id != household_id
        || policy.revision != revision as u64
        || policy.published_at.timestamp_micros() != stored_published_at.timestamp_micros()
    {
        return Err(ApiError::conflict("stored policy metadata mismatch"));
    }
    let draft = PolicyDraft {
        baseline: policy.baseline.clone(),
        device_profiles: policy.device_profiles.clone(),
        person_rules: PolicyField::present(policy.person_rules.clone()),
        exceptions: PolicyField::present(policy.exceptions.clone()),
        default_effect: policy.default_effect,
        timezone: policy.timezone.clone(),
        stale_after_secs: policy.stale_after_secs,
        event_retention_secs: policy.event_retention_secs,
        expected_revision: None,
        device_profile_assignments: policy.device_profile_assignments.clone(),
    };
    let checked =
        build_authorized_policy(draft, household_id, policy.revision, policy.published_at)
            .map_err(|_| ApiError::conflict("stored policy content is unsupported"))?;
    let canonical = canonical_bytes(&checked)?;
    if canonical != stored || digest(&canonical) != checksum {
        return Err(ApiError::conflict("stored policy integrity mismatch"));
    }
    Ok(checked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use vantyr_network_policy::{Effect, Exception, ExceptionScope, Rule, RuleMatcher};

    fn rule(id: &str, effect: Effect, matcher: RuleMatcher) -> Rule {
        Rule {
            id: id.into(),
            effect,
            matcher,
            schedule: None,
            reason: String::new(),
        }
    }

    /// A valid stored body whose only exception has already expired. It was
    /// written through the internal builder and is still structurally readable.
    fn historical_policy(hid: Uuid, revision: u64, published_at: DateTime<Utc>) -> Policy {
        let draft = PolicyDraft {
            baseline: vec![rule(
                "safety",
                Effect::Deny,
                RuleMatcher::DomainSuffix("bad.example".into()),
            )],
            device_profiles: std::collections::BTreeMap::new(),
            person_rules: PolicyField::present(std::collections::BTreeMap::new()),
            exceptions: PolicyField::present(vec![Exception {
                id: "historical-allow".into(),
                approver: Uuid::new_v4(),
                approved_at: published_at - Duration::hours(3),
                scope: ExceptionScope::Device(Uuid::new_v4()),
                rules: vec![rule(
                    "historical-rule",
                    Effect::Allow,
                    RuleMatcher::DomainSuffix("school.example".into()),
                )],
                expires_at: published_at - Duration::hours(1),
                revoked_at: None,
            }]),
            default_effect: Effect::Deny,
            timezone: "UTC".into(),
            stale_after_secs: 3600,
            event_retention_secs: 86400,
            expected_revision: None,
            device_profile_assignments: None,
        };
        build_authorized_policy(draft, hid, revision, published_at).unwrap()
    }

    fn fixture() -> (
        Uuid,
        i64,
        DateTime<Utc>,
        DateTime<Utc>,
        Vec<u8>,
        String,
        Policy,
    ) {
        let hid = Uuid::new_v4();
        let revision = 7i64;
        let published = Utc::now() - Duration::days(400);
        let db_time = DateTime::<Utc>::from_timestamp_micros(published.timestamp_micros()).unwrap();
        let policy = historical_policy(hid, revision as u64, published);
        let bytes = canonical_bytes(&policy).unwrap();
        let checksum = digest(&bytes);
        (hid, revision, published, db_time, bytes, checksum, policy)
    }

    #[test]
    fn rejects_invalid_metadata() {
        let (hid, revision, _, db_time, bytes, checksum, _) = fixture();
        assert!(decode_stored_policy(
            &bytes,
            POLICY_SCHEMA_VERSION,
            db_time,
            &checksum,
            hid,
            revision
        )
        .is_ok());

        assert!(matches!(
            decode_stored_policy(
                &bytes,
                POLICY_SCHEMA_VERSION + 1,
                db_time,
                &checksum,
                hid,
                revision
            ),
            Err(ApiError::Conflict(msg)) if msg == "unsupported stored policy body"
        ));
        assert!(matches!(
            decode_stored_policy(
                &bytes,
                POLICY_SCHEMA_VERSION,
                db_time,
                &checksum,
                Uuid::new_v4(),
                revision
            ),
            Err(ApiError::Conflict(msg)) if msg == "stored policy metadata mismatch"
        ));
        assert!(decode_stored_policy(
            &bytes,
            POLICY_SCHEMA_VERSION,
            db_time,
            &checksum,
            hid,
            revision + 1
        )
        .is_err());
        assert!(decode_stored_policy(
            &bytes,
            POLICY_SCHEMA_VERSION,
            db_time + Duration::microseconds(1),
            &checksum,
            hid,
            revision
        )
        .is_err());
        assert!(
            decode_stored_policy(&bytes, POLICY_SCHEMA_VERSION, db_time, &checksum, hid, -1)
                .is_err()
        );
    }

    #[test]
    fn rejects_noncanonical_bytes_and_digest_mismatch() {
        let (hid, revision, _, db_time, bytes, _, policy) = fixture();

        // A digest over mutated bytes cannot make non-canonical bytes valid:
        // the rebuilt policy must reproduce the exact stored serialisation.
        let mut value = serde_json::to_value(&policy).unwrap();
        value["unrecognized_contract"] = serde_json::json!({"allow": true});
        let mutated = serde_json::to_vec(&value).unwrap();
        assert!(matches!(
            decode_stored_policy(
                &mutated,
                POLICY_SCHEMA_VERSION,
                db_time,
                &digest(&mutated),
                hid,
                revision
            ),
            Err(ApiError::Conflict(msg)) if msg == "stored policy integrity mismatch"
        ));

        // Trailing whitespace changes the bytes without changing the model.
        let mut spaced = bytes.clone();
        spaced.push(b' ');
        assert!(decode_stored_policy(
            &spaced,
            POLICY_SCHEMA_VERSION,
            db_time,
            &digest(&spaced),
            hid,
            revision
        )
        .is_err());

        // Canonical bytes with a wrong checksum remain unreadable.
        assert!(matches!(
            decode_stored_policy(
                &bytes,
                POLICY_SCHEMA_VERSION,
                db_time,
                "incorrect",
                hid,
                revision
            ),
            Err(ApiError::Conflict(msg)) if msg == "stored policy integrity mismatch"
        ));
    }

    #[test]
    fn rejects_structural_invalidity_even_with_a_matching_digest() {
        let (hid, revision, _, db_time, _, _, policy) = fixture();

        let mut value = serde_json::to_value(&policy).unwrap();
        value["default_effect"] = serde_json::json!("allow");
        let bad_effect = serde_json::to_vec(&value).unwrap();
        assert!(matches!(
            decode_stored_policy(
                &bad_effect,
                POLICY_SCHEMA_VERSION,
                db_time,
                &digest(&bad_effect),
                hid,
                revision
            ),
            Err(ApiError::Conflict(msg)) if msg == "stored policy content is unsupported"
        ));

        let mut value = serde_json::to_value(&policy).unwrap();
        value["exceptions"][0]["expires_at"] = value["exceptions"][0]["approved_at"].clone();
        let bad_exception = serde_json::to_vec(&value).unwrap();
        assert!(decode_stored_policy(
            &bad_exception,
            POLICY_SCHEMA_VERSION,
            db_time,
            &digest(&bad_exception),
            hid,
            revision
        )
        .is_err());

        let mut value = serde_json::to_value(&policy).unwrap();
        value["baseline"][0]["matcher"] = serde_json::json!({"category": "ads"});
        let bad_matcher = serde_json::to_vec(&value).unwrap();
        assert!(decode_stored_policy(
            &bad_matcher,
            POLICY_SCHEMA_VERSION,
            db_time,
            &digest(&bad_matcher),
            hid,
            revision
        )
        .is_err());
    }

    #[test]
    fn decodes_valid_historical_exception_without_live_approval() {
        let (hid, revision, published, db_time, bytes, checksum, original) = fixture();
        assert_eq!(original.exceptions.len(), 1);
        assert!(
            !original.exceptions[0].valid_at(Utc::now()),
            "fixture approval is historical and must be expired now"
        );

        let decoded = decode_stored_policy(
            &bytes,
            POLICY_SCHEMA_VERSION,
            db_time,
            &checksum,
            hid,
            revision,
        )
        .unwrap();
        assert_eq!(decoded, original);
        assert_eq!(decoded.exceptions[0].id, "historical-allow");
        assert_eq!(
            decoded.published_at.timestamp_micros(),
            published.timestamp_micros()
        );
    }
}
