//! Source-only handlers for controlled-query verification. ROOT mounts these
//! later. No qname, nonce, proof or TXT answer ever enters an audit detail: the
//! only witness recorded is a bounded metadata marker.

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

use super::{
    api, authz, dns_verification_dto as dto, dns_verification_service as service, gateway_api,
};

fn reject_json(_: JsonRejection) -> ApiError {
    ApiError::bad_request("invalid or unsupported verification fields")
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
}

/// Cookie-free authenticated worker pull of undelivered challenges.
pub async fn read_challenges(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    body: Result<Json<dto::ChallengeReadBody>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let body = body.map_err(reject_json)?.0;
    let outcome = service::read_challenges(&state.db, bearer(&headers), body, Utc::now()).await?;
    let count = outcome.response.challenges.len();
    gateway_api::audit_worker(
        &state,
        outcome.household_id,
        audit_ip(&headers, addr).as_deref(),
        "network_dns_verification_read",
        json!({
            "gateway_id": outcome.gateway_id,
            "delivered": count,
        }),
    )
    .await;
    Ok(Json(json!(outcome.response)))
}

/// Admin issue. The exact cookie session id is supplied only from AuthUser;
/// the body carries the opaque origin id the server must prove live.
pub async fn issue_challenge(
    Path((hid, gid)): Path<(Uuid, Uuid)>,
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    body: Result<Json<dto::IssueChallengeBody>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    authz::require_network_admin(&state.db, user.user_id, hid).await?;
    let body = body.map_err(reject_json)?.0;
    let result = service::issue_challenge(
        &state.db,
        user.user_id,
        user.dashboard_session_id,
        hid,
        gid,
        body,
        Utc::now(),
    )
    .await?;
    api::audit_network(
        &state,
        &user,
        audit_ip(&headers, addr).as_deref(),
        hid,
        "network_dns_verification_issued",
        json!({
            "gateway_id": gid,
            "challenge_id": result.challenge_id,
            "scope": result.scope,
        }),
    )
    .await;
    Ok(Json(json!(result)))
}

/// Admin completion of one challenge by its path id. No target device/person
/// coordinate is accepted from the caller.
pub async fn complete_challenge(
    Path((hid, gid, challenge_id)): Path<(Uuid, Uuid, Uuid)>,
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    body: Result<Json<dto::CompleteChallengeBody>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    authz::require_network_admin(&state.db, user.user_id, hid).await?;
    let body = body.map_err(reject_json)?.0;
    let result = service::complete_challenge(
        &state.db,
        user.user_id,
        user.dashboard_session_id,
        hid,
        gid,
        challenge_id,
        body,
        Utc::now(),
    )
    .await?;
    api::audit_network(
        &state,
        &user,
        audit_ip(&headers, addr).as_deref(),
        hid,
        "network_dns_verification_completed",
        json!({
            "gateway_id": gid,
            "challenge_id": result.challenge_id,
            "report_id": result.report_id,
            "scope": result.scope,
        }),
    )
    .await;
    Ok(Json(json!(result)))
}
