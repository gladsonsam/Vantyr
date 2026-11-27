//! Real-HTTP / real-PostgreSQL tests for the TRUSTED OIDC origin of proxy
//! credentials and single-use evidence.
//!
//! Each test gets a fresh migrated database, the real router behind the real
//! session-cookie + CSRF middleware, the real cookie-free worker router, and a
//! real scoped worker Bearer. Every accept/deny below is decided by the real
//! authority queries against authoritative rows; no extractor, database or
//! worker is mocked, and no test-only HTTP endpoint is invented.
//!
//! WHY THIS FILE EXISTS
//! --------------------
//! `network_verified_sessions.verification_method = 'oidc_session'` is only a
//! LABEL. Without a link to a real, still-live OIDC dashboard session, a local
//! or unknown cookie can manufacture that label and borrow proxy authority.
//! These tests pin every credential/receipt to the EXACT dashboard session that
//! created it and prove that a local / unknown / NULL source cannot issue,
//! mint evidence, appear in a worker sync, introspect, or even claim
//! `enrollment.available`.
//!
//! PROVIDER ASSUMPTIONS (owned elsewhere; do not edit here)
//! --------------------------------------------------------
//!   * Migration 0092 adds `dashboard_sessions.authentication_method`
//!     (`unknown` | `local` | `oidc`, default `unknown`), `oidc_issuer`,
//!     `oidc_subject`, `authenticated_at`, and a nullable
//!     `dashboard_session_id BIGINT` FK -> `dashboard_sessions(id)` ON DELETE
//!     SET NULL on both `network_enrollment_grants` and
//!     `network_verified_sessions`. Nothing writes a non-OIDC id into a trusted
//!     origin; a NULL id is untrusted legacy state.
//!   * `AuthUser` carries `dashboard_session_id: Option<i64>` taken from the
//!     ACTUAL session cookie, so evidence issuance can compare the caller's
//!     cookie id against the id pinned at credential issuance.
//!   * Root owns the real OIDC callback crypto/login origin creation and the
//!     `live_oidc_origin_on_conn(conn, id, user_id, now)` helper. The fixture
//!     below uses EXPLICIT, precisely labelled trusted DB fields to represent
//!     the authoritative server OIDC origin; it never claims that a generic
//!     dashboard session by itself proves an OIDC flow.
//!   * `#[cfg(test)] mod proxy_origin_tests;` is wired in `network/mod.rs` by
//!     the integrating agent. This file makes no production, auth, migration,
//!     frontend or `mod.rs` edit.
//!
//! All HTTP clients are built with `.no_proxy()`, no redirects and explicit
//! timeouts. The serving task is aborted on `Drop`. Plaintext secrets are held
//! in a `Secret` newtype whose `Debug` is redacted and are never formatted into
//! an assertion message or a log.

use std::net::SocketAddr;
use std::time::Duration;

use axum::middleware::from_fn_with_state;
use axum::Router;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use reqwest::redirect::Policy;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::{gateway_auth, proxy_auth};

// ─── Harness primitives ──────────────────────────────────────────────────────

/// A plaintext secret. `Debug` is deliberately redacted so neither a panic
/// message nor an assertion can echo a cookie, CSRF token or Bearer value.
#[derive(Clone)]
struct Secret(String);

impl Secret {
    fn new(value: String) -> Self {
        Self(value)
    }

    fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret([redacted])")
    }
}

/// RAII owner of the serving task. Aborting on drop means no listener or
/// in-flight request task outlives the test that started it, even on panic.
struct ServerGuard(JoinHandle<()>);

impl Drop for ServerGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn spawn_router(pool: PgPool) -> (String, ServerGuard) {
    let state = crate::test_support::app_state(pool);
    let api = Router::new()
        .merge(super::routes())
        .merge(crate::platform::routes());
    let app = Router::new()
        .nest("/api", api)
        .route_layer(from_fn_with_state(state.clone(), crate::auth::require_auth))
        .merge(super::proxy_worker_routes())
        .with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });
    (
        format!("http://127.0.0.1:{}", addr.port()),
        ServerGuard(handle),
    )
}

/// A real dashboard cookie, with the authentication method recorded on the
/// exact `dashboard_sessions` row that the cookie resolves to.
#[derive(Clone, Copy)]
enum AuthMethod {
    Local,
    Unknown,
    /// Authoritative server OIDC origin fields are present on the row.
    Oidc,
}

impl AuthMethod {
    fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Unknown => "unknown",
            Self::Oidc => "oidc",
        }
    }
}

struct SessionCtx {
    id: i64,
    token: Secret,
    csrf: Secret,
}

impl SessionCtx {
    fn http(&self, base: &str) -> Http {
        Http::new(base, self.token.clone(), self.csrf.clone())
    }
}

#[derive(Clone)]
struct Http {
    base: String,
    client: reqwest::Client,
    token: Secret,
    csrf: Secret,
}

impl Http {
    fn new(base: &str, token: Secret, csrf: Secret) -> Self {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap();
        Self {
            base: base.to_string(),
            client,
            token,
            csrf,
        }
    }

    fn builder(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.client
            .request(method, format!("{}{}", self.base, path))
            .header("cookie", format!("session={}", self.token.expose()))
            .header("x-csrf-token", self.csrf.expose())
            .header("content-type", "application/json")
            .timeout(Duration::from_secs(20))
    }

    async fn send(builder: reqwest::RequestBuilder) -> (u16, Value) {
        let response = builder.send().await.unwrap();
        let status = response.status().as_u16();
        let body = response.json::<Value>().await.unwrap_or(Value::Null);
        (status, body)
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        Self::send(self.builder(reqwest::Method::GET, path)).await
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        Self::send(self.builder(reqwest::Method::POST, path).json(&body)).await
    }

    /// Cookie-free worker call. The Bearer is passed without ever being
    /// formatted into an assertion message or a log.
    fn worker(&self, path: &str, bearer: Option<&Secret>, body: Value) -> reqwest::RequestBuilder {
        let mut request = self
            .client
            .post(format!("{}{}", self.base, path))
            .header("content-type", "application/json")
            .json(&body)
            .timeout(Duration::from_secs(20));
        if let Some(bearer) = bearer {
            request = request.header("authorization", bearer.expose());
        }
        request
    }

    /// The worker router has a peer rate governor. Retry only on 429 so a rate
    /// limit can never be mistaken for an authority decision.
    async fn worker_paced(&self, path: &str, bearer: &Secret, body: Value) -> (u16, Value) {
        for _ in 0..40 {
            let result = Self::send(self.worker(path, Some(bearer), body.clone())).await;
            if result.0 != 429 {
                return result;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        Self::send(self.worker(path, Some(bearer), body)).await
    }
}

// ─── SQL fixture helpers ─────────────────────────────────────────────────────

async fn insert_user(pool: &PgPool, username: &str, role: &str) -> Uuid {
    sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO dashboard_users (username, password_hash, role) VALUES ($1, 'test-hash', $2) RETURNING id",
    )
    .bind(username)
    .bind(role)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Creates a dashboard session row directly so the test controls the exact
/// authentication method recorded by the cookie. An OIDC row carries the
/// issuer/subject/authenticated_at fields root's callback would write.
async fn session_for(pool: &PgPool, user_id: Uuid, method: AuthMethod, label: &str) -> SessionCtx {
    let token = Secret::new(format!("origin-tok-{label}-{}", Uuid::new_v4()));
    let csrf = Secret::new(format!("origin-csrf-{label}-{}", Uuid::new_v4()));
    let hash = crate::auth::secrets::sha256_hex_bytes(token.expose().as_bytes());
    let (issuer, subject, authenticated_at): (Option<&str>, Option<String>, Option<DateTime<Utc>>) =
        match method {
            AuthMethod::Oidc => (
                Some("https://idp.example.test"),
                Some(format!("sub-{label}-{user_id}")),
                Some(Utc::now()),
            ),
            AuthMethod::Local => (None, None, Some(Utc::now())),
            AuthMethod::Unknown => (None, None, None),
        };
    let id: i64 = sqlx::query_scalar(
        r"
        INSERT INTO dashboard_sessions
            (token_sha256_hex, user_id, expires_at, client_ip, csrf_token,
             authentication_method, oidc_issuer, oidc_subject, authenticated_at)
        VALUES ($1, $2, $3, NULL, $4, $5, $6, $7, $8)
        RETURNING id
        ",
    )
    .bind(hash)
    .bind(user_id)
    .bind(Utc::now() + ChronoDuration::hours(24))
    .bind(csrf.expose())
    .bind(method.as_str())
    .bind(issuer)
    .bind(subject)
    .bind(authenticated_at)
    .fetch_one(pool)
    .await
    .unwrap();
    SessionCtx { id, token, csrf }
}

async fn bootstrap_as(http: &Http, name: &str) -> Uuid {
    let (status, body) = http
        .post("/api/network/bootstrap", json!({"name": name}))
        .await;
    assert_eq!(status, 200, "bootstrap must succeed");
    Uuid::parse_str(body["household_id"].as_str().unwrap()).unwrap()
}

async fn create_household(http: &Http, name: &str) -> Uuid {
    let (status, body) = http
        .post("/api/network/households", json!({"name": name}))
        .await;
    assert_eq!(status, 200, "household create must succeed");
    Uuid::parse_str(body["household_id"].as_str().unwrap()).unwrap()
}

/// Real BYOD consume over HTTP, so the verified session is created by the real
/// route. The fixture asserts the persisted origin instead of repairing it.
async fn consume_setup_grant(http: &Http, hid: Uuid, device_id: Uuid) {
    let (status, body) = http
        .post(
            &format!("/api/network/households/{hid}/enroll/grants"),
            json!({
                "device_id": device_id,
                "purpose": "proxy_setup",
                "expires_in_secs": 600,
            }),
        )
        .await;
    assert_eq!(status, 200, "grant issue must succeed");
    let grant_id = body["grant_id"].as_str().unwrap().to_string();
    let grant_secret = body["secret"].as_str().unwrap().to_string();
    let (status, _) = http
        .post(
            &format!("/api/network/households/{hid}/enroll/grants/consume"),
            json!({
                "grant_id": grant_id,
                "secret": grant_secret,
                "purpose": "proxy_setup",
                "device_id": device_id,
            }),
        )
        .await;
    assert_eq!(status, 200, "grant consume must succeed");
}

async fn latest_verified(pool: &PgPool, hid: Uuid, person_id: Uuid, device_id: Uuid) -> Uuid {
    sqlx::query_scalar::<_, Uuid>(
        r"
        SELECT id FROM network_verified_sessions
        WHERE household_id = $1 AND person_id = $2 AND device_id = $3
        ORDER BY verified_at DESC, id DESC LIMIT 1
        ",
    )
    .bind(hid)
    .bind(person_id)
    .bind(device_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Assert the exact references written by real enrollment consumption. The
/// dashboard origin constructor is fixture setup, not callback crypto proof.
async fn assert_pinned_origin(
    pool: &PgPool,
    hid: Uuid,
    user_id: Uuid,
    device_id: Uuid,
    verified_id: Uuid,
    dashboard_id: i64,
) {
    let verified_origin: Option<i64> = sqlx::query_scalar(
        "SELECT dashboard_session_id FROM network_verified_sessions WHERE id = $1",
    )
    .bind(verified_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(verified_origin, Some(dashboard_id));
    let grant_origin: Option<i64> = sqlx::query_scalar(
        "SELECT dashboard_session_id FROM network_enrollment_grants \
         WHERE household_id = $1 AND dashboard_user = $2 AND device_id = $3 \
         AND consumed_at IS NOT NULL ORDER BY consumed_at DESC, id DESC LIMIT 1",
    )
    .bind(hid)
    .bind(user_id)
    .bind(device_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(grant_origin, Some(dashboard_id));
}

/// Re-point the verified session's origin to a forged local/unknown cookie or
/// to NULL. The `verification_method` label stays `'oidc_session'`; only its
/// authoritative source changes. This is the exact forgery under test.
async fn repoint_origin(f: &Fixture, dashboard_id: Option<i64>) {
    sqlx::query("UPDATE network_verified_sessions SET dashboard_session_id = $2 WHERE id = $1")
        .bind(f.origin_session_id)
        .bind(dashboard_id)
        .execute(&f.pool)
        .await
        .unwrap();
    // Forge BOTH authoritative tables. The label on the verified session and
    // the grant is still `oidc_session`; only the dashboard source changes.
    sqlx::query(
        "UPDATE network_enrollment_grants SET dashboard_session_id = $1 \
         WHERE household_id = $2 AND dashboard_user = $3 AND device_id = $4",
    )
    .bind(dashboard_id)
    .bind(f.hid)
    .bind(f.user_id)
    .bind(f.device_id)
    .execute(&f.pool)
    .await
    .unwrap();
}

// ─── Fixture ─────────────────────────────────────────────────────────────────

struct Fixture {
    _server: ServerGuard,
    pool: PgPool,
    admin: Http,
    user: Http,
    hid: Uuid,
    other_hid: Uuid,
    person_id: Uuid,
    device_id: Uuid,
    gateway_id: Uuid,
    user_id: Uuid,
    binding_id: Uuid,
    worker_bearer: Secret,
    origin_session_id: Uuid,
    origin_dashboard_id: i64,
}

async fn setup(pool: &PgPool) -> Fixture {
    let (base, server) = spawn_router(pool.clone()).await;

    let admin_id = insert_user(pool, "origin-admin", "admin").await;
    let admin_session = session_for(pool, admin_id, AuthMethod::Oidc, "admin").await;
    let admin = admin_session.http(&base);
    let hid = bootstrap_as(&admin, "Origin home").await;
    let other_hid = create_household(&admin, "Other home").await;

    let user_id = insert_user(pool, "origin-user", "viewer").await;
    let user_session = session_for(pool, user_id, AuthMethod::Oidc, "user-origin").await;
    // A deliberately tighter cookie window makes the "expiry <= origin" bound
    // observable; the admin cookie keeps the default 24h window.
    sqlx::query(
        "UPDATE dashboard_sessions SET expires_at = NOW() + INTERVAL '2 hours' WHERE id = $1",
    )
    .bind(user_session.id)
    .execute(pool)
    .await
    .unwrap();
    let user = user_session.http(&base);

    assert_eq!(
        admin
            .post(
                &format!("/api/network/households/{hid}/grants"),
                json!({"user_id": user_id, "grant": "network_enroll"}),
            )
            .await
            .0,
        200
    );
    let (status, body) = admin
        .post(
            &format!("/api/network/households/{hid}/persons"),
            json!({"display_name": "Teen"}),
        )
        .await;
    assert_eq!(status, 200, "person create must succeed");
    let person_id = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();

    let (status, body) = admin
        .post(
            &format!("/api/network/households/{hid}/bindings"),
            json!({"person_id": person_id, "user_id": user_id}),
        )
        .await;
    assert_eq!(status, 200, "binding must succeed");
    let binding_id = Uuid::parse_str(body["binding_id"].as_str().unwrap()).unwrap();

    let (status, body) = user
        .post(
            &format!("/api/network/households/{hid}/enroll/devices"),
            json!({"label": "Laptop", "device_type": "computer"}),
        )
        .await;
    assert_eq!(status, 200, "device register must succeed");
    let device_id = Uuid::parse_str(body["device_id"].as_str().unwrap()).unwrap();

    let (status, _) = admin
        .post(
            &format!("/api/network/households/{hid}/assignments"),
            json!({
                "person_id": person_id,
                "device_id": device_id,
                "role": "member",
                "active": true,
            }),
        )
        .await;
    assert_eq!(status, 200, "assignment must succeed");

    consume_setup_grant(&user, hid, device_id).await;
    let origin_session_id = latest_verified(pool, hid, person_id, device_id).await;
    assert_pinned_origin(
        pool,
        hid,
        user_id,
        device_id,
        origin_session_id,
        user_session.id,
    )
    .await;

    let (status, body) = admin
        .post(
            &format!("/api/network/households/{hid}/gateways"),
            json!({"kind": "proxy", "label": "Proxy worker"}),
        )
        .await;
    assert_eq!(status, 200, "gateway create must succeed");
    let gateway_id = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
    let (status, body) = admin
        .post(
            &format!("/api/network/households/{hid}/gateways/{gateway_id}/credentials"),
            json!({"expires_in_hours": 24, "commands": ["introspect_proxy"]}),
        )
        .await;
    assert_eq!(status, 200, "worker credential must succeed");
    let worker_bearer = Secret::new(body["token"].as_str().unwrap().to_string());

    Fixture {
        _server: server,
        pool: pool.clone(),
        admin,
        user,
        hid,
        other_hid,
        person_id,
        device_id,
        gateway_id,
        user_id,
        binding_id,
        worker_bearer,
        origin_session_id,
        origin_dashboard_id: user_session.id,
    }
}

// ─── HTTP authority helpers ──────────────────────────────────────────────────

fn assert_denied(status: u16) {
    assert!(
        matches!(status, 401 | 403 | 409),
        "expected a denial (401/403/409), got {status}"
    );
}

async fn credential_attempt(f: &Fixture, device: Option<Uuid>, hours: i64) -> (u16, Value) {
    f.admin
        .post(
            &format!("/api/network/households/{}/proxy/credentials", f.hid),
            json!({
                "person_id": f.person_id,
                "device_id": device,
                "label": "  Teen laptop  ",
                "expires_in_hours": hours,
            }),
        )
        .await
}

async fn issue_credential(
    f: &Fixture,
    device: Option<Uuid>,
    hours: i64,
) -> (Uuid, Secret, DateTime<Utc>) {
    let (status, body) = credential_attempt(f, device, hours).await;
    assert_eq!(
        status, 200,
        "credential issuance must succeed for a trusted origin"
    );
    let id = Uuid::parse_str(body["credential"]["id"].as_str().unwrap()).unwrap();
    // The response body contains the plaintext secret: never echo it.
    let secret = Secret::new(body["secret"].as_str().unwrap().to_string());
    let expires_at = DateTime::parse_from_rfc3339(body["expires_at"].as_str().unwrap())
        .unwrap()
        .with_timezone(&Utc);
    (id, secret, expires_at)
}

async fn evidence_attempt(
    http: &Http,
    hid: Uuid,
    credential_id: Uuid,
    command: &str,
) -> (u16, Value) {
    http.post(
        &format!("/api/network/households/{hid}/proxy/evidence"),
        json!({"credential_id": credential_id, "command": command}),
    )
    .await
}

async fn issue_evidence_from(
    http: &Http,
    hid: Uuid,
    credential_id: Uuid,
    command: &str,
) -> (String, DateTime<Utc>) {
    let (status, body) = evidence_attempt(http, hid, credential_id, command).await;
    assert_eq!(
        status, 200,
        "evidence issuance must succeed for a trusted origin"
    );
    let evidence = body["evidence"].as_str().unwrap().to_string();
    let expires_at = DateTime::parse_from_rfc3339(body["expires_at"].as_str().unwrap())
        .unwrap()
        .with_timezone(&Utc);
    (evidence, expires_at)
}

async fn issue_evidence(f: &Fixture, credential_id: Uuid, command: &str) -> String {
    issue_evidence_from(&f.user, f.hid, credential_id, command)
        .await
        .0
}

fn sync_body(f: &Fixture) -> Value {
    json!({
        "audience": gateway_auth::AUDIENCE,
        "household_id": f.hid,
        "gateway_id": f.gateway_id,
        "kind": "proxy",
        "command": gateway_auth::COMMAND_INTROSPECT_PROXY,
    })
}

fn introspect_body(f: &Fixture, evidence: &str) -> Value {
    json!({
        "audience": gateway_auth::AUDIENCE,
        "household_id": f.hid,
        "gateway_id": f.gateway_id,
        "kind": "proxy",
        "command": gateway_auth::COMMAND_INTROSPECT_PROXY,
        "evidence": evidence,
    })
}

async fn sync(f: &Fixture) -> (u16, Value) {
    f.admin
        .worker_paced(
            "/worker/network/proxy/credentials/sync",
            &f.worker_bearer,
            sync_body(f),
        )
        .await
}

fn sync_has(body: &Value, credential_id: Uuid) -> bool {
    body["credentials"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .any(|row| row["id"] == json!(credential_id.to_string()))
        })
        .unwrap_or(false)
}

async fn introspect(f: &Fixture, evidence: &str) -> (u16, Value) {
    f.admin
        .worker_paced(
            "/worker/network/proxy/evidence/introspect",
            &f.worker_bearer,
            introspect_body(f, evidence),
        )
        .await
}

/// A denied receipt must stay unconsumed but permanently invalid: the pinned
/// origin can never be substituted by a later login.
async fn assert_denied_unconsumed(f: &Fixture, evidence: &str) {
    let (status, _) = introspect(f, evidence).await;
    assert_eq!(status, 403, "a stale origin must deny introspection");
    let digest = proxy_auth::hash_bytes(evidence.as_bytes());
    let consumed: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT consumed_at FROM network_proxy_session_evidence \
         WHERE household_id = $1 AND digest = $2",
    )
    .bind(f.hid)
    .bind(digest)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert!(
        consumed.is_none(),
        "a denied receipt must remain unconsumed"
    );
}

async fn available(f: &Fixture) -> bool {
    let (status, body) = f
        .admin
        .get(&format!("/api/network/households/{}/proxy/access", f.hid))
        .await;
    assert_eq!(status, 200, "the access view must be readable by the admin");
    body["enrollment"]["available"].as_bool().unwrap_or(false)
}

async fn origin_expiries(f: &Fixture) -> (DateTime<Utc>, DateTime<Utc>) {
    let session_expiry: DateTime<Utc> =
        sqlx::query_scalar("SELECT expires_at FROM network_verified_sessions WHERE id = $1")
            .bind(f.origin_session_id)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    let dashboard_expiry: DateTime<Utc> =
        sqlx::query_scalar("SELECT expires_at FROM dashboard_sessions WHERE id = $1")
            .bind(f.origin_dashboard_id)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    (session_expiry, dashboard_expiry)
}

// ─── Tests ───────────────────────────────────────────────────────────────────

#[sqlx::test]
async fn forged_oidc_label_with_local_unknown_or_null_source_denies_every_path(pool: PgPool) {
    let f = setup(&pool).await;

    // These rows were all issued while the origin was trusted, so a real
    // receipt exists. Only the authoritative SOURCE is forged afterwards.
    let (credential_id, _, _) = issue_credential(&f, None, 8).await;
    let evidence = issue_evidence(&f, credential_id, "proxy_connect").await;

    enum Forged {
        Local,
        Unknown,
        Null,
    }

    for variant in [Forged::Local, Forged::Unknown, Forged::Null] {
        let source = match variant {
            Forged::Local => {
                let s = session_for(&f.pool, f.user_id, AuthMethod::Local, "forged-local").await;
                Some(s.id)
            }
            Forged::Unknown => {
                let s =
                    session_for(&f.pool, f.user_id, AuthMethod::Unknown, "forged-unknown").await;
                Some(s.id)
            }
            Forged::Null => None,
        };
        repoint_origin(&f, source).await;

        // No new credential may be issued against an untrusted origin.
        let (status, _) = credential_attempt(&f, None, 8).await;
        assert_denied(status);

        // No new evidence may be minted from it either.
        let (status, _) = evidence_attempt(&f.user, f.hid, credential_id, "proxy_connect").await;
        assert_denied(status);

        // The credential disappears from the scoped worker's admission cohort.
        let (status, body) = sync(&f).await;
        assert_eq!(status, 200, "sync itself must still work");
        assert!(
            !sync_has(&body, credential_id),
            "a forged source must never appear in the sync cohort"
        );

        // An already-issued receipt is denied and stays unconsumed.
        assert_denied_unconsumed(&f, &evidence).await;

        // The availability projection must not claim a trusted sign-in exists.
        assert!(
            !available(&f).await,
            "a forged source must not claim enrollment.available"
        );
    }
}

#[sqlx::test]
async fn trusted_oidc_origin_allows_full_flow_and_bounds_expiry_by_origin(pool: PgPool) {
    let f = setup(&pool).await;
    let (session_expiry, dashboard_expiry) = origin_expiries(&f).await;
    let origin_bound = session_expiry.min(dashboard_expiry);

    let (credential_id, _secret, credential_expiry) = issue_credential(&f, None, 8).await;
    assert!(
        credential_expiry <= origin_bound + ChronoDuration::seconds(1),
        "credential expiry must not outlive its OIDC origin"
    );

    let (evidence, evidence_expiry) = issue_evidence_from(
        &f.user,
        f.hid,
        credential_id,
        proxy_auth::COMMAND_PROXY_CONNECT,
    )
    .await;
    assert!(
        evidence_expiry <= credential_expiry + ChronoDuration::seconds(1)
            && evidence_expiry <= origin_bound + ChronoDuration::seconds(1),
        "receipt expiry must not outlive its credential or OIDC origin"
    );
    let parsed: Value = serde_json::from_str(&evidence).unwrap();
    assert_eq!(parsed["schema"], json!(1));
    assert_eq!(parsed["verified_person"], json!(f.person_id.to_string()));
    assert_eq!(parsed["device_id"], json!(f.device_id.to_string()));
    assert_eq!(parsed["audience"], json!(proxy_auth::EVIDENCE_AUDIENCE));
    assert_eq!(parsed["command"], json!(proxy_auth::COMMAND_PROXY_CONNECT));

    let (status, body) = sync(&f).await;
    assert_eq!(status, 200, "sync must succeed");
    assert!(sync_has(&body, credential_id));
    assert!(
        !body.to_string().contains(evidence.as_str()),
        "raw evidence must never be listed"
    );

    let (status, body) = introspect(&f, &evidence).await;
    assert_eq!(status, 200, "trusted evidence must introspect");
    assert_eq!(body["valid"], json!(true));
    assert_eq!(body["credential_id"], json!(credential_id.to_string()));
    assert_eq!(body["person_id"], json!(f.person_id.to_string()));
    assert_eq!(
        introspect(&f, &evidence).await.0,
        403,
        "receipt is single use"
    );

    assert!(
        available(&f).await,
        "a trusted OIDC origin must be discoverable"
    );
}

#[sqlx::test]
async fn expired_origin_and_deleted_dashboard_session_stop_issuance_and_sync(pool: PgPool) {
    let f = setup(&pool).await;
    let (credential_id, _, _) = issue_credential(&f, None, 8).await;
    let evidence = issue_evidence(&f, credential_id, "proxy_connect").await;

    // Source expiry. Move both timestamps together so the schema's
    // expires_at > verified_at check keeps holding while the row is stale.
    sqlx::query(
        "UPDATE network_verified_sessions \
         SET verified_at = NOW() - INTERVAL '2 hours', expires_at = NOW() - INTERVAL '1 hour' \
         WHERE id = $1",
    )
    .bind(f.origin_session_id)
    .execute(&f.pool)
    .await
    .unwrap();

    assert_denied(credential_attempt(&f, None, 8).await.0);
    assert_denied(
        evidence_attempt(&f.user, f.hid, credential_id, "proxy_connect")
            .await
            .0,
    );
    let (status, body) = sync(&f).await;
    assert_eq!(status, 200);
    assert!(!sync_has(&body, credential_id));
    assert_denied_unconsumed(&f, &evidence).await;
    assert!(!available(&f).await);

    // Logout/delete of the exact source dashboard session. The FK must set the
    // verified session's dashboard_session_id to NULL; no later row revives it.
    sqlx::query(
        "UPDATE network_verified_sessions \
         SET verified_at = NOW(), expires_at = NOW() + INTERVAL '1 hour' \
         WHERE id = $1",
    )
    .bind(f.origin_session_id)
    .execute(&f.pool)
    .await
    .unwrap();
    sqlx::query("DELETE FROM dashboard_sessions WHERE id = $1")
        .bind(f.origin_dashboard_id)
        .execute(&f.pool)
        .await
        .unwrap();
    let pinned: Option<i64> = sqlx::query_scalar(
        "SELECT dashboard_session_id FROM network_verified_sessions WHERE id = $1",
    )
    .bind(f.origin_session_id)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert!(
        pinned.is_none(),
        "deleting the source must null the origin id"
    );

    assert_denied(credential_attempt(&f, None, 8).await.0);
    // The user's cookie is now unauthenticated; 401 is still a hard denial.
    assert_denied(
        evidence_attempt(&f.user, f.hid, credential_id, "proxy_connect")
            .await
            .0,
    );
    let (status, body) = sync(&f).await;
    assert_eq!(status, 200);
    assert!(!sync_has(&body, credential_id));
    assert_denied_unconsumed(&f, &evidence).await;
    assert!(!available(&f).await);
}

#[sqlx::test]
async fn later_oidc_login_does_not_revive_pinned_credential_or_evidence(pool: PgPool) {
    let f = setup(&pool).await;
    let (credential_id, _, _) = issue_credential(&f, None, 8).await;
    let evidence = issue_evidence(&f, credential_id, "proxy_connect").await;

    // Sign out of the exact source dashboard session.
    sqlx::query("DELETE FROM dashboard_sessions WHERE id = $1")
        .bind(f.origin_dashboard_id)
        .execute(&f.pool)
        .await
        .unwrap();
    assert_denied_unconsumed(&f, &evidence).await;

    // A genuinely new OIDC login for the SAME user, with a different cookie and
    // dashboard_session_id. End the old verified session so the real consume
    // route can create a fresh one under the one-live-session policy.
    let second = session_for(&f.pool, f.user_id, AuthMethod::Oidc, "user-second").await;
    let user2 = second.http(&f.admin.base);
    sqlx::query(
        "UPDATE network_verified_sessions \
         SET ended_at = NOW(), end_reason = 'superseded' WHERE id = $1",
    )
    .bind(f.origin_session_id)
    .execute(&f.pool)
    .await
    .unwrap();
    consume_setup_grant(&user2, f.hid, f.device_id).await;
    let new_verified = latest_verified(&f.pool, f.hid, f.person_id, f.device_id).await;
    assert_ne!(new_verified, f.origin_session_id);
    assert_pinned_origin(
        &f.pool,
        f.hid,
        f.user_id,
        f.device_id,
        new_verified,
        second.id,
    )
    .await;

    // The old credential is pinned to the OLD origin: the new login cannot
    // borrow it, and the old receipt stays denied and unconsumed.
    assert_denied(
        evidence_attempt(&user2, f.hid, credential_id, "proxy_connect")
            .await
            .0,
    );
    assert_denied_unconsumed(&f, &evidence).await;

    // Explicit reissue is the recovery path and it works with the new cookie.
    let (fresh_id, _, _) = issue_credential(&f, Some(f.device_id), 8).await;
    let fresh = issue_evidence_from(&user2, f.hid, fresh_id, "proxy_connect")
        .await
        .0;
    let (status, body) = introspect(&f, &fresh).await;
    assert_eq!(status, 200, "fresh evidence must work after reissue");
    assert_eq!(body["valid"], json!(true));
}

#[sqlx::test]
async fn different_dashboard_session_cannot_borrow_original_origin(pool: PgPool) {
    let f = setup(&pool).await;
    let (credential_id, _, _) = issue_credential(&f, None, 8).await;

    // Same dashboard USER, same binding, same person, but a DIFFERENT live OIDC
    // dashboard session id. It must not inherit the original credential's
    // pinned origin.
    let second = session_for(&f.pool, f.user_id, AuthMethod::Oidc, "user-borrow").await;
    let user2 = second.http(&f.admin.base);
    assert_denied(
        evidence_attempt(&user2, f.hid, credential_id, "proxy_connect")
            .await
            .0,
    );

    // The original matching cookie still succeeds and its receipt introspects.
    let evidence = issue_evidence(&f, credential_id, "proxy_connect").await;
    let (status, body) = introspect(&f, &evidence).await;
    assert_eq!(status, 200, "the original cookie must succeed");
    assert_eq!(body["valid"], json!(true));
    assert_eq!(body["credential_id"], json!(credential_id.to_string()));
}

#[sqlx::test]
async fn trusted_origin_preserves_household_person_and_device_guards(pool: PgPool) {
    let f = setup(&pool).await;
    let path = format!("/api/network/households/{}/proxy/credentials", f.hid);

    let (status, _) = f
        .admin
        .post(
            &path,
            json!({
                "person_id": Uuid::new_v4(),
                "device_id": null,
                "label": "x",
                "expires_in_hours": 8,
            }),
        )
        .await;
    assert_eq!(status, 404, "an unknown person must not be issued");

    let foreign_device: Uuid = sqlx::query_scalar(
        "INSERT INTO network_devices (household_id, canonical_key, label, device_type) \
         VALUES ($1, $2, 'Foreign', 'computer') RETURNING id",
    )
    .bind(f.other_hid)
    .bind(format!("foreign-{}", Uuid::new_v4()))
    .fetch_one(&f.pool)
    .await
    .unwrap();
    let (status, _) = f
        .admin
        .post(
            &path,
            json!({
                "person_id": f.person_id,
                "device_id": foreign_device,
                "label": "x",
                "expires_in_hours": 8,
            }),
        )
        .await;
    assert_eq!(status, 404, "a cross-household device must not be issued");

    let (credential_id, _, _) = issue_credential(&f, None, 8).await;

    // A shared device cannot carry person-scoped evidence, even from a trusted
    // origin. Flip it, assert, then restore it for the next assertion.
    sqlx::query("UPDATE network_devices SET shared = true WHERE id = $1")
        .bind(f.device_id)
        .execute(&f.pool)
        .await
        .unwrap();
    assert_denied(credential_attempt(&f, Some(f.device_id), 8).await.0);
    assert_denied(
        evidence_attempt(&f.user, f.hid, credential_id, "proxy_connect")
            .await
            .0,
    );
    sqlx::query("UPDATE network_devices SET shared = false WHERE id = $1")
        .bind(f.device_id)
        .execute(&f.pool)
        .await
        .unwrap();

    // The admin has network_admin but not network_enroll; the explicit enroll
    // grant is still the only authority for person-bearing evidence.
    assert_denied(
        evidence_attempt(&f.admin, f.hid, credential_id, "proxy_connect")
            .await
            .0,
    );
}

#[sqlx::test]
async fn trusted_origin_preserves_binding_assignment_and_enrollment_guards(pool: PgPool) {
    let f = setup(&pool).await;
    let (credential_id, _, _) = issue_credential(&f, None, 8).await;
    let evidence = issue_evidence(&f, credential_id, "proxy_connect").await;

    // Inactive assignment denies issuance and leaves the old receipt denied.
    sqlx::query(
        "UPDATE network_assignments SET active = false \
         WHERE household_id = $1 AND person_id = $2 AND device_id = $3",
    )
    .bind(f.hid)
    .bind(f.person_id)
    .bind(f.device_id)
    .execute(&f.pool)
    .await
    .unwrap();
    assert_denied(credential_attempt(&f, Some(f.device_id), 8).await.0);
    assert_denied_unconsumed(&f, &evidence).await;
    sqlx::query(
        "UPDATE network_assignments SET active = true \
         WHERE household_id = $1 AND person_id = $2 AND device_id = $3",
    )
    .bind(f.hid)
    .bind(f.person_id)
    .bind(f.device_id)
    .execute(&f.pool)
    .await
    .unwrap();

    // Ended enrollment denies new evidence and keeps the old receipt denied.
    let enrollment_id: Uuid = sqlx::query_scalar(
        "SELECT device_enrollment_id FROM network_proxy_credentials \
         WHERE household_id = $1 AND id = $2",
    )
    .bind(f.hid)
    .bind(credential_id)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE network_device_enrollments \
         SET status = 'ended', ended_at = NOW() WHERE id = $1",
    )
    .bind(enrollment_id)
    .execute(&f.pool)
    .await
    .unwrap();
    assert_denied(
        evidence_attempt(&f.user, f.hid, credential_id, "proxy_connect")
            .await
            .0,
    );
    assert_denied_unconsumed(&f, &evidence).await;

    // Revoking the binding also ends the pinned origin and must not revive the
    // receipt through the same user/person/device/generation remaining visible.
    sqlx::query("DELETE FROM network_principal_bindings WHERE id = $1")
        .bind(f.binding_id)
        .execute(&f.pool)
        .await
        .unwrap();
    assert_denied(
        evidence_attempt(&f.user, f.hid, credential_id, "proxy_connect")
            .await
            .0,
    );
    assert_denied_unconsumed(&f, &evidence).await;
}

/// Real worker HTTP sync locks both origins while real user-wide revocation
/// competes for the same rows. The fixture blocker exposes the lock ordering;
/// neither authority decision is mocked.
#[sqlx::test]
async fn bulk_logout_and_two_origin_worker_sync_serialize_without_reviving_authority(pool: PgPool) {
    let f = setup(&pool).await;
    let (first_id, _, _) = issue_credential(&f, Some(f.device_id), 8).await;
    let second_cookie = session_for(&pool, f.user_id, AuthMethod::Oidc, "second-device").await;
    assert!(second_cookie.id > f.origin_dashboard_id);
    let second_user = second_cookie.http(&f.user.base);
    let (status, body) = second_user
        .post(
            &format!("/api/network/households/{}/enroll/devices", f.hid),
            json!({"label":"Second laptop","device_type":"computer"}),
        )
        .await;
    assert_eq!(status, 200);
    let second_device = Uuid::parse_str(body["device_id"].as_str().unwrap()).unwrap();
    assert_eq!(f.admin.post(
        &format!("/api/network/households/{}/assignments", f.hid),
        json!({"person_id":f.person_id,"device_id":second_device,"role":"member","active":true}),
    ).await.0, 200);
    consume_setup_grant(&second_user, f.hid, second_device).await;
    let second_session = latest_verified(&pool, f.hid, f.person_id, second_device).await;
    assert_pinned_origin(
        &pool,
        f.hid,
        f.user_id,
        second_device,
        second_session,
        second_cookie.id,
    )
    .await;
    let (second_id, _, _) = issue_credential(&f, Some(second_device), 8).await;

    let mut blocker = pool.begin().await.unwrap();
    let blocker_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
    sqlx::query("SELECT id FROM dashboard_sessions WHERE id = $1 FOR UPDATE")
        .bind(second_cookie.id)
        .execute(&mut *blocker)
        .await
        .unwrap();

    let ((sync_status, sync_body), removed) = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::join!(sync(&f), async {
            // A real worker transaction has locked origin 1 and now waits on
            // the fixture's origin 2 lock. Observe actual PG wait state.
            let worker_pid = tokio::time::timeout(Duration::from_secs(4), async {
                loop {
                    let waiter = sqlx::query_scalar::<_, i32>(
                        "SELECT pid FROM pg_stat_activity WHERE datname = current_database() AND $1 = ANY(pg_blocking_pids(pid)) AND query LIKE '%FOR SHARE%' LIMIT 1",
                    ).bind(blocker_pid).fetch_optional(&pool).await.unwrap();
                    if let Some(pid) = waiter { break pid; }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.unwrap();
            let revoke_pool = pool.clone();
            let user_id = f.user_id;
            struct RevokeGuard(tokio::task::JoinHandle<u64>);
            impl Drop for RevokeGuard {
                fn drop(&mut self) { self.0.abort(); }
            }
            let mut revoke = RevokeGuard(tokio::spawn(async move {
                crate::auth::users::db::sessions::dashboard_sessions_delete_for_user(&revoke_pool, user_id).await.unwrap()
            }));
            tokio::time::timeout(Duration::from_secs(4), async {
                loop {
                    let waiting = sqlx::query_scalar::<_, bool>(
                        "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname = current_database() AND $1 = ANY(pg_blocking_pids(pid)) AND query LIKE '%ORDER BY id FOR UPDATE%')",
                    ).bind(worker_pid).fetch_one(&pool).await.unwrap();
                    if waiting { break; }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.unwrap();
            blocker.commit().await.unwrap();
            (&mut revoke.0).await.unwrap()
        })
    }).await.unwrap();
    assert_eq!(sync_status, 200);
    assert!(sync_has(&sync_body, first_id));
    assert!(sync_has(&sync_body, second_id));
    assert!(removed >= 2);
    let (status, after) = sync(&f).await;
    assert_eq!(status, 200);
    assert!(!sync_has(&after, first_id));
    assert!(!sync_has(&after, second_id));
    assert!(!available(&f).await);
    let replacement = session_for(&pool, f.user_id, AuthMethod::Oidc, "after-bulk-logout").await;
    assert!(replacement.id > second_cookie.id);
    let (status, after_new_login) = sync(&f).await;
    assert_eq!(status, 200);
    assert!(!sync_has(&after_new_login, first_id));
    assert!(!sync_has(&after_new_login, second_id));
}

async fn expiry_during_downstream_lock_wait(pool: PgPool, mint_evidence: bool) {
    let f = setup(&pool).await;
    let credential_id = if mint_evidence {
        Some(issue_credential(&f, Some(f.device_id), 8).await.0)
    } else {
        None
    };
    // Keep dashboard provenance immutable; shortening expiry is permitted.
    sqlx::query("UPDATE dashboard_sessions SET expires_at = clock_timestamp() + INTERVAL '2 seconds' WHERE id = $1")
        .bind(f.origin_dashboard_id).execute(&pool).await.unwrap();
    let mut blocker = pool.begin().await.unwrap();
    let blocker_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
    sqlx::query("SELECT id FROM network_principal_bindings WHERE id = $1 FOR UPDATE")
        .bind(f.binding_id)
        .execute(&mut *blocker)
        .await
        .unwrap();
    let ((status, _), ()) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(async {
            match credential_id {
                Some(id) => evidence_attempt(&f.user, f.hid, id, "proxy_connect").await,
                None => credential_attempt(&f, Some(f.device_id), 8).await,
            }
        }, async {
            tokio::time::timeout(Duration::from_secs(4), async {
                loop {
                    let waiting = sqlx::query_scalar::<_, bool>(
                        "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname = current_database() AND $1 = ANY(pg_blocking_pids(pid)) AND query LIKE '%network_principal_bindings%' AND query LIKE '%FOR UPDATE%')",
                    ).bind(blocker_pid).fetch_one(&pool).await.unwrap();
                    if waiting { break; }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                loop {
                    let expired = sqlx::query_scalar::<_, bool>(
                        "SELECT expires_at <= clock_timestamp() FROM dashboard_sessions WHERE id = $1",
                    ).bind(f.origin_dashboard_id).fetch_one(&pool).await.unwrap();
                    if expired { break; }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.unwrap();
            blocker.commit().await.unwrap();
        })
    }).await.unwrap();
    assert_denied(status);
    let credentials: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_proxy_credentials WHERE household_id = $1",
    )
    .bind(f.hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(credentials, i64::from(mint_evidence));
    let receipts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_proxy_session_evidence WHERE household_id = $1",
    )
    .bind(f.hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(receipts, 0);
}

#[sqlx::test]
async fn credential_issuance_denies_origin_expired_during_binding_lock_wait(pool: PgPool) {
    expiry_during_downstream_lock_wait(pool, false).await;
}

#[sqlx::test]
async fn evidence_issuance_denies_origin_expired_during_binding_lock_wait(pool: PgPool) {
    expiry_during_downstream_lock_wait(pool, true).await;
}

#[sqlx::test]
async fn omitted_device_skips_newer_expired_origin_and_selects_live_older_device(pool: PgPool) {
    let f = setup(&pool).await;
    let newer = session_for(&pool, f.user_id, AuthMethod::Oidc, "newer-device-origin").await;
    let newer_user = newer.http(&f.admin.base);
    let (status, body) = newer_user
        .post(
            &format!("/api/network/households/{}/enroll/devices", f.hid),
            json!({"label":"Second device", "device_type":"computer"}),
        )
        .await;
    assert_eq!(status, 200);
    let device_id = Uuid::parse_str(body["device_id"].as_str().unwrap()).unwrap();
    assert_eq!(f.admin.post(
        &format!("/api/network/households/{}/assignments", f.hid),
        json!({"person_id": f.person_id, "device_id": device_id, "role":"member", "active":true}),
    ).await.0, 200);
    consume_setup_grant(&newer_user, f.hid, device_id).await;
    let newer_verified = latest_verified(&pool, f.hid, f.person_id, device_id).await;
    assert_pinned_origin(&pool, f.hid, f.user_id, device_id, newer_verified, newer.id).await;
    let newest: Uuid = sqlx::query_scalar(
        "SELECT id FROM network_verified_sessions WHERE household_id=$1 AND person_id=$2 ORDER BY verified_at DESC,id DESC LIMIT 1",
    ).bind(f.hid).bind(f.person_id).fetch_one(&pool).await.unwrap();
    assert_eq!(newest, newer_verified);
    sqlx::query("UPDATE dashboard_sessions SET expires_at=clock_timestamp()-INTERVAL '1 second' WHERE id=$1")
        .bind(newer.id).execute(&pool).await.unwrap();
    let (credential_id, _, _) = issue_credential(&f, None, 1).await;
    let selected: (Uuid, Option<Uuid>) = sqlx::query_as(
        "SELECT device_id,origin_session_id FROM network_proxy_credentials WHERE id=$1",
    )
    .bind(credential_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(selected, (f.device_id, Some(f.origin_session_id)));
}
