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
pub(super) async fn collect(s: &AppState, row: &db::ConnectionRow) -> ApiResult<()> {
    let _permit = service::controller_io()?;
    if !matches!(row.auth_kind.as_str(), "session" | "api_key") {
        return Ok(());
    }
    let sites: Vec<String> = serde_json::from_value(row.site_allowlist.clone())
        .map_err(|_| ApiError::conflict("Router sites need review"))?;
    if sites.len() > 64 {
        return Err(ApiError::conflict("Too many router sites"));
    }
    let store = service::custody(&s.controller_credentials)?;
    for site in sites {
        let snapshot = service::network_visibility(row, store, &site).await?;
        let mut tx = s.db.begin().await?;
        super::db::lock_household(&mut tx, row.household_id).await?;
        let current = db::lock_connection(&mut tx, row.household_id, row.id)
            .await?
            .ok_or_else(|| ApiError::conflict("Router removed"))?;
        if current.revision != row.revision || current.credential_version != row.credential_version
        {
            return Err(ApiError::conflict("Router changed during discovery"));
        }
        let mut count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM network_devices WHERE household_id=$1")
                .bind(row.household_id)
                .fetch_one(&mut *tx)
                .await?;
        let mut value = serde_json::to_value(snapshot).map_err(|e| ApiError::Internal(e.into()))?;
        let previous: Option<Value> = sqlx::query_scalar("SELECT snapshot FROM network_router_observations WHERE household_id=$1 AND connection_id=$2 AND site_id=$3 AND connection_revision=$4")
            .bind(row.household_id).bind(row.id).bind(&site).bind(row.revision).fetch_optional(&mut *tx).await?;
        // A slower concurrent manual refresh must not replace a newer poll.
        if previous.as_ref().and_then(|p| p["window_end"].as_i64()) > value["window_end"].as_i64() {
            tx.rollback().await?;
            continue;
        }
        for client in value["clients"]
            .as_array_mut()
            .ok_or_else(|| ApiError::conflict("Invalid router observation"))?
        {
            let key = client["canonical_key"].as_str().unwrap_or_default();
            let existing: Option<(Uuid, String)> = sqlx::query_as(
                "SELECT id,label FROM network_devices WHERE household_id=$1 AND canonical_key=$2",
            )
            .bind(row.household_id)
            .bind(key)
            .fetch_optional(&mut *tx)
            .await?;
            let record = if let Some(device) = existing {
                Some(device)
            } else if count < 4096 {
                let label: String = client["label"]
                    .as_str()
                    .unwrap_or("Unnamed device")
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(120)
                    .collect();
                let label = if label.trim().is_empty() {
                    "Unnamed device"
                } else {
                    label.trim()
                };
                let device: (Uuid, String) = sqlx::query_as("INSERT INTO network_devices(household_id,canonical_key,label,device_type,shared) VALUES($1,$2,$3,'other',false) ON CONFLICT(household_id,canonical_key) DO UPDATE SET canonical_key=EXCLUDED.canonical_key RETURNING id,label")
                    .bind(row.household_id).bind(key).bind(label).fetch_one(&mut *tx).await?;
                count += 1;
                Some(device)
            } else {
                None
            };
            client["router_label"] = client["label"].clone();
            if let Some((id, label)) = record {
                client["device_id"] = json!(id);
                client["label"] = json!(label);
            } else {
                client["device_id"] = Value::Null;
            }
        }
        merge_client_observations(&mut value, previous.as_ref(), Utc::now());
        sqlx::query("INSERT INTO network_router_observations(household_id,connection_id,site_id,connection_revision,snapshot) VALUES($1,$2,$3,$4,$5) ON CONFLICT(household_id,connection_id,site_id) DO UPDATE SET connection_revision=EXCLUDED.connection_revision,snapshot=EXCLUDED.snapshot,observed_at=clock_timestamp()")
            .bind(row.household_id).bind(row.id).bind(site).bind(row.revision).bind(value).execute(&mut *tx).await?;
        tx.commit().await?;
    }
    Ok(())
}

/// Retain last-seen for disconnected clients and track the interval during
/// which a router continuously reports a device at one address. This is weak
/// observation evidence, never a device/person authorization.
fn merge_client_observations(
    current: &mut Value,
    previous: Option<&Value>,
    observed: chrono::DateTime<Utc>,
) {
    let Some(rows) = current["clients"].as_array_mut() else {
        return;
    };
    let old = previous.and_then(|p| p["clients"].as_array());
    let continuous = previous
        .and_then(|p| p["window_end"].as_i64())
        .is_some_and(|last| {
            last <= observed.timestamp_millis() && observed.timestamp_millis() - last <= 180_000
        });
    for row in rows.iter_mut() {
        row["connected"] = json!(true);
        row["address_since"] = if row["address"].is_string() {
            old.filter(|_| continuous)
                .and_then(|rows| {
                    rows.iter().find(|old| {
                        old["canonical_key"] == row["canonical_key"]
                            && old["address"] == row["address"]
                            && old["connected"] != json!(false)
                    })
                })
                .and_then(|old| old["address_since"].as_str())
                .and_then(|s| s.parse::<chrono::DateTime<Utc>>().ok())
                .filter(|since| *since <= observed)
                .map(|since| json!(since))
                .unwrap_or_else(|| json!(observed))
        } else {
            Value::Null
        };
    }
    let keys: std::collections::HashSet<String> = rows
        .iter()
        .filter_map(|c| c["canonical_key"].as_str().map(str::to_owned))
        .collect();
    if let Some(old) = old {
        for client in old {
            let Some(key) = client["canonical_key"].as_str() else {
                continue;
            };
            if keys.contains(key) || rows.len() >= 4096 {
                continue;
            }
            let mut client = client.clone();
            client["connected"] = json!(false);
            client["address"] = Value::Null;
            client["address_since"] = Value::Null;
            client["applications"] = json!([]);
            rows.push(client);
        }
    }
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
    if !matches!(row.auth_kind.as_str(), "session" | "api_key") {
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
/// Every address a fresh router snapshot shows a known device at, and since when.
/// The same address can appear for more than one device; callers treat that as
/// ambiguous.
pub(super) async fn current_addresses(
    pool: &sqlx::PgPool,
    hid: Uuid,
) -> sqlx::Result<Vec<(String, Uuid, chrono::DateTime<Utc>)>> {
    sqlx::query_as(
        r"SELECT client->>'address', d.id,
                 COALESCE(client->>'address_since', o.observed_at::text)::timestamptz
          FROM network_router_observations o
          JOIN network_controller_connections c ON c.household_id=o.household_id AND c.id=o.connection_id
          CROSS JOIN LATERAL jsonb_array_elements(o.snapshot->'clients') client
          JOIN network_devices d ON d.household_id=o.household_id AND d.id::text=client->>'device_id' AND d.removed_at IS NULL
          WHERE o.household_id=$1 AND o.connection_revision=c.revision AND c.site_allowlist ? o.site_id
            AND o.observed_at>clock_timestamp()-interval '180 seconds'
            AND client->'connected' IS DISTINCT FROM 'false'::jsonb
            AND client->>'address' IS NOT NULL",
    )
    .bind(hid)
    .fetch_all(pool)
    .await
}
async fn dns(
    Path((hid, did)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    authz::require_network_admin(&s.db, user.user_id, hid).await?;
    let mut conn = s.db.acquire().await?;
    let ids = super::device_links::members(&mut conn, hid, did).await?;
    drop(conn);
    // A source address shared by different device records is ambiguous. Do not
    // borrow another household/site's identity or attribute pre-lease history.
    let seen = current_addresses(&s.db, hid).await?;
    let mut bindings: std::collections::BTreeMap<String, chrono::DateTime<Utc>> =
        std::collections::BTreeMap::new();
    for (address, device, since) in &seen {
        if ids.contains(device)
            && !seen
                .iter()
                .any(|(other, holder, _)| other == address && holder != device)
        {
            let start = bindings.entry(address.clone()).or_insert(*since);
            *start = (*start).min(*since);
        }
    }
    let addresses: Vec<String> = bindings.keys().cloned().collect();
    if addresses.is_empty() || addresses.len() > 16 {
        return Err(ApiError::conflict(
            "Refresh the router to check this device’s current address",
        ));
    }
    let address = &addresses[0];
    let since: Vec<chrono::DateTime<Utc>> = bindings.values().copied().collect();
    let mut events: Vec<Value> = sqlx::query_scalar(r"
        SELECT jsonb_build_object('domain',name,'allow',allow,'reason',reason_code,'observed_at',observed_at)
        FROM unnest($2::text[], $3::timestamptz[]) b(address,since) CROSS JOIN LATERAL (
            SELECT * FROM network_dns_events e
            WHERE e.household_id=$1 AND e.client_addr=b.address
              AND e.observed_at>=GREATEST(b.since,clock_timestamp()-interval '24 hours')
            ORDER BY e.observed_at DESC,e.id DESC LIMIT 41
        ) recent
        ORDER BY observed_at DESC,id DESC LIMIT 41
    ").bind(hid).bind(&addresses).bind(&since).fetch_all(&s.db).await?;
    let truncated = events.len() > 40;
    events.truncate(40);
    Ok(Json(
        json!({"address":address,"addresses":addresses,"events":events,"truncated":truncated,"evidence":"current_router_address","address_history_unknown":true,"matching_window":"continuous_router_observation"}),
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
            let ids:Result<Vec<(Uuid,Uuid)>,_>=sqlx::query_as("SELECT household_id,id FROM network_controller_connections WHERE auth_kind IN ('session','api_key') AND id>$1 ORDER BY id LIMIT 32").bind(cursor).fetch_all(&s.db).await;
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
            let more:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_controller_connections WHERE auth_kind IN ('session','api_key') AND id>$1)").bind(cursor).fetch_one(&s.db).await.unwrap_or(true);
            if !more {
                cursor = Uuid::nil();
            }
        }
    })
}

#[cfg(test)]
mod observation_tests {
    use super::*;
    #[test]
    fn disappeared_clients_retain_last_seen_without_a_current_address() {
        let mut current = json!({"clients":[]});
        let old = json!({"clients":[{"canonical_key":"mac","last_seen":100,"address":"192.168.1.20","applications":[1]}]});
        merge_client_observations(&mut current, Some(&old), Utc::now());
        assert_eq!(current["clients"][0]["last_seen"], 100);
        assert_eq!(current["clients"][0]["connected"], false);
        assert!(current["clients"][0]["address"].is_null());
        assert_eq!(current["clients"][0]["applications"], json!([]));
    }
    #[test]
    fn an_address_change_or_disconnect_resets_dns_matching_history() {
        let before = "2026-12-01T00:00:00Z"
            .parse::<chrono::DateTime<Utc>>()
            .unwrap();
        let now = before + chrono::Duration::hours(1);
        let old = json!({"window_end": now.timestamp_millis() - 90_000, "clients":[{"canonical_key":"mac","connected":true,"address":"192.168.1.20","address_since":before}]});
        let mut unchanged = json!({"clients":[{"canonical_key":"mac","address":"192.168.1.20"}]});
        merge_client_observations(&mut unchanged, Some(&old), now);
        assert_eq!(unchanged["clients"][0]["address_since"], json!(before));
        let mut stale = old.clone();
        stale["window_end"] = json!(now.timestamp_millis() - 181_000);
        let mut after_gap = json!({"clients":[{"canonical_key":"mac","address":"192.168.1.20"}]});
        merge_client_observations(&mut after_gap, Some(&stale), now);
        assert_eq!(after_gap["clients"][0]["address_since"], json!(now));
        let mut changed = json!({"clients":[{"canonical_key":"mac","address":"192.168.1.21"}]});
        merge_client_observations(&mut changed, Some(&old), now);
        assert_eq!(changed["clients"][0]["address_since"], json!(now));
        let mut disconnected = old.clone();
        disconnected["clients"][0]["connected"] = json!(false);
        merge_client_observations(&mut unchanged, Some(&disconnected), now);
        assert_eq!(unchanged["clients"][0]["address_since"], json!(now));
    }
}
