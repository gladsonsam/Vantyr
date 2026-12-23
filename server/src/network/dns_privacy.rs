//! Household-admin retention choices beneath the process-wide privacy ceilings.
use super::{
    authz, db, dns_events_db,
    dns_events_retention::{self, DnsEventRetention},
    network_alert_retention,
};
use crate::{
    error::{ApiError, ApiResult},
    http::AuthUser,
    state::AppState,
};
use axum::{
    extract::{Extension, Path, State},
    Json,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveBody {
    pub expected_version: i64,
    pub keep_days: i64,
    pub max_queries: i64,
}
#[derive(Serialize)]
pub struct View {
    pub version: i64,
    pub keep_days: i64,
    pub max_queries: i64,
    pub max_keep_days: i64,
    pub max_query_limit: i64,
}
pub async fn get(
    Path(hid): Path<Uuid>,
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
) -> ApiResult<Json<View>> {
    authz::require_network_admin(&state.db, user.user_id, hid).await?;
    let mut tx = state.db.begin().await?;
    // Values and their compare-and-set version must come from one read snapshot.
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    let cfg = DnsEventRetention::for_household(&mut tx, hid).await?;
    let version: Option<i64> = sqlx::query_scalar(
        "SELECT version FROM network_dns_retention_settings WHERE household_id=$1",
    )
    .bind(hid)
    .fetch_optional(&mut *tx)
    .await?;
    let max = DnsEventRetention::from_env().clamped();
    Ok(Json(View {
        version: version.unwrap_or(0),
        keep_days: cfg.max_age_days,
        max_queries: cfg.max_per_household,
        max_keep_days: max.max_age_days,
        max_query_limit: max.max_per_household,
    }))
}
pub async fn save(
    Path(hid): Path<Uuid>,
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    Json(body): Json<SaveBody>,
) -> ApiResult<Json<View>> {
    let ceiling = DnsEventRetention::from_env().clamped();
    if body.expected_version < 0
        || !(1..=ceiling.max_age_days).contains(&body.keep_days)
        || !(1..=ceiling.max_per_household).contains(&body.max_queries)
    {
        return Err(ApiError::bad_request(
            "Choose a retention period and query count within the server limits",
        ));
    }
    let mut tx = state.db.begin().await?;
    db::lock_household(&mut tx, hid).await?;
    if !authz::has_grant_on_conn(&mut tx, user.user_id, hid, authz::NetworkGrant::Admin).await? {
        return Err(ApiError::forbidden());
    }
    let previous=sqlx::query("SELECT version,keep_days,max_queries FROM network_dns_retention_settings WHERE household_id=$1").bind(hid).fetch_optional(&mut *tx).await?;
    let version = previous
        .as_ref()
        .map(|r| r.get::<i64, _>("version"))
        .unwrap_or(0);
    if version != body.expected_version {
        return Err(ApiError::conflict(
            "DNS retention changed elsewhere; reload and try again",
        ));
    }
    let next = version
        .checked_add(1)
        .ok_or_else(|| ApiError::conflict("Retention version exhausted"))?;
    sqlx::query("INSERT INTO network_dns_retention_settings(household_id,version,keep_days,max_queries) VALUES($1,$2,$3,$4) ON CONFLICT(household_id) DO UPDATE SET version=$2,keep_days=$3,max_queries=$4").bind(hid).bind(next).bind(body.keep_days).bind(body.max_queries).execute(&mut *tx).await?;
    let now = Utc::now();
    let cutoff = now - chrono::Duration::days(body.keep_days);
    network_alert_retention::shorten_dns(&mut tx, hid, now, body.keep_days).await?;
    dns_events_db::prune_household_batches(&mut tx, hid, cutoff, ceiling.max_batches_per_household)
        .await?;
    sqlx::query("INSERT INTO network_audit(household_id,actor,action,status,detail) VALUES($1,$2,'dns_retention_changed','ok',$3)").bind(hid).bind(&user.username).bind(serde_json::json!({"version":next,"keep_days":body.keep_days,"max_queries":body.max_queries})).execute(&mut *tx).await?;
    tx.commit().await?;
    delete_past_limits(&state.db, hid).await;
    Ok(Json(View {
        version: next,
        keep_days: body.keep_days,
        max_queries: body.max_queries,
        max_keep_days: ceiling.max_age_days,
        max_query_limit: ceiling.max_per_household,
    }))
}

/// Lookups past the new age limit are hidden from the moment the setting is saved.
/// Deleting up to two million rows takes a minute or so, so a large job finishes
/// after the response; an interrupted one is picked up by ingest and the sweep.
async fn delete_past_limits(pool: &sqlx::PgPool, hid: Uuid) {
    let pool = pool.clone();
    let task = tokio::spawn(async move {
        if let Err(error) = dns_events_retention::enforce(&pool, hid, usize::MAX).await {
            tracing::warn!(%error, "DNS lookups past the new limits were not all deleted");
        }
    });
    let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
}
