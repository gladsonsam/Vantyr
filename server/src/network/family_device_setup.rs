//! Family authority for the existing phone setup. No dashboard user, person
//! proof, native client or second credential engine is created here.
use super::{enroll_auth, family_portal, home_proxy_api};
use crate::{
    error::{ApiError, ApiResult},
    state::AppState,
};
use axum::{
    extract::{ConnectInfo, Path, State},
    http::HeaderMap,
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, PgConnection};
use std::{net::SocketAddr, sync::Arc};
use subtle::ConstantTimeEq;
use uuid::Uuid;

pub(super) struct FamilySession {
    home: Uuid,
    token_hash: String,
    config_hash: String,
    csrf: String,
    expires_at: DateTime<Utc>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Grant {
    pub member: Uuid,
    pub revision: i64,
    pub assignment: Uuid,
}
impl FamilySession {
    pub(super) fn expires_at(&self) -> DateTime<Utc> {
        self.expires_at
    }
    pub(super) fn home(&self) -> Uuid {
        self.home
    }
    pub(super) async fn from_request(s: &AppState, headers: &HeaderMap) -> ApiResult<Self> {
        Self::read(s, headers, true).await
    }
    pub(super) async fn read(s: &AppState, headers: &HeaderMap, write: bool) -> ApiResult<Self> {
        let (session, member) = family_portal::session(s, headers, write).await?;
        if member.approved_at.is_none() || member.person_id.is_none() {
            return Err(ApiError::forbidden());
        }
        let token = family_portal::cookie(headers, family_portal::SESSION_COOKIE)?;
        Ok(Self {
            home: session.household_id,
            token_hash: enroll_auth::hash_secret(&token),
            config_hash: session.config_hash,
            csrf: session.csrf,
            expires_at: session.expires_at,
        })
    }
    async fn current(&self, conn: &mut PgConnection) -> ApiResult<family_portal::Member> {
        // Same Home lock/order as parent mutations. Refresh clocks after waiting.
        let enabled: Option<bool> = sqlx::query_scalar(
            "SELECT family_portal_enabled FROM network_households WHERE id=$1 FOR UPDATE",
        )
        .bind(self.home)
        .fetch_optional(&mut *conn)
        .await?;
        if enabled != Some(true) {
            return Err(ApiError::forbidden());
        }
        let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&mut *conn)
            .await?;
        let current: Option<(Uuid,String,String,DateTime<Utc>)> = sqlx::query_as("SELECT member_id,csrf,config_hash,expires_at FROM network_family_sessions WHERE token_hash=$1 AND household_id=$2")
            .bind(&self.token_hash).bind(self.home).fetch_optional(&mut *conn).await?;
        let Some((mid, csrf, tag, expires)) = current else {
            return Err(ApiError::forbidden());
        };
        if expires <= now
            || tag != self.config_hash
            || !bool::from(csrf.as_bytes().ct_eq(self.csrf.as_bytes()))
        {
            return Err(ApiError::forbidden());
        }
        let member: family_portal::Member = sqlx::query_as("SELECT id,display_name,person_id,approved_at,revoked_at,revision FROM network_family_members WHERE id=$1 AND household_id=$2")
            .bind(mid).bind(self.home).fetch_optional(&mut *conn).await?.ok_or_else(ApiError::forbidden)?;
        if member.approved_at.is_none_or(|at| at > now)
            || member.revoked_at.is_some()
            || member.person_id.is_none()
        {
            return Err(ApiError::forbidden());
        }
        Ok(member)
    }
    pub(super) async fn authorize(
        &self,
        conn: &mut PgConnection,
        home: Uuid,
        device: Uuid,
    ) -> ApiResult<Grant> {
        if home != self.home {
            return Err(ApiError::forbidden());
        }
        let member = self.current(conn).await?;
        let selected: bool = sqlx::query_scalar(
            "SELECT phone_network_scope IS NOT NULL FROM network_households WHERE id=$1",
        )
        .bind(home)
        .fetch_one(&mut *conn)
        .await?;
        if !selected {
            return Err(ApiError::conflict(
                "Ask a parent to choose Home Wi-Fi first",
            ));
        }
        let assignment:Uuid=sqlx::query_scalar("SELECT assignment_id FROM network_family_device_assignments WHERE household_id=$1 AND member_id=$2 AND device_id=$3 AND member_revision=$4 ORDER BY assignment_id LIMIT 1")
            .bind(home).bind(member.id).bind(device).bind(member.revision).fetch_optional(&mut *conn).await?.ok_or_else(ApiError::forbidden)?;
        Ok(Grant {
            member: member.id,
            revision: member.revision,
            assignment,
        })
    }
}

#[derive(Serialize, FromRow)]
struct Device {
    device_id: Uuid,
    label: String,
    existing_setup: bool,
}
async fn devices(
    State(s): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
) -> ApiResult<Response> {
    home_proxy_api::require_https(&s, &headers, peer)?;
    let proof = FamilySession::read(&s, &headers, false).await?;
    let mut tx = s.db.begin().await?;
    let member = proof.current(&mut tx).await?;
    let mut devices:Vec<Device>=sqlx::query_as("SELECT DISTINCT a.device_id,a.label, (p.device_id IS NOT NULL) AS existing_setup FROM network_family_device_assignments a LEFT JOIN network_home_proxy_devices p ON p.household_id=a.household_id AND p.device_id=a.device_id WHERE a.household_id=$1 AND a.member_id=$2 AND a.member_revision=$3 ORDER BY a.label,a.device_id LIMIT 129")
        .bind(proof.home).bind(member.id).bind(member.revision).fetch_all(&mut *tx).await?;
    proof.current(&mut tx).await?;
    tx.commit().await?;
    let truncated = devices.len() > 128;
    devices.truncate(128);
    #[cfg(target_os = "linux")]
    let available = s.home_web_protection.can_setup(proof.home)
        && super::home_network_scope::load(&s.db, proof.home)
            .await?
            .is_some();
    #[cfg(not(target_os = "linux"))]
    let available = false;
    Ok(
        Json(json!({"devices":devices,"truncated":truncated,"setup_available":available}))
            .into_response(),
    )
}

#[cfg(target_os = "linux")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Setup {
    replace_existing: bool,
}
#[cfg(target_os = "linux")]
async fn setup(
    Path(device): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Json(body): Json<Setup>,
) -> ApiResult<Response> {
    home_proxy_api::require_https(&s, &headers, peer)?;
    let proof = FamilySession::from_request(&s, &headers).await?;
    let created =
        super::home_proxy_setup::begin_family(&s, &proof, device, body.replace_existing).await?;
    Ok(Json(created).into_response())
}
pub(super) fn routes() -> Router<Arc<AppState>> {
    let routes = Router::new().route("/api/family/devices", get(devices));
    #[cfg(target_os = "linux")]
    let routes = routes.route(
        "/api/family/devices/{device}/setup",
        axum::routing::post(setup),
    );
    routes
}
