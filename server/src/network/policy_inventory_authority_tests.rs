//! Source regressions for the household-transaction authority gate on network
//! inventory writes: device `shared`, connection `status`, assignment
//! create/update and network-grant creation.
//!
//! Every test is a real HTTP request through the mounted network router behind
//! session + CSRF middleware, backed by a fresh migrated PostgreSQL fixture.
//! No mock extractor and no production declaration is changed here.
//!
//! Two properties are pinned:
//!   * a legitimate household admin still succeeds, and grant insertion stays
//!     idempotent (`created: false`, no duplicate row, no rewritten `granted_at`);
//!   * an admin whose `network_admin` grant is revoked *while the request is
//!     queued on the household row lock* gets 403 from the post-lock recheck,
//!     with the target table and the household audit trail byte-for-byte
//!     unchanged. The lock wait is observed through `pg_stat_activity` under a
//!     bounded timeout, never through a fixed sleep.

use std::future::Future;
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
    let token = format!("pia-tok-{label}-{}", Uuid::new_v4());
    let csrf = format!("pia-csrf-{label}");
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
        .merge(crate::platform::routes());
    let app = Router::new()
        .nest("/api", api)
        .route_layer(from_fn_with_state(state.clone(), crate::auth::require_auth))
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

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        Self::send(self.builder(reqwest::Method::POST, path).json(&body)).await
    }

    async fn patch(&self, path: &str, body: Value) -> (u16, Value) {
        Self::send(self.builder(reqwest::Method::PATCH, path).json(&body)).await
    }
}

async fn bootstrap_as(http: &Http, name: &str) -> Uuid {
    let (status, body) = http
        .post("/api/network/bootstrap", json!({ "name": name }))
        .await;
    assert_eq!(status, 200, "bootstrap failed: {body}");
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

async fn create_person(http: &Http, hid: Uuid, name: &str) -> Uuid {
    let (status, body) = http
        .post(
            &format!("/api/network/households/{hid}/persons"),
            json!({ "display_name": name, "is_default_profile": false }),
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

async fn create_connection(http: &Http, hid: Uuid, device: Uuid, assignment: Uuid) -> Uuid {
    let (status, body) = http
        .post(
            &format!("/api/network/households/{hid}/connections"),
            json!({
                "device_id": device,
                "assignment_id": assignment,
                "kind": "dns",
                "status": "active"
            }),
        )
        .await;
    assert_eq!(status, 200, "connection failed: {body}");
    Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
}

/// Deterministic whole-table image so "stable" means every column, including
/// timestamps and audit details, not just a row count. Ordering by the encoded
/// row makes the aggregate deterministic across plans.
async fn rows_snapshot(pool: &PgPool, table: &str, hid: Uuid) -> Value {
    macro_rules! snapshot_sql {
        ($table:literal) => {
            concat!("SELECT COALESCE(jsonb_agg(to_jsonb(t) ORDER BY to_jsonb(t)::text), '[]'::jsonb) FROM ", $table, " t WHERE household_id = $1")
        };
    }
    let sql: &'static str = match table {
        "network_devices" => snapshot_sql!("network_devices"),
        "network_connections" => snapshot_sql!("network_connections"),
        "network_assignments" => snapshot_sql!("network_assignments"),
        "network_grants" => snapshot_sql!("network_grants"),
        "network_audit" => snapshot_sql!("network_audit"),
        "network_household_agents" => snapshot_sql!("network_household_agents"),
        _ => panic!("unknown test snapshot table"),
    };
    sqlx::query_scalar::<_, Value>(sql)
        .bind(hid)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn grant_count(pool: &PgPool, hid: Uuid, user_id: Uuid, name: &str) -> i64 {
    sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM network_grants \
         WHERE household_id = $1 AND user_id = $2 AND grant_name = $3",
    )
    .bind(hid)
    .bind(user_id)
    .bind(name)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn granted_at(pool: &PgPool, hid: Uuid, user_id: Uuid, name: &str) -> DateTime<Utc> {
    sqlx::query_scalar::<_, DateTime<Utc>>(
        "SELECT granted_at FROM network_grants \
         WHERE household_id = $1 AND user_id = $2 AND grant_name = $3",
    )
    .bind(hid)
    .bind(user_id)
    .bind(name)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn scalar_bool(pool: &PgPool, sql: &'static str, id: Uuid) -> bool {
    sqlx::query_scalar::<_, bool>(sql)
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn scalar_text(pool: &PgPool, sql: &'static str, id: Uuid) -> String {
    sqlx::query_scalar::<_, String>(sql)
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Hold the household row lock, revoke the caller's `network_admin` row
/// *uncommitted*, launch the HTTP mutation (its early guard still sees the old
/// row under READ COMMITTED), wait until the database proves the request is
/// queued on the household lock, then commit the revocation and release the
/// lock. The post-lock recheck must now refuse the request with 403.
async fn revoke_admin_while_queued<F, Fut>(
    pool: &PgPool,
    hid: Uuid,
    admin_id: Uuid,
    launch: F,
) -> (u16, Value)
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = (u16, Value)> + Send + 'static,
{
    let mut guard = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM network_households WHERE id = $1 FOR UPDATE")
        .bind(hid)
        .execute(&mut *guard)
        .await
        .unwrap();
    let removed = sqlx::query(
        "DELETE FROM network_grants \
         WHERE household_id = $1 AND user_id = $2 AND grant_name = 'network_admin'",
    )
    .bind(hid)
    .bind(admin_id)
    .execute(&mut *guard)
    .await
    .unwrap()
    .rows_affected();
    assert_eq!(
        removed, 1,
        "fixture requires an explicit network_admin grant on the household"
    );

    let pending = tokio::spawn(launch());

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let queued: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
                 WHERE datname = current_database() \
                   AND state = 'active' \
                   AND wait_event_type = 'Lock' \
                   AND query ILIKE '%network_households%' \
                   AND query ILIKE '%FOR UPDATE%')",
            )
            .fetch_one(pool)
            .await
            .unwrap();
            if queued {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("HTTP mutation must queue on the household row lock before the revocation commits");

    guard.commit().await.unwrap();
    pending.await.unwrap()
}

// ─── Legitimate admin writes ─────────────────────────────────────────────────

#[sqlx::test]
async fn admin_device_shared_and_connection_status_mutations_succeed(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let outsider = insert_user(&pool, "outsider", "admin").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let (ot, oc) = session_for(&pool, outsider, "outsider").await;
    let admin = Http::new(&base, at, ac);
    let outsider_http = Http::new(&base, ot, oc);
    let hid = bootstrap_as(&admin, "Home").await;
    let person = create_person(&admin, hid, "Owner").await;
    let device = create_device(&admin, hid, "shared-device").await;
    let assignment = create_assignment(&admin, hid, person, device).await;
    let connection = create_connection(&admin, hid, device, assignment).await;

    let device_path = format!("/api/network/households/{hid}/devices/{device}");
    let connection_path = format!("/api/network/households/{hid}/connections/{connection}");
    // A platform admin without the household grant never reaches the mutator.
    assert_eq!(
        outsider_http
            .patch(&device_path, json!({"shared": true}))
            .await
            .0,
        403
    );
    assert_eq!(
        outsider_http
            .patch(&connection_path, json!({"status": "inactive"}))
            .await
            .0,
        403
    );

    let (status, body) = admin.patch(&device_path, json!({ "shared": true })).await;
    assert_eq!(status, 200, "device shared patch failed: {body}");
    assert!(
        scalar_bool(
            &pool,
            "SELECT shared FROM network_devices WHERE id = $1",
            device,
        )
        .await,
        "device.shared must be persisted"
    );

    let (status, body) = admin
        .patch(&connection_path, json!({ "status": "inactive" }))
        .await;
    assert_eq!(status, 200, "connection status patch failed: {body}");
    assert_eq!(
        scalar_text(
            &pool,
            "SELECT status FROM network_connections WHERE id = $1",
            connection,
        )
        .await,
        "inactive"
    );

    for action in ["network_device_update", "network_connection_update"] {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM network_audit WHERE household_id = $1 AND action = $2",
        )
        .bind(hid)
        .bind(action)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(count, 1, "expected one audit row for {action}");
    }
    handle.abort();
}

#[sqlx::test]
async fn admin_assignment_create_and_update_succeed(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let hid = bootstrap_as(&admin, "Home").await;
    let person = create_person(&admin, hid, "Owner").await;
    let device = create_device(&admin, hid, "assignment-device").await;

    let (status, body) = admin
        .post(
            &format!("/api/network/households/{hid}/assignments"),
            json!({ "person_id": person, "device_id": device }),
        )
        .await;
    assert_eq!(status, 200, "assignment create failed: {body}");
    let assignment = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();
    assert!(
        scalar_bool(
            &pool,
            "SELECT active FROM network_assignments WHERE id = $1",
            assignment,
        )
        .await,
        "default active must be persisted"
    );

    let path = format!("/api/network/households/{hid}/assignments/{assignment}");
    let (status, body) = admin
        .patch(
            &path,
            json!({ "role": "owner", "active": false, "note": "updated" }),
        )
        .await;
    assert_eq!(status, 200, "assignment update failed: {body}");
    let (role, active, note): (String, bool, Option<String>) =
        sqlx::query_as::<_, (String, bool, Option<String>)>(
            "SELECT role, active, note FROM network_assignments WHERE id = $1",
        )
        .bind(assignment)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(role, "owner");
    assert!(!active);
    assert_eq!(note.as_deref(), Some("updated"));

    for action in ["network_assignment_create", "network_assignment_update"] {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM network_audit WHERE household_id = $1 AND action = $2",
        )
        .bind(hid)
        .bind(action)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(count, 1, "expected one audit row for {action}");
    }
    handle.abort();
}

#[sqlx::test]
async fn admin_network_grant_create_is_idempotent(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let target = insert_user(&pool, "target", "viewer").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let hid = bootstrap_as(&admin, "Home").await;
    let path = format!("/api/network/households/{hid}/grants");

    let (status, body) = admin
        .post(
            &path,
            json!({ "user_id": target, "grant": "network_admin" }),
        )
        .await;
    assert_eq!(status, 200, "grant create failed: {body}");
    assert_eq!(body["created"], true, "first grant must report created");
    assert_eq!(grant_count(&pool, hid, target, "network_admin").await, 1);
    let first_granted_at = granted_at(&pool, hid, target, "network_admin").await;

    // Repeating the identical grant is a no-op at the row level, even when it
    // goes through the same household-locked transaction path.
    let (status, body) = admin
        .post(
            &path,
            json!({ "user_id": target, "grant": "network_admin" }),
        )
        .await;
    assert_eq!(status, 200, "idempotent grant failed: {body}");
    assert_eq!(
        body["created"], false,
        "repeat grant must report created=false"
    );
    assert_eq!(grant_count(&pool, hid, target, "network_admin").await, 1);
    assert_eq!(
        granted_at(&pool, hid, target, "network_admin").await,
        first_granted_at,
        "idempotent insert must not rewrite granted_at"
    );

    // Idempotency is per (household, user, grant): a different grant name is
    // still created normally.
    let (status, body) = admin
        .post(
            &path,
            json!({ "user_id": target, "grant": "network_events" }),
        )
        .await;
    assert_eq!(status, 200, "distinct grant failed: {body}");
    assert_eq!(body["created"], true);
    assert_eq!(grant_count(&pool, hid, target, "network_events").await, 1);
    handle.abort();
}

// ─── Revoked while queued on the household lock ──────────────────────────────

#[sqlx::test]
async fn device_shared_mutation_revoked_while_queued_is_forbidden(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let hid = bootstrap_as(&admin, "Home").await;
    let device = create_device(&admin, hid, "revoked-device").await;
    let path = format!("/api/network/households/{hid}/devices/{device}");

    let devices_before = rows_snapshot(&pool, "network_devices", hid).await;
    let audit_before = rows_snapshot(&pool, "network_audit", hid).await;

    let client = admin.clone();
    let (status, body) = revoke_admin_while_queued(&pool, hid, owner, move || {
        let client = client.clone();
        let path = path.clone();
        async move { client.patch(&path, json!({ "shared": true })).await }
    })
    .await;
    assert_eq!(status, 403, "stale admin must be refused: {body}");
    assert!(
        !scalar_bool(
            &pool,
            "SELECT shared FROM network_devices WHERE id = $1",
            device,
        )
        .await,
        "shared flag must not change on a refused write"
    );
    assert_eq!(
        rows_snapshot(&pool, "network_devices", hid).await,
        devices_before
    );
    assert_eq!(
        rows_snapshot(&pool, "network_audit", hid).await,
        audit_before
    );
    handle.abort();
}

#[sqlx::test]
async fn connection_status_mutation_revoked_while_queued_is_forbidden(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let hid = bootstrap_as(&admin, "Home").await;
    let person = create_person(&admin, hid, "Owner").await;
    let device = create_device(&admin, hid, "revoked-status-device").await;
    let assignment = create_assignment(&admin, hid, person, device).await;
    let connection = create_connection(&admin, hid, device, assignment).await;
    let path = format!("/api/network/households/{hid}/connections/{connection}");

    let connections_before = rows_snapshot(&pool, "network_connections", hid).await;
    let audit_before = rows_snapshot(&pool, "network_audit", hid).await;

    let client = admin.clone();
    let (status, body) = revoke_admin_while_queued(&pool, hid, owner, move || {
        let client = client.clone();
        let path = path.clone();
        async move { client.patch(&path, json!({ "status": "inactive" })).await }
    })
    .await;
    assert_eq!(status, 403, "stale admin must be refused: {body}");
    assert_eq!(
        scalar_text(
            &pool,
            "SELECT status FROM network_connections WHERE id = $1",
            connection,
        )
        .await,
        "active",
        "connection status must not change on a refused write"
    );
    assert_eq!(
        rows_snapshot(&pool, "network_connections", hid).await,
        connections_before
    );
    assert_eq!(
        rows_snapshot(&pool, "network_audit", hid).await,
        audit_before
    );
    handle.abort();
}

#[sqlx::test]
async fn assignment_create_revoked_while_queued_is_forbidden(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let hid = bootstrap_as(&admin, "Home").await;
    let person = create_person(&admin, hid, "Owner").await;
    let device = create_device(&admin, hid, "revoked-create-device").await;

    let assignments_before = rows_snapshot(&pool, "network_assignments", hid).await;
    let audit_before = rows_snapshot(&pool, "network_audit", hid).await;

    let client = admin.clone();
    let (status, body) = revoke_admin_while_queued(&pool, hid, owner, move || {
        let client = client.clone();
        let path = format!("/api/network/households/{hid}/assignments");
        async move {
            client
                .post(&path, json!({ "person_id": person, "device_id": device }))
                .await
        }
    })
    .await;
    assert_eq!(status, 403, "stale admin must be refused: {body}");
    assert_eq!(
        rows_snapshot(&pool, "network_assignments", hid).await,
        assignments_before,
        "no assignment may be inserted by a revoked admin"
    );
    assert_eq!(
        rows_snapshot(&pool, "network_audit", hid).await,
        audit_before
    );
    handle.abort();
}

#[sqlx::test]
async fn assignment_update_revoked_while_queued_is_forbidden(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let hid = bootstrap_as(&admin, "Home").await;
    let person = create_person(&admin, hid, "Owner").await;
    let device = create_device(&admin, hid, "revoked-update-device").await;
    let assignment = create_assignment(&admin, hid, person, device).await;
    let path = format!("/api/network/households/{hid}/assignments/{assignment}");

    let assignments_before = rows_snapshot(&pool, "network_assignments", hid).await;
    let audit_before = rows_snapshot(&pool, "network_audit", hid).await;

    let client = admin.clone();
    let (status, body) = revoke_admin_while_queued(&pool, hid, owner, move || {
        let client = client.clone();
        let path = path.clone();
        async move {
            client
                .patch(&path, json!({ "role": "owner", "active": false }))
                .await
        }
    })
    .await;
    assert_eq!(status, 403, "stale admin must be refused: {body}");
    assert_eq!(
        rows_snapshot(&pool, "network_assignments", hid).await,
        assignments_before,
        "no assignment field may be changed by a revoked admin"
    );
    assert_eq!(
        rows_snapshot(&pool, "network_audit", hid).await,
        audit_before
    );
    handle.abort();
}

#[sqlx::test]
async fn grant_create_revoked_while_queued_is_forbidden(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "owner", "admin").await;
    let target = insert_user(&pool, "target", "viewer").await;
    let (at, ac) = session_for(&pool, owner, "owner").await;
    let admin = Http::new(&base, at, ac);
    let hid = bootstrap_as(&admin, "Home").await;

    let grants_before = rows_snapshot(&pool, "network_grants", hid).await;
    let audit_before = rows_snapshot(&pool, "network_audit", hid).await;

    let client = admin.clone();
    let (status, body) = revoke_admin_while_queued(&pool, hid, owner, move || {
        let client = client.clone();
        let path = format!("/api/network/households/{hid}/grants");
        async move {
            client
                .post(
                    &path,
                    json!({ "user_id": target, "grant": "network_admin" }),
                )
                .await
        }
    })
    .await;
    assert_eq!(status, 403, "stale admin must be refused: {body}");
    assert_eq!(
        grant_count(&pool, hid, target, "network_admin").await,
        0,
        "a revoked admin must not mint a new grant"
    );
    // The only expected difference in `network_grants` is the deliberately
    // committed revocation of the fixture admin's own row; the audit trail is
    // untouched because no grant write completed.
    let grants_after = rows_snapshot(&pool, "network_grants", hid).await;
    assert_ne!(grants_after, grants_before);
    assert_eq!(
        rows_snapshot(&pool, "network_audit", hid).await,
        audit_before
    );
    handle.abort();
}

#[sqlx::test]
async fn admin_explicit_agent_enrollment_remains_scoped_and_audited(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "agent-owner", "admin").await;
    let (token, csrf) = session_for(&pool, owner, "agent-owner").await;
    let admin = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&admin, "Agent enrollment").await;
    let agent = Uuid::new_v4();
    crate::test_support::insert_agent(&pool, agent)
        .await
        .unwrap();
    let path = format!("/api/network/households/{hid}/agent-enrollments");
    assert_eq!(admin.post(&path, json!({"agent_id": agent})).await.0, 200);
    assert_eq!(admin.post(&path, json!({"agent_id": agent})).await.0, 409);
    let rows = rows_snapshot(&pool, "network_household_agents", hid).await;
    assert_eq!(rows.as_array().unwrap().len(), 1);
    let audits: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_audit WHERE household_id = $1 AND action = 'network_agent_enroll'",
    ).bind(hid).fetch_one(&pool).await.unwrap();
    assert_eq!(audits, 1);
    handle.abort();
}

#[sqlx::test]
async fn explicit_agent_enrollment_revoked_while_queued_is_forbidden(pool: PgPool) {
    let (base, handle) = spawn_router(pool.clone()).await;
    let owner = insert_user(&pool, "agent-wait-owner", "admin").await;
    let (token, csrf) = session_for(&pool, owner, "agent-wait-owner").await;
    let admin = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&admin, "Agent wait").await;
    let agent = Uuid::new_v4();
    crate::test_support::insert_agent(&pool, agent)
        .await
        .unwrap();
    let before = rows_snapshot(&pool, "network_household_agents", hid).await;
    let audit_before = rows_snapshot(&pool, "network_audit", hid).await;
    let (status, _) = revoke_admin_while_queued(&pool, hid, owner, move || async move {
        admin
            .post(
                &format!("/api/network/households/{hid}/agent-enrollments"),
                json!({"agent_id": agent}),
            )
            .await
    })
    .await;
    assert_eq!(status, 403);
    assert_eq!(
        rows_snapshot(&pool, "network_household_agents", hid).await,
        before
    );
    assert_eq!(
        rows_snapshot(&pool, "network_audit", hid).await,
        audit_before
    );
    handle.abort();
}
