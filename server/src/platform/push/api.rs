//! Web Push subscription endpoints for the PWA.
//!
//! Any authenticated dashboard user can register the browser they're using to
//! receive OS notifications for alert-rule matches. The VAPID public key is served
//! so the frontend can call `PushManager.subscribe`; subscribe/unsubscribe persist
//! or remove the resulting subscription (see `crate::platform::push::db`).

use std::sync::Arc;

use axum::extract::{Extension, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::Value;

use crate::error::{ApiError, ApiResult};
use crate::http::AuthUser;
use crate::platform::push::db;
use crate::state::AppState;

/// `GET /api/push/vapid-public-key` — the base64url VAPID key for `applicationServerKey`,
/// plus whether Web Push is configured at all.
pub async fn vapid_public_key(
    State(s): State<Arc<AppState>>,
    Extension(_user): Extension<AuthUser>,
) -> Response {
    Json(serde_json::json!({
        "publicKey": s.settings.vapid_public_key,
        "enabled": s.settings.vapid_public_key.is_some(),
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct SubscriptionKeys {
    pub p256dh: String,
    pub auth: String,
}

/// Mirrors the JSON shape of a browser `PushSubscription` (`subscription.toJSON()`).
#[derive(Deserialize)]
pub struct SubscribeBody {
    pub endpoint: String,
    pub keys: SubscriptionKeys,
}

/// `POST /api/push/subscribe` — upsert the current browser's push subscription for
/// the signed-in user. Idempotent (keyed on the unique endpoint).
pub async fn subscribe(
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    Json(body): Json<SubscribeBody>,
) -> ApiResult<Json<Value>> {
    if s.settings.vapid_public_key.is_none() {
        return Err(ApiError::bad_request(
            "Web Push is not configured on this server.",
        ));
    }
    let endpoint = body.endpoint.trim();
    if !crate::notify::network_push::valid_subscription(
        endpoint,
        body.keys.p256dh.trim(),
        body.keys.auth.trim(),
    ) {
        return Err(ApiError::bad_request("Invalid browser push subscription"));
    }
    let user_agent = headers
        .get(axum::http::header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.chars().take(400).collect::<String>());

    db::upsert_web_push_subscription(
        &s.db,
        user.user_id,
        endpoint,
        body.keys.p256dh.trim(),
        body.keys.auth.trim(),
        user_agent.as_deref(),
    )
    .await
    .map_err(|e| {
        tracing::warn!(error = %e, "failed to store web push subscription");
        ApiError::status(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to store subscription",
        )
    })?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

#[derive(Deserialize)]
pub struct UnsubscribeBody {
    pub endpoint: String,
}

/// Read the current user's enrollment without exposing or looking up any other
/// account's ownership. Local PushManager state alone is not account consent.
pub async fn subscription_status(
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    Json(body): Json<UnsubscribeBody>,
) -> ApiResult<Json<Value>> {
    if body.endpoint.len() > 4096 {
        return Err(ApiError::bad_request("Invalid subscription"));
    }
    let row:Option<(bool,bool)>=sqlx::query_as("SELECT agent_notifications_opt_in,network_notifications_opt_in FROM web_push_subscriptions WHERE user_id=$1 AND endpoint=$2")
        .bind(user.user_id).bind(body.endpoint).fetch_optional(&s.db).await?;
    let (agent_registered, network_registered) = row.unwrap_or((false, false));
    Ok(Json(
        serde_json::json!({"registered":agent_registered||network_registered,"agent_registered":agent_registered,"network_registered":network_registered}),
    ))
}

/// `POST /api/push/unsubscribe` — remove the given endpoint for the signed-in user.
pub async fn unsubscribe(
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    Json(body): Json<UnsubscribeBody>,
) -> ApiResult<Json<Value>> {
    let endpoint = body.endpoint.trim();
    if endpoint.is_empty() {
        return Err(ApiError::bad_request("Missing endpoint."));
    }
    db::delete_web_push_subscription(&s.db, user.user_id, endpoint)
        .await
        .map_err(|e| {
            tracing::warn!(error = %e, "failed to delete web push subscription");
            ApiError::status(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to remove subscription",
            )
        })?;
    Ok(Json(serde_json::json!({ "ok": true })))
}
