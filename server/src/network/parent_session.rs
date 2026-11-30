//! Fresh dashboard authority for parent-controlled setup. No worker/person
//! credential can be substituted for the exact current cookie and Home grant.
use crate::{
    error::{ApiError, ApiResult},
    http::AuthUser,
};
use axum::http::HeaderMap;
use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

pub(super) struct ParentSession {
    user: Uuid,
    session: i64,
    hash: String,
    csrf: String,
}
impl ParentSession {
    pub(super) fn from_request(
        user: &AuthUser,
        headers: &HeaderMap,
        write: bool,
    ) -> ApiResult<Self> {
        let session = user
            .dashboard_session_id
            .filter(|id| *id > 0)
            .ok_or_else(ApiError::forbidden)?;
        let cookie = crate::auth::extract_session(headers).ok_or_else(ApiError::forbidden)?;
        if user.user_id.is_nil()
            || (write
                && headers.get("x-csrf-token").and_then(|h| h.to_str().ok())
                    != Some(user.csrf_token.as_str()))
        {
            return Err(ApiError::forbidden());
        }
        Ok(Self {
            user: user.user_id,
            session,
            hash: crate::auth::secrets::sha256_hex_bytes(cookie.as_bytes()),
            csrf: user.csrf_token.clone(),
        })
    }
    pub(super) fn user(&self) -> Uuid {
        self.user
    }
    pub(super) async fn lock_user(
        &self,
        conn: &mut PgConnection,
        hid: Uuid,
    ) -> ApiResult<DateTime<Utc>> {
        let user: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM dashboard_users WHERE id=$1 FOR UPDATE")
                .bind(self.user)
                .fetch_optional(&mut *conn)
                .await?;
        if user.is_none() {
            return Err(ApiError::forbidden());
        }
        self.authorize(conn, hid, true).await
    }
    pub(super) async fn authorize(
        &self,
        conn: &mut PgConnection,
        hid: Uuid,
        lock_origin: bool,
    ) -> ApiResult<DateTime<Utc>> {
        let row: Option<(DateTime<Utc>, String)> = if lock_origin {
            sqlx::query_as("SELECT expires_at,csrf_token FROM dashboard_sessions WHERE id=$1 AND user_id=$2 AND token_sha256_hex=$3 FOR SHARE").bind(self.session).bind(self.user).bind(&self.hash).fetch_optional(&mut *conn).await?
        } else {
            sqlx::query_as("SELECT expires_at,csrf_token FROM dashboard_sessions WHERE id=$1 AND user_id=$2 AND token_sha256_hex=$3").bind(self.session).bind(self.user).bind(&self.hash).fetch_optional(&mut *conn).await?
        };
        let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&mut *conn)
            .await?;
        if !row.is_some_and(|(expires, csrf)| expires > now && csrf == self.csrf)
            || !super::authz::has_grant_on_conn(
                conn,
                self.user,
                hid,
                super::authz::NetworkGrant::Admin,
            )
            .await?
        {
            return Err(ApiError::forbidden());
        }
        Ok(now)
    }
    pub(super) async fn begin<'a>(
        &self,
        pool: &'a PgPool,
        hid: Uuid,
    ) -> ApiResult<Transaction<'a, Postgres>> {
        let mut tx = pool.begin().await?;
        super::db::lock_household(&mut tx, hid).await?;
        self.lock_user(&mut tx, hid).await?;
        Ok(tx)
    }
}
