//! Real-PostgreSQL end-to-end tests for authenticated BYOD enrollment.
//!
//! Each test gets a fresh migrated database, a real router behind the existing
//! session-cookie + CSRF middleware, and real users/sessions in PostgreSQL.
//! No mocked extractors or in-memory stand-ins. Settings are environment
//! independent: retention is exercised through explicit configs and the pure
//! prune functions, never by mutating process-wide env vars in parallel tests.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::middleware::from_fn_with_state;
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::network::enroll_auth;
use crate::network::enroll_db::{self, AttemptOutcome};
use crate::network::enroll_retention::AttemptRetention;
use crate::state::AppState;

// ─── Test harness ────────────────────────────────────────────────────────────

async fn insert_user(pool: &PgPool, username: &str, role: &str) -> Uuid {
    sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO dashboard_users (username, password_hash, role) VALUES ($1, 'test-not-a-real-hash', $2) RETURNING id",
    )
    .bind(username)
    .bind(role)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn session_for(pool: &PgPool, user_id: Uuid, label: &str) -> (String, String) {
    let token = format!("tok-{label}-{}", Uuid::new_v4());
    let csrf = format!("csrf-{label}");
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

/// Consumer integration fixture using the same dedicated origin constructor
/// as the verified callback. This is not a signed-provider/callback proof;
/// that protocol boundary has a separate root-owned acceptance gate.
async fn oidc_session_for(pool: &PgPool, user_id: Uuid, label: &str) -> (String, String) {
    let token = format!("oidc-origin-{label}-{}", Uuid::new_v4());
    let csrf = format!("oidc-csrf-{label}");
    let hash = crate::auth::secrets::sha256_hex_bytes(token.as_bytes());
    crate::auth::users::db::sessions::dashboard_oidc_session_create(
        pool,
        &hash,
        user_id,
        Utc::now() + ChronoDuration::hours(1),
        None,
        &csrf,
        "https://oidc.fixture.invalid/",
        &format!("fixture-subject-{user_id}"),
    )
    .await
    .unwrap();
    (token, csrf)
}

async fn spawn_router(pool: PgPool) -> (String, JoinHandle<()>, Arc<AppState>) {
    let state = crate::test_support::app_state(pool);
    let api = Router::new()
        .merge(crate::network::routes())
        .merge(crate::platform::routes());
    let app = Router::new()
        .nest("/api", api)
        .route_layer(from_fn_with_state(state.clone(), crate::auth::require_auth))
        .with_state(state.clone());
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
    (format!("http://127.0.0.1:{}", addr.port()), handle, state)
}

#[derive(Clone)]
struct Http {
    base: String,
    client: reqwest::Client,
    token: String,
    csrf: String,
}

impl Http {
    fn new(base: String, token: String, csrf: String) -> Self {
        Self {
            base,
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

    /// Mutating request that deliberately omits the CSRF header.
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
}

struct Fixture {
    _handle: JoinHandle<()>,
    admin: Http,
    user: Http,
    hid: Uuid,
    other_hid: Uuid,
    user_id: Uuid,
    person_id: Uuid,
    binding_id: Uuid,
    device_id: Uuid,
}

async fn setup(pool: &PgPool) -> Fixture {
    let (base, handle, _state) = spawn_router(pool.clone()).await;
    let admin_id = insert_user(pool, "root", "admin").await;
    let (at, ac) = session_for(pool, admin_id, "admin").await;
    let admin = Http::new(base.clone(), at.clone(), ac.clone());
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

    let user_id = insert_user(pool, "byod-user", "viewer").await;
    let (ut, uc) = oidc_session_for(pool, user_id, "user").await;
    let user = Http::new(base, ut, uc);
    let (status, body) = admin
        .post(
            &format!("/api/network/households/{hid}/grants"),
            json!({ "user_id": user_id, "grant": "network_enroll" }),
        )
        .await;
    assert_eq!(status, 200, "enroll grant failed: {body}");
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
    assert_eq!(status, 200, "self register failed: {body}");
    let device_id = Uuid::parse_str(body["device_id"].as_str().unwrap()).unwrap();
    Fixture {
        _handle: handle,
        admin,
        user,
        hid,
        other_hid,
        user_id,
        person_id,
        binding_id,
        device_id,
    }
}

async fn issue(
    http: &Http,
    hid: Uuid,
    device_id: Uuid,
    purpose: &str,
    secs: i64,
) -> (Uuid, String, Value) {
    let (status, body) = http
        .post(
            &format!("/api/network/households/{hid}/enroll/grants"),
            json!({
                "device_id": device_id,
                "purpose": purpose,
                "expires_in_secs": secs,
            }),
        )
        .await;
    assert_eq!(status, 200, "grant issue failed: {body}");
    let id = Uuid::parse_str(body["grant_id"].as_str().unwrap()).unwrap();
    let secret = body["secret"].as_str().unwrap().to_string();
    (id, secret, body)
}

async fn consume(
    http: &Http,
    hid: Uuid,
    grant_id: Uuid,
    secret: &str,
    purpose: &str,
    device_id: Uuid,
) -> (u16, Value) {
    http.post(
        &format!("/api/network/households/{hid}/enroll/grants/consume"),
        json!({
            "grant_id": grant_id,
            "secret": secret,
            "purpose": purpose,
            "device_id": device_id,
        }),
    )
    .await
}

fn devices_path(hid: Uuid) -> String {
    format!("/api/network/households/{hid}/enroll/devices")
}

// ─── Authorization, CSRF and household scoping ───────────────────────────────

#[sqlx::test]
async fn enrollment_needs_grant_and_binding_csrf_and_household_scope(pool: PgPool) {
    let f = setup(&pool).await;
    let path = devices_path(f.hid);
    let other_path = devices_path(f.other_hid);

    // Platform admin role without an explicit network grant is not enough.
    let (status, _) = f.admin.get(&path).await;
    // Bootstrap auto-grants network_admin to the admin, but not network_enroll.
    assert_eq!(status, 403);

    // A binding without the grant is not enough.
    let no_grant = insert_user(&pool, "no-grant", "viewer").await;
    let (t, c) = session_for(&pool, no_grant, "no-grant").await;
    let no_grant_http = Http::new(f.user.base.clone(), t, c);
    let (status, _) = admin_post_binding(&f.admin, f.hid, f.person_id, no_grant).await;
    assert_eq!(status, 200);
    assert_eq!(no_grant_http.get(&path).await.0, 403);

    // A grant without a binding is not enough (user was granted before binding
    // in setup, so verify with a fresh household/user pair instead).
    let grant_only = insert_user(&pool, "grant-only", "viewer").await;
    let (t, c) = session_for(&pool, grant_only, "grant-only").await;
    let grant_only_http = Http::new(f.user.base.clone(), t, c);
    let (status, _) = f
        .admin
        .post(
            &format!("/api/network/households/{}/grants", f.hid),
            json!({ "user_id": grant_only, "grant": "network_enroll" }),
        )
        .await;
    assert_eq!(status, 200);
    assert_eq!(grant_only_http.get(&path).await.0, 403);

    // Authorized self access works, but not into another household.
    assert_eq!(f.user.get(&path).await.0, 200);
    assert_eq!(f.user.get(&other_path).await.0, 403);
    assert_eq!(
        f.user
            .post(
                &format!("/api/network/households/{}/enroll/devices", f.other_hid),
                json!({ "label": "Nope", "device_type": "computer" }),
            )
            .await
            .0,
        403
    );
    assert_eq!(
        f.user
            .post_without_csrf(
                &path,
                json!({ "label": "No CSRF", "device_type": "computer" }),
            )
            .await
            .0,
        403,
        "mutating enrollment routes are CSRF protected"
    );

    // network_enroll is narrowly scoped: no inventory, grants, policy or audit.
    assert_eq!(
        f.user
            .get(&format!("/api/network/households/{}/persons", f.hid))
            .await
            .0,
        403
    );
    assert_eq!(
        f.user
            .get(&format!("/api/network/households/{}/grants", f.hid))
            .await
            .0,
        403
    );
    assert_eq!(
        f.user
            .get(&format!("/api/network/households/{}/audit", f.hid))
            .await
            .0,
        403
    );
    assert_eq!(
        f.user
            .get(&format!("/api/network/households/{}/policies", f.hid))
            .await
            .0,
        403
    );
}

async fn admin_post_binding(
    admin: &Http,
    hid: Uuid,
    person_id: Uuid,
    user_id: Uuid,
) -> (u16, Value) {
    admin
        .post(
            &format!("/api/network/households/{hid}/bindings"),
            json!({ "person_id": person_id, "user_id": user_id }),
        )
        .await
}

// ─── Spoofed identity and foreign device claims ──────────────────────────────

#[sqlx::test]
async fn spoofed_person_user_and_foreign_device_claims_are_rejected(pool: PgPool) {
    let f = setup(&pool).await;

    // Unknown dashboard user and unknown person are rejected by the admin
    // mapping route; neither a row nor a grant is created.
    let unknown = Uuid::new_v4();
    assert_eq!(
        admin_post_binding(&f.admin, f.hid, f.person_id, unknown)
            .await
            .0,
        404
    );
    assert_eq!(
        admin_post_binding(&f.admin, f.hid, unknown, f.user_id)
            .await
            .0,
        404
    );
    let bindings: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_principal_bindings WHERE household_id = $1",
    )
    .bind(f.hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(bindings, 1);

    // Self-service bodies that try to name an identity or a device are refused.
    let (status, _) = f
        .user
        .post(
            &format!("/api/network/households/{}/enroll/devices", f.hid),
            json!({
                "label": "Spoof", "device_type": "computer",
                "user_id": f.user_id, "person_id": f.person_id, "device_id": f.device_id,
            }),
        )
        .await;
    assert_eq!(
        status, 422,
        "identity/device claims in a self body are denied"
    );
    let (status, _) = f
        .user
        .post(
            &format!("/api/network/households/{}/enroll/grants", f.hid),
            json!({
                "device_id": f.device_id, "purpose": "proxy_setup",
                "expires_in_secs": 60, "person_id": f.person_id,
            }),
        )
        .await;
    assert_eq!(status, 422, "a person claim in a grant body is denied");

    // An existing household device that was never enrolled cannot be claimed.
    let (status, body) = f
        .admin
        .post(
            &format!("/api/network/households/{}/devices", f.hid),
            json!({
                "canonical_key": "existingdesk01", "label": "Desk", "device_type": "computer"
            }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let existing = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
    let (status, _) = f
        .user
        .post(
            &format!("/api/network/households/{}/enroll/grants", f.hid),
            json!({
                "device_id": existing, "purpose": "proxy_setup", "expires_in_secs": 60
            }),
        )
        .await;
    assert_eq!(
        status, 404,
        "an unenrolled household device cannot be claimed"
    );
    let grants: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM network_enrollment_grants")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(grants, 0);
}

// The helper above asserts a successful issue; use an explicit failing check
// in the test below instead (kept separate to make the denial unambiguous).
#[sqlx::test]
async fn existing_device_requires_explicit_admin_preauthorization(pool: PgPool) {
    let f = setup(&pool).await;
    let (status, body) = f
        .admin
        .post(
            &format!("/api/network/households/{}/devices", f.hid),
            json!({
                "canonical_key": "existingdesk02", "label": "Desk", "device_type": "computer"
            }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let existing = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();

    let (status, _) = f
        .user
        .post(
            &format!("/api/network/households/{}/enroll/grants", f.hid),
            json!({
                "device_id": existing, "purpose": "proxy_setup", "expires_in_secs": 60
            }),
        )
        .await;
    assert_eq!(status, 404, "no grant for an unenrolled device");

    // Self registration cannot be redirected to that specific UUID either.
    let (status, _) = f
        .user
        .post(
            &format!("/api/network/households/{}/enroll/devices", f.hid),
            json!({ "label": "Spoof", "device_type": "computer", "id": existing }),
        )
        .await;
    assert_eq!(
        status, 422,
        "a device id cannot be injected into registration"
    );

    // Only an explicit admin authorization binds that device to this binding.
    let (status, body) = f
        .admin
        .post(
            &format!(
                "/api/network/households/{}/bindings/{}/device-authorizations",
                f.hid, f.binding_id
            ),
            json!({ "device_id": existing }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let (grant_id, secret, issued) = issue(&f.user, f.hid, existing, "proxy_setup", 60).await;
    assert_eq!(issued["network_coverage"], "unverified");
    assert_eq!(issued["setup"], "pending_setup");

    // Cross-household device claim: a device in the second household, even with
    // the same UUID string known to the caller, is never in scope.
    let (status, body) = f
        .admin
        .post(
            &format!("/api/network/households/{}/devices", f.other_hid),
            json!({
                "canonical_key": "foreigndesk01", "label": "Foreign", "device_type": "computer"
            }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let foreign = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
    let (status, _) = f
        .user
        .post(
            &format!("/api/network/households/{}/enroll/grants", f.other_hid),
            json!({
                "device_id": foreign, "purpose": "proxy_setup", "expires_in_secs": 60
            }),
        )
        .await;
    assert_eq!(status, 403);
    // The valid grant is untouched by all failed attempts.
    let unconsumed: bool = sqlx::query_scalar(
        "SELECT consumed_at IS NULL AND revoked_at IS NULL FROM network_enrollment_grants WHERE id = $1",
    )
    .bind(grant_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(unconsumed);
    assert_eq!(secret.len(), 43);
}

// ─── One-time consume, wrong scope and concurrency ───────────────────────────

#[sqlx::test]
async fn one_time_consume_is_atomic_and_wrong_scope_does_not_burn_grant(pool: PgPool) {
    let f = setup(&pool).await;
    let (grant_id, secret, issued) = issue(&f.user, f.hid, f.device_id, "proxy_setup", 60).await;
    assert!(issued.to_string().contains("pending_setup"));
    assert!(issued.to_string().contains("unverified"));

    // Wrong purpose / device / actor all fail without consuming the grant.
    assert_eq!(
        consume(&f.user, f.hid, grant_id, &secret, "dns_setup", f.device_id)
            .await
            .0,
        403
    );
    assert_eq!(
        consume(
            &f.user,
            f.hid,
            grant_id,
            &secret,
            "proxy_setup",
            Uuid::new_v4()
        )
        .await
        .0,
        403
    );
    assert_eq!(
        consume(
            &f.user,
            f.other_hid,
            grant_id,
            &secret,
            "proxy_setup",
            f.device_id
        )
        .await
        .0,
        403
    );
    let bad_secret = "x".repeat(43);
    assert_eq!(
        consume(
            &f.user,
            f.hid,
            grant_id,
            &bad_secret,
            "proxy_setup",
            f.device_id
        )
        .await
        .0,
        403
    );
    let unconsumed: bool = sqlx::query_scalar(
        "SELECT consumed_at IS NULL AND revoked_at IS NULL FROM network_enrollment_grants WHERE id = $1",
    )
    .bind(grant_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(unconsumed, "failed attempts must not burn a valid grant");

    // Two parallel valid consumes: exactly one succeeds.
    let (a, b) = tokio::join!(
        consume(
            &f.user,
            f.hid,
            grant_id,
            &secret,
            "proxy_setup",
            f.device_id
        ),
        consume(
            &f.user,
            f.hid,
            grant_id,
            &secret,
            "proxy_setup",
            f.device_id
        ),
    );
    let statuses = [a.0, b.0];
    assert_eq!(
        statuses.iter().filter(|s| **s == 200).count(),
        1,
        "{statuses:?}"
    );
    assert_eq!(
        statuses.iter().filter(|s| **s == 403).count(),
        1,
        "{statuses:?}"
    );
    let ok = if a.0 == 200 { a.1 } else { b.1 };
    assert_eq!(ok["status"], "verified_session");
    assert_eq!(ok["verification_method"], "oidc_session");
    assert_eq!(ok["network_coverage"], "unverified_runtime_identity");

    let sessions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_verified_sessions WHERE household_id = $1 AND device_id = $2",
    )
    .bind(f.hid)
    .bind(f.device_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(sessions, 1);
    assert_eq!(
        consume(
            &f.user,
            f.hid,
            grant_id,
            &secret,
            "proxy_setup",
            f.device_id
        )
        .await
        .0,
        403,
        "third consume is denied"
    );

    // Bounded outcome codes were recorded; no free text or secret column.
    let outcomes: Vec<String> = sqlx::query_scalar(
        "SELECT outcome FROM network_enrollment_attempts WHERE household_id = $1 ORDER BY id",
    )
    .bind(f.hid)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(outcomes.contains(&"wrong_purpose".to_string()));
    assert!(outcomes.contains(&"wrong_device".to_string()));
    assert!(outcomes.contains(&"wrong_secret".to_string()));
    assert!(outcomes.contains(&"revoked".to_string()));
    let secret_column: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_name = 'network_enrollment_attempts' AND column_name LIKE '%secret%')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!secret_column);
}

// ─── Expiry, generation revocation and concurrent device sessions ────────────

#[sqlx::test]
async fn expiry_generation_revocation_and_shared_device_sessions_are_consistent(pool: PgPool) {
    let f = setup(&pool).await;
    let (expired_id, secret, _) = issue(&f.user, f.hid, f.device_id, "proxy_setup", 60).await;
    sqlx::query(
        "UPDATE network_enrollment_grants SET created_at = $2, expires_at = $3 WHERE id = $1",
    )
    .bind(expired_id)
    .bind(Utc::now() - ChronoDuration::hours(2))
    .bind(Utc::now() - ChronoDuration::hours(1))
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        consume(
            &f.user,
            f.hid,
            expired_id,
            &secret,
            "proxy_setup",
            f.device_id
        )
        .await
        .0,
        403
    );
    let expired_outcome: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_enrollment_attempts WHERE outcome = 'expired'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(expired_outcome, 1);

    // One live session per device: a second grant cannot start a second person
    // session until the first is explicitly ended.
    let (g1, s1, _) = issue(&f.user, f.hid, f.device_id, "proxy_setup", 60).await;
    assert_eq!(
        consume(&f.user, f.hid, g1, &s1, "proxy_setup", f.device_id)
            .await
            .0,
        200
    );
    let (g2, s2, _) = issue(&f.user, f.hid, f.device_id, "dns_setup", 60).await;
    let conflict = consume(&f.user, f.hid, g2, &s2, "dns_setup", f.device_id).await;
    assert_eq!(
        conflict.0, 409,
        "conservative device-session policy: {conflict:?}"
    );
    let live: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_verified_sessions WHERE household_id = $1 AND device_id = $2 AND ended_at IS NULL",
    )
    .bind(f.hid)
    .bind(f.device_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(live, 1);
    let sid: Uuid = sqlx::query_scalar(
        "SELECT id FROM network_verified_sessions WHERE household_id = $1 AND ended_at IS NULL",
    )
    .bind(f.hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        f.user
            .delete(&format!(
                "/api/network/households/{}/enroll/sessions/{sid}",
                f.hid
            ))
            .await
            .0,
        200
    );
    // Ending one session revokes only outstanding grants for THAT device, so a
    // fresh grant (not the pre-end g2) is required to start the next session.
    assert_eq!(
        consume(&f.user, f.hid, g2, &s2, "dns_setup", f.device_id)
            .await
            .0,
        403,
        "the pre-end same-device grant was revoked by session end"
    );
    let (g2b, s2b, _) = issue(&f.user, f.hid, f.device_id, "dns_setup", 60).await;
    assert_eq!(
        consume(&f.user, f.hid, g2b, &s2b, "dns_setup", f.device_id)
            .await
            .0,
        200,
        "a fresh grant works after the old session ends"
    );

    // Admin revocation invalidates outstanding grants and sessions and bumps
    // the generation in one transaction.
    let (g3, s3, _) = issue(&f.user, f.hid, f.device_id, "proxy_setup", 60).await;
    let before_gen: i64 =
        sqlx::query_scalar("SELECT generation FROM network_principal_bindings WHERE id = $1")
            .bind(f.binding_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        f.admin
            .delete(&format!(
                "/api/network/households/{}/bindings/{}",
                f.hid, f.binding_id
            ))
            .await
            .0,
        200
    );
    let after_gen: i64 =
        sqlx::query_scalar("SELECT generation FROM network_principal_bindings WHERE id = $1")
            .bind(f.binding_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(after_gen, before_gen + 1);
    assert_eq!(
        consume(&f.user, f.hid, g3, &s3, "proxy_setup", f.device_id)
            .await
            .0,
        403
    );
    let live: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_verified_sessions WHERE household_id = $1 AND ended_at IS NULL",
    )
    .bind(f.hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(live, 0);
    let active_bindings: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_principal_bindings WHERE id = $1 AND active",
    )
    .bind(f.binding_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(active_bindings, 0);
}

#[sqlx::test]
async fn revoke_racing_consume_leaves_no_live_grant_or_session(pool: PgPool) {
    let f = setup(&pool).await;
    let (grant_id, secret, _) = issue(&f.user, f.hid, f.device_id, "proxy_setup", 60).await;
    let revoke_path = format!(
        "/api/network/households/{}/bindings/{}",
        f.hid, f.binding_id
    );
    let consume_path = format!("/api/network/households/{}/enroll/grants/consume", f.hid);
    let (revoke, consumed) = tokio::join!(
        f.admin.delete(&revoke_path),
        f.user.post(
            &consume_path,
            json!({
                "grant_id": grant_id, "secret": secret, "purpose": "proxy_setup",
                "device_id": f.device_id,
            }),
        ),
    );
    assert_eq!(revoke.0, 200);
    assert!(consumed.0 == 200 || consumed.0 == 403, "{consumed:?}");

    let live_sessions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_verified_sessions WHERE household_id = $1 AND ended_at IS NULL",
    )
    .bind(f.hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    let live_grants: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_enrollment_grants WHERE household_id = $1 AND consumed_at IS NULL AND revoked_at IS NULL",
    )
    .bind(f.hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(live_sessions, 0);
    assert_eq!(live_grants, 0);
}

// ─── Bounded side effects and no secret leakage ──────────────────────────────

#[sqlx::test]
async fn enrollment_does_not_touch_agent_control_pki_or_leak_secrets(pool: PgPool) {
    let f = setup(&pool).await;
    async fn count(pool: &PgPool, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
    }
    let baselines = [
        count(
            &pool,
            "SELECT COUNT(*) FROM agents WHERE api_token_hash IS NOT NULL",
        )
        .await,
        count(&pool, "SELECT COUNT(*) FROM agent_module_reports").await,
        count(&pool, "SELECT COUNT(*) FROM agent_module_disable_requests").await,
        count(&pool, "SELECT COUNT(*) FROM recall_settings_global").await,
        count(&pool, "SELECT COUNT(*) FROM recall_settings_agent").await,
        count(&pool, "SELECT COUNT(*) FROM network_household_agents").await,
        count(&pool, "SELECT COUNT(*) FROM network_gateway_credentials").await,
        count(&pool, "SELECT COUNT(*) FROM network_assignments").await,
    ];

    let (grant_id, secret, issued) = issue(&f.user, f.hid, f.device_id, "proxy_setup", 60).await;
    let (status, consumed) = consume(
        &f.user,
        f.hid,
        grant_id,
        &secret,
        "proxy_setup",
        f.device_id,
    )
    .await;
    assert_eq!(status, 200, "{consumed}");
    let (_, grants) = f
        .user
        .get(&format!("/api/network/households/{}/enroll/grants", f.hid))
        .await;
    let (_, sessions) = f
        .user
        .get(&format!(
            "/api/network/households/{}/enroll/sessions",
            f.hid
        ))
        .await;
    let (_, devices) = f.user.get(&devices_path(f.hid)).await;

    // `issued` is the single sanctioned one-time response; every later
    // metadata/list response must be free of the secret.
    assert!(issued.to_string().contains(&secret));
    for body in [&consumed, &grants, &sessions, &devices] {
        assert!(
            !body.to_string().contains(&secret),
            "secret leaked in response"
        );
    }
    assert!(!grants.to_string().contains("secret_hash"));
    let (_, grant_list) = f
        .user
        .get(&format!("/api/network/households/{}/enroll/grants", f.hid))
        .await;
    assert!(grant_list["grants"][0]["id"].is_string());
    let audit_secret: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_audit WHERE household_id = $1 AND detail::text LIKE '%secret%'",
    )
    .bind(f.hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    let global_secret: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE detail::text LIKE '%secret%'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(audit_secret, 0);
    assert_eq!(global_secret, 0);

    let after = [
        count(
            &pool,
            "SELECT COUNT(*) FROM agents WHERE api_token_hash IS NOT NULL",
        )
        .await,
        count(&pool, "SELECT COUNT(*) FROM agent_module_reports").await,
        count(&pool, "SELECT COUNT(*) FROM agent_module_disable_requests").await,
        count(&pool, "SELECT COUNT(*) FROM recall_settings_global").await,
        count(&pool, "SELECT COUNT(*) FROM recall_settings_agent").await,
        count(&pool, "SELECT COUNT(*) FROM network_household_agents").await,
        count(&pool, "SELECT COUNT(*) FROM network_gateway_credentials").await,
        count(&pool, "SELECT COUNT(*) FROM network_assignments").await,
    ];
    assert_eq!(baselines, after, "no agent/control/PKI side effects");
}

// ─── Bounded attempt retention ───────────────────────────────────────────────

#[sqlx::test]
async fn retired_grants_and_sessions_are_bounded(pool: PgPool) {
    let f = setup(&pool).await;
    // Three retired grant/session pairs.
    for _ in 0..3 {
        let (gid, secret, _) = issue(&f.user, f.hid, f.device_id, "proxy_setup", 60).await;
        assert_eq!(
            consume(&f.user, f.hid, gid, &secret, "proxy_setup", f.device_id)
                .await
                .0,
            200
        );
        let sid: Uuid = sqlx::query_scalar(
            "SELECT id FROM network_verified_sessions WHERE household_id = $1 AND ended_at IS NULL",
        )
        .bind(f.hid)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            f.user
                .delete(&format!(
                    "/api/network/households/{}/enroll/sessions/{sid}",
                    f.hid
                ))
                .await
                .0,
            200
        );
    }
    // One live session and one recent retired grant remain.
    let (gid, secret, _) = issue(&f.user, f.hid, f.device_id, "proxy_setup", 60).await;
    assert_eq!(
        consume(&f.user, f.hid, gid, &secret, "proxy_setup", f.device_id)
            .await
            .0,
        200
    );
    let old = Utc::now() - ChronoDuration::days(40);
    sqlx::query("UPDATE network_enrollment_grants SET created_at = $2 WHERE id <> $1")
        .bind(gid)
        .bind(old)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE network_verified_sessions SET verified_at = $1 WHERE ended_at IS NOT NULL")
        .bind(old)
        .execute(&pool)
        .await
        .unwrap();

    let removed = enroll_db::prune_all_records(&pool, old + ChronoDuration::days(7), Utc::now(), 1)
        .await
        .unwrap();
    assert!(removed >= 2, "aged retired rows were removed: {removed}");
    let grants: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_enrollment_grants WHERE household_id = $1",
    )
    .bind(f.hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    let sessions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_verified_sessions WHERE household_id = $1",
    )
    .bind(f.hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(grants, 1, "retired grants are bounded");
    assert_eq!(sessions, 1, "retired sessions are bounded");
    let live: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_verified_sessions WHERE household_id = $1 AND ended_at IS NULL",
    )
    .bind(f.hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(live, 1, "the live session was never pruned");
    assert!(super::prune_enrollment_records(&pool).await.unwrap() <= 1);
}

#[sqlx::test]
async fn attempt_history_is_bounded_by_age_and_count(pool: PgPool) {
    let f = setup(&pool).await;
    let cfg = AttemptRetention {
        max_age_days: 1,
        max_per_household: 3,
    };
    let mut tx = pool.begin().await.unwrap();
    enroll_db::lock_household(&mut tx, f.hid).await.unwrap();
    for _ in 0..12 {
        enroll_db::record_attempt_on_conn(
            &mut tx,
            f.hid,
            Some(f.binding_id),
            None,
            Utc::now(),
            &cfg,
            AttemptOutcome::WrongSecret,
        )
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_enrollment_attempts WHERE household_id = $1",
    )
    .bind(f.hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, cfg.max_per_household, "write-time count cap");

    // Age sweep plus count sweep from the periodic prune companion.
    sqlx::query(
        "INSERT INTO network_enrollment_attempts (household_id, occurred_at, outcome) VALUES ($1, $2, 'wrong_scope')",
    )
    .bind(f.hid)
    .bind(Utc::now() - ChronoDuration::days(10))
    .execute(&pool)
    .await
    .unwrap();
    let removed =
        enroll_db::prune_all_attempts(&pool, cfg.cutoff(Utc::now()), cfg.max_per_household)
            .await
            .unwrap();
    assert!(removed >= 1);
    let remaining: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_enrollment_attempts WHERE household_id = $1",
    )
    .bind(f.hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(remaining <= cfg.max_per_household);
    let swept = super::prune_enrollment_attempts(&pool).await.unwrap();
    assert!(swept <= remaining as u64, "periodic prune never adds rows");
}

// ─── Review follow-ups ───────────────────────────────────────────────────────

#[sqlx::test]
async fn production_auxiliary_prune_runs_both_enrollment_sweeps(pool: PgPool) {
    let f = setup(&pool).await;
    let (grant_id, secret, _) = issue(&f.user, f.hid, f.device_id, "proxy_setup", 60).await;
    assert_eq!(
        consume(
            &f.user,
            f.hid,
            grant_id,
            &secret,
            "proxy_setup",
            f.device_id
        )
        .await
        .0,
        200
    );
    // One live session stays; one retired session and one retired grant age out.
    let first_session: Uuid = sqlx::query_scalar(
        "SELECT id FROM network_verified_sessions WHERE household_id = $1 AND ended_at IS NULL",
    )
    .bind(f.hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        f.user
            .delete(&format!(
                "/api/network/households/{}/enroll/sessions/{first_session}",
                f.hid
            ))
            .await
            .0,
        200
    );
    let (gid2, s2, _) = issue(&f.user, f.hid, f.device_id, "dns_setup", 60).await;
    assert_eq!(
        consume(&f.user, f.hid, gid2, &s2, "dns_setup", f.device_id)
            .await
            .0,
        200
    );
    let retired_session: Uuid = sqlx::query_scalar(
        "SELECT id FROM network_verified_sessions WHERE ended_at IS NOT NULL ORDER BY verified_at LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap_or_default();
    let old = Utc::now() - ChronoDuration::days(40);
    sqlx::query(
        "UPDATE network_enrollment_grants SET created_at = $1 WHERE consumed_at IS NOT NULL",
    )
    .bind(old)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE network_verified_sessions SET verified_at = $2 WHERE id = $1")
        .bind(retired_session)
        .bind(old)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO network_enrollment_attempts (household_id, occurred_at, outcome) VALUES ($1, $2, 'wrong_scope')",
    )
    .bind(f.hid)
    .bind(old)
    .execute(&pool)
    .await
    .unwrap();
    let attempts_before: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM network_enrollment_attempts")
            .fetch_one(&pool)
            .await
            .unwrap();
    let grants_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM network_enrollment_grants")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(attempts_before >= 1 && grants_before >= 2);

    // The production helper (also used at startup and every retention tick)
    // must invoke both enrollment sweeps without any other configuration.
    crate::platform::retention::prune_auxiliary_retention(&pool, None, None, None, None)
        .await
        .unwrap();

    let attempts_after: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM network_enrollment_attempts")
            .fetch_one(&pool)
            .await
            .unwrap();
    let grants_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM network_enrollment_grants")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(
        attempts_after < attempts_before,
        "attempt sweep was wired in"
    );
    assert!(grants_after < grants_before, "record sweep was wired in");
    let live: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM network_verified_sessions WHERE ended_at IS NULL")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(live, 1, "a live session is never swept");
}

#[sqlx::test]
async fn grant_revoked_between_api_auth_and_lock_blocks_all_self_mutators(pool: PgPool) {
    let f = setup(&pool).await;
    let (grant_id, secret, _) = issue(&f.user, f.hid, f.device_id, "proxy_setup", 60).await;
    // Simulate the API authorization that happens before the service lock.
    let _api_binding = crate::network::enroll_service::require_enrollment(&pool, f.hid, f.user_id)
        .await
        .unwrap();

    // Admin revocation wins the household lock before the service starts.
    let mut tx = pool.begin().await.unwrap();
    enroll_db::lock_household(&mut tx, f.hid).await.unwrap();
    assert!(crate::network::db::delete_grant_on_conn(
        &mut tx,
        f.hid,
        f.user_id,
        crate::network::authz::NetworkGrant::Enroll,
    )
    .await
    .unwrap());
    tx.commit().await.unwrap();

    let devices_before: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM network_devices WHERE household_id = $1")
            .bind(f.hid)
            .fetch_one(&pool)
            .await
            .unwrap();
    let grants_before: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_enrollment_grants WHERE household_id = $1",
    )
    .bind(f.hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    let sessions_before: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_verified_sessions WHERE household_id = $1",
    )
    .bind(f.hid)
    .fetch_one(&pool)
    .await
    .unwrap();

    let origin_dashboard_session: Option<i64> = sqlx::query_scalar(
        "SELECT dashboard_session_id FROM network_enrollment_grants WHERE household_id = $1 AND id = $2",
    ).bind(f.hid).bind(grant_id).fetch_one(&pool).await.unwrap();
    assert!(
        origin_dashboard_session.is_some(),
        "positive fixture must have an exact dashboard origin"
    );
    let issue_err = crate::network::enroll_service::issue_grant(
        &pool,
        f.hid,
        f.user_id,
        origin_dashboard_session,
        f.device_id,
        "proxy_setup",
        60,
    )
    .await;
    assert!(issue_err.is_err(), "stale API authorization must not issue");

    let register_err = crate::network::enroll_service::self_register_device(
        &pool,
        f.hid,
        f.user_id,
        "Late Device",
        "computer",
        false,
    )
    .await;
    assert!(
        register_err.is_err(),
        "stale API authorization must not register"
    );

    let consume_err = crate::network::enroll_service::consume_grant(
        &pool,
        f.hid,
        f.user_id,
        origin_dashboard_session,
        grant_id,
        enroll_auth::parse_provided_secret(&secret).unwrap(),
        "proxy_setup",
        f.device_id,
    )
    .await;
    assert!(
        consume_err.is_err(),
        "stale API authorization must not consume"
    );

    let (status, _) = f
        .user
        .post(
            &format!("/api/network/households/{}/enroll/grants", f.hid),
            json!({
                "device_id": f.device_id, "purpose": "proxy_setup", "expires_in_secs": 60
            }),
        )
        .await;
    assert_eq!(status, 403, "HTTP route also denies after revocation");

    for (sql, before, label) in [
        (
            "SELECT COUNT(*) FROM network_devices WHERE household_id = $1",
            devices_before,
            "devices",
        ),
        (
            "SELECT COUNT(*) FROM network_enrollment_grants WHERE household_id = $1",
            grants_before,
            "grants",
        ),
        (
            "SELECT COUNT(*) FROM network_verified_sessions WHERE household_id = $1",
            sessions_before,
            "sessions",
        ),
    ] {
        let after: i64 = sqlx::query_scalar(sql)
            .bind(f.hid)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(after, before, "no {label} side effect after grant revoke");
    }
}

#[sqlx::test]
async fn network_logout_revokes_outstanding_grants_but_not_dashboard_session(pool: PgPool) {
    let f = setup(&pool).await;
    let (grant_id, secret, _) = issue(&f.user, f.hid, f.device_id, "proxy_setup", 60).await;
    let (g2, s2, _) = issue(&f.user, f.hid, f.device_id, "dns_setup", 60).await;
    assert_eq!(
        consume(&f.user, f.hid, g2, &s2, "dns_setup", f.device_id)
            .await
            .0,
        200
    );
    let (status, body) = f
        .user
        .delete(&format!(
            "/api/network/households/{}/enroll/sessions",
            f.hid
        ))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["scope"],
        "this household and binding only; dashboard session unaffected"
    );
    assert!(body["grants_revoked"].as_u64().unwrap() >= 1);

    assert_eq!(
        consume(
            &f.user,
            f.hid,
            grant_id,
            &secret,
            "proxy_setup",
            f.device_id
        )
        .await
        .0,
        403,
        "an outstanding grant cannot be consumed after network logout"
    );
    let revoked: bool = sqlx::query_scalar(
        "SELECT revoked_at IS NOT NULL FROM network_enrollment_grants WHERE id = $1",
    )
    .bind(grant_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(revoked);
    assert_eq!(
        f.user.get(&devices_path(f.hid)).await.0,
        200,
        "network logout does not end the dashboard/OIDC session"
    );
    // A fresh grant can be requested afterwards; logout is not a ban.
    let _fresh = issue(&f.user, f.hid, f.device_id, "proxy_setup", 60).await;
}

#[sqlx::test]
async fn single_session_end_revokes_only_same_device_grants(pool: PgPool) {
    let f = setup(&pool).await;
    let (status, body) = f
        .user
        .post(
            &format!("/api/network/households/{}/enroll/devices", f.hid),
            json!({ "label": "Second", "device_type": "phone", "shared": true }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let device_b = Uuid::parse_str(body["device_id"].as_str().unwrap()).unwrap();

    let (g1, s1, _) = issue(&f.user, f.hid, f.device_id, "proxy_setup", 60).await;
    assert_eq!(
        consume(&f.user, f.hid, g1, &s1, "proxy_setup", f.device_id)
            .await
            .0,
        200
    );
    let session_a: Uuid = sqlx::query_scalar(
        "SELECT id FROM network_verified_sessions WHERE household_id = $1 AND ended_at IS NULL",
    )
    .bind(f.hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    let (same_device_grant, same_secret, _) =
        issue(&f.user, f.hid, f.device_id, "dns_setup", 60).await;
    let (other_grant, other_secret, _) = issue(&f.user, f.hid, device_b, "proxy_setup", 60).await;

    let (status, body) = f
        .user
        .delete(&format!(
            "/api/network/households/{}/enroll/sessions/{session_a}",
            f.hid
        ))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["grants_revoked"], 1,
        "only the same-device grant is revoked"
    );

    assert_eq!(
        consume(
            &f.user,
            f.hid,
            same_device_grant,
            &same_secret,
            "dns_setup",
            f.device_id
        )
        .await
        .0,
        403
    );
    assert_eq!(
        consume(
            &f.user,
            f.hid,
            other_grant,
            &other_secret,
            "proxy_setup",
            device_b
        )
        .await
        .0,
        200,
        "a grant on a different device remains valid"
    );
}

#[sqlx::test]
async fn binding_remap_bumps_generation_and_invalidates_everything(pool: PgPool) {
    let f = setup(&pool).await;
    let (grant_id, secret, _) = issue(&f.user, f.hid, f.device_id, "proxy_setup", 60).await;
    assert_eq!(
        consume(
            &f.user,
            f.hid,
            grant_id,
            &secret,
            "proxy_setup",
            f.device_id
        )
        .await
        .0,
        200
    );
    let before_gen: i64 =
        sqlx::query_scalar("SELECT generation FROM network_principal_bindings WHERE id = $1")
            .bind(f.binding_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let (status, body) = f
        .admin
        .post(
            &format!("/api/network/households/{}/persons", f.hid),
            json!({ "display_name": "Other person" }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let person2 = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();

    // Re-map the SAME binding row to a different person: one unique binding,
    // a fresh generation, everything issued under the old one invalidated.
    let (status, body) = admin_post_binding(&f.admin, f.hid, person2, f.user_id).await;
    assert_eq!(status, 200, "{body}");
    let remapped: Uuid = Uuid::parse_str(body["binding_id"].as_str().unwrap()).unwrap();
    assert_eq!(remapped, f.binding_id);

    let after_gen: i64 =
        sqlx::query_scalar("SELECT generation FROM network_principal_bindings WHERE id = $1")
            .bind(f.binding_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(after_gen, before_gen + 1);

    let live_sessions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_verified_sessions WHERE household_id = $1 AND ended_at IS NULL",
    )
    .bind(f.hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    let live_enrollments: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_device_enrollments WHERE household_id = $1 AND status IN ('authorized','active')",
    )
    .bind(f.hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(live_sessions, 0);
    assert_eq!(live_enrollments, 0);
    assert_eq!(
        consume(
            &f.user,
            f.hid,
            grant_id,
            &secret,
            "proxy_setup",
            f.device_id
        )
        .await
        .0,
        403,
        "old-generation grant cannot be consumed after remap"
    );
}

#[sqlx::test]
async fn device_authorization_list_is_paginated_and_live_cap_is_enforced(pool: PgPool) {
    let f = setup(&pool).await;
    for i in 0..3 {
        let (status, body) = f
            .admin
            .post(
                &format!("/api/network/households/{}/devices", f.hid),
                json!({
                    "canonical_key": format!("paginateddev{i}"),
                    "label": format!("Desk {i}"),
                    "device_type": "computer",
                }),
            )
            .await;
        assert_eq!(status, 200, "{body}");
        let did = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
        let (status, _) = f
            .admin
            .post(
                &format!(
                    "/api/network/households/{}/bindings/{}/device-authorizations",
                    f.hid, f.binding_id
                ),
                json!({ "device_id": did }),
            )
            .await;
        assert_eq!(status, 200);
    }
    let base = format!(
        "/api/network/households/{}/bindings/{}/device-authorizations",
        f.hid, f.binding_id
    );
    let (status, first) = f.admin.get(&format!("{base}?limit=2&offset=0")).await;
    assert_eq!(status, 200, "{first}");
    assert_eq!(first["returned"], 2);
    assert_eq!(first["limit"], 2);
    assert_eq!(first["truncated"], true, "page 0 has more rows");
    let (status, second) = f.admin.get(&format!("{base}?limit=2&offset=2")).await;
    assert_eq!(status, 200);
    assert_eq!(second["returned"], 2);
    assert_eq!(second["offset"], 2);
    let (status, empty) = f.admin.get(&format!("{base}?limit=2&offset=4")).await;
    assert_eq!(status, 200);
    assert_eq!(empty["returned"], 0);
    assert_eq!(empty["truncated"], false);

    // Fill to the household cap under the lock; the next self-registration or
    // admin authorization is refused rather than growing inventory without end.
    let cap = crate::network::enroll_service::MAX_LIVE_ENROLLMENTS_PER_HOUSEHOLD;
    let mut tx = pool.begin().await.unwrap();
    enroll_db::lock_household(&mut tx, f.hid).await.unwrap();
    let current = enroll_db::count_live_enrollments_on_conn(&mut tx, f.hid)
        .await
        .unwrap();
    for i in 0..(cap - current) {
        let did = enroll_db::insert_device_on_conn(
            &mut tx,
            f.hid,
            &format!("capdev{i:04}"),
            "Cap device",
            "computer",
            false,
        )
        .await
        .unwrap();
        enroll_db::insert_device_enrollment_on_conn(
            &mut tx,
            f.hid,
            f.binding_id,
            did,
            1,
            None,
            "active",
        )
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    let (status, _) = f
        .user
        .post(
            &format!("/api/network/households/{}/enroll/devices", f.hid),
            json!({ "label": "Over cap", "device_type": "computer" }),
        )
        .await;
    assert_eq!(status, 409, "self registration respects the live cap");
    let (status, _) = f
        .admin
        .post(
            &format!("/api/network/households/{}/devices", f.hid),
            json!({
                "canonical_key": "overcapdev01", "label": "Over cap", "device_type": "computer"
            }),
        )
        .await;
    assert_eq!(status, 200);
    let extra: Uuid = sqlx::query_scalar(
        "SELECT id FROM network_devices WHERE household_id = $1 AND canonical_key = 'overcapdev01'",
    )
    .bind(f.hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    let (status, _) = f
        .admin
        .post(
            &format!(
                "/api/network/households/{}/bindings/{}/device-authorizations",
                f.hid, f.binding_id
            ),
            json!({ "device_id": extra }),
        )
        .await;
    assert_eq!(status, 409, "admin preauthorization respects the live cap");
}

#[sqlx::test]
async fn local_and_unknown_dashboard_sessions_cannot_create_verified_enrollment(pool: PgPool) {
    let f = setup(&pool).await;
    // A legacy unknown origin and an actual local-provenance cookie remain
    // ordinary authenticated sessions, never verified-person origins.
    let unknown_token = format!("unknown-origin-negative-{}", Uuid::new_v4());
    let unknown_csrf = format!("unknown-origin-csrf-{}", Uuid::new_v4());
    let unknown_hash = crate::auth::secrets::sha256_hex_bytes(unknown_token.as_bytes());
    sqlx::query(
        "INSERT INTO dashboard_sessions (token_sha256_hex, user_id, expires_at, csrf_token) VALUES ($1, $2, $3, $4)",
    ).bind(&unknown_hash).bind(f.user_id).bind(Utc::now() + ChronoDuration::hours(1))
        .bind(&unknown_csrf).execute(&pool).await.unwrap();
    let method: String = sqlx::query_scalar(
        "SELECT authentication_method FROM dashboard_sessions WHERE token_sha256_hex = $1",
    )
    .bind(&unknown_hash)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(method, "unknown");
    let unknown = Http::new(f.user.base.clone(), unknown_token, unknown_csrf);
    let (local_token, local_csrf) = session_for(&pool, f.user_id, "local-negative").await;
    let local = Http::new(f.user.base.clone(), local_token, local_csrf);
    let snapshot = || async {
        sqlx::query_as::<_, (i64, i64, i64)>(
            "SELECT (SELECT COUNT(*) FROM network_enrollment_grants WHERE household_id = $1), (SELECT COUNT(*) FROM network_verified_sessions WHERE household_id = $1), (SELECT COUNT(*) FROM network_audit WHERE household_id = $1)",
        ).bind(f.hid).fetch_one(&pool).await.unwrap()
    };
    let before = snapshot().await;
    for http in [&unknown, &local] {
        // Ordinary authenticated scoped inventory access is unchanged.
        assert_eq!(http.get(&devices_path(f.hid)).await.0, 200);
        let (status, body) = http
            .post(
                &format!("/api/network/households/{}/enroll/grants", f.hid),
                json!({"device_id":f.device_id,"purpose":"proxy_setup","expires_in_secs":60}),
            )
            .await;
        assert_eq!(status, 403, "unverified session was promoted: {body}");
        assert!(body["error"]
            .as_str()
            .unwrap()
            .contains("fresh validated OIDC session required"));
        assert_eq!(
            snapshot().await,
            before,
            "denial must not mint grants, sessions or audit success"
        );
    }
}

#[sqlx::test]
async fn enrollment_grant_pins_exact_cookie_and_cannot_use_same_user_relogin(pool: PgPool) {
    let f = setup(&pool).await;
    let (grant, secret, _) = issue(&f.user, f.hid, f.device_id, "proxy_setup", 600).await;
    let original_cookie_hash = crate::auth::secrets::sha256_hex_bytes(f.user.token.as_bytes());
    let original_origin: i64 =
        sqlx::query_scalar("SELECT id FROM dashboard_sessions WHERE token_sha256_hex = $1")
            .bind(original_cookie_hash)
            .fetch_one(&pool)
            .await
            .unwrap();
    let pinned: Option<i64> = sqlx::query_scalar(
        "SELECT dashboard_session_id FROM network_enrollment_grants WHERE household_id = $1 AND id = $2",
    ).bind(f.hid).bind(grant).fetch_one(&pool).await.unwrap();
    assert_eq!(pinned, Some(original_origin));
    let (token, csrf) = oidc_session_for(&pool, f.user_id, "later-login").await;
    let later = Http::new(f.user.base.clone(), token, csrf);
    let (status, denied) = consume(&later, f.hid, grant, &secret, "proxy_setup", f.device_id).await;
    assert_eq!(
        status, 403,
        "same-user new login substituted for pinned origin: {denied}"
    );
    let consumed: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        "SELECT consumed_at FROM network_enrollment_grants WHERE household_id = $1 AND id = $2",
    )
    .bind(f.hid)
    .bind(grant)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(consumed.is_none(), "wrong origin must not burn the receipt");
    let (status, accepted) =
        consume(&f.user, f.hid, grant, &secret, "proxy_setup", f.device_id).await;
    assert_eq!(
        status, 200,
        "original live origin must still consume: {accepted}"
    );
    let session = Uuid::parse_str(accepted["session_id"].as_str().unwrap()).unwrap();
    let session_origin: Option<i64> = sqlx::query_scalar(
        "SELECT dashboard_session_id FROM network_verified_sessions WHERE household_id = $1 AND id = $2",
    ).bind(f.hid).bind(session).fetch_one(&pool).await.unwrap();
    assert_eq!(session_origin, Some(original_origin));
}

#[sqlx::test]
async fn enrollment_grant_and_verified_session_cannot_outlive_dashboard_origin(pool: PgPool) {
    let f = setup(&pool).await;
    let token = format!("short-oidc-origin-{}", Uuid::new_v4());
    let csrf = format!("short-origin-csrf-{}", Uuid::new_v4());
    let hash = crate::auth::secrets::sha256_hex_bytes(token.as_bytes());
    crate::auth::users::db::sessions::dashboard_oidc_session_create(
        &pool,
        &hash,
        f.user_id,
        Utc::now() + ChronoDuration::seconds(30),
        None,
        &csrf,
        "https://oidc.fixture.invalid/",
        &format!("fixture-subject-{}", f.user_id),
    )
    .await
    .unwrap();
    let origin: (i64, chrono::DateTime<Utc>) =
        sqlx::query_as("SELECT id, expires_at FROM dashboard_sessions WHERE token_sha256_hex = $1")
            .bind(hash)
            .fetch_one(&pool)
            .await
            .unwrap();
    let short = Http::new(f.user.base.clone(), token, csrf);
    let (grant, secret, issued) = issue(&short, f.hid, f.device_id, "proxy_setup", 600).await;
    assert_eq!(
        issued["expires_at"]
            .as_str()
            .unwrap()
            .parse::<chrono::DateTime<Utc>>()
            .unwrap(),
        origin.1
    );
    let (status, accepted) =
        consume(&short, f.hid, grant, &secret, "proxy_setup", f.device_id).await;
    assert_eq!(status, 200, "fresh bounded origin failed: {accepted}");
    assert_eq!(
        accepted["expires_at"]
            .as_str()
            .unwrap()
            .parse::<chrono::DateTime<Utc>>()
            .unwrap(),
        origin.1
    );
    let session = Uuid::parse_str(accepted["session_id"].as_str().unwrap()).unwrap();
    let stored: (Option<i64>, chrono::DateTime<Utc>) = sqlx::query_as(
        "SELECT dashboard_session_id, expires_at FROM network_verified_sessions WHERE household_id = $1 AND id = $2",
    ).bind(f.hid).bind(session).fetch_one(&pool).await.unwrap();
    assert_eq!(stored, (Some(origin.0), origin.1));
}

#[sqlx::test]
async fn legacy_null_grant_origin_is_not_promoted_by_a_fresh_oidc_cookie(pool: PgPool) {
    let f = setup(&pool).await;
    let (grant, secret, _) = issue(&f.user, f.hid, f.device_id, "proxy_setup", 600).await;
    // Simulate an old nullable origin receipt, not an actual migration test.
    // The label and the same user are deliberately insufficient authority.
    sqlx::query("UPDATE network_enrollment_grants SET dashboard_session_id = NULL WHERE household_id = $1 AND id = $2")
        .bind(f.hid).bind(grant).execute(&pool).await.unwrap();
    let (status, denied) =
        consume(&f.user, f.hid, grant, &secret, "proxy_setup", f.device_id).await;
    assert_eq!(status, 403, "legacy receipt was upgraded: {denied}");
    let retained: (Option<i64>, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
        "SELECT dashboard_session_id, consumed_at FROM network_enrollment_grants WHERE household_id = $1 AND id = $2",
    ).bind(f.hid).bind(grant).fetch_one(&pool).await.unwrap();
    assert_eq!(retained, (None, None));
    let sessions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_verified_sessions WHERE household_id = $1",
    )
    .bind(f.hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(sessions, 0);
}

#[sqlx::test]
async fn enrollment_issue_rechecks_origin_expiry_after_downstream_lock_wait(pool: PgPool) {
    let f = setup(&pool).await;
    let token = format!("expiring-oidc-origin-{}", Uuid::new_v4());
    let csrf = format!("expiring-csrf-{}", Uuid::new_v4());
    let hash = crate::auth::secrets::sha256_hex_bytes(token.as_bytes());
    crate::auth::users::db::sessions::dashboard_oidc_session_create(
        &pool,
        &hash,
        f.user_id,
        Utc::now() + ChronoDuration::seconds(5),
        None,
        &csrf,
        "https://oidc.fixture.invalid/",
        &format!("fixture-subject-{}", f.user_id),
    )
    .await
    .unwrap();
    let short = Http::new(f.user.base.clone(), token, csrf);
    let before: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_enrollment_grants WHERE household_id = $1",
    )
    .bind(f.hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    let mut held = pool.begin().await.unwrap();
    sqlx::query(
        "SELECT id FROM network_principal_bindings WHERE household_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(f.hid)
    .bind(f.binding_id)
    .execute(&mut *held)
    .await
    .unwrap();
    let hid = f.hid;
    let device_id = f.device_id;
    let queued = tokio::spawn(async move {
        short
            .post(
                &format!("/api/network/households/{hid}/enroll/grants"),
                json!({"device_id":device_id,"purpose":"proxy_setup","expires_in_secs":600}),
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname = current_database() AND pid <> pg_backend_pid() AND wait_event_type = 'Lock' AND query LIKE '%network_principal_bindings%FOR UPDATE%')",
            ).fetch_one(&pool).await.unwrap();
            if blocked { break; }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.expect("request never reached the downstream binding lock");
    // Real elapsed time, no clock mutation or expiry extension.
    tokio::time::sleep(Duration::from_secs(6)).await;
    held.commit().await.unwrap();
    let (status, body) = tokio::time::timeout(Duration::from_secs(10), queued)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        status, 403,
        "expired origin survived downstream wait: {body}"
    );
    let after: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_enrollment_grants WHERE household_id = $1",
    )
    .bind(f.hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(after, before);
}

#[sqlx::test]
async fn deleting_exact_dashboard_origin_nulls_receipt_and_later_login_cannot_revive_it(
    pool: PgPool,
) {
    let f = setup(&pool).await;
    let (grant, secret, _) = issue(&f.user, f.hid, f.device_id, "proxy_setup", 600).await;
    let hash = crate::auth::secrets::sha256_hex_bytes(f.user.token.as_bytes());
    // Same exact-cookie deletion primitive as logout. This is consumer/FK
    // evidence, not a substitute for root's full callback/logout HTTP gate.
    crate::auth::users::db::sessions::dashboard_session_delete(&pool, &hash)
        .await
        .unwrap();
    let pinned: Option<i64> = sqlx::query_scalar("SELECT dashboard_session_id FROM network_enrollment_grants WHERE household_id = $1 AND id = $2")
        .bind(f.hid).bind(grant).fetch_one(&pool).await.unwrap();
    assert!(pinned.is_none());
    let (token, csrf) = oidc_session_for(&pool, f.user_id, "post-logout").await;
    let new_login = Http::new(f.user.base.clone(), token, csrf);
    let (status, body) = consume(
        &new_login,
        f.hid,
        grant,
        &secret,
        "proxy_setup",
        f.device_id,
    )
    .await;
    assert_eq!(status, 403, "fresh login revived a deleted origin: {body}");
    let consumed: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        "SELECT consumed_at FROM network_enrollment_grants WHERE household_id = $1 AND id = $2",
    )
    .bind(f.hid)
    .bind(grant)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(consumed.is_none());
}

async fn verified_session_json(pool: &PgPool, id: Uuid) -> Value {
    sqlx::query_scalar("SELECT to_jsonb(vs) FROM network_verified_sessions vs WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn replace_invalid_prior_origin(pool: PgPool, invalid: &str) {
    let f = setup(&pool).await;
    let (grant, secret, _) = issue(&f.user, f.hid, f.device_id, "proxy_setup", 600).await;
    let (status, first) = consume(&f.user, f.hid, grant, &secret, "proxy_setup", f.device_id).await;
    assert_eq!(status, 200);
    let prior_id = Uuid::parse_str(first["session_id"].as_str().unwrap()).unwrap();
    let prior = verified_session_json(&pool, prior_id).await;
    let origin_id = prior["dashboard_session_id"].as_i64().unwrap();
    match invalid {
        "null" => {
            sqlx::query(
                "UPDATE network_verified_sessions SET dashboard_session_id = NULL WHERE id = $1",
            )
            .bind(prior_id)
            .execute(&pool)
            .await
            .unwrap();
        }
        "logout" => {
            crate::auth::users::db::sessions::dashboard_session_delete(
                &pool,
                &crate::auth::secrets::sha256_hex_bytes(f.user.token.as_bytes()),
            )
            .await
            .unwrap();
        }
        "expired" => {
            sqlx::query("UPDATE dashboard_sessions SET expires_at = clock_timestamp() - INTERVAL '1 second' WHERE id = $1")
                .bind(origin_id).execute(&pool).await.unwrap();
        }
        "local" | "unknown" => {
            let token = format!("prior-{invalid}-{}", Uuid::new_v4());
            let hash = crate::auth::secrets::sha256_hex_bytes(token.as_bytes());
            if invalid == "local" {
                crate::auth::users::db::sessions::dashboard_session_create(
                    &pool,
                    &hash,
                    f.user_id,
                    Utc::now() + ChronoDuration::hours(1),
                    None,
                    "local-fixture-csrf",
                )
                .await
                .unwrap();
            } else {
                sqlx::query("INSERT INTO dashboard_sessions (token_sha256_hex,user_id,expires_at,csrf_token) VALUES ($1,$2,clock_timestamp()+INTERVAL '1 hour','unknown-fixture-csrf')")
                    .bind(&hash).bind(f.user_id).execute(&pool).await.unwrap();
            }
            let forged_id: i64 =
                sqlx::query_scalar("SELECT id FROM dashboard_sessions WHERE token_sha256_hex = $1")
                    .bind(hash)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            sqlx::query(
                "UPDATE network_verified_sessions SET dashboard_session_id = $2 WHERE id = $1",
            )
            .bind(prior_id)
            .bind(forged_id)
            .execute(&pool)
            .await
            .unwrap();
        }
        _ => unreachable!(),
    }
    let historical_before = verified_session_json(&pool, prior_id).await;
    let (token, csrf) = oidc_session_for(&pool, f.user_id, "replacement").await;
    let new_http = Http::new(f.user.base.clone(), token, csrf);
    let (fresh_grant, fresh_secret, _) =
        issue(&new_http, f.hid, f.device_id, "proxy_setup", 600).await;
    let (status, current) = consume(
        &new_http,
        f.hid,
        fresh_grant,
        &fresh_secret,
        "proxy_setup",
        f.device_id,
    )
    .await;
    assert_eq!(
        status, 200,
        "invalid historical origin must not monopolize the live slot"
    );
    let current_id = Uuid::parse_str(current["session_id"].as_str().unwrap()).unwrap();
    assert_ne!(current_id, prior_id);
    let mut historical_after = verified_session_json(&pool, prior_id).await;
    assert!(!historical_after["ended_at"].is_null());
    assert_eq!(historical_after["end_reason"], "expired");
    let mut expected = historical_before;
    for field in ["ended_at", "end_reason"] {
        historical_after.as_object_mut().unwrap().remove(field);
        expected.as_object_mut().unwrap().remove(field);
    }
    assert_eq!(
        historical_after, expected,
        "retirement must not rebind or revive history"
    );
    let new_row = verified_session_json(&pool, current_id).await;
    assert!(new_row["ended_at"].is_null());
    assert!(!new_row["dashboard_session_id"].is_null());
}

#[sqlx::test]
async fn fresh_enrollment_retires_null_origin_slot_without_rebinding_history(pool: PgPool) {
    replace_invalid_prior_origin(pool, "null").await;
}
#[sqlx::test]
async fn fresh_enrollment_retires_logged_out_origin_slot_without_rebinding_history(pool: PgPool) {
    replace_invalid_prior_origin(pool, "logout").await;
}
#[sqlx::test]
async fn fresh_enrollment_retires_expired_origin_slot_without_rebinding_history(pool: PgPool) {
    replace_invalid_prior_origin(pool, "expired").await;
}
#[sqlx::test]
async fn fresh_enrollment_retires_local_origin_slot_without_rebinding_history(pool: PgPool) {
    replace_invalid_prior_origin(pool, "local").await;
}
#[sqlx::test]
async fn fresh_enrollment_retires_unknown_origin_slot_without_rebinding_history(pool: PgPool) {
    replace_invalid_prior_origin(pool, "unknown").await;
}

#[sqlx::test]
async fn fresh_enrollment_preserves_live_other_origin_conflict_and_history(pool: PgPool) {
    let f = setup(&pool).await;
    let (grant, secret, _) = issue(&f.user, f.hid, f.device_id, "proxy_setup", 600).await;
    let (status, first) = consume(&f.user, f.hid, grant, &secret, "proxy_setup", f.device_id).await;
    assert_eq!(status, 200);
    let prior_id = Uuid::parse_str(first["session_id"].as_str().unwrap()).unwrap();
    let before = verified_session_json(&pool, prior_id).await;
    let (token, csrf) = oidc_session_for(&pool, f.user_id, "other-live-origin").await;
    let other = Http::new(f.user.base.clone(), token, csrf);
    let (fresh_grant, fresh_secret, _) =
        issue(&other, f.hid, f.device_id, "proxy_setup", 600).await;
    assert_eq!(
        consume(
            &other,
            f.hid,
            fresh_grant,
            &fresh_secret,
            "proxy_setup",
            f.device_id
        )
        .await
        .0,
        409
    );
    assert_eq!(verified_session_json(&pool, prior_id).await, before);
    let untouched: bool = sqlx::query_scalar(
        "SELECT consumed_at IS NULL FROM network_enrollment_grants WHERE id = $1",
    )
    .bind(fresh_grant)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(untouched);
}

async fn expired_grant_after_downstream_wait(pool: PgPool, wait_on_session: bool) {
    let f = setup(&pool).await;
    let prior_id = if wait_on_session {
        let (g, secret, _) = issue(&f.user, f.hid, f.device_id, "proxy_setup", 600).await;
        let (status, row) = consume(&f.user, f.hid, g, &secret, "proxy_setup", f.device_id).await;
        assert_eq!(status, 200);
        let id = Uuid::parse_str(row["session_id"].as_str().unwrap()).unwrap();
        sqlx::query(
            "UPDATE network_verified_sessions SET dashboard_session_id = NULL WHERE id = $1",
        )
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
        Some(id)
    } else {
        None
    };
    let history_before = if let Some(id) = prior_id {
        Some(verified_session_json(&pool, id).await)
    } else {
        None
    };
    let (grant_id, secret, _) = issue(&f.user, f.hid, f.device_id, "proxy_setup", 600).await;
    sqlx::query("UPDATE network_enrollment_grants SET expires_at = clock_timestamp() + INTERVAL '5 seconds' WHERE id = $1")
        .bind(grant_id).execute(&pool).await.unwrap();
    let mut blocker = pool.begin().await.unwrap();
    let blocker_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
    if let Some(id) = prior_id {
        sqlx::query("SELECT id FROM network_verified_sessions WHERE id = $1 FOR UPDATE")
            .bind(id)
            .execute(&mut *blocker)
            .await
            .unwrap();
    } else {
        sqlx::query("SELECT id FROM network_principal_bindings WHERE id = $1 FOR UPDATE")
            .bind(f.binding_id)
            .execute(&mut *blocker)
            .await
            .unwrap();
    }
    let pattern = if wait_on_session {
        "%network_verified_sessions%FOR UPDATE%"
    } else {
        "%network_principal_bindings%FOR UPDATE%"
    };
    let ((status, _), ()) = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::join!(consume(&f.user, f.hid, grant_id, &secret, "proxy_setup", f.device_id), async {
            tokio::time::timeout(Duration::from_secs(8), async {
                loop {
                    let blocked: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND $1=ANY(pg_blocking_pids(pid)) AND query LIKE $2)")
                        .bind(blocker_pid).bind(pattern).fetch_one(&pool).await.unwrap();
                    if blocked { break; }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                loop {
                    let expired: bool = sqlx::query_scalar("SELECT expires_at <= clock_timestamp() FROM network_enrollment_grants WHERE id=$1")
                        .bind(grant_id).fetch_one(&pool).await.unwrap();
                    if expired { break; }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.unwrap();
            blocker.commit().await.unwrap();
        })
    }).await.unwrap();
    assert_eq!(status, 403);
    let unconsumed: bool =
        sqlx::query_scalar("SELECT consumed_at IS NULL FROM network_enrollment_grants WHERE id=$1")
            .bind(grant_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(unconsumed);
    if let (Some(id), Some(before)) = (prior_id, history_before) {
        assert_eq!(
            verified_session_json(&pool, id).await,
            before,
            "expired grant cannot even retire the historical slot"
        );
    } else {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM network_verified_sessions WHERE household_id=$1",
        )
        .bind(f.hid)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(count, 0);
    }
}

#[sqlx::test]
async fn expired_grant_after_binding_wait_is_unconsumed_and_creates_no_session(pool: PgPool) {
    expired_grant_after_downstream_wait(pool, false).await;
}
#[sqlx::test]
async fn expired_grant_after_session_wait_does_not_retire_history_or_create_session(pool: PgPool) {
    expired_grant_after_downstream_wait(pool, true).await;
}
