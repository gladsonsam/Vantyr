//! Latest router observations plus automatic, Home-scoped device discovery.
//! Read-only controller access. Observations never authorize a person/device.
use super::{authz, controller_db as db, controller_service as service};
use crate::{
    error::{ApiError, ApiResult},
    http::AuthUser,
    state::AppState,
};
use axum::{
    extract::{Extension, Path, State},
    routing::{get, post},
    Json, Router,
};
use chrono::Utc;
use serde_json::{json, Value};
use std::sync::{Arc, Weak};
use uuid::Uuid;
async fn collect(s: &AppState, row: &db::ConnectionRow) -> ApiResult<()> {
    let _permit = service::controller_io()?;
    if row.auth_kind != "session" {
        return Ok(());
    }
    let sites: Vec<String> = serde_json::from_value(row.site_allowlist.clone())
        .map_err(|_| ApiError::conflict("Router sites need review"))?;
    if sites.len() > 64 {
        return Err(ApiError::conflict("Too many router sites"));
    }
    let client = service::stored_session(row, service::custody(&s.controller_credentials)?)?;
    let result=async{
  for site in sites {
   let snapshot=client.network_visibility(&site).await.map_err(service::controller_error)?;
   let mut tx=s.db.begin().await?;super::db::lock_household(&mut tx,row.household_id).await?;
   let current=db::lock_connection(&mut tx,row.household_id,row.id).await?.ok_or_else(||ApiError::conflict("Router removed"))?;
   if current.revision!=row.revision||current.credential_version!=row.credential_version{return Err(ApiError::conflict("Router changed during discovery"))}
   let mut count:i64=sqlx::query_scalar("SELECT count(*) FROM network_devices WHERE household_id=$1").bind(row.household_id).fetch_one(&mut *tx).await?;
   let mut value=serde_json::to_value(snapshot).map_err(|e|ApiError::Internal(e.into()))?;
   for c in value["clients"].as_array_mut().ok_or_else(||ApiError::conflict("Invalid router observation"))? {
    let key=c["canonical_key"].as_str().unwrap_or_default();
    let existing:Option<(Uuid,String)>=sqlx::query_as("SELECT id,label FROM network_devices WHERE household_id=$1 AND canonical_key=$2").bind(row.household_id).bind(key).fetch_optional(&mut *tx).await?;
    let record=if let Some(d)=existing {Some(d)}else if count<4096 {
     let label:String=c["label"].as_str().unwrap_or("Unnamed device").chars().filter(|c|!c.is_control()).take(120).collect();let label=if label.trim().is_empty(){"Unnamed device"}else{label.trim()};
     let d:(Uuid,String)=sqlx::query_as("INSERT INTO network_devices(household_id,canonical_key,label,device_type,shared) VALUES($1,$2,$3,'other',false) ON CONFLICT(household_id,canonical_key) DO UPDATE SET canonical_key=EXCLUDED.canonical_key RETURNING id,label").bind(row.household_id).bind(key).bind(label).fetch_one(&mut *tx).await?;count+=1;Some(d)
    }else{None};
    c["router_label"]=c["label"].clone();if let Some((id,label))=record{c["device_id"]=json!(id);c["label"]=json!(label)}else{c["device_id"]=Value::Null;}
   }
   sqlx::query("INSERT INTO network_router_observations(household_id,connection_id,site_id,connection_revision,snapshot) VALUES($1,$2,$3,$4,$5) ON CONFLICT(household_id,connection_id,site_id) DO UPDATE SET connection_revision=EXCLUDED.connection_revision,snapshot=EXCLUDED.snapshot,observed_at=clock_timestamp()")
    .bind(row.household_id).bind(row.id).bind(site).bind(row.revision).bind(value).execute(&mut *tx).await?;
   tx.commit().await?;
  }Ok(())
 }.await;
    let _ = client.logout().await;
    result
}
async fn read(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    authz::require_network_admin(&s.db, user.user_id, hid).await?;
    let mut rows:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('connection_id',o.connection_id,'router_label',c.label,'site_id',o.site_id,'observed_at',o.observed_at,'stale',o.observed_at<clock_timestamp()-interval '180 seconds','snapshot',o.snapshot) FROM network_router_observations o JOIN network_controller_connections c ON c.household_id=o.household_id AND c.id=o.connection_id WHERE o.household_id=$1 AND o.connection_revision=c.revision AND c.site_allowlist ? o.site_id ORDER BY c.label,o.site_id LIMIT 33").bind(hid).fetch_all(&s.db).await?;
    let removed: std::collections::HashSet<String> = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM network_devices WHERE household_id=$1 AND removed_at IS NOT NULL",
    )
    .bind(hid)
    .fetch_all(&s.db)
    .await?
    .into_iter()
    .map(|id| id.to_string())
    .collect();
    for row in &mut rows {
        if let Some(clients) = row["snapshot"]["clients"].as_array_mut() {
            clients.retain(|client| {
                !client["device_id"]
                    .as_str()
                    .is_some_and(|id| removed.contains(id))
            });
        }
    }
    let mut truncated = rows.len() > 32;
    let mut bytes = 0;
    let mut sites = Vec::new();
    for row in rows.into_iter().take(32) {
        bytes += row.to_string().len();
        if bytes > 1_048_576 {
            truncated = true;
            break;
        }
        sites.push(row);
    }
    Ok(Json(
        json!({"server_as_of":Utc::now(),"sites":sites,"truncated":truncated}),
    ))
}
async fn refresh(
    Path((hid, cid)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    let row = service::read_authorized(&s.db, hid, user.user_id, cid).await?;
    if row.auth_kind != "session" {
        return Err(ApiError::conflict(
            "Automatic observations require a supported UniFi console connection",
        ));
    }
    let recent:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_router_observations WHERE household_id=$1 AND connection_id=$2 AND connection_revision=$3 AND observed_at>clock_timestamp()-interval '15 seconds')").bind(hid).bind(cid).bind(row.revision).fetch_one(&s.db).await?;
    if !recent {
        tokio::time::timeout(std::time::Duration::from_secs(90), collect(&s, &row))
            .await
            .map_err(|_| {
                ApiError::conflict(
                    "Router refresh is taking too long; saved observations remain available",
                )
            })??;
    }
    service::finish_read(&s.db, hid, user.user_id, &row).await?;
    Ok(Json(json!({"refreshed":true})))
}
async fn dns(
    Path((hid, did)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    authz::require_network_admin(&s.db, user.user_id, hid).await?;
    let mut conn = s.db.acquire().await?;
    let ids = super::device_links::members(&mut conn, hid, did)
        .await?
        .into_iter()
        .map(|id| id.to_string())
        .collect::<Vec<_>>();
    drop(conn);
    let addresses:Vec<String>=sqlx::query_scalar("SELECT DISTINCT client->>'address' FROM network_router_observations o JOIN network_controller_connections c ON c.household_id=o.household_id AND c.id=o.connection_id CROSS JOIN LATERAL jsonb_array_elements(o.snapshot->'clients') client WHERE o.household_id=$1 AND o.connection_revision=c.revision AND c.site_allowlist ? o.site_id AND o.observed_at>clock_timestamp()-interval '180 seconds' AND client->>'device_id'=ANY($2) AND client->>'address' IS NOT NULL ORDER BY 1 LIMIT 17").bind(hid).bind(ids).fetch_all(&s.db).await?;
    if addresses.is_empty() || addresses.len() > 16 {
        return Err(ApiError::conflict(
            "Refresh the router to check this device’s current address",
        ));
    }
    let address = &addresses[0];
    let mut events:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('domain',name,'allow',allow,'reason',reason_code,'observed_at',observed_at) FROM network_dns_events WHERE household_id=$1 AND client_addr=ANY($2) AND observed_at>clock_timestamp()-interval '24 hours' ORDER BY observed_at DESC,event_id DESC LIMIT 41").bind(hid).bind(&addresses).fetch_all(&s.db).await?;
    let truncated = events.len() > 40;
    events.truncate(40);
    Ok(Json(
        json!({"address":address,"addresses":addresses,"events":events,"truncated":truncated,"evidence":"current_router_address","address_history_unknown":true}),
    ))
}
pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/network/households/{hid}/router-observations", get(read))
        .route(
            "/network/households/{hid}/router-observations/devices/{did}/dns",
            get(dns),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/observe",
            post(refresh),
        )
}
pub(crate) fn start(state: Weak<AppState>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut cursor = Uuid::nil();
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(90));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            let Some(s) = state.upgrade() else { break };
            let ids:Result<Vec<(Uuid,Uuid)>,_>=sqlx::query_as("SELECT household_id,id FROM network_controller_connections WHERE auth_kind='session' AND id>$1 ORDER BY id LIMIT 32").bind(cursor).fetch_all(&s.db).await;
            let Ok(ids) = ids else {
                tracing::warn!("Router observation inventory read failed");
                continue;
            };
            if ids.is_empty() {
                cursor = Uuid::nil();
                continue;
            }
            for (hid, cid) in ids {
                cursor = cid;
                let Ok(mut conn) = s.db.acquire().await else {
                    continue;
                };
                let row = db::find_connection(&mut conn, hid, cid).await;
                drop(conn);
                if let Ok(Some(row)) = row {
                    match tokio::time::timeout(
                        std::time::Duration::from_secs(60),
                        collect(&s, &row),
                    )
                    .await
                    {
                        Ok(Ok(())) => {}
                        _ => tracing::warn!(
                            "Router observation refresh failed; retaining last successful snapshot"
                        ),
                    }
                }
            }
            // A short page repeats on the next interval; full pages advance without starvation.
            let more:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_controller_connections WHERE auth_kind='session' AND id>$1)").bind(cursor).fetch_one(&s.db).await.unwrap_or(true);
            if !more {
                cursor = Uuid::nil();
            }
        }
    })
}
