//! Real-PostgreSQL HTTP tests for bounded household/gateway edits, conservative
//! inventory deletes and atomic default-profile selection. Each test gets a
//! fresh migrated database, a real router behind session + CSRF middleware and
//! real users/sessions. No mock extractors and no schema changes.

use std::net::SocketAddr;
use std::time::Duration;

use axum::middleware::from_fn_with_state;
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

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
    let token = format!("mut-tok-{label}-{}", Uuid::new_v4());
    let csrf = format!("mut-csrf-{label}");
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
        .merge(crate::auth::routes());
    let app = Router::new()
        .nest("/api", api)
        .route_layer(from_fn_with_state(state.clone(), crate::auth::require_auth))
        .merge(super::worker_routes())
        .merge(crate::auth::public_routes())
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

    async fn patch(&self, path: &str, body: Value) -> (u16, Value) {
        Self::send(self.builder(reqwest::Method::PATCH, path).json(&body)).await
    }

    async fn put(&self, path: &str, body: Value) -> (u16, Value) {
        Self::send(self.builder(reqwest::Method::PUT, path).json(&body)).await
    }

    async fn delete(&self, path: &str) -> (u16, Value) {
        Self::send(self.builder(reqwest::Method::DELETE, path)).await
    }

    async fn patch_no_csrf(&self, path: &str, body: Value) -> u16 {
        self.client
            .patch(format!("{}{}", self.base, path))
            .header("cookie", format!("session={}", self.token))
            .header("content-type", "application/json")
            .json(&body)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16()
    }

    async fn delete_no_csrf(&self, path: &str) -> u16 {
        self.client
            .delete(format!("{}{}", self.base, path))
            .header("cookie", format!("session={}", self.token))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16()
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
    assert_eq!(status, 200, "{body}");
    Uuid::parse_str(body["household_id"].as_str().unwrap()).unwrap()
}

async fn grant(http: &Http, hid: Uuid, user_id: Uuid, name: &str) {
    let (status, body) = http
        .post(
            &format!("/api/network/households/{hid}/grants"),
            json!({ "user_id": user_id, "grant": name }),
        )
        .await;
    assert_eq!(status, 200, "grant failed: {body}");
}

fn policy_body() -> Value {
    json!({
        "baseline": [],
        "device_profiles": {},
        "person_rules": {},
        "exceptions": [],
        "default_effect": "deny",
        "timezone": "Australia/Sydney",
        "stale_after_secs": 3600,
        "event_retention_secs": 86400
    })
}

async fn publish(http: &Http, hid: Uuid) -> (u16, Value) {
    let mut body = policy_body();
    body["expected_revision"] = Value::Null;
    http.post(&format!("/api/network/households/{hid}/policies"), body)
        .await
}

async fn create_person(http: &Http, hid: Uuid, name: &str, default: bool) -> Uuid {
    let (status, body) = http
        .post(
            &format!("/api/network/households/{hid}/persons"),
            json!({ "display_name": name, "is_default_profile": default }),
        )
        .await;
    assert_eq!(status, 200, "person failed: {body}");
    Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
}

async fn create_device(http: &Http, hid: Uuid, key: &str) -> Uuid {
    let (status, body) = http
        .post(
            &format!("/api/network/households/{hid}/devices"),
            json!({ "canonical_key": key, "label": "Device", "device_type": "computer" }),
        )
        .await;
    assert_eq!(status, 200, "device failed: {body}");
    Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
}

async fn create_assignment(http: &Http, hid: Uuid, person: Uuid, device: Uuid) -> Uuid {
    let (status, body) = http
        .post(
            &format!("/api/network/households/{hid}/assignments"),
            json!({ "person_id": person, "device_id": device }),
        )
        .await;
    assert_eq!(status, 200, "assignment failed: {body}");
    Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
}

async fn create_connection(
    http: &Http,
    hid: Uuid,
    device: Uuid,
    assignment: Uuid,
    status: &str,
) -> Uuid {
    let (code, body) = http
        .post(
            &format!("/api/network/households/{hid}/connections"),
            json!({
                "device_id": device,
                "assignment_id": assignment,
                "kind": "dns",
                "status": status
            }),
        )
        .await;
    assert_eq!(code, 200, "connection failed: {body}");
    Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
}

async fn create_gateway(http: &Http, hid: Uuid) -> Uuid {
    let (status, body) = http
        .post(
            &format!("/api/network/households/{hid}/gateways"),
            json!({ "kind": "dns", "label": "DNS" }),
        )
        .await;
    assert_eq!(status, 200, "gateway failed: {body}");
    Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
}

async fn issue(http: &Http, hid: Uuid, gid: Uuid) -> String {
    let (status, body) = http
        .post(
            &format!("/api/network/households/{hid}/gateways/{gid}/credentials"),
            json!({ "commands": ["heartbeat", "read_policy"] }),
        )
        .await;
    assert_eq!(status, 200, "credential failed: {body}");
    body["token"].as_str().unwrap().to_string()
}

struct Worker {
    base: String,
    bearer: String,
}

impl Worker {
    fn new(base: &str, bearer: String) -> Self {
        Self {
            base: base.to_string(),
            bearer,
        }
    }

    async fn post(&self, path: &str, body: Value) -> u16 {
        reqwest::Client::new()
            .post(format!("{}{}", self.base, path))
            .header("authorization", self.bearer.clone())
            .header("content-type", "application/json")
            .json(&body)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16()
    }
}

async fn count_defaults(pool: &PgPool, household_id: Uuid) -> i64 {
    sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM network_persons WHERE household_id = $1 AND is_default_profile",
    )
    .bind(household_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn person_is_default(pool: &PgPool, person_id: Uuid) -> bool {
    sqlx::query_scalar::<_, bool>("SELECT is_default_profile FROM network_persons WHERE id = $1")
        .bind(person_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

fn read_body(hid: Uuid, gid: Uuid) -> Value {
    json!({
        "audience": "vantyr-gateway-worker",
        "command": "read_policy",
        "household_id": hid,
        "gateway_id": gid,
        "kind": "dns"
    })
}

fn heartbeat_body(hid: Uuid, gid: Uuid) -> Value {
    json!({
        "audience": "vantyr-gateway-worker",
        "command": "heartbeat",
        "household_id": hid,
        "gateway_id": gid,
        "kind": "dns",
        "capabilities": ["dns"]
    })
}

// ─── Household edits ─────────────────────────────────────────────────────────

#[sqlx::test]
async fn household_patch_is_bounded_scoped_and_never_republishes_policy(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let operator = insert_user(&pool, "operator", "operator").await;
    let events = insert_user(&pool, "events", "viewer").await;
    let other = insert_user(&pool, "other", "admin").await;
    let (ot, oc) = session_for(&pool, operator, "operator").await;
    let (et, ec) = session_for(&pool, events, "events").await;
    let (bt, bc) = session_for(&pool, other, "other").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let op = Http::new(&base, ot, oc);
    let ev = Http::new(&base, et, ec);
    let other_http = Http::new(&base, bt, bc);
    let hid = bootstrap_as(&admin, "Home").await;
    let hid_b = create_household(&admin, "Other").await;
    grant(&admin, hid, events, "network_events").await;
    grant(&admin, hid_b, other, "network_admin").await;
    assert_eq!(publish(&admin, hid).await.0, 200);

    let path = format!("/api/network/households/{hid}");
    assert_eq!(op.patch(&path, json!({ "name": "X" })).await.0, 403);
    assert_eq!(ev.patch(&path, json!({ "name": "X" })).await.0, 403);
    assert_eq!(other_http.patch(&path, json!({ "name": "X" })).await.0, 403);
    assert_eq!(
        admin.patch_no_csrf(&path, json!({ "name": "X" })).await,
        403
    );

    for body in [
        json!({}),
        json!({ "name": "  " }),
        json!({ "timezone": "Mars/Olympus" }),
        json!({ "name": "x", "unknown": true }),
    ] {
        assert_eq!(
            admin.patch(&path, body.clone()).await.0,
            400,
            "invalid patch: {body}"
        );
    }

    let current = admin
        .get(&format!("/api/network/households/{hid}/policies/current"))
        .await
        .1;
    let audit_before =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM network_audit WHERE household_id = $1")
            .bind(hid)
            .fetch_one(&pool)
            .await
            .unwrap();

    let (status, body) = admin
        .patch(&path, json!({ "name": "Home", "timezone": "UTC" }))
        .await;
    assert_eq!(status, 200, "no-op patch failed: {body}");
    assert_eq!(body["changed_fields"].as_array().unwrap().len(), 0);

    let (status, body) = admin
        .patch(
            &path,
            json!({ "name": "Renamed Home", "timezone": "Australia/Melbourne" }),
        )
        .await;
    assert_eq!(status, 200, "patch failed: {body}");
    assert_eq!(body["household"]["name"], "Renamed Home");
    assert_eq!(body["household"]["timezone"], "Australia/Melbourne");
    let changed: Vec<&str> = body["changed_fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(changed, vec!["name", "timezone"]);

    // Configuration edit does not touch immutable policy or its digest.
    let after = admin
        .get(&format!("/api/network/households/{hid}/policies/current"))
        .await
        .1;
    assert_eq!(current, after);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM network_policies WHERE household_id = $1"
        )
        .bind(hid)
        .fetch_one(&pool)
        .await
        .unwrap(),
        1
    );
    let audit_after =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM network_audit WHERE household_id = $1")
            .bind(hid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        audit_after,
        audit_before + 1,
        "only real changes are audited"
    );
    let detail: Value = sqlx::query_scalar(
        "SELECT detail FROM network_audit WHERE household_id = $1 AND action = 'network_household_update'",
    )
    .bind(hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(detail["changed_fields"][0], "name");
    assert!(!detail.to_string().contains("secret"));
    handle.abort();
}

// ─── Gateway enablement ──────────────────────────────────────────────────────

#[sqlx::test]
async fn gateway_disable_reenable_and_irreversible_revoke(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let hid = bootstrap_as(&admin, "Home").await;
    let gid = create_gateway(&admin, hid).await;
    let token = issue(&admin, hid, gid).await;
    let worker = Worker::new(&base, token);
    assert_eq!(publish(&admin, hid).await.0, 200);
    admin
        .put(
            &format!("/api/network/households/{hid}/gateways/{gid}/desired-policy"),
            json!({ "revision": 1 }),
        )
        .await;
    assert_eq!(
        worker
            .post("/worker/network/policy/read", read_body(hid, gid))
            .await,
        200
    );
    assert_eq!(
        worker
            .post(
                "/worker/network/gateway/heartbeat",
                heartbeat_body(hid, gid)
            )
            .await,
        200
    );

    let path = format!("/api/network/households/{hid}/gateways/{gid}");
    assert_eq!(
        admin
            .patch_no_csrf(&path, json!({ "enabled": false }))
            .await,
        403
    );
    for body in [
        json!({}),
        json!({ "kind": "proxy" }),
        json!({ "label": " " }),
    ] {
        assert_eq!(
            admin.patch(&path, body.clone()).await.0,
            400,
            "invalid patch: {body}"
        );
    }
    assert_eq!(
        admin
            .patch(
                &format!("/api/network/households/{hid}/gateways/{}", Uuid::new_v4()),
                json!({ "enabled": false })
            )
            .await
            .0,
        404
    );

    let (status, body) = admin
        .patch(&path, json!({ "label": "Front Door DNS" }))
        .await;
    assert_eq!(status, 200, "label patch failed: {body}");
    assert_eq!(body["gateway"]["label"], "Front Door DNS");
    assert_eq!(body["changed_fields"][0], "label");
    assert_eq!(body["gateway"]["enabled"], true);

    let (status, body) = admin.patch(&path, json!({ "enabled": false })).await;
    assert_eq!(status, 200, "disable failed: {body}");
    assert_eq!(body["gateway"]["enabled"], false);
    assert_eq!(body["changed_fields"][0], "enabled");
    // Existing credentials stay in place and keep their scope: only the stored
    // active check changes, so both worker routes fail immediately.
    assert_eq!(
        worker
            .post("/worker/network/policy/read", read_body(hid, gid))
            .await,
        401
    );
    assert_eq!(
        worker
            .post(
                "/worker/network/gateway/heartbeat",
                heartbeat_body(hid, gid)
            )
            .await,
        401
    );

    let (status, body) = admin.patch(&path, json!({ "enabled": true })).await;
    assert_eq!(status, 200, "re-enable failed: {body}");
    assert_eq!(body["gateway"]["enabled"], true);
    assert_eq!(
        worker
            .post("/worker/network/policy/read", read_body(hid, gid))
            .await,
        200
    );
    let text = serde_json::to_string(&body).unwrap();
    assert!(!text.contains("applied") && !text.contains("protected"));

    // Revocation is irreversible; a revoked gateway cannot be re-enabled and
    // its credentials stay revoked.
    assert_eq!(admin.delete(&path).await.0, 200);
    assert_eq!(admin.patch(&path, json!({ "enabled": true })).await.0, 409);
    assert_eq!(
        worker
            .post("/worker/network/policy/read", read_body(hid, gid))
            .await,
        401
    );
    let creds = admin.get(&format!("{path}/credentials")).await.1;
    assert!(creds["credentials"][0]["revoked_at"].as_str().is_some());
    assert_eq!(
        creds["credentials"][0]["allowed_commands"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    handle.abort();
}

// ─── Conservative deletes ────────────────────────────────────────────────────

#[sqlx::test]
async fn referenced_inventory_deletes_are_refused_without_cascade(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let stranger = insert_user(&pool, "stranger", "admin").await;
    let (st, sc) = session_for(&pool, stranger, "stranger").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let other_http = Http::new(&base, st, sc);
    let hid = bootstrap_as(&admin, "Home").await;
    let hid_b = create_household(&admin, "Other").await;
    grant(&admin, hid_b, stranger, "network_admin").await;

    let person = create_person(&admin, hid, "Owner", false).await;
    let device = create_device(&admin, hid, "dev-one").await;
    let assignment = create_assignment(&admin, hid, person, device).await;
    let connection = create_connection(&admin, hid, device, assignment, "active").await;
    let free_person = create_person(&admin, hid, "Free", false).await;
    let free_device = create_device(&admin, hid, "dev-free").await;
    let foreign_person = create_person(&other_http, hid_b, "Foreign", false).await;

    let audit_before =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM network_audit WHERE household_id = $1")
            .bind(hid)
            .fetch_one(&pool)
            .await
            .unwrap();
    let person_path = format!("/api/network/households/{hid}/persons/{person}");
    let device_path = format!("/api/network/households/{hid}/devices/{device}");
    let assignment_path = format!("/api/network/households/{hid}/assignments/{assignment}");
    let connection_path = format!("/api/network/households/{hid}/connections/{connection}");
    assert_eq!(admin.delete_no_csrf(&person_path).await, 403);
    assert_eq!(
        other_http.delete(&person_path).await.0,
        403,
        "no cross-household scope"
    );
    assert_eq!(
        admin
            .delete(&format!(
                "/api/network/households/{hid}/persons/{foreign_person}"
            ))
            .await
            .0,
        404,
        "foreign object id is not discoverable here"
    );

    for path in [
        &person_path,
        &device_path,
        &assignment_path,
        &connection_path,
    ] {
        let (status, body) = admin.delete(path).await;
        assert_eq!(status, 409, "referenced delete must be 409: {path} {body}");
        assert!(
            body["error"].as_str().unwrap().len() < 160,
            "error must stay bounded: {body}"
        );
    }
    // Every referenced row and the audit trail survive a rejected delete.
    let person_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM network_persons WHERE household_id = $1 AND id = $2)",
    )
    .bind(hid)
    .bind(person)
    .fetch_one(&pool)
    .await
    .unwrap();
    let device_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM network_devices WHERE household_id = $1 AND id = $2)",
    )
    .bind(hid)
    .bind(device)
    .fetch_one(&pool)
    .await
    .unwrap();
    let assignment_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM network_assignments WHERE household_id = $1 AND id = $2)",
    )
    .bind(hid)
    .bind(assignment)
    .fetch_one(&pool)
    .await
    .unwrap();
    let connection_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM network_connections WHERE household_id = $1 AND id = $2)",
    )
    .bind(hid)
    .bind(connection)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(person_exists && device_exists && assignment_exists && connection_exists);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM network_audit WHERE household_id = $1")
            .bind(hid)
            .fetch_one(&pool)
            .await
            .unwrap(),
        audit_before
    );

    // Active status blocks a connection until the admin records it inactive.
    assert_eq!(admin.delete(&connection_path).await.0, 409);
    assert_eq!(
        admin
            .patch(
                &connection_path,
                json!({ "status": "inactive", "revoked_at": null })
            )
            .await
            .0,
        200
    );
    assert_eq!(admin.delete(&connection_path).await.0, 200);
    assert_eq!(admin.delete(&connection_path).await.0, 404);
    assert_eq!(admin.delete(&assignment_path).await.0, 200);
    assert_eq!(admin.delete(&assignment_path).await.0, 404);
    assert_eq!(admin.delete(&device_path).await.0, 200);
    assert_eq!(admin.delete(&device_path).await.0, 404);

    // Unreferenced metadata deletes cleanly and repeats are 404.
    for path in [
        format!("/api/network/households/{hid}/persons/{free_person}"),
        format!("/api/network/households/{hid}/devices/{free_device}"),
    ] {
        assert_eq!(admin.delete(&path).await.0, 200, "delete failed: {path}");
        assert_eq!(admin.delete(&path).await.0, 404, "repeat must be 404");
    }
    let delete_audits: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_audit \
         WHERE household_id = $1 AND action IN \
         ('network_person_delete','network_device_delete','network_assignment_delete','network_connection_delete')",
    )
    .bind(hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        delete_audits, 5,
        "each successful delete is audited; refusals are not"
    );
    handle.abort();
}

#[sqlx::test]
async fn target_row_lock_blocks_concurrent_fk_insert(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let hid = bootstrap_as(&admin, "Home").await;
    let person = create_person(&admin, hid, "Locked", false).await;
    let device = create_device(&admin, hid, "lock-device").await;

    // A delete mutator holds the household row lock and then the person row
    // FOR UPDATE before counting references. A concurrent FK insert that does
    // not lock the household must block on the person's KEY SHARE lock.
    let mut guard = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM network_households WHERE id = $1 FOR UPDATE")
        .bind(hid)
        .execute(&mut *guard)
        .await
        .unwrap();
    sqlx::query("SELECT id FROM network_persons WHERE household_id = $1 AND id = $2 FOR UPDATE")
        .bind(hid)
        .bind(person)
        .execute(&mut *guard)
        .await
        .unwrap();

    let insert_pool = pool.clone();
    let insert_person = person;
    let mut pending = tokio::spawn(async move {
        sqlx::query(
            "INSERT INTO network_assignments (household_id, person_id, device_id) \
             VALUES ($1, $2, $3)",
        )
        .bind(hid)
        .bind(insert_person)
        .bind(device)
        .execute(&insert_pool)
        .await
        .is_ok()
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(400), &mut pending)
            .await
            .is_err(),
        "FK insert must wait while the delete decision is being made"
    );
    guard.rollback().await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(5), pending)
            .await
            .unwrap()
            .unwrap(),
        "insert succeeds once the lock is released"
    );
    assert_eq!(
        admin
            .delete(&format!("/api/network/households/{hid}/persons/{person}"))
            .await
            .0,
        409,
        "the new assignment now blocks the delete"
    );
    handle.abort();
}

/// Exercise the real HTTP insert after its pre-check passes but while the
/// deleting transaction still holds the parent row. Observe the database lock
/// wait before committing, rather than relying on a timing-only sleep.
#[sqlx::test]
async fn committed_delete_racing_http_insert_returns_conflict(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let hid = bootstrap_as(&admin, "Home").await;
    let person = create_person(&admin, hid, "Deleted", false).await;
    let device = create_device(&admin, hid, "race-device").await;
    let mut deleting = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM network_persons WHERE id = $1 FOR UPDATE")
        .bind(person)
        .execute(&mut *deleting)
        .await
        .unwrap();
    let request = admin.clone();
    let pending = tokio::spawn(async move {
        request
            .post(
                &format!("/api/network/households/{hid}/assignments"),
                json!({"person_id":person,"device_id":device}),
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock' AND query ILIKE '%INSERT INTO network_assignments%')")
                .fetch_one(&pool).await.unwrap();
            if blocked { break; }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.expect("HTTP insert must reach its FK lock wait after pre-checks");
    sqlx::query("DELETE FROM network_persons WHERE id = $1")
        .bind(person)
        .execute(&mut *deleting)
        .await
        .unwrap();
    deleting.commit().await.unwrap();
    let (status, body) = pending.await.unwrap();
    assert_eq!(status, 409, "{body}");
    assert!(!body.to_string().contains("23503"));
    let rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM network_assignments WHERE household_id = $1")
            .bind(hid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(rows, 0);
    handle.abort();
}

// ─── Atomic default profile ──────────────────────────────────────────────────

#[sqlx::test]
async fn default_profile_selection_is_atomic_and_preserves_nullable_notes(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let hid = bootstrap_as(&admin, "Home").await;
    let other_hid = create_household(&admin, "Other").await;

    let a = create_person(&admin, hid, "A", true).await;
    let b = create_person(&admin, hid, "B", true).await;
    assert_eq!(count_defaults(&pool, hid).await, 1);
    assert!(!person_is_default(&pool, a).await && person_is_default(&pool, b).await);

    // A missing or foreign target cannot clear the existing default.
    assert_eq!(
        admin
            .patch(
                &format!("/api/network/households/{hid}/persons/{}", Uuid::new_v4()),
                json!({ "is_default_profile": true })
            )
            .await
            .0,
        404
    );
    let foreign = create_person(&admin, other_hid, "Foreign", false).await;
    assert_eq!(
        admin
            .patch(
                &format!("/api/network/households/{hid}/persons/{foreign}"),
                json!({ "is_default_profile": true })
            )
            .await
            .0,
        404
    );
    assert_eq!(count_defaults(&pool, hid).await, 1);
    assert!(person_is_default(&pool, b).await);

    // Unsetting leaves zero defaults legal; the next explicit create fills it.
    assert_eq!(
        admin
            .patch(
                &format!("/api/network/households/{hid}/persons/{b}"),
                json!({ "is_default_profile": false })
            )
            .await
            .0,
        200
    );
    assert_eq!(count_defaults(&pool, hid).await, 0);
    let c = create_person(&admin, hid, "C", true).await;
    assert_eq!(count_defaults(&pool, hid).await, 1);
    assert!(person_is_default(&pool, c).await);

    // Two concurrent promotions both succeed with exactly one final default.
    let path_a = format!("/api/network/households/{hid}/persons/{a}");
    let path_c = format!("/api/network/households/{hid}/persons/{c}");
    let client_a = admin.clone();
    let client_c = admin.clone();
    let (ra, rc) = tokio::join!(
        client_a.patch(&path_a, json!({ "is_default_profile": true })),
        client_c.patch(&path_c, json!({ "is_default_profile": true }))
    );
    assert_eq!(ra.0, 200, "{ra:?}");
    assert_eq!(rc.0, 200, "{rc:?}");
    assert_eq!(count_defaults(&pool, hid).await, 1);

    // Accepted nullable-note semantics: omission keeps, explicit null clears.
    let path = format!("/api/network/households/{hid}/persons/{a}");
    assert_eq!(admin.patch(&path, json!({ "note": "hello" })).await.0, 200);
    let note: Option<String> = sqlx::query_scalar("SELECT note FROM network_persons WHERE id = $1")
        .bind(a)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(note.as_deref(), Some("hello"));
    assert_eq!(
        admin.patch(&path, json!({ "display_name": "A2" })).await.0,
        200
    );
    let note: Option<String> = sqlx::query_scalar("SELECT note FROM network_persons WHERE id = $1")
        .bind(a)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        note.as_deref(),
        Some("hello"),
        "omission must keep the note"
    );
    assert_eq!(admin.patch(&path, json!({ "note": null })).await.0, 200);
    let note: Option<String> = sqlx::query_scalar("SELECT note FROM network_persons WHERE id = $1")
        .bind(a)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(note.is_none(), "explicit null must clear the note");
    handle.abort();
}

#[sqlx::test(migrations = "./migrations")]
async fn managed_profile_policy_pins_prevent_device_deletion_until_explicit_unassignment(
    pool: PgPool,
) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "managed-profile-owner", "admin").await;
    let (token, csrf) = session_for(&pool, owner, "managed-profile-owner").await;
    let admin = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&admin, "Managed home").await;
    let device = create_device(&admin, hid, "managed-device").await;
    let gid = create_gateway(&admin, hid).await;
    let policies = format!("/api/network/households/{hid}/policies");
    let desired = format!("/api/network/households/{hid}/gateways/{gid}/desired-policy");
    let device_path = format!("/api/network/households/{hid}/devices/{device}");
    let mut body = policy_body();
    body["device_profiles"] = json!({"limited": []});
    body["device_profile_assignments"] = json!({
        "by_device": {(device.to_string()): "limited"}, "fallback_profile": "limited"
    });
    let (status, saved) = admin.post(&policies, body.clone()).await;
    assert_eq!(status, 200, "{saved}");
    let first = saved["revision"].as_u64().unwrap();
    assert_eq!(admin.delete(&device_path).await.0, 409);
    assert_eq!(admin.put(&desired, json!({"revision":first})).await.0, 200);

    body["device_profile_assignments"]["by_device"] = json!({});
    body["expected_revision"] = json!(first);
    let (status, saved) = admin.post(&policies, body).await;
    assert_eq!(status, 200, "{saved}");
    let second = saved["revision"].as_u64().unwrap();
    assert_eq!(
        admin.delete(&device_path).await.0,
        409,
        "older desired revision still references the device"
    );
    assert_eq!(admin.put(&desired, json!({"revision":second})).await.0, 200);
    assert_eq!(admin.delete(&device_path).await.0, 200);
    let (status, response) = admin
        .post(
            &format!("{policies}/rollback"),
            json!({"source_revision":first,"expected_revision":second}),
        )
        .await;
    assert_eq!(
        status, 400,
        "rollback must revalidate deleted inventory: {response}"
    );
    let latest: i64 =
        sqlx::query_scalar("SELECT MAX(revision) FROM network_policies WHERE household_id = $1")
            .bind(hid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(latest, second as i64);
    handle.abort();
}

async fn damaged_pinned_policy_cannot_release_device(pool: PgPool, older_desired: bool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "damaged-policy-owner", "admin").await;
    let (token, csrf) = session_for(&pool, owner, "damaged-policy-owner").await;
    let admin = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&admin, "Integrity home").await;
    let device = create_device(&admin, hid, "integrity-device").await;
    let policies = format!("/api/network/households/{hid}/policies");
    let mut body = policy_body();
    body["device_profiles"] = json!({"limited": []});
    body["device_profile_assignments"] = json!({
        "by_device": {(device.to_string()): "limited"}, "fallback_profile": "limited"
    });
    let (status, first) = admin.post(&policies, body.clone()).await;
    assert_eq!(status, 200, "{first}");
    let revision = first["revision"].as_i64().unwrap();
    let head = if older_desired {
        let gid = create_gateway(&admin, hid).await;
        assert_eq!(
            admin
                .put(
                    &format!("/api/network/households/{hid}/gateways/{gid}/desired-policy"),
                    json!({"revision":revision}),
                )
                .await
                .0,
            200
        );
        body["device_profile_assignments"]["by_device"] = json!({});
        body["expected_revision"] = json!(revision);
        let (status, next) = admin.post(&policies, body).await;
        assert_eq!(status, 200, "{next}");
        next["revision"].as_i64().unwrap()
    } else {
        revision
    };
    let original: (Vec<u8>, String) = sqlx::query_as(
        "SELECT body, body_sha256 FROM network_policies WHERE household_id = $1 AND revision = $2",
    )
    .bind(hid)
    .bind(revision)
    .fetch_one(&pool)
    .await
    .unwrap();
    let original_value: Value = serde_json::from_slice(&original.0).unwrap();
    let audit_before: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM network_audit WHERE household_id = $1")
            .bind(hid)
            .fetch_one(&pool)
            .await
            .unwrap();
    for mode in 0..3 {
        let mut corrupted = original_value.clone();
        match mode {
            0 => {
                corrupted
                    .as_object_mut()
                    .unwrap()
                    .remove("device_profile_assignments");
            }
            1 => corrupted["device_profile_assignments"] = Value::Null,
            _ => {
                corrupted["device_profile_assignments"]
                    .as_object_mut()
                    .unwrap()
                    .remove("by_device");
            }
        }
        let damaged = serde_json::to_vec(&corrupted).unwrap();
        // Inject damage only in this isolated test database. The immutable
        // policy trigger is restored in the same transaction before HTTP runs;
        // rollback also restores it if fixture construction fails.
        let mut damage_tx = pool.begin().await.unwrap();
        let original_guard_enabled: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pg_trigger WHERE tgrelid = 'network_policies'::regclass AND tgname = 'network_policies_no_update' AND tgenabled = 'O')",
        )
        .fetch_one(&mut *damage_tx)
        .await
        .unwrap();
        assert!(
            original_guard_enabled,
            "production immutable trigger must be enabled"
        );
        sqlx::query("ALTER TABLE network_policies DISABLE TRIGGER network_policies_no_update")
            .execute(&mut *damage_tx)
            .await
            .unwrap();
        // Deliberately retain the old checksum: the service must not repair it.
        sqlx::query(
            "UPDATE network_policies SET body = $3 WHERE household_id = $1 AND revision = $2",
        )
        .bind(hid)
        .bind(revision)
        .bind(&damaged)
        .execute(&mut *damage_tx)
        .await
        .unwrap();
        sqlx::query("ALTER TABLE network_policies ENABLE TRIGGER network_policies_no_update")
            .execute(&mut *damage_tx)
            .await
            .unwrap();
        damage_tx.commit().await.unwrap();
        let immutable_guard_enabled: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pg_trigger WHERE tgrelid = 'network_policies'::regclass AND tgname = 'network_policies_no_update' AND tgenabled = 'O')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(immutable_guard_enabled, original_guard_enabled);
        let (status, rejected) = admin
            .delete(&format!("/api/network/households/{hid}/devices/{device}"))
            .await;
        assert_eq!(status, 409, "damaged policy allowed deletion: {rejected}");
        assert!(rejected["error"]
            .as_str()
            .unwrap()
            .contains("stored policy"));
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM network_devices WHERE household_id = $1 AND id = $2)",
        )
        .bind(hid)
        .bind(device)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(exists);
        let retained: (Vec<u8>, String) = sqlx::query_as(
            "SELECT body, body_sha256 FROM network_policies WHERE household_id = $1 AND revision = $2",
        ).bind(hid).bind(revision).fetch_one(&pool).await.unwrap();
        assert_eq!(retained.0, damaged);
        assert_eq!(retained.1, original.1);
        let current: i64 = sqlx::query_scalar(
            "SELECT MAX(revision) FROM network_policies WHERE household_id = $1",
        )
        .bind(hid)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(current, head);
        let audits: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM network_audit WHERE household_id = $1")
                .bind(hid)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(audits, audit_before);
    }
    handle.abort();
}

#[sqlx::test(migrations = "./migrations")]
async fn damaged_current_policy_refuses_device_delete_without_repair(pool: PgPool) {
    damaged_pinned_policy_cannot_release_device(pool, false).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn damaged_older_desired_policy_refuses_device_delete_without_repair(pool: PgPool) {
    damaged_pinned_policy_cannot_release_device(pool, true).await;
}

#[sqlx::test]
async fn device_merge_is_reviewed_scoped_reversible_and_preserves_inventory(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "merge-owner", "admin").await;
    let (token, csrf) = session_for(&pool, owner, "merge-owner").await;
    let admin = Http::new(&base, token.clone(), csrf);
    let hid = bootstrap_as(&admin, "Home").await;
    let a = create_device(&admin, hid, "aabbcc001122").await;
    let b = create_device(&admin, hid, "aabbcc003344").await;
    let c = create_device(&admin, hid, "aabbcc005566").await;
    let path = format!("/api/network/households/{hid}/device-links");
    let selection = json!({"primary_device_id":a,"secondary_device_id":b});
    let (status, preview) = admin
        .post(&format!("{path}/preview"), selection.clone())
        .await;
    assert_eq!(status, 200, "{preview}");
    assert_eq!(preview["blockers"], json!([]));
    assert_eq!(
        admin.post(&path, selection.clone()).await.0,
        409,
        "a review is required"
    );
    let no_csrf = admin
        .client
        .post(format!("{base}{path}"))
        .header("cookie", format!("session={token}"))
        .json(&json!({"primary_device_id":a,"secondary_device_id":b,"review":preview["review"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(no_csrf.status().as_u16(), 403);
    // A settings change invalidates the preview rather than applying stale choices.
    sqlx::query("UPDATE network_devices SET label='Ethernet' WHERE id=$1")
        .bind(b)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        admin
            .post(
                &path,
                json!({"primary_device_id":a,"secondary_device_id":b,"review":preview["review"]})
            )
            .await
            .0,
        409
    );
    let (_, preview) = admin.post(&format!("{path}/preview"), selection).await;
    assert_eq!(
        admin
            .post(
                &path,
                json!({"primary_device_id":a,"secondary_device_id":b,"review":preview["review"]})
            )
            .await
            .0,
        200
    );
    let (_, links) = admin.get(&path).await;
    assert_eq!(
        links["links"],
        json!([{"primary_device_id":a,"secondary_device_id":b}])
    );
    // Chaining a member into another group must not hide or lose its parent.
    assert_eq!(
        admin
            .post(
                &format!("{path}/preview"),
                json!({"primary_device_id":b,"secondary_device_id":c})
            )
            .await
            .0,
        409
    );
    let outsider = insert_user(&pool, "merge-outsider", "admin").await;
    let (token, csrf) = session_for(&pool, outsider, "merge-outsider").await;
    let other = Http::new(&base, token, csrf);
    assert_eq!(other.get(&path).await.0, 403);
    assert_eq!(other.delete(&format!("{path}/{b}")).await.0, 403);
    let other_home = create_household(&admin, "Other home").await;
    let foreign = create_device(&admin, other_home, "aabbcc007788").await;
    assert_eq!(
        admin
            .post(
                &format!("{path}/preview"),
                json!({"primary_device_id":a,"secondary_device_id":foreign})
            )
            .await
            .0,
        404
    );
    assert_eq!(admin.delete(&format!("{path}/{b}")).await.0, 200);
    assert_eq!(admin.get(&path).await.1["links"], json!([]));
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM network_devices WHERE household_id=$1 AND id=ANY($2)",
    )
    .bind(hid)
    .bind(vec![a, b, c])
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 3, "merging never deletes original identities");
    let audit:i64=sqlx::query_scalar("SELECT count(*) FROM network_audit WHERE household_id=$1 AND action IN ('device_merge','device_separate')")
        .bind(hid).fetch_one(&pool).await.unwrap();
    assert_eq!(audit, 2);
    handle.abort();
}

#[sqlx::test]
async fn device_merge_flags_conflicting_people(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "merge-conflict-owner", "admin").await;
    let (token, csrf) = session_for(&pool, owner, "merge-conflict-owner").await;
    let admin = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&admin, "Home").await;
    let a = create_device(&admin, hid, "wifi112233").await;
    let b = create_device(&admin, hid, "ethernet112233").await;
    let p = create_person(&admin, hid, "Person one", false).await;
    let q = create_person(&admin, hid, "Person two", false).await;
    create_assignment(&admin, hid, p, a).await;
    create_assignment(&admin, hid, q, b).await;
    let path = format!("/api/network/households/{hid}/device-links");
    let (status, preview) = admin
        .post(
            &format!("{path}/preview"),
            json!({"primary_device_id":a,"secondary_device_id":b}),
        )
        .await;
    assert_eq!(status, 200, "{preview}");
    assert!(preview["blockers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v.as_str().unwrap().contains("different people")));
    assert_eq!(
        admin
            .post(
                &path,
                json!({"primary_device_id":a,"secondary_device_id":b,"review":preview["review"]})
            )
            .await
            .0,
        409
    );
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM network_assignments WHERE household_id=$1 AND active",
    )
    .bind(hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 2);
    handle.abort();
}

#[sqlx::test]
async fn device_remove_and_restore_preserve_group_history_and_discovery_key(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "device-remove-owner", "admin").await;
    let (token, csrf) = session_for(&pool, owner, "device-remove-owner").await;
    let admin = Http::new(&base, token.clone(), csrf);
    let hid = bootstrap_as(&admin, "Home").await;
    let a = create_device(&admin, hid, "aabbcc887766").await;
    let b = create_device(&admin, hid, "aabbcc887755").await;
    let person = create_person(&admin, hid, "Saved owner", false).await;
    create_assignment(&admin, hid, person, b).await;
    let links = format!("/api/network/households/{hid}/device-links");
    let (_, preview) = admin
        .post(
            &format!("{links}/preview"),
            json!({"primary_device_id":a,"secondary_device_id":b}),
        )
        .await;
    assert_eq!(
        admin
            .post(
                &links,
                json!({"primary_device_id":a,"secondary_device_id":b,"review":preview["review"]})
            )
            .await
            .0,
        200
    );
    let root = format!("/api/network/households/{hid}");
    let response = admin
        .client
        .post(format!("{base}{root}/devices/{a}/remove"))
        .header("cookie", format!("session={token}"))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 403);
    assert_eq!(
        admin
            .post(&format!("{root}/devices/{a}/remove"), json!({}))
            .await
            .0,
        200
    );
    assert!(admin.get(&format!("{root}/devices")).await.1["devices"]
        .as_array()
        .unwrap()
        .is_empty());
    let (_, removed) = admin.get(&format!("{root}/removed-devices")).await;
    assert_eq!(
        removed["devices"].as_array().unwrap().len(),
        1,
        "one removed physical device, not two interfaces"
    );
    // Router discovery's idempotent key upsert must keep the same removed identity.
    let rediscovered:Uuid=sqlx::query_scalar("INSERT INTO network_devices(household_id,canonical_key,label,device_type,shared) VALUES($1,'aabbcc887766','Router name','other',false) ON CONFLICT(household_id,canonical_key) DO UPDATE SET canonical_key=EXCLUDED.canonical_key RETURNING id")
        .bind(hid).fetch_one(&pool).await.unwrap();
    assert_eq!(rediscovered, a);
    assert!(admin.get(&format!("{root}/devices")).await.1["devices"]
        .as_array()
        .unwrap()
        .is_empty());
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM network_assignments WHERE household_id=$1 AND device_id=$2 AND active").bind(hid).bind(b).fetch_one(&pool).await.unwrap();
    assert_eq!(count, 1);
    let outsider = insert_user(&pool, "device-remove-outsider", "admin").await;
    let (token, csrf) = session_for(&pool, outsider, "device-remove-outsider").await;
    let other = Http::new(&base, token, csrf);
    assert_eq!(
        other
            .post(&format!("{root}/devices/{a}/restore"), json!({}))
            .await
            .0,
        403
    );
    assert_eq!(other.get(&format!("{root}/removed-devices")).await.0, 403);
    assert_eq!(
        admin
            .post(&format!("{root}/devices/{b}/restore"), json!({}))
            .await
            .0,
        200
    );
    assert_eq!(
        admin.get(&format!("{root}/devices")).await.1["devices"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(
        admin.get(&format!("{root}/removed-devices")).await.1["devices"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    handle.abort();
}

#[sqlx::test]
async fn device_people_edit_is_atomic_scoped_and_keeps_agent_identity(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "device-people-owner", "admin").await;
    let (token, csrf) = session_for(&pool, owner, "device-people-owner").await;
    let admin = Http::new(&base, token.clone(), csrf);
    let hid = bootstrap_as(&admin, "Home").await;
    let a = create_device(&admin, hid, "peoplewifi112233").await;
    let b = create_device(&admin, hid, "peoplewired112233").await;
    let p = create_person(&admin, hid, "First owner", false).await;
    let q = create_person(&admin, hid, "New owner", false).await;
    let assignment = create_assignment(&admin, hid, p, a).await;
    let links = format!("/api/network/households/{hid}/device-links");
    let (_, preview) = admin
        .post(
            &format!("{links}/preview"),
            json!({"primary_device_id":a,"secondary_device_id":b}),
        )
        .await;
    assert_eq!(
        admin
            .post(
                &links,
                json!({"primary_device_id":a,"secondary_device_id":b,"review":preview["review"]})
            )
            .await
            .0,
        200
    );
    let agent: Uuid = sqlx::query_scalar(
        "INSERT INTO agents(name) VALUES('device-people-preserved-agent') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO network_household_agents(household_id,agent_id,enrolled_by) VALUES($1,$2,$3)",
    )
    .bind(hid)
    .bind(agent)
    .bind(owner)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE network_assignments SET agent_id=$1 WHERE id=$2")
        .bind(agent)
        .bind(assignment)
        .execute(&pool)
        .await
        .unwrap();
    let path = format!("/api/network/households/{hid}/devices/{a}/people");
    assert_eq!(
        admin
            .put(&path, json!({"person_ids":[q],"device_ids":[a]}))
            .await
            .0,
        409,
        "stale group must be reviewed again"
    );
    let body = json!({"person_ids":[q],"device_ids":[a,b]});
    let response = admin
        .client
        .put(format!("{base}{path}"))
        .header("cookie", format!("session={token}"))
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 403);
    let other_home = create_household(&admin, "Other home").await;
    let foreign = create_person(&admin, other_home, "Other person", false).await;
    assert_eq!(
        admin
            .put(&path, json!({"person_ids":[foreign],"device_ids":[a,b]}))
            .await
            .0,
        404
    );
    let (status, result) = admin.put(&path, body).await;
    assert_eq!(status, 200, "{result}");
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM network_assignments WHERE household_id=$1 AND person_id=$2 AND active").bind(hid).bind(q).fetch_one(&pool).await.unwrap();
    assert_eq!(count, 2);
    let wrong_agent:i64=sqlx::query_scalar("SELECT count(*) FROM network_assignments WHERE household_id=$1 AND person_id=$2 AND agent_id IS NOT NULL").bind(hid).bind(q).fetch_one(&pool).await.unwrap();
    assert_eq!(
        wrong_agent, 0,
        "ownership must not transfer a verified agent identity"
    );
    let retained:i64=sqlx::query_scalar("SELECT count(*) FROM network_connections WHERE household_id=$1 AND device_id=$2 AND enrolled_agent_id=$3 AND status='unknown'").bind(hid).bind(a).bind(agent).fetch_one(&pool).await.unwrap();
    assert_eq!(retained, 1);
    assert_eq!(
        admin
            .put(&path, json!({"person_ids":[],"device_ids":[a,b]}))
            .await
            .0,
        200
    );
    let active: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM network_assignments WHERE household_id=$1 AND active",
    )
    .bind(hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(active, 0);
    // Agent removal stays explicit; clearing an owner is not deleting an agent.
    assert_eq!(
        admin
            .post(
                &format!("/api/network/households/{hid}/devices/{a}/remove"),
                json!({})
            )
            .await
            .0,
        409
    );
    handle.abort();
}

#[sqlx::test]
async fn people_directory_unifies_verified_profiles_and_controls_signin(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "people-owner", "admin").await;
    let (token, csrf) = session_for(&pool, owner, "people-owner").await;
    let admin = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&admin, "Home").await;
    let existing = insert_user(&pool, "existing-member", "viewer").await;
    let pid = create_person(&admin, hid, "Existing family name", false).await;
    sqlx::query("INSERT INTO dashboard_identities(issuer,subject,user_id,preferred_username,name) VALUES('https://id.example/','existing-subject',$1,'existing-member','Existing member')").bind(existing).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO network_family_members(household_id,issuer,subject,display_name,person_id,approved_at) VALUES($1,'https://id.example/','existing-subject','Existing member',$2,clock_timestamp())").bind(hid).bind(pid).execute(&pool).await.unwrap();
    let device = create_device(&admin, hid, "people-directory-device").await;
    create_assignment(&admin, hid, pid, device).await;
    let entries = vec![
        super::people_directory::DirectoryPerson {
            issuer: "https://id.example/".into(),
            subject: "existing-subject".into(),
            username: "existing-member".into(),
            name: "Existing member".into(),
            email: None,
            active: true,
        },
        super::people_directory::DirectoryPerson {
            issuer: "https://id.example/".into(),
            subject: "new-subject".into(),
            username: "new-member".into(),
            name: "Existing family name".into(),
            email: None,
            active: true,
        },
    ];
    let mut tx = pool.begin().await.unwrap();
    crate::auth::users::db::lifecycle::account_lock(&mut tx)
        .await
        .unwrap();
    super::db::lock_household(&mut tx, hid).await.unwrap();
    assert_eq!(
        super::people_directory::import_on_conn(
            &mut tx,
            hid,
            &entries,
            &["unusable".into(), "unusable".into()]
        )
        .await
        .unwrap(),
        2
    );
    tx.commit().await.unwrap();
    let linked: Option<Uuid> =
        sqlx::query_scalar("SELECT account_user_id FROM network_persons WHERE id=$1")
            .bind(pid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        linked,
        Some(existing),
        "reuse exact verified family identity, not a duplicate profile"
    );
    let (new_pid,new_uid):(Uuid,Uuid)=sqlx::query_as("SELECT id,account_user_id FROM network_persons WHERE household_id=$1 AND directory_subject='new-subject'").bind(hid).fetch_one(&pool).await.unwrap();
    assert_ne!(new_pid, pid, "same name cannot merge different identities");
    let enabled: bool = sqlx::query_scalar("SELECT login_enabled FROM dashboard_users WHERE id=$1")
        .bind(new_uid)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!enabled);
    let last_login: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar("SELECT last_login_at FROM dashboard_identities WHERE user_id=$1")
            .bind(new_uid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(last_login.is_none(), "directory sync is not a login");
    let token = "new-person-oidc-cookie";
    let hash = crate::auth::secrets::sha256_hex_bytes(token.as_bytes());
    assert!(
        crate::auth::users::db::sessions::dashboard_oidc_session_create(
            &pool,
            &hash,
            new_uid,
            Utc::now() + ChronoDuration::hours(1),
            None,
            "new-csrf",
            "https://id.example/",
            "new-subject"
        )
        .await
        .is_err(),
        "disabled account cannot obtain a session"
    );
    let path = format!("/api/network/households/{hid}/people/{new_pid}/sign-in");
    assert_eq!(admin.post(&path, json!({"enabled":true})).await.0, 200);
    crate::auth::users::db::sessions::dashboard_oidc_session_create(
        &pool,
        &hash,
        new_uid,
        Utc::now() + ChronoDuration::hours(1),
        None,
        "new-csrf",
        "https://id.example/",
        "new-subject",
    )
    .await
    .unwrap();
    let member = Http::new(&base, token.into(), "new-csrf".into());
    assert_eq!(member.get("/api/me").await.0, 200);
    assert_eq!(
        member
            .get(&format!("/api/network/households/{hid}/people"))
            .await
            .0,
        403,
        "sign-in does not confer administrator access"
    );
    assert_eq!(member.post(&path, json!({"enabled":false})).await.0, 403);
    assert_eq!(admin.post(&path, json!({"enabled":false})).await.0, 200);
    assert_eq!(
        member.get("/api/me").await.0,
        401,
        "turning off sign-in revokes the active cookie"
    );
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM network_assignments WHERE household_id=$1 AND person_id=$2 AND device_id=$3 AND active").bind(hid).bind(pid).bind(device).fetch_one(&pool).await.unwrap();
    assert_eq!(
        count, 1,
        "device ownership and history remain linked to the original profile"
    );
    // Sync is idempotent and cannot turn sign-in back on.
    let mut tx = pool.begin().await.unwrap();
    crate::auth::users::db::lifecycle::account_lock(&mut tx)
        .await
        .unwrap();
    super::db::lock_household(&mut tx, hid).await.unwrap();
    super::people_directory::import_on_conn(
        &mut tx,
        hid,
        &entries,
        &["unusable".into(), "unusable".into()],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let again: Uuid = sqlx::query_scalar(
        "SELECT id FROM network_persons WHERE household_id=$1 AND directory_subject='new-subject'",
    )
    .bind(hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(again, new_pid);
    let enabled: bool = sqlx::query_scalar("SELECT login_enabled FROM dashboard_users WHERE id=$1")
        .bind(new_uid)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!enabled);
    let root_pid: Uuid = sqlx::query_scalar(
        "SELECT id FROM network_persons WHERE household_id=$1 AND account_user_id=$2",
    )
    .bind(hid)
    .bind(owner)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        admin
            .post(
                &format!("/api/network/households/{hid}/people/{root_pid}/sign-in"),
                json!({"enabled":false})
            )
            .await
            .0,
        409,
        "parent login stays protected"
    );
    handle.abort();
}

#[sqlx::test]
async fn people_local_profile_has_optional_signin_without_extra_admin_grants(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "optional-owner", "admin").await;
    let (token, csrf) = session_for(&pool, owner, "optional-owner").await;
    let admin = Http::new(&base, token.clone(), csrf);
    let hid = bootstrap_as(&admin, "Home").await;
    let pid = create_person(&admin, hid, "Optional login", false).await;
    let path = format!("/api/network/households/{hid}/people/{pid}/sign-in");
    let response = admin
        .client
        .post(format!("{base}{path}"))
        .header("cookie", format!("session={token}"))
        .json(&json!({"enabled":true,"username":"optional","password":"long-test-password"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 403);
    assert_eq!(
        admin
            .post(
                &path,
                json!({"enabled":true,"username":"optional","password":"long-test-password"})
            )
            .await
            .0,
        200
    );
    let uid: Uuid = sqlx::query_scalar("SELECT account_user_id FROM network_persons WHERE id=$1")
        .bind(pid)
        .fetch_one(&pool)
        .await
        .unwrap();
    let (role, enabled): (String, bool) =
        sqlx::query_as("SELECT role,login_enabled FROM dashboard_users WHERE id=$1")
            .bind(uid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(role, "viewer");
    assert!(enabled);
    let response = admin
        .client
        .post(format!("{base}/api/login"))
        .json(&json!({"username":"optional","password":"long-test-password"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    assert_eq!(admin.post(&path, json!({"enabled":false})).await.0, 200);
    let response = admin
        .client
        .post(format!("{base}/api/login"))
        .json(&json!({"username":"optional","password":"long-test-password"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 401);
    let other = create_household(&admin, "Other").await;
    let foreign = create_person(&admin, other, "Other member", false).await;
    assert_eq!(
        admin
            .post(
                &format!("/api/network/households/{hid}/people/{foreign}/sign-in"),
                json!({"enabled":true})
            )
            .await
            .0,
        404
    );
    handle.abort();
}
