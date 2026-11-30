//! First-run account creation. Protected APIs remain authenticated even while
//! no account exists. Account creation uses the existing serialized lifecycle.
use std::{net::SocketAddr, sync::Arc};

use axum::{
    extract::{ConnectInfo, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use tokio::sync::Semaphore;

use super::{lockout, session_cookie, users};
use crate::{error::ApiError, state::AppState};

const NONCE_COOKIE: &str = "vantyr_setup";
// Account hashing is memory-intensive. Bound first-run hashing globally rather
// than allowing concurrent requests to queue unbounded expensive work.
static SETUP_HASH: Semaphore = Semaphore::const_new(1);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetupBody {
    username: String,
    password: String,
    nonce: String,
}

fn valid_nonce(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) fn nonce(headers: &HeaderMap) -> String {
    session_cookie::cookie_get(headers, NONCE_COOKIE)
        .filter(|value| valid_nonce(value))
        .unwrap_or_else(session_cookie::new_dashboard_csrf_token)
}

pub(super) fn nonce_cookie(value: &str, secure: bool, clear: bool) -> HeaderValue {
    HeaderValue::from_str(&format!(
        "{NONCE_COOKIE}={value}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}{}",
        if clear { 0 } else { 1800 },
        if secure { "; Secure" } else { "" },
    ))
    .expect("generated setup cookie is valid")
}

fn validate(body: &SetupBody) -> Result<&str, ApiError> {
    let username = body.username.trim();
    if username.is_empty() || username.len() > 128 || username.chars().any(char::is_control) {
        return Err(ApiError::bad_request(
            "Choose a username of 1–128 characters",
        ));
    }
    if body.password.trim().is_empty()
        || body.password.chars().count() < 12
        || body.password.len() > 1024
    {
        return Err(ApiError::bad_request(
            "Use a password of at least 12 characters",
        ));
    }
    Ok(username)
}

pub async fn create(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(body): Json<SetupBody>,
) -> Response {
    // A browser must first read same-origin config and retain its HttpOnly,
    // SameSite=Strict nonce cookie. JSON alone is not a setup authorization.
    let cookie = session_cookie::cookie_get(&headers, NONCE_COOKIE);
    if !valid_nonce(&body.nonce)
        || !cookie
            .as_deref()
            .is_some_and(|value| session_cookie::csrf_header_matches(value, Some(&body.nonce)))
        || headers
            .get("sec-fetch-site")
            .is_some_and(|site| site == "cross-site")
    {
        return ApiError::status(StatusCode::FORBIDDEN, "Reload setup and try again")
            .into_response();
    }
    let key = lockout::login_client_key(&state, &headers, addr);
    let setup_key = "setup:first-admin";
    if lockout::login_locked_retry_after(&state, &key, setup_key).is_some() {
        return ApiError::status(StatusCode::TOO_MANY_REQUESTS, "Try setup again later")
            .into_response();
    }
    let username = match validate(&body) {
        Ok(username) => username.to_owned(),
        Err(error) => {
            let _ = lockout::record_login_failure_both(&state, &key, setup_key);
            return error.into_response();
        }
    };
    let Ok(_permit) = SETUP_HASH.try_acquire() else {
        return ApiError::status(
            StatusCode::TOO_MANY_REQUESTS,
            "Setup is already in progress",
        )
        .into_response();
    };
    match users::db::users::dashboard_user_count(&state.db).await {
        Ok(0) => {}
        Ok(_) => {
            return ApiError::conflict("Setup is complete. Sign in to continue").into_response()
        }
        Err(error) => return crate::error::internal_error(error),
    }
    let password = body.password;
    let hash = match tokio::task::spawn_blocking(move || {
        // Keep the permit inside the blocking task even if the HTTP request
        // is cancelled while Argon2 is still working.
        let _permit = _permit;
        super::secrets::hash_dashboard_password(&password)
    })
    .await
    {
        Ok(Ok(hash)) => hash,
        Ok(Err(error)) => return crate::error::internal_error(error),
        Err(error) => return crate::error::internal_error(error.into()),
    };
    match users::db::lifecycle::bootstrap(&state.db, &username, &hash).await {
        Ok(true) => {}
        Ok(false) => {
            return ApiError::conflict("Setup is complete. Sign in to continue").into_response()
        }
        Err(error) => return error.into_response(),
    }
    lockout::clear_login_failures_both(&state, &key, setup_key);
    super::login::audit_auth_event(
        &state,
        "first_account_setup",
        "ok",
        serde_json::json!({"username": username}),
        Some(&key),
    )
    .await;
    (
        StatusCode::CREATED,
        [(
            header::SET_COOKIE,
            nonce_cookie("", state.settings.cookie_secure, true),
        )],
        Json(serde_json::json!({"ok": true})),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_first_account_without_trimming_passwords() {
        let mut body = SetupBody {
            username: " Parent ".into(),
            password: "a long password ".into(),
            nonce: "0".repeat(64),
        };
        assert_eq!(validate(&body).unwrap(), "Parent");
        body.password = "short".into();
        assert!(validate(&body).is_err());
        body.password = " ".repeat(20);
        assert!(validate(&body).is_err());
        body.password = "valid long password".into();
        body.username = "bad\nname".into();
        assert!(validate(&body).is_err());
        assert!(!valid_nonce(""));
        assert!(!valid_nonce(&"z".repeat(64)));
    }

    #[sqlx::test]
    async fn first_run_creates_one_parent_and_keeps_protected_routes_locked(pool: sqlx::PgPool) {
        use axum::{middleware::from_fn_with_state, routing::get, Router};
        use serde_json::{json, Value};
        let state = crate::test_support::app_state(pool.clone());
        let private = Router::new()
            .route("/api/private", get(|| async { "private" }))
            .layer(from_fn_with_state(state.clone(), crate::auth::require_auth));
        let router = crate::auth::public_routes()
            .merge(private)
            .with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        struct Stop(tokio::task::JoinHandle<()>);
        impl Drop for Stop {
            fn drop(&mut self) {
                self.0.abort();
            }
        }
        let mut server = Stop(server);
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .unwrap();
        assert_eq!(
            client
                .get(format!("{base}/api/private"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        let config = client
            .get(format!("{base}/api/auth/config"))
            .send()
            .await
            .unwrap();
        assert_eq!(config.headers()[header::CACHE_CONTROL], "no-store");
        let cookie = config.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .to_owned();
        assert!(cookie.contains("HttpOnly; SameSite=Strict"));
        let cookie = cookie.split(';').next().unwrap();
        let config: Value = config.json().await.unwrap();
        assert_eq!(config["setup_required"], true);
        let body = json!({"username":"Parent", "password":"a proper parent password", "nonce":config["setup_nonce"]});
        let endpoint = format!("{base}/api/auth/setup");
        assert_eq!(
            client
                .post(&endpoint)
                .json(&body)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            client
                .post(&endpoint)
                .header(header::COOKIE, cookie)
                .header("sec-fetch-site", "cross-site")
                .json(&body)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        let mut invalid = body.clone();
        invalid["password"] = json!("short");
        assert_eq!(
            client
                .post(&endpoint)
                .header(header::COOKIE, cookie)
                .json(&invalid)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
        let (first, second) = tokio::join!(
            client
                .post(&endpoint)
                .header(header::COOKIE, cookie)
                .json(&body)
                .send(),
            client
                .post(&endpoint)
                .header(header::COOKIE, cookie)
                .json(&body)
                .send(),
        );
        let codes = [first.unwrap().status(), second.unwrap().status()];
        assert_eq!(
            codes
                .iter()
                .filter(|code| **code == StatusCode::CREATED)
                .count(),
            1
        );
        assert!(codes.iter().all(|code| [
            StatusCode::CREATED,
            StatusCode::CONFLICT,
            StatusCode::TOO_MANY_REQUESTS
        ]
        .contains(code)));
        assert_eq!(
            users::db::users::dashboard_user_count(&pool).await.unwrap(),
            1
        );
        let config: Value = client
            .get(format!("{base}/api/auth/config"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(config["setup_required"], false);
        assert!(config["setup_nonce"].is_null());
        assert_eq!(
            client
                .post(&endpoint)
                .header(header::COOKIE, cookie)
                .json(&body)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        assert_eq!(
            client
                .get(format!("{base}/api/private"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        let login = client
            .post(format!("{base}/api/login"))
            .json(&json!({"username":"Parent","password":"a proper parent password"}))
            .send()
            .await
            .unwrap();
        assert_eq!(login.status(), StatusCode::OK);
        let cookie = login.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let result: Value = login.json().await.unwrap();
        assert!(!result["csrf_token"].as_str().unwrap().is_empty());
        assert_eq!(
            client
                .get(format!("{base}/api/private"))
                .header(header::COOKIE, cookie)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        let method: String =
            sqlx::query_scalar("SELECT authentication_method FROM dashboard_sessions")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(
            method, "local",
            "first-run login must not acquire OIDC person authority"
        );
        server.0.abort();
        let _ = (&mut server.0).await;
    }
}
