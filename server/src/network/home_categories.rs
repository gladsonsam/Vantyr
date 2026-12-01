//! A parent can prepare shared website categories only with current instance
//! admin authority. Household administration alone never changes global lists.
use super::parent_session::ParentSession;
use crate::web_activity::url_categorization as categories;
use crate::{
    error::{ApiError, ApiResult},
    http::AuthUser,
    state::AppState,
};
use axum::{
    extract::{DefaultBodyLimit, Extension, Path, State},
    http::{HeaderMap, StatusCode},
    routing::get,
    Json, Router,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::json;
use sqlx::PgConnection;
use std::sync::Arc;
use uuid::Uuid;

type CategoryStatusRow = (
    bool,
    String,
    Option<DateTime<Utc>>,
    bool,
    i64,
    bool,
    Option<String>,
    bool,
);

async fn instance_admin(conn: &mut PgConnection, user: Uuid) -> ApiResult<bool> {
    let role: Option<String> = sqlx::query_scalar("SELECT role FROM dashboard_users WHERE id=$1")
        .bind(user)
        .fetch_optional(conn)
        .await?;
    Ok(role.as_deref() == Some("admin"))
}

async fn status(
    Path(home): Path<Uuid>,
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
) -> ApiResult<impl axum::response::IntoResponse> {
    let parent = ParentSession::from_request(&user, &headers, false)?;
    let mut tx = parent.begin(&state.db, home).await?;
    let admin = instance_admin(&mut tx, parent.user()).await?;
    let (enabled, source, updated, failed, count, active, phase, running): CategoryStatusRow =
        sqlx::query_as(
            r"
        SELECT s.enabled,s.source_url,s.last_update_at,s.last_update_error IS NOT NULL,
          (SELECT count(*) FROM url_categories),
          CASE WHEN (SELECT count(*)=1 AND COALESCE(bool_and(sha256 ~ '^[0-9a-f]{64}$'),false)
           FROM url_categorization_release WHERE active)
          THEN EXISTS(SELECT 1 FROM url_category_domain_entries)
            OR EXISTS(SELECT 1 FROM url_category_url_entries) ELSE false END,
          (SELECT state FROM url_categorization_job WHERE id=1),
          EXISTS(SELECT 1 FROM pg_locks WHERE locktype='advisory' AND granted
            AND database=(SELECT oid FROM pg_database WHERE datname=current_database())
            AND classid=$1::int4::oid AND objid=1 AND objsubid=2)
        FROM url_categorization_settings s WHERE s.id=1",
        )
        .bind(categories::IMPORT_LOCK)
        .fetch_one(&mut *tx)
        .await?;
    let phase = match phase.as_deref() {
        Some("downloading" | "importing") if !running => "interrupted",
        Some("idle") => "idle",
        Some("downloading") => "downloading",
        Some("importing") => "importing",
        Some("ready") => "ready",
        Some("error") => "error",
        _ => "unknown",
    };
    let builtin = categories::is_builtin_source(&source);
    let unavailable = if !admin {
        Some("instance_admin_required")
    } else if !builtin {
        Some("custom_source")
    } else {
        None
    };
    parent.authorize(&mut tx, home, false).await?;
    tx.commit().await?;
    Ok((
        [("cache-control", "no-store")],
        Json(json!({
            "ready":enabled && active && count>0,"enabled":enabled,
            "category_count":count,"last_updated_at":updated,"update_failed":failed || phase=="interrupted",
            "phase":phase,"can_prepare":admin && builtin,"unavailable_reason":unavailable,
            "builtin_source":builtin
        })),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Approval {
    approved: bool,
}

async fn prepare(
    Path(home): Path<Uuid>,
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    Json(body): Json<Approval>,
) -> ApiResult<impl axum::response::IntoResponse> {
    let parent = ParentSession::from_request(&user, &headers, true)?;
    if !body.approved {
        return Err(ApiError::bad_request("Confirm category setup"));
    }
    let mut tx = parent.begin(&state.db, home).await?;
    if !instance_admin(&mut tx, parent.user()).await? {
        return Err(ApiError::forbidden());
    }
    let available: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1,1)")
        .bind(categories::IMPORT_LOCK)
        .fetch_one(&mut *tx)
        .await?;
    if !available {
        return Err(ApiError::conflict("Categories are already updating"));
    }
    sqlx::query("SET LOCAL lock_timeout='5s'")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SELECT id FROM network_alert_catalog_generation WHERE id=1 FOR UPDATE")
        .fetch_one(&mut *tx)
        .await?;
    let source: String = sqlx::query_scalar(
        "SELECT source_url FROM url_categorization_settings WHERE id=1 FOR UPDATE",
    )
    .fetch_one(&mut *tx)
    .await?;
    if !categories::is_builtin_source(&source) {
        return Err(ApiError::conflict(
            "An advanced category source is configured; it was kept unchanged",
        ));
    }
    parent.authorize(&mut tx, home, false).await?;
    // Preserve explicit auto-update choices. This prepares classification only;
    // no domain blocking, DNS publication, router or phone setting is changed.
    sqlx::query(
        r"UPDATE url_categorization_settings SET enabled=true,
        last_update_at=CASE WHEN source_url IS DISTINCT FROM $1 THEN NULL ELSE last_update_at END,
        last_update_error=NULL,source_url=$1 WHERE id=1",
    )
    .bind(categories::RECOMMENDED_SOURCE)
    .execute(&mut *tx)
    .await?;
    parent.authorize(&mut tx, home, false).await?;
    tx.commit().await?;
    let started = categories::start_update_job(
        state.db.clone(),
        categories::RECOMMENDED_SOURCE.to_owned(),
        state.settings.screen_history_dir.clone(),
    )
    .await?;
    if !started {
        return Err(ApiError::conflict(
            "Category setup changed or is already updating; refresh its status",
        ));
    }
    super::api::audit_network(
        &state,
        &user,
        None,
        home,
        "home_categories_prepare",
        json!({"source":"ut_capitole"}),
    )
    .await;
    Ok((
        StatusCode::ACCEPTED,
        [("cache-control", "no-store")],
        Json(json!({"accepted":true})),
    ))
}

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/network/households/{home}/category-setup",
            get(status).post(prepare),
        )
        .layer(DefaultBodyLimit::max(1024))
}
