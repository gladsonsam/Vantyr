//! HTTP handlers for the events-only DNS reporter observation. The worker
//! route is cookie-free and needs the scoped bearer command; the admin read
//! inherits session + CSRF and needs an explicit household grant.
//!
//! Nothing here reports online/offline, coverage, probes or enforcement.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::rejection::JsonRejection;
use axum::extract::{ConnectInfo, Extension, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use chrono::Utc;
use serde_json::json;
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};
use crate::http::{audit_ip, AuthUser};
use crate::state::AppState;

use super::dns_events_reporter_dto::{ReporterAck, ReporterStatusBody, ReportersView};
use super::dns_events_reporter_service;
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

// ─── Admin read ──────────────────────────────────────────────────────────────

async fn require_reporters_read(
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

pub async fn reporters_list(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
) -> ApiResult<Json<ReportersView>> {
    require_reporters_read(&s.db, user.user_id, hid).await?;
    Ok(Json(
        dns_events_reporter_service::reporters_view(&s.db, hid, Utc::now()).await?,
    ))
}

// ─── Worker ingest ───────────────────────────────────────────────────────────

pub async fn worker_status(
    State(s): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    body: Result<Json<ReporterStatusBody>, JsonRejection>,
) -> ApiResult<Json<ReporterAck>> {
    let body = body.map_err(reject_json)?.0;
    let bearer = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    let ack = dns_events_reporter_service::ingest_status(&s.db, bearer, body, Utc::now()).await?;

    let ip = audit_ip(&headers, addr);
    gateway_api::audit_worker(
        &s,
        ack.household_id,
        ip.as_deref(),
        "network_dns_reporter_status",
        json!({
            "gateway_id": ack.gateway_id,
            "boot_id": ack.boot_id,
        }),
    )
    .await;

    Ok(Json(ack))
}
