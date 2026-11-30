//! Family-only OIDC sessions. Provider passwords and tokens never enter this
//! store. A verified login is a pending member, not dashboard or router access.
use std::{net::SocketAddr, sync::Arc};

use axum::{
    extract::{ConnectInfo, Extension, Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Redirect, Response},
    routing::{get, patch, post},
    Json, Router,
};
use chrono::{DateTime, Utc};
use openidconnect::{
    core::{CoreAuthenticationFlow, CoreClient},
    CsrfToken, Nonce, PkceCodeChallenge, RedirectUrl, Scope,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{FromRow, PgConnection};
use subtle::ConstantTimeEq;
use tower_governor::{
    governor::GovernorConfigBuilder, key_extractor::PeerIpKeyExtractor, GovernorLayer,
};
use uuid::Uuid;

use super::{enroll_auth, home_proxy_api, parent_session::ParentSession};
use crate::{
    auth::{oidc, secrets},
    error::{ApiError, ApiResult},
    http::AuthUser,
    state::AppState,
};

const LOGIN_COOKIE: &str = "__Host-vantyr-family-login";
pub(super) const SESSION_COOKIE: &str = "__Host-vantyr-family";
const CALLBACK: &str = "/api/family/callback";
const MAX_MEMBERS: i64 = 128;
const MAX_LOGINS: i64 = 32;
const MAX_SESSIONS: i64 = 4;

fn denied() -> ApiError {
    ApiError::status(StatusCode::UNAUTHORIZED, "Please sign in again")
}
fn config(s: &AppState) -> ApiResult<(&oidc::OidcConfig, String, String)> {
    let cfg = s.settings.oidc.as_ref().ok_or_else(|| {
        ApiError::status(
            StatusCode::SERVICE_UNAVAILABLE,
            "Family sign-in is not connected",
        )
    })?;
    let base = s.settings.public_base_url.as_deref().ok_or_else(|| {
        ApiError::status(
            StatusCode::SERVICE_UNAVAILABLE,
            "A public HTTPS address is required",
        )
    })?;
    let url = url::Url::parse(base).map_err(|_| ApiError::bad_request("Invalid public address"))?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "" | "/")
    {
        return Err(ApiError::bad_request(
            "Family sign-in requires a public HTTPS origin",
        ));
    }
    let callback = format!("{}{}", url.origin().ascii_serialization(), CALLBACK);
    // Bind every continuation/session to the configured provider, including a
    // secret rotation. Only this digest is stored, never the client secret.
    let tag = secrets::sha256_hex_bytes(
        &serde_json::to_vec(&json!([
            cfg.issuer_url,
            cfg.client_id,
            cfg.client_secret,
            cfg.scopes,
            callback
        ]))
        .map_err(|e| ApiError::Internal(e.into()))?,
    );
    Ok((cfg, callback, tag))
}
pub(super) async fn signin_ready(s: &AppState, hid: Uuid) -> ApiResult<bool> {
    let Ok((_, _, tag)) = config(s) else {
        return Ok(false);
    };
    // A configured client alone does not prove the second callback works.
    // Require a current verified family sign-in that a parent has approved.
    Ok(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_family_sessions s JOIN network_family_members m ON m.id=s.member_id AND m.household_id=s.household_id JOIN network_households h ON h.id=s.household_id WHERE s.household_id=$1 AND s.config_hash=$2 AND s.expires_at>clock_timestamp() AND h.family_portal_enabled AND m.revoked_at IS NULL AND m.person_id IS NOT NULL AND m.approved_at<=clock_timestamp())")
        .bind(hid).bind(tag).fetch_one(&s.db).await?)
}

pub(super) fn cookie(headers: &HeaderMap, name: &str) -> ApiResult<enroll_auth::Secret> {
    let mut value = None;
    for line in headers.get_all(header::COOKIE) {
        let line = line.to_str().map_err(|_| denied())?;
        for part in line.split(';') {
            if let Some((key, raw)) = part.trim().split_once('=') {
                if key == name {
                    if value.is_some() {
                        return Err(denied());
                    }
                    value = Some(enroll_auth::parse_provided_secret(raw).map_err(|_| denied())?);
                }
            }
        }
    }
    value.ok_or_else(denied)
}
fn set_cookie(name: &str, value: &str, seconds: i64) -> ApiResult<HeaderValue> {
    HeaderValue::from_str(&format!(
        "{name}={value}; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age={seconds}"
    ))
    .map_err(|_| denied())
}
fn private(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}
async fn lock_enabled(conn: &mut PgConnection, hid: Uuid) -> ApiResult<(DateTime<Utc>, i64)> {
    let enabled: Option<(bool,i64)> = sqlx::query_as(
        "SELECT family_portal_enabled,family_portal_revision FROM network_households WHERE id=$1 FOR UPDATE",
    )
    .bind(hid)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((true, revision)) = enabled else {
        return Err(denied());
    };
    Ok((
        sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&mut *conn)
            .await?,
        revision,
    ))
}

async fn login(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
) -> ApiResult<Response> {
    home_proxy_api::require_https(&s, &headers, peer)?;
    let (cfg, callback, tag) = config(&s)?;
    // Check the Home before contacting the provider; no public inventory read.
    let enabled: Option<bool> =
        sqlx::query_scalar("SELECT family_portal_enabled FROM network_households WHERE id=$1")
            .bind(hid)
            .fetch_optional(&s.db)
            .await?;
    if enabled != Some(true) {
        return Err(denied());
    }
    let metadata = oidc::discover_provider_metadata(cfg).await.map_err(|_| {
        ApiError::status(
            StatusCode::SERVICE_UNAVAILABLE,
            "Sign-in provider is unavailable",
        )
    })?;
    let client = CoreClient::from_provider_metadata(
        metadata,
        openidconnect::ClientId::new(cfg.client_id.clone()),
        Some(openidconnect::ClientSecret::new(cfg.client_secret.clone())),
    )
    .set_redirect_uri(RedirectUrl::new(callback).map_err(|_| denied())?);
    let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
    let mut request = client
        .authorize_url(
            CoreAuthenticationFlow::AuthorizationCode,
            CsrfToken::new_random,
            || Nonce::new_random_len(32),
        )
        .set_pkce_challenge(challenge);
    for scope in &cfg.scopes {
        request = request.add_scope(Scope::new(scope.clone()));
    }
    let (url, state, nonce) = request.url();
    let browser = enroll_auth::new_secret();
    let mut tx = s.db.begin().await?;
    let (now, revision) = lock_enabled(&mut tx, hid).await?;
    sqlx::query("DELETE FROM network_family_logins WHERE household_id=$1 AND expires_at <= $2")
        .bind(hid)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM network_family_logins WHERE household_id=$1")
            .bind(hid)
            .fetch_one(&mut *tx)
            .await?;
    if count >= MAX_LOGINS {
        return Err(ApiError::status(
            StatusCode::TOO_MANY_REQUESTS,
            "Please try again shortly",
        ));
    }
    sqlx::query("INSERT INTO network_family_logins(state_hash,household_id,browser_hash,config_hash,nonce,pkce_verifier,expires_at,portal_revision) VALUES($1,$2,$3,$4,$5,$6,$7,$8)")
        .bind(secrets::sha256_hex_bytes(state.secret().as_bytes())).bind(hid).bind(enroll_auth::hash_secret(&browser)).bind(tag)
        .bind(nonce.secret()).bind(verifier.secret()).bind(now + chrono::Duration::minutes(10)).bind(revision).execute(&mut *tx).await?;
    tx.commit().await?;
    let mut response = Redirect::to(url.as_str()).into_response();
    response.headers_mut().append(
        header::SET_COOKIE,
        set_cookie(LOGIN_COOKIE, browser.expose(), 600)?,
    );
    Ok(private(response))
}

#[derive(Deserialize)]
struct Callback {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}
#[derive(FromRow)]
struct Login {
    portal_revision: i64,
    household_id: Uuid,
    browser_hash: String,
    config_hash: String,
    nonce: String,
    pkce_verifier: String,
    expires_at: DateTime<Utc>,
}
#[derive(FromRow)]
pub(super) struct Member {
    pub(super) id: Uuid,
    display_name: String,
    pub(super) person_id: Option<Uuid>,
    pub(super) approved_at: Option<DateTime<Utc>>,
    pub(super) revoked_at: Option<DateTime<Utc>>,
    pub(super) revision: i64,
}
impl Member {
    fn view(&self) -> Value {
        json!({"id":self.id,"display_name":self.display_name,"person_id":self.person_id,"revision":self.revision,
        "state":if self.revoked_at.is_some() {"revoked"} else if self.approved_at.is_some() {"approved"} else {"pending"}})
    }
}
fn label(identity: &oidc::verified::VerifiedLogin) -> String {
    identity
        .name
        .as_deref()
        .or(identity.preferred_username.as_deref())
        .filter(|s| !s.trim().is_empty() && !s.chars().any(char::is_control))
        .map(|s| s.trim().chars().take(80).collect())
        .unwrap_or_else(|| "Family member".into())
}
async fn finish(s: &AppState, headers: &HeaderMap, q: Callback) -> ApiResult<Response> {
    if q.error.is_some() {
        return Err(denied());
    }
    let code = q
        .code
        .filter(|s| !s.is_empty() && s.len() <= 8192)
        .ok_or_else(denied)?;
    let state = q.state.filter(|s| s.len() <= 128).ok_or_else(denied)?;
    let browser = cookie(headers, LOGIN_COOKIE)?;
    let (cfg, callback, tag) = config(s)?;
    let state_hash = secrets::sha256_hex_bytes(state.as_bytes());
    // Resolve Home only from the server's continuation, never callback parameters.
    let hid: Uuid =
        sqlx::query_scalar("SELECT household_id FROM network_family_logins WHERE state_hash=$1")
            .bind(&state_hash)
            .fetch_optional(&s.db)
            .await?
            .ok_or_else(denied)?;
    let mut tx = s.db.begin().await?;
    let (now, revision) = lock_enabled(&mut tx, hid).await?;
    let login: Login = sqlx::query_as("SELECT household_id,browser_hash,config_hash,nonce,pkce_verifier,expires_at,portal_revision FROM network_family_logins WHERE state_hash=$1 FOR UPDATE")
        .bind(&state_hash).fetch_optional(&mut *tx).await?.ok_or_else(denied)?;
    if login.portal_revision != revision
        || login.household_id != hid
        || login.expires_at <= now
        || login.config_hash != tag
        || !enroll_auth::verify_secret(&browser, &login.browser_hash)
    {
        return Err(denied());
    }
    sqlx::query("DELETE FROM network_family_logins WHERE state_hash=$1")
        .bind(&state_hash)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?; // consume once, and release all DB locks before HTTPS
    let identity =
        oidc::verified::exchange(cfg, code, login.nonce, &callback, Some(login.pkce_verifier))
            .await
            .map_err(|_| denied())?;
    if identity.issuer.len() > 2048 || identity.subject.is_empty() || identity.subject.len() > 1024
    {
        return Err(denied());
    }
    let mut tx = s.db.begin().await?;
    let (now, revision) = lock_enabled(&mut tx, hid).await?;
    if login.portal_revision != revision || login.expires_at <= now {
        return Err(denied());
    }
    if !member_login_allowed(&mut tx, &identity.issuer, &identity.subject).await? {
        return Err(denied());
    }
    // Provider config is immutable within AppState, and the digest was checked
    // above. No dashboard provisioner is called by this separate callback.
    let existing: Option<Member> = sqlx::query_as("SELECT id,display_name,person_id,approved_at,revoked_at,revision FROM network_family_members WHERE household_id=$1 AND issuer=$2 AND subject=$3 FOR UPDATE")
        .bind(hid).bind(&identity.issuer).bind(&identity.subject).fetch_optional(&mut *tx).await?;
    let member = if let Some(member) = existing {
        if member.revoked_at.is_some() {
            return Err(denied());
        }
        member
    } else {
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM network_family_members WHERE household_id=$1")
                .bind(hid)
                .fetch_one(&mut *tx)
                .await?;
        if count >= MAX_MEMBERS {
            return Err(ApiError::status(
                StatusCode::TOO_MANY_REQUESTS,
                "Ask a parent to review family access",
            ));
        }
        sqlx::query_as::<_, Member>("INSERT INTO network_family_members(household_id,issuer,subject,display_name) VALUES($1,$2,$3,$4) RETURNING id,display_name,person_id,approved_at,revoked_at,revision")
            .bind(hid).bind(&identity.issuer).bind(&identity.subject).bind(label(&identity)).fetch_one(&mut *tx).await?
    };
    sqlx::query("DELETE FROM network_family_sessions WHERE member_id=$1 AND expires_at <= $2")
        .bind(member.id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    // Bound live sessions, evicting only this member's oldest session.
    sqlx::query("DELETE FROM network_family_sessions WHERE token_hash IN (SELECT token_hash FROM network_family_sessions WHERE member_id=$1 ORDER BY created_at DESC,token_hash OFFSET $2)")
        .bind(member.id).bind(MAX_SESSIONS-1).execute(&mut *tx).await?;
    let token = enroll_auth::new_secret();
    let csrf = enroll_auth::new_secret();
    sqlx::query("INSERT INTO network_family_sessions(token_hash,household_id,member_id,config_hash,csrf,created_at,expires_at) VALUES($1,$2,$3,$4,$5,$6,$7)")
        .bind(enroll_auth::hash_secret(&token)).bind(hid).bind(member.id).bind(&tag).bind(csrf.expose()).bind(now).bind(now+chrono::Duration::hours(8)).execute(&mut *tx).await?;
    tx.commit().await?;
    let mut response = Redirect::to("/family").into_response();
    response.headers_mut().append(
        header::SET_COOKIE,
        set_cookie(SESSION_COOKIE, token.expose(), 28800)?,
    );
    Ok(private(response))
}
async fn callback(
    State(s): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Query(q): Query<Callback>,
) -> Response {
    let result = match home_proxy_api::require_https(&s, &headers, peer) {
        Ok(()) => finish(&s, &headers, q).await,
        Err(e) => Err(e),
    };
    let mut response = private(match result {
        Ok(response) => response,
        Err(_)
            if headers
                .get(header::ACCEPT)
                .and_then(|h| h.to_str().ok())
                .is_some_and(|v| v.contains("text/html")) =>
        {
            Redirect::to("/family?signin=failed").into_response()
        }
        Err(error) => error.into_response(),
    });
    if let Ok(clear) = set_cookie(LOGIN_COOKIE, "", 0) {
        response.headers_mut().append(header::SET_COOKIE, clear);
    }
    response
}

#[derive(FromRow)]
pub(super) struct Session {
    pub(super) household_id: Uuid,
    member_id: Uuid,
    pub(super) csrf: String,
    pub(super) config_hash: String,
    pub(super) expires_at: DateTime<Utc>,
}
pub(super) async fn session(
    s: &AppState,
    headers: &HeaderMap,
    write: bool,
) -> ApiResult<(Session, Member)> {
    let token = cookie(headers, SESSION_COOKIE)?;
    let (_, callback, tag) = config(s)?;
    let hash = enroll_auth::hash_secret(&token);
    let hid: Uuid =
        sqlx::query_scalar("SELECT household_id FROM network_family_sessions WHERE token_hash=$1")
            .bind(&hash)
            .fetch_optional(&s.db)
            .await?
            .ok_or_else(denied)?;
    let mut tx = s.db.begin().await?;
    let (now, _) = lock_enabled(&mut tx, hid).await?;
    let row: Session = sqlx::query_as("SELECT household_id,member_id,csrf,config_hash,expires_at FROM network_family_sessions WHERE token_hash=$1")
        .bind(&hash).fetch_optional(&mut *tx).await?.ok_or_else(denied)?;
    if row.household_id != hid || row.config_hash != tag || row.expires_at <= now {
        return Err(denied());
    }
    if write {
        let origin = url::Url::parse(&callback)
            .map_err(|_| denied())?
            .origin()
            .ascii_serialization();
        let origin_ok = headers.get_all(header::ORIGIN).iter().count() == 1
            && headers.get(header::ORIGIN).and_then(|h| h.to_str().ok()) == Some(origin.as_str());
        let csrf = headers.get_all("x-csrf-token").iter().count() == 1;
        let supplied = headers
            .get("x-csrf-token")
            .and_then(|h| h.to_str().ok())
            .unwrap_or("");
        if !origin_ok || !csrf || !bool::from(row.csrf.as_bytes().ct_eq(supplied.as_bytes())) {
            return Err(ApiError::forbidden());
        }
    }
    let member: Member = sqlx::query_as("SELECT id,display_name,person_id,approved_at,revoked_at,revision FROM network_family_members WHERE id=$1 AND household_id=$2")
        .bind(row.member_id).bind(hid).fetch_optional(&mut *tx).await?.ok_or_else(denied)?;
    if member.revoked_at.is_some() {
        return Err(denied());
    }
    let identity: (String, String) = sqlx::query_as(
        "SELECT issuer,subject FROM network_family_members WHERE household_id=$1 AND id=$2",
    )
    .bind(hid)
    .bind(member.id)
    .fetch_one(&mut *tx)
    .await?;
    if !member_login_allowed(&mut tx, &identity.0, &identity.1).await? {
        return Err(denied());
    }
    tx.commit().await?;
    Ok((row, member))
}
async fn member_login_allowed(
    conn: &mut sqlx::PgConnection,
    issuer: &str,
    subject: &str,
) -> ApiResult<bool> {
    let enabled:Option<bool>=sqlx::query_scalar("SELECT u.login_enabled FROM dashboard_identities i JOIN dashboard_users u ON u.id=i.user_id WHERE i.issuer=$1 AND i.subject=$2 FOR SHARE OF u").bind(issuer).bind(subject).fetch_optional(&mut *conn).await?;
    if let Some(enabled) = enabled {
        return Ok(enabled);
    }
    let managed: bool =
        sqlx::query_scalar("SELECT managed_signin FROM dashboard_people_settings WHERE singleton")
            .fetch_one(conn)
            .await?;
    Ok(!managed)
}
async fn me(
    State(s): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
) -> ApiResult<Response> {
    home_proxy_api::require_https(&s, &headers, peer)?;
    let (session, member) = session(&s, &headers, false).await?;
    Ok(private(Json(json!({"home_id":session.household_id,"member":member.view(),"csrf_token":session.csrf,"expires_at":session.expires_at})).into_response()))
}
async fn logout(
    State(s): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
) -> ApiResult<Response> {
    home_proxy_api::require_https(&s, &headers, peer)?;
    session(&s, &headers, true).await?;
    let token = cookie(&headers, SESSION_COOKIE)?;
    sqlx::query("DELETE FROM network_family_sessions WHERE token_hash=$1")
        .bind(enroll_auth::hash_secret(&token))
        .execute(&s.db)
        .await?;
    let mut response = StatusCode::NO_CONTENT.into_response();
    response
        .headers_mut()
        .append(header::SET_COOKIE, set_cookie(SESSION_COOKIE, "", 0)?);
    Ok(private(response))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Configure {
    enabled: bool,
    expected_revision: i64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Approve {
    person_id: Option<Uuid>,
    enabled: bool,
    expected_revision: i64,
}
async fn parent_view(s: &AppState, hid: Uuid, proof: &ParentSession) -> ApiResult<Response> {
    let mut tx = proof.begin(&s.db, hid).await?;
    let (enabled, revision): (bool, i64) = sqlx::query_as(
        "SELECT family_portal_enabled,family_portal_revision FROM network_households WHERE id=$1",
    )
    .bind(hid)
    .fetch_one(&mut *tx)
    .await?;
    let members: Vec<Member> = sqlx::query_as("SELECT id,display_name,person_id,approved_at,revoked_at,revision FROM network_family_members WHERE household_id=$1 ORDER BY created_at,id LIMIT 128").bind(hid).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    let (available, callback_url) = match config(s) {
        Ok((_, callback, _)) => (true, Some(callback)),
        Err(_) => (false, None),
    };
    Ok(private(Json(json!({"enabled":enabled,"revision":revision,"identity_provider_available":available,"callback_url":callback_url,
        "login_path":format!("/api/family/{hid}/login"),"members":members.iter().map(Member::view).collect::<Vec<_>>()})).into_response()))
}
async fn parent_get(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let proof = ParentSession::from_request(&user, &headers, false)?;
    parent_view(&s, hid, &proof).await
}
async fn configure(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    Json(body): Json<Configure>,
) -> ApiResult<Response> {
    if body.enabled {
        config(&s)?;
    }
    let proof = ParentSession::from_request(&user, &headers, true)?;
    let mut tx = proof.begin(&s.db, hid).await?;
    let changed = sqlx::query("UPDATE network_households SET family_portal_enabled=$2,family_portal_revision=family_portal_revision+1 WHERE id=$1 AND family_portal_revision=$3")
        .bind(hid).bind(body.enabled).bind(body.expected_revision).execute(&mut *tx).await?.rows_affected();
    if changed != 1 {
        return Err(ApiError::conflict(
            "Family settings changed; refresh and try again",
        ));
    }
    if !body.enabled {
        sqlx::query("DELETE FROM network_family_logins WHERE household_id=$1")
            .bind(hid)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM network_family_sessions WHERE household_id=$1")
            .bind(hid)
            .execute(&mut *tx)
            .await?;
    }
    proof.authorize(&mut tx, hid, true).await?;
    tx.commit().await?;
    super::api::audit_network(
        &s,
        &user,
        None,
        hid,
        "network_family_portal_settings",
        json!({"enabled":body.enabled}),
    )
    .await;
    parent_view(&s, hid, &proof).await
}
async fn approve(
    Path((hid, mid)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    Json(body): Json<Approve>,
) -> ApiResult<Response> {
    let proof = ParentSession::from_request(&user, &headers, true)?;
    let mut tx = proof.begin(&s.db, hid).await?;
    let previous: Option<(Option<Uuid>,Option<DateTime<Utc>>)> = sqlx::query_as("SELECT person_id,revoked_at FROM network_family_members WHERE id=$1 AND household_id=$2 FOR UPDATE")
        .bind(mid).bind(hid).fetch_optional(&mut *tx).await?;
    let previous = previous.ok_or_else(ApiError::forbidden)?;
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut *tx)
        .await?;
    let person = if body.enabled {
        let person = body
            .person_id
            .ok_or_else(|| ApiError::bad_request("Choose a family member"))?;
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM network_persons WHERE id=$1 AND household_id=$2)",
        )
        .bind(person)
        .bind(hid)
        .fetch_one(&mut *tx)
        .await?;
        if !exists {
            return Err(ApiError::forbidden());
        }
        Some(person)
    } else {
        None
    };
    let changed = if body.enabled {
        sqlx::query("UPDATE network_family_members SET person_id=$3,approved_at=$4,revoked_at=NULL,revision=revision+1 WHERE id=$1 AND household_id=$2 AND revision=$5")
            .bind(mid).bind(hid).bind(person).bind(now).bind(body.expected_revision).execute(&mut *tx).await?.rows_affected()
    } else {
        sqlx::query("UPDATE network_family_members SET revoked_at=$3,revision=revision+1 WHERE id=$1 AND household_id=$2 AND revision=$4")
            .bind(mid).bind(hid).bind(now).bind(body.expected_revision).execute(&mut *tx).await?.rows_affected()
    };
    if changed != 1 {
        return Err(ApiError::conflict(
            "Family access changed; refresh and try again",
        ));
    }
    // First approval resumes the exact verified pending identity. Reassignment
    // or revocation closes its old sessions and family-issued device capability.
    if !body.enabled || (previous.0.is_some() && previous.0 != person) || previous.1.is_some() {
        sqlx::query("DELETE FROM network_family_sessions WHERE member_id=$1 AND household_id=$2")
            .bind(mid)
            .bind(hid)
            .execute(&mut *tx)
            .await?;
    }
    // Revision changes invalidate family-issued rows even when an old secret
    // is presented later. Keep metadata explicit as well as the view's check.
    sqlx::query("UPDATE network_home_proxy_devices SET revoked_at=$3 WHERE family_member_id=$1 AND household_id=$2 AND revoked_at IS NULL")
        .bind(mid).bind(hid).bind(now).execute(&mut *tx).await?;
    proof.authorize(&mut tx, hid, true).await?;
    tx.commit().await?;
    super::api::audit_network(
        &s,
        &user,
        None,
        hid,
        "network_family_member_access",
        json!({"member_id":mid,"enabled":body.enabled}),
    )
    .await;
    parent_view(&s, hid, &proof).await
}

pub(super) fn parent_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/network/households/{hid}/family",
            get(parent_get).put(configure),
        )
        .route(
            "/network/households/{hid}/family/members/{mid}",
            patch(approve),
        )
        .layer(axum::extract::DefaultBodyLimit::max(4096))
        .layer(axum::middleware::from_fn(no_store))
}
pub fn public_routes() -> Router<Arc<AppState>> {
    let limit = GovernorConfigBuilder::default()
        .per_second(1)
        .burst_size(8)
        .key_extractor(PeerIpKeyExtractor)
        .finish()
        .expect("static family login limit");
    // Keep the original public sign-in/entry limit. Authenticated UI requests
    // have their own small burst so loading devices/status cannot exhaust the
    // OIDC callback budget during the same sign-in round trip.
    let entry = Router::new()
        .merge(super::family_guest_entry::routes())
        .route("/api/family/{hid}/login", get(login))
        .route(CALLBACK, get(callback))
        .layer(GovernorLayer::new(limit));
    let family_limit = GovernorConfigBuilder::default()
        .per_second(1)
        .burst_size(16)
        .key_extractor(PeerIpKeyExtractor)
        .finish()
        .expect("static family API limit");
    let family = Router::new()
        .merge(super::family_device_setup::routes())
        .merge(super::controller_enterprise_runtime::family_routes())
        .merge(super::family_guest_entry::authenticated_routes())
        .merge(super::family_wifi_access::family_routes())
        .route("/api/family/me", get(me))
        .route("/api/family/logout", post(logout))
        .layer(GovernorLayer::new(family_limit));
    Router::new()
        .merge(entry)
        .merge(family)
        .layer(axum::extract::DefaultBodyLimit::max(4096))
        .layer(axum::middleware::from_fn(no_store))
}

async fn no_store(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    private(next.run(request).await)
}
