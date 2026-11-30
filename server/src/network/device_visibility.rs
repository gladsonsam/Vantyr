//! Reversible removal from inventory views. No network or authentication change.
use super::{authz, device_links, parent_session::ParentSession};
use crate::{
    error::{ApiError, ApiResult},
    http::AuthUser,
    state::AppState,
};
use axum::{
    extract::{Extension, Path, Query, State},
    http::HeaderMap,
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;
#[derive(Deserialize)]
struct Page {
    offset: Option<i64>,
}
async fn removed(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    Query(page): Query<Page>,
) -> ApiResult<Json<Value>> {
    authz::require_network_admin(&s.db, user.user_id, hid).await?;
    let offset = page.offset.unwrap_or(0);
    if !(0..=10000).contains(&offset) {
        return Err(ApiError::bad_request("Invalid page"));
    }
    let mut devices: Vec<Value>=sqlx::query_scalar("SELECT to_jsonb(d) FROM network_devices d WHERE d.household_id=$1 AND d.removed_at IS NOT NULL AND NOT EXISTS(SELECT 1 FROM network_device_links l WHERE l.household_id=$1 AND l.secondary_device_id=d.id) ORDER BY d.removed_at DESC,d.id LIMIT 101 OFFSET $2")
        .bind(hid).bind(offset).fetch_all(&s.db).await?;
    let has_more = devices.len() > 100;
    devices.truncate(100);
    Ok(Json(json!({"devices":devices,"has_more":has_more})))
}
async fn change(
    hid: Uuid,
    did: Uuid,
    s: &AppState,
    user: &AuthUser,
    headers: &HeaderMap,
    remove: bool,
) -> ApiResult<Json<Value>> {
    let proof = ParentSession::from_request(user, headers, true)?;
    let mut tx = proof.begin(&s.db, hid).await?;
    if !super::db::device_in_household_on_conn(&mut tx, hid, did).await? {
        return Err(ApiError::not_found("Device not found"));
    }
    let ids = device_links::members(&mut tx, hid, did).await?;
    if remove {
        let agent:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_assignments WHERE household_id=$1 AND device_id=ANY($2) AND active AND agent_id IS NOT NULL UNION ALL SELECT 1 FROM network_connections WHERE household_id=$1 AND device_id=ANY($2) AND enrolled_agent_id IS NOT NULL AND revoked_at IS NULL AND status<>'revoked')")
            .bind(hid).bind(&ids).fetch_one(&mut *tx).await?;
        if agent {
            return Err(ApiError::conflict(
                "This device has a Vantyr agent. Use its Remove agent action instead.",
            ));
        }
    }
    proof.authorize(&mut tx, hid, true).await?;
    sqlx::query("UPDATE network_devices SET removed_at=CASE WHEN $3 THEN COALESCE(removed_at,clock_timestamp()) ELSE NULL END WHERE household_id=$1 AND id=ANY($2)")
        .bind(hid).bind(&ids).bind(remove).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO network_audit(household_id,actor,action,detail) VALUES($1,$2,$3,$4)")
        .bind(hid)
        .bind(proof.user().to_string())
        .bind(if remove {
            "device_remove_from_list"
        } else {
            "device_restore_to_list"
        })
        .bind(json!({"device_ids":ids}))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(json!({"removed":remove})))
}
async fn remove(
    Path((hid, did)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    change(hid, did, &s, &user, &headers, true).await
}
async fn restore(
    Path((hid, did)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    change(hid, did, &s, &user, &headers, false).await
}
pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/network/households/{hid}/removed-devices", get(removed))
        .route(
            "/network/households/{hid}/devices/{did}/remove",
            post(remove),
        )
        .route(
            "/network/households/{hid}/devices/{did}/restore",
            post(restore),
        )
}
