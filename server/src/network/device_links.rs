//! Parent-reviewed, reversible grouping. This never changes authentication,
//! assignments, policy subjects, MAC discovery keys or historical event owners.
use super::{authz, parent_session::ParentSession};
use crate::{
    error::{ApiError, ApiResult},
    http::AuthUser,
    state::AppState,
};
use axum::{
    extract::{Extension, Path, State},
    http::HeaderMap,
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgConnection;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Serialize, sqlx::FromRow)]
struct Link {
    primary_device_id: Uuid,
    secondary_device_id: Uuid,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    primary_device_id: Uuid,
    secondary_device_id: Uuid,
    review: Option<String>,
}

pub(super) async fn members(conn: &mut PgConnection, hid: Uuid, did: Uuid) -> ApiResult<Vec<Uuid>> {
    let root: Uuid = sqlx::query_scalar("SELECT COALESCE((SELECT primary_device_id FROM network_device_links WHERE household_id=$1 AND secondary_device_id=$2),$2)")
        .bind(hid).bind(did).fetch_one(&mut *conn).await?;
    let mut ids: Vec<Uuid> = sqlx::query_scalar("SELECT secondary_device_id FROM network_device_links WHERE household_id=$1 AND primary_device_id=$2 ORDER BY secondary_device_id LIMIT 8")
        .bind(hid).bind(root).fetch_all(&mut *conn).await?;
    ids.push(root);
    Ok(ids)
}
async fn list(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    authz::require_network_admin(&s.db, user.user_id, hid).await?;
    let links: Vec<Link> = sqlx::query_as("SELECT primary_device_id,secondary_device_id FROM network_device_links WHERE household_id=$1 ORDER BY primary_device_id,secondary_device_id LIMIT 4097")
        .bind(hid).fetch_all(&s.db).await?;
    if links.len() > 4096 {
        return Err(ApiError::conflict("Too many merged devices"));
    }
    Ok(Json(json!({"links":links})))
}
async fn review(conn: &mut PgConnection, hid: Uuid, selection: &Selection) -> ApiResult<Value> {
    let a = selection.primary_device_id;
    let b = selection.secondary_device_id;
    if a == b {
        return Err(ApiError::bad_request("Choose two different devices"));
    }
    let rows: Vec<Value> = sqlx::query_scalar("SELECT to_jsonb(d) FROM network_devices d WHERE household_id=$1 AND removed_at IS NULL AND id=ANY($2) ORDER BY id")
        .bind(hid).bind(vec![a,b]).fetch_all(&mut *conn).await?;
    if rows.len() != 2 {
        return Err(ApiError::not_found("Device not found in this home"));
    }
    let nested: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_device_links WHERE household_id=$1 AND (secondary_device_id=ANY($2) OR primary_device_id=$3))")
        .bind(hid).bind(vec![a,b]).bind(b).fetch_one(&mut *conn).await?;
    if nested {
        return Err(ApiError::conflict(
            "Separate the other device’s connections before merging",
        ));
    }
    let ids = members(conn, hid, a).await?;
    if ids.len() >= 8 {
        return Err(ApiError::conflict(
            "A device can have up to eight connections",
        ));
    }
    let mut all = ids;
    all.push(b);
    all.sort();
    let assignments: Vec<Value> = sqlx::query_scalar("SELECT to_jsonb(a) FROM network_assignments a WHERE household_id=$1 AND device_id=ANY($2) AND active ORDER BY id")
        .bind(hid).bind(&all).fetch_all(&mut *conn).await?;
    let connection_agents: Vec<Value> = sqlx::query_scalar("SELECT DISTINCT jsonb_build_object('device_id',device_id,'agent_id',enrolled_agent_id) FROM network_connections WHERE household_id=$1 AND device_id=ANY($2) AND enrolled_agent_id IS NOT NULL AND revoked_at IS NULL AND status<>'revoked' ORDER BY 1")
        .bind(hid).bind(&all).fetch_all(&mut *conn).await?;
    let people: std::collections::BTreeSet<_> = assignments
        .iter()
        .filter_map(|v| v["person_id"].as_str())
        .collect();
    let agents: std::collections::BTreeSet<_> = assignments
        .iter()
        .chain(connection_agents.iter())
        .filter_map(|v| v["agent_id"].as_str())
        .collect();
    let mut blockers = Vec::new();
    if people.len() > 1 {
        blockers.push(
            "These devices are assigned to different people. Update their assignments first.",
        );
    }
    if agents.len() > 1 {
        blockers.push("These devices have different Vantyr agents. Keep them separate.");
    }
    for id in &all {
        match super::policy_service::require_device_unreferenced_in_policies_on_conn(conn, hid, *id)
            .await
        {
            Ok(()) => {}
            Err(ApiError::Conflict(_)) => {
                blockers.push(
                    "A connection has its own blocking rules. Resolve those rules before merging.",
                );
                break;
            }
            Err(e) => return Err(e),
        }
    }
    let device_rows: Vec<Value> = sqlx::query_scalar("SELECT to_jsonb(d) FROM network_devices d WHERE household_id=$1 AND removed_at IS NULL AND id=ANY($2) ORDER BY id")
        .bind(hid).bind(&all).fetch_all(&mut *conn).await?;
    let snapshot = json!({"primary":a,"secondary":b,"members":all,"devices":device_rows,"assignments":assignments,"connection_agents":connection_agents});
    let token = crate::auth::secrets::sha256_hex_bytes(snapshot.to_string().as_bytes());
    Ok(json!({"review":token,"devices":device_rows,"blockers":blockers}))
}
async fn preview(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    Json(body): Json<Selection>,
) -> ApiResult<Json<Value>> {
    let proof = ParentSession::from_request(&user, &headers, true)?;
    let mut tx = proof.begin(&s.db, hid).await?;
    let result = review(&mut tx, hid, &body).await?;
    tx.rollback().await?;
    Ok(Json(result))
}
async fn merge(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    Json(body): Json<Selection>,
) -> ApiResult<Json<Value>> {
    let proof = ParentSession::from_request(&user, &headers, true)?;
    let mut tx = proof.begin(&s.db, hid).await?;
    let result = review(&mut tx, hid, &body).await?;
    if !result["blockers"].as_array().is_some_and(|v| v.is_empty()) {
        return Err(ApiError::conflict(
            "Resolve the highlighted settings before merging",
        ));
    }
    if body.review.as_deref() != result["review"].as_str() {
        return Err(ApiError::conflict(
            "Device settings changed. Review the merge again.",
        ));
    }
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM network_device_links WHERE household_id=$1")
            .bind(hid)
            .fetch_one(&mut *tx)
            .await?;
    if count >= 4096 {
        return Err(ApiError::conflict("Too many merged devices"));
    }
    proof.authorize(&mut tx, hid, true).await?;
    sqlx::query("INSERT INTO network_device_links(household_id,primary_device_id,secondary_device_id,created_by) VALUES($1,$2,$3,$4)")
        .bind(hid).bind(body.primary_device_id).bind(body.secondary_device_id).bind(proof.user()).execute(&mut *tx).await?;
    audit(
        &mut tx,
        hid,
        proof.user(),
        "device_merge",
        json!({"primary":body.primary_device_id,"secondary":body.secondary_device_id}),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"merged":true})))
}
async fn separate(
    Path((hid, did)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let proof = ParentSession::from_request(&user, &headers, true)?;
    let mut tx = proof.begin(&s.db, hid).await?;
    let row: Option<Uuid>=sqlx::query_scalar("DELETE FROM network_device_links WHERE household_id=$1 AND secondary_device_id=$2 RETURNING primary_device_id")
        .bind(hid).bind(did).fetch_optional(&mut *tx).await?;
    let primary = row.ok_or_else(|| ApiError::not_found("Merged connection not found"))?;
    proof.authorize(&mut tx, hid, true).await?;
    audit(
        &mut tx,
        hid,
        proof.user(),
        "device_separate",
        json!({"primary":primary,"secondary":did}),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"separated":true})))
}
async fn audit(
    conn: &mut PgConnection,
    hid: Uuid,
    user: Uuid,
    action: &str,
    detail: Value,
) -> ApiResult<()> {
    sqlx::query("INSERT INTO network_audit(household_id,actor,action,detail) VALUES($1,$2,$3,$4)")
        .bind(hid)
        .bind(user.to_string())
        .bind(action)
        .bind(detail)
        .execute(conn)
        .await?;
    Ok(())
}
pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/network/households/{hid}/device-links",
            get(list).post(merge),
        )
        .route(
            "/network/households/{hid}/device-links/preview",
            post(preview),
        )
        .route(
            "/network/households/{hid}/device-links/{did}",
            axum::routing::delete(separate),
        )
}
