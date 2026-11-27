//! Real-HTTP / real-PostgreSQL tests for durable proxy observations.
//!
//! Every test gets a fresh migrated database, the real Axum router behind the
//! real session + CSRF middleware and the real cookie-free worker router. No
//! mocked auth, no mocked database, no invented setup endpoint and no reliance
//! on a worker library: typed JSON batches are posted over loopback exactly as
//! a worker would. Test-only rows are inserted with plain SQL where the test
//! needs a controlled retention / resource-cap state that an HTTP client must
//! not be able to manufacture.
//!
//! Wiring assumed from the integrating agent (not owned by this file):
//!   `#[cfg(test)] mod proxy_events_tests;` in `network/mod.rs`,
//!   `pub use proxy_events_service::prune_proxy_events;`, migration 0088,
//!   admin routes `GET /api/network/households/{hid}/proxy/events` and
//!   `/proxy/stats`, worker route `POST /worker/network/proxy/events`.

use std::net::SocketAddr;
use std::time::Duration;

use axum::middleware::from_fn_with_state;
use axum::Router;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

// ─── Harness ─────────────────────────────────────────────────────────────────

/// Owns the serving task. Aborting on drop is RAII cleanup even when a test
/// panics, so no listener or request task survives the test that started it.
struct ServerGuard(JoinHandle<()>);

impl Drop for ServerGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn spawn_router(pool: PgPool) -> (String, ServerGuard) {
    let state = crate::test_support::app_state(pool);
    let api = Router::new().merge(super::routes());
    let app = Router::new()
        .nest("/api", api)
        .route_layer(from_fn_with_state(state.clone(), crate::auth::require_auth))
        .merge(super::worker_routes())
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

struct Http {
    base: String,
    client: reqwest::Client,
    token: String,
    csrf: String,
}

impl Http {
    fn new(base: &str, token: String, csrf: String) -> Self {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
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
            .header("cookie", format!("session={}", self.token))
            .header("x-csrf-token", self.csrf.as_str())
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
        Self::send(
            self.builder(reqwest::Method::POST, path)
                .header("content-type", "application/json")
                .json(&body),
        )
        .await
    }

    /// Cookie-free worker call. `bearer` is the complete `Bearer <id>.<secret>`
    /// value; it is never included in an assertion message or a log.
    async fn worker(&self, path: &str, bearer: Option<&str>, body: Value) -> (u16, Value) {
        let mut req = self
            .client
            .post(format!("{}{}", self.base, path))
            .header("content-type", "application/json")
            .json(&body)
            .timeout(Duration::from_secs(20));
        if let Some(bearer) = bearer {
            req = req.header("authorization", bearer);
        }
        Self::send(req).await
    }

    /// A session cookie (and even a valid CSRF header) must not authenticate a
    /// worker route: a Bearer command is the only accepted proof there.
    async fn worker_cookie_only(&self, path: &str, body: Value) -> (u16, Value) {
        Self::send(
            self.client
                .post(format!("{}{}", self.base, path))
                .header("cookie", format!("session={}", self.token))
                .header("x-csrf-token", self.csrf.as_str())
                .header("content-type", "application/json")
                .json(&body)
                .timeout(Duration::from_secs(20)),
        )
        .await
    }

    /// The worker router keeps a peer governor replenishes one token every five seconds. Retry only
    /// on 429 so rate limiting can never be mistaken for an auth result.
    async fn worker_paced(&self, path: &str, bearer: &str, body: Value) -> (u16, Value) {
        for _ in 0..40 {
            let result = self.worker(path, Some(bearer), body.clone()).await;
            if result.0 != 429 {
                return result;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        self.worker(path, Some(bearer), body).await
    }
}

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
    let token = format!("proxy-evt-tok-{label}-{}", Uuid::new_v4());
    let csrf = format!("proxy-evt-csrf-{label}");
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

async fn bootstrap_as(http: &Http, name: &str) -> Uuid {
    let (status, body) = http
        .post("/api/network/bootstrap", json!({"name": name}))
        .await;
    assert_eq!(status, 200, "bootstrap rejected: {body}");
    Uuid::parse_str(body["household_id"].as_str().unwrap()).unwrap()
}

async fn create_household(http: &Http, name: &str) -> Uuid {
    let (status, body) = http
        .post("/api/network/households", json!({"name": name}))
        .await;
    assert_eq!(status, 200, "household create rejected: {body}");
    Uuid::parse_str(body["household_id"].as_str().unwrap()).unwrap()
}

async fn create_gateway(http: &Http, hid: Uuid, kind: &str) -> Uuid {
    let (status, body) = http
        .post(
            &format!("/api/network/households/{hid}/gateways"),
            json!({"kind": kind, "label": "Worker"}),
        )
        .await;
    assert_eq!(status, 200, "gateway create rejected: {body}");
    Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
}

async fn issue_cred(http: &Http, hid: Uuid, gid: Uuid, commands: Vec<&str>) -> String {
    let (status, body) = http
        .post(
            &format!("/api/network/households/{hid}/gateways/{gid}/credentials"),
            json!({
                "expires_in_hours": 24,
                "commands": commands.into_iter().map(String::from).collect::<Vec<_>>()
            }),
        )
        .await;
    assert_eq!(
        status, 200,
        "credential issuance failed; response is redacted"
    );
    body["token"].as_str().unwrap().to_string()
}

/// Bearer tokens are `Bearer <credential-id>.<secret>`. Only the id is read;
/// the secret is never formatted, logged or echoed by an assertion.
fn credential_id(token: &str) -> Uuid {
    let value = token.strip_prefix("Bearer ").unwrap();
    Uuid::parse_str(value.split('.').next().unwrap()).unwrap()
}

async fn grant(http: &Http, hid: Uuid, user_id: Uuid, name: &str) {
    let (status, body) = http
        .post(
            &format!("/api/network/households/{hid}/grants"),
            json!({"user_id": user_id, "grant": name}),
        )
        .await;
    assert_eq!(status, 200, "grant rejected: {body}");
}

/// Returns (person_id, device_id). A device is "in the household" when an
/// assignment row exists; no live identity claim is made by this helper.
async fn device_in_household(pool: &PgPool, hid: Uuid) -> (Uuid, Uuid) {
    let person: Uuid = sqlx::query_scalar(
        "INSERT INTO network_persons (household_id, display_name) VALUES ($1, 'Report owner') RETURNING id",
    )
    .bind(hid)
    .fetch_one(pool)
    .await
    .unwrap();
    let device: Uuid = sqlx::query_scalar(
        "INSERT INTO network_devices (household_id, canonical_key, label, device_type) VALUES ($1, $2, 'Test device', 'computer') RETURNING id",
    )
    .bind(hid)
    .bind(format!("proxy-evt-device-{}", Uuid::new_v4()).replace('-', ""))
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO network_assignments (household_id, person_id, device_id, role) VALUES ($1, $2, $3, 'member')",
    )
    .bind(hid)
    .bind(person)
    .bind(device)
    .execute(pool)
    .await
    .unwrap();
    (person, device)
}

async fn publish_policy(pool: &PgPool, hid: Uuid, revision: i64, secs: u64) {
    let body = json!({"event_retention_secs": secs, "schema_version": 1})
        .to_string()
        .into_bytes();
    let hash = crate::auth::secrets::sha256_hex_bytes(&body);
    sqlx::query(
        "INSERT INTO network_policies (household_id, revision, schema_version, body, body_sha256, source_kind, published_at, published_by) VALUES ($1,$2,1,$3,$4,'publish',NOW(),NULL)",
    )
    .bind(hid)
    .bind(revision)
    .bind(&body)
    .bind(hash)
    .execute(pool)
    .await
    .unwrap();
}

async fn event_count(pool: &PgPool, hid: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM network_proxy_events WHERE household_id=$1")
        .bind(hid)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn batch_count(pool: &PgPool, hid: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM network_proxy_event_batches WHERE household_id=$1")
        .bind(hid)
        .fetch_one(pool)
        .await
        .unwrap()
}

// ─── Typed batch builders ────────────────────────────────────────────────────

fn base_event(device: Uuid, observed_at: DateTime<Utc>) -> Value {
    json!({
        "event_id": Uuid::new_v4(),
        "observed_at": observed_at,
        "device_id": device,
        "reported_person_id": null,
        "identity_assurance": "worker_device",
        "context_id": null,
        "visibility": "plain_http",
        "method": "GET",
        "origin": "http://example.com",
        "path": "/products",
        "allowed": true,
        "reason_code": "device_profile_allow",
        "response_status": 200,
        "policy_revision": 1,
    })
}

fn batch(hid: Uuid, gid: Uuid, instance: Uuid, batch_id: Uuid, events: Vec<Value>) -> Value {
    json!({
        "audience": "vantyr-gateway-worker",
        "command": "report_proxy_events",
        "household_id": hid,
        "gateway_id": gid,
        "kind": "proxy",
        "batch_id": batch_id,
        "worker_instance_id": instance,
        "dropped_events": 0,
        "events": events,
    })
}

const INGEST: &str = "/worker/network/proxy/events";

fn events_path(hid: Uuid) -> String {
    format!("/api/network/households/{hid}/proxy/events")
}

fn stats_path(hid: Uuid) -> String {
    format!("/api/network/households/{hid}/proxy/stats")
}

// ─── Tests ───────────────────────────────────────────────────────────────────

#[sqlx::test]
async fn auth_scopes_and_tenant_separation(pool: PgPool) {
    let (base, _server) = spawn_router(pool.clone()).await;
    let admin = insert_user(&pool, "admin", "admin").await;
    let (token, csrf) = session_for(&pool, admin, "admin").await;
    let http = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&http, "Home").await;
    let gid = create_gateway(&http, hid, "proxy").await;
    let missing_csrf = http
        .client
        .post(format!(
            "{base}/api/network/households/{hid}/gateways/{gid}/credentials"
        ))
        .header("cookie", format!("session={}", http.token))
        .json(&json!({"expires_in_hours":24,"commands":["report_proxy_events"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(missing_csrf.status().as_u16(), 403);
    let cred = issue_cred(&http, hid, gid, vec!["report_proxy_events"]).await;
    let heartbeat = issue_cred(&http, hid, gid, vec!["heartbeat"]).await;
    // 0088 widens the command ALLOWLIST but never grants a command implicitly.
    let other_scope = issue_cred(
        &http,
        hid,
        gid,
        vec!["report_dns_events", "introspect_proxy"],
    )
    .await;
    let combined = issue_cred(
        &http,
        hid,
        gid,
        vec![
            "report_proxy_events",
            "introspect_proxy",
            "report_dns_events",
        ],
    )
    .await;

    let (_, device) = device_in_household(&pool, hid).await;
    let instance = Uuid::new_v4();
    let good = batch(
        hid,
        gid,
        instance,
        Uuid::new_v4(),
        vec![base_event(device, Utc::now())],
    );

    // A cookie (even with a matching CSRF header) is not a worker credential.
    let (status, _) = http.worker_cookie_only(INGEST, good.clone()).await;
    assert_eq!(status, 401, "cookie-only worker ingest must be refused");
    let (status, _) = http.worker(INGEST, None, good.clone()).await;
    assert_eq!(status, 401, "missing bearer must be refused");
    // Old default and preserved-but-different scopes must not be widened.
    for bearer in [&heartbeat, &other_scope] {
        let (status, _) = http.worker_paced(INGEST, bearer, good.clone()).await;
        assert_eq!(status, 401, "unscoped credential must not ingest");
    }
    // Revocation and expiry are checked on the authenticated path.
    sqlx::query("UPDATE network_gateway_credentials SET revoked_at=NOW() WHERE id=$1")
        .bind(credential_id(&heartbeat))
        .execute(&pool)
        .await
        .unwrap();
    let (status, _) = http.worker_paced(INGEST, &heartbeat, good.clone()).await;
    assert_eq!(status, 401, "revoked credential must not ingest");
    sqlx::query(
        "UPDATE network_gateway_credentials SET issued_at=NOW() - interval '2 days', expires_at=NOW() - interval '1 day' WHERE id=$1",
    )
    .bind(credential_id(&other_scope))
    .execute(&pool)
    .await
    .unwrap();
    let (status, _) = http.worker_paced(INGEST, &other_scope, good.clone()).await;
    assert_eq!(status, 401, "expired credential must not ingest");

    // Wrong audience / command / kind are authentication failures, not writes.
    let mut wrong_audience = good.clone();
    wrong_audience["audience"] = json!("dashboard");
    let mut wrong_command = good.clone();
    wrong_command["command"] = json!("report_dns_events");
    let mut wrong_kind = good.clone();
    wrong_kind["kind"] = json!("dns");
    let mut wrong_hid = good.clone();
    wrong_hid["household_id"] = json!(Uuid::new_v4());
    let mut wrong_gid = good.clone();
    wrong_gid["gateway_id"] = json!(Uuid::new_v4());
    for bad in [
        wrong_audience,
        wrong_command,
        wrong_kind,
        wrong_hid,
        wrong_gid,
    ] {
        let (status, _) = http.worker_paced(INGEST, &cred, bad).await;
        assert_eq!(status, 401, "wrong scope claim must be refused");
    }
    assert_eq!(event_count(&pool, hid).await, 0, "denials must not write");
    assert_eq!(batch_count(&pool, hid).await, 0, "denials must not write");

    // A scope that explicitly includes report_proxy_events works.
    let (status, ingested) = http.worker_paced(INGEST, &combined, good.clone()).await;
    assert_eq!(status, 200, "scoped ingest failed: {ingested}");
    assert_eq!(ingested["inserted"], 1);
    assert_eq!(ingested["duplicates"], 0);
    assert_eq!(ingested["replayed"], false);
    assert_eq!(ingested["household_id"], json!(hid));
    assert_eq!(ingested["gateway_id"], json!(gid));

    // A Bearer alone is not an admin session; no session is not either.
    let bearer_only = http
        .client
        .get(format!("{}{}", base, events_path(hid)))
        .header("authorization", cred.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(bearer_only.status().as_u16(), 401);
    let no_session = http
        .client
        .get(format!("{}{}", base, events_path(hid)))
        .send()
        .await
        .unwrap();
    assert_eq!(no_session.status().as_u16(), 401);

    // Read-only history needs the session/grant, but not a CSRF header.
    let no_csrf_read = http
        .client
        .get(format!("{}{}", base, events_path(hid)))
        .header("cookie", format!("session={}", http.token))
        .send()
        .await
        .unwrap();
    assert_eq!(no_csrf_read.status().as_u16(), 200);
    // Admin read and the network_events-only reader both succeed.
    let (status, page) = http.get(&events_path(hid)).await;
    assert_eq!(status, 200, "admin read failed: {page}");
    assert_eq!(page["events"].as_array().unwrap().len(), 1);
    assert_eq!(
        page["identity_provenance"],
        "worker_reported_not_server_verified"
    );
    assert_eq!(page["history_complete"], false);
    let (status, stats) = http.get(&stats_path(hid)).await;
    assert_eq!(status, 200, "admin stats failed: {stats}");
    assert_eq!(stats["counts"]["observed_requests"], 1);

    let reader = insert_user(&pool, "reader", "viewer").await;
    grant(&http, hid, reader, "network_events").await;
    let (rt, rc) = session_for(&pool, reader, "reader").await;
    let reader_http = Http::new(&base, rt, rc);
    assert_eq!(reader_http.get(&events_path(hid)).await.0, 200);
    assert_eq!(reader_http.get(&stats_path(hid)).await.0, 200);
    // Another household cannot be probed even with a valid session.
    assert_eq!(reader_http.get(&events_path(Uuid::new_v4())).await.0, 403);
    assert_eq!(reader_http.get(&stats_path(Uuid::new_v4())).await.0, 403);
    // A session with no household grant learns nothing.
    let outsider = insert_user(&pool, "outsider", "viewer").await;
    let (ot, oc) = session_for(&pool, outsider, "outsider").await;
    let outsider_http = Http::new(&base, ot, oc);
    assert_eq!(outsider_http.get(&events_path(hid)).await.0, 403);
    assert_eq!(outsider_http.get(&stats_path(hid)).await.0, 403);
}

#[sqlx::test]
async fn invalid_batches_and_privacy_gates_write_nothing(pool: PgPool) {
    let (base, _server) = spawn_router(pool.clone()).await;
    let admin = insert_user(&pool, "admin", "admin").await;
    let (token, csrf) = session_for(&pool, admin, "admin").await;
    let http = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&http, "Home").await;
    let gid = create_gateway(&http, hid, "proxy").await;
    let bearer = issue_cred(&http, hid, gid, vec!["report_proxy_events"]).await;
    let (person, device) = device_in_household(&pool, hid).await;
    let instance = Uuid::new_v4();
    let now = Utc::now();
    let good = base_event(device, now);

    let mut cases: Vec<(&str, Value)> = Vec::new();
    let mut bad = good.clone();
    bad["event_id"] = json!(Uuid::nil());
    cases.push(("nil event id", bad));
    let mut bad = good.clone();
    bad["device_id"] = json!(Uuid::nil());
    cases.push(("nil device id", bad));
    let mut bad = good.clone();
    bad["observed_at"] = json!(now + ChronoDuration::seconds(61));
    cases.push(("future timestamp", bad));
    let mut bad = good.clone();
    bad["observed_at"] = json!(now - ChronoDuration::days(31));
    cases.push(("timestamp beyond retention", bad));
    let mut bad = good.clone();
    bad["identity_assurance"] = json!("verified_session");
    cases.push(("forged verified identity", bad));
    let mut bad = good.clone();
    bad["reported_person_id"] = json!(person);
    cases.push(("worker_device with reported person", bad));
    let mut bad = good.clone();
    bad["identity_assurance"] = json!("worker_session");
    cases.push(("worker_session without ids", bad));
    let mut bad = good.clone();
    bad["visibility"] = json!("opaque_tunnel");
    cases.push(("opaque tunnel visibility", bad));
    let mut bad = good.clone();
    bad["visibility"] = json!("inspected_https");
    cases.push(("visibility scheme mismatch", bad));
    let mut bad = good.clone();
    bad["method"] = json!("CONNECT");
    cases.push(("method outside allowlist", bad));
    let mut bad = good.clone();
    bad["reason_code"] = json!("invented_bypass_allow");
    cases.push(("invented reason code", bad));
    let mut bad = good.clone();
    bad["response_status"] = json!(0);
    cases.push(("invalid response status", bad));
    let mut bad = good.clone();
    bad["policy_revision"] = json!(i64::MAX as u64 + 1);
    cases.push(("policy revision overflow", bad));
    let mut bad = good.clone();
    bad["query"] = json!("?token=leak");
    cases.push(("unknown event field", bad));
    let mut bad = good.clone();
    bad["path"] = json!("/reset/token");
    cases.push(("credential-bearing path", bad));
    let mut bad = good.clone();
    bad["path"] = json!("/a?secret=1");
    cases.push(("query in path", bad));
    let mut bad = good.clone();
    bad["path"] = json!("/a#frag");
    cases.push(("fragment in path", bad));
    let mut bad = good.clone();
    bad["path"] = json!("/a/../b");
    cases.push(("dot segment in path", bad));
    let mut bad = good.clone();
    bad["path"] = json!("/a%2Fb");
    cases.push(("escaped delimiter in path", bad));
    let mut bad = good.clone();
    bad["path"] = json!("/a\u{0000}b");
    cases.push(("control character in path", bad));
    let mut bad = good.clone();
    bad["path"] = json!("/a\\b");
    cases.push(("backslash in path", bad));
    let mut bad = good.clone();
    bad["path"] = json!("relative/path");
    cases.push(("relative path", bad));
    let mut bad = good.clone();
    bad["path"] = json!("/%70assword");
    cases.push(("escaped secret marker in path", bad));
    for origin in [
        "http://user@example.com",
        "http://example.com?token=leak",
        "http://example.com#frag",
        "http://example.com/page",
        "http://example.com:0",
        "ftp://example.com",
        "http://exa mple.com",
        "http://exa\u{0000}mple.com",
    ] {
        let mut bad = good.clone();
        bad["origin"] = json!(origin);
        cases.push(("unsafe origin", bad));
    }

    for (label, event) in cases {
        let body = batch(hid, gid, instance, Uuid::new_v4(), vec![event]);
        let (status, response) = http.worker_paced(INGEST, &bearer, body).await;
        assert_eq!(status, 400, "{label} must be refused: {response}");
    }
    // Unknown batch-level fields (e.g. a full URL carrying a query) are denied.
    let mut url_field = batch(hid, gid, instance, Uuid::new_v4(), vec![good.clone()]);
    url_field["url"] = json!("http://example.com/page?token=leak");
    assert_eq!(http.worker_paced(INGEST, &bearer, url_field).await.0, 400);

    // Empty and over-count batches are rejected before any insert.
    let empty = batch(hid, gid, instance, Uuid::new_v4(), vec![]);
    assert_eq!(http.worker_paced(INGEST, &bearer, empty).await.0, 400);
    let many: Vec<Value> = (1..=17)
        .map(|n| {
            let mut e = base_event(device, now);
            e["event_id"] = json!(Uuid::from_bytes([n; 16]));
            e
        })
        .collect();
    let over_count = batch(hid, gid, instance, Uuid::new_v4(), many);
    assert_eq!(http.worker_paced(INGEST, &bearer, over_count).await.0, 400);
    let mut dup = batch(
        hid,
        gid,
        instance,
        Uuid::new_v4(),
        vec![good.clone(), good.clone()],
    );
    dup["events"][1]["event_id"] = dup["events"][0]["event_id"].clone();
    assert_eq!(http.worker_paced(INGEST, &bearer, dup).await.0, 400);

    // The 64 KiB body cap is enforced before deserialization.
    let mut huge = good.clone();
    huge["path"] = json!(format!("/{}", "a".repeat(70 * 1024)));
    let oversized = batch(hid, gid, instance, Uuid::new_v4(), vec![huge]);
    let (status, _) = http.worker_paced(INGEST, &bearer, oversized).await;
    assert_eq!(status, 413, "oversized body must be refused");

    assert_eq!(
        event_count(&pool, hid).await,
        0,
        "no rejected batch may write"
    );
    assert_eq!(
        batch_count(&pool, hid).await,
        0,
        "no rejected batch may write"
    );
}

#[sqlx::test]
async fn batch_and_event_replay_is_idempotent_and_conflicts_are_409(pool: PgPool) {
    let (base, _server) = spawn_router(pool.clone()).await;
    let admin = insert_user(&pool, "admin", "admin").await;
    let (token, csrf) = session_for(&pool, admin, "admin").await;
    let http = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&http, "Home").await;
    let gid = create_gateway(&http, hid, "proxy").await;
    let bearer = issue_cred(&http, hid, gid, vec!["report_proxy_events"]).await;
    let (_, device) = device_in_household(&pool, hid).await;
    let instance = Uuid::new_v4();
    let now = Utc::now();
    let e1 = base_event(device, now);
    let e2 = base_event(device, now);

    let bid1 = Uuid::new_v4();
    let first = batch(hid, gid, instance, bid1, vec![e1.clone()]);
    let (status, out) = http.worker_paced(INGEST, &bearer, first.clone()).await;
    assert_eq!(status, 200, "first ingest failed: {out}");
    assert_eq!(out["inserted"], 1);
    assert_eq!(out["replayed"], false);
    assert_eq!(out["batch_id"], json!(bid1));

    // Same batch id and exact body: receipt replay, no duplicate insert.
    let (status, out) = http.worker_paced(INGEST, &bearer, first.clone()).await;
    assert_eq!(status, 200, "replay failed: {out}");
    assert_eq!(out["inserted"], 0);
    assert_eq!(out["duplicates"], 1);
    assert_eq!(out["replayed"], true);

    // Same batch id with a changed accepted field, or a changed counter:
    // digest conflict, not a silent overwrite.
    let mut changed_event = first.clone();
    changed_event["events"][0]["allowed"] = json!(false);
    assert_eq!(
        http.worker_paced(INGEST, &bearer, changed_event).await.0,
        409
    );
    let mut changed_counter = first.clone();
    changed_counter["dropped_events"] = json!(1);
    assert_eq!(
        http.worker_paced(INGEST, &bearer, changed_counter).await.0,
        409
    );

    // Same event in a DIFFERENT batch with the same instance is a no-op.
    let second = batch(hid, gid, instance, Uuid::new_v4(), vec![e1.clone()]);
    let (status, out) = http.worker_paced(INGEST, &bearer, second).await;
    assert_eq!(status, 200, "cross-batch replay failed: {out}");
    assert_eq!(out["inserted"], 0);
    assert_eq!(out["duplicates"], 1);

    // Cross-batch reuse of the event id from a DIFFERENT worker instance is a
    // conflict: instance identity is Immutable provenance in the event digest.
    let other_instance = batch(hid, gid, Uuid::new_v4(), Uuid::new_v4(), vec![e1.clone()]);
    assert_eq!(
        http.worker_paced(INGEST, &bearer, other_instance).await.0,
        409
    );
    // A changed accepted field on the same event id also conflicts.
    let mut changed_e1 = e1.clone();
    changed_e1["path"] = json!("/orders");
    let conflict = batch(hid, gid, instance, Uuid::new_v4(), vec![changed_e1]);
    assert_eq!(http.worker_paced(INGEST, &bearer, conflict).await.0, 409);

    // Normalization must not merge distinct accepted raw payloads under a
    // reused event id in a new batch, including an explicit default port.
    let mut default_port = e1.clone();
    default_port["origin"] = json!("http://example.com:80");
    let conflict = batch(hid, gid, instance, Uuid::new_v4(), vec![default_port]);
    assert_eq!(http.worker_paced(INGEST, &bearer, conflict).await.0, 409);

    // A mixed batch inserts only the new event and reports the replayed one.
    let mixed = batch(
        hid,
        gid,
        instance,
        Uuid::new_v4(),
        vec![e1.clone(), e2.clone()],
    );
    let (status, out) = http.worker_paced(INGEST, &bearer, mixed).await;
    assert_eq!(status, 200, "mixed batch failed: {out}");
    assert_eq!(out["inserted"], 1);
    assert_eq!(out["duplicates"], 1);

    assert_eq!(event_count(&pool, hid).await, 2, "only e1 and e2 exist");
    // bid1, cross-batch replay receipt and the mixed receipt; conflicts roll back.
    assert_eq!(batch_count(&pool, hid).await, 3);
    let (status, page) = http.get(&events_path(hid)).await;
    assert_eq!(status, 200);
    assert_eq!(page["events"].as_array().unwrap().len(), 2);
}

#[sqlx::test]
async fn reported_identity_is_not_verified_and_history_survives_deletion(pool: PgPool) {
    let (base, _server) = spawn_router(pool.clone()).await;
    let admin = insert_user(&pool, "admin", "admin").await;
    let (token, csrf) = session_for(&pool, admin, "admin").await;
    let http = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&http, "Home").await;
    let gid = create_gateway(&http, hid, "proxy").await;
    let bearer = issue_cred(&http, hid, gid, vec!["report_proxy_events"]).await;
    let (person, device) = device_in_household(&pool, hid).await;
    let context = Uuid::new_v4();
    let instance = Uuid::new_v4();
    let now = Utc::now();

    // worker_session with a real household member and a context is accepted.
    let mut session_event = base_event(device, now);
    session_event["reported_person_id"] = json!(person);
    session_event["identity_assurance"] = json!("worker_session");
    session_event["context_id"] = json!(context);
    // A worker's person-policy decision code is still only its observation.
    session_event["reason_code"] = json!("verified_person_allow");
    let session_batch = batch(
        hid,
        gid,
        instance,
        Uuid::new_v4(),
        vec![session_event.clone()],
    );
    let (status, out) = http.worker_paced(INGEST, &bearer, session_batch).await;
    assert_eq!(status, 200, "session observation failed: {out}");
    assert_eq!(out["inserted"], 1);
    assert_eq!(
        out["identity_provenance"],
        "worker_reported_not_server_verified"
    );
    assert_eq!(out["history_complete"], false);
    assert!(out.get("verified").is_none());

    // A reported person who is not a household member is refused on ingest.
    let mut foreign = session_event.clone();
    foreign["event_id"] = json!(Uuid::new_v4());
    foreign["reported_person_id"] = json!(Uuid::new_v4());
    let foreign_batch = batch(hid, gid, instance, Uuid::new_v4(), vec![foreign]);
    let (status, out) = http.worker_paced(INGEST, &bearer, foreign_batch).await;
    assert_eq!(status, 400, "foreign person must be refused: {out}");
    assert_eq!(
        event_count(&pool, hid).await,
        1,
        "refused batch must not write"
    );

    let (status, page) = http.get(&events_path(hid)).await;
    assert_eq!(status, 200);
    assert_eq!(
        page["identity_provenance"],
        "worker_reported_not_server_verified"
    );
    assert_eq!(page["history_complete"], false);
    let row = &page["events"][0];
    assert_eq!(row["worker_instance_id"], json!(instance));
    assert_eq!(row["gateway_id"], json!(gid));
    let event = &row["event"];
    assert_eq!(event["reported_person_id"], json!(person));
    assert_eq!(event["identity_assurance"], "worker_session");
    assert_eq!(event["context_id"], json!(context));
    assert!(event.get("verified").is_none());
    assert!(event.get("independently_verified").is_none());
    assert!(event.get("query").is_none());
    let row_id = row["id"].as_i64().unwrap();

    let (status, stats) = http.get(&stats_path(hid)).await;
    assert_eq!(status, 200);
    assert_eq!(
        stats["identity_provenance"],
        "worker_reported_not_server_verified"
    );
    assert_eq!(stats["history_complete"], false);
    assert_eq!(stats["counts"]["observed_requests"], 1);

    // Historical rows are immutable worker assertions: no device/person FK.
    sqlx::query("DELETE FROM network_assignments WHERE household_id=$1 AND device_id=$2")
        .bind(hid)
        .bind(device)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM network_devices WHERE household_id=$1 AND id=$2")
        .bind(hid)
        .bind(device)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM network_persons WHERE household_id=$1 AND id=$2")
        .bind(hid)
        .bind(person)
        .execute(&pool)
        .await
        .unwrap();

    let (status, after) = http.get(&events_path(hid)).await;
    assert_eq!(status, 200);
    let rows = after["events"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"].as_i64().unwrap(), row_id);
    assert_eq!(rows[0]["event"]["reported_person_id"], json!(person));
    assert_eq!(rows[0]["event"]["device_id"], json!(device));
    assert_eq!(after["history_complete"], false);
}

#[sqlx::test]
async fn read_filters_cursors_and_bounds(pool: PgPool) {
    let (base, _server) = spawn_router(pool.clone()).await;
    let admin = insert_user(&pool, "admin", "admin").await;
    let (token, csrf) = session_for(&pool, admin, "admin").await;
    let http = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&http, "Home").await;
    let gid = create_gateway(&http, hid, "proxy").await;
    let bearer = issue_cred(&http, hid, gid, vec!["report_proxy_events"]).await;
    let (person, device) = device_in_household(&pool, hid).await;
    let instance = Uuid::new_v4();
    let now = Utc::now();

    let mut first = base_event(device, now - ChronoDuration::minutes(3));
    first["allowed"] = json!(true);
    first["reported_person_id"] = json!(person);
    first["identity_assurance"] = json!("worker_session");
    first["context_id"] = json!(Uuid::new_v4());
    let mut second = base_event(device, now - ChronoDuration::minutes(2));
    second["allowed"] = json!(false);
    second["reason_code"] = json!("safety_baseline_deny");
    second["reported_person_id"] = json!(person);
    second["identity_assurance"] = json!("worker_session");
    second["context_id"] = json!(Uuid::new_v4());
    let third = base_event(device, now - ChronoDuration::minutes(1));
    for (n, event) in [first.clone(), second.clone(), third.clone()]
        .into_iter()
        .enumerate()
    {
        let body = batch(
            hid,
            gid,
            instance,
            Uuid::from_bytes([n as u8 + 1; 16]),
            vec![event],
        );
        let (status, out) = http.worker_paced(INGEST, &bearer, body).await;
        assert_eq!(status, 200, "seed ingest failed: {out}");
    }

    let (status, page) = http.get(&events_path(hid)).await;
    assert_eq!(status, 200);
    assert_eq!(page["events"].as_array().unwrap().len(), 3);
    assert_eq!(page["next_cursor"], Value::Null);
    assert_eq!(page["retained_event_cap"], 5000);
    assert_eq!(page["history_complete"], false);
    // Compare returned timestamps only as ordered strings: Postgres stores
    // microseconds, so an exact nanosecond round-trip is not guaranteed.
    let observed: Vec<&str> = page["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["event"]["observed_at"].as_str().unwrap())
        .collect();
    assert_eq!(observed.len(), 3);
    assert!(
        observed[0] > observed[1] && observed[1] > observed[2],
        "reads must be newest-first"
    );

    // Cursor walks newest-first in bounded pages and terminates.
    let mut seen = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..4 {
        let path = match cursor.clone() {
            Some(c) => format!("{}?limit=1&cursor={}", events_path(hid), c),
            None => format!("{}?limit=1", events_path(hid)),
        };
        let (status, page) = http.get(&path).await;
        assert_eq!(status, 200, "cursor page failed: {page}");
        let rows = page["events"].as_array().unwrap();
        assert!(rows.len() <= 1);
        seen.push(rows[0]["id"].as_i64().unwrap());
        cursor = page["next_cursor"].as_str().map(String::from);
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(seen.len(), 3);
    assert!(
        seen.windows(2).all(|w| w[0] > w[1]),
        "cursor must walk by id DESC"
    );
    assert!(cursor.is_none(), "last page must have no next cursor");

    // Device/person filters.
    let path = format!("{}?device_id={}", events_path(hid), device);
    let (status, filtered) = http.get(&path).await;
    assert_eq!(status, 200, "bounded history query failed: {filtered}");
    assert_eq!(filtered["events"].as_array().unwrap().len(), 3);
    let path = format!("{}?device_id={}", events_path(hid), Uuid::new_v4());
    assert_eq!(
        http.get(&path).await.1["events"].as_array().unwrap().len(),
        0
    );
    let path = format!("{}?person_id={}", events_path(hid), person);
    assert_eq!(
        http.get(&path).await.1["events"].as_array().unwrap().len(),
        2
    );

    // Time-window filters and their bounds.
    let from = (now - ChronoDuration::minutes(5)).to_rfc3339();
    // The API rejects future upper bounds; capture an actual current instant
    // rather than relying on the test running slower than one second.
    let to = Utc::now().to_rfc3339();
    let path = format!(
        "{}?from={}&to={}",
        events_path(hid),
        urlencode(&from),
        urlencode(&to)
    );
    assert_eq!(
        http.get(&path).await.1["events"].as_array().unwrap().len(),
        3
    );
    let reversed = format!(
        "{}?from={}&to={}",
        events_path(hid),
        urlencode(&to),
        urlencode(&(now - ChronoDuration::minutes(5)).to_rfc3339())
    );
    assert_eq!(http.get(&reversed).await.0, 400, "from > to must fail");
    let future = format!(
        "{}?to={}",
        events_path(hid),
        urlencode(&(now + ChronoDuration::minutes(5)).to_rfc3339())
    );
    assert_eq!(http.get(&future).await.0, 400, "future to must fail");
    let ancient = format!(
        "{}?from={}",
        events_path(hid),
        urlencode(&(now - ChronoDuration::days(31)).to_rfc3339())
    );
    assert_eq!(http.get(&ancient).await.0, 400, "31-day window must fail");

    for query in [
        "limit=0",
        "limit=201",
        "limit=abcd",
        "limit=1000",
        "cursor=0",
        "cursor=-1",
        "cursor=abc",
        "cursor=12345678901234567890",
        "device_id=not-a-uuid",
        "person_id=not-a-uuid",
        "from=not-a-time",
        "offset=10",
    ] {
        let (status, response) = http.get(&format!("{}?{}", events_path(hid), query)).await;
        assert_eq!(status, 400, "{query} must be refused: {response}");
    }
    for query in ["limit=0", "from=not-a-time", "window=24h"] {
        assert_eq!(
            http.get(&format!("{}?{}", stats_path(hid), query)).await.0,
            400,
            "{query} must be refused on stats"
        );
    }

    // Stats counts and filters are the same server-owned observations.
    let (status, stats) = http.get(&stats_path(hid)).await;
    assert_eq!(status, 200);
    assert_eq!(stats["counts"]["observed_requests"], 3);
    assert_eq!(stats["counts"]["allowed"], 2);
    assert_eq!(stats["counts"]["denied"], 1);
    assert_eq!(stats["counts"]["plain_http"], 3);
    assert_eq!(stats["counts"]["inspected_https"], 0);
    assert!(stats["counts"]["last_seen"].is_string());
    let path = format!("{}?person_id={}", stats_path(hid), Uuid::new_v4());
    assert_eq!(http.get(&path).await.1["counts"]["observed_requests"], 0);
}

#[sqlx::test]
async fn retention_shortening_idle_prune_and_resource_caps(pool: PgPool) {
    let (base, _server) = spawn_router(pool.clone()).await;
    let admin = insert_user(&pool, "admin", "admin").await;
    let (token, csrf) = session_for(&pool, admin, "admin").await;
    let http = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&http, "Home").await;
    let gid = create_gateway(&http, hid, "proxy").await;
    let bearer = issue_cred(&http, hid, gid, vec!["report_proxy_events"]).await;
    let (_, device) = device_in_household(&pool, hid).await;
    let instance = Uuid::new_v4();
    let now = Utc::now();

    // A saved policy longer than a day governs retention; a worker cannot
    // raise it through the request body.
    publish_policy(&pool, hid, 1, 2 * 24 * 3600).await;
    let old = base_event(device, now - ChronoDuration::hours(2));
    let old_batch = batch(hid, gid, instance, Uuid::new_v4(), vec![old]);
    let (status, out) = http.worker_paced(INGEST, &bearer, old_batch).await;
    assert_eq!(status, 200, "old-but-in-window ingest failed: {out}");
    let fresh = batch(
        hid,
        gid,
        instance,
        Uuid::new_v4(),
        vec![base_event(device, now)],
    );
    assert_eq!(http.worker_paced(INGEST, &bearer, fresh).await.0, 200);
    let (status, page) = http.get(&events_path(hid)).await;
    assert_eq!(status, 200);
    assert_eq!(page["retention_secs"], 2 * 24 * 3600);
    assert_eq!(page["events"].as_array().unwrap().len(), 2);

    // A later, shorter setting prunes the old row on the next read/write.
    publish_policy(&pool, hid, 2, 3600).await;
    let (status, page) = http.get(&events_path(hid)).await;
    assert_eq!(status, 200);
    assert_eq!(page["retention_secs"], 3600);
    assert_eq!(
        page["events"].as_array().unwrap().len(),
        1,
        "old row pruned"
    );
    assert_eq!(page["history_complete"], false);

    // Idle-household sweep removes expired rows and receipts that no request
    // touched. Use controlled SQL, not a giant HTTP loop.
    let hex = |n: usize| -> String { format!("{:0>64}", format!("{:x}", n)) };
    sqlx::query(
        "INSERT INTO network_proxy_events (household_id,gateway_id,event_id,device_id,reported_person_id,worker_instance_id,observed_at,received_at,expires_at,payload,payload_sha256) VALUES ($1,$2,$3,$4,NULL,$5,NOW()-interval '2 hours',NOW()-interval '2 hours',NOW()-interval '1 hour','{\"allowed\":true}'::jsonb,$6)",
    )
    .bind(hid)
    .bind(gid)
    .bind(Uuid::new_v4())
    .bind(device)
    .bind(instance)
    .bind(hex(1))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO network_proxy_event_batches (household_id,gateway_id,batch_id,body_sha256,event_count,inserted_count,received_at,expires_at) VALUES ($1,$2,$3,$4,1,1,NOW()-interval '2 hours',NOW()-interval '1 hour')",
    )
    .bind(hid)
    .bind(gid)
    .bind(Uuid::new_v4())
    .bind(hex(2))
    .execute(&pool)
    .await
    .unwrap();
    let removed = super::prune_proxy_events(&pool).await.unwrap();
    assert!(
        removed >= 2,
        "idle prune must remove expired rows: {removed}"
    );
    assert_eq!(event_count(&pool, hid).await, 1);
    assert_eq!(batch_count(&pool, hid).await, 2);

    // Per-tick resource cap: 5,000 events and 1,000 receipts at a time. Seed
    // a separate household so no live row can be affected by the sweep.
    let hid2 = create_household(&http, "Cap").await;
    sqlx::query(
        "INSERT INTO network_proxy_events (household_id,gateway_id,event_id,device_id,reported_person_id,worker_instance_id,observed_at,received_at,expires_at,payload,payload_sha256)
         SELECT $1,$2,gen_random_uuid(),$3,NULL,$4,NOW()-interval '8 days',NOW()-interval '8 days',NOW()-interval '7 days 23 hours','{\"allowed\":true}'::jsonb,md5(gen_random_uuid()::text)||md5(gen_random_uuid()::text)
         FROM generate_series(1,5002)",
    )
    .bind(hid2)
    .bind(gid)
    .bind(device)
    .bind(instance)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO network_proxy_event_batches (household_id,gateway_id,batch_id,body_sha256,event_count,inserted_count,received_at,expires_at)
         SELECT $1,$2,gen_random_uuid(),md5(gen_random_uuid()::text)||md5(gen_random_uuid()::text),1,1,NOW()-interval '8 days',NOW()-interval '7 days 23 hours'
         FROM generate_series(1,1002)",
    )
    .bind(hid2)
    .bind(gid)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(event_count(&pool, hid2).await, 5002);
    assert_eq!(batch_count(&pool, hid2).await, 1002);
    let first_tick = super::prune_proxy_events(&pool).await.unwrap();
    assert_eq!(first_tick, 6000, "one tick is bounded to 5000+1000");
    assert_eq!(event_count(&pool, hid2).await, 2);
    assert_eq!(batch_count(&pool, hid2).await, 2);
    let second_tick = super::prune_proxy_events(&pool).await.unwrap();
    assert_eq!(second_tick, 4, "the remainder is removed on the next tick");
    assert_eq!(super::prune_proxy_events(&pool).await.unwrap(), 0);
}

#[sqlx::test]
async fn router_recreate_retains_rows_but_never_claims_complete_history(pool: PgPool) {
    let (base, server) = spawn_router(pool.clone()).await;
    let admin = insert_user(&pool, "admin", "admin").await;
    let (token, csrf) = session_for(&pool, admin, "admin").await;
    let http = Http::new(&base, token.clone(), csrf.clone());
    let hid = bootstrap_as(&http, "Home").await;
    let gid = create_gateway(&http, hid, "proxy").await;
    let bearer = issue_cred(&http, hid, gid, vec!["report_proxy_events"]).await;
    let (_, device) = device_in_household(&pool, hid).await;
    let body = batch(
        hid,
        gid,
        Uuid::new_v4(),
        Uuid::new_v4(),
        vec![base_event(device, Utc::now())],
    );
    assert_eq!(http.worker_paced(INGEST, &bearer, body).await.0, 200);
    let (status, before) = http.get(&events_path(hid)).await;
    assert_eq!(status, 200);
    let row_id = before["events"][0]["id"].as_i64().unwrap();
    let event_id = before["events"][0]["event"]["event_id"].clone();

    // Tear down the whole router and build a new one over the same database.
    drop(server);
    let (base2, _server2) = spawn_router(pool.clone()).await;
    let http2 = Http::new(&base2, token, csrf);
    let (status, after) = http2.get(&events_path(hid)).await;
    assert_eq!(status, 200, "read after router recreate failed: {after}");
    let rows = after["events"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "durable rows survive a router recreate");
    assert_eq!(rows[0]["id"].as_i64().unwrap(), row_id);
    assert_eq!(rows[0]["event"]["event_id"], event_id);
    assert_eq!(after["history_complete"], false);
    assert_eq!(
        after["identity_provenance"],
        "worker_reported_not_server_verified"
    );
    assert_eq!(
        http2.get(&stats_path(hid)).await.1["history_complete"],
        false
    );
}

/// Maintained encoding for RFC3339 query bounds used by the real HTTP client.
fn urlencode(raw: &str) -> String {
    urlencoding::encode(raw).into_owned()
}

#[sqlx::test]
async fn receipt_cap_preserves_newer_cross_gateway_batch_id_collision(pool: PgPool) {
    let (base, _server) = spawn_router(pool.clone()).await;
    let admin = insert_user(&pool, "admin", "admin").await;
    let (token, csrf) = session_for(&pool, admin, "admin").await;
    let http = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&http, "Home").await;
    let old_gateway = create_gateway(&http, hid, "proxy").await;
    let new_gateway = create_gateway(&http, hid, "proxy").await;
    let collision = Uuid::new_v4();
    sqlx::query("INSERT INTO network_proxy_event_batches (household_id,gateway_id,batch_id,body_sha256,event_count,inserted_count,received_at,expires_at) VALUES ($1,$2,$4,repeat('a',64),1,1,NOW()-interval '10 minutes',NOW()+interval '1 day'),($1,$3,$4,repeat('b',64),1,1,NOW(),NOW()+interval '1 day')")
        .bind(hid).bind(old_gateway).bind(new_gateway).bind(collision).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO network_proxy_event_batches (household_id,gateway_id,batch_id,body_sha256,event_count,inserted_count,received_at,expires_at) SELECT $1,$2,gen_random_uuid(),repeat('c',64),1,1,NOW()-interval '2 minutes',NOW()+interval '1 day' FROM generate_series(1,999)")
        .bind(hid).bind(old_gateway).execute(&pool).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    super::db::lock_household(&mut tx, hid).await.unwrap();
    super::proxy_events_db::prune(&mut tx, hid, Utc::now(), 604800)
        .await
        .unwrap();
    assert!(
        super::proxy_events_db::receipt(&mut tx, hid, old_gateway, collision)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        super::proxy_events_db::receipt(&mut tx, hid, new_gateway, collision)
            .await
            .unwrap()
            .is_some()
    );
    tx.commit().await.unwrap();
    assert_eq!(batch_count(&pool, hid).await, 1000);
}
