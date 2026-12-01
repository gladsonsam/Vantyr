//! Real-PostgreSQL, real-HTTP tests for proxy sign-in management.
//!
//! Each test gets a fresh migrated database, the real router behind the
//! session-cookie + CSRF middleware, the top-level cookie-free worker router and
//! real users, OIDC-backed sessions and scoped proxy-worker credentials. No
//! mocked extractors, no mocked authority and no DTO-only claims.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::middleware::from_fn_with_state;
use axum::Router;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::gateway_auth;
use super::proxy_auth;

/// Accepted DNS installations already have migrations 0084-0086 and may hold
/// event-scoped credentials before the previously unshipped proxy migrations.
/// Applying the missing lower version must preserve those rows and scopes.
#[sqlx::test(migrations = false)]
async fn proxy_upgrade_preserves_existing_dns_event_credentials(pool: PgPool) {
    let all = sqlx::migrate!("./migrations");
    let before = sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(
            all.iter()
                .filter(|migration| migration.version <= 86 && migration.version != 83)
                .cloned()
                .collect(),
        ),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    before.run(&pool).await.unwrap();
    let household: Uuid = sqlx::query_scalar(
        "INSERT INTO network_households (name) VALUES ('proxy upgrade') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let gateway: Uuid = sqlx::query_scalar(
        "INSERT INTO network_gateways (household_id, kind, label) VALUES ($1, 'dns', 'existing DNS') RETURNING id",
    )
    .bind(household)
    .fetch_one(&pool)
    .await
    .unwrap();
    let credential: Uuid = sqlx::query_scalar(
        "INSERT INTO network_gateway_credentials (household_id, gateway_id, kind, audience, allowed_commands, secret_hash, expires_at) VALUES ($1, $2, 'dns', 'vantyr-gateway-worker', ARRAY['report_dns_events']::text[], $3, NOW() + INTERVAL '1 hour') RETURNING id",
    )
    .bind(household)
    .bind(gateway)
    .bind("a".repeat(64))
    .fetch_one(&pool)
    .await
    .unwrap();
    let original: Value =
        sqlx::query_scalar("SELECT to_jsonb(c) FROM network_gateway_credentials c WHERE id = $1")
            .bind(credential)
            .fetch_one(&pool)
            .await
            .unwrap();

    all.run(&pool).await.unwrap();
    let recovered: Value =
        sqlx::query_scalar("SELECT to_jsonb(c) FROM network_gateway_credentials c WHERE id = $1")
            .bind(credential)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(recovered, original, "upgrade must not rewrite credentials");
    assert_eq!(recovered["allowed_commands"], json!(["report_dns_events"]));
    assert!(gateway_auth::GATEWAY_COMMAND_ALLOWLIST.contains(&"report_dns_events"));
    assert!(gateway_auth::GATEWAY_COMMAND_ALLOWLIST.contains(&"introspect_proxy"));

    let proxy_gateway: Uuid = sqlx::query_scalar(
        "INSERT INTO network_gateways (household_id, kind, label) VALUES ($1, 'proxy', 'new proxy') RETURNING id",
    )
    .bind(household)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO network_gateway_credentials (household_id, gateway_id, kind, audience, allowed_commands, secret_hash, expires_at) VALUES ($1, $2, 'proxy', 'vantyr-gateway-worker', ARRAY['introspect_proxy']::text[], $3, NOW() + INTERVAL '1 hour')",
    )
    .bind(household)
    .bind(proxy_gateway)
    .bind("b".repeat(64))
    .execute(&pool)
    .await
    .unwrap();
}

// ─── Harness ─────────────────────────────────────────────────────────────────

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

async fn session_for(pool: &PgPool, user_id: Uuid, label: &str) -> (String, String) {
    let token = format!("proxy-tok-{label}-{}", Uuid::new_v4());
    let csrf = format!("proxy-csrf-{label}");
    let hash = crate::auth::secrets::sha256_hex_bytes(token.as_bytes());
    crate::auth::users::db::sessions::dashboard_session_create(
        pool,
        &hash,
        user_id,
        Utc::now() + ChronoDuration::hours(1),
        None,
        &csrf,
    )
    .await
    .unwrap();
    (token, csrf)
}

/// Trusted downstream-origin fixture, not a production OIDC callback proof.
/// Administrative sessions above remain ordinary local logins.
async fn oidc_session_for(pool: &PgPool, user_id: Uuid) -> (String, String) {
    let token = format!("proxy-oidc-tok-{}", Uuid::new_v4());
    let csrf = format!("proxy-oidc-csrf-{}", Uuid::new_v4());
    let hash = crate::auth::secrets::sha256_hex_bytes(token.as_bytes());
    crate::auth::users::db::sessions::dashboard_oidc_session_create(
        pool,
        &hash,
        user_id,
        Utc::now() + ChronoDuration::hours(1),
        None,
        &csrf,
        "https://proxy-fixture-idp.example.test",
        "proxy-fixture-user",
    )
    .await
    .unwrap();
    (token, csrf)
}

async fn spawn_router(pool: PgPool) -> (String, JoinHandle<()>) {
    spawn_router_with_tls_terminator(pool, false).await
}

async fn spawn_router_with_tls_terminator(pool: PgPool, trusted: bool) -> (String, JoinHandle<()>) {
    let mut state = crate::test_support::app_state(pool);
    if trusted {
        // This fixture simulates a trusted HTTPS terminator. It is HTTP
        // authority evidence, not a claim of TLS on the fixture's wire.
        Arc::get_mut(&mut state).unwrap().settings.trusted_proxies =
            Arc::new(crate::http::trusted_proxy::TrustedProxies::parse_list("127.0.0.1/32").0);
    }
    let api = Router::new()
        .merge(super::routes())
        .merge(crate::platform::routes());
    let app = Router::new()
        .nest("/api", api)
        .route_layer(from_fn_with_state(state.clone(), crate::auth::require_auth))
        .merge(super::proxy_worker_routes())
        .merge(super::device_routes())
        .with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    (format!("http://127.0.0.1:{}", addr.port()), handle)
}

#[derive(Clone)]
struct Http {
    base: String,
    client: reqwest::Client,
    token: String,
    csrf: String,
}

impl Http {
    fn new(base: &str, token: String, csrf: String) -> Self {
        Self {
            base: base.to_string(),
            client: reqwest::Client::new(),
            token,
            csrf,
        }
    }

    fn builder(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.client
            .request(method, format!("{}{}", self.base, path))
            .header("cookie", format!("session={}", self.token))
            .header("x-csrf-token", self.csrf.clone())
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

    async fn delete(&self, path: &str) -> (u16, Value) {
        Self::send(self.builder(reqwest::Method::DELETE, path)).await
    }

    async fn post_without_csrf(&self, path: &str, body: Value) -> (u16, Value) {
        Self::send(
            self.client
                .post(format!("{}{}", self.base, path))
                .header("cookie", format!("session={}", self.token))
                .header("content-type", "application/json")
                .json(&body),
        )
        .await
    }

    async fn worker(&self, path: &str, bearer: Option<&str>, body: Value) -> (u16, Value) {
        let mut request = self
            .client
            .post(format!("{}{}", self.base, path))
            .header("content-type", "application/json")
            .json(&body)
            .timeout(Duration::from_secs(20));
        if let Some(bearer) = bearer {
            request = request.header("authorization", bearer);
        }
        Self::send(request).await
    }
}

struct Fixture {
    _handle: JoinHandle<()>,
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
    worker_bearer: String,
}

async fn setup(pool: &PgPool) -> Fixture {
    let (base, handle) = spawn_router(pool.clone()).await;
    let admin_id = insert_user(pool, "root", "admin").await;
    let (at, ac) = session_for(pool, admin_id, "admin").await;
    let admin = Http::new(&base, at, ac);
    let (status, body) = admin
        .post("/api/network/bootstrap", json!({ "name": "Home" }))
        .await;
    assert_eq!(status, 200, "bootstrap failed: {body}");
    let hid = Uuid::parse_str(body["household_id"].as_str().unwrap()).unwrap();
    let (status, body) = admin
        .post("/api/network/households", json!({ "name": "Other" }))
        .await;
    assert_eq!(status, 200, "second household failed: {body}");
    let other_hid = Uuid::parse_str(body["household_id"].as_str().unwrap()).unwrap();

    let user_id = insert_user(pool, "proxy-user", "viewer").await;
    let (ut, uc) = oidc_session_for(pool, user_id).await;
    let user = Http::new(&base, ut, uc);
    assert_eq!(
        admin
            .post(
                &format!("/api/network/households/{hid}/grants"),
                json!({ "user_id": user_id, "grant": "network_enroll" }),
            )
            .await
            .0,
        200
    );
    let (status, body) = admin
        .post(
            &format!("/api/network/households/{hid}/persons"),
            json!({ "display_name": "Teen" }),
        )
        .await;
    assert_eq!(status, 200, "person failed: {body}");
    let person_id = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
    let (status, body) = admin
        .post(
            &format!("/api/network/households/{hid}/bindings"),
            json!({ "person_id": person_id, "user_id": user_id }),
        )
        .await;
    assert_eq!(status, 200, "binding failed: {body}");
    let binding_id = Uuid::parse_str(body["binding_id"].as_str().unwrap()).unwrap();
    let (status, body) = user
        .post(
            &format!("/api/network/households/{hid}/enroll/devices"),
            json!({ "label": "Laptop", "device_type": "computer" }),
        )
        .await;
    assert_eq!(status, 200, "device register failed: {body}");
    let device_id = Uuid::parse_str(body["device_id"].as_str().unwrap()).unwrap();

    // Explicit, active person-to-device assignment. Authority is never inferred
    // from enrollment alone; the worker repeats this check independently.
    let (status, body) = admin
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
    assert_eq!(status, 200, "assignment failed: {body}");

    // Real OIDC-backed verified session (BYOD grant consume).
    let (status, body) = user
        .post(
            &format!("/api/network/households/{hid}/enroll/grants"),
            json!({
                "device_id": device_id,
                "purpose": "proxy_setup",
                "expires_in_secs": 600,
            }),
        )
        .await;
    assert_eq!(status, 200, "grant issue failed: {body}");
    let grant_id = body["grant_id"].as_str().unwrap().to_string();
    let grant_secret = body["secret"].as_str().unwrap().to_string();
    let (status, body) = user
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
    assert_eq!(status, 200, "grant consume failed: {body}");

    // Real proxy gateway + worker credential with the opt-in command.
    let (status, body) = admin
        .post(
            &format!("/api/network/households/{hid}/gateways"),
            json!({ "kind": "proxy", "label": "Proxy worker" }),
        )
        .await;
    assert_eq!(status, 200, "gateway failed: {body}");
    let gateway_id = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
    let (status, body) = admin
        .post(
            &format!("/api/network/households/{hid}/gateways/{gateway_id}/credentials"),
            json!({
                "expires_in_hours": 24,
                "commands": ["introspect_proxy"],
            }),
        )
        .await;
    assert_eq!(status, 200, "worker credential failed: {body}");
    let worker_bearer = body["token"].as_str().unwrap().to_string();

    Fixture {
        _handle: handle,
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
    }
}

fn issue_body(f: &Fixture, device: Option<Uuid>) -> Value {
    json!({
        "person_id": f.person_id,
        "device_id": device,
        "label": "  Teen laptop  ",
        "expires_in_hours": 8,
    })
}

async fn issue_credential(f: &Fixture, device: Option<Uuid>) -> (Uuid, String) {
    let (status, body) = f
        .admin
        .post(
            &format!("/api/network/households/{}/proxy/credentials", f.hid),
            issue_body(f, device),
        )
        .await;
    assert_eq!(status, 200, "credential issue failed: {body}");
    let id = Uuid::parse_str(body["credential"]["id"].as_str().unwrap()).unwrap();
    let secret = body["secret"].as_str().unwrap().to_string();
    (id, secret)
}

async fn issue_evidence(f: &Fixture, credential_id: Uuid, command: &str) -> String {
    let (status, body) = f
        .user
        .post(
            &format!("/api/network/households/{}/proxy/evidence", f.hid),
            json!({ "credential_id": credential_id, "command": command }),
        )
        .await;
    assert_eq!(status, 200, "evidence issue failed: {body}");
    body["evidence"].as_str().unwrap().to_string()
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

// ─── Authority helpers ───────────────────────────────────────────────────────

async fn live_session_id(f: &Fixture) -> Uuid {
    sqlx::query_scalar::<_, Uuid>(
        r"
        SELECT id FROM network_verified_sessions
        WHERE household_id = $1 AND person_id = $2 AND device_id = $3
          AND verification_method = 'oidc_session'
          AND ended_at IS NULL AND expires_at > NOW()
        ORDER BY verified_at DESC LIMIT 1
        ",
    )
    .bind(f.hid)
    .bind(f.person_id)
    .bind(f.device_id)
    .fetch_one(&f.pool)
    .await
    .unwrap()
}

async fn new_oidc_signin(f: &Fixture) {
    let (status, body) = f
        .user
        .post(
            &format!("/api/network/households/{}/enroll/grants", f.hid),
            json!({
                "device_id": f.device_id,
                "purpose": "proxy_setup",
                "expires_in_secs": 600,
            }),
        )
        .await;
    assert_eq!(status, 200, "grant issue failed: {body}");
    let grant_id = body["grant_id"].as_str().unwrap().to_string();
    let secret = body["secret"].as_str().unwrap().to_string();
    let (status, body) = f
        .user
        .post(
            &format!("/api/network/households/{}/enroll/grants/consume", f.hid),
            json!({
                "grant_id": grant_id,
                "secret": secret,
                "purpose": "proxy_setup",
                "device_id": f.device_id,
            }),
        )
        .await;
    assert_eq!(status, 200, "grant consume failed: {body}");
}

async fn introspect(f: &Fixture, evidence: &str) -> (u16, Value) {
    f.admin
        .worker(
            "/worker/network/proxy/evidence/introspect",
            Some(&f.worker_bearer),
            introspect_body(f, evidence),
        )
        .await
}

/// A denied receipt must stay unconsumed but permanently invalid: the pinned
/// origin can never be substituted by a later login.
async fn assert_denied_unconsumed(f: &Fixture, evidence: &str) {
    let (status, _) = introspect(f, evidence).await;
    assert_eq!(status, 403, "stale authority must deny introspection");
    let digest = proxy_auth::hash_bytes(evidence.as_bytes());
    let consumed: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT consumed_at FROM network_proxy_session_evidence WHERE household_id = $1 AND digest = $2",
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

async fn origin_refs(f: &Fixture) -> (Uuid, Uuid, Uuid) {
    sqlx::query_as::<_, (Uuid, Uuid, Uuid)>(
        r"
        SELECT origin_session_id, binding_id, device_enrollment_id
        FROM network_proxy_credentials
        WHERE household_id = $1 AND revoked_at IS NULL AND origin_session_id IS NOT NULL
        LIMIT 1
        ",
    )
    .bind(f.hid)
    .fetch_one(&f.pool)
    .await
    .unwrap()
}

/// Insert `count` historical credentials sharing the current origin ids. The
/// rows differ only in id/hash/expiry, so a cohort of expired rows cannot make
/// current admission fail. `live` selects future expiries for the cap test.
async fn insert_history_credentials(f: &Fixture, count: usize, live: bool) {
    let (origin_session_id, binding_id, enrollment_id) = origin_refs(f).await;
    let now = Utc::now();
    let scopes = vec![
        proxy_auth::COMMAND_PROXY_CONNECT.to_string(),
        proxy_auth::COMMAND_PROXY_HTTP.to_string(),
    ];
    for i in 0..count {
        let (created_at, expires_at) = if live {
            (
                now - ChronoDuration::hours(1),
                now + ChronoDuration::hours(8),
            )
        } else {
            (
                now - ChronoDuration::days(70),
                now - ChronoDuration::days(40),
            )
        };
        sqlx::query(
            r"
            INSERT INTO network_proxy_credentials
                (id, household_id, person_id, device_id, label, scopes, secret_hash,
                 binding_generation, household_kind, issued_by, created_at, expires_at,
                 origin_session_id, binding_id, device_enrollment_id)
            VALUES ($1, $2, $3, $4, 'history', $5, $6, 1, 'personal', $7, $8, $9, $10, $11, $12)
            ",
        )
        .bind(Uuid::new_v4())
        .bind(f.hid)
        .bind(f.person_id)
        .bind(f.device_id)
        .bind(&scopes)
        .bind(format!("{:064x}", i + 10_000))
        .bind(f.user_id)
        .bind(created_at)
        .bind(expires_at)
        .bind(origin_session_id)
        .bind(binding_id)
        .bind(enrollment_id)
        .execute(&f.pool)
        .await
        .unwrap();
    }
}

/// A retired receipt and a naturally expired proxy session (NULL ended_at),
/// both well past retention. Live replay state and live sessions must not be
/// caught by the same cut.
async fn insert_expired_evidence(f: &Fixture) -> String {
    let (origin_session_id, binding_id, enrollment_id) = origin_refs(f).await;
    let credential_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM network_proxy_credentials WHERE household_id = $1 AND revoked_at IS NULL LIMIT 1",
    )
    .bind(f.hid)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    let now = Utc::now();
    let sid = Uuid::new_v4();
    let digest = proxy_auth::hash_bytes(b"expired legacy receipt bytes");
    let issued_at = now - ChronoDuration::days(70);
    let expires_at = now - ChronoDuration::days(40);
    sqlx::query(
        r"
        INSERT INTO network_proxy_session_evidence
            (session_id, household_id, credential_id, device_id, person_id,
             binding_generation, household_kind, command, digest, nonce,
             issued_at, expires_at, origin_session_id, binding_id, device_enrollment_id)
        VALUES ($1, $2, $3, $4, $5, 1, 'personal', 'proxy_connect', $6, 'legacy-expired-nonce',
                $7, $8, $9, $10, $11)
        ",
    )
    .bind(sid)
    .bind(f.hid)
    .bind(credential_id)
    .bind(f.device_id)
    .bind(f.person_id)
    .bind(&digest)
    .bind(issued_at)
    .bind(expires_at)
    .bind(origin_session_id)
    .bind(binding_id)
    .bind(enrollment_id)
    .execute(&f.pool)
    .await
    .unwrap();
    sqlx::query(
        r"
        INSERT INTO network_proxy_sessions
            (id, household_id, credential_id, device_id, person_id,
             binding_generation, household_kind, started_at, expires_at)
        VALUES ($1, $2, $3, $4, $5, 1, 'personal', $6, $7)
        ",
    )
    .bind(sid)
    .bind(f.hid)
    .bind(credential_id)
    .bind(f.device_id)
    .bind(f.person_id)
    .bind(issued_at)
    .bind(expires_at)
    .execute(&f.pool)
    .await
    .unwrap();
    digest
}

// ─── Tests ───────────────────────────────────────────────────────────────────

#[sqlx::test]
async fn issue_list_revoke_need_admin_csrf_and_household_scope(pool: PgPool) {
    let f = setup(&pool).await;
    let path = format!("/api/network/households/{}/proxy/credentials", f.hid);

    // The enrolled user has network_enroll but not network_admin.
    assert_eq!(f.user.get(&path).await.0, 403);
    assert_eq!(
        f.admin
            .post_without_csrf(&path, issue_body(&f, None))
            .await
            .0,
        403
    );
    // A platform-admin role with no network grant in the other household is
    // still denied there; the grant is scoped per household, not by role.
    let other_admin_id = insert_user(&pool, "other-admin", "admin").await;
    let (ot, oc) = session_for(&pool, other_admin_id, "other-admin").await;
    let other_admin = Http::new(&f.admin.base, ot, oc);
    assert_eq!(
        other_admin
            .get(&format!(
                "/api/network/households/{}/proxy/credentials",
                f.other_hid
            ))
            .await
            .0,
        403
    );

    let (id, _secret) = issue_credential(&f, None).await;
    let (status, body) = f.admin.get(&path).await;
    assert_eq!(status, 200, "list failed: {body}");
    let rows = body["credentials"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], json!(id.to_string()));
    assert_eq!(rows[0]["personLabel"], json!("Teen"));
    assert_eq!(rows[0]["revoked"], json!(false));

    assert_eq!(
        f.admin
            .delete(&format!(
                "/api/network/households/{}/proxy/credentials/{id}",
                f.hid
            ))
            .await
            .0,
        200
    );
    let (_, body) = f.admin.get(&path).await;
    assert_eq!(body["credentials"][0]["revoked"], json!(true));
}

#[sqlx::test]
async fn secret_is_shown_once_and_never_listed_or_audited(pool: PgPool) {
    let f = setup(&pool).await;
    let (id, secret) = issue_credential(&f, Some(f.device_id)).await;
    assert!(secret.len() >= 32 && secret.len() <= 128);
    assert_ne!(secret, "secret");

    let (_, listed) = f
        .admin
        .get(&format!(
            "/api/network/households/{}/proxy/credentials",
            f.hid
        ))
        .await;
    assert!(
        !listed.to_string().contains(&secret),
        "secret leaked in listing"
    );
    let (_, access) = f
        .admin
        .get(&format!("/api/network/households/{}/proxy/access", f.hid))
        .await;
    assert!(
        !access.to_string().contains(&secret),
        "secret leaked in access view"
    );
    assert_eq!(access["enrollment"]["available"], json!(true));
    let (_, audits) = f
        .admin
        .get(&format!("/api/network/households/{}/audit", f.hid))
        .await;
    assert!(
        !audits.to_string().contains(&secret),
        "secret leaked in audit"
    );
    let _ = id;
}

#[sqlx::test]
async fn device_is_derived_from_oidc_session_when_omitted(pool: PgPool) {
    let f = setup(&pool).await;
    let (id, _) = issue_credential(&f, None).await;
    let (_, body) = f
        .admin
        .get(&format!(
            "/api/network/households/{}/proxy/credentials",
            f.hid
        ))
        .await;
    assert_eq!(
        body["credentials"][0]["deviceId"],
        json!(f.device_id.to_string())
    );
    assert_eq!(body["credentials"][0]["id"], json!(id.to_string()));
}

#[sqlx::test]
async fn unknown_person_cross_household_device_and_shared_device_are_rejected(pool: PgPool) {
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
    assert_eq!(status, 404, "unknown person must not be issued");
    let (status, _) = f
        .admin
        .post(
            &path,
            json!({
                "person_id": f.person_id,
                "device_id": Uuid::new_v4(),
                "label": "x",
                "expires_in_hours": 8,
            }),
        )
        .await;
    assert_eq!(status, 404, "unknown device must not be issued");
    let (status, _) = f
        .admin
        .post(
            &path,
            json!({
                "person_id": f.person_id,
                "device_id": null,
                "label": "x",
                "expires_in_hours": 0,
            }),
        )
        .await;
    assert_eq!(status, 400, "unbounded expiry must be rejected");
}

#[sqlx::test]
async fn evidence_needs_enroll_grant_matching_person_and_active_session(pool: PgPool) {
    let f = setup(&pool).await;
    let (id, _) = issue_credential(&f, None).await;

    // The admin has network_admin but not network_enroll, so cannot mint
    // person-bearing evidence for a session they did not authenticate.
    let (status, _) = f
        .admin
        .post(
            &format!("/api/network/households/{}/proxy/evidence", f.hid),
            json!({ "credential_id": id, "command": "proxy_connect" }),
        )
        .await;
    assert_eq!(status, 403);

    let evidence = issue_evidence(&f, id, "proxy_connect").await;
    let parsed: Value = serde_json::from_str(&evidence).unwrap();
    assert_eq!(parsed["schema"], json!(1));
    assert_eq!(parsed["verified_person"], json!(f.person_id.to_string()));
    assert_eq!(parsed["household_kind"], json!("personal"));
    assert_eq!(parsed["audience"], json!("vantyr-proxy-session"));
    assert_eq!(parsed["command"], json!("proxy_connect"));
    assert!(parsed["nonce"].as_str().unwrap().len() <= 64);
}

#[sqlx::test]
async fn worker_introspection_is_scoped_and_evidence_is_single_use(pool: PgPool) {
    let f = setup(&pool).await;
    let (id, _) = issue_credential(&f, None).await;
    let evidence = issue_evidence(&f, id, "proxy_connect").await;

    // Sync requires the scoped bearer.
    assert_eq!(
        f.admin
            .worker(
                "/worker/network/proxy/credentials/sync",
                None,
                sync_body(&f)
            )
            .await
            .0,
        401
    );
    let (status, body) = f
        .admin
        .worker(
            "/worker/network/proxy/credentials/sync",
            Some(&f.worker_bearer),
            sync_body(&f),
        )
        .await;
    assert_eq!(status, 200, "sync failed: {body}");
    let creds = body["credentials"].as_array().unwrap();
    assert_eq!(creds.len(), 1);
    assert_eq!(creds[0]["secret_hash"].as_str().unwrap().len(), 64);
    assert!(
        !body.to_string().contains(&evidence),
        "raw evidence must not be listed"
    );

    // Introspection with the same scoped bearer consumes the receipt once.
    let (status, body) = f
        .admin
        .worker(
            "/worker/network/proxy/evidence/introspect",
            Some(&f.worker_bearer),
            introspect_body(&f, &evidence),
        )
        .await;
    assert_eq!(status, 200, "introspect failed: {body}");
    assert_eq!(body["valid"], json!(true));
    assert_eq!(body["person_id"], json!(f.person_id.to_string()));
    let (status, _) = f
        .admin
        .worker(
            "/worker/network/proxy/evidence/introspect",
            Some(&f.worker_bearer),
            introspect_body(&f, &evidence),
        )
        .await;
    assert_eq!(status, 403, "a replayed receipt must be denied");

    // Wrong household and wrong kind cannot introspect.
    let mut wrong = sync_body(&f);
    wrong["household_id"] = json!(f.other_hid);
    let (status, _) = f
        .admin
        .worker(
            "/worker/network/proxy/credentials/sync",
            Some(&f.worker_bearer),
            wrong,
        )
        .await;
    assert_eq!(status, 401);
    let mut wrong_kind = sync_body(&f);
    wrong_kind["kind"] = json!("dns");
    let (status, _) = f
        .admin
        .worker(
            "/worker/network/proxy/credentials/sync",
            Some(&f.worker_bearer),
            wrong_kind,
        )
        .await;
    assert_eq!(status, 401);

    // Tampered evidence is denied without consuming the original.
    let mut tampered = evidence.clone();
    tampered.push(' ');
    let (status, _) = f
        .admin
        .worker(
            "/worker/network/proxy/evidence/introspect",
            Some(&f.worker_bearer),
            introspect_body(&f, &tampered),
        )
        .await;
    assert_eq!(status, 403);
}

#[sqlx::test]
async fn revoke_ends_sessions_and_invalidates_evidence_atomically(pool: PgPool) {
    let f = setup(&pool).await;
    let (id, _) = issue_credential(&f, None).await;
    let evidence = issue_evidence(&f, id, "proxy_http").await;

    let (_, sessions) = f
        .admin
        .get(&format!("/api/network/households/{}/proxy/sessions", f.hid))
        .await;
    assert_eq!(sessions["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(sessions["sessions"][0]["revoked"], json!(false));

    let (status, _) = f
        .admin
        .delete(&format!(
            "/api/network/households/{}/proxy/credentials/{id}",
            f.hid
        ))
        .await;
    assert_eq!(status, 200);

    let (_, sessions) = f
        .admin
        .get(&format!("/api/network/households/{}/proxy/sessions", f.hid))
        .await;
    assert_eq!(sessions["sessions"][0]["revoked"], json!(true));

    let (status, _) = f
        .admin
        .worker(
            "/worker/network/proxy/evidence/introspect",
            Some(&f.worker_bearer),
            introspect_body(&f, &evidence),
        )
        .await;
    assert_eq!(status, 403, "revocation invalidates unexpired evidence");
}

#[sqlx::test]
async fn revoke_all_by_person_id_uses_the_id_not_the_label(pool: PgPool) {
    let f = setup(&pool).await;
    let (a, _) = issue_credential(&f, None).await;
    let (b, _) = issue_credential(&f, Some(f.device_id)).await;
    let (status, body) = f
        .admin
        .post(
            &format!(
                "/api/network/households/{}/proxy/credentials/revoke-all",
                f.hid
            ),
            json!({ "person_id": f.person_id }),
        )
        .await;
    assert_eq!(status, 200, "revoke-all failed: {body}");
    assert_eq!(body["revoked"], json!(2));
    let (_, listed) = f
        .admin
        .get(&format!(
            "/api/network/households/{}/proxy/credentials",
            f.hid
        ))
        .await;
    for row in listed["credentials"].as_array().unwrap() {
        assert_eq!(row["revoked"], json!(true));
    }
    let _ = (a, b);
}

#[sqlx::test]
async fn session_end_invalidates_its_evidence(pool: PgPool) {
    let f = setup(&pool).await;
    let (id, _) = issue_credential(&f, None).await;
    let evidence = issue_evidence(&f, id, "proxy_connect").await;
    let (_, sessions) = f
        .admin
        .get(&format!("/api/network/households/{}/proxy/sessions", f.hid))
        .await;
    let sid = sessions["sessions"][0]["id"].as_str().unwrap();
    let (status, _) = f
        .admin
        .delete(&format!(
            "/api/network/households/{}/proxy/sessions/{sid}",
            f.hid
        ))
        .await;
    assert_eq!(status, 200);
    let (status, _) = f
        .admin
        .worker(
            "/worker/network/proxy/evidence/introspect",
            Some(&f.worker_bearer),
            introspect_body(&f, &evidence),
        )
        .await;
    assert_eq!(status, 403);
}

#[sqlx::test]
async fn default_heartbeat_worker_cannot_use_proxy_introspection(pool: PgPool) {
    let f = setup(&pool).await;
    // A second gateway credential with the historical heartbeat-only default.
    let (status, body) = f
        .admin
        .post(
            &format!(
                "/api/network/households/{}/gateways/{}/credentials",
                f.hid, f.gateway_id
            ),
            json!({ "expires_in_hours": 24 }),
        )
        .await;
    assert_eq!(status, 200, "credential failed: {body}");
    let heartbeat = body["token"].as_str().unwrap();
    let (status, _) = f
        .admin
        .worker(
            "/worker/network/proxy/credentials/sync",
            Some(heartbeat),
            sync_body(&f),
        )
        .await;
    assert_eq!(
        status, 401,
        "bootstrap default must not gain the new command"
    );

    // The pure mechanics still pin the secret shape and digest width.
    let secret = proxy_auth::new_secret();
    assert_eq!(proxy_auth::hash_secret(&secret).len(), 64);
}

// ─── Current-scope authority ─────────────────────────────────────────────────

#[sqlx::test]
async fn signed_out_origin_cannot_be_revived_by_a_later_signin(pool: PgPool) {
    let f = setup(&pool).await;
    let (id, _) = issue_credential(&f, None).await;
    let evidence = issue_evidence(&f, id, "proxy_connect").await;
    let sid = live_session_id(&f).await;

    // Real self sign-out ends the exact originating verified session.
    let (status, _) = f
        .user
        .delete(&format!(
            "/api/network/households/{}/enroll/sessions/{sid}",
            f.hid
        ))
        .await;
    assert_eq!(status, 200, "sign out failed");
    assert_denied_unconsumed(&f, &evidence).await;

    // A fresh sign-in on the same person and device (same generation) is a
    // DIFFERENT verified session id and must not revive the old receipt.
    new_oidc_signin(&f).await;
    assert_ne!(live_session_id(&f).await, sid);
    assert_denied_unconsumed(&f, &evidence).await;

    // The old credential is pinned to the ended origin and cannot mint new
    // evidence. Reissue is the explicit recovery path.
    let (status, _) = f
        .user
        .post(
            &format!("/api/network/households/{}/proxy/evidence", f.hid),
            json!({ "credential_id": id, "command": "proxy_connect" }),
        )
        .await;
    assert_eq!(status, 409, "an ended origin must not mint new evidence");

    let (new_id, _) = issue_credential(&f, None).await;
    let fresh = issue_evidence(&f, new_id, "proxy_connect").await;
    let (status, body) = introspect(&f, &fresh).await;
    assert_eq!(status, 200, "fresh evidence failed: {body}");
    assert_eq!(body["valid"], json!(true));
}

#[sqlx::test]
async fn binding_revoke_and_remap_preserve_audit_but_deny_old_receipt(pool: PgPool) {
    let f = setup(&pool).await;
    let (id, _) = issue_credential(&f, None).await;
    let evidence = issue_evidence(&f, id, "proxy_connect").await;

    let (status, _) = f
        .admin
        .delete(&format!(
            "/api/network/households/{}/bindings/{}",
            f.hid, f.binding_id
        ))
        .await;
    assert_eq!(
        status, 200,
        "revocation must succeed with pinned credential/evidence rows"
    );

    let credential_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_proxy_credentials WHERE household_id = $1 AND id = $2",
    )
    .bind(f.hid)
    .bind(id)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(credential_rows, 1, "audit rows must be preserved");
    let receipt_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_proxy_session_evidence WHERE household_id = $1 AND digest = $2",
    )
    .bind(f.hid)
    .bind(proxy_auth::hash_bytes(evidence.as_bytes()))
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(receipt_rows, 1, "receipt replay audit must be preserved");
    let generation: i64 = sqlx::query_scalar(
        "SELECT generation FROM network_principal_bindings WHERE household_id = $1 AND id = $2",
    )
    .bind(f.hid)
    .bind(f.binding_id)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert!(
        generation > 1,
        "revocation must bump the binding generation"
    );

    assert_denied_unconsumed(&f, &evidence).await;

    // An explicit new binding for the same user/person also succeeds while the
    // old rows remain; it does not reauthorise the old receipt.
    let (status, body) = f
        .admin
        .post(
            &format!("/api/network/households/{}/bindings", f.hid),
            json!({ "person_id": f.person_id, "user_id": f.user_id }),
        )
        .await;
    assert_eq!(status, 200, "remap failed: {body}");
    let remapped = Uuid::parse_str(body["binding_id"].as_str().unwrap()).unwrap();
    assert_eq!(
        remapped, f.binding_id,
        "upsert preserves the immutable binding id"
    );
    let remapped_generation: i64 = sqlx::query_scalar(
        "SELECT generation FROM network_principal_bindings WHERE household_id = $1 AND id = $2",
    )
    .bind(f.hid)
    .bind(remapped)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert!(
        remapped_generation > generation,
        "remap advances the generation"
    );
    assert_denied_unconsumed(&f, &evidence).await;
}

#[sqlx::test]
async fn expired_or_revoked_credential_denies_unconsumed_receipt(pool: PgPool) {
    let f = setup(&pool).await;
    let (id, _) = issue_credential(&f, None).await;
    let evidence = issue_evidence(&f, id, "proxy_connect").await;

    // Natural expiry with no revocation flag must deny on its own.
    sqlx::query(
        "UPDATE network_proxy_credentials SET created_at = $3 - interval '2 hours', expires_at = $3 WHERE household_id = $1 AND id = $2",
    )
    .bind(f.hid)
    .bind(id)
    .bind(Utc::now() - ChronoDuration::seconds(1))
    .execute(&f.pool)
    .await
    .unwrap();
    assert_denied_unconsumed(&f, &evidence).await;

    let (status, _) = f
        .admin
        .delete(&format!(
            "/api/network/households/{}/proxy/credentials/{id}",
            f.hid
        ))
        .await;
    assert_eq!(status, 200);
    assert_denied_unconsumed(&f, &evidence).await;
}

#[sqlx::test]
async fn assignment_removal_and_shared_device_flip_deny(pool: PgPool) {
    let f = setup(&pool).await;
    let (id, _) = issue_credential(&f, None).await;
    let evidence = issue_evidence(&f, id, "proxy_connect").await;

    sqlx::query(
        "UPDATE network_assignments SET active = false WHERE household_id = $1 AND person_id = $2 AND device_id = $3",
    )
    .bind(f.hid)
    .bind(f.person_id)
    .bind(f.device_id)
    .execute(&f.pool)
    .await
    .unwrap();
    assert_denied_unconsumed(&f, &evidence).await;
    let (status, _) = f
        .user
        .post(
            &format!("/api/network/households/{}/proxy/evidence", f.hid),
            json!({ "credential_id": id, "command": "proxy_connect" }),
        )
        .await;
    assert_eq!(status, 409, "issuance must also require a live assignment");

    sqlx::query(
        "UPDATE network_assignments SET active = true WHERE household_id = $1 AND person_id = $2 AND device_id = $3",
    )
    .bind(f.hid)
    .bind(f.person_id)
    .bind(f.device_id)
    .execute(&f.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE network_devices SET shared = true WHERE household_id = $1 AND id = $2")
        .bind(f.hid)
        .bind(f.device_id)
        .execute(&f.pool)
        .await
        .unwrap();
    assert_denied_unconsumed(&f, &evidence).await;
    let (status, _) = f
        .user
        .post(
            &format!("/api/network/households/{}/proxy/evidence", f.hid),
            json!({ "credential_id": id, "command": "proxy_connect" }),
        )
        .await;
    assert_eq!(
        status, 409,
        "shared-device flip must also block new evidence"
    );
}

#[sqlx::test]
async fn device_enrollment_end_denies_existing_and_new_evidence(pool: PgPool) {
    let f = setup(&pool).await;
    let (id, _) = issue_credential(&f, None).await;
    let evidence = issue_evidence(&f, id, "proxy_connect").await;

    let (status, _) = f
        .user
        .delete(&format!(
            "/api/network/households/{}/enroll/devices/{}",
            f.hid, f.device_id
        ))
        .await;
    assert_eq!(status, 200, "device end failed");
    assert_denied_unconsumed(&f, &evidence).await;
    let (status, _) = f
        .user
        .post(
            &format!("/api/network/households/{}/proxy/evidence", f.hid),
            json!({ "credential_id": id, "command": "proxy_connect" }),
        )
        .await;
    assert_eq!(status, 409, "an ended enrollment must not mint evidence");
}

#[sqlx::test]
async fn expired_credential_history_does_not_brick_current_sync(pool: PgPool) {
    let f = setup(&pool).await;
    let (id, _) = issue_credential(&f, None).await;
    insert_history_credentials(&f, 300, false).await;
    let total: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_proxy_credentials WHERE household_id = $1",
    )
    .bind(f.hid)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert!(
        total > 256,
        "historical cohort must exceed the worker import cap"
    );

    let (status, body) = f
        .admin
        .worker(
            "/worker/network/proxy/credentials/sync",
            Some(&f.worker_bearer),
            sync_body(&f),
        )
        .await;
    assert_eq!(status, 200, "sync failed: {body}");
    let creds = body["credentials"].as_array().unwrap();
    assert_eq!(creds.len(), 1, "only current admission rows are sent");
    assert_eq!(creds[0]["id"], json!(id.to_string()));

    let evidence = issue_evidence(&f, id, "proxy_connect").await;
    let (status, body) = introspect(&f, &evidence).await;
    assert_eq!(status, 200, "introspection failed: {body}");
}

#[sqlx::test]
async fn oversized_live_cohort_fails_whole_sync(pool: PgPool) {
    let f = setup(&pool).await;
    let (_id, _) = issue_credential(&f, None).await;
    // 256 history rows plus the fixture's live credential = 257 live rows.
    insert_history_credentials(&f, 256, true).await;
    let (status, _) = f
        .admin
        .worker(
            "/worker/network/proxy/credentials/sync",
            Some(&f.worker_bearer),
            sync_body(&f),
        )
        .await;
    assert_eq!(
        status, 503,
        "an oversized live cohort must fail the whole sync, not truncate authority"
    );
}

#[sqlx::test]
async fn retention_reclaims_expired_rows_but_keeps_live_replay_state(pool: PgPool) {
    let f = setup(&pool).await;
    let (id, _) = issue_credential(&f, None).await;
    let evidence = issue_evidence(&f, id, "proxy_connect").await;
    let expired_digest = insert_expired_evidence(&f).await;
    insert_history_credentials(&f, 2, false).await;

    let mut tx = pool.begin().await.unwrap();
    super::db::lock_household(&mut tx, f.hid).await.unwrap();
    super::proxy_db::prune_retired_on_conn(&mut tx, f.hid, Utc::now() - ChronoDuration::days(30))
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let stale: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_proxy_session_evidence WHERE household_id = $1 AND digest = $2",
    )
    .bind(f.hid)
    .bind(&expired_digest)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(stale, 0, "expired receipt replay state must be reclaimed");
    let live_consumed: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT consumed_at FROM network_proxy_session_evidence WHERE household_id = $1 AND digest = $2",
    )
    .bind(f.hid)
    .bind(proxy_auth::hash_bytes(evidence.as_bytes()))
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert!(
        live_consumed.is_none(),
        "a live receipt must survive pruning"
    );
    let live_creds: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_proxy_credentials WHERE household_id = $1 AND id = $2",
    )
    .bind(f.hid)
    .bind(id)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(live_creds, 1, "live credential must survive pruning");
    let history: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_proxy_credentials WHERE household_id = $1 AND label = 'history'",
    )
    .bind(f.hid)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(
        history, 0,
        "expired unrevoked credentials must be reclaimed"
    );
    let retired_sessions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_proxy_sessions \
         WHERE household_id = $1 AND ended_at IS NULL AND expires_at < $2",
    )
    .bind(f.hid)
    .bind(Utc::now() - ChronoDuration::days(30))
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(
        retired_sessions, 0,
        "naturally expired sessions must be reclaimed too"
    );
    let live_sessions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_proxy_sessions \
         WHERE household_id = $1 AND ended_at IS NULL AND expires_at > $2",
    )
    .bind(f.hid)
    .bind(Utc::now())
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert!(live_sessions >= 1, "live session must survive pruning");
    let (status, _) = introspect(&f, &evidence).await;
    assert_eq!(status, 200, "live receipt must still be usable");
}

#[sqlx::test]
async fn concurrent_introspects_consume_exactly_one_receipt(pool: PgPool) {
    let f = setup(&pool).await;
    let (id, _) = issue_credential(&f, None).await;
    let evidence = issue_evidence(&f, id, "proxy_connect").await;
    let a = f.admin.clone();
    let b = f.admin.clone();
    let ea = evidence.clone();
    let eb = evidence.clone();
    let (ra, rb) = tokio::join!(
        a.worker(
            "/worker/network/proxy/evidence/introspect",
            Some(&f.worker_bearer),
            introspect_body(&f, &ea),
        ),
        b.worker(
            "/worker/network/proxy/evidence/introspect",
            Some(&f.worker_bearer),
            introspect_body(&f, &eb),
        ),
    );
    let mut statuses = [ra.0, rb.0];
    statuses.sort_unstable();
    assert_eq!(
        statuses,
        [200, 403],
        "exactly one concurrent presentation may consume the receipt"
    );
}

#[sqlx::test]
async fn unlinked_legacy_credential_and_receipt_deny_closed(pool: PgPool) {
    let f = setup(&pool).await;
    let (id, _) = issue_credential(&f, None).await;
    let evidence = issue_evidence(&f, id, "proxy_connect").await;
    let digest = proxy_auth::hash_bytes(evidence.as_bytes());

    // Simulate a pre-0087 row: no durable origin refs and no backfill.
    sqlx::query(
        "UPDATE network_proxy_credentials \
         SET origin_session_id = NULL, binding_id = NULL, device_enrollment_id = NULL \
         WHERE household_id = $1 AND id = $2",
    )
    .bind(f.hid)
    .bind(id)
    .execute(&f.pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE network_proxy_session_evidence \
         SET origin_session_id = NULL, binding_id = NULL, device_enrollment_id = NULL \
         WHERE household_id = $1 AND digest = $2",
    )
    .bind(f.hid)
    .bind(&digest)
    .execute(&f.pool)
    .await
    .unwrap();

    assert_denied_unconsumed(&f, &evidence).await;
    let (status, _) = f
        .user
        .post(
            &format!("/api/network/households/{}/proxy/evidence", f.hid),
            json!({ "credential_id": id, "command": "proxy_connect" }),
        )
        .await;
    assert_eq!(status, 409, "no identity may be reconstructed for old rows");
}

#[sqlx::test]
async fn proof_reports_owning_credential_and_stays_household_scoped(pool: PgPool) {
    let f = setup(&pool).await;
    let (id, _) = issue_credential(&f, None).await;
    let evidence = issue_evidence(&f, id, "proxy_connect").await;
    let (status, body) = introspect(&f, &evidence).await;
    assert_eq!(status, 200, "introspect failed: {body}");
    assert_eq!(body["credential_id"], json!(id.to_string()));
    assert_eq!(body["person_id"], json!(f.person_id.to_string()));

    let mut wrong_household = introspect_body(&f, &evidence);
    wrong_household["household_id"] = json!(f.other_hid);
    let (status, _) = f
        .admin
        .worker(
            "/worker/network/proxy/evidence/introspect",
            Some(&f.worker_bearer),
            wrong_household,
        )
        .await;
    assert_eq!(status, 401);
}

#[sqlx::test]
async fn enrollment_generation_drift_denies_issue_consume_and_sync(pool: PgPool) {
    let f = setup(&pool).await;
    let (id, _) = issue_credential(&f, None).await;
    let evidence = issue_evidence(&f, id, "proxy_connect").await;
    let (_, _, enrollment_id) = origin_refs(&f).await;
    sqlx::query(
        "UPDATE network_device_enrollments SET generation = generation + 1 \
         WHERE household_id = $1 AND id = $2",
    )
    .bind(f.hid)
    .bind(enrollment_id)
    .execute(&f.pool)
    .await
    .unwrap();

    assert_denied_unconsumed(&f, &evidence).await;
    let (status, _) = f
        .user
        .post(
            &format!("/api/network/households/{}/proxy/evidence", f.hid),
            json!({ "credential_id": id, "command": "proxy_connect" }),
        )
        .await;
    assert_eq!(status, 409, "a stale enrollment must not mint evidence");
    let (status, body) = f
        .admin
        .worker(
            "/worker/network/proxy/credentials/sync",
            Some(&f.worker_bearer),
            sync_body(&f),
        )
        .await;
    assert_eq!(status, 200, "sync failed: {body}");
    assert!(body["credentials"].as_array().unwrap().is_empty());
}

/// Real HTTP/PG authority with a simulated trusted TLS terminator. Parent
/// sessions are local, and this device has no person sign-in or assignment.
#[sqlx::test]
async fn home_device_parent_authority_renewal_rotation_and_removal(pool: PgPool) {
    let (base, task) = spawn_router_with_tls_terminator(pool.clone(), true).await;
    let parent = insert_user(&pool, "home-parent", "admin").await;
    let (token, csrf) = session_for(&pool, parent, "home-parent").await;
    let mut http = Http::new(&base, token, csrf);
    let (status, home) = http
        .post("/api/network/bootstrap", json!({"name":"Home"}))
        .await;
    assert_eq!(status, 200, "{home}");
    let hid = Uuid::parse_str(home["household_id"].as_str().unwrap()).unwrap();
    let (status, device) = http
        .post(
            &format!("/api/network/households/{hid}/devices"),
            json!({"canonical_key":"aabbcc001122","label":"Phone","device_type":"phone"}),
        )
        .await;
    assert_eq!(status, 200, "{device}");
    let did = Uuid::parse_str(device["id"].as_str().unwrap()).unwrap();
    let path = format!("/api/network/households/{hid}/devices/{did}/web-protection");
    assert_eq!(http.post_without_csrf(&path, json!({})).await.0, 403);
    assert_eq!(
        http.post(&path, json!({"person_id":Uuid::new_v4()}))
            .await
            .0,
        400
    );
    assert_eq!(
        http.post(
            &format!(
                "/api/network/households/{}/devices/{did}/web-protection",
                Uuid::new_v4()
            ),
            json!({})
        )
        .await
        .0,
        403
    );
    let viewer = insert_user(&pool, "device-user", "viewer").await;
    let (t, c) = session_for(&pool, viewer, "viewer").await;
    assert_eq!(Http::new(&base, t, c).post(&path, json!({})).await.0, 403);
    let (status, issued) = http.post(&path, json!({})).await;
    assert_eq!(status, 200, "{issued}");
    assert_eq!(issued["identity"], "device_only");
    assert_eq!(issued["coverage"], "unverified");
    let id = Uuid::parse_str(issued["device"]["credential_id"].as_str().unwrap()).unwrap();
    let secret = issued["secret"].as_str().unwrap();
    let bearer = gateway_auth::format_bearer(id, secret);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM network_verified_sessions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    let (status, router) = http
        .post(
            &format!("/api/network/households/{hid}/devices"),
            json!({"canonical_key":"aabbcc998877","label":"Router","device_type":"router"}),
        )
        .await;
    assert_eq!(status, 200, "{router}");
    let router_id = router["id"].as_str().unwrap();
    assert_eq!(
        http.post(
            &format!("/api/network/households/{hid}/devices/{router_id}/web-protection"),
            json!({})
        )
        .await
        .0,
        400
    );
    let (status, listing) = http
        .get(&format!(
            "/api/network/households/{hid}/web-protection/devices"
        ))
        .await;
    assert_eq!(status, 200);
    assert!(!listing.to_string().contains(secret));
    assert!(!listing.to_string().contains("secret_hash"));
    let renew = format!("{base}/device/network/web-protection/renew");
    let call = |token: Option<&str>, forwarded: bool| {
        let mut req = http
            .client
            .post(&renew)
            .json(&json!({}))
            .timeout(Duration::from_secs(10));
        if let Some(token) = token {
            req = req.header("authorization", token);
        }
        if forwarded {
            req = req.header("x-forwarded-proto", "https");
        }
        req
    };
    assert_eq!(Http::send(call(Some(&bearer), false)).await.0, 426);
    assert_eq!(Http::send(call(None, true)).await.0, 401);
    let (status, noop) = Http::send(call(Some(&bearer), true)).await;
    assert_eq!(status, 200, "{noop}");
    assert_eq!(noop["renewed"], false);
    sqlx::query("UPDATE network_home_proxy_devices SET expires_at=clock_timestamp()+INTERVAL '1 day' WHERE credential_id=$1").bind(id).execute(&pool).await.unwrap();
    // A parent logout ends its dashboard session, not saved device settings.
    sqlx::query("DELETE FROM dashboard_sessions WHERE user_id=$1")
        .bind(parent)
        .execute(&pool)
        .await
        .unwrap();
    let (status, renewed) = Http::send(call(Some(&bearer), true)).await;
    assert_eq!(status, 200, "{renewed}");
    assert_eq!(renewed["renewed"], true);
    assert_eq!(renewed["credential_id"], id.to_string());
    let expires = DateTime::parse_from_rfc3339(renewed["expires_at"].as_str().unwrap()).unwrap();
    assert!(expires > Utc::now() + ChronoDuration::days(29));
    // Header spoofing from an untrusted peer never becomes TLS provenance.
    let (untrusted, untrusted_task) = spawn_router(pool.clone()).await;
    assert_eq!(
        Http::send(
            http.client
                .post(format!("{untrusted}/device/network/web-protection/renew"))
                .header("authorization", &bearer)
                .header("x-forwarded-proto", "https")
                .json(&json!({}))
        )
        .await
        .0,
        426
    );
    untrusted_task.abort();
    let (token, csrf) = session_for(&pool, parent, "parent-reconnected").await;
    http = Http::new(&base, token, csrf);
    let (status, rotated) = http.post(&path, json!({})).await;
    assert_eq!(status, 200, "{rotated}");
    assert_eq!(rotated["device"]["generation"], 2);
    let new_id = Uuid::parse_str(rotated["device"]["credential_id"].as_str().unwrap()).unwrap();
    assert_ne!(new_id, id);
    let new_bearer = gateway_auth::format_bearer(new_id, rotated["secret"].as_str().unwrap());
    assert_eq!(
        Http::send(
            http.client
                .post(&renew)
                .header("authorization", &bearer)
                .header("x-forwarded-proto", "https")
                .json(&json!({}))
        )
        .await
        .0,
        401
    );
    assert_eq!(http.delete(&path).await.0, 200);
    assert_eq!(
        Http::send(
            http.client
                .post(&renew)
                .header("authorization", new_bearer)
                .header("x-forwarded-proto", "https")
                .json(&json!({}))
        )
        .await
        .0,
        401
    );
    // Reaching the inspection bound must reject a new setup without taking
    // existing devices down; rotating an existing device remains possible.
    let maximum = vantyr_network_proxy::inspection::config::MAX_ENABLED_CLIENT_IDS as i32;
    sqlx::query("WITH devices AS (INSERT INTO network_devices(household_id,canonical_key,label,device_type) SELECT $1,lpad(to_hex(n),12,'0'),'Capacity phone','phone' FROM generate_series(1,$2::int) n RETURNING id) INSERT INTO network_home_proxy_devices(household_id,device_id,credential_id,generation,secret_hash,issued_at,expires_at,authorized_by) SELECT $1,id,gen_random_uuid(),1,$3,clock_timestamp(),clock_timestamp()+INTERVAL '1 day',$4 FROM devices")
        .bind(hid).bind(maximum).bind("0".repeat(64)).bind(parent).execute(&pool).await.unwrap();
    assert_eq!(http.post(&path, json!({})).await.0, 409);
    let existing: Uuid = sqlx::query_scalar("SELECT device_id FROM network_home_proxy_devices WHERE household_id=$1 ORDER BY device_id LIMIT 1")
        .bind(hid).fetch_one(&pool).await.unwrap();
    assert_eq!(
        http.post(
            &format!("/api/network/households/{hid}/devices/{existing}/web-protection"),
            json!({})
        )
        .await
        .0,
        200
    );
    let retained: i64 =
        sqlx::query_scalar("SELECT count(*) FROM network_home_proxy_devices WHERE household_id=$1")
            .bind(hid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(retained, i64::from(maximum));
    task.abort();
}
