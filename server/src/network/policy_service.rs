//! Atomic transitions for versioned policy, desired assignment and scoped
//! worker retrieval.
//!
//! Publishing and rollback take the household lock, allocate a strictly
//! increasing revision, INSERT an immutable row and prune only unpinned old
//! rows. Both are SAVED PROPOSALS: no applied/enforced state and no ack path
//! exists here. Worker retrieval uses the same household -> gateway -> cred
//! lock order as heartbeats and never returns a token-bearing payload.

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use sqlx::PgPool;
use uuid::Uuid;
use vantyr_network_policy::Policy;

use crate::error::{ApiError, ApiResult};

use super::gateway_db;
use super::policy_dto::{
    build_policy, canonical_bytes, digest, valid_revision, validate_device_profile_assignments,
    DesiredPolicy, DesiredPolicyBody, PolicyDraft, PolicyReadResponse, PublishResponse,
    RollbackBody, POLICY_SCHEMA_VERSION,
};
use super::{db, gateway_auth, policy_db, policy_dto};

fn worker_auth_error() -> ApiError {
    ApiError::Status(
        StatusCode::UNAUTHORIZED,
        "invalid gateway credential".to_string(),
    )
}

fn scoped_not_found() -> ApiError {
    ApiError::not_found("gateway not found in this household")
}

/// Decode stored bytes through the current typed draft validator. Never use
/// a partly decoded or corrupted head to decide that managed selection is off.
fn checked_stored_policy(
    stored: &[u8],
    schema_version: i32,
    stored_published_at: DateTime<Utc>,
    checksum: &str,
    household_id: Uuid,
    revision: i64,
) -> ApiResult<Policy> {
    if schema_version != POLICY_SCHEMA_VERSION || stored.len() > policy_dto::MAX_POLICY_BYTES {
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
        person_rules: policy.person_rules.clone(),
        exceptions: policy.exceptions.clone(),
        default_effect: policy.default_effect,
        timezone: policy.timezone.clone(),
        stale_after_secs: policy.stale_after_secs,
        event_retention_secs: policy.event_retention_secs,
        expected_revision: None,
        device_profile_assignments: policy.device_profile_assignments.clone(),
    };
    let checked = build_policy(draft, household_id, policy.revision, policy.published_at)
        .map_err(|_| ApiError::conflict("stored policy content is unsupported"))?;
    let canonical = canonical_bytes(&checked)?;
    if canonical != stored || digest(&canonical) != checksum {
        return Err(ApiError::conflict("stored policy integrity mismatch"));
    }
    Ok(checked)
}

/// Deletion guard called inside the existing household-locked transaction.
/// Check every current/desired-pinned body before trusting any assignment key;
/// corrupted or partly decoded JSON must never look like an unassigned device.
/// Stream one bounded policy body at a time rather than buffering all pins.
pub(super) async fn require_device_unreferenced_in_policies_on_conn(
    tx: &mut sqlx::PgConnection,
    household_id: Uuid,
    device_id: Uuid,
) -> ApiResult<()> {
    let mut rows = sqlx::query_as::<_, (i64, Vec<u8>, i32, DateTime<Utc>, String)>(
        "SELECT p.revision, p.body, p.schema_version, p.published_at, p.body_sha256 \
         FROM network_policies p WHERE p.household_id = $1 \
         AND (p.revision = (SELECT MAX(revision) FROM network_policies WHERE household_id = $1) \
              OR EXISTS (SELECT 1 FROM network_gateway_desired_policy d \
                         WHERE d.household_id = $1 AND d.revision = p.revision)) \
         ORDER BY p.revision",
    )
    .bind(household_id)
    .fetch(&mut *tx);
    let mut referenced = false;
    while let Some((revision, bytes, schema, published_at, checksum)) = rows.try_next().await? {
        let policy = checked_stored_policy(
            &bytes,
            schema,
            published_at,
            &checksum,
            household_id,
            revision,
        )?;
        referenced |= policy
            .device_profile_assignments
            .as_ref()
            .is_some_and(|assignments| assignments.by_device.contains_key(&device_id));
    }
    if referenced {
        return Err(ApiError::conflict(
            "device has current or desired policy profile assignments; unassign and update desired policies first",
        ));
    }
    Ok(())
}

/// Is the current head revision server-managed? Read under the caller's
/// household lock so the transition decision sees the same snapshot as CAS.
/// A missing or malformed head is a conflict, never a silent legacy fallback.
async fn current_managed_on_conn(
    tx: &mut sqlx::PgConnection,
    household_id: Uuid,
    current: i64,
) -> ApiResult<bool> {
    if current <= 0 {
        return Ok(false);
    }
    let Some((stored, schema_version, published_at, checksum)) =
        policy_db::policy_body_on_conn(&mut *tx, household_id, current).await?
    else {
        return Err(ApiError::conflict("current policy revision vanished"));
    };
    let policy = checked_stored_policy(
        &stored,
        schema_version,
        published_at,
        &checksum,
        household_id,
        current,
    )?;
    Ok(policy.device_profile_assignments.is_some())
}

/// State machine for managed assignments across publish and rollback.
/// `None -> None` keeps the old token-optional behaviour. Enabling, editing or
/// unassigning under a managed state needs an explicit matching CAS token.
/// A managed head can never silently drop back to local profile selection.
fn enforce_assignment_transition(
    current: i64,
    current_managed: bool,
    incoming_managed: bool,
    expected_revision: Option<u64>,
) -> ApiResult<()> {
    if current_managed && !incoming_managed {
        return Err(ApiError::conflict(
            "managed device-profile assignments cannot be disabled by omission or rollback",
        ));
    }
    if current > 0 && (current_managed || incoming_managed) {
        let Some(expected) = expected_revision else {
            return Err(ApiError::conflict(
                "expected_revision is required when device-profile assignments are present",
            ));
        };
        if expected as i64 != current {
            return Err(ApiError::conflict("expected revision is stale"));
        }
        return Ok(());
    }
    if let Some(expected) = expected_revision {
        if expected as i64 != current {
            return Err(ApiError::conflict("expected revision is stale"));
        }
    }
    Ok(())
}

/// Inventory membership for every managed device, checked inside the locked
/// transaction so CAS and the target check see the same household snapshot.
/// Runtime SQL is used instead of an offline `query!` macro so this slice needs
/// no new `.sqlx` metadata.
async fn validate_assignment_devices_on_conn(
    tx: &mut sqlx::PgConnection,
    household_id: Uuid,
    policy: &Policy,
) -> ApiResult<()> {
    let Some(assignments) = policy.device_profile_assignments.as_ref() else {
        return Ok(());
    };
    if assignments.by_device.is_empty() {
        return Ok(());
    }
    let device_ids: Vec<Uuid> = assignments.by_device.keys().copied().collect();
    let found = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*)::bigint FROM network_devices WHERE household_id = $1 AND id = ANY($2::uuid[])",
    )
    .bind(household_id)
    .bind(&device_ids)
    .fetch_one(&mut *tx)
    .await?;
    if found != device_ids.len() as i64 {
        return Err(ApiError::bad_request(
            "device profile assignment target is not in this household inventory",
        ));
    }
    Ok(())
}

/// Save a new policy revision. The household comes from the path; revision and
/// published_at are server-assigned. A stale `expected_revision` yields 409;
/// once managed assignments are on either side a matching token is mandatory,
/// while legacy `None -> None` clients keep the old token-optional behaviour.
pub async fn publish(
    pool: &PgPool,
    actor: Uuid,
    household_id: Uuid,
    draft: PolicyDraft,
    now: DateTime<Utc>,
) -> ApiResult<PublishResponse> {
    // Capture the concurrency token before the draft is consumed. Revision 1
    // here is only a validation probe; the stored revision is allocated under
    // the household lock. The token is never accepted as a revision to store.
    let expected_revision = draft.expected_revision;
    let incoming_managed = draft.device_profile_assignments.is_some();
    let mut policy = build_policy(draft, household_id, 1, now)?;

    let mut tx = pool.begin().await?;
    db::lock_household(&mut tx, household_id).await?;
    let current = policy_db::current_revision_on_conn(&mut tx, household_id).await?;
    let current_managed = current_managed_on_conn(&mut tx, household_id, current).await?;
    enforce_assignment_transition(
        current,
        current_managed,
        incoming_managed,
        expected_revision,
    )?;
    let revision = current
        .checked_add(1)
        .ok_or_else(|| ApiError::conflict("policy revision counter exhausted"))?;
    policy.revision = revision as u64;
    policy.published_at = now;
    // The final candidate is checked while the household lock and CAS guard
    // it: profile references are already validated by build_policy, and every
    // device target must still exist in this household's inventory.
    validate_assignment_devices_on_conn(&mut tx, household_id, &policy).await?;
    let bytes = canonical_bytes(&policy)?;
    if bytes.len() > policy_dto::MAX_POLICY_BYTES {
        return Err(ApiError::bad_request("canonical policy exceeds 64 KiB"));
    }
    let checksum = digest(&bytes);
    policy_db::insert_policy(
        &mut tx,
        household_id,
        revision,
        POLICY_SCHEMA_VERSION,
        &bytes,
        &checksum,
        "publish",
        None,
        now,
        actor,
    )
    .await?;
    policy_db::prune_history_on_conn(&mut tx, household_id, policy_dto::MAX_POLICY_HISTORY).await?;
    tx.commit().await?;
    Ok(PublishResponse {
        revision: revision as u64,
        body_sha256: checksum,
        status: "saved",
    })
}

/// Restore prior content as a NEW monotonic revision. Nothing is reset; the
/// source revision remains recorded as provenance, while its payload follows
/// the normal bounded-history retention policy.
pub async fn rollback(
    pool: &PgPool,
    actor: Uuid,
    household_id: Uuid,
    body: RollbackBody,
    now: DateTime<Utc>,
) -> ApiResult<PublishResponse> {
    if !valid_revision(body.source_revision) {
        return Err(ApiError::bad_request(
            "source_revision is outside its bound",
        ));
    }
    if let Some(expected) = body.expected_revision {
        if !valid_revision(expected) {
            return Err(ApiError::bad_request(
                "expected_revision is outside its bound",
            ));
        }
    }
    let source = body.source_revision as i64;

    let mut tx = pool.begin().await?;
    db::lock_household(&mut tx, household_id).await?;
    if !policy_db::policy_exists_on_conn(&mut tx, household_id, source).await? {
        return Err(ApiError::not_found(
            "policy revision not found in this household",
        ));
    }
    let current = policy_db::current_revision_on_conn(&mut tx, household_id).await?;

    let Some((stored, schema_version, published_at, checksum)) =
        policy_db::policy_body_on_conn(&mut tx, household_id, source).await?
    else {
        return Err(ApiError::not_found(
            "policy revision not found in this household",
        ));
    };
    let mut policy = checked_stored_policy(
        &stored,
        schema_version,
        published_at,
        &checksum,
        household_id,
        source,
    )?;

    let current_managed = current_managed_on_conn(&mut tx, household_id, current).await?;
    let incoming_managed = policy.device_profile_assignments.is_some();
    // Managed head -> source without managed assignments would silently restore
    // local profile selection; that needs a separate explicit disable contract.
    enforce_assignment_transition(
        current,
        current_managed,
        incoming_managed,
        body.expected_revision,
    )?;

    let revision = current
        .checked_add(1)
        .ok_or_else(|| ApiError::conflict("policy revision counter exhausted"))?;
    policy.revision = revision as u64;
    policy.published_at = now;
    // Rollback never resurrects unverifiable grants.
    policy.person_rules.clear();
    policy.exceptions.clear();
    validate_device_profile_assignments(&policy)?;
    validate_assignment_devices_on_conn(&mut tx, household_id, &policy).await?;
    let bytes = canonical_bytes(&policy)?;
    if bytes.len() > policy_dto::MAX_POLICY_BYTES {
        return Err(ApiError::bad_request("canonical policy exceeds 64 KiB"));
    }
    let checksum = digest(&bytes);
    policy_db::insert_policy(
        &mut tx,
        household_id,
        revision,
        POLICY_SCHEMA_VERSION,
        &bytes,
        &checksum,
        "rollback",
        Some(source),
        now,
        actor,
    )
    .await?;
    policy_db::prune_history_on_conn(&mut tx, household_id, policy_dto::MAX_POLICY_HISTORY).await?;
    tx.commit().await?;
    Ok(PublishResponse {
        revision: revision as u64,
        body_sha256: checksum,
        status: "saved",
    })
}

/// Save (propose) a desired revision for an active gateway in the same
/// household and of the gateway's own stored kind. No applied/enforced state
/// is written and no acknowledgement endpoint is exposed in this slice.
pub async fn set_desired(
    pool: &PgPool,
    actor: Uuid,
    household_id: Uuid,
    gateway_id: Uuid,
    body: DesiredPolicyBody,
) -> ApiResult<DesiredPolicy> {
    if !valid_revision(body.revision) {
        return Err(ApiError::bad_request("revision is outside its bound"));
    }
    let mut tx = pool.begin().await?;
    // Global h -> g lock order, then the policy row is read in the same tx.
    if !gateway_db::lock_household_and_gateway(&mut tx, household_id, gateway_id).await? {
        return Err(scoped_not_found());
    }
    let Some(kind) =
        gateway_db::active_gateway_kind_on_conn(&mut tx, household_id, gateway_id).await?
    else {
        return Err(scoped_not_found());
    };
    let revision = body.revision as i64;
    // Re-pinning an old revision is not a blind pointer write. Validate the
    // full typed stored policy, its schema/digest/canonical bytes and every
    // managed device against current inventory before it can become desired.
    // Otherwise a deleted device could be revived by pinning an old policy.
    let Some((stored, schema_version, published_at, checksum)) =
        policy_db::policy_body_on_conn(&mut tx, household_id, revision).await?
    else {
        return Err(ApiError::not_found(
            "policy revision not found in this household",
        ));
    };
    let policy = checked_stored_policy(
        &stored,
        schema_version,
        published_at,
        &checksum,
        household_id,
        revision,
    )?;
    let current = policy_db::current_revision_on_conn(&mut tx, household_id).await?;
    if current_managed_on_conn(&mut tx, household_id, current).await?
        && policy.device_profile_assignments.is_none()
    {
        return Err(ApiError::conflict(
            "managed device-profile assignments cannot be disabled by selecting a legacy revision",
        ));
    }
    validate_device_profile_assignments(&policy)?;
    validate_assignment_devices_on_conn(&mut tx, household_id, &policy).await?;
    policy_db::upsert_desired(&mut tx, household_id, gateway_id, &kind, revision, actor).await?;
    let desired = policy_db::get_desired_on_conn(&mut tx, household_id, gateway_id)
        .await?
        .ok_or_else(scoped_not_found)?;
    tx.commit().await?;
    Ok(desired)
}

/// Scoped worker retrieval. The bearer credential must be active, unrevoked,
/// in the exact household/gateway/kind it claims, carry the explicit
/// `read_policy` command and hold no cookie or dashboard session.
pub async fn read_policy(
    pool: &PgPool,
    bearer: Option<&str>,
    body: super::policy_dto::ReadPolicyBody,
    now: DateTime<Utc>,
) -> ApiResult<PolicyReadResponse> {
    let (credential_id, secret) =
        gateway_auth::parse_bearer(bearer).ok_or_else(worker_auth_error)?;
    if body.audience != gateway_auth::AUDIENCE || body.command != gateway_auth::COMMAND_READ_POLICY
    {
        return Err(worker_auth_error());
    }
    let kind = super::gateway_dto::normalize_kind(&body.kind).map_err(|_| worker_auth_error())?;

    let mut tx = pool.begin().await?;
    if !gateway_db::lock_household_and_gateway(&mut tx, body.household_id, body.gateway_id).await? {
        return Err(worker_auth_error());
    }
    let Some(cred) = gateway_db::auth_credential_scoped(
        &mut tx,
        credential_id,
        body.household_id,
        body.gateway_id,
        &kind,
    )
    .await?
    else {
        return Err(worker_auth_error());
    };
    if !gateway_auth::verify_secret(secret, &cred.secret_hash) {
        return Err(worker_auth_error());
    }
    if cred.revoked_at.is_some()
        || cred.gateway_revoked_at.is_some()
        || !cred.gateway_enabled
        || cred.expires_at <= now
        || cred.audience != gateway_auth::AUDIENCE
        || !cred
            .allowed_commands
            .iter()
            .any(|c| c == gateway_auth::COMMAND_READ_POLICY)
    {
        return Err(worker_auth_error());
    }
    gateway_db::mark_credential_used(&mut tx, cred.id).await?;

    let Some(desired) =
        policy_db::get_desired_on_conn(&mut tx, cred.household_id, cred.gateway_id).await?
    else {
        return Err(ApiError::not_found(
            "no policy assigned to this gateway in this household",
        ));
    };
    if desired.kind != kind {
        return Err(worker_auth_error());
    }
    let Some((stored, schema_version, _db_published_at, body_sha256)) =
        policy_db::policy_body_on_conn(&mut tx, cred.household_id, desired.revision).await?
    else {
        return Err(ApiError::not_found(
            "no policy assigned to this gateway in this household",
        ));
    };
    if schema_version != POLICY_SCHEMA_VERSION {
        return Err(ApiError::not_found("unsupported stored policy schema"));
    }
    let policy: vantyr_network_policy::Policy =
        serde_json::from_slice(&stored).map_err(|e| ApiError::Internal(e.into()))?;
    if policy.household_id != cred.household_id || policy.revision != desired.revision as u64 {
        return Err(ApiError::not_found(
            "no policy assigned to this gateway in this household",
        ));
    }
    tx.commit().await?;
    Ok(PolicyReadResponse {
        gateway_id: cred.gateway_id,
        revision: policy.revision,
        original_published_at: policy.published_at,
        schema_version,
        policy,
        body_sha256,
    })
}

#[cfg(test)]
mod managed_storage_tests {
    use super::*;

    #[test]
    fn stored_policy_integrity_prevents_downgrade_by_partial_decode_or_corruption() {
        let household = Uuid::new_v4();
        let now = Utc::now();
        let draft: PolicyDraft = serde_json::from_value(serde_json::json!({
            "baseline":[],"device_profiles":{"limited":[]},
            "default_effect":"deny","timezone":"UTC",
            "stale_after_secs":3600,"event_retention_secs":86400,
            "device_profile_assignments":{"by_device":{},"fallback_profile":"limited"}
        }))
        .unwrap();
        let policy = build_policy(draft, household, 1, now).unwrap();
        let bytes = canonical_bytes(&policy).unwrap();
        let checksum = digest(&bytes);
        let db_time = DateTime::<Utc>::from_timestamp_micros(now.timestamp_micros()).unwrap();
        let round_trip = checked_stored_policy(
            &bytes,
            POLICY_SCHEMA_VERSION,
            db_time,
            &checksum,
            household,
            1,
        )
        .unwrap();
        assert_eq!(
            round_trip.published_at, now,
            "database precision must not freshen or rewrite policy age"
        );
        assert!(
            checked_stored_policy(&bytes, POLICY_SCHEMA_VERSION, now, &checksum, household, 1)
                .is_ok()
        );
        assert!(checked_stored_policy(
            &bytes,
            POLICY_SCHEMA_VERSION,
            now,
            "incorrect",
            household,
            1
        )
        .is_err());
        assert!(
            checked_stored_policy(&bytes, POLICY_SCHEMA_VERSION, now, &checksum, household, 2)
                .is_err()
        );
        assert!(checked_stored_policy(
            &bytes,
            POLICY_SCHEMA_VERSION,
            now,
            &checksum,
            Uuid::new_v4(),
            1
        )
        .is_err());
        let mut truncated = serde_json::to_value(&policy).unwrap();
        truncated
            .as_object_mut()
            .unwrap()
            .remove("device_profile_assignments");
        let truncated = serde_json::to_vec(&truncated).unwrap();
        assert!(checked_stored_policy(
            &truncated,
            POLICY_SCHEMA_VERSION,
            now,
            &checksum,
            household,
            1
        )
        .is_err());
        let mut unknown = serde_json::to_value(&policy).unwrap();
        unknown["unrecognized_contract"] = serde_json::json!({"allow":true});
        let unknown = serde_json::to_vec(&unknown).unwrap();
        assert!(checked_stored_policy(
            &unknown,
            POLICY_SCHEMA_VERSION,
            now,
            &digest(&unknown),
            household,
            1
        )
        .is_err());
    }
}
