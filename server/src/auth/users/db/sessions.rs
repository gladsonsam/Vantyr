//! Dashboard login sessions.

use anyhow::Result;
use chrono::{DateTime, Utc};
use sqlx::{Connection, PgConnection, PgPool};
use uuid::Uuid;

pub async fn dashboard_session_create(
    pool: &PgPool,
    token_sha256_hex: &str,
    user_id: Uuid,
    expires_at: DateTime<Utc>,
    client_ip: Option<&str>,
    csrf_token: &str,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO dashboard_sessions (token_sha256_hex, user_id, expires_at, client_ip, csrf_token, authentication_method, authenticated_at) VALUES ($1, $2, $3, $4, $5, 'local', NOW())",
    )
    .bind(token_sha256_hex)
    .bind(user_id)
    .bind(expires_at)
    .bind(client_ip)
    .bind(csrf_token)
    .execute(pool)
    .await?;
    Ok(())
}

/// Called only after the OIDC callback has verified the ID token and nonce.
/// Linking an identity to an account must never call this constructor.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn dashboard_oidc_session_create(
    pool: &PgPool,
    token_sha256_hex: &str,
    user_id: Uuid,
    expires_at: DateTime<Utc>,
    client_ip: Option<&str>,
    csrf_token: &str,
    issuer: &str,
    subject: &str,
) -> Result<()> {
    anyhow::ensure!(
        !issuer.is_empty()
            && issuer.len() <= 2048
            && !subject.is_empty()
            && subject.len() <= 1024
            && !issuer.chars().any(char::is_control)
            && !subject.chars().any(char::is_control),
        "Invalid verified authentication origin"
    );
    sqlx::query(
        "INSERT INTO dashboard_sessions (token_sha256_hex, user_id, expires_at, client_ip, csrf_token, authentication_method, oidc_issuer, oidc_subject, authenticated_at) VALUES ($1, $2, $3, $4, $5, 'oidc', $6, $7, NOW())",
    )
    .bind(token_sha256_hex)
    .bind(user_id)
    .bind(expires_at)
    .bind(client_ip)
    .bind(csrf_token)
    .bind(issuer)
    .bind(subject)
    .execute(pool)
    .await?;
    Ok(())
}

/// Exact, persisted callback origin. No secrets or ID-token payload are exposed.
#[derive(sqlx::FromRow)]
pub struct OidcOrigin {
    pub session_id: i64,
    pub expires_at: DateTime<Utc>,
}

/// Call after the household lock, before locking dependent authority rows.
/// The row share lock is held by the caller's transaction and serializes with
/// logout/user-wide session deletion. A later login cannot satisfy this ID.
pub async fn live_oidc_origin_on_conn(
    conn: &mut PgConnection,
    session_id: i64,
    user_id: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<Option<OidcOrigin>> {
    if !conn.is_in_transaction() {
        return Err(sqlx::Error::Protocol(
            "Authentication origin requires a transaction".into(),
        ));
    }
    // Lock first. An expiry predicate evaluated before a row-lock wait can be
    // stale when an unchanged tuple is finally unlocked.
    let origin = sqlx::query_as::<_, (i64, DateTime<Utc>, DateTime<Utc>)>(
        "SELECT id, expires_at, authenticated_at FROM dashboard_sessions WHERE id = $1 AND user_id = $2 AND authentication_method = 'oidc' AND authenticated_at IS NOT NULL AND octet_length(oidc_issuer) BETWEEN 1 AND 2048 AND octet_length(oidc_subject) BETWEEN 1 AND 1024 FOR SHARE",
    )
    .bind(session_id)
    .bind(user_id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((session_id, expires_at, authenticated_at)) = origin else {
        return Ok(None);
    };
    let checked_at: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut *conn)
        .await?;
    Ok(
        (authenticated_at <= checked_at && expires_at > now.max(checked_at)).then_some(
            OidcOrigin {
                session_id,
                expires_at,
            },
        ),
    )
}

/// Internal middleware result; the session ID never becomes a caller claim.
#[derive(sqlx::FromRow)]
pub struct DashboardSessionUser {
    pub session_id: i64,
    pub user_id: Uuid,
    pub username: String,
    pub role: String,
    pub display_name: String,
    pub display_icon: Option<String>,
    pub csrf_token: String,
}

pub async fn dashboard_session_get_user_with_id(
    pool: &PgPool,
    token_sha256_hex: &str,
) -> Result<Option<DashboardSessionUser>> {
    Ok(sqlx::query_as::<_, DashboardSessionUser>(
        "SELECT s.id AS session_id, u.id AS user_id, u.username, u.role, u.display_name, u.display_icon, s.csrf_token FROM dashboard_sessions s JOIN dashboard_users u ON u.id = s.user_id WHERE s.token_sha256_hex = $1 AND s.expires_at > NOW()",
    )
    .bind(token_sha256_hex)
    .fetch_optional(pool)
    .await?)
}

pub async fn dashboard_session_delete(pool: &PgPool, token_sha256_hex: &str) -> Result<()> {
    sqlx::query!(
        "DELETE FROM dashboard_sessions WHERE token_sha256_hex = $1",
        token_sha256_hex
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Revoke every active dashboard session for a user. Returns the number of sessions removed.
/// Call this after a password change, role change, or user deletion so stale cookies stop working.
pub async fn dashboard_sessions_delete_for_user(pool: &PgPool, user_id: Uuid) -> Result<u64> {
    let mut tx = pool.begin().await?;
    // Match multi-origin authorization's ascending lock order. The selected
    // set is the revocation boundary; a subsequent fresh login is a new origin.
    let ids = sqlx::query_scalar::<_, i64>(
        "SELECT id FROM dashboard_sessions WHERE user_id = $1 ORDER BY id FOR UPDATE",
    )
    .bind(user_id)
    .fetch_all(&mut *tx)
    .await?;
    let removed = sqlx::query("DELETE FROM dashboard_sessions WHERE id = ANY($1)")
        .bind(&ids)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    tx.commit().await?;
    Ok(removed)
}

pub async fn dashboard_session_touch(pool: &PgPool, token_sha256_hex: &str) -> Result<()> {
    sqlx::query!(
        "UPDATE dashboard_sessions SET last_seen_at = NOW() WHERE token_sha256_hex = $1",
        token_sha256_hex
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn dashboard_session_get_user(
    pool: &PgPool,
    token_sha256_hex: &str,
) -> Result<Option<(Uuid, String, String, String, Option<String>, String)>> {
    // Returns (user_id, username, role, display_name, display_icon, csrf_token) when session exists and is not expired.
    let row = sqlx::query!(
        r"
        SELECT u.id AS user_id, u.username, u.role, u.display_name, u.display_icon, s.csrf_token
        FROM dashboard_sessions s
        JOIN dashboard_users u ON u.id = s.user_id
        WHERE s.token_sha256_hex = $1
          AND s.expires_at > NOW()
        ",
        token_sha256_hex
    )
    .fetch_optional(pool)
    .await?;

    Ok(row.map(|r| {
        (
            r.user_id,
            r.username,
            r.role,
            r.display_name,
            r.display_icon,
            r.csrf_token,
        )
    }))
}

#[cfg(test)]
#[path = "session_origin_tests.rs"]
mod origin_tests;
