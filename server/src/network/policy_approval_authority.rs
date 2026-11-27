//! Approval identity is derived from an exact current OIDC origin, not from a
//! profile, a subject UUID or management authority alone. Callers hold the
//! household lock for this entire check and any subsequent ledger write.

use chrono::{DateTime, Utc};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};

use super::{authz, enroll_db, proxy_db};

pub(super) struct VerifiedApprover {
    pub actor: Uuid,
    pub dashboard_session_id: i64,
    pub origin_expires_at: DateTime<Utc>,
    pub person_id: Uuid,
    pub origin_session_id: Uuid,
    pub binding_id: Uuid,
    pub binding_generation: i64,
    pub device_enrollment_id: Uuid,
    pub origin_device_id: Uuid,
}

/// `origin_session_id` selects a row to prove; it never supplies an identity.
/// The authenticated actor must own its exact principal and current origin.
pub(super) async fn verify_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    actor: Uuid,
    dashboard_session_id: Option<i64>,
    origin_session_id: Uuid,
    now: DateTime<Utc>,
) -> ApiResult<VerifiedApprover> {
    if origin_session_id.is_nil()
        || !authz::has_grant_on_conn(conn, actor, household_id, authz::NetworkGrant::Admin).await?
        || !authz::has_grant_on_conn(conn, actor, household_id, authz::NetworkGrant::Enroll).await?
    {
        return Err(ApiError::forbidden());
    }
    let dashboard_session_id = dashboard_session_id.ok_or_else(ApiError::forbidden)?;
    let dashboard_origin = crate::auth::users::db::sessions::live_oidc_origin_on_conn(
        conn,
        dashboard_session_id,
        actor,
        now,
    )
    .await?
    .ok_or_else(ApiError::forbidden)?;
    // Reject a caller-selected network session with a different dashboard
    // origin before the shared proof lookup can lock that other origin. This
    // scalar is only a coordinate precheck; the maintained lookup below still
    // validates the whole current network proof. The held household and exact
    // origin locks prevent legitimate coordinate replacement during the check.
    let pinned_origin: Option<Option<i64>> = sqlx::query_scalar(
        "SELECT dashboard_session_id FROM network_verified_sessions WHERE household_id = $1 AND id = $2",
    )
    .bind(household_id)
    .bind(origin_session_id)
    .fetch_optional(&mut *conn)
    .await?;
    if pinned_origin != Some(Some(dashboard_origin.session_id)) {
        return Err(ApiError::forbidden());
    }
    let binding = enroll_db::active_binding_on_conn(conn, household_id, actor)
        .await?
        .ok_or_else(ApiError::forbidden)?;
    let origin = proxy_db::origin_session_by_id_on_conn(conn, household_id, origin_session_id, now)
        .await?
        .ok_or_else(ApiError::forbidden)?;
    // The query itself requires verification_method = oidc_session. A later
    // login or another actor's session cannot replace this exact origin.
    if origin.dashboard_session_id != Some(dashboard_origin.session_id)
        || origin.dashboard_user != actor
        || origin.binding_id != binding.id
        || origin.person_id != binding.person_id
        || origin.generation != binding.generation
        || origin.ended_at.is_some()
        || origin.expires_at <= now
    {
        return Err(ApiError::forbidden());
    }
    let device = proxy_db::device_scope_on_conn(conn, household_id, origin.device_id)
        .await?
        .ok_or_else(ApiError::forbidden)?;
    if device.shared {
        return Err(ApiError::forbidden());
    }
    let enrollment =
        enroll_db::device_enrollment_on_conn(conn, household_id, origin.device_id, binding.id)
            .await?
            .ok_or_else(ApiError::forbidden)?;
    if !matches!(enrollment.status.as_str(), "authorized" | "active")
        || enrollment.generation != binding.generation
        || !proxy_db::active_assignment_on_conn(
            conn,
            household_id,
            binding.person_id,
            origin.device_id,
        )
        .await?
    {
        return Err(ApiError::forbidden());
    }
    Ok(VerifiedApprover {
        actor,
        dashboard_session_id: dashboard_origin.session_id,
        origin_expires_at: dashboard_origin.expires_at.min(origin.expires_at),
        person_id: binding.person_id,
        origin_session_id: origin.id,
        binding_id: binding.id,
        binding_generation: binding.generation,
        device_enrollment_id: enrollment.id,
        origin_device_id: origin.device_id,
    })
}
