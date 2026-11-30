//! HTTP handlers for saved UniFi controller connections.
//!
//! Every route is household-scoped and inherits the `/api` session cookie +
//! CSRF middleware. The grant checked here is exactly the current
//! `network_admin` household grant; platform roles never imply it. All
//! credential custody, controller authentication/TLS, database work and
//! network I/O belong to `controller_service`. A handler only extracts,
//! delegates and audits.
//!
//! Discovery and network reads report observed controller configuration. They
//! make no claim that traffic is routed through a controller, that a device is
//! trusted, or that any policy is applied or enforced. There is no
//! plan/apply/verify/rollback endpoint here, and no fabricated readiness.
//!
//! Audits carry ids, a fixed action and a fixed outcome only. Request bodies,
//! API keys, CA PEMs, URLs, site lists and ciphertext never reach logs or
//! audit detail; only the service's deliberate response is returned.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::rejection::JsonRejection;
use axum::extract::{ConnectInfo, Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};
use crate::http::{audit_ip, AuthUser};
use crate::state::AppState;

use super::controller_dto::{
    ConnectionQuery, CreateConnectionBody, ReplaceCredentialBody, SelectSitesBody,
};
use super::{api, authz, controller_service};

/// POST/PATCH bodies are bounded before deserialization: a credential, a CA
/// PEM and an allowlist are the largest values a caller may submit.
const MAX_REQUEST_BYTES: usize = 96 * 1024;

/// Fixed JSON errors for body rejection. Submitted values are never echoed;
/// an oversized body is a fixed 413 rather than a deserialization message.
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

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CertificateRequest {
    pub base_url: String,
}

/// Inspect only the public certificate. No login, HTTP request or trust-store
/// modification occurs; the parent reviews it before a normal connection.
pub async fn inspect_certificate(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    body: Result<Json<CertificateRequest>, JsonRejection>,
) -> ApiResult<Json<vantyr_network_unifi::certificate::CertificateReview>> {
    authz::require_network_admin(&s.db, user.user_id, hid).await?;
    let body = body.map_err(reject_json)?.0;
    let _permit = controller_service::controller_io()?;
    let review = vantyr_network_unifi::certificate::inspect(&body.base_url)
        .await
        .map_err(controller_service::controller_error)?;
    authz::require_network_admin(&s.db, user.user_id, hid).await?;
    Ok(Json(review))
}

// ─── Admin: saved connections ────────────────────────────────────────────────

/// Ciphertext-free, bounded listing of a household's saved connections.
pub async fn list(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    Query(query): Query<ConnectionQuery>,
) -> ApiResult<Json<Value>> {
    authz::require_network_admin(&s.db, user.user_id, hid).await?;
    Ok(Json(
        controller_service::list(&s.db, hid, user.user_id, query).await?,
    ))
}

/// Validate real controller TLS/auth and discover sites before sealing one
/// encrypted credential. An empty site selection is discovery-only scope.
pub async fn connect(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    body: Result<Json<CreateConnectionBody>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    authz::require_network_admin(&s.db, user.user_id, hid).await?;
    let body = body.map_err(reject_json)?.0;
    let outcome =
        controller_service::connect(&s.db, &s.controller_credentials, hid, user.user_id, body)
            .await?;
    // Only ids and a fixed outcome are audited. The id is taken from the
    // service result, never from the submitted body.
    let connection_id = outcome
        .get("connection")
        .and_then(|connection| connection.get("id"))
        .cloned()
        .unwrap_or(Value::Null);
    api::audit_network(
        &s,
        &user,
        audit_ip(&headers, addr).as_deref(),
        hid,
        "network_controller_connect",
        json!({
            "household_id": hid,
            "connection_id": connection_id,
            "outcome": "connected",
        }),
    )
    .await;
    Ok(Json(outcome))
}

/// Replace a connection's sites behind the stored revision fence. The site
/// list is never audited or logged.
pub async fn select_sites(
    Path((hid, cid)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    body: Result<Json<SelectSitesBody>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    authz::require_network_admin(&s.db, user.user_id, hid).await?;
    let body = body.map_err(reject_json)?.0;
    let outcome = controller_service::select_sites(
        &s.db,
        &s.controller_credentials,
        hid,
        user.user_id,
        cid,
        body,
    )
    .await?;
    api::audit_network(
        &s,
        &user,
        audit_ip(&headers, addr).as_deref(),
        hid,
        "network_controller_sites_select",
        json!({
            "household_id": hid,
            "connection_id": cid,
            "outcome": "sites_selected",
        }),
    )
    .await;
    Ok(Json(outcome))
}

/// Rotate the sealed credential. Neither the old nor the new key, nor the
/// ciphertext or revision supplied by the caller, is logged.
pub async fn replace_credential(
    Path((hid, cid)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    body: Result<Json<ReplaceCredentialBody>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    authz::require_network_admin(&s.db, user.user_id, hid).await?;
    let body = body.map_err(reject_json)?.0;
    let outcome = controller_service::replace_credential(
        &s.db,
        &s.controller_credentials,
        hid,
        user.user_id,
        cid,
        body,
    )
    .await?;
    api::audit_network(
        &s,
        &user,
        audit_ip(&headers, addr).as_deref(),
        hid,
        "network_controller_credential_replace",
        json!({
            "household_id": hid,
            "connection_id": cid,
            "outcome": "credential_replaced",
        }),
    )
    .await;
    Ok(Json(outcome))
}

/// Remove a saved connection and its sealed credential.
pub async fn remove(
    Path((hid, cid)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
) -> ApiResult<Json<Value>> {
    authz::require_network_admin(&s.db, user.user_id, hid).await?;
    let outcome =
        controller_service::remove(&s.db, &s.controller_credentials, hid, user.user_id, cid)
            .await?;
    api::audit_network(
        &s,
        &user,
        audit_ip(&headers, addr).as_deref(),
        hid,
        "network_controller_remove",
        json!({
            "household_id": hid,
            "connection_id": cid,
            "outcome": "removed",
        }),
    )
    .await;
    Ok(Json(outcome))
}

// ─── Admin: observation only ─────────────────────────────────────────────────

/// Bounded controller discovery. Reports observed configuration, not routing,
/// device trust or enforcement coverage.
pub async fn discover(
    Path((hid, cid)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    authz::require_network_admin(&s.db, user.user_id, hid).await?;
    Ok(Json(
        controller_service::discover(&s.db, &s.controller_credentials, hid, user.user_id, cid)
            .await?,
    ))
}

/// Networks observed at one selected site. A site must be in the stored
/// allowlist; the result is inventory data, not an applied policy.
pub async fn networks(
    Path((hid, cid, site)): Path<(Uuid, Uuid, String)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    authz::require_network_admin(&s.db, user.user_id, hid).await?;
    Ok(Json(
        controller_service::networks(
            &s.db,
            &s.controller_credentials,
            hid,
            user.user_id,
            cid,
            &site,
        )
        .await?,
    ))
}

/// Controller admin routes, merged into `network::routes` by the parent so
/// they inherit the `/api` session + CSRF middleware. POST/PATCH bodies are
/// capped before deserialization; no worker or Bearer route is exposed here.
async fn clients(
    Path((hid, cid, site)): Path<(Uuid, Uuid, String)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
) -> ApiResult<Json<Value>> {
    authz::require_network_admin(&s.db, user.user_id, hid).await?;
    Ok(Json(
        controller_service::clients(
            &s.db,
            &s.controller_credentials,
            hid,
            user.user_id,
            cid,
            &site,
        )
        .await?,
    ))
}

pub fn routes() -> axum::Router<Arc<AppState>> {
    use axum::routing::{delete, get, patch, post};

    axum::Router::new()
        .route(
            "/network/households/{hid}/controllers/certificate",
            post(inspect_certificate),
        )
        .route(
            "/network/households/{hid}/controllers",
            get(list).post(connect),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/sites",
            patch(select_sites),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/credential",
            post(replace_credential),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}",
            delete(remove),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/discovery",
            get(discover),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/sites/{site}/networks",
            get(networks),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/sites/{site}/clients",
            get(clients),
        )
        .layer(axum::extract::DefaultBodyLimit::max(MAX_REQUEST_BYTES))
}
