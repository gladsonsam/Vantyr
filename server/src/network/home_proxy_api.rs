//! Parent setup routes and a separate device-possession renewal endpoint.
//! No installed-trust, verified-person or traffic-coverage state is fabricated.
use super::{api, authz, home_proxy};
use crate::{
    error::{ApiError, ApiResult},
    http::{audit_ip, AuthUser},
    state::AppState,
};
use axum::{
    extract::{rejection::JsonRejection, ConnectInfo, Extension, Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::json;
use std::{net::SocketAddr, sync::Arc};
use tower_governor::{
    governor::GovernorConfigBuilder, key_extractor::PeerIpKeyExtractor, GovernorLayer,
};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Empty {}
pub(super) fn body(result: Result<Json<Empty>, JsonRejection>) -> ApiResult<()> {
    result.map(|_| ()).map_err(|error| {
        ApiError::status(
            if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
                StatusCode::PAYLOAD_TOO_LARGE
            } else {
                StatusCode::BAD_REQUEST
            },
            "Invalid device setup request",
        )
    })
}
async fn list(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
) -> ApiResult<impl IntoResponse> {
    authz::require_network_admin(&s.db, user.user_id, hid).await?;
    #[cfg(target_os = "linux")]
    let service = serde_json::to_value(s.home_web_protection.status_for(hid))
        .map_err(|_| ApiError::conflict("Web-protection status is unavailable"))?;
    #[cfg(not(target_os = "linux"))]
    let service = json!({"phase":"unavailable","coverage":"unverified"});
    Ok(Json(
        json!({"devices":home_proxy::list(&s.db,hid,user.user_id).await?,"service":service,"coverage":"unverified"}),
    ))
}
async fn issue(
    Path((hid, did)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Result<Json<Empty>, JsonRejection>,
) -> ApiResult<Response> {
    authz::require_network_admin(&s.db, user.user_id, hid).await?;
    body(request)?;
    let parent = super::parent_session::ParentSession::from_request(&user, &headers, true)?;
    let out = home_proxy::issue_parent(&s.db, hid, did, &parent).await?;
    #[cfg(target_os = "linux")]
    s.home_web_setup.cancel(hid, did);
    api::audit_network(
        &s,
        &user,
        audit_ip(&headers, peer).as_deref(),
        hid,
        "home_proxy_device_authorize",
        json!({"device_id":did,"credential_id":out.protection.credential_id}),
    )
    .await;
    // Installer plumbing consumes this once; parents never need to copy it.
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(json!({"device":out.protection,"secret":out.secret.expose(),"coverage":"unverified","identity":"device_only"}))).into_response())
}
async fn remove(
    Path((hid, did)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
) -> ApiResult<impl IntoResponse> {
    authz::require_network_admin(&s.db, user.user_id, hid).await?;
    let parent = super::parent_session::ParentSession::from_request(&user, &headers, true)?;
    let id = home_proxy::remove_parent(&s.db, hid, did, &parent).await?;
    #[cfg(target_os = "linux")]
    s.home_web_setup.cancel(hid, did);
    if let Some(id) = id {
        api::audit_network(
            &s,
            &user,
            audit_ip(&headers, peer).as_deref(),
            hid,
            "home_proxy_device_remove",
            json!({"device_id":did,"credential_id":id}),
        )
        .await;
    }
    Ok(Json(json!({"ok":true,"device_trust_removed":false})))
}
async fn renew(
    State(s): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Result<Json<Empty>, JsonRejection>,
) -> ApiResult<Response> {
    require_https(&s, &headers, peer)?;
    body(request)?;
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    let result = home_proxy::renew(&s.db, bearer).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)).into_response())
}

pub(super) fn require_https(s: &AppState, headers: &HeaderMap, peer: SocketAddr) -> ApiResult<()> {
    // Forwarded TLS is accepted only from a configured trusted terminator.
    // A LAN caller cannot opt into plaintext by spoofing X-Forwarded-Proto.
    if !s.settings.trusted_proxies.is_trusted(&peer.ip())
        || headers.get_all("x-forwarded-proto").iter().count() != 1
        || !headers
            .get("x-forwarded-proto")
            .and_then(|h| h.to_str().ok())
            .is_some_and(|p| p.eq_ignore_ascii_case("https"))
    {
        return Err(ApiError::status(
            StatusCode::UPGRADE_REQUIRED,
            "Device setup requires a verified HTTPS endpoint",
        ));
    }
    Ok(())
}
pub fn routes() -> Router<Arc<AppState>> {
    let router = Router::new()
        .route(
            "/network/households/{hid}/web-protection/devices",
            get(list),
        )
        .route(
            "/network/households/{hid}/devices/{did}/web-protection",
            post(issue).merge(delete(remove)),
        );
    #[cfg(target_os = "linux")]
    let router = router.merge(super::home_proxy_setup::parent_routes());
    router.layer(axum::extract::DefaultBodyLimit::max(4096))
}
pub fn device_routes() -> Router<Arc<AppState>> {
    let limit = GovernorConfigBuilder::default()
        .per_second(1)
        .burst_size(8)
        .key_extractor(PeerIpKeyExtractor)
        .finish()
        .expect("static device renewal limit");
    let router = Router::new().route("/device/network/web-protection/renew", post(renew));
    #[cfg(target_os = "linux")]
    let router = router.merge(super::home_proxy_setup::device_routes());
    router
        .layer(axum::extract::DefaultBodyLimit::max(4096))
        .layer(GovernorLayer::new(Arc::new(limit)))
}
