//! SOURCE-ONLY regressions for runtime desired-policy pins in the existing
//! policy reference collector, inventory guards, pruning and origin planning.
//!
//! These tests are authored but UNRUN and UNCOMPILED. They are written against
//! the integrating lead's narrow `policy_service` closure: the one
//! household-transaction reference collector must visit current head, explicit
//! desired pins, gateway desired pins and `network_proxy_runtime_desired`
//! policy_revision values in the SAME household, in distinct-revision order,
//! loaded through the one immutable stored-policy decoder.
//!
//! HONEST SCOPE. A direct INSERT into `network_proxy_runtime_desired` below is
//! a STORAGE/REFERENCE FIXTURE only. It is NOT a runtime endpoint call, NOT an
//! application/coverage/trust-installed proof and NOT evidence that a SET or
//! RENEW service exists. No such broad runtime service is implemented in this
//! batch. Enabling/reducing behaviour is exercised only through the accepted
//! public policy publish/approve/detach/disable/inventory HTTP routes plus
//! bounded SQL inspection. Every bound assertion says "saved proposal /
//! reference proof", never "worker applied it".
//!
//! The 0091 fixture INSERT binds exactly these columns, in this order:
//! household_id, gateway_id, revision, generation, enabled, policy_revision,
//! policy_sha256, inspection_mode (literal 'off'), desired_sha256, updated_at,
//! valid_until, updated_by. `kind`, `slot`, `inspection_device_ids` and
//! `expected_ca_sha256` keep their migration defaults; an enabled row is valid
//! with inspection_mode='off' because the 0091 CHECK's first disjunct is met.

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

use super::{authz, db, enroll_auth, enroll_service, policy_dto};

// ─── Harness (narrow, own helpers; no sibling test-module visibility) ────────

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
        .merge(crate::platform::routes())
        .layer(from_fn_with_state(state.clone(), crate::auth::require_auth));
    let app = Router::new()
        .nest("/api", api)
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
            client: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(20))
                .build()
                .unwrap(),
            token,
            csrf,
        }
    }

    fn with_session(&self, token: String, csrf: String) -> Self {
        Self::new(&self.base, token, csrf)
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

    async fn delete(&self, path: &str) -> (u16, Value) {
        Self::send(self.builder(reqwest::Method::DELETE, path)).await
    }
}

async fn insert_user(pool: &PgPool, label: &str, role: &str) -> Uuid {
    sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO dashboard_users (username, password_hash, role) VALUES ($1, 'runtime-pin-hash', $2) RETURNING id",
    )
    .bind(format!("runtime-pin-{label}"))
    .bind(role)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn local_session(pool: &PgPool, user_id: Uuid, label: &str) -> (String, String) {
    let token = format!("runtime-pin-tok-{label}-{}", Uuid::new_v4());
    let csrf = format!("runtime-pin-csrf-{label}");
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

/// A real OIDC cookie plus a real grant/consume receipt. The OIDC label is
/// written by the TRUSTED fixture constructor, not by an IdP callback: this is
/// an origin-receipt fixture, not a live IdP authentication proof.
async fn oidc_session(pool: &PgPool, actor: Uuid, label: &str) -> (String, String, i64) {
    let token = format!("runtime-oidc-tok-{label}-{}", Uuid::new_v4());
    let csrf = format!("runtime-oidc-csrf-{label}");
    let hash = crate::auth::secrets::sha256_hex_bytes(token.as_bytes());
    crate::auth::users::db::sessions::dashboard_oidc_session_create(
        pool,
        &hash,
        actor,
        Utc::now() + ChronoDuration::hours(24),
        None,
        &csrf,
        "https://oidc.fixture.invalid/",
        &format!("runtime-pin-subject-{label}-{actor}"),
    )
    .await
    .unwrap();
    let id: i64 =
        sqlx::query_scalar("SELECT id FROM dashboard_sessions WHERE token_sha256_hex = $1")
            .bind(&hash)
            .fetch_one(pool)
            .await
            .unwrap();
    (token, csrf, id)
}

async fn bootstrap_as(http: &Http, name: &str) -> Uuid {
    let (status, body) = http
        .post("/api/network/bootstrap", json!({ "name": name }))
        .await;
    assert_eq!(status, 200, "bootstrap failed: {body}");
    Uuid::parse_str(body["household_id"].as_str().unwrap()).unwrap()
}

async fn create_gateway(http: &Http, hid: Uuid, label: &str) -> Uuid {
    let (status, body) = http
        .post(
            &format!("/api/network/households/{hid}/gateways"),
            json!({ "kind": "proxy", "label": label }),
        )
        .await;
    assert_eq!(status, 200, "gateway create failed: {body}");
    Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
}

async fn create_person(http: &Http, hid: Uuid, label: &str) -> Uuid {
    let (status, body) = http
        .post(
            &format!("/api/network/households/{hid}/persons"),
            json!({ "display_name": label, "is_default_profile": false }),
        )
        .await;
    assert_eq!(status, 200, "person create failed: {body}");
    Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
}

async fn create_device(http: &Http, hid: Uuid, key: &str) -> Uuid {
    let (status, body) = http
        .post(
            &format!("/api/network/households/{hid}/devices"),
            json!({ "canonical_key": key, "label": "Runtime pin device", "device_type": "tv" }),
        )
        .await;
    assert_eq!(status, 200, "device create failed: {body}");
    Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
}

/// Proposed source bound for distinct referenced revisions. This is a refusal
/// bound on the collector, NOT a gateway capacity default; the lead owns the
/// production constant, so the test pins the number locally.
const MAX_REFERENCED_POLICY_REVISIONS: i64 = 256;

async fn head_revision(pool: &PgPool, hid: Uuid) -> i64 {
    sqlx::query_scalar::<_, Option<i64>>(
        "SELECT MAX(revision) FROM network_policies WHERE household_id = $1",
    )
    .bind(hid)
    .fetch_one(pool)
    .await
    .unwrap()
    .unwrap_or(0)
}

/// Plain managed body: explicit empty by_device keeps a managed head managed
/// (a field-less downgrade to legacy None is a conflict, by accepted contract).
fn plain_body() -> Value {
    json!({
        "baseline": [],
        "device_profiles": {"family": []},
        "person_rules": {},
        "exceptions": [],
        "default_effect": "deny",
        "timezone": "Australia/Sydney",
        "stale_after_secs": 3600,
        "event_retention_secs": 86400,
        "device_profile_assignments": {"by_device": {}, "fallback_profile": "family"}
    })
}

/// Body that references BOTH a real device (managed assignment) and a real
/// person (person_rules). Published through the real public endpoint.
fn referencing_body(person: Uuid, device: Uuid) -> Value {
    // Dynamic UUID keys are built as JSON maps; `json!` object literals cannot
    // take an expression as a key.
    let mut person_rules = serde_json::Map::new();
    person_rules.insert(
        person.to_string(),
        json!([{
            "id": "person-deny", "effect": "deny",
            "matcher": {"domain_suffix": "personal.fixture.invalid"},
            "schedule": null, "reason": "person"
        }]),
    );
    let mut by_device = serde_json::Map::new();
    by_device.insert(device.to_string(), json!("family"));
    json!({
        "baseline": [],
        "device_profiles": {"family": [{
            "id": "family-deny", "effect": "deny",
            "matcher": {"domain_suffix": "social.fixture.invalid"},
            "schedule": null, "reason": "family"
        }]},
        "person_rules": Value::Object(person_rules),
        "exceptions": [],
        "default_effect": "deny",
        "timezone": "Australia/Sydney",
        "stale_after_secs": 3600,
        "event_retention_secs": 86400,
        "device_profile_assignments": {
            "by_device": Value::Object(by_device),
            "fallback_profile": "family"
        }
    })
}

async fn publish_next(http: &Http, pool: &PgPool, hid: Uuid, mut body: Value) -> u64 {
    let expected = head_revision(pool, hid).await as u64;
    // An unconfigured household uses explicit NULL, never revision 0 as a CAS.
    body["expected_revision"] = if expected == 0 {
        Value::Null
    } else {
        json!(expected)
    };
    let (status, response) = http
        .post(&format!("/api/network/households/{hid}/policies"), body)
        .await;
    assert_eq!(status, 200, "public publish failed: {response}");
    response["revision"].as_u64().unwrap()
}

async fn stored_body(pool: &PgPool, hid: Uuid, revision: i64) -> Vec<u8> {
    sqlx::query_scalar(
        "SELECT body FROM network_policies WHERE household_id = $1 AND revision = $2",
    )
    .bind(hid)
    .bind(revision)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn stored_digest(pool: &PgPool, hid: Uuid, revision: i64) -> String {
    sqlx::query_scalar(
        "SELECT body_sha256 FROM network_policies WHERE household_id = $1 AND revision = $2",
    )
    .bind(hid)
    .bind(revision)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn revision_exists(pool: &PgPool, hid: Uuid, revision: i64) -> bool {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM network_policies WHERE household_id = $1 AND revision = $2)",
    )
    .bind(hid)
    .bind(revision)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn row_exists(pool: &PgPool, table: &str, id: Uuid) -> bool {
    let sql = match table {
        "network_devices" => "SELECT EXISTS(SELECT 1 FROM network_devices WHERE id = $1)",
        "network_persons" => "SELECT EXISTS(SELECT 1 FROM network_persons WHERE id = $1)",
        _ => unreachable!("fixture table"),
    };
    sqlx::query_scalar::<_, bool>(sql)
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Exact 0091 storage fixture. Eleven binds, one literal inspection_mode.
/// This is a REFERENCE PROOF fixture, not a runtime service invocation.
struct RuntimeDesiredSeed {
    hid: Uuid,
    gid: Uuid,
    revision: i64,
    generation: Uuid,
    enabled: bool,
    policy_revision: Option<i64>,
    policy_sha256: Option<String>,
    updated_at: DateTime<Utc>,
    valid_until: DateTime<Utc>,
    updated_by: Option<Uuid>,
}

async fn seed_runtime_desired(pool: &PgPool, seed: RuntimeDesiredSeed) {
    let RuntimeDesiredSeed {
        hid,
        gid,
        revision,
        generation,
        enabled,
        policy_revision,
        policy_sha256,
        updated_at,
        valid_until,
        updated_by,
    } = seed;
    sqlx::query(
        "INSERT INTO network_proxy_runtime_desired
         (household_id, gateway_id, revision, generation, enabled,
          policy_revision, policy_sha256, inspection_mode, desired_sha256,
          updated_at, valid_until, updated_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'off', $8, $9, $10, $11)",
    )
    .bind(hid)
    .bind(gid)
    .bind(revision)
    .bind(generation)
    .bind(enabled)
    .bind(policy_revision)
    .bind(policy_sha256)
    .bind("a".repeat(64))
    .bind(updated_at)
    .bind(valid_until)
    .bind(updated_by)
    .execute(pool)
    .await
    .unwrap();
}

async fn pin_runtime_revision(pool: &PgPool, hid: Uuid, gid: Uuid, revision: i64) {
    let sha = stored_digest(pool, hid, revision).await;
    seed_runtime_desired(
        pool,
        RuntimeDesiredSeed {
            hid: hid,
            gid: gid,
            revision: 1,
            generation: Uuid::new_v4(),
            enabled: true,
            policy_revision: Some(revision),
            policy_sha256: Some(sha),
            updated_at: Utc::now() - ChronoDuration::seconds(2),
            valid_until: Utc::now() + ChronoDuration::hours(1),
            updated_by: None,
        },
    )
    .await;
}

// STORAGE-ONLY reference removal, not a production Admin/CAS runtime disable.
async fn clear_runtime_pin(pool: &PgPool, hid: Uuid, gid: Uuid) {
    let mut tx = pool.begin().await.unwrap();
    db::lock_household(&mut tx, hid).await.unwrap();
    sqlx::query(
        "UPDATE network_proxy_runtime_desired
         SET enabled = FALSE, policy_revision = NULL, policy_sha256 = NULL
         WHERE household_id = $1 AND gateway_id = $2",
    )
    .bind(hid)
    .bind(gid)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

struct Fixture {
    _server: ServerGuard,
    pool: PgPool,
    http: Http,
    actor: Uuid,
    hid: Uuid,
    person: Uuid,
    device: Uuid,
    origin_session_id: Uuid,
}

/// Real OIDC cookie + real grant/consume origin + real household inventory.
/// Only network inventory/grants and the receipt use production helpers; policy
/// revisions are always saved by public HTTP.
async fn fixture(pool: &PgPool, label: &str) -> Fixture {
    let (base, server) = spawn_router(pool.clone()).await;
    let actor = insert_user(pool, label, "admin").await;
    let (token, csrf, dashboard_session_id) = oidc_session(pool, actor, label).await;
    let http = Http::new(&base, token, csrf);

    let mut conn = pool.acquire().await.unwrap();
    let hid = db::insert_household_on_conn(
        &mut conn,
        &format!("{label}-home"),
        "Australia/Sydney",
        actor,
    )
    .await
    .unwrap();
    db::insert_grant_on_conn(&mut conn, hid, actor, authz::NetworkGrant::Admin, actor)
        .await
        .unwrap();
    db::insert_grant_on_conn(&mut conn, hid, actor, authz::NetworkGrant::Enroll, actor)
        .await
        .unwrap();
    drop(conn);

    let person = db::insert_person(pool, hid, &format!("{label}-approver"), None, false)
        .await
        .unwrap();
    let _binding = enroll_service::map_binding(pool, hid, actor, person, actor)
        .await
        .unwrap();
    let device = enroll_service::self_register_device(
        pool,
        hid,
        actor,
        &format!("{label}-device"),
        "computer",
        false,
    )
    .await
    .unwrap();
    db::insert_assignment(pool, hid, person, device, None, "owner", true, None)
        .await
        .unwrap();
    let issued = enroll_service::issue_grant(
        pool,
        hid,
        actor,
        Some(dashboard_session_id),
        device,
        enroll_auth::PURPOSE_PROXY_SETUP,
        enroll_auth::MAX_GRANT_SECS,
    )
    .await
    .unwrap();
    let receipt = enroll_service::consume_grant(
        pool,
        hid,
        actor,
        Some(dashboard_session_id),
        issued.grant_id,
        issued.secret,
        enroll_auth::PURPOSE_PROXY_SETUP,
        device,
    )
    .await
    .unwrap();

    // The approver's bound identity above is separate from policy subjects.
    // Unpinning can therefore release subjects without deleting an enrollment.
    let person = create_person(&http, hid, &format!("{label}-subject")).await;
    let device = create_device(&http, hid, &format!("{label}-subject-device")).await;

    Fixture {
        _server: server,
        pool: pool.clone(),
        http,
        actor,
        hid,
        person,
        device,
        origin_session_id: receipt.session_id,
    }
}

fn approval_body(f: &Fixture, origin: Uuid, expected_revision: u64, rule_id: &str) -> Value {
    json!({
        "origin_session_id": origin,
        "scope": {"device": f.device},
        "rules": [{
            "id": rule_id, "effect": "allow",
            "matcher": {"host_exact": "allowed.runtime.fixture.invalid"},
            "schedule": null, "reason": "runtime origin fixture"
        }],
        "duration_secs": 3600,
        "expected_revision": expected_revision
    })
}

// ─── Inventory / prune reference proof ───────────────────────────────────────

#[sqlx::test]
async fn runtime_only_old_policy_pin_blocks_device_person_delete_and_pruning(pool: PgPool) {
    let f = fixture(&pool, "pin-blocks-delete").await;
    let gid = create_gateway(&f.http, f.hid, "runtime worker").await;

    // rev1 references a real device and person; rev2 (head) does not.
    let rev1 = publish_next(
        &f.http,
        &f.pool,
        f.hid,
        referencing_body(f.person, f.device),
    )
    .await;
    assert_eq!(rev1, 1);
    let rev2 = publish_next(&f.http, &f.pool, f.hid, plain_body()).await;
    assert_eq!(rev2, 2);

    // STORAGE/REFERENCE FIXTURE: the old revision is pinned ONLY by runtime
    // desired, not by the head and not by any gateway desired-policy row.
    pin_runtime_revision(&f.pool, f.hid, gid, rev1 as i64).await;

    let device_path = format!("/api/network/households/{}/devices/{}", f.hid, f.device);
    let person_path = format!("/api/network/households/{}/persons/{}", f.hid, f.person);
    let (status, body) = f.http.delete(&device_path).await;
    assert_eq!(
        status, 409,
        "runtime-only pin must block device delete: {body}"
    );
    assert!(row_exists(&f.pool, "network_devices", f.device).await);
    let (status, body) = f.http.delete(&person_path).await;
    assert_eq!(
        status, 409,
        "runtime-only pin must block person delete: {body}"
    );
    assert!(row_exists(&f.pool, "network_persons", f.person).await);

    // Publish past the history cap: the runtime-pinned old row survives while
    // a truly unpinned old revision is pruned.
    for _ in 0..(policy_dto::MAX_POLICY_HISTORY + 6) {
        publish_next(&f.http, &f.pool, f.hid, plain_body()).await;
    }
    assert!(revision_exists(&f.pool, f.hid, rev1 as i64).await);
    assert!(!revision_exists(&f.pool, f.hid, rev2 as i64).await);

    // Fixture-only reference removal releases the pin. These deletes prove
    // the graph only; a production Admin/CAS runtime disable remains unwired.
    clear_runtime_pin(&f.pool, f.hid, gid).await;
    let (status, body) = f.http.delete(&device_path).await;
    assert_eq!(status, 200, "unpinned device delete failed: {body}");
    let (status, body) = f.http.delete(&person_path).await;
    assert_eq!(status, 200, "unpinned person delete failed: {body}");
    assert!(!row_exists(&f.pool, "network_devices", f.device).await);
    assert!(!row_exists(&f.pool, "network_persons", f.person).await);
}

#[sqlx::test]
async fn disabled_runtime_pin_with_null_policy_revision_frees_inventory(pool: PgPool) {
    let f = fixture(&pool, "disabled-pin-frees").await;
    let gid = create_gateway(&f.http, f.hid, "disabled runtime worker").await;
    let rev1 = publish_next(
        &f.http,
        &f.pool,
        f.hid,
        referencing_body(f.person, f.device),
    )
    .await;
    publish_next(&f.http, &f.pool, f.hid, plain_body()).await;

    // Disabled row stores NULL pin from the start: no runtime reference exists.
    seed_runtime_desired(
        &f.pool,
        RuntimeDesiredSeed {
            hid: f.hid,
            gid: gid,
            revision: 1,
            generation: Uuid::new_v4(),
            enabled: false,
            policy_revision: None,
            policy_sha256: None,
            updated_at: Utc::now() - ChronoDuration::seconds(2),
            valid_until: Utc::now() + ChronoDuration::hours(1),
            updated_by: None,
        },
    )
    .await;
    let (status, body) = f
        .http
        .delete(&format!(
            "/api/network/households/{}/devices/{}",
            f.hid, f.device
        ))
        .await;
    assert_eq!(status, 200, "NULL pin must free device: {body}");
    let (status, body) = f
        .http
        .delete(&format!(
            "/api/network/households/{}/persons/{}",
            f.hid, f.person
        ))
        .await;
    assert_eq!(status, 200, "NULL pin must free person: {body}");

    for _ in 0..(policy_dto::MAX_POLICY_HISTORY + 6) {
        publish_next(&f.http, &f.pool, f.hid, plain_body()).await;
    }
    assert!(
        !revision_exists(&f.pool, f.hid, rev1 as i64).await,
        "unpinned old history prunes even when a disabled runtime row exists"
    );
}

#[sqlx::test]
async fn expired_runtime_intent_still_references_pinned_policy(pool: PgPool) {
    let f = fixture(&pool, "expired-intent-pin").await;
    let gid = create_gateway(&f.http, f.hid, "expired runtime worker").await;
    let rev1 = publish_next(
        &f.http,
        &f.pool,
        f.hid,
        referencing_body(f.person, f.device),
    )
    .await;
    publish_next(&f.http, &f.pool, f.hid, plain_body()).await;

    let sha = stored_digest(&f.pool, f.hid, rev1 as i64).await;
    seed_runtime_desired(
        &f.pool,
        RuntimeDesiredSeed {
            hid: f.hid,
            gid: gid,
            revision: 1,
            generation: Uuid::new_v4(),
            enabled: true,
            policy_revision: Some(rev1 as i64),
            policy_sha256: Some(sha),
            updated_at: Utc::now() - ChronoDuration::hours(2),
            valid_until: Utc::now() - ChronoDuration::hours(1),
            updated_by: None,
        },
    )
    .await;
    let expired: bool = sqlx::query_scalar(
        "SELECT valid_until <= NOW() FROM network_proxy_runtime_desired
         WHERE household_id = $1 AND gateway_id = $2",
    )
    .bind(f.hid)
    .bind(gid)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert!(expired, "fixture intent must really be expired");

    // Reading expiry does not silently drop the FK: the referenced inventory
    // stays blocked until this storage fixture clears policy_revision.
    let (status, body) = f
        .http
        .delete(&format!(
            "/api/network/households/{}/devices/{}",
            f.hid, f.device
        ))
        .await;
    assert_eq!(status, 409, "expired pin still references: {body}");
    assert!(row_exists(&f.pool, "network_devices", f.device).await);

    clear_runtime_pin(&f.pool, f.hid, gid).await;
    let (status, body) = f
        .http
        .delete(&format!(
            "/api/network/households/{}/devices/{}",
            f.hid, f.device
        ))
        .await;
    assert_eq!(status, 200, "explicit disable releases the pin: {body}");
}

#[sqlx::test]
async fn generic_managed_disable_reports_runtime_pinned_gateway(pool: PgPool) {
    let f = fixture(&pool, "disable-reports-runtime").await;
    let gid = create_gateway(&f.http, f.hid, "managed runtime worker").await;
    let rev1 = publish_next(
        &f.http,
        &f.pool,
        f.hid,
        referencing_body(f.person, f.device),
    )
    .await;
    let rev2 = publish_next(&f.http, &f.pool, f.hid, plain_body()).await;
    pin_runtime_revision(&f.pool, f.hid, gid, rev1 as i64).await;

    let (status, body) = f
        .http
        .post(
            &format!(
                "/api/network/households/{}/policies/disable-device-profiles",
                f.hid
            ),
            json!({"source_revision": rev2, "expected_revision": rev2,
                "intent": "disable_managed_device_profile_selection"}),
        )
        .await;
    assert_eq!(status, 200, "generic disable failed: {body}");
    let reported = body["gateways_still_pinned_to_managed"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|value| value.as_str())
        .any(|value| value == gid.to_string());
    assert!(
        reported,
        "disable must truthfully report the runtime-pinned gateway: {body}"
    );
    let text = serde_json::to_string(&body).unwrap();
    assert!(
        !text.contains("\"applied\""),
        "no application claim: {text}"
    );
    assert!(
        !text.contains("\"enforced\""),
        "no enforcement claim: {text}"
    );
    // The runtime pin itself is untouched by a generic managed disable.
    assert!(revision_exists(&f.pool, f.hid, rev1 as i64).await);
}

#[sqlx::test]
async fn runtime_pin_is_household_and_revision_scoped(pool: PgPool) {
    let a = fixture(&pool, "scope-a").await;
    let b = fixture(&pool, "scope-b").await;
    let gid_a = create_gateway(&a.http, a.hid, "A worker").await;
    let gid_b = create_gateway(&b.http, b.hid, "B worker").await;

    publish_next(
        &a.http,
        &a.pool,
        a.hid,
        referencing_body(a.person, a.device),
    )
    .await;
    publish_next(
        &b.http,
        &b.pool,
        b.hid,
        referencing_body(b.person, b.device),
    )
    .await;

    // Same numeric revision 1 in BOTH households. A's row is pinned only in B.
    pin_runtime_revision(&b.pool, b.hid, gid_b, 1).await;

    for _ in 0..(policy_dto::MAX_POLICY_HISTORY + 6) {
        publish_next(&a.http, &a.pool, a.hid, plain_body()).await;
    }
    assert!(
        !revision_exists(&a.pool, a.hid, 1).await,
        "a foreign-household pin must not preserve A revision 1"
    );
    assert!(
        revision_exists(&b.pool, b.hid, 1).await,
        "B's own runtime pin still preserves its own revision 1"
    );
    let _ = gid_a; // A's gateway exists but holds no pin in this fixture.
}

#[sqlx::test]
async fn corrupt_runtime_pinned_policy_body_fails_closed(pool: PgPool) {
    let f = fixture(&pool, "corrupt-pin").await;
    let gid = create_gateway(&f.http, f.hid, "corrupt worker").await;
    let rev1 = publish_next(
        &f.http,
        &f.pool,
        f.hid,
        referencing_body(f.person, f.device),
    )
    .await;
    publish_next(&f.http, &f.pool, f.hid, plain_body()).await;
    pin_runtime_revision(&f.pool, f.hid, gid, rev1 as i64).await;

    // STORAGE CORRUPTION FIXTURE: a pinned body no longer decodes. The guard
    // must fail closed, never treat a corrupt/missing body as unreferenced.
    let protected_before: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pg_trigger WHERE tgrelid='network_policies'::regclass
         AND tgname='network_policies_no_update' AND tgenabled='O')",
    )
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert!(
        protected_before,
        "fixture requires immutable policy protection"
    );
    let mut corruption = f.pool.begin().await.unwrap();
    sqlx::query("ALTER TABLE network_policies DISABLE TRIGGER network_policies_no_update")
        .execute(&mut *corruption)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE network_policies SET body = $3
         WHERE household_id = $1 AND revision = $2",
    )
    .bind(f.hid)
    .bind(rev1 as i64)
    .bind(b"not a canonical policy".as_slice())
    .execute(&mut *corruption)
    .await
    .unwrap();
    sqlx::query("ALTER TABLE network_policies ENABLE TRIGGER network_policies_no_update")
        .execute(&mut *corruption)
        .await
        .unwrap();
    corruption.commit().await.unwrap();
    let trigger_restored: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pg_trigger WHERE tgrelid='network_policies'::regclass
         AND tgname='network_policies_no_update' AND tgenabled='O')",
    )
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert!(
        trigger_restored,
        "fixture must restore immutable policy protection"
    );

    let (status, body) = f
        .http
        .delete(&format!(
            "/api/network/households/{}/devices/{}",
            f.hid, f.device
        ))
        .await;
    assert_eq!(status, 409, "corrupt pin must fail closed: {body}");
    assert!(row_exists(&f.pool, "network_devices", f.device).await);
    assert!(revision_exists(&f.pool, f.hid, rev1 as i64).await);
}

#[sqlx::test]
async fn runtime_reference_cap_refuses_overcap_before_mutation(pool: PgPool) {
    let f = fixture(&pool, "reference-cap").await;
    // This bound case genuinely needs one distinct pinned revision per gateway;
    // there is no smaller maintained seam for the 256-distinct-revision cap.
    let total = MAX_REFERENCED_POLICY_REVISIONS + 1;
    for index in 0..total {
        let revision = publish_next(&f.http, &f.pool, f.hid, plain_body()).await;
        let gateway = create_gateway(&f.http, f.hid, &format!("cap-worker-{index}")).await;
        pin_runtime_revision(&f.pool, f.hid, gateway, revision as i64).await;
    }
    let before = head_revision(&f.pool, f.hid).await;

    // Cap is a REFUSAL BOUND on the collector, not a gateway capacity claim.
    // A public publish triggers the same-collection origin plan; once the
    // distinct reference count exceeds the bound it must refuse before any
    // authorization, write, audit row or partial pin is produced.
    let mut candidate = plain_body();
    candidate["expected_revision"] = json!(before);
    let (status, body) = f
        .http
        .post(
            &format!("/api/network/households/{}/policies", f.hid),
            candidate,
        )
        .await;
    assert_eq!(status, 409, "overcap collector must refuse: {body}");
    assert_eq!(
        head_revision(&f.pool, f.hid).await,
        before,
        "no partial policy mutation may pass the cap"
    );
}

// ─── Live origin collection / no resurrection ────────────────────────────────

#[sqlx::test]
async fn dead_runtime_only_approval_origin_allows_reduction_without_resurrection(pool: PgPool) {
    let f = fixture(&pool, "runtime-origin").await;
    let gid = create_gateway(&f.http, f.hid, "origin worker").await;

    // rev1 plain, rev2 carries a server-owned exception pinned to the REAL
    // grant/consume OIDC receipt. This is an origin receipt fixture, not a
    // trusted-label or IdP-callback proof.
    publish_next(&f.http, &f.pool, f.hid, plain_body()).await;
    let (status, approved) = f
        .http
        .post(
            &format!("/api/network/households/{}/policies/approvals", f.hid),
            approval_body(&f, f.origin_session_id, 1, "runtime-origin-allow"),
        )
        .await;
    assert_eq!(status, 200, "real approval failed: {approved}");
    let approval_id = Uuid::parse_str(approved["approval_id"].as_str().unwrap()).unwrap();
    let rev2: i64 = approved["revision"].as_i64().unwrap();
    let original = stored_body(&f.pool, f.hid, rev2).await;

    // Revoke explicitly removes the reference from the current head. Its
    // immutable historical revision remains intact; no absent-target detach.
    let (status, revoked) = f
        .http
        .post(
            &format!(
                "/api/network/households/{}/policies/approvals/{}/revoke",
                f.hid, approval_id
            ),
            json!({"expected_revision": rev2}),
        )
        .await;
    assert_eq!(status, 200, "revoke failed: {revoked}");
    assert!(revoked["policy_changed"].as_bool().unwrap());

    // The exception survives ONLY in the old revision, which is now a runtime
    // pin. The collector must include that revision's origin coordinate.
    pin_runtime_revision(&f.pool, f.hid, gid, rev2).await;
    let still_has_exception: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM network_policies WHERE household_id = $1
         AND revision = $2 AND convert_from(body, 'UTF8') LIKE '%runtime-origin-allow%')",
    )
    .bind(f.hid)
    .bind(rev2)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert!(
        still_has_exception,
        "old policy still holds the approved exception"
    );

    // End the exact verified session: the old origin is dead. Reduction
    // (a plain publish) may collect and decode it without requiring it live.
    assert!(
        enroll_service::end_session(&f.pool, f.hid, f.actor, f.origin_session_id)
            .await
            .unwrap()
            .0
    );
    crate::auth::users::db::sessions::dashboard_session_delete(
        &f.pool,
        &crate::auth::secrets::sha256_hex_bytes(f.http.token.as_bytes()),
    )
    .await
    .unwrap();
    let (token, csrf) = local_session(&f.pool, f.actor, "reduction-local-admin").await;
    let reduction_http = f.http.with_session(token, csrf);
    let mut reduction = plain_body();
    reduction["expected_revision"] = json!(head_revision(&f.pool, f.hid).await as u64);
    let (status, published) = reduction_http
        .post(
            &format!("/api/network/households/{}/policies", f.hid),
            reduction,
        )
        .await;
    assert_eq!(
        status, 200,
        "dead old origin must not block reduction: {published}"
    );

    // No origin resurrection: the ledger stays revoked, no new verified
    // session is minted for the dead receipt, and the old revision is intact.
    let revoked: Option<bool> = sqlx::query_scalar(
        "SELECT revoked_at IS NOT NULL FROM network_policy_approvals
         WHERE household_id = $1 AND id = $2",
    )
    .bind(f.hid)
    .bind(approval_id)
    .fetch_optional(&f.pool)
    .await
    .unwrap();
    assert!(revoked.unwrap_or(false), "approval must remain revoked");
    let live: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM network_verified_sessions WHERE household_id = $1 AND id = $2 AND ended_at IS NULL)",
    )
    .bind(f.hid)
    .bind(f.origin_session_id)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert!(!live, "ended origin must not come back");
    assert!(revision_exists(&f.pool, f.hid, rev2).await);
    assert_eq!(
        stored_body(&f.pool, f.hid, rev2).await,
        original,
        "revocation/reduction must preserve immutable historical bytes"
    );
}

// ─── Account updated_by-only discovery ───────────────────────────────────────

#[sqlx::test]
async fn account_updated_by_only_runtime_attribution_is_discovered_and_nulled(pool: PgPool) {
    // Uses the existing lifecycle service directly: accepted account closure
    // already discovers `network_proxy_runtime_desired.updated_by` as
    // RuntimeAttribution and locks it by exact HID/GID/updated_by. No new auth
    // helper, SQL overwrite or union is added here.
    let admin = insert_user(&pool, "rt-acct-admin", "admin").await;
    let updater = insert_user(&pool, "rt-acct-updater", "viewer").await;
    let (base, server) = spawn_router(pool.clone()).await;
    let (token, csrf) = local_session(&pool, admin, "rt-acct-admin").await;
    let http = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&http, "runtime-attribution-home").await;
    publish_next(&http, &pool, hid, plain_body()).await;
    let gid = create_gateway(&http, hid, "attribution worker").await;

    seed_runtime_desired(
        &pool,
        RuntimeDesiredSeed {
            hid: hid,
            gid: gid,
            revision: 1,
            generation: Uuid::new_v4(),
            enabled: true,
            policy_revision: Some(1),
            policy_sha256: Some(stored_digest(&pool, hid, 1).await),
            updated_at: Utc::now() - ChronoDuration::seconds(2),
            valid_until: Utc::now() + ChronoDuration::hours(1),
            updated_by: Some(updater),
        },
    )
    .await;

    // Deleting only the updated_by account must succeed through the real
    // lifecycle protocol and NULL the runtime attribution column.
    let result = crate::auth::users::service::delete_user(&pool, admin, updater).await;
    assert!(result.is_ok(), "updated_by-only discovery failed");
    let cleared: Option<Uuid> = sqlx::query_scalar(
        "SELECT updated_by FROM network_proxy_runtime_desired
         WHERE household_id = $1 AND gateway_id = $2",
    )
    .bind(hid)
    .bind(gid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        cleared.is_none(),
        "runtime attribution must be retargeted to NULL"
    );

    // A separate later account lifecycle call discovers the replacement
    // attribution too. This is not a concurrent whole-transaction retry proof.
    let second = insert_user(&pool, "rt-acct-second", "viewer").await;
    sqlx::query(
        "UPDATE network_proxy_runtime_desired SET updated_by = $3
         WHERE household_id = $1 AND gateway_id = $2",
    )
    .bind(hid)
    .bind(gid)
    .bind(second)
    .execute(&pool)
    .await
    .unwrap();
    let result = crate::auth::users::service::delete_user(&pool, admin, second).await;
    assert!(result.is_ok(), "subsequent attribution discovery failed");
    let cleared_again: Option<Uuid> = sqlx::query_scalar(
        "SELECT updated_by FROM network_proxy_runtime_desired
         WHERE household_id = $1 AND gateway_id = $2",
    )
    .bind(hid)
    .bind(gid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(cleared_again.is_none());
    drop(server);
}

/// Private precursor policy proof, not worker/epoch/credential authorization.
#[sqlx::test]
async fn runtime_policy_precursor_binds_transaction_reference_and_deadline(pool: PgPool) {
    let f = fixture(&pool, "precursor-proof").await;
    let revision = publish_next(&f.http, &f.pool, f.hid, plain_body()).await as i64;
    let digest = stored_digest(&f.pool, f.hid, revision).await;
    let stored: Value = serde_json::from_slice(&stored_body(&pool, f.hid, revision).await).unwrap();
    let stored_published_at: DateTime<Utc> =
        serde_json::from_value(stored["published_at"].clone()).unwrap();
    let mut tx = pool.begin().await.unwrap();
    db::lock_household(&mut tx, f.hid).await.unwrap();
    assert!(
        super::policy_service::prepare_runtime_policy_on_conn(
            &mut tx,
            f.hid,
            revision,
            &"f".repeat(64),
        )
        .await
        .is_err(),
        "wrong digest cannot prepare a reference"
    );
    let prepared =
        super::policy_service::prepare_runtime_policy_on_conn(&mut tx, f.hid, revision, &digest)
            .await
            .unwrap();
    let locked = prepared
        .lock_origins_on_conn(&mut tx, Utc::now())
        .await
        .unwrap();
    let mut other = pool.begin().await.unwrap();
    assert!(
        locked
            .validate_delivery_on_conn(
                &mut other,
                Utc::now(),
                Utc::now() + ChronoDuration::seconds(20),
            )
            .await
            .is_err(),
        "a different transaction cannot borrow origin locks"
    );
    other.rollback().await.unwrap();
    assert!(locked.validate_delivery_on_conn(
        &mut tx, Utc::now(), Utc::now() - ChronoDuration::seconds(1),
    ).await.is_err(), "expired cap cannot produce authority");
    let server_cap = Utc::now() + ChronoDuration::seconds(20);
    let proof = locked
        .validate_delivery_on_conn(&mut tx, Utc::now(), server_cap)
        .await
        .unwrap();
    let (policy, computed, original_time, deadline) = proof.into_parts();
    assert_eq!(policy.household_id, f.hid);
    assert_eq!(policy.revision, revision as u64);
    assert_eq!(computed, digest);
    assert_eq!(original_time, policy.published_at);
    assert_eq!(original_time, stored_published_at);
    assert!(policy.exceptions.is_empty());
    assert!(server_cap < original_time + ChronoDuration::seconds(policy.stale_after_secs as i64));
    assert_eq!(
        deadline, server_cap,
        "the independent server cap must be preserved exactly"
    );
    tx.rollback().await.unwrap();
}

#[sqlx::test]
async fn runtime_policy_precursor_deadline_uses_original_publication_staleness(pool: PgPool) {
    let f = fixture(&pool, "precursor-stale").await;
    let mut body = plain_body();
    body["stale_after_secs"] = json!(60);
    let revision = publish_next(&f.http, &pool, f.hid, body).await as i64;
    let digest = stored_digest(&pool, f.hid, revision).await;
    let stored: Value = serde_json::from_slice(&stored_body(&pool, f.hid, revision).await).unwrap();
    let stored_published_at: DateTime<Utc> =
        serde_json::from_value(stored["published_at"].clone()).unwrap();
    let mut tx = pool.begin().await.unwrap();
    db::lock_household(&mut tx, f.hid).await.unwrap();
    let prepared =
        super::policy_service::prepare_runtime_policy_on_conn(&mut tx, f.hid, revision, &digest)
            .await
            .unwrap();
    let locked = prepared
        .lock_origins_on_conn(&mut tx, Utc::now())
        .await
        .unwrap();
    let server_cap = Utc::now() + ChronoDuration::hours(2);
    let proof = locked
        .validate_delivery_on_conn(&mut tx, Utc::now(), server_cap)
        .await
        .unwrap();
    let (policy, computed, original_time, deadline) = proof.into_parts();
    assert_eq!(computed, digest);
    assert_eq!(original_time, policy.published_at);
    assert_eq!(original_time, stored_published_at);
    assert_eq!(policy.stale_after_secs, 60);
    assert!(policy.exceptions.is_empty());
    let original_horizon = original_time + ChronoDuration::seconds(60);
    assert!(original_horizon < server_cap);
    assert_eq!(
        deadline, original_horizon,
        "delivery must not freshen the publication horizon"
    );
    tx.rollback().await.unwrap();
}

#[sqlx::test]
async fn runtime_policy_precursor_deadline_uses_exception_expiry(pool: PgPool) {
    let f = fixture(&pool, "precursor-exception").await;
    publish_next(&f.http, &pool, f.hid, plain_body()).await;
    let mut body = approval_body(&f, f.origin_session_id, 1, "runtime-deadline-allow");
    body["duration_secs"] = json!(60);
    let (status, approved) = f
        .http
        .post(
            &format!("/api/network/households/{}/policies/approvals", f.hid),
            body,
        )
        .await;
    assert_eq!(status, 200, "real approval failed: {approved}");
    let revision = approved["revision"].as_i64().unwrap();
    let digest = stored_digest(&pool, f.hid, revision).await;
    let stored: Value = serde_json::from_slice(&stored_body(&pool, f.hid, revision).await).unwrap();
    let stored_published_at: DateTime<Utc> =
        serde_json::from_value(stored["published_at"].clone()).unwrap();
    let mut tx = pool.begin().await.unwrap();
    db::lock_household(&mut tx, f.hid).await.unwrap();
    let prepared =
        super::policy_service::prepare_runtime_policy_on_conn(&mut tx, f.hid, revision, &digest)
            .await
            .unwrap();
    let locked = prepared
        .lock_origins_on_conn(&mut tx, Utc::now())
        .await
        .unwrap();
    let server_cap = Utc::now() + ChronoDuration::hours(2);
    let proof = locked
        .validate_delivery_on_conn(&mut tx, Utc::now(), server_cap)
        .await
        .unwrap();
    let (policy, computed, original_time, deadline) = proof.into_parts();
    assert_eq!(computed, digest);
    assert_eq!(original_time, policy.published_at);
    assert_eq!(original_time, stored_published_at);
    assert_eq!(policy.exceptions.len(), 1);
    let exception_expiry = policy.exceptions[0].expires_at;
    assert!(exception_expiry < server_cap);
    assert!(
        exception_expiry < original_time + ChronoDuration::seconds(policy.stale_after_secs as i64)
    );
    assert_eq!(
        deadline, exception_expiry,
        "a live exception must bound authority exactly"
    );
    tx.rollback().await.unwrap();
}
