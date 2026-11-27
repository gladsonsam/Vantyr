//! Approval ledger operations. These are staged separately from public routes;
//! publication remains closed until paired consumer validation is complete.

use chrono::{DateTime, Utc};
use sqlx::{Connection, PgConnection, PgPool};
use uuid::Uuid;
use vantyr_network_policy::{Exception, ExceptionScope, Policy};

use crate::error::{ApiError, ApiResult};

use super::{
    authz, db, enroll_db, policy_approval_authority, policy_approval_payload,
    policy_approvals_db as ledger, policy_approvals_dto as dto, policy_db, policy_dto,
    policy_service,
};

fn unavailable() -> ApiError {
    ApiError::conflict("policy approval is unavailable; explicitly detach unusable references")
}

/// Use the database clock after lock waits; caller request time is only a
/// lower bound. Canonical policy/approval timestamps use PostgreSQL precision.
pub(super) async fn fresh_clock(
    conn: &mut PgConnection,
    lower_bound: DateTime<Utc>,
) -> ApiResult<DateTime<Utc>> {
    let database_now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut *conn)
        .await?;
    let now = lower_bound.max(database_now);
    DateTime::from_timestamp_micros(now.timestamp_micros())
        .ok_or_else(|| ApiError::bad_request("approval time is out of range"))
}

async fn require_admin(conn: &mut PgConnection, hid: Uuid, actor: Uuid) -> ApiResult<()> {
    if authz::has_grant_on_conn(conn, actor, hid, authz::NetworkGrant::Admin).await? {
        Ok(())
    } else {
        Err(ApiError::forbidden())
    }
}

async fn head(conn: &mut PgConnection, hid: Uuid, expected: u64) -> ApiResult<Policy> {
    if !policy_dto::valid_revision(expected) {
        return Err(ApiError::bad_request(
            "expected_revision is outside its bound",
        ));
    }
    let revision = policy_db::current_revision_on_conn(conn, hid).await?;
    if revision != expected as i64 {
        return Err(ApiError::conflict("policy revision changed"));
    }
    let (bytes, schema, published_at, checksum) =
        policy_db::policy_body_on_conn(conn, hid, revision)
            .await?
            .ok_or_else(|| ApiError::conflict("policy head is unavailable"))?;
    super::policy_stored::decode_stored_policy(
        &bytes,
        schema,
        published_at,
        &checksum,
        hid,
        revision,
    )
}

async fn validate_scope(
    conn: &mut PgConnection,
    hid: Uuid,
    scope: &ExceptionScope,
) -> ApiResult<()> {
    let exists = match scope {
        ExceptionScope::Person(person) => {
            enroll_db::person_in_household_on_conn(conn, hid, *person).await?
        }
        ExceptionScope::Device(device)
        | ExceptionScope::DeviceAction {
            device_id: device, ..
        } => enroll_db::device_in_household_on_conn(conn, hid, *device).await?,
    };
    if !exists {
        return Err(ApiError::bad_request(
            "exception scope is not in this household inventory",
        ));
    }
    Ok(())
}

/// Proof at issuance is durable. Subsequent use checks the exact current
/// binding generation and approval authority; a later login cannot substitute
/// for the recorded origin, and an ended login does not extend hard expiry.
async fn authority_is_current(
    conn: &mut PgConnection,
    row: &ledger::ApprovalRow,
    now: DateTime<Utc>,
) -> ApiResult<bool> {
    let proof = match policy_approval_authority::verify_on_conn(
        conn,
        row.household_id,
        row.actor_dashboard_user_id,
        Some(row.dashboard_session_id),
        row.origin_session_id,
        now,
    )
    .await
    {
        Ok(proof) => proof,
        Err(ApiError::Forbidden(_)) => return Ok(false),
        Err(error) => return Err(error),
    };
    Ok(proof.person_id == row.approver_person_id
        && proof.binding_id == row.binding_id
        && proof.binding_generation == row.binding_generation
        && proof.device_enrollment_id == row.device_enrollment_id
        && proof.origin_device_id == row.origin_device_id
        && row.hard_expires_at <= proof.origin_expires_at)
}

async fn validate_authority(
    conn: &mut PgConnection,
    row: &ledger::ApprovalRow,
    now: DateTime<Utc>,
) -> ApiResult<()> {
    if authority_is_current(conn, row, now).await? {
        Ok(())
    } else {
        Err(unavailable())
    }
}

/// Coordinates locked for a whole household transaction, including every
/// current, candidate and historical policy it will validate. Private fields
/// prevent callers from fabricating a prelock proof or extending it later.
pub(super) struct TransactionOriginLocks {
    household_id: Uuid,
    transaction_id: i64,
    origins: std::collections::BTreeMap<i64, Uuid>,
}

impl TransactionOriginLocks {
    fn includes(&self, household_id: Uuid, origin: i64, actor: Uuid) -> bool {
        self.household_id == household_id && self.origins.get(&origin) == Some(&actor)
    }
}

/// A bounded two-phase plan supports streaming all desired policies without
/// buffering their bodies or nesting SQL while a row stream borrows the
/// connection. It acquires no root/ledger/network locks until `lock` consumes
/// the complete plan; the returned token cannot be extended.
pub(super) struct TransactionOriginPlan {
    household_id: Uuid,
    transaction_id: i64,
    ledger_origins: std::collections::BTreeMap<Uuid, (i64, Uuid)>,
    origins: std::collections::BTreeMap<i64, Uuid>,
}

impl TransactionOriginPlan {
    pub(super) async fn new(
        conn: &mut PgConnection,
        household_id: Uuid,
        extra: Option<(i64, Uuid)>,
    ) -> ApiResult<Self> {
        if !conn.is_in_transaction() {
            return Err(ApiError::conflict(
                "approval origin planning requires a transaction",
            ));
        }
        let transaction_id = sqlx::query_scalar::<_, i64>("SELECT txid_current()")
            .fetch_one(&mut *conn)
            .await?;
        let coordinates = ledger::origin_coordinates_on_conn(conn, household_id).await?;
        if coordinates.len() > dto::MAX_UNEXPIRED_APPROVALS as usize {
            return Err(ApiError::conflict(
                "approval ledger exceeds its bounded origin plan",
            ));
        }
        let mut origins = std::collections::BTreeMap::new();
        if let Some((id, actor)) = extra {
            origins.insert(id, actor);
        }
        Ok(Self {
            household_id,
            transaction_id,
            ledger_origins: coordinates
                .into_iter()
                .map(|(id, origin, actor)| (id, (origin, actor)))
                .collect(),
            origins,
        })
    }

    pub(super) fn include_policy(&mut self, policy: &Policy) -> ApiResult<()> {
        if policy.household_id != self.household_id {
            return Err(unavailable());
        }
        for exception in &policy.exceptions {
            let id = Uuid::parse_str(&exception.id).map_err(|_| unavailable())?;
            if let Some(&(origin, actor)) = self.ledger_origins.get(&id) {
                if self
                    .origins
                    .insert(origin, actor)
                    .is_some_and(|prior| prior != actor)
                {
                    return Err(unavailable());
                }
            }
        }
        Ok(())
    }

    /// Call exactly once after collecting ALL transaction policy states and
    /// before any downstream row locks. Dead/missing origins remain unusable;
    /// explicit stale-reference detach is the only path that can remove them.
    pub(super) async fn lock(
        self,
        conn: &mut PgConnection,
        now: DateTime<Utc>,
    ) -> ApiResult<TransactionOriginLocks> {
        if !conn.is_in_transaction()
            || sqlx::query_scalar::<_, i64>("SELECT txid_current()")
                .fetch_one(&mut *conn)
                .await?
                != self.transaction_id
        {
            return Err(ApiError::conflict(
                "approval origin plan belongs to a different transaction",
            ));
        }
        for (&origin, &actor) in &self.origins {
            crate::auth::users::db::sessions::live_oidc_origin_on_conn(conn, origin, actor, now)
                .await?;
        }
        Ok(TransactionOriginLocks {
            household_id: self.household_id,
            transaction_id: self.transaction_id,
            origins: self.origins,
        })
    }
}

pub(super) async fn lock_transaction_origins_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    policies: &[&Policy],
    extra: Option<(i64, Uuid)>,
    now: DateTime<Utc>,
) -> ApiResult<TransactionOriginLocks> {
    let mut plan = TransactionOriginPlan::new(conn, household_id, extra).await?;
    for policy in policies {
        plan.include_policy(policy)?;
    }
    plan.lock(conn, now).await
}

pub(super) async fn validate_references_on_conn(
    conn: &mut PgConnection,
    policy: &Policy,
    locks: &TransactionOriginLocks,
    now: DateTime<Utc>,
) -> ApiResult<()> {
    if locks.household_id != policy.household_id {
        return Err(unavailable());
    }
    if !conn.is_in_transaction()
        || sqlx::query_scalar::<_, i64>("SELECT txid_current()")
            .fetch_one(&mut *conn)
            .await?
            != locks.transaction_id
    {
        return Err(ApiError::conflict(
            "approval origin locks belong to a different transaction",
        ));
    }
    // A whole household policy may reference nonlocal worker devices, but all
    // subjects still exist in household inventory, including unused entries.
    for person in policy.person_rules.keys() {
        if !enroll_db::person_in_household_on_conn(conn, policy.household_id, *person).await? {
            return Err(ApiError::bad_request(
                "person rule target is not in this household inventory",
            ));
        }
    }
    policy_service::validate_assignment_devices_on_conn(conn, policy.household_id, policy).await?;
    for exception in &policy.exceptions {
        let id = Uuid::parse_str(&exception.id).map_err(|_| unavailable())?;
        let (origin_id, origin_actor) = ledger::peek_origin_on_conn(conn, policy.household_id, id)
            .await?
            .ok_or_else(unavailable)?;
        if !locks.includes(policy.household_id, origin_id, origin_actor) {
            return Err(unavailable());
        }
        crate::auth::users::db::sessions::live_oidc_origin_on_conn(
            conn,
            origin_id,
            origin_actor,
            now,
        )
        .await?
        .ok_or_else(unavailable)?;
        let row = ledger::fetch_on_conn(conn, policy.household_id, id)
            .await?
            .ok_or_else(unavailable)?;
        if row.dashboard_session_id != origin_id || row.actor_dashboard_user_id != origin_actor {
            return Err(unavailable());
        }
        let checked_at = fresh_clock(conn, now).await?;
        let approved =
            policy_approval_payload::usable_at(&row, checked_at).map_err(|_| unavailable())?;
        if approved != *exception {
            return Err(unavailable());
        }
        validate_authority(conn, &row, checked_at).await?;
        validate_scope(conn, policy.household_id, &exception.scope).await?;
        if !enroll_db::person_in_household_on_conn(conn, policy.household_id, exception.approver)
            .await?
        {
            return Err(unavailable());
        }
    }
    // A later reference may have waited after an earlier proof succeeded.
    // All origin share/household locks are still held; recheck every immutable
    // hard expiry against one final DB clock before the candidate can be used.
    validate_survivor_time_on_conn(conn, policy, now).await
}

/// Recheck immutable grant windows after all writes and possible row-lock waits.
pub(super) async fn validate_survivor_time_on_conn(
    conn: &mut PgConnection,
    policy: &Policy,
    now: DateTime<Utc>,
) -> ApiResult<()> {
    let final_now = fresh_clock(conn, now).await?;
    if policy
        .exceptions
        .iter()
        .any(|exception| !exception.valid_at(final_now))
    {
        return Err(unavailable());
    }
    Ok(())
}

fn validate_candidate(policy: &Policy) -> ApiResult<Policy> {
    policy_dto::build_authorized_policy(
        policy_dto::PolicyDraft {
            baseline: policy.baseline.clone(),
            device_profiles: policy.device_profiles.clone(),
            person_rules: policy_dto::PolicyField::present(policy.person_rules.clone()),
            exceptions: policy_dto::PolicyField::present(policy.exceptions.clone()),
            default_effect: policy.default_effect,
            timezone: policy.timezone.clone(),
            stale_after_secs: policy.stale_after_secs,
            event_retention_secs: policy.event_retention_secs,
            expected_revision: None,
            device_profile_assignments: policy.device_profile_assignments.clone(),
        },
        policy.household_id,
        policy.revision,
        policy.published_at,
    )
}

// Every caller must already hold household -> live publisher -> ordered origins
// in this transaction. Never first acquire publisher authority here at INSERT.
async fn persist(
    conn: &mut PgConnection,
    policy: &mut Policy,
    locks: &TransactionOriginLocks,
    actor: Uuid,
    now: DateTime<Utc>,
) -> ApiResult<String> {
    policy.revision = policy
        .revision
        .checked_add(1)
        .filter(|r| policy_dto::valid_revision(*r))
        .ok_or_else(|| ApiError::conflict("policy revision counter exhausted"))?;
    let now = fresh_clock(conn, now).await?;
    policy.published_at = now;
    let checked = validate_candidate(policy)?;
    validate_references_on_conn(conn, &checked, locks, now).await?;
    let bytes = policy_dto::canonical_bytes(&checked)?;
    let checksum = policy_dto::digest(&bytes);
    policy_db::insert_policy(
        conn,
        checked.household_id,
        checked.revision as i64,
        policy_dto::POLICY_SCHEMA_VERSION,
        &bytes,
        &checksum,
        "publish",
        None,
        now,
        actor,
    )
    .await?;
    policy_db::prune_history_on_conn(conn, checked.household_id, policy_dto::MAX_POLICY_HISTORY)
        .await?;
    validate_survivor_time_on_conn(conn, &checked, now).await?;
    Ok(checksum)
}

pub(super) async fn approve(
    pool: &PgPool,
    actor: Uuid,
    dashboard_session_id: Option<i64>,
    hid: Uuid,
    body: dto::ApproveExceptionBody,
    now: DateTime<Utc>,
) -> ApiResult<dto::ApprovalChangeResponse> {
    body.validate_intent()?;
    let mut tx = pool.begin().await?;
    db::lock_household(&mut tx, hid).await?;
    // Existence only; keep the exact publisher alive before origin/downstream locks.
    crate::auth::users::db::users::live_policy_publisher_on_conn(&mut tx, actor)
        .await?
        .ok_or_else(ApiError::forbidden)?;
    // Lock waits cannot backdate a new approval. PostgreSQL stores
    // microseconds, so generate canonical metadata at that precision before
    // hashing rather than repairing it after writing.
    let now = fresh_clock(&mut tx, now).await?;
    require_admin(&mut tx, hid, actor).await?;
    let mut policy = head(&mut tx, hid, body.expected_revision).await?;
    let exact_origin = dashboard_session_id.ok_or_else(ApiError::forbidden)?;
    let locks = lock_transaction_origins_on_conn(
        &mut tx,
        hid,
        &[&policy],
        Some((exact_origin, actor)),
        now,
    )
    .await?;
    validate_references_on_conn(&mut tx, &policy, &locks, now).await?;
    let proof = policy_approval_authority::verify_on_conn(
        &mut tx,
        hid,
        actor,
        dashboard_session_id,
        body.origin_session_id,
        now,
    )
    .await?;
    validate_scope(&mut tx, hid, &body.scope).await?;
    ledger::sweep_expired_on_conn(&mut tx, hid, now).await?;
    if ledger::count_unexpired_on_conn(&mut tx, hid, now).await? >= dto::MAX_UNEXPIRED_APPROVALS
        || policy.exceptions.len() >= dto::MAX_POLICY_APPROVALS
    {
        return Err(ApiError::conflict("policy approval capacity reached"));
    }
    let now = fresh_clock(&mut tx, now).await?;
    if proof.origin_expires_at <= now {
        return Err(ApiError::forbidden());
    }
    let id = Uuid::new_v4();
    let expires_at = now
        .checked_add_signed(chrono::Duration::seconds(body.duration_secs as i64))
        .ok_or_else(|| ApiError::bad_request("approval expiry is out of range"))?
        .min(proof.origin_expires_at);
    let approved = Exception {
        id: id.to_string(),
        approver: proof.person_id,
        approved_at: now,
        scope: body.scope,
        rules: body.rules,
        expires_at,
        revoked_at: None,
    };
    policy.exceptions.push(approved.clone());
    validate_candidate(&policy)?;
    let payload = serde_json::to_vec(&approved).map_err(|e| ApiError::Internal(e.into()))?;
    ledger::insert_on_conn(
        &mut tx,
        &ledger::NewApproval {
            id,
            household_id: hid,
            payload_sha256: policy_dto::digest(&payload),
            payload,
            approver_person_id: proof.person_id,
            actor_dashboard_user_id: proof.actor,
            dashboard_session_id: proof.dashboard_session_id,
            origin_session_id: proof.origin_session_id,
            binding_id: proof.binding_id,
            binding_generation: proof.binding_generation,
            device_enrollment_id: proof.device_enrollment_id,
            origin_device_id: proof.origin_device_id,
            approved_at: now,
            hard_expires_at: expires_at,
        },
    )
    .await?;
    let checksum = persist(&mut tx, &mut policy, &locks, actor, now).await?;
    validate_survivor_time_on_conn(&mut tx, &policy, now).await?;
    tx.commit().await?;
    Ok(dto::ApprovalChangeResponse {
        approval_id: id,
        revision: policy.revision,
        body_sha256: checksum,
        status: "saved",
        policy_changed: true,
        ledger_changed: true,
    })
}

pub(super) async fn revoke(
    pool: &PgPool,
    actor: Uuid,
    hid: Uuid,
    id: Uuid,
    body: dto::RevokeApprovalBody,
    now: DateTime<Utc>,
) -> ApiResult<dto::ApprovalChangeResponse> {
    if id.is_nil() {
        return Err(ApiError::bad_request("approval id must be non-nil"));
    }
    let mut tx = pool.begin().await?;
    db::lock_household(&mut tx, hid).await?;
    // Existence only; keep the exact publisher alive before origin/downstream locks.
    crate::auth::users::db::users::live_policy_publisher_on_conn(&mut tx, actor)
        .await?
        .ok_or_else(ApiError::forbidden)?;
    require_admin(&mut tx, hid, actor).await?;
    let mut policy = head(&mut tx, hid, body.expected_revision).await?;
    let locks = lock_transaction_origins_on_conn(&mut tx, hid, &[&policy], None, now).await?;
    let row = ledger::fetch_on_conn(&mut tx, hid, id)
        .await?
        .ok_or_else(|| ApiError::not_found("approval not found in this household"))?;
    policy_approval_payload::decode(&row).map_err(|_| unavailable())?;
    let initial = policy.exceptions.len();
    policy
        .exceptions
        .retain(|exception| exception.id != id.to_string());
    let policy_changed = initial != policy.exceptions.len();
    // Explicitly named removal cannot silently strip another bad reference.
    // If several refs are unusable, detach them together first.
    validate_references_on_conn(&mut tx, &policy, &locks, now).await?;
    let now = fresh_clock(&mut tx, now).await?;
    let ledger_changed = ledger::revoke_on_conn(&mut tx, hid, id, actor, now).await?;
    let checksum = if policy_changed {
        persist(&mut tx, &mut policy, &locks, actor, now).await?
    } else {
        policy_dto::digest(&policy_dto::canonical_bytes(&policy)?)
    };
    validate_survivor_time_on_conn(&mut tx, &policy, now).await?;
    tx.commit().await?;
    Ok(dto::ApprovalChangeResponse {
        approval_id: id,
        revision: policy.revision,
        body_sha256: checksum,
        status: "saved",
        policy_changed,
        ledger_changed,
    })
}

pub(super) async fn detach(
    pool: &PgPool,
    actor: Uuid,
    hid: Uuid,
    body: dto::DetachApprovalsBody,
    now: DateTime<Utc>,
) -> ApiResult<dto::DetachApprovalsResponse> {
    body.validate_intent()?;
    let mut tx = pool.begin().await?;
    db::lock_household(&mut tx, hid).await?;
    // Existence only; keep the exact publisher alive before origin/downstream locks.
    crate::auth::users::db::users::live_policy_publisher_on_conn(&mut tx, actor)
        .await?
        .ok_or_else(ApiError::forbidden)?;
    require_admin(&mut tx, hid, actor).await?;
    let mut policy = head(&mut tx, hid, body.expected_revision).await?;
    let locks = lock_transaction_origins_on_conn(&mut tx, hid, &[&policy], None, now).await?;
    for id in &body.approval_ids {
        if !policy
            .exceptions
            .iter()
            .any(|exception| exception.id == id.to_string())
        {
            return Err(ApiError::conflict(
                "detach target is not in the current policy",
            ));
        }
        // Acquire a live origin's share lock before the approval-row lock.
        // Absence/death is an explicit stale-reference detach case, not an
        // excuse to use a different login or repair the ledger payload.
        if let Some((origin_id, origin_actor)) =
            ledger::peek_origin_on_conn(&mut tx, hid, *id).await?
        {
            if !locks.includes(hid, origin_id, origin_actor) {
                return Err(unavailable());
            }
            crate::auth::users::db::sessions::live_oidc_origin_on_conn(
                &mut tx,
                origin_id,
                origin_actor,
                now,
            )
            .await?;
        }
        if let Some(row) = ledger::fetch_on_conn(&mut tx, hid, *id).await? {
            if !locks.includes(hid, row.dashboard_session_id, row.actor_dashboard_user_id) {
                return Err(unavailable());
            }
            // Corruption and database failures remain errors; only a proven
            // invalid authority or expiry/revocation permits named removal.
            policy_approval_payload::decode(&row).map_err(|_| unavailable())?;
            let checked_at = fresh_clock(&mut tx, now).await?;
            if row.revoked_at.is_none()
                && row.hard_expires_at > checked_at
                && authority_is_current(&mut tx, &row, checked_at).await?
            {
                return Err(ApiError::conflict(
                    "live approvals require explicit revocation",
                ));
            }
        }
    }
    policy.exceptions.retain(|exception| {
        !body
            .approval_ids
            .iter()
            .any(|id| exception.id == id.to_string())
    });
    let checksum = persist(&mut tx, &mut policy, &locks, actor, now).await?;
    validate_survivor_time_on_conn(&mut tx, &policy, now).await?;
    tx.commit().await?;
    Ok(dto::DetachApprovalsResponse {
        revision: policy.revision,
        body_sha256: checksum,
        status: "saved",
        detached_ids: body.approval_ids,
        policy_changed: true,
    })
}
