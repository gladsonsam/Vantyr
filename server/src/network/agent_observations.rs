//! Joins read-only DNS evidence to current authenticated agent address reports.
//! No household enrollment, ownership, DNS policy identity or router dependency.
use super::authz;
use crate::{
    agents::network_evidence::KEY,
    error::{ApiError, ApiResult},
    http::AuthUser,
    state::AppState,
};
use axum::{
    extract::{Extension, Path, State},
    routing::get,
    Json, Router,
};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};
use uuid::Uuid;

/// Addresses that connected agents currently hold, without the ones that are
/// shared or that the router attributes to different hardware.
pub(super) async fn bindings(s: &AppState, hid: Uuid) -> ApiResult<Vec<Value>> {
    let rows: Vec<(Uuid,Value)> = sqlx::query_as("SELECT agent_id,info FROM agent_info WHERE updated_at>clock_timestamp()-interval '660 seconds'").fetch_all(&s.db).await?;
    let active: HashMap<Uuid, Uuid> = s
        .agents
        .connections
        .lock()
        .iter()
        .map(|(id, c)| (*id, c.conn_id))
        .collect();
    let mut candidates = Vec::new();
    for (id, info) in rows {
        let evidence = &info[KEY];
        if evidence["connection"]
            .as_str()
            .and_then(|v| Uuid::parse_str(v).ok())
            != active.get(&id).copied()
            || !active.contains_key(&id)
        {
            continue;
        }
        for binding in evidence["addresses"].as_array().into_iter().flatten() {
            candidates.push(json!({"agent_id":id,"mac":binding["mac"],"address":binding["address"],"since":binding["since"],"observed_at":evidence["observed_at"]}));
        }
    }
    // Multiple agents or a disagreeing fresh router identity at an IP are ambiguous.
    let mut owners: HashMap<String, HashSet<String>> = HashMap::new();
    for row in &candidates {
        owners
            .entry(row["address"].as_str().unwrap_or_default().into())
            .or_default()
            .insert(row["agent_id"].to_string());
    }
    let router: Vec<(String,String)> = sqlx::query_as("SELECT client->>'address',client->>'canonical_key' FROM network_router_observations o JOIN network_controller_connections c ON c.id=o.connection_id AND c.household_id=o.household_id CROSS JOIN LATERAL jsonb_array_elements(o.snapshot->'clients') client WHERE o.household_id=$1 AND o.connection_revision=c.revision AND c.site_allowlist ? o.site_id AND o.observed_at>clock_timestamp()-interval '180 seconds' AND client->'connected' IS DISTINCT FROM 'false'::jsonb AND client->>'address' IS NOT NULL AND client->>'canonical_key' IS NOT NULL").bind(hid).fetch_all(&s.db).await?;
    candidates.retain(|r| {
        let address = r["address"].as_str().unwrap_or_default();
        owners.get(address).is_some_and(|o| o.len() == 1)
            && !router
                .iter()
                .any(|(ip, mac)| ip == address && r["mac"].as_str() != Some(mac.as_str()))
    });
    Ok(candidates)
}
async fn observations(s: &AppState, hid: Uuid) -> ApiResult<Vec<Value>> {
    let mut candidates = bindings(s, hid).await?;
    let seen: Vec<(String,DateTime<Utc>)> = sqlx::query_as("SELECT b.address,max(e.observed_at) FROM jsonb_to_recordset($2) AS b(address text,since timestamptz) CROSS JOIN LATERAL (SELECT observed_at FROM network_dns_events WHERE household_id=$1 AND client_addr=b.address AND observed_at>=GREATEST(b.since,clock_timestamp()-interval '24 hours') ORDER BY observed_at DESC,id DESC LIMIT 1) e GROUP BY b.address")
        .bind(hid).bind(json!(candidates)).fetch_all(&s.db).await?;
    for row in &mut candidates {
        row["last_dns_seen"] = seen
            .iter()
            .find(|(ip, _)| row["address"].as_str() == Some(ip.as_str()))
            .map(|(_, at)| json!(at))
            .unwrap_or(Value::Null);
    }
    Ok(candidates)
}
async fn read(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    authz::require_network_admin(&s.db, user.user_id, hid).await?;
    let infos: Vec<(Uuid, Value)> = sqlx::query_as("SELECT agent_id,info FROM agent_info")
        .fetch_all(&s.db)
        .await?;
    let identities: Vec<Value> = infos
        .into_iter()
        .map(|(agent_id, info)| {
            let macs: std::collections::BTreeSet<String> =
                crate::agents::network_evidence::adapters(&info)
                    .into_iter()
                    .map(|(mac, _)| mac)
                    .collect();
            json!({"agent_id":agent_id,"macs":macs})
        })
        .collect();
    Ok(Json(
        json!({"server_as_of":Utc::now(),"identities":identities,"bindings":observations(&s,hid).await?}),
    ))
}
async fn dns(
    Path((hid, aid)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    authz::require_network_admin(&s.db, user.user_id, hid).await?;
    let rows: Vec<Value> = bindings(&s, hid)
        .await?
        .into_iter()
        .filter(|r| r["agent_id"].as_str() == Some(aid.to_string().as_str()))
        .collect();
    if rows.is_empty() {
        return Err(ApiError::conflict(
            "Waiting for a current, unique agent network address",
        ));
    }
    let addresses: Vec<String> = rows
        .iter()
        .filter_map(|r| r["address"].as_str().map(str::to_owned))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let mut events: Vec<Value> = sqlx::query_scalar("SELECT jsonb_build_object('domain',name,'allow',allow,'reason',reason_code,'observed_at',observed_at) FROM jsonb_to_recordset($2) AS b(address text,since timestamptz) CROSS JOIN LATERAL (SELECT * FROM network_dns_events e WHERE e.household_id=$1 AND e.client_addr=b.address AND e.observed_at>=GREATEST(b.since,clock_timestamp()-interval '24 hours') ORDER BY e.observed_at DESC,e.id DESC LIMIT 41) recent ORDER BY observed_at DESC,id DESC LIMIT 41")
        .bind(hid).bind(json!(rows)).fetch_all(&s.db).await?;
    let truncated = events.len() > 40;
    events.truncate(40);
    Ok(Json(
        json!({"address":addresses[0],"addresses":addresses,"events":events,"truncated":truncated,"evidence":"current_agent_address","matching_window":"continuous_agent_observation"}),
    ))
}
pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/network/households/{hid}/agent-observations", get(read))
        .route(
            "/network/households/{hid}/agent-observations/{aid}/dns",
            get(dns),
        )
}
