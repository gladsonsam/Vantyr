//! Explicit parent ownership labels. Never transfers a verified login or issues credentials.
use super::{device_links, parent_session::ParentSession};
use crate::{
    error::{ApiError, ApiResult},
    http::AuthUser,
    state::AppState,
};
use axum::{
    extract::{Extension, Path, State},
    http::HeaderMap,
    routing::put,
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::BTreeSet, sync::Arc};
use uuid::Uuid;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    person_ids: Vec<Uuid>,
    device_ids: Vec<Uuid>,
}
async fn save(
    Path((hid, did)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    Json(body): Json<Selection>,
) -> ApiResult<Json<Value>> {
    if body.person_ids.len() > 16 || body.device_ids.len() > 8 {
        return Err(ApiError::bad_request("Too many people or connections"));
    }
    let people: BTreeSet<Uuid> = body.person_ids.iter().copied().collect();
    if people.len() != body.person_ids.len() {
        return Err(ApiError::bad_request("Duplicate person"));
    }
    let proof = ParentSession::from_request(&user, &headers, true)?;
    let mut tx = proof.begin(&s.db, hid).await?;
    let mut ids = device_links::members(&mut tx, hid, did).await?;
    ids.sort();
    let mut expected = body.device_ids;
    expected.sort();
    if ids != expected {
        return Err(ApiError::conflict(
            "Device connections changed. Refresh and try again.",
        ));
    }
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM network_devices WHERE household_id=$1 AND id=ANY($2) AND removed_at IS NULL").bind(hid).bind(&ids).fetch_one(&mut *tx).await?;
    if count != ids.len() as i64 {
        return Err(ApiError::not_found("Device not found"));
    }
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM network_persons WHERE household_id=$1 AND id=ANY($2)",
    )
    .bind(hid)
    .bind(&body.person_ids)
    .fetch_one(&mut *tx)
    .await?;
    if count != people.len() as i64 {
        return Err(ApiError::not_found("Person not found in this home"));
    }
    // An old assignment can also be the original agent association. Preserve
    // that exact enrolled agent/device relation as a connection before clearing
    // the owner; never copy its identity onto a different person's assignment.
    let agents:Vec<(Uuid,Uuid)>=sqlx::query_as("SELECT DISTINCT device_id,agent_id FROM network_assignments WHERE household_id=$1 AND device_id=ANY($2) AND active AND agent_id IS NOT NULL AND NOT(person_id=ANY($3))")
        .bind(hid).bind(&ids).bind(&body.person_ids).fetch_all(&mut *tx).await?;
    for (device, agent) in agents {
        sqlx::query("INSERT INTO network_connections(household_id,device_id,enrolled_agent_id,kind,provenance,status) SELECT $1,$2,$3,'agent','manual','unknown' WHERE NOT EXISTS(SELECT 1 FROM network_connections WHERE household_id=$1 AND device_id=$2 AND enrolled_agent_id=$3 AND revoked_at IS NULL AND status<>'revoked')")
            .bind(hid).bind(device).bind(agent).execute(&mut *tx).await?;
    }
    sqlx::query("UPDATE network_assignments SET active=false,updated_at=clock_timestamp() WHERE household_id=$1 AND device_id=ANY($2) AND active AND NOT(person_id=ANY($3))")
        .bind(hid).bind(&ids).bind(&body.person_ids).execute(&mut *tx).await?;
    for device in &ids {
        for person in &body.person_ids {
            sqlx::query("INSERT INTO network_assignments(household_id,person_id,device_id,role,active) SELECT $1,$2,$3,'owner',true WHERE NOT EXISTS(SELECT 1 FROM network_assignments WHERE household_id=$1 AND person_id=$2 AND device_id=$3 AND active)")
            .bind(hid).bind(person).bind(device).execute(&mut *tx).await?;
        }
    }
    proof.authorize(&mut tx, hid, true).await?;
    sqlx::query("INSERT INTO network_audit(household_id,actor,action,detail) VALUES($1,$2,'device_people_update',$3)").bind(hid).bind(proof.user().to_string()).bind(json!({"device_ids":ids,"person_ids":body.person_ids})).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"saved":true})))
}
pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/network/households/{hid}/devices/{did}/people", put(save))
}
