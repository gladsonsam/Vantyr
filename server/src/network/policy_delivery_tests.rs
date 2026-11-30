//! Real SQLx + real-HTTP delivery test for the whole typed policy path.
//!
//! SOURCE ONLY. This file is authored against the parent's validated v4
//! authority source (staged `policy_approval_*`, `policy_stored`, managed
//! assignments and OIDC-origin guards). It makes NO production change, mounts
//! NO new route or handler, adds NO dependency and introduces NO helper
//! "authority" flag. The integrating parent wires
//! `#[cfg(test)] mod policy_delivery_tests;` in `network/mod.rs`.
//!
//! What the fixture proves:
//!   * the network origin is a REAL receipt minted by `issue_grant` +
//!     `consume_grant` under the exact OIDC dashboard cookie created by the
//!     trusted `dashboard_oidc_session_create` fixture constructor; no positive
//!     origin reference is seeded by hand;
//!   * revision 1 is assembled with the INTERNAL structural builder
//!     (`build_authorized_policy`) and carries protected person rules, device
//!     profiles (with real reasons/schedules) and a managed device-profile map.
//!     It is a SOURCE FIXTURE, NOT a public publication: the public
//!     `build_policy` guard is asserted to stay closed to the same layers;
//!   * the REAL approval SERVICE adds one server-immutable exception as the
//!     saved revision 2, with server-owned id/approver/timestamps/expiry and a
//!     content digest;
//!   * an admin makes an EXPLICIT desired pin over HTTP, after which a real
//!     bearer worker HTTP read returns the WHOLE typed policy.
//!
//! The worker read is a saved proposal, never an applied/enforced state. The
//! whole decoded Policy (including its original published_at, ids, reasons,
//! schedules, person/profile/map layers and the immutable approval payload) is
//! compared exactly against the stored row via the one common structural
//! decoder. All SQL is a static literal; no dynamic SQL string is built.

use std::collections::BTreeMap;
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
use vantyr_network_policy::{
    DeviceProfileAssignments, Effect, ExceptionScope, Policy, Rule, RuleMatcher, Schedule,
};

use super::{
    authz, db, enroll_auth, enroll_db, enroll_service, gateway_auth, policy_approval_payload,
    policy_approvals_db as ledger, policy_approvals_dto as dto,
    policy_approvals_service as approvals, policy_db, policy_dto, policy_stored,
};

// ─── Harness ─────────────────────────────────────────────────────────────────

/// RAII owner of the serving task. `Fixture::drop` aborts it, so no listener
/// or in-flight request outlives the test that started it, even on panic.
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
        // Existing top-level worker router; it already includes
        // `policy_api::worker_route()`. No new route is mounted here.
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

/// Session + CSRF admin client. Only the small, documented surface is exposed
/// to sibling tests; the secret cookie/CSRF values stay private.
pub(super) struct Http {
    base: String,
    client: reqwest::Client,
    token: String,
    csrf: String,
}

impl Http {
    /// Only the nonsecret origin is exposed to the external contract runner.
    pub(super) fn contract_base_url(&self) -> &str {
        &self.base
    }

    /// Write Http-owned cookies directly into an already private fixture file.
    /// No raw-cookie accessor or setup endpoint is provided.
    pub(super) fn write_contract_fixture(
        file: std::fs::File,
        mut fixture: Value,
        actors: &[(&str, &Http)],
    ) {
        let mut cookies = serde_json::Map::new();
        for (name, http) in actors {
            cookies.insert(
                (*name).to_owned(),
                Value::String(format!("session={}", http.token)),
            );
        }
        fixture["cookies"] = Value::Object(cookies);
        serde_json::to_writer(file, &fixture).expect("write private contract fixture");
    }

    /// End precisely this dashboard origin using the maintained session API.
    pub(super) async fn contract_end_dashboard_origin(&self, pool: &PgPool) {
        crate::auth::users::db::sessions::dashboard_session_delete(
            pool,
            &crate::auth::secrets::sha256_hex_bytes(self.token.as_bytes()),
        )
        .await
        .expect("end exact contract dashboard origin");
    }
    pub(super) fn new(base: &str, token: String, csrf: String) -> Self {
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

    /// Test-only sibling client for a separately issued real dashboard session.
    /// It shares only the owned fixture URL, never another actor's cookie.
    pub(super) fn with_session(&self, token: String, csrf: String) -> Self {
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

    pub(super) async fn get(&self, path: &str) -> (u16, Value) {
        Self::send(self.builder(reqwest::Method::GET, path)).await
    }

    pub(super) async fn put(&self, path: &str, body: Value) -> (u16, Value) {
        Self::send(self.builder(reqwest::Method::PUT, path).json(&body)).await
    }

    pub(super) async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        Self::send(self.builder(reqwest::Method::POST, path).json(&body)).await
    }

    /// Preserve duplicate raw JSON keys for deserialization-negative tests.
    pub(super) async fn post_raw(&self, path: &str, body: String) -> (u16, Value) {
        Self::send(self.builder(reqwest::Method::POST, path).body(body)).await
    }
}

/// Cookie-free bearer worker. All internal details are private; sibling tests
/// use the module-level `read` helper instead of constructing calls.
pub(super) struct Worker {
    base: String,
    client: reqwest::Client,
    bearer: String,
}

impl Worker {
    pub(super) fn new(base: &str, bearer: String) -> Self {
        Self {
            base: base.to_string(),
            client: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(20))
                .build()
                .unwrap(),
            bearer,
        }
    }

    pub(super) async fn read(&self, body: Value) -> (u16, Value) {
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

/// Shared fixture contract. Every field a sibling lifecycle test needs is
/// `pub(super)`; the owned server task is private and aborted on `Drop`.
pub(super) struct Fixture {
    _server: ServerGuard,
    pub(super) pool: PgPool,
    pub(super) hid: Uuid,
    pub(super) actor: Uuid,
    pub(super) person_id: Uuid,
    pub(super) device_id: Uuid,
    pub(super) origin_session_id: Uuid,
    pub(super) dashboard_session_id: i64,
    pub(super) http: Http,
    pub(super) worker: Worker,
    pub(super) gid: Uuid,
    pub(super) credential_id: Uuid,
}

async fn insert_user(pool: &PgPool, label: &str) -> Uuid {
    sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO dashboard_users (username, password_hash, role) VALUES ($1, 'delivery-test-hash', 'admin') RETURNING id",
    )
    .bind(format!("delivery-{label}"))
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn create_gateway(http: &Http, hid: Uuid, label: &str) -> Uuid {
    let (status, body) = http
        .post(
            &format!("/api/network/households/{hid}/gateways"),
            json!({ "kind": "dns", "label": label }),
        )
        .await;
    assert_eq!(status, 200, "gateway create failed: {body}");
    Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
}

/// Real credential issuance over the mounted admin HTTP route. The returned
/// bearer is held only inside `Worker`; the id is exposed for usage checks.
async fn issue_worker_credential(http: &Http, hid: Uuid, gid: Uuid) -> (Uuid, String) {
    let (status, body) = http
        .post(
            &format!("/api/network/households/{hid}/gateways/{gid}/credentials"),
            json!({ "commands": ["read_policy"] }),
        )
        .await;
    assert_eq!(status, 200, "worker credential issue failed: {body}");
    let id = Uuid::parse_str(body["credential_id"].as_str().unwrap()).unwrap();
    let bearer = body["token"].as_str().unwrap().to_string();
    (id, bearer)
}

/// Build the complete OIDC-origin fixture. The trusted constructor writes the
/// OIDC label on the exact dashboard session the receipt is pinned to; no
/// positive origin row is seeded directly.
async fn setup_fixture(pool: &PgPool, label: &str) -> Fixture {
    let (base, server) = spawn_router(pool.clone()).await;

    let actor = insert_user(pool, label).await;
    let token = format!("delivery-tok-{label}-{}", Uuid::new_v4());
    let csrf = format!("delivery-csrf-{label}");
    let hash = crate::auth::secrets::sha256_hex_bytes(token.as_bytes());
    let expires_at = Utc::now() + ChronoDuration::hours(24);
    crate::auth::users::db::sessions::dashboard_oidc_session_create(
        pool,
        &hash,
        actor,
        expires_at,
        None,
        &csrf,
        "https://oidc.fixture.invalid/",
        &format!("delivery-subject-{label}-{actor}"),
    )
    .await
    .unwrap();
    let dashboard_session_id = sqlx::query_scalar::<_, i64>(
        "SELECT id FROM dashboard_sessions WHERE token_sha256_hex = $1",
    )
    .bind(&hash)
    .fetch_one(pool)
    .await
    .unwrap();
    let http = Http::new(&base, token, csrf);

    // Household inventory + the two grants the approval authority requires.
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

    let person_id = db::insert_person(pool, hid, &format!("{label}-approver"), None, false)
        .await
        .unwrap();
    let binding_id = enroll_service::map_binding(pool, hid, actor, person_id, actor)
        .await
        .unwrap();
    let device_id = enroll_service::self_register_device(
        pool,
        hid,
        actor,
        &format!("{label}-device"),
        "computer",
        false,
    )
    .await
    .unwrap();
    db::insert_assignment(pool, hid, person_id, device_id, None, "owner", true, None)
        .await
        .unwrap();

    // Real one-time grant + consume under the EXACT OIDC cookie. The receipt id
    // is server-issued; nothing writes `network_verified_sessions` by hand.
    let issued = enroll_service::issue_grant(
        pool,
        hid,
        actor,
        Some(dashboard_session_id),
        device_id,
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
        device_id,
    )
    .await
    .unwrap();
    let origin_session_id = receipt.session_id;

    // Prove the enrollment row really exists under the mapped binding without
    // fabricating any origin reference.
    {
        let mut conn = pool.acquire().await.unwrap();
        assert!(
            enroll_db::device_enrollment_on_conn(&mut conn, hid, device_id, binding_id)
                .await
                .unwrap()
                .is_some(),
            "consume must create a real device enrollment"
        );
    }

    let gid = create_gateway(&http, hid, "delivery worker").await;
    let (credential_id, bearer) = issue_worker_credential(&http, hid, gid).await;
    let worker = Worker::new(&base, bearer);

    let f = Fixture {
        _server: server,
        pool: pool.clone(),
        hid,
        actor,
        person_id,
        device_id,
        origin_session_id,
        dashboard_session_id,
        http,
        worker,
        gid,
        credential_id,
    };
    f
}

/// Retained internal-source fixture for the earlier bounded delivery tests.
pub(super) async fn fixture(pool: &PgPool, label: &str) -> Fixture {
    let f = setup_fixture(pool, label).await;
    let published_at =
        DateTime::<Utc>::from_timestamp_micros(Utc::now().timestamp_micros()).unwrap();
    seed_source_revision_one(&f, published_at).await;
    f
}

/// Public-flow fixture: ordinary revision 1 is saved by the real admin HTTP
/// endpoint. No internal protected builder or direct policy INSERT is used.
/// Origin setup still uses the trusted test constructor, not callback crypto.
pub(super) async fn public_fixture(pool: &PgPool, label: &str) -> Fixture {
    let f = setup_fixture(pool, label).await;
    let (status, body) = f
        .http
        .post(
            &format!("/api/network/households/{}/policies", f.hid),
            json!({
                "baseline": [],
                "device_profiles": {"restricted": []},
                "person_rules": {},
                "exceptions": [],
                "default_effect": "deny",
                "timezone": "Australia/Sydney",
                "stale_after_secs": 3600,
                "event_retention_secs": 86400
            }),
        )
        .await;
    assert_eq!(status, 200, "ordinary public publication failed: {body}");
    assert_eq!(body["revision"], 1);
    assert_eq!(body["status"], "saved");
    let policy = stored(&f, 1).await;
    assert!(policy.person_rules.is_empty() && policy.exceptions.is_empty());
    f
}

// ─── Exposed helper contract ─────────────────────────────────────────────────

/// Real approval SERVICE call. The scope and rules are fixed management
/// intent; every id, approver, timestamp, expiry, digest and ledger row is
/// server-owned. No caller "authority" flag is accepted.
pub(super) async fn approve(
    f: &Fixture,
    duration: u64,
    expected_revision: u64,
) -> dto::ApprovalChangeResponse {
    approvals::approve(
        &f.pool,
        f.actor,
        Some(f.dashboard_session_id),
        f.hid,
        dto::ApproveExceptionBody {
            origin_session_id: f.origin_session_id,
            scope: ExceptionScope::Device(f.device_id),
            rules: vec![Rule {
                // Revision-scoped so a sibling lifecycle test can approve more
                // than once without colliding on a rule id in the whole policy.
                id: format!("immutable-approval-allow-r{expected_revision}"),
                effect: Effect::Allow,
                matcher: RuleMatcher::HostExact("allowed.fixture.invalid".into()),
                schedule: Some(Schedule {
                    weekdays: vec![0, 1, 2, 3, 4, 5, 6],
                    start_minute: 0,
                    end_minute: 1440,
                    timezone: "Australia/Sydney".into(),
                }),
                reason: "server immutable delivery approval".into(),
            }],
            duration_secs: duration,
            expected_revision,
        },
        Utc::now(),
    )
    .await
    .unwrap()
}

/// Decode one stored revision through the one common structural decoder.
pub(super) async fn stored(f: &Fixture, revision: u64) -> Policy {
    let mut conn = f.pool.acquire().await.unwrap();
    let (bytes, schema, published_at, checksum) =
        policy_db::policy_body_on_conn(&mut conn, f.hid, revision as i64)
            .await
            .unwrap()
            .unwrap();
    policy_stored::decode_stored_policy(
        &bytes,
        schema,
        published_at,
        &checksum,
        f.hid,
        revision as i64,
    )
    .unwrap()
}

/// Explicit admin-HTTP desired pin. No application/enforcement is implied.
pub(super) async fn pin(f: &Fixture, revision: u64) -> (u16, Value) {
    f.http
        .put(
            &format!(
                "/api/network/households/{}/gateways/{}/desired-policy",
                f.hid, f.gid
            ),
            json!({ "revision": revision }),
        )
        .await
}

/// Real bearer worker HTTP read.
pub(super) async fn read(f: &Fixture) -> (u16, Value) {
    f.worker
        .read(json!({
            "audience": gateway_auth::AUDIENCE,
            "command": gateway_auth::COMMAND_READ_POLICY,
            "household_id": f.hid,
            "gateway_id": f.gid,
            "kind": "dns",
        }))
        .await
}

/// Last credential usage timestamp; `None` until a successful worker read.
pub(super) async fn used_at(f: &Fixture) -> Option<DateTime<Utc>> {
    sqlx::query_scalar::<_, Option<DateTime<Utc>>>(
        "SELECT last_used_at FROM network_gateway_credentials WHERE id = $1",
    )
    .bind(f.credential_id)
    .fetch_one(&f.pool)
    .await
    .unwrap()
}

/// Pinned desired revision; `0` means no explicit pin exists yet.
pub(super) async fn desired_revision(f: &Fixture) -> u64 {
    policy_db::get_desired(&f.pool, f.hid, f.gid)
        .await
        .unwrap()
        .map(|row| row.revision as u64)
        .unwrap_or(0)
}

// ─── Source fixture: protected layers via the INTERNAL builder ──────────────

fn schedule(weekdays: Vec<u8>, start_minute: u32, end_minute: u32, tz: &str) -> Schedule {
    Schedule {
        weekdays,
        start_minute,
        end_minute,
        timezone: tz.into(),
    }
}

fn rule(id: &str, effect: Effect, matcher: RuleMatcher, reason: &str, when: Schedule) -> Rule {
    Rule {
        id: id.into(),
        effect,
        matcher,
        schedule: Some(when),
        reason: reason.into(),
    }
}

/// SOURCE FIXTURE draft, NOT a public publication. It deliberately carries the
/// protected person, profile and managed-assignment layers that the public
/// `build_policy` guard refuses.
fn source_draft(f: &Fixture) -> policy_dto::PolicyDraft {
    let all_week = schedule(vec![0, 1, 2, 3, 4, 5, 6], 0, 1440, "Australia/Sydney");
    let school = schedule(vec![0, 1, 2, 3, 4], 480, 960, "Australia/Sydney");
    let weekend = schedule(vec![5, 6], 0, 1440, "UTC");
    policy_dto::PolicyDraft {
        baseline: vec![rule(
            "delivery-safety-malware",
            Effect::Deny,
            RuleMatcher::DomainSuffix("malware.example".into()),
            "safety baseline for the delivery fixture",
            all_week.clone(),
        )],
        device_profiles: BTreeMap::from([
            (
                "limited".into(),
                vec![rule(
                    "delivery-limited-social",
                    Effect::Deny,
                    RuleMatcher::DomainSuffix("social.example".into()),
                    "limited profile for the delivery fixture",
                    all_week.clone(),
                )],
            ),
            (
                "kids".into(),
                vec![rule(
                    "delivery-kids-school",
                    Effect::Allow,
                    RuleMatcher::HostExact("school.example".into()),
                    "kids profile allow for the delivery fixture",
                    school,
                )],
            ),
        ]),
        person_rules: policy_dto::PolicyField::present(BTreeMap::from([(
            f.person_id,
            vec![rule(
                "delivery-person-library",
                Effect::Allow,
                RuleMatcher::DomainSuffix("library.example".into()),
                "verified person rule for the delivery fixture",
                weekend,
            )],
        )])),
        // Explicit empty: revision 1 is a source fixture with no approvals.
        exceptions: policy_dto::PolicyField::present(Vec::new()),
        default_effect: Effect::Deny,
        timezone: "Australia/Sydney".into(),
        stale_after_secs: 3600,
        event_retention_secs: 86400,
        expected_revision: None,
        device_profile_assignments: Some(DeviceProfileAssignments {
            by_device: BTreeMap::from([(f.device_id, "kids".into())]),
            fallback_profile: "limited".into(),
        }),
    }
}

/// Insert revision 1 with the internal structural builder. This is fixture
/// setup only: it bypasses the public publication path, never weakens it.
pub(super) async fn seed_source_revision_one(f: &Fixture, published_at: DateTime<Utc>) -> Policy {
    // Confirm the production public guard is still shut for the same protected
    // person layer. This assertion is the "retain all public guards" proof.
    let guarded = policy_dto::PolicyDraft {
        baseline: Vec::new(),
        device_profiles: BTreeMap::new(),
        person_rules: policy_dto::PolicyField::present(BTreeMap::from([(
            f.person_id,
            vec![rule(
                "guarded-person",
                Effect::Allow,
                RuleMatcher::DomainSuffix("guarded.example".into()),
                "must be refused by public build",
                schedule(vec![0, 1, 2, 3, 4, 5, 6], 0, 1440, "UTC"),
            )],
        )])),
        exceptions: policy_dto::PolicyField::default(),
        default_effect: Effect::Deny,
        timezone: "UTC".into(),
        stale_after_secs: 3600,
        event_retention_secs: 86400,
        expected_revision: None,
        device_profile_assignments: None,
    };
    assert!(
        policy_dto::build_policy(guarded, f.hid, 1, published_at).is_err(),
        "public publication guard must remain closed to protected person layers"
    );

    let policy = policy_dto::build_authorized_policy(source_draft(f), f.hid, 1, published_at)
        .expect("source fixture must be structurally valid under the internal builder");
    let bytes = policy_dto::canonical_bytes(&policy).unwrap();
    let checksum = policy_dto::digest(&bytes);
    let mut tx = f.pool.begin().await.unwrap();
    db::lock_household(&mut tx, f.hid).await.unwrap();
    assert_eq!(
        crate::auth::users::db::users::live_policy_publisher_on_conn(&mut tx, f.actor)
            .await
            .unwrap(),
        Some(f.actor)
    );
    // The stored kind is publish, but this row is explicitly a SOURCE FIXTURE,
    // not an authorized public protected-policy publication.
    policy_db::insert_policy(
        &mut tx,
        f.hid,
        1,
        policy_dto::POLICY_SCHEMA_VERSION,
        &bytes,
        &checksum,
        "publish",
        None,
        published_at,
        f.actor,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    policy
}

fn parse_time(raw: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(raw)
        .unwrap()
        .with_timezone(&Utc)
}

// ─── The real delivery regression ───────────────────────────────────────────

#[sqlx::test]
async fn admin_pin_and_bearer_read_deliver_the_whole_typed_policy(pool: PgPool) {
    let f = fixture(&pool, "delivery").await;

    // Inventory + exact OIDC origin, minted by the real consume path (never
    // seeded). Both authoritative tables pin the same dashboard cookie.
    let verified_method: String = sqlx::query_scalar(
        "SELECT verification_method FROM network_verified_sessions WHERE id = $1",
    )
    .bind(f.origin_session_id)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(verified_method, "oidc_session");
    let verified_origin: Option<i64> = sqlx::query_scalar(
        "SELECT dashboard_session_id FROM network_verified_sessions WHERE id = $1",
    )
    .bind(f.origin_session_id)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(verified_origin, Some(f.dashboard_session_id));
    let grant_origin: Option<i64> = sqlx::query_scalar(
        "SELECT dashboard_session_id FROM network_enrollment_grants \
         WHERE household_id = $1 AND dashboard_user = $2 AND device_id = $3 \
           AND consumed_at IS NOT NULL ORDER BY consumed_at DESC, id DESC LIMIT 1",
    )
    .bind(f.hid)
    .bind(f.actor)
    .bind(f.device_id)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(grant_origin, Some(f.dashboard_session_id));
    {
        let mut conn = f.pool.acquire().await.unwrap();
        assert!(
            enroll_db::person_in_household_on_conn(&mut conn, f.hid, f.person_id)
                .await
                .unwrap()
        );
        assert!(
            enroll_db::device_in_household_on_conn(&mut conn, f.hid, f.device_id)
                .await
                .unwrap()
        );
    }

    // SOURCE FIXTURE revision 1: internal builder, protected layers, public
    // guards still shut. Published time is generated at PostgreSQL precision.
    let base = stored(&f, 1).await;
    assert_eq!(base.revision, 1);
    assert_eq!(base.person_rules.len(), 1);
    assert_eq!(
        base.device_profile_assignments
            .as_ref()
            .unwrap()
            .by_device
            .len(),
        1
    );
    assert_eq!(stored(&f, 1).await, base, "revision 1 stays immutable");

    // Real approval SERVICE adds one server-immutable exception -> revision 2.
    let change = approve(&f, 3600, 1).await;
    assert_eq!(change.status, "saved");
    assert!(change.policy_changed && change.ledger_changed);
    assert_eq!(change.revision, 2);
    assert!(!change.approval_id.is_nil());

    // Exact immutable approval payload, metadata and digest.
    let row = {
        let mut conn = f.pool.acquire().await.unwrap();
        ledger::fetch_on_conn(&mut conn, f.hid, change.approval_id)
            .await
            .unwrap()
            .unwrap()
    };
    assert_eq!(row.household_id, f.hid);
    assert_eq!(row.id, change.approval_id);
    assert_eq!(row.actor_dashboard_user_id, f.actor);
    assert_eq!(row.approver_person_id, f.person_id);
    assert_eq!(row.dashboard_session_id, f.dashboard_session_id);
    assert_eq!(row.origin_session_id, f.origin_session_id);
    assert_eq!(row.origin_device_id, f.device_id);
    assert!(!row.binding_id.is_nil() && !row.device_enrollment_id.is_nil());
    assert!(row.binding_generation > 0);
    assert!(row.revoked_at.is_none() && row.revoked_by.is_none());
    assert_eq!(policy_dto::digest(&row.payload), row.payload_sha256);
    let approved = policy_approval_payload::decode(&row).unwrap();
    assert_eq!(approved.id, change.approval_id.to_string());
    assert_eq!(approved.approver, f.person_id);
    assert_eq!(approved.scope, ExceptionScope::Device(f.device_id));
    assert_eq!(
        approved.approved_at.timestamp_micros(),
        row.approved_at.timestamp_micros()
    );
    assert_eq!(
        approved.expires_at.timestamp_micros(),
        row.hard_expires_at.timestamp_micros()
    );
    assert_eq!(
        approved.rules,
        vec![Rule {
            id: "immutable-approval-allow-r1".into(),
            effect: Effect::Allow,
            matcher: RuleMatcher::HostExact("allowed.fixture.invalid".into()),
            schedule: Some(schedule(
                vec![0, 1, 2, 3, 4, 5, 6],
                0,
                1440,
                "Australia/Sydney"
            )),
            reason: "server immutable delivery approval".into(),
        }]
    );
    assert_eq!(approved.revoked_at, None);

    // Saved revision 2 keeps every protected layer verbatim and carries the
    // immutable exception. Its digest is the approval response digest.
    let saved = stored(&f, 2).await;
    assert_eq!(saved.household_id, f.hid);
    assert_eq!(saved.revision, 2);
    assert_eq!(saved.baseline, base.baseline);
    assert_eq!(saved.device_profiles, base.device_profiles);
    assert_eq!(saved.person_rules, base.person_rules);
    assert_eq!(
        saved.device_profile_assignments,
        base.device_profile_assignments
    );
    assert_eq!(saved.default_effect, Effect::Deny);
    assert_eq!(saved.timezone, base.timezone);
    assert_eq!(saved.stale_after_secs, base.stale_after_secs);
    assert_eq!(saved.event_retention_secs, base.event_retention_secs);
    assert_eq!(saved.exceptions, vec![approved.clone()]);
    let saved_bytes = policy_dto::canonical_bytes(&saved).unwrap();
    let saved_digest = policy_dto::digest(&saved_bytes);
    assert_eq!(saved_digest, change.body_sha256);
    assert_ne!(
        saved_digest,
        policy_dto::digest(&policy_dto::canonical_bytes(&base).unwrap())
    );

    // Pins stay unchanged until the explicit admin HTTP pin; the worker read
    // is refused with no desired assignment and usage stays untouched.
    assert_eq!(desired_revision(&f).await, 0);
    let (status, body) = f
        .http
        .get(&format!(
            "/api/network/households/{}/gateways/{}/desired-policy",
            f.hid, f.gid
        ))
        .await;
    assert_eq!(status, 200, "desired read failed: {body}");
    assert!(body["desired"].is_null(), "no pin before the explicit set");
    let (status, _) = read(&f).await;
    assert_ne!(status, 200, "worker must not read an unpinned policy");
    assert_eq!(used_at(&f).await, None);

    let (status, body) = pin(&f, 2).await;
    assert_eq!(status, 200, "explicit pin failed: {body}");
    assert_eq!(body["desired"]["revision"], json!(2));
    assert_eq!(desired_revision(&f).await, 2);

    // Real bearer worker HTTP read of the explicitly pinned saved proposal.
    let (status, body) = read(&f).await;
    assert_eq!(status, 200, "worker read failed: {body}");
    assert_eq!(body["gateway_id"], json!(f.gid.to_string()));
    assert_eq!(body["revision"], json!(2));
    assert_eq!(
        body["schema_version"],
        json!(policy_dto::POLICY_SCHEMA_VERSION)
    );
    assert_eq!(body["body_sha256"], json!(saved_digest.clone()));
    assert!(
        body.get("applied").is_none() && body.get("enforced").is_none(),
        "a saved proposal must not report applied/enforced state"
    );

    // WHOLE typed Policy equality through the common structural decoder:
    // original published_at, ids, reasons, schedules, person/profile/map and
    // the exact immutable approval payload all round-trip byte-for-byte.
    let read_policy: Policy = serde_json::from_value(body["policy"].clone()).unwrap();
    assert_eq!(read_policy, saved);
    assert_eq!(
        parse_time(body["original_published_at"].as_str().unwrap()),
        saved.published_at
    );
    assert_eq!(read_policy.published_at, saved.published_at);
    assert_eq!(read_policy.exceptions, vec![approved]);
    assert_eq!(
        read_policy.person_rules[&f.person_id][0].reason,
        "verified person rule for the delivery fixture"
    );
    assert_eq!(
        read_policy.device_profiles["kids"][0]
            .schedule
            .as_ref()
            .unwrap()
            .timezone,
        "Australia/Sydney"
    );
    assert_eq!(
        read_policy
            .device_profile_assignments
            .as_ref()
            .unwrap()
            .by_device[&f.device_id],
        "kids"
    );
    assert!(
        used_at(&f).await.is_some(),
        "a successful read marks credential usage"
    );
    assert_eq!(
        desired_revision(&f).await,
        2,
        "reading never rewrites the pin"
    );
}

/// Exact retained policy/ledger/pin/audit bytes plus credential usage for HTTP
/// rejection tests. This is inspection only and exposes no gateway secret.
pub(super) async fn protected_write_snapshot(f: &Fixture) -> Value {
    let policies: Vec<(i64, Vec<u8>, String)> = sqlx::query_as(
        "SELECT revision, body, body_sha256 FROM network_policies WHERE household_id=$1 ORDER BY revision",
    ).bind(f.hid).fetch_all(&f.pool).await.unwrap();
    let ledger: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(a) FROM network_policy_approvals a WHERE household_id=$1 ORDER BY id",
    )
    .bind(f.hid)
    .fetch_all(&f.pool)
    .await
    .unwrap();
    let pins: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(d) FROM network_gateway_desired_policy d WHERE household_id=$1 ORDER BY gateway_id,kind",
    ).bind(f.hid).fetch_all(&f.pool).await.unwrap();
    let audit: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(a) FROM network_audit a WHERE household_id=$1 ORDER BY id",
    )
    .bind(f.hid)
    .fetch_all(&f.pool)
    .await
    .unwrap();
    json!({"policies": policies, "ledger": ledger, "pins": pins,
        "audit": audit, "last_used_at": used_at(f).await})
}
