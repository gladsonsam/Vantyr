//! Candidate approval management handlers. Router exposure is reviewed with
//! the transaction-bound publication path; these handlers never trust caller
//! approval metadata or infer an approver from a subject id.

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

use super::{api, authz, policy_approvals_dto as dto, policy_approvals_service as service};

pub(super) async fn approve(
    Path(hid): Path<Uuid>,
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    body: Result<Json<dto::ApproveExceptionBody>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    authz::require_network_admin(&state.db, user.user_id, hid).await?;
    let body = body
        .map_err(|_| ApiError::bad_request("invalid or unsupported approval fields"))?
        .0;
    // The session id comes only from the exact authenticated cookie row. A
    // subject/origin UUID in the body is never a substitute for this proof.
    let result = service::approve(
        &state.db,
        user.user_id,
        user.dashboard_session_id,
        hid,
        body,
        Utc::now(),
    )
    .await?;
    api::audit_network(
        &state,
        &user,
        audit_ip(&headers, addr).as_deref(),
        hid,
        "network_policy_approval_created",
        json!({"approval_id": result.approval_id, "revision": result.revision,
            "policy_changed": result.policy_changed, "ledger_changed": result.ledger_changed}),
    )
    .await;
    Ok(Json(json!(result)))
}

pub(super) async fn revoke(
    Path((hid, approval_id)): Path<(Uuid, Uuid)>,
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    body: Result<Json<dto::RevokeApprovalBody>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    authz::require_network_admin(&state.db, user.user_id, hid).await?;
    let body = body
        .map_err(|_| ApiError::bad_request("invalid or unsupported revocation fields"))?
        .0;
    let result =
        service::revoke(&state.db, user.user_id, hid, approval_id, body, Utc::now()).await?;
    // Successful idempotent requests retain the current revision; their audit
    // explicitly records both change flags rather than claiming another save.
    api::audit_network(
        &state,
        &user,
        audit_ip(&headers, addr).as_deref(),
        hid,
        "network_policy_approval_revoked",
        json!({"approval_id": result.approval_id, "revision": result.revision,
            "policy_changed": result.policy_changed, "ledger_changed": result.ledger_changed}),
    )
    .await;
    Ok(Json(json!(result)))
}

pub(super) async fn detach(
    Path(hid): Path<Uuid>,
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    body: Result<Json<dto::DetachApprovalsBody>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    authz::require_network_admin(&state.db, user.user_id, hid).await?;
    let body = body
        .map_err(|_| ApiError::bad_request("invalid or unsupported detach fields"))?
        .0;
    let result = service::detach(&state.db, user.user_id, hid, body, Utc::now()).await?;
    api::audit_network(
        &state,
        &user,
        audit_ip(&headers, addr).as_deref(),
        hid,
        "network_policy_approval_refs_detached",
        json!({"approval_ids": result.detached_ids, "revision": result.revision,
            "policy_changed": result.policy_changed}),
    )
    .await;
    Ok(Json(json!(result)))
}
