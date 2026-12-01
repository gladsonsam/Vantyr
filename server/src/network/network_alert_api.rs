//! ROOT mounts these under real require_auth+CSRF middleware. No agent routes,
//! notification broadcast, provider sends or unprotected self-owned router.
use super::network_alert_dto::NetworkRuleWrite;
use super::{network_alert_api_dto as dto, network_alert_application as app};
use crate::{
    error::{ApiError, ApiResult},
    http::{audit_ip, AuthUser},
    state::AppState,
};
use axum::{
    extract::{ConnectInfo, Extension, Path, Query, State},
    http::HeaderMap,
    Json,
};
use serde_json::{json, Value};
use std::{net::SocketAddr, sync::Arc};
use uuid::Uuid;
fn body<T>(v: Result<Json<T>, axum::extract::rejection::JsonRejection>) -> ApiResult<T> {
    v.map(|j| j.0).map_err(|error| {
        if error.status() == axum::http::StatusCode::PAYLOAD_TOO_LARGE {
            ApiError::status(error.status(), "network alert body exceeds the bound")
        } else {
            ApiError::bad_request("invalid or unsupported network alert fields")
        }
    })
}
async fn audit(
    s: &AppState,
    u: &AuthUser,
    headers: &HeaderMap,
    addr: SocketAddr,
    hid: Uuid,
    action: &str,
    details: Value,
) {
    super::api::audit_network(
        s,
        u,
        audit_ip(headers, addr).as_deref(),
        hid,
        action,
        details,
    )
    .await;
}
pub async fn rules(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(u): Extension<AuthUser>,
    headers: HeaderMap,
) -> ApiResult<Json<dto::RuleList>> {
    let p = app::Principal::from_request(&u, &headers)?;
    Ok(Json(app::rules(&s.db, hid, &p).await.map_err(app::error)?))
}
pub async fn rule(
    Path((hid, id)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(u): Extension<AuthUser>,
    headers: HeaderMap,
) -> ApiResult<Json<dto::RuleView>> {
    let p = app::Principal::from_request(&u, &headers)?;
    Ok(Json(
        app::rule(&s.db, hid, &p, id).await.map_err(app::error)?,
    ))
}
pub async fn create(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(u): Extension<AuthUser>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    request: Result<Json<NetworkRuleWrite>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<dto::RuleView>> {
    let p = app::Principal::from_request(&u, &headers)?;
    let row = app::save(&s.db, hid, &p, None, body(request)?)
        .await
        .map_err(app::error)?;
    audit(
        &s,
        &u,
        &headers,
        addr,
        hid,
        "network_alert_rule_create",
        json!({"rule_id":row.id,"revision":row.revision}),
    )
    .await;
    Ok(Json(row))
}
pub async fn update(
    Path((hid, id)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(u): Extension<AuthUser>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    request: Result<Json<dto::UpdateRule>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<dto::RuleView>> {
    let p = app::Principal::from_request(&u, &headers)?;
    let b = body(request)?;
    let row = app::save(&s.db, hid, &p, Some((id, b.expected_revision)), b.rule)
        .await
        .map_err(app::error)?;
    audit(
        &s,
        &u,
        &headers,
        addr,
        hid,
        "network_alert_rule_update",
        json!({"rule_id":row.id,"revision":row.revision}),
    )
    .await;
    Ok(Json(row))
}
pub async fn delete(
    Path((hid, id)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(u): Extension<AuthUser>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    request: Result<Json<dto::DeleteRule>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let p = app::Principal::from_request(&u, &headers)?;
    app::delete(&s.db, hid, &p, id, body(request)?)
        .await
        .map_err(app::error)?;
    audit(
        &s,
        &u,
        &headers,
        addr,
        hid,
        "network_alert_rule_delete",
        json!({"rule_id":id}),
    )
    .await;
    Ok(Json(json!({"family":"network","deleted":true})))
}
pub async fn bindings(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(u): Extension<AuthUser>,
    headers: HeaderMap,
) -> ApiResult<Json<Vec<dto::BindingView>>> {
    let p = app::Principal::from_request(&u, &headers)?;
    Ok(Json(
        app::bindings(&s.db, hid, &p).await.map_err(app::error)?,
    ))
}
pub async fn create_binding(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(u): Extension<AuthUser>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    request: Result<Json<dto::CreateBinding>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let p = app::Principal::from_request(&u, &headers)?;
    let id = app::create_binding(&s.db, hid, &p, body(request)?)
        .await
        .map_err(app::error)?;
    audit(
        &s,
        &u,
        &headers,
        addr,
        hid,
        "network_alert_binding_create",
        json!({"binding_id":id}),
    )
    .await;
    Ok(Json(json!({"family":"network","id":id})))
}
pub async fn disable_binding(
    Path((hid, id)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(u): Extension<AuthUser>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    request: Result<Json<dto::DisableBinding>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<Value>> {
    let p = app::Principal::from_request(&u, &headers)?;
    let dto::DisableBinding {
        family: super::network_alert_dto::AlertFamily::Network,
    } = body(request)?;
    app::disable_binding(&s.db, hid, &p, id)
        .await
        .map_err(app::error)?;
    audit(
        &s,
        &u,
        &headers,
        addr,
        hid,
        "network_alert_binding_disable",
        json!({"binding_id":id}),
    )
    .await;
    Ok(Json(json!({"family":"network","disabled":true})))
}
pub async fn history(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(u): Extension<AuthUser>,
    headers: HeaderMap,
    query: Result<Query<dto::HistoryQuery>, axum::extract::rejection::QueryRejection>,
) -> ApiResult<Json<app::HistoryPage>> {
    let p = app::Principal::from_request(&u, &headers)?;
    let q = query
        .map_err(|_| ApiError::bad_request("invalid history query"))?
        .0;
    Ok(Json(
        app::history(&s.db, hid, &p, q).await.map_err(app::error)?,
    ))
}
pub async fn capabilities(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(u): Extension<AuthUser>,
    headers: HeaderMap,
) -> ApiResult<Json<app::Capabilities>> {
    let p = app::Principal::from_request(&u, &headers)?;
    let mut out = app::capabilities(&s.db, hid, &p)
        .await
        .map_err(app::error)?;
    out.external_delivery_enabled = s.notify_hub.network_delivery_running();
    out.public_key = s.settings.vapid_public_key.clone();
    Ok(Json(out))
}

pub async fn self_binding(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(u): Extension<AuthUser>,
    headers: HeaderMap,
) -> ApiResult<Json<dto::SelfBinding>> {
    let p = app::Principal::from_request(&u, &headers)?;
    Ok(Json(
        app::self_binding(&s.db, hid, &p)
            .await
            .map_err(app::error)?,
    ))
}
pub async fn register_browser(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(u): Extension<AuthUser>,
    headers: HeaderMap,
    request: Result<Json<dto::RegisterBrowser>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<dto::SelfBinding>> {
    let p = app::Principal::from_request(&u, &headers)?;
    if !s.notify_hub.network_delivery_running() {
        return Err(ApiError::conflict("Browser notifications are unavailable"));
    }
    Ok(Json(
        app::register_browser(&s.db, hid, &p, body(request)?)
            .await
            .map_err(app::error)?,
    ))
}
pub async fn delivery(
    Path((hid, job)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(u): Extension<AuthUser>,
    headers: HeaderMap,
    query: Result<Query<dto::DeliveryQuery>, axum::extract::rejection::QueryRejection>,
) -> ApiResult<axum::response::Response> {
    use axum::response::IntoResponse;
    let p = app::Principal::from_request(&u, &headers)?;
    let query = query
        .map_err(|_| ApiError::bad_request("invalid notification target"))?
        .0;
    let details = app::delivery(&s.db, hid, &p, job, query.target_id)
        .await
        .map_err(app::error)?;
    Ok((
        [
            (axum::http::header::CACHE_CONTROL, "no-store"),
            (axum::http::header::VARY, "Cookie"),
        ],
        Json(details),
    )
        .into_response())
}

pub async fn categories(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(u): Extension<AuthUser>,
    headers: HeaderMap,
) -> ApiResult<Json<app::AlertCategories>> {
    let p = app::Principal::from_request(&u, &headers)?;
    Ok(Json(
        app::categories(&s.db, hid, &p).await.map_err(app::error)?,
    ))
}
