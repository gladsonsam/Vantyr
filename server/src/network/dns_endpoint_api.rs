//! Source-only handlers for DNS endpoint reporting and advertised intent.
//! ROOT mounts these later; they are not registered on any router here. Audit
//! detail stays metadata-only: no listener address, target, qname or proof.

use std::{net::SocketAddr, sync::Arc};

use axum::{
    extract::{rejection::JsonRejection, ConnectInfo, Extension, Path, State},
    http::HeaderMap,
    Json,
};
use chrono::Utc;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    error::{ApiError, ApiResult},
    http::{audit_ip, AuthUser},
    state::AppState,
};

use super::{api, authz, dns_endpoint_dto as dto, dns_endpoint_service as service, gateway_api};

fn reject_json(_: JsonRejection) -> ApiError {
    ApiError::bad_request("invalid or unsupported endpoint fields")
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
}

/// Cookie-free authenticated worker report.
pub async fn report_endpoints(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    body: Result<Json<dto::EndpointReportBody>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let body = body.map_err(reject_json)?.0;
    let outcome = service::report_endpoints(&state.db, bearer(&headers), body, Utc::now()).await?;
    gateway_api::audit_worker(
        &state,
        outcome.household_id,
        audit_ip(&headers, addr).as_deref(),
        "network_dns_endpoints_reported",
        json!({
            "gateway_id": outcome.gateway_id,
            "report_id": outcome.receipt.report_id,
        }),
    )
    .await;
    Ok(Json(json!(outcome.receipt)))
}

/// Admin GET of the latest authenticated endpoint report.
pub async fn endpoints(
    Path((hid, gid)): Path<(Uuid, Uuid)>,
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
) -> ApiResult<Json<Value>> {
    authz::require_network_admin(&state.db, user.user_id, hid).await?;
    let view = service::endpoints_view(&state.db, user.user_id, hid, gid).await?;
    api::audit_network(
        &state,
        &user,
        audit_ip(&headers, addr).as_deref(),
        hid,
        "network_dns_endpoints_read",
        json!({ "gateway_id": gid, "has_report": view.report.is_some() }),
    )
    .await;
    Ok(Json(json!(view)))
}

/// Admin PUT of advertised intent with exact CAS.
pub async fn put_intent(
    Path((hid, gid)): Path<(Uuid, Uuid)>,
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    body: Result<Json<dto::PutAdvertisedIntentBody>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    authz::require_network_admin(&state.db, user.user_id, hid).await?;
    let body = body.map_err(reject_json)?.0;
    let view = service::put_intent(&state.db, user.user_id, hid, gid, body, Utc::now()).await?;
    api::audit_network(
        &state,
        &user,
        audit_ip(&headers, addr).as_deref(),
        hid,
        "network_dns_intent_saved",
        json!({ "gateway_id": gid, "version": view.version }),
    )
    .await;
    Ok(Json(json!(view)))
}

/// Admin status: report, intent and the bounded latest controlled-query marker.
pub async fn status(
    Path((hid, gid)): Path<(Uuid, Uuid)>,
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
) -> ApiResult<Json<Value>> {
    authz::require_network_admin(&state.db, user.user_id, hid).await?;
    let view = service::status(&state.db, user.user_id, hid, gid).await?;
    api::audit_network(
        &state,
        &user,
        audit_ip(&headers, addr).as_deref(),
        hid,
        "network_dns_endpoint_status_read",
        json!({ "gateway_id": gid }),
    )
    .await;
    Ok(Json(json!(view)))
}
