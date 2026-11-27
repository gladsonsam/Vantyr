//! SQL primitives for the durable network policy approval ledger.
//!
//! Every statement is household-scoped and uses the runtime `sqlx` API, so
//! this slice needs no new compile-time query metadata. This module only runs
//! SQL: it does not decide whether an approval was authorized, does not decode
//! the stored payload and does not interpret expiry or revocation as a grant.
//! The caller validates authority under the household lock and builds the
//! canonical Exception bytes before any insert, and interprets every fetched
//! row itself.

use chrono::{DateTime, Utc};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

/// Exact stored ledger row. `payload` is returned as stored bytes; nothing is
/// decoded here and no field is repaired or defaulted on read.
#[derive(Clone, Debug, FromRow)]
pub(super) struct ApprovalRow {
    pub household_id: Uuid,
    pub id: Uuid,
    pub payload: Vec<u8>,
    pub payload_sha256: String,
    pub approver_person_id: Uuid,
    pub actor_dashboard_user_id: Uuid,
    pub dashboard_session_id: i64,
    pub origin_session_id: Uuid,
    pub binding_id: Uuid,
    pub binding_generation: i64,
    pub device_enrollment_id: Uuid,
    pub origin_device_id: Uuid,
    pub approved_at: DateTime<Utc>,
    pub hard_expires_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub revoked_by: Option<Uuid>,
}

/// A new approval to insert. The id and all origin ids are server-assigned by
/// the caller; none is accepted from a request body through this module.
pub(super) struct NewApproval {
    pub id: Uuid,
    pub household_id: Uuid,
    pub payload: Vec<u8>,
    pub payload_sha256: String,
    pub approver_person_id: Uuid,
    pub actor_dashboard_user_id: Uuid,
    pub dashboard_session_id: i64,
    pub origin_session_id: Uuid,
    pub binding_id: Uuid,
    pub binding_generation: i64,
    pub device_enrollment_id: Uuid,
    pub origin_device_id: Uuid,
    pub approved_at: DateTime<Utc>,
    pub hard_expires_at: DateTime<Utc>,
}

/// Read one row for update inside the caller's household-locked transaction.
/// Expiry and revocation are returned verbatim for the caller to interpret.
pub(super) async fn fetch_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    id: Uuid,
) -> sqlx::Result<Option<ApprovalRow>> {
    sqlx::query_as::<_, ApprovalRow>(
        r"
        SELECT household_id, id, payload, payload_sha256, approver_person_id,
               actor_dashboard_user_id, dashboard_session_id, origin_session_id, binding_id,
               binding_generation, device_enrollment_id, origin_device_id,
               approved_at, hard_expires_at, revoked_at, revoked_by
        FROM network_policy_approvals
        WHERE household_id = $1 AND id = $2
        FOR UPDATE
        ",
    )
    .bind(household_id)
    .bind(id)
    .fetch_optional(conn)
    .await
}

/// Count not-yet-expired rows in the household, revoked rows included. The
/// caller compares this with its occupancy cap while holding the household
/// lock, so an insert and the count see the same snapshot.
pub(super) async fn count_unexpired_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<i64> {
    sqlx::query_scalar::<_, i64>(
        r"
        SELECT COUNT(*)::bigint FROM network_policy_approvals
        WHERE household_id = $1 AND hard_expires_at > $2
        ",
    )
    .bind(household_id)
    .bind(now)
    .fetch_one(conn)
    .await
}

/// Insert a fresh, unrevoked row. The id is supplied by the caller, never read
/// from request data through this module.
pub(super) async fn insert_on_conn(
    conn: &mut PgConnection,
    approval: &NewApproval,
) -> sqlx::Result<()> {
    sqlx::query(
        r"
        INSERT INTO network_policy_approvals (
            household_id, id, payload, payload_sha256, approver_person_id,
            actor_dashboard_user_id, dashboard_session_id, origin_session_id, binding_id,
            binding_generation, device_enrollment_id, origin_device_id,
            approved_at, hard_expires_at
        ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
        ",
    )
    .bind(approval.household_id)
    .bind(approval.id)
    .bind(approval.payload.as_slice())
    .bind(&approval.payload_sha256)
    .bind(approval.approver_person_id)
    .bind(approval.actor_dashboard_user_id)
    .bind(approval.dashboard_session_id)
    .bind(approval.origin_session_id)
    .bind(approval.binding_id)
    .bind(approval.binding_generation)
    .bind(approval.device_enrollment_id)
    .bind(approval.origin_device_id)
    .bind(approval.approved_at)
    .bind(approval.hard_expires_at)
    .execute(conn)
    .await?;
    Ok(())
}

/// Revoke one row if it has not been revoked yet. Returns false both when the
/// row is absent in this household and when it is already revoked.
pub(super) async fn revoke_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    id: Uuid,
    actor: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<bool> {
    let res = sqlx::query(
        r"
        UPDATE network_policy_approvals
        SET revoked_at = GREATEST($3, clock_timestamp(), approved_at), revoked_by = $4
        WHERE household_id = $1 AND id = $2 AND revoked_at IS NULL
        ",
    )
    .bind(household_id)
    .bind(id)
    .bind(now)
    .bind(actor)
    .execute(conn)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// Remove a bounded batch of rows whose hard expiry has passed. Only the
/// expiry bound selects rows; revoked rows are retained until that same bound.
/// History retention is a separate concern and is not performed here.
pub(super) async fn sweep_expired_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<u64> {
    let res = sqlx::query(
        r"
        DELETE FROM network_policy_approvals
        WHERE household_id = $1
          AND ctid IN (
              SELECT ctid FROM network_policy_approvals
              WHERE household_id = $1 AND hard_expires_at <= $2
              ORDER BY hard_expires_at
              LIMIT 256
          )
        ",
    )
    .bind(household_id)
    .bind(now)
    .execute(conn)
    .await?;
    Ok(res.rows_affected())
}

/// Revoke every not-yet-revoked approval issued under one binding. Returns the
/// number of rows actually transitioned.
pub(super) async fn revoke_for_binding_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    binding_id: Uuid,
    actor: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<u64> {
    let res = sqlx::query(
        r"
        UPDATE network_policy_approvals
        SET revoked_at = GREATEST($3, clock_timestamp(), approved_at), revoked_by = $4
        WHERE household_id = $1 AND binding_id = $2 AND revoked_at IS NULL
        ",
    )
    .bind(household_id)
    .bind(binding_id)
    .bind(now)
    .bind(actor)
    .execute(conn)
    .await?;
    Ok(res.rows_affected())
}

/// Revoke every not-yet-revoked approval whose actor is the given dashboard
/// user. Returns the number of rows actually transitioned.
pub(super) async fn revoke_for_actor_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    actor_id: Uuid,
    revoker: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<u64> {
    let res = sqlx::query(
        r"
        UPDATE network_policy_approvals
        SET revoked_at = GREATEST($3, clock_timestamp(), approved_at), revoked_by = $4
        WHERE household_id = $1 AND actor_dashboard_user_id = $2 AND revoked_at IS NULL
        ",
    )
    .bind(household_id)
    .bind(actor_id)
    .bind(now)
    .bind(revoker)
    .execute(conn)
    .await?;
    Ok(res.rows_affected())
}

/// Read immutable origin coordinates before taking any approval-row lock.
/// The caller holds the household lock, then acquires the dashboard-origin
/// FOR SHARE lock, then fetches the approval row FOR UPDATE and rechecks these
/// coordinates. This preserves the origin-before-downstream lock order.
pub(super) async fn peek_origin_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    id: Uuid,
) -> sqlx::Result<Option<(i64, Uuid)>> {
    sqlx::query_as(
        "SELECT dashboard_session_id, actor_dashboard_user_id FROM network_policy_approvals WHERE household_id = $1 AND id = $2",
    )
    .bind(household_id)
    .bind(id)
    .fetch_optional(conn)
    .await
}

/// Bounded immutable coordinates for origin planning, without row locks. A
/// legitimate ledger has at most 256 rows: each issuance sweeps expired rows
/// before enforcing the 256 unexpired cap under the household lock. Read one
/// extra row so an unexpected over-cap ledger is rejected, never truncated.
pub(super) async fn origin_coordinates_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
) -> sqlx::Result<Vec<(Uuid, i64, Uuid)>> {
    sqlx::query_as(
        "SELECT id, dashboard_session_id, actor_dashboard_user_id FROM network_policy_approvals WHERE household_id = $1 ORDER BY id LIMIT 257",
    ).bind(household_id).fetch_all(conn).await
}
