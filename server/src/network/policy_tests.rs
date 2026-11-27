//! Real-database tests for the versioned-policy / desired-assignment / scoped
//! worker-retrieval slice. Each `#[sqlx::test]` gets a fresh migrated database;
//! the harness mounts the admin API behind real session + CSRF middleware and
//! the worker routes at the top level, exactly like `app::router`.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use axum::middleware::from_fn_with_state;
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use reqwest::RequestBuilder;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::policy_dto::PolicyDraft;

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
    let token = format!("policy-tok-{label}-{}", Uuid::new_v4());
    let csrf = format!("policy-csrf-{label}");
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

async fn spawn_router(pool: PgPool) -> (String, JoinHandle<()>) {
    let state = crate::test_support::app_state(pool);
    let api = Router::new()
        .merge(super::routes())
        .merge(crate::platform::routes())
        .layer(from_fn_with_state(state.clone(), crate::auth::require_auth));
    let app = Router::new()
        .nest("/api", api)
        .merge(super::worker_routes())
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

    fn builder(&self, method: reqwest::Method, path: &str) -> RequestBuilder {
        self.client
            .request(method, format!("{}{}", self.base, path))
            .header("cookie", format!("session={}", self.token))
            .header("x-csrf-token", self.csrf.clone())
            .header("content-type", "application/json")
            .timeout(Duration::from_secs(20))
    }

    async fn send(builder: RequestBuilder) -> (u16, Value) {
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

    async fn put(&self, path: &str, body: Value) -> (u16, Value) {
        Self::send(self.builder(reqwest::Method::PUT, path).json(&body)).await
    }

    async fn delete(&self, path: &str) -> (u16, Value) {
        Self::send(self.builder(reqwest::Method::DELETE, path)).await
    }
}

struct Worker {
    base: String,
    client: reqwest::Client,
    bearer: String,
}

impl Worker {
    fn new(base: &str, bearer: String) -> Self {
        Self {
            base: base.to_string(),
            client: reqwest::Client::new(),
            bearer,
        }
    }

    async fn read(&self, body: Value) -> (u16, Value) {
        let response = self
            .client
            .post(format!("{}/worker/network/policy/read", self.base))
            .header("authorization", self.bearer.clone())
            .header("content-type", "application/json")
            .json(&body)
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .unwrap();
        let status = response.status().as_u16();
        let json = response.json::<Value>().await.unwrap_or(Value::Null);
        (status, json)
    }
}

async fn bootstrap_as(http: &Http, name: &str) -> Uuid {
    let (status, body) = http
        .post("/api/network/bootstrap", json!({ "name": name }))
        .await;
    assert_eq!(status, 200, "bootstrap failed: {body}");
    Uuid::parse_str(body["household_id"].as_str().unwrap()).unwrap()
}

async fn create_household(http: &Http, name: &str) -> Uuid {
    let (status, body) = http
        .post("/api/network/households", json!({ "name": name }))
        .await;
    assert_eq!(status, 200, "household create failed: {body}");
    Uuid::parse_str(body["household_id"].as_str().unwrap()).unwrap()
}

async fn grant_admin(owner: &Http, hid: Uuid, user_id: Uuid) {
    let (status, body) = owner
        .post(
            &format!("/api/network/households/{hid}/grants"),
            json!({ "user_id": user_id, "grant": "network_admin" }),
        )
        .await;
    assert_eq!(status, 200, "grant failed: {body}");
}

async fn create_gateway(http: &Http, hid: Uuid, kind: &str, label: &str) -> Uuid {
    let (status, body) = http
        .post(
            &format!("/api/network/households/{hid}/gateways"),
            json!({ "kind": kind, "label": label }),
        )
        .await;
    assert_eq!(status, 200, "gateway create failed: {body}");
    Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
}

async fn issue(http: &Http, hid: Uuid, gid: Uuid, body: Value) -> (Uuid, String) {
    let (status, body) = http
        .post(
            &format!("/api/network/households/{hid}/gateways/{gid}/credentials"),
            body,
        )
        .await;
    assert_eq!(status, 200, "credential issue failed: {body}");
    let id = Uuid::parse_str(body["credential_id"].as_str().unwrap()).unwrap();
    let token = body["token"].as_str().unwrap().to_string();
    (id, token)
}

fn policy_body() -> Value {
    json!({
        "baseline": [
            {
                "id": "safety-malware",
                "effect": "deny",
                "matcher": { "domain_suffix": "malware.example" },
                "schedule": null,
                "reason": "safety baseline"
            }
        ],
        "device_profiles": {
            "family": [
                {
                    "id": "family-social",
                    "effect": "deny",
                    "matcher": { "domain_suffix": "social.example" },
                    "schedule": {
                        "weekdays": [0, 1, 2, 3, 4, 5, 6],
                        "start_minute": 0,
                        "end_minute": 1440,
                        "timezone": "Australia/Sydney"
                    },
                    "reason": "family profile"
                }
            ]
        },
        "person_rules": {},
        "exceptions": [],
        "default_effect": "deny",
        "timezone": "Australia/Sydney",
        "stale_after_secs": 3600,
        "event_retention_secs": 86400
    })
}

async fn publish(http: &Http, hid: Uuid, mut body: Value) -> (u16, Value) {
    if body.get("expected_revision").is_none() {
        body["expected_revision"] = Value::Null;
    }
    http.post(&format!("/api/network/households/{hid}/policies"), body)
        .await
}

fn read_body(hid: Uuid, gid: Uuid, kind: &str) -> Value {
    json!({
        "audience": "vantyr-gateway-worker",
        "command": "read_policy",
        "household_id": hid,
        "gateway_id": gid,
        "kind": kind
    })
}

fn draft_from(value: Value) -> PolicyDraft {
    serde_json::from_value(value).expect("test body is a valid typed draft")
}

// ─── Explicit disable helpers ────────────────────────────────────────────────

fn disable_body(source_revision: u64, expected_revision: u64) -> Value {
    json!({
        "expected_revision": expected_revision,
        "source_revision": source_revision,
        "intent": "disable_managed_device_profile_selection"
    })
}

async fn disable(http: &Http, hid: Uuid, body: Value) -> (u16, Value) {
    http.post(
        &format!("/api/network/households/{hid}/policies/disable-device-profiles"),
        body,
    )
    .await
}

async fn stored_policy(pool: &PgPool, hid: Uuid, revision: i64) -> vantyr_network_policy::Policy {
    let bytes: Vec<u8> = sqlx::query_scalar(
        "SELECT body FROM network_policies WHERE household_id = $1 AND revision = $2",
    )
    .bind(hid)
    .bind(revision)
    .fetch_one(pool)
    .await
    .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn audit_count(pool: &PgPool, hid: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*)::bigint FROM network_audit WHERE household_id = $1")
        .bind(hid)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn policy_count(pool: &PgPool, hid: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*)::bigint FROM network_policies WHERE household_id = $1")
        .bind(hid)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A distinct legacy body so a historical disable has visibly different
/// content from the managed head (not just a different assignment block).
fn distinct_legacy_body() -> Value {
    let mut body = policy_body();
    body["baseline"][0]["id"] = json!("legacy-baseline-only");
    body["baseline"][0]["reason"] = json!("legacy safety baseline");
    body["timezone"] = json!("UTC");
    body["device_profiles"]["legacy-profile"] = json!([{
        "id": "legacy-deny",
        "effect": "deny",
        "matcher": { "domain_suffix": "legacy.example" },
        "schedule": null,
        "reason": "legacy profile"
    }]);
    body
}

// ─── Managed device-profile assignments ──────────────────────────────────────

fn by_device_json(entries: &[(Uuid, &str)]) -> Value {
    let mut map = serde_json::Map::new();
    for (id, profile) in entries {
        map.insert(id.to_string(), Value::String((*profile).to_string()));
    }
    Value::Object(map)
}

fn managed_body(by_device: Value, fallback: &str) -> Value {
    let mut body = policy_body();
    // An assigned profile may carry an allow; the fallback stays deny-only.
    body["device_profiles"]["kids"] = json!([{
        "id": "kids-allow",
        "effect": "allow",
        "matcher": { "domain_suffix": "kids.example" },
        "schedule": null,
        "reason": "kids profile"
    }]);
    body["device_profile_assignments"] = json!({
        "by_device": by_device,
        "fallback_profile": fallback
    });
    body
}

async fn create_device(http: &Http, hid: Uuid, key: &str) -> Uuid {
    let (status, body) = http
        .post(
            &format!("/api/network/households/{hid}/devices"),
            json!({ "canonical_key": key, "label": "Managed device", "device_type": "tv" }),
        )
        .await;
    assert_eq!(status, 200, "device create failed: {body}");
    Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
}

async fn assign_and_read(http: &Http, base: &str, hid: Uuid, revision: u64) -> (Uuid, Worker) {
    let gid = create_gateway(http, hid, "dns", "DNS").await;
    let (_cid, token) = issue(http, hid, gid, json!({ "commands": ["read_policy"] })).await;
    let (status, body) = http
        .put(
            &format!("/api/network/households/{hid}/gateways/{gid}/desired-policy"),
            json!({ "revision": revision }),
        )
        .await;
    assert_eq!(status, 200, "desired set failed: {body}");
    (gid, Worker::new(base, token))
}

// ─── Admin authorization / CSRF / household scoping ─────────────────────────

#[sqlx::test]
async fn platform_role_without_scope_and_missing_csrf_are_denied(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let operator = insert_user(&pool, "op", "operator").await;
    let other_admin = insert_user(&pool, "other", "admin").await;
    let (ot, oc) = session_for(&pool, operator, "op").await;
    let (bt, bc) = session_for(&pool, other_admin, "other").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let op = Http::new(&base, ot, oc);
    let other = Http::new(&base, bt, bc);
    let hid = bootstrap_as(&admin, "Home").await;

    let path = format!("/api/network/households/{hid}/policies");
    // Platform role alone never implies a network grant.
    assert_eq!(op.get(&path).await.0, 403);
    assert_eq!(other.get(&path).await.0, 403);
    assert_eq!(op.post(&path, policy_body()).await.0, 403);
    assert_eq!(other.post(&path, policy_body()).await.0, 403);

    // Even a granted user needs a valid CSRF token for a mutating request.
    grant_admin(&admin, hid, operator).await;
    let missing = op
        .client
        .post(format!("{base}{path}"))
        .header("cookie", format!("session={}", op.token))
        .header("content-type", "application/json")
        .json(&policy_body())
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status().as_u16(), 403, "CSRF is required");
    handle.abort();
}

#[sqlx::test]
async fn foreign_household_ids_never_read_or_write(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let stranger = insert_user(&pool, "stranger", "operator").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let (st, sc) = session_for(&pool, stranger, "stranger").await;
    let admin = Http::new(&base, at, ac);
    let stranger_http = Http::new(&base, st, sc);
    let hid_a = bootstrap_as(&admin, "A").await;
    let hid_b = create_household(&admin, "B").await;
    let gid_b = create_gateway(&admin, hid_b, "dns", "B DNS").await;

    let (status, _) = publish(&admin, hid_a, policy_body()).await;
    assert_eq!(status, 200);

    // B's admin grant cannot use it against A; a stranger has no grant at all.
    assert_eq!(
        stranger_http
            .get(&format!("/api/network/households/{hid_a}/policies"))
            .await
            .0,
        403
    );
    // A's gateway id is not a B scope: 403/404, never a foreign-row disclosure.
    assert_eq!(
        admin
            .get(&format!(
                "/api/network/households/{hid_a}/gateways/{gid_b}/desired-policy"
            ))
            .await
            .0,
        404
    );
    handle.abort();
}

// ─── Monotonic revisions, stale tokens, rollback ────────────────────────────

#[sqlx::test]
async fn concurrent_publish_allocates_distinct_monotonic_revisions(pool: PgPool) {
    let owner = insert_user(&pool, "owner", "admin").await;
    // Bootstrap directly so this test only needs the service layer.
    let hid = super::service::bootstrap_default_household(
        &pool,
        &crate::http::AuthUser {
            dashboard_session_id: None,
            user_id: owner,
            username: "owner".into(),
            role: "admin".into(),
            display_name: String::new(),
            display_icon: None,
            csrf_token: "x".into(),
        },
        "Home",
        "Australia/Sydney",
    )
    .await
    .unwrap();

    let mut tasks = Vec::new();
    for _ in 0..6 {
        let p = pool.clone();
        let d = draft_from(policy_body());
        tasks.push(tokio::spawn(async move {
            super::policy_service::publish(&p, owner, hid, d, Utc::now())
                .await
                .map(|r| r.revision)
        }));
    }
    let results = tokio::time::timeout(
        Duration::from_secs(20),
        futures_util::future::join_all(tasks),
    )
    .await
    .expect("publish deadlock");
    let mut revisions: Vec<u64> = results
        .into_iter()
        .map(|r| r.expect("publish task"))
        .map(|r| r.expect("publish ok"))
        .collect();
    revisions.sort_unstable();
    assert_eq!(
        revisions,
        vec![1, 2, 3, 4, 5, 6],
        "revisions are unique and monotonic"
    );

    let rows = super::policy_db::list_versions(&pool, hid, 50, 0)
        .await
        .unwrap();
    assert_eq!(rows.len(), 6, "history retains every version at this bound");
    assert_eq!(rows[0].revision, 6);
}

#[sqlx::test]
async fn stale_expected_revision_is_409_and_rollback_creates_new_revision(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let hid = bootstrap_as(&admin, "Home").await;

    assert_eq!(publish(&admin, hid, policy_body()).await.0, 200);
    // Correct token advances; stale token is refused without touching storage.
    let mut with_token = policy_body();
    with_token["expected_revision"] = json!(1);
    let (status, body) = publish(&admin, hid, with_token).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["revision"], 2);
    let mut stale = policy_body();
    stale["expected_revision"] = json!(1);
    assert_eq!(publish(&admin, hid, stale).await.0, 409);

    // A caller-supplied revision/household is an unknown field -> typed 400.
    let mut forged = policy_body();
    forged["revision"] = json!(99);
    forged["household_id"] = json!(Uuid::new_v4());
    assert_eq!(publish(&admin, hid, forged).await.0, 400);

    // Rollback copies revision 1 content into a NEW revision 3, keeping history.
    let (status, body) = admin
        .post(
            &format!("/api/network/households/{hid}/policies/rollback"),
            json!({ "source_revision": 1 }),
        )
        .await;
    assert_eq!(status, 200, "rollback failed: {body}");
    assert_eq!(body["revision"], 3);
    assert_eq!(body["status"], "saved");
    let rows = super::policy_db::list_versions(&pool, hid, 50, 0)
        .await
        .unwrap();
    assert_eq!(rows.len(), 3);
    let rolled_back = rows.iter().find(|r| r.revision == 3).unwrap();
    assert_eq!(rolled_back.source_kind, "rollback");
    assert_eq!(rolled_back.rolled_back_from_revision, Some(1));
    assert_eq!(
        rows.iter().find(|r| r.revision == 1).unwrap().published_by,
        Some(owner)
    );
    handle.abort();
}

// ─── Desired assignment ──────────────────────────────────────────────────────

#[sqlx::test]
async fn desired_assignment_is_saved_only_and_foreign_refs_deny(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let hid = bootstrap_as(&admin, "Home").await;
    let other_hid = create_household(&admin, "Other").await;
    let dns_gid = create_gateway(&admin, hid, "dns", "DNS").await;
    let proxy_gid = create_gateway(&admin, hid, "proxy", "Proxy").await;
    // A revision that only exists in the OTHER household is not a valid
    // desired ref in this one: the assignment is scoped by household first.
    publish(&admin, other_hid, policy_body()).await;
    let path = format!("/api/network/households/{hid}/gateways/{dns_gid}/desired-policy");
    assert_eq!(
        admin.put(&path, json!({ "revision": 1 })).await.0,
        404,
        "foreign/unknown revision is denied in this household"
    );

    publish(&admin, hid, policy_body()).await;
    assert_eq!(admin.put(&path, json!({ "revision": 1 })).await.0, 200);
    let foreign = admin.put(&path, json!({ "revision": 99 })).await;
    assert_eq!(foreign.0, 404, "unknown revision in this household is 404");

    let (status, body) = admin.get(&path).await;
    assert_eq!(status, 200);
    assert_eq!(body["desired"]["revision"], 1);
    assert_eq!(body["desired"]["kind"], "dns");
    // No applied/enforced state is exposed by the saved assignment.
    let text = serde_json::to_string(&body).unwrap();
    assert!(!text.contains("applied"));
    assert!(!text.contains("enforced"));

    // The gateway's own stored kind wins; a proxy gateway has kind proxy.
    let proxy_path = format!("/api/network/households/{hid}/gateways/{proxy_gid}/desired-policy");
    assert_eq!(
        admin.put(&proxy_path, json!({ "revision": 1 })).await.0,
        200
    );
    let (_, body) = admin.get(&proxy_path).await;
    assert_eq!(body["desired"]["kind"], "proxy");
    handle.abort();
}

// ─── Worker retrieval scope ──────────────────────────────────────────────────

#[sqlx::test]
async fn worker_read_requires_explicit_scope_and_no_implicit_upgrade(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let hid = bootstrap_as(&admin, "Home").await;
    let gid = create_gateway(&admin, hid, "dns", "DNS").await;
    let (_hb_id, heartbeat_token) = issue(&admin, hid, gid, json!({})).await;
    let (scope_id, scope_token) = issue(
        &admin,
        hid,
        gid,
        json!({ "commands": ["heartbeat", "read_policy"] }),
    )
    .await;

    // Default issuance stays heartbeat-only; the scoped one carries both.
    let (_, list) = admin
        .get(&format!(
            "/api/network/households/{hid}/gateways/{gid}/credentials"
        ))
        .await;
    let cmds = |id: Uuid| -> Vec<String> {
        list["credentials"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"].as_str() == Some(&id.to_string()))
            .unwrap()["allowed_commands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(cmds(_hb_id), vec!["heartbeat"]);
    assert_eq!(cmds(scope_id), vec!["heartbeat", "read_policy"]);

    let (status, _) = publish(&admin, hid, policy_body()).await;
    assert_eq!(status, 200);
    admin
        .put(
            &format!("/api/network/households/{hid}/gateways/{gid}/desired-policy"),
            json!({ "revision": 1 }),
        )
        .await;

    // Heartbeat-only credential cannot read, even though a policy is assigned.
    let hb = Worker::new(&base, heartbeat_token.clone());
    assert_eq!(hb.read(read_body(hid, gid, "dns")).await.0, 401);

    // Explicitly scoped credential can read its OWN assigned policy.
    let worker = Worker::new(&base, scope_token);
    let (status, body) = worker.read(read_body(hid, gid, "dns")).await;
    assert_eq!(status, 200, "scoped read failed: {body}");
    assert_eq!(body["revision"], 1);
    assert_eq!(body["schema_version"], 1);
    assert_eq!(
        body["original_published_at"].as_str().unwrap(),
        body["policy"]["published_at"].as_str().unwrap()
    );
    assert_eq!(body["policy"]["default_effect"], "deny");
    assert_eq!(
        body["policy"]["baseline"][0]["matcher"]["domain_suffix"],
        "malware.example"
    );
    let checksum = body["body_sha256"].as_str().unwrap();
    assert_eq!(checksum.len(), 64);
    // Digest is of the exact stored canonical bytes, not a fresh signature.
    let stored: Vec<u8> = sqlx::query_scalar(
        "SELECT body FROM network_policies WHERE household_id = $1 AND revision = 1",
    )
    .bind(hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    let policy: vantyr_network_policy::Policy = serde_json::from_slice(&stored).unwrap();
    let canonical = super::policy_dto::canonical_bytes(&policy).unwrap();
    assert_eq!(checksum, crate::auth::secrets::sha256_hex_bytes(&canonical));
    let text = serde_json::to_string(&body).unwrap();
    for forbidden in ["applied", "enforced", "token", "secret_hash", "signature"] {
        assert!(
            !text.contains(forbidden),
            "response leaks {forbidden}: {text}"
        );
    }

    // Legacy heartbeat still works with the default credential (back compat).
    let hb_body = json!({
        "audience": "vantyr-gateway-worker",
        "command": "heartbeat",
        "household_id": hid,
        "gateway_id": gid,
        "kind": "dns",
        "capabilities": ["dns", "heartbeat"]
    });
    assert_eq!(
        hb.client
            .post(format!("{base}/worker/network/gateway/heartbeat"))
            .header("authorization", heartbeat_token.clone())
            .json(&hb_body)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        200
    );
    handle.abort();
}

#[sqlx::test]
async fn revoked_expired_wrong_kind_and_unassigned_reads_fail(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let hid = bootstrap_as(&admin, "Home").await;
    let dns = create_gateway(&admin, hid, "dns", "DNS").await;
    let proxy = create_gateway(&admin, hid, "proxy", "Proxy").await;
    let (cid, token) = issue(&admin, hid, dns, json!({ "commands": ["read_policy"] })).await;
    publish(&admin, hid, policy_body()).await;

    // No assignment yet -> scoped 404, not a proof of foreign existence.
    let worker = Worker::new(&base, token.clone());
    assert_eq!(worker.read(read_body(hid, dns, "dns")).await.0, 404);

    admin
        .put(
            &format!("/api/network/households/{hid}/gateways/{dns}/desired-policy"),
            json!({ "revision": 1 }),
        )
        .await;

    // Wrong kind claim against the same credential is refused.
    assert_eq!(worker.read(read_body(hid, dns, "proxy")).await.0, 401);
    // Wrong gateway id cannot widen the credential's own scope.
    assert_eq!(worker.read(read_body(hid, proxy, "dns")).await.0, 401);
    // Dashboard cookie can never authenticate a worker route.
    let cookie_only = admin
        .client
        .post(format!("{base}/worker/network/policy/read"))
        .header("cookie", format!("session={}", admin.token))
        .json(&read_body(hid, dns, "dns"))
        .send()
        .await
        .unwrap();
    assert_eq!(cookie_only.status().as_u16(), 401);

    // Expiry is rechecked from the locked row on every read. Keep the
    // `expires_at > issued_at` CHECK satisfied while forcing an expired row.
    sqlx::query(
        "UPDATE network_gateway_credentials
         SET issued_at = NOW() - interval '2 hours', expires_at = NOW() - interval '1 hour'
         WHERE id = $1",
    )
    .bind(cid)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(worker.read(read_body(hid, dns, "dns")).await.0, 401);
    sqlx::query(
        "UPDATE network_gateway_credentials
         SET issued_at = NOW() - interval '1 hour', expires_at = NOW() + interval '1 hour'
         WHERE id = $1",
    )
    .bind(cid)
    .execute(&pool)
    .await
    .unwrap();
    // Revocation takes effect immediately (same connection-scoped lookup).
    assert_eq!(
        admin
            .delete(&format!(
                "/api/network/households/{hid}/gateways/{dns}/credentials/{cid}"
            ))
            .await
            .0,
        200
    );
    assert_eq!(worker.read(read_body(hid, dns, "dns")).await.0, 401);
    handle.abort();
}

#[sqlx::test]
async fn bounded_history_keeps_pinned_versions_and_never_claims_enforcement(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let hid = bootstrap_as(&admin, "Home").await;
    let gid = create_gateway(&admin, hid, "dns", "DNS").await;
    let (_cid, token) = issue(&admin, hid, gid, json!({ "commands": ["read_policy"] })).await;

    // Pin revision 1 while it still exists, then publish far beyond the cap.
    assert_eq!(publish(&admin, hid, policy_body()).await.0, 200);
    assert_eq!(
        admin
            .put(
                &format!("/api/network/households/{hid}/gateways/{gid}/desired-policy"),
                json!({ "revision": 1 }),
            )
            .await
            .0,
        200
    );
    let extra = super::policy_dto::MAX_POLICY_HISTORY as u64 + 6;
    for _ in 0..extra {
        assert_eq!(publish(&admin, hid, policy_body()).await.0, 200);
    }
    let mut current = extra + 1;
    // Rolling back the current head repeatedly must not pin an unlimited
    // chain of predecessor payloads. Provenance survives as revision metadata.
    for _ in 0..40 {
        let (status, body) = admin
            .post(
                &format!("/api/network/households/{hid}/policies/rollback"),
                json!({ "source_revision": current, "expected_revision": current }),
            )
            .await;
        assert_eq!(status, 200, "rollback failed: {body}");
        current += 1;
        assert_eq!(body["revision"], current);
    }

    let rows = super::policy_db::list_versions(&pool, hid, 1000, 0)
        .await
        .unwrap();
    let revisions: Vec<i64> = rows.iter().map(|r| r.revision).collect();
    assert!(
        revisions.contains(&1),
        "pinned desired revision survives pruning"
    );
    assert!(
        revisions.contains(&(current as i64)),
        "current revision is never pruned"
    );
    assert!(
        revisions.len() <= super::policy_dto::MAX_POLICY_HISTORY as usize + 1,
        "history is bounded: got {} rows",
        revisions.len()
    );
    // Count is reported, not only a paginated slice.
    let (status, body) = admin
        .get(&format!("/api/network/households/{hid}/policies"))
        .await;
    assert_eq!(status, 200);
    assert_eq!(body["count"].as_u64().unwrap() as usize, revisions.len());

    // The fetched policy still carries no enforcement/ack claim, and no ack
    // or apply route exists in this slice.
    let worker = Worker::new(&base, token);
    let (status, body) = worker.read(read_body(hid, gid, "dns")).await;
    assert_eq!(status, 200);
    let text = serde_json::to_string(&body).unwrap();
    assert!(!text.contains("\"applied\""));
    assert!(!text.contains("\"enforced\""));
    for path in [
        format!("/api/network/households/{hid}/policies/1/apply"),
        format!("/api/network/households/{hid}/gateways/{gid}/ack"),
    ] {
        assert_eq!(admin.post(&path, json!({})).await.0, 404);
    }
    handle.abort();
}

// ─── Managed assignments: enable, CAS, unassign-all, digest ──────────────────

#[sqlx::test]
async fn managed_assignments_publish_read_digest_and_cas(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let hid = bootstrap_as(&admin, "Home").await;
    let device = create_device(&admin, hid, "managed-device-one").await;

    // First revision: current head is 0, so no CAS token is needed to enable.
    let mut first = managed_body(by_device_json(&[(device, "kids")]), "family");
    first["expected_revision"] = Value::Null;
    let (status, body) = publish(&admin, hid, first).await;
    assert_eq!(status, 200, "managed publish failed: {body}");
    assert_eq!(body["revision"], 1);

    let (gid, worker) = assign_and_read(&admin, &base, hid, 1).await;
    let (status, read) = worker.read(read_body(hid, gid, "dns")).await;
    assert_eq!(status, 200, "scoped read failed: {read}");
    assert_eq!(
        read["policy"]["device_profile_assignments"]["by_device"][device.to_string()],
        "kids"
    );
    assert_eq!(
        read["policy"]["device_profile_assignments"]["fallback_profile"],
        "family"
    );
    let policy: vantyr_network_policy::Policy =
        serde_json::from_value(read["policy"].clone()).unwrap();
    let canonical = super::policy_dto::canonical_bytes(&policy).unwrap();
    assert_eq!(
        read["body_sha256"],
        crate::auth::secrets::sha256_hex_bytes(&canonical)
    );
    let text = serde_json::to_string(&read).unwrap();
    for forbidden in ["applied", "enforced", "token", "secret_hash"] {
        assert!(!text.contains(forbidden), "read leaks {forbidden}");
    }

    // Empty map with a matching token is an explicit unassign-all, not a
    // disable: the managed block stays and devices resolve to fallback.
    let mut unassign = managed_body(by_device_json(&[]), "family");
    unassign["expected_revision"] = json!(1);
    let (status, body) = publish(&admin, hid, unassign).await;
    assert_eq!(status, 200, "unassign-all failed: {body}");
    assert_eq!(body["revision"], 2);
    let (status, _) = admin
        .put(
            &format!("/api/network/households/{hid}/gateways/{gid}/desired-policy"),
            json!({ "revision": 2 }),
        )
        .await;
    assert_eq!(status, 200);
    let (_, read2) = worker.read(read_body(hid, gid, "dns")).await;
    assert_eq!(read2["revision"], 2);
    assert_eq!(
        read2["policy"]["device_profile_assignments"]["by_device"]
            .as_object()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        read2["policy"]["device_profile_assignments"]["fallback_profile"],
        "family"
    );

    // Managed transitions refuse a missing or stale token without any write.
    let missing = managed_body(by_device_json(&[]), "family");
    assert_eq!(publish(&admin, hid, missing).await.0, 409);
    let mut stale = managed_body(by_device_json(&[]), "family");
    stale["expected_revision"] = json!(1);
    assert_eq!(publish(&admin, hid, stale).await.0, 409);
    let (_, list) = admin
        .get(&format!("/api/network/households/{hid}/policies"))
        .await;
    assert_eq!(list["count"].as_u64().unwrap(), 2);
    handle.abort();
}

#[sqlx::test]
async fn managed_assignments_refuse_downgrade_and_foreign_refs(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let hid = bootstrap_as(&admin, "Home").await;
    let other = create_household(&admin, "Other").await;
    let device = create_device(&admin, hid, "local-device").await;
    let foreign_device = create_device(&admin, other, "foreign-device").await;

    let mut first = managed_body(by_device_json(&[(device, "kids")]), "family");
    first["expected_revision"] = Value::Null;
    assert_eq!(publish(&admin, hid, first).await.0, 200);
    let (gid, worker) = assign_and_read(&admin, &base, hid, 1).await;

    // Old clients omit the field entirely; JSON null is equivalent. Under a
    // managed head both are conflicts, never a restore of local selection.
    let (status, body) = admin
        .post(
            &format!("/api/network/households/{hid}/policies"),
            policy_body(),
        )
        .await;
    assert_eq!(status, 409, "{body}");
    let mut nulled = policy_body();
    nulled["device_profile_assignments"] = Value::Null;
    let (status, body) = admin
        .post(&format!("/api/network/households/{hid}/policies"), nulled)
        .await;
    assert_eq!(status, 409, "{body}");
    let (_, list) = admin
        .get(&format!("/api/network/households/{hid}/policies"))
        .await;
    assert_eq!(list["count"].as_u64().unwrap(), 1);
    let (_, read) = worker.read(read_body(hid, gid, "dns")).await;
    assert_eq!(read["revision"], 1);
    assert_eq!(
        read["policy"]["device_profile_assignments"]["by_device"][device.to_string()],
        "kids"
    );
    assert_eq!(read["policy"]["default_effect"], "deny");

    // Cross-household and nil device targets, undefined names and an
    // allow-bearing fallback are each refused with CAS supplied.
    let cases = vec![
        managed_body(by_device_json(&[(foreign_device, "kids")]), "family"),
        managed_body(by_device_json(&[(Uuid::nil(), "kids")]), "family"),
        managed_body(by_device_json(&[(device, "ghost")]), "family"),
        managed_body(by_device_json(&[(device, "kids")]), "ghost"),
        managed_body(by_device_json(&[(device, "kids")]), "kids"),
    ];
    for mut body in cases {
        body["expected_revision"] = json!(1);
        assert_eq!(publish(&admin, hid, body).await.0, 400);
    }
    let many: Vec<(Uuid, &str)> = (0..=super::policy_dto::MAX_DEVICE_PROFILE_ASSIGNMENTS)
        .map(|_| (Uuid::new_v4(), "kids"))
        .collect();
    let mut over = managed_body(by_device_json(&many), "family");
    over["expected_revision"] = json!(1);
    assert_eq!(publish(&admin, hid, over).await.0, 400);
    // Unknown-field rejection is preserved alongside the new field.
    let mut forged = managed_body(by_device_json(&[(device, "kids")]), "family");
    forged["expected_revision"] = json!(1);
    forged["revision"] = json!(99);
    assert_eq!(publish(&admin, hid, forged).await.0, 400);

    // Whole-draft replacement: removing a profile that an assignment still
    // names is refused; removing an unused one is a clean replacement.
    let mut removed_in_use = managed_body(by_device_json(&[(device, "kids")]), "family");
    removed_in_use["device_profiles"]
        .as_object_mut()
        .unwrap()
        .remove("kids");
    removed_in_use["expected_revision"] = json!(1);
    assert_eq!(publish(&admin, hid, removed_in_use).await.0, 400);
    let mut removed_unused = policy_body();
    removed_unused["device_profile_assignments"] =
        json!({ "by_device": {}, "fallback_profile": "family" });
    removed_unused["expected_revision"] = json!(1);
    assert_eq!(publish(&admin, hid, removed_unused).await.0, 200);
    let (_, list2) = admin
        .get(&format!("/api/network/households/{hid}/policies"))
        .await;
    assert_eq!(list2["count"].as_u64().unwrap(), 2);
    handle.abort();
}

#[sqlx::test]
async fn managed_rollback_and_desired_repin_revalidate_inventory(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let hid = bootstrap_as(&admin, "Home").await;
    let device = create_device(&admin, hid, "rollback-device").await;

    // rev1 legacy None, rev2 managed Some, rev3 managed empty map.
    assert_eq!(publish(&admin, hid, policy_body()).await.0, 200);
    let mut enable = managed_body(by_device_json(&[(device, "kids")]), "family");
    enable["expected_revision"] = json!(1);
    assert_eq!(publish(&admin, hid, enable).await.0, 200);
    let mut unassign = managed_body(by_device_json(&[]), "family");
    unassign["expected_revision"] = json!(2);
    assert_eq!(publish(&admin, hid, unassign).await.0, 200);

    let (gid, worker) = assign_and_read(&admin, &base, hid, 3).await;
    // Desired selection is also a delivery boundary: a legacy revision must
    // not erase managed selection for a newly starting worker.
    let (status, rejected) = admin
        .put(
            &format!("/api/network/households/{hid}/gateways/{gid}/desired-policy"),
            json!({ "revision": 1 }),
        )
        .await;
    assert_eq!(status, 409, "{rejected}");
    let (_, still_desired) = admin
        .get(&format!(
            "/api/network/households/{hid}/gateways/{gid}/desired-policy"
        ))
        .await;
    assert_eq!(still_desired["desired"]["revision"], 3);
    // Managed head cannot roll back into the legacy None revision.
    let (status, body) = admin
        .post(
            &format!("/api/network/households/{hid}/policies/rollback"),
            json!({ "source_revision": 1, "expected_revision": 3 }),
        )
        .await;
    assert_eq!(status, 409, "{body}");

    // Managed -> managed rollback keeps the assignment block and digest.
    let (status, body) = admin
        .post(
            &format!("/api/network/households/{hid}/policies/rollback"),
            json!({ "source_revision": 2, "expected_revision": 3 }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["revision"], 4);
    let (status, _) = admin
        .put(
            &format!("/api/network/households/{hid}/gateways/{gid}/desired-policy"),
            json!({ "revision": 4 }),
        )
        .await;
    assert_eq!(status, 200);
    let (_, read) = worker.read(read_body(hid, gid, "dns")).await;
    assert_eq!(read["revision"], 4);
    assert_eq!(
        read["policy"]["device_profile_assignments"]["by_device"][device.to_string()],
        "kids"
    );
    let policy: vantyr_network_policy::Policy =
        serde_json::from_value(read["policy"].clone()).unwrap();
    let canonical = super::policy_dto::canonical_bytes(&policy).unwrap();
    assert_eq!(
        read["body_sha256"],
        crate::auth::secrets::sha256_hex_bytes(&canonical)
    );

    // Clear current/desired references before deleting the device.
    let mut unassign_again = managed_body(by_device_json(&[]), "family");
    unassign_again["expected_revision"] = json!(4);
    assert_eq!(publish(&admin, hid, unassign_again).await.0, 200);
    let (status, _) = admin
        .put(
            &format!("/api/network/households/{hid}/gateways/{gid}/desired-policy"),
            json!({ "revision": 5 }),
        )
        .await;
    assert_eq!(status, 200);
    let (status, body) = admin
        .delete(&format!("/api/network/households/{hid}/devices/{device}"))
        .await;
    assert_eq!(status, 200, "device delete failed: {body}");

    // Re-pinning the historical managed revision would revive a deleted
    // device; desired_set and rollback must both reject it.
    let (status, body) = admin
        .put(
            &format!("/api/network/households/{hid}/gateways/{gid}/desired-policy"),
            json!({ "revision": 2 }),
        )
        .await;
    assert_eq!(status, 400, "desired repin failed: {body}");
    let (status, body) = admin
        .post(
            &format!("/api/network/households/{hid}/policies/rollback"),
            json!({ "source_revision": 2, "expected_revision": 5 }),
        )
        .await;
    assert_eq!(status, 400, "rollback of deleted device failed: {body}");

    let (_, desired) = admin
        .get(&format!(
            "/api/network/households/{hid}/gateways/{gid}/desired-policy"
        ))
        .await;
    assert_eq!(desired["desired"]["revision"], 5);
    let (_, list) = admin
        .get(&format!("/api/network/households/{hid}/policies"))
        .await;
    assert_eq!(list["count"].as_u64().unwrap(), 5);
    handle.abort();
}

// ─── Explicit disable of managed device-profile selection ────────────────────

#[sqlx::test]
async fn disable_current_head_preserves_other_layers_digest_and_changed_fields(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let hid = bootstrap_as(&admin, "Home").await;
    let device = create_device(&admin, hid, "disable-device").await;

    assert_eq!(publish(&admin, hid, policy_body()).await.0, 200);
    let mut managed = managed_body(by_device_json(&[(device, "kids")]), "family");
    managed["expected_revision"] = json!(1);
    assert_eq!(publish(&admin, hid, managed).await.0, 200);

    let audits_before = audit_count(&pool, hid).await;
    let (status, body) = disable(&admin, hid, disable_body(2, 2)).await;
    assert_eq!(status, 200, "disable failed: {body}");
    assert_eq!(body["revision"], 3);
    assert_eq!(body["source_revision"], 2);
    assert_eq!(body["status"], "saved");
    assert_eq!(body["operation"], "disable_current");
    assert_eq!(
        body["changed_fields"],
        json!(["device_profile_assignments"])
    );
    assert_eq!(body["gateways_still_pinned_to_managed"], json!([]));
    let text = serde_json::to_string(&body).unwrap();
    assert!(
        !text.contains("applied"),
        "disable claims application: {text}"
    );
    assert!(
        !text.contains("enforced"),
        "disable claims enforcement: {text}"
    );

    // ONLY the assignment block changes: every other layer is carried over.
    let head = stored_policy(&pool, hid, 3).await;
    let source = stored_policy(&pool, hid, 2).await;
    assert!(head.device_profile_assignments.is_none());
    assert_eq!(head.baseline, source.baseline);
    assert_eq!(head.device_profiles, source.device_profiles);
    assert_eq!(head.person_rules, source.person_rules);
    assert_eq!(head.exceptions, source.exceptions);
    assert_eq!(head.default_effect, source.default_effect);
    assert_eq!(head.timezone, source.timezone);
    assert_eq!(head.stale_after_secs, source.stale_after_secs);
    assert_eq!(head.event_retention_secs, source.event_retention_secs);
    let canonical = super::policy_dto::canonical_bytes(&head).unwrap();
    assert_eq!(
        body["body_sha256"],
        crate::auth::secrets::sha256_hex_bytes(&canonical)
    );
    let stored: Vec<u8> = sqlx::query_scalar(
        "SELECT body FROM network_policies WHERE household_id = $1 AND revision = 3",
    )
    .bind(hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        stored, canonical,
        "response digest is of the exact stored bytes"
    );
    assert_eq!(policy_count(&pool, hid).await, 3);

    // The provenance fields are exactly what gets audited, plus the revision.
    assert_eq!(audit_count(&pool, hid).await, audits_before + 1);
    let detail: Value = sqlx::query_scalar(
        "SELECT detail FROM network_audit WHERE household_id = $1 ORDER BY id DESC LIMIT 1",
    )
    .bind(hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(detail["revision"], 3);
    assert_eq!(detail["source_revision"], 2);
    assert_eq!(detail["operation"], "disable_current");
    assert_eq!(detail["changed_fields"][0], "device_profile_assignments");
    handle.abort();
}

#[sqlx::test]
async fn disable_historical_legacy_source_restores_full_content(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let hid = bootstrap_as(&admin, "Home").await;
    let device = create_device(&admin, hid, "rollback-source-device").await;

    // rev1 is visibly different legacy content (None assignments); rev2 is
    // managed and is the current head.
    let mut legacy = distinct_legacy_body();
    legacy["expected_revision"] = Value::Null;
    assert_eq!(publish(&admin, hid, legacy).await.0, 200);
    let mut managed = managed_body(by_device_json(&[(device, "kids")]), "family");
    managed["expected_revision"] = json!(1);
    assert_eq!(publish(&admin, hid, managed).await.0, 200);
    let (gid, worker) = assign_and_read(&admin, &base, hid, 2).await;

    let audits_before = audit_count(&pool, hid).await;
    let (status, body) = disable(&admin, hid, disable_body(1, 2)).await;
    assert_eq!(status, 200, "legacy restore failed: {body}");
    assert_eq!(body["revision"], 3);
    assert_eq!(body["source_revision"], 1);
    assert_eq!(body["status"], "saved");
    assert_eq!(body["operation"], "rollback_legacy");

    // A historical source is an explicit full restore, so more than the
    // assignment field changed and the new content matches the source.
    let changed = body["changed_fields"].as_array().unwrap();
    assert!(
        changed.len() > 1,
        "full restore must report changed fields: {body}"
    );
    for field in ["device_profile_assignments", "baseline", "timezone"] {
        assert!(
            changed.iter().any(|v| v.as_str() == Some(field)),
            "changed_fields omitted {field}: {body}"
        );
    }
    let restored = stored_policy(&pool, hid, 3).await;
    let source = stored_policy(&pool, hid, 1).await;
    assert!(restored.device_profile_assignments.is_none());
    assert_eq!(restored.baseline, source.baseline);
    assert_eq!(restored.device_profiles, source.device_profiles);
    assert_eq!(restored.person_rules, source.person_rules);
    assert_eq!(restored.exceptions, source.exceptions);
    assert_eq!(restored.timezone, source.timezone);
    assert_eq!(restored.stale_after_secs, source.stale_after_secs);
    assert_eq!(restored.event_retention_secs, source.event_retention_secs);
    let canonical = super::policy_dto::canonical_bytes(&restored).unwrap();
    assert_eq!(
        body["body_sha256"],
        crate::auth::secrets::sha256_hex_bytes(&canonical)
    );
    assert_eq!(policy_count(&pool, hid).await, 3);
    assert_eq!(audit_count(&pool, hid).await, audits_before + 1);

    // Pins are not rewritten by the restore.
    let (_, desired) = admin
        .get(&format!(
            "/api/network/households/{hid}/gateways/{gid}/desired-policy"
        ))
        .await;
    assert_eq!(desired["desired"]["revision"], 2);
    let (status, read) = worker.read(read_body(hid, gid, "dns")).await;
    assert_eq!(status, 200);
    assert_eq!(read["revision"], 2);
    assert_eq!(
        read["policy"]["device_profile_assignments"]["by_device"][device.to_string()],
        "kids"
    );
    handle.abort();
}

#[sqlx::test]
async fn disable_rejects_bad_requests_without_writes_or_audit(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let hid = bootstrap_as(&admin, "Home").await;
    let device = create_device(&admin, hid, "reject-device").await;

    assert_eq!(publish(&admin, hid, policy_body()).await.0, 200);
    let mut managed = managed_body(by_device_json(&[(device, "kids")]), "family");
    managed["expected_revision"] = json!(1);
    assert_eq!(publish(&admin, hid, managed).await.0, 200);

    let count_before = policy_count(&pool, hid).await;
    let audits_before = audit_count(&pool, hid).await;
    let intent = "disable_managed_device_profile_selection";
    let malformed = [
        json!({"expected_revision":2,"source_revision":2,"intent":"enable"}),
        json!({"expected_revision":2,"source_revision":2,"intent":"disable"}),
        json!({"expected_revision":2,"source_revision":2}),
        json!({"source_revision":2,"intent":intent}),
        json!({"expected_revision":2,"intent":intent}),
        json!({"expected_revision":2,"source_revision":2,"intent":intent,"force":true}),
        json!({"expected_revision":null,"source_revision":2,"intent":intent}),
        json!({"expected_revision":0,"source_revision":2,"intent":intent}),
        json!({"expected_revision":-1,"source_revision":2,"intent":intent}),
        json!({"expected_revision":2,"source_revision":0,"intent":intent}),
        json!({"expected_revision":u64::MAX,"source_revision":2,"intent":intent}),
        json!({"expected_revision":2,"source_revision":"2","intent":intent}),
    ];
    for body in malformed {
        let (status, response) = disable(&admin, hid, body.clone()).await;
        assert_eq!(
            status, 400,
            "malformed disable accepted: {body} -> {response}"
        );
    }
    // Unknown and foreign sources are scoped 404; a stale CAS is a 409.
    assert_eq!(disable(&admin, hid, disable_body(999, 2)).await.0, 404);
    assert_eq!(disable(&admin, hid, disable_body(2, 1)).await.0, 409);
    let foreign_hid = create_household(&admin, "ForeignRevisions").await;
    for _ in 0..3 {
        assert_eq!(publish(&admin, foreign_hid, policy_body()).await.0, 200);
    }
    // Revision 3 exists only in the other household: never a source here.
    assert_eq!(disable(&admin, hid, disable_body(3, 2)).await.0, 404);
    assert_eq!(policy_count(&pool, hid).await, count_before);
    assert_eq!(audit_count(&pool, hid).await, audits_before);

    // A legacy-only head has nothing to disable: 409, still one revision.
    let legacy_hid = create_household(&admin, "LegacyOnly").await;
    assert_eq!(publish(&admin, legacy_hid, policy_body()).await.0, 200);
    assert_eq!(disable(&admin, legacy_hid, disable_body(1, 1)).await.0, 409);
    assert_eq!(policy_count(&pool, legacy_hid).await, 1);

    // A historical source that is itself managed is never a disable target.
    let managed_hid = create_household(&admin, "ManagedOnly").await;
    let managed_device = create_device(&admin, managed_hid, "managed-source").await;
    let mut first = managed_body(by_device_json(&[(managed_device, "kids")]), "family");
    first["expected_revision"] = Value::Null;
    assert_eq!(publish(&admin, managed_hid, first).await.0, 200);
    let mut second = managed_body(by_device_json(&[(managed_device, "kids")]), "family");
    second["expected_revision"] = json!(1);
    assert_eq!(publish(&admin, managed_hid, second).await.0, 200);
    assert_eq!(
        disable(&admin, managed_hid, disable_body(1, 2)).await.0,
        409
    );
    assert_eq!(policy_count(&pool, managed_hid).await, 2);
    handle.abort();
}

#[sqlx::test]
async fn legacy_publish_omission_and_null_still_conflict_under_managed_head(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let hid = bootstrap_as(&admin, "Home").await;
    let device = create_device(&admin, hid, "no-downgrade-device").await;

    let mut managed = managed_body(by_device_json(&[(device, "kids")]), "family");
    managed["expected_revision"] = Value::Null;
    assert_eq!(publish(&admin, hid, managed).await.0, 200);
    let audits_before = audit_count(&pool, hid).await;

    // The old downgrade guards are untouched by the new explicit route.
    assert_eq!(publish(&admin, hid, policy_body()).await.0, 409);
    let mut nulled = policy_body();
    nulled["device_profile_assignments"] = Value::Null;
    assert_eq!(publish(&admin, hid, nulled).await.0, 409);
    assert_eq!(policy_count(&pool, hid).await, 1);
    assert_eq!(audit_count(&pool, hid).await, audits_before);

    // Only the explicit disable can clear the assignment block.
    let (status, body) = disable(&admin, hid, disable_body(1, 1)).await;
    assert_eq!(status, 200, "explicit disable failed: {body}");
    assert_eq!(body["revision"], 2);
    assert!(stored_policy(&pool, hid, 2)
        .await
        .device_profile_assignments
        .is_none());
    handle.abort();
}

#[sqlx::test]
async fn gateways_keep_old_managed_selection_until_explicit_repin(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let hid = bootstrap_as(&admin, "Home").await;
    let device = create_device(&admin, hid, "pin-device").await;

    assert_eq!(publish(&admin, hid, policy_body()).await.0, 200);
    let mut managed = managed_body(by_device_json(&[(device, "kids")]), "family");
    managed["expected_revision"] = json!(1);
    assert_eq!(publish(&admin, hid, managed).await.0, 200);
    let (gid, worker) = assign_and_read(&admin, &base, hid, 2).await;
    let desired_path = format!("/api/network/households/{hid}/gateways/{gid}/desired-policy");

    let (status, body) = disable(&admin, hid, disable_body(2, 2)).await;
    assert_eq!(status, 200, "disable failed: {body}");
    assert!(body["gateways_still_pinned_to_managed"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v.as_str() == Some(&gid.to_string())));

    // The pin is untouched, so the worker keeps the old managed body: no
    // automatic profile fallback and no unrequested repin.
    let (_, desired) = admin.get(&desired_path).await;
    assert_eq!(desired["desired"]["revision"], 2);
    let (status, read) = worker.read(read_body(hid, gid, "dns")).await;
    assert_eq!(status, 200);
    assert_eq!(read["revision"], 2);
    assert_eq!(
        read["policy"]["device_profile_assignments"]["by_device"][device.to_string()],
        "kids"
    );

    // Selection changes only when the admin explicitly repins the new head.
    assert_eq!(
        admin.put(&desired_path, json!({ "revision": 3 })).await.0,
        200
    );
    let (status, read) = worker.read(read_body(hid, gid, "dns")).await;
    assert_eq!(status, 200);
    assert_eq!(read["revision"], 3);
    assert!(read["policy"].get("device_profile_assignments").is_none());
    let text = serde_json::to_string(&read).unwrap();
    assert!(!text.contains("applied"));
    assert!(!text.contains("enforced"));
    handle.abort();
}

// ─── Authorization recheck under the household lock ──────────────────────────

#[sqlx::test]
async fn admin_revoked_while_publish_waits_for_household_lock_is_denied(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let hid = bootstrap_as(&admin, "Home").await;
    let mut first = policy_body();
    first["expected_revision"] = Value::Null;
    assert_eq!(publish(&admin, hid, first).await.0, 200);

    let audits_before = audit_count(&pool, hid).await;
    let count_before = policy_count(&pool, hid).await;

    // Hold the household row lock from an external transaction. The queued
    // publish has already passed the HTTP guard, so only a post-lock grant
    // recheck can observe the revocation committed below.
    let mut tx = pool.begin().await.unwrap();
    super::db::lock_household(&mut tx, hid).await.unwrap();

    let queued = tokio::spawn(async move {
        let mut next = policy_body();
        next["expected_revision"] = json!(1);
        admin
            .post(&format!("/api/network/households/{hid}/policies"), next)
            .await
    });

    // Wait until the request is demonstrably blocked on the row lock, so the
    // revoke cannot race ahead of the pre-lock authorization check.
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut observed = false;
    while Instant::now() < deadline {
        let blocked: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
             WHERE datname = current_database() AND pid <> pg_backend_pid() \
             AND wait_event_type = 'Lock' \
             AND query LIKE '%network_households%FOR UPDATE%')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if blocked {
            observed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(observed, "publish never reached the household lock");

    sqlx::query(
        "DELETE FROM network_grants \
         WHERE household_id = $1 AND user_id = $2 AND grant_name = 'network_admin'",
    )
    .bind(hid)
    .bind(owner)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let (status, body) = tokio::time::timeout(Duration::from_secs(10), queued)
        .await
        .expect("queued publish did not finish")
        .expect("queued publish task panicked");
    assert_eq!(status, 403, "revoked admin still published: {body}");
    assert_eq!(policy_count(&pool, hid).await, count_before);
    assert_eq!(audit_count(&pool, hid).await, audits_before);
    let max: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(revision), 0)::bigint FROM network_policies WHERE household_id = $1",
    )
    .bind(hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(max, 1, "no new policy body was committed");
    handle.abort();
}

#[sqlx::test]
async fn raw_duplicate_profile_draft_is_rejected_without_policy_or_audit_write(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let actor = insert_user(&pool, "duplicate-owner", "admin").await;
    let (token, csrf) = session_for(&pool, actor, "duplicate-owner").await;
    let admin = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&admin, "Duplicate map home").await;
    assert_eq!(publish(&admin, hid, policy_body()).await.0, 200);
    let before_count = policy_count(&pool, hid).await;
    let before_audit = audit_count(&pool, hid).await;
    let mut body = policy_body();
    let profiles = body
        .as_object_mut()
        .unwrap()
        .remove("device_profiles")
        .unwrap();
    let deny = serde_json::to_string(&profiles["family"]).unwrap();
    body["expected_revision"] = json!(1);
    let mut raw = serde_json::to_string(&body).unwrap();
    raw.pop();
    raw.push_str(&format!(
        ",\"device_profiles\":{{\"family\":{deny},\"family\":[]}}}}"
    ));
    let response = admin
        .client
        .post(format!("{base}/api/network/households/{hid}/policies"))
        .header("cookie", format!("session={}", admin.token))
        .header("x-csrf-token", &admin.csrf)
        .header("content-type", "application/json")
        .body(raw)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 400);
    assert_eq!(policy_count(&pool, hid).await, before_count);
    assert_eq!(audit_count(&pool, hid).await, before_audit);
    handle.abort();
}

// These fixtures exercise conservative inventory deletion only. They insert a
// structurally valid immutable policy using the maintained storage primitive;
// they do not claim a public policy was authorized or an exception was granted.
async fn store_inventory_reference_fixture(
    pool: &PgPool,
    actor: Uuid,
    hid: Uuid,
    revision: u64,
    body: Value,
) -> Vec<u8> {
    let now = Utc::now();
    let policy =
        super::policy_dto::build_authorized_policy(draft_from(body), hid, revision, now).unwrap();
    let bytes = super::policy_dto::canonical_bytes(&policy).unwrap();
    let checksum = super::policy_dto::digest(&bytes);
    let mut tx = pool.begin().await.unwrap();
    super::db::lock_household(&mut tx, hid).await.unwrap();
    super::policy_db::insert_policy(
        &mut tx,
        hid,
        revision as i64,
        super::policy_dto::POLICY_SCHEMA_VERSION,
        &bytes,
        &checksum,
        "publish",
        None,
        now,
        actor,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    bytes
}

async fn inventory_reference_person(admin: &Http, hid: Uuid, label: &str) -> Uuid {
    let (status, body) = admin
        .post(
            &format!("/api/network/households/{hid}/persons"),
            json!({"display_name": label}),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
}

#[sqlx::test]
async fn person_policy_references_block_delete_until_current_and_desired_move(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "person-reference-owner", "admin").await;
    let (token, csrf) = session_for(&pool, owner, "person-reference-owner").await;
    let admin = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&admin, "Person reference home").await;
    let person = inventory_reference_person(&admin, hid, "Referenced person").await;
    let gid = create_gateway(&admin, hid, "dns", "Reference pin").await;
    let mut body = policy_body();
    let mut rule = body["device_profiles"]["family"][0].clone();
    rule["id"] = json!("person-specific-reference");
    body["person_rules"][person.to_string()] = json!([rule]);
    let original = store_inventory_reference_fixture(&pool, owner, hid, 1, body).await;
    let path = format!("/api/network/households/{hid}/persons/{person}");
    let audits = audit_count(&pool, hid).await;
    assert_eq!(admin.delete(&path).await.0, 409);
    assert_eq!(audit_count(&pool, hid).await, audits);

    store_inventory_reference_fixture(&pool, owner, hid, 2, policy_body()).await;
    let mut tx = pool.begin().await.unwrap();
    super::db::lock_household(&mut tx, hid).await.unwrap();
    super::policy_db::upsert_desired(&mut tx, hid, gid, "dns", 1, owner)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        admin.delete(&path).await.0,
        409,
        "older desired pin remains authoritative"
    );
    assert_eq!(audit_count(&pool, hid).await, audits);
    let mut tx = pool.begin().await.unwrap();
    super::db::lock_household(&mut tx, hid).await.unwrap();
    super::policy_db::upsert_desired(&mut tx, hid, gid, "dns", 2, owner)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(admin.delete(&path).await.0, 200);
    let stored: Vec<u8> = sqlx::query_scalar(
        "SELECT body FROM network_policies WHERE household_id=$1 AND revision=1",
    )
    .bind(hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        stored, original,
        "deletion must not rewrite historical bodies"
    );
    handle.abort();
}

#[sqlx::test]
async fn exception_device_scope_and_approver_references_conservatively_block_delete(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "exception-reference-owner", "admin").await;
    let (token, csrf) = session_for(&pool, owner, "exception-reference-owner").await;
    let admin = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&admin, "Exception reference home").await;
    let approver = inventory_reference_person(&admin, hid, "Referenced approver").await;
    let device = create_device(&admin, hid, "exception-reference-device").await;
    let now = Utc::now();
    let mut body = policy_body();
    body["exceptions"] = json!([{
        "id":Uuid::new_v4().to_string(), "approver":approver, "approved_at":now,
        "scope":{"device_action":{"device_id":device,"action":"dns"}},
        "rules":[{"id":"exception-device-reference","effect":"deny",
            "matcher":{"domain_suffix":"restricted.example"},"schedule":null,"reason":"reference fixture"}],
        "expires_at":now+ChronoDuration::minutes(5), "revoked_at":null
    }]);
    let original = store_inventory_reference_fixture(&pool, owner, hid, 1, body).await;
    let audits = audit_count(&pool, hid).await;
    assert_eq!(
        admin
            .delete(&format!("/api/network/households/{hid}/devices/{device}"))
            .await
            .0,
        409
    );
    assert_eq!(
        admin
            .delete(&format!("/api/network/households/{hid}/persons/{approver}"))
            .await
            .0,
        409
    );
    assert_eq!(audit_count(&pool, hid).await, audits);
    let stored: Vec<u8> = sqlx::query_scalar(
        "SELECT body FROM network_policies WHERE household_id=$1 AND revision=1",
    )
    .bind(hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored, original);
    handle.abort();
}

/// The usage UPDATE is the final mutation and can itself wait. A credential
/// that expires in that wait must not deliver policy or retain last_used_at.
#[sqlx::test]
async fn worker_read_rechecks_credential_after_usage_wait_and_rolls_usage_back(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "usage-wait-owner", "admin").await;
    let (token, csrf) = session_for(&pool, owner, "usage-wait-owner").await;
    let admin = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&admin, "Usage wait").await;
    let gid = create_gateway(&admin, hid, "dns", "DNS").await;
    let (cid, bearer) = issue(&admin, hid, gid, json!({"commands": ["read_policy"]})).await;
    assert_eq!(publish(&admin, hid, policy_body()).await.0, 200);
    assert_eq!(
        admin
            .put(
                &format!("/api/network/households/{hid}/gateways/{gid}/desired-policy"),
                json!({"revision": 1}),
            )
            .await
            .0,
        200,
    );
    let before_used: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar("SELECT last_used_at FROM network_gateway_credentials WHERE id = $1")
            .bind(cid)
            .fetch_one(&pool)
            .await
            .unwrap();
    // Test-only trigger blocks only the usage mutation, after all ordinary
    // authentication/reference checks. Production tables/authority are unchanged.
    sqlx::raw_sql(
        "CREATE FUNCTION test_wait_policy_usage() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN PERFORM pg_advisory_xact_lock(723841009); RETURN NEW; END $$;
         CREATE TRIGGER test_wait_policy_usage BEFORE UPDATE OF last_used_at
         ON network_gateway_credentials FOR EACH ROW EXECUTE FUNCTION test_wait_policy_usage();",
    )
    .execute(&pool)
    .await
    .unwrap();
    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(723841009)")
        .execute(&mut *blocker)
        .await
        .unwrap();
    let expires_at: chrono::DateTime<Utc> = sqlx::query_scalar(
        "UPDATE network_gateway_credentials SET issued_at = clock_timestamp() - interval '1 hour',
         expires_at = clock_timestamp() + interval '3 seconds' WHERE id = $1 RETURNING expires_at",
    )
    .bind(cid)
    .fetch_one(&pool)
    .await
    .unwrap();
    let worker = Worker::new(&base, bearer);
    let read = tokio::spawn(async move { worker.read(read_body(hid, gid, "dns")).await });
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname = current_database()
                 AND wait_event = 'advisory' AND query LIKE 'UPDATE network_gateway_credentials SET last_used_at%')",
            ).fetch_one(&pool).await.unwrap();
            if waiting { break; }
            assert!(!read.is_finished(), "read ended before reaching usage wait");
            tokio::task::yield_now().await;
        }
        loop {
            let now: chrono::DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
                .fetch_one(&pool).await.unwrap();
            if now >= expires_at { break; }
            tokio::task::yield_now().await;
        }
    }).await.expect("usage wait/expiry not observed within bound");
    blocker.commit().await.unwrap();
    let (status, _) = tokio::time::timeout(Duration::from_secs(10), read)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status, 401);
    let after_used: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar("SELECT last_used_at FROM network_gateway_credentials WHERE id = $1")
            .bind(cid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(after_used, before_used);
    let desired: i64 = sqlx::query_scalar(
        "SELECT revision FROM network_gateway_desired_policy WHERE household_id = $1 AND gateway_id = $2",
    ).bind(hid).bind(gid).fetch_one(&pool).await.unwrap();
    assert_eq!(desired, 1);
    handle.abort();
}

// Source-only 0091 regressions: direct runtime rows below are storage fixtures,
// not runtime endpoint, authorization, application or coverage evidence.
struct RuntimePolicyServerGuard(JoinHandle<()>);
impl Drop for RuntimePolicyServerGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn seed_runtime_policy_pin(pool: &PgPool, hid: Uuid, gid: Uuid, revision: i64) {
    let digest: String = sqlx::query_scalar(
        "SELECT body_sha256 FROM network_policies WHERE household_id = $1 AND revision = $2",
    )
    .bind(hid)
    .bind(revision)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO network_proxy_runtime_desired
         (household_id, gateway_id, revision, generation, enabled,
          policy_revision, policy_sha256, inspection_mode, desired_sha256,
          updated_at, valid_until)
         VALUES ($1, $2, 1, $3, TRUE, $4, $5, 'off', $6, NOW(), NOW() + INTERVAL '1 day')",
    )
    .bind(hid)
    .bind(gid)
    .bind(Uuid::new_v4())
    .bind(revision)
    .bind(digest)
    .bind("a".repeat(64))
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test]
async fn runtime_policy_pin_survives_history_cap_without_pinning_other_households(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let _server = RuntimePolicyServerGuard(handle);
    let owner = insert_user(&pool, "runtime-policy-owner", "admin").await;
    let (token, csrf) = session_for(&pool, owner, "runtime-policy-owner").await;
    let admin = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&admin, "Runtime pins").await;
    let other_hid = create_household(&admin, "Other runtime pins").await;
    let gid = create_gateway(&admin, hid, "proxy", "Runtime worker").await;
    let other_gid = create_gateway(&admin, other_hid, "proxy", "Other worker").await;
    for household in [hid, other_hid] {
        assert_eq!(publish(&admin, household, policy_body()).await.0, 200);
        assert_eq!(publish(&admin, household, policy_body()).await.0, 200);
    }
    // Revision 1 is a real runtime FK pin in this household. Revision 2 is
    // pinned ONLY in the other household and must not preserve our revision 2.
    seed_runtime_policy_pin(&pool, hid, gid, 1).await;
    seed_runtime_policy_pin(&pool, other_hid, other_gid, 2).await;
    let mut current = 2_i64;
    for _ in 0..super::policy_dto::MAX_POLICY_HISTORY + 6 {
        let (status, body) = publish(&admin, hid, policy_body()).await;
        assert_eq!(
            status, 200,
            "publish must coexist with the runtime policy FK"
        );
        current = body["revision"].as_i64().unwrap();
    }
    let rows = super::policy_db::list_versions(&pool, hid, 1000, 0)
        .await
        .unwrap();
    assert!(rows.iter().any(|row| row.revision == 1));
    assert!(!rows.iter().any(|row| row.revision == 2));
    assert!(rows.len() <= super::policy_dto::MAX_POLICY_HISTORY as usize + 1);
    assert!(current - 1 > super::policy_dto::MAX_POLICY_HISTORY);
    let (status, body) = admin
        .post(
            &format!("/api/network/households/{hid}/policies/rollback"),
            json!({"source_revision": 1, "expected_revision": current}),
        )
        .await;
    assert_eq!(
        status, 200,
        "rollback must retain its runtime-pinned source"
    );
    assert_eq!(body["revision"].as_i64(), Some(current + 1));
    let (status, body) = publish(&admin, hid, policy_body()).await;
    assert_eq!(status, 200);
    assert_eq!(body["revision"].as_i64(), Some(current + 2));
}

#[sqlx::test]
async fn runtime_epoch_schema_rejects_each_partially_missing_last_report_field(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let _server = RuntimePolicyServerGuard(handle);
    let owner = insert_user(&pool, "runtime-epoch-owner", "admin").await;
    let (token, csrf) = session_for(&pool, owner, "runtime-epoch-owner").await;
    let admin = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&admin, "Epoch shape").await;
    let gid = create_gateway(&admin, hid, "proxy", "Epoch worker").await;
    // Heartbeat scope is sufficient for a credential FK storage fixture; this
    // does not issue or implicitly grant either new runtime command.
    let (credential_id, _token) = issue(&admin, hid, gid, json!({"commands": ["heartbeat"]})).await;
    let generation = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO network_proxy_runtime_desired
         (household_id, gateway_id, revision, generation, enabled, inspection_mode,
          desired_sha256, updated_at, valid_until)
         VALUES ($1, $2, 1, $3, FALSE, 'off', $4, NOW(), NOW() + INTERVAL '1 day')",
    )
    .bind(hid)
    .bind(gid)
    .bind(generation)
    .bind("a".repeat(64))
    .execute(&pool)
    .await
    .unwrap();
    let received: chrono::DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&pool)
        .await
        .unwrap();
    let report_id = Uuid::new_v4();
    let expiry = received + ChronoDuration::seconds(10);
    let cases = [
        (
            Some(1_i64),
            Some(report_id),
            Some(received),
            Some(expiry),
            true,
        ),
        (None, Some(report_id), Some(received), Some(expiry), false),
        (Some(1), None, Some(received), Some(expiry), false),
        (Some(1), Some(report_id), None, Some(expiry), false),
        (Some(1), Some(report_id), Some(received), None, false),
        (None, None, None, None, true),
    ];
    for (highest, last_id, last_received, last_expiry, valid) in cases {
        let mut tx = pool.begin().await.unwrap();
        let result = sqlx::query(
            "INSERT INTO network_proxy_runtime_epochs
             (household_id, gateway_id, credential_id, worker_instance_id,
              desired_generation, report_epoch, issued_at, lease_expires_at,
              highest_sequence, last_report_id, last_received_at, last_effective_expires_at)
             VALUES ($1, $2, $3, $4, $5, $6, NOW(), NOW() + INTERVAL '30 seconds',
                     $7, $8, $9, $10)",
        )
        .bind(hid)
        .bind(gid)
        .bind(credential_id)
        .bind(Uuid::new_v4())
        .bind(generation)
        .bind(Uuid::new_v4())
        .bind(highest)
        .bind(last_id)
        .bind(last_received)
        .bind(last_expiry)
        .execute(&mut *tx)
        .await;
        if valid {
            assert!(
                result.is_ok(),
                "complete and wholly empty last-report groups are valid"
            );
        } else {
            let error = result.unwrap_err();
            let code = error.as_database_error().and_then(|error| error.code());
            assert_eq!(code.as_deref(), Some("23514"));
        }
        tx.rollback().await.unwrap();
    }
}
