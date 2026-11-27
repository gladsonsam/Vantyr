//! HTTP handlers for durable proxy events. Admin read routes inherit the `/api`
//! session cookie + CSRF middleware and need an explicit household grant. The
//! worker ingest route is cookie-free and needs a scoped Bearer command.
//!
//! Nothing here publishes policy, claims enforcement or reports verification.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::rejection::JsonRejection;
use axum::extract::{ConnectInfo, Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use chrono::Utc;
use serde_json::json;
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};
use crate::http::{audit_ip, AuthUser};
use crate::state::AppState;

use super::proxy_events_dto::{EventBatchBody, EventQueryParams, StatsQueryParams};
use super::proxy_events_service::{self, SearchOutcome, StatsOutcome};
use super::{authz, gateway_api};

fn reject_json(rejection: JsonRejection) -> ApiError {
    if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
        ApiError::status(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request body exceeds the bound",
        )
    } else {
        ApiError::bad_request("invalid or unsupported request fields")
    }
}

async fn require_events_read(
    pool: &sqlx::PgPool,
    user_id: Uuid,
    household_id: Uuid,
) -> ApiResult<()> {
    let admin = authz::has_grant(pool, user_id, household_id, authz::NetworkGrant::Admin).await?;
    let events = authz::has_grant(pool, user_id, household_id, authz::NetworkGrant::Events).await?;
    if admin || events {
        Ok(())
    } else {
        Err(ApiError::forbidden())
    }
}

// ─── Admin reads ─────────────────────────────────────────────────────────────

pub async fn events_search(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<EventQueryParams>,
) -> ApiResult<Json<SearchOutcome>> {
    require_events_read(&s.db, user.user_id, hid).await?;
    Ok(Json(
        proxy_events_service::search(&s.db, hid, user.user_id, &params, Utc::now()).await?,
    ))
}

pub async fn events_stats(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    Query(params): Query<StatsQueryParams>,
) -> ApiResult<Json<StatsOutcome>> {
    require_events_read(&s.db, user.user_id, hid).await?;

    Ok(Json(
        proxy_events_service::stats(&s.db, hid, user.user_id, &params, Utc::now()).await?,
    ))
}

// ─── Worker ingest ───────────────────────────────────────────────────────────

pub async fn worker_ingest(
    State(s): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    body: Result<Json<EventBatchBody>, JsonRejection>,
) -> ApiResult<Json<serde_json::Value>> {
    let body = body.map_err(reject_json)?.0;
    let bearer = if headers
        .get_all(axum::http::header::AUTHORIZATION)
        .iter()
        .count()
        == 1
    {
        headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
    } else {
        None
    };
    let outcome = proxy_events_service::ingest(&s.db, bearer, body, Utc::now()).await?;

    let ip = audit_ip(&headers, addr);
    gateway_api::audit_worker(
        &s,
        outcome.household_id,
        ip.as_deref(),
        "network_proxy_events_ingest",
        json!({
            "gateway_id": outcome.gateway_id,
            "batch_id": outcome.batch_id,
            "event_count": outcome.event_count,
            "inserted": outcome.inserted,
            "replayed": outcome.replayed,
        }),
    )
    .await;

    Ok(Json(json!({
        "ok": true,
        "household_id": outcome.household_id,
        "gateway_id": outcome.gateway_id,
        "batch_id": outcome.batch_id,
        "event_count": outcome.event_count,
        "inserted": outcome.inserted,
        "duplicates": outcome.duplicates,
        "replayed": outcome.replayed,
        "worker_instance_id": outcome.worker_instance_id,
        "reported_dropped_events": outcome.reported_dropped_events,
        "history_complete": false,
        "identity_provenance": "worker_reported_not_server_verified",
        "worker_instance_assurance": "worker_reported",
        "dedupe_scope": "retained_receipts_and_event_ids",
    })))
}
