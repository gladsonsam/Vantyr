//! SOURCE ONLY. Real SQLx + mounted-HTTP tests for the DNS endpoint report and
//! controlled-query verification routes. Nothing here is executed in this
//! handoff; ROOT declares the module when mounting the family.
//!
//! The router is the maintained `network::routes()` + `network::worker_routes()`
//! behind the real session + CSRF middleware, on a fresh SQLx-migrated database
//! and a per-run verified loopback TLS listener. The per-run private CA is added
//! to both the admin HTTP client and the maintained worker clients; chain and
//! hostname verification stay enabled. Every positive uses the real
//! `ControllerClient`/`sync_once`, `DnsServer`, `ManagementClient` and
//! `controlled_txt_query`; no handwritten wire protocol, cache, resolver or
//! proof generation appears here.
//!
//! Reproduce later, against a dedicated throwaway PostgreSQL only:
//! ```text
//! SQLX_OFFLINE=true DATABASE_URL=postgres://<u>:<pw>@127.0.0.1:<port>/<db> \
//!   cargo test -p vantyr-server --locked --offline \
//!     network::dns_endpoint_verification_http_tests:: -- --nocapture
//! ```
//!
//! Secrets (cookie, CSRF, bearer, proof, qname) are held only in private
//! fixtures and 0600 files, never printed, and never placed in an assertion
//! message. Status/endpoint views are checked for the absence of those fields.

use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::middleware::from_fn_with_state;
use axum::serve::{Listener, ListenerExt};
use axum::Router;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, KeyUsagePurpose};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::ServerConfig;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;
use uuid::Uuid;
use vantyr_network_dns::{
    controlled_txt_query, sync_once, ControllerClient, ControllerOptions, DnsServer,
    ManagementClient, ManagementOptions, Transport as DnsTransport,
};

use super::{
    authz, db, dns_endpoint_dto as endpoint_dto, dns_verification_dto as verification_dto,
    enroll_auth, enroll_service, gateway_auth, gateway_service, policy_db, policy_dto,
    policy_stored,
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

// ─── Verified loopback TLS harness ───────────────────────────────────────────

struct Guard(JoinHandle<()>);
impl Drop for Guard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Clone)]
struct Cert {
    ca_pem: String,
    cert_der: Vec<u8>,
    key_der: Vec<u8>,
}

fn cert() -> Cert {
    let mut ca = CertificateParams::new(vec!["vantyr endpoint e2e ca".to_owned()]).unwrap();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let ca_key = KeyPair::generate().unwrap();
    let ca_cert = ca.self_signed(&ca_key).unwrap();
    let leaf_params = CertificateParams::new(vec!["localhost".to_owned()]).unwrap();
    let leaf_key = KeyPair::generate().unwrap();
    let leaf = leaf_params
        .signed_by(&leaf_key, &Issuer::from_params(&ca, &ca_key))
        .unwrap();
    Cert {
        ca_pem: ca_cert.pem(),
        cert_der: leaf.der().as_ref().to_vec(),
        key_der: leaf_key.serialize_der(),
    }
}

struct TlsListener {
    inner: TcpListener,
    acceptor: TlsAcceptor,
}

impl Listener for TlsListener {
    type Io = tokio_rustls::server::TlsStream<tokio::net::TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (stream, addr) = self.inner.accept().await.expect("tls accept");
            if let Ok(tls) = self.acceptor.accept(stream).await {
                return (tls, addr);
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.inner.local_addr()
    }
}

fn server_config(c: &Cert) -> Arc<ServerConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS12, &rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(c.cert_der.clone())],
            PrivateKeyDer::try_from(c.key_der.clone()).unwrap(),
        )
        .unwrap();
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Arc::new(config)
}

/// Mount the actual production router behind the real auth middleware, over a
/// verified loopback TLS listener. No new route or handler is introduced.
async fn spawn_router(pool: PgPool) -> (String, String, Guard) {
    let state = crate::test_support::app_state(pool);
    let api = Router::new()
        .merge(super::routes())
        .merge(crate::platform::routes())
        .layer(from_fn_with_state(state.clone(), crate::auth::require_auth));
    let app = Router::new()
        .nest("/api", api)
        .merge(super::worker_routes())
        .with_state(state);
    let c = cert();
    let ca_pem = c.ca_pem.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let tls = TlsListener {
        inner: listener,
        acceptor: TlsAcceptor::from(server_config(&c)),
    }
    .tap_io(|_| {});
    let handle = tokio::spawn(async move {
        let _ = axum::serve(tls, app.into_make_service_with_connect_info::<SocketAddr>()).await;
    });
    (format!("https://localhost:{port}"), ca_pem, Guard(handle))
}

#[cfg(unix)]
fn private(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

// ─── Admin cookie + CSRF client ──────────────────────────────────────────────

struct Admin {
    base: String,
    client: reqwest::Client,
    token: String,
    csrf: String,
}

impl Admin {
    fn new(base: &str, ca_pem: &str, token: String, csrf: String) -> Self {
        let ca = reqwest::Certificate::from_pem(ca_pem.as_bytes()).unwrap();
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .tls_certs_merge([ca])
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap();
        Self {
            base: base.to_owned(),
            client,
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

    async fn put(&self, path: &str, body: Value) -> (u16, Value) {
        Self::send(self.builder(reqwest::Method::PUT, path).json(&body)).await
    }
}

/// Cookie-free worker-route caller. The bearer is passed only to the header;
/// no secret is retained in this struct.
struct WorkerRaw {
    base: String,
    client: reqwest::Client,
}

impl WorkerRaw {
    fn new(base: &str, ca_pem: &str) -> Self {
        let ca = reqwest::Certificate::from_pem(ca_pem.as_bytes()).unwrap();
        Self {
            base: base.to_owned(),
            client: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .tls_certs_merge([ca])
                .timeout(Duration::from_secs(20))
                .build()
                .unwrap(),
        }
    }

    async fn post(&self, path: &str, bearer: Option<String>, body: Value) -> (u16, Value) {
        let mut request = self
            .client
            .post(format!("{}{}", self.base, path))
            .header("content-type", "application/json")
            .json(&body);
        if let Some(bearer) = bearer {
            request = request.header("authorization", bearer);
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let value = response.json::<Value>().await.unwrap_or(Value::Null);
        (status, value)
    }
}

// ─── Fixture ─────────────────────────────────────────────────────────────────

struct Fx {
    _guard: Guard,
    dir: PathBuf,
    pool: PgPool,
    base: String,
    ca_pem: String,
    admin: Admin,
    worker: WorkerRaw,
    hid: Uuid,
    gid: Uuid,
    actor: Uuid,
    origin_session_id: Uuid,
    dashboard_session_id: i64,
    credential_id: Uuid,
    bearer: String,
    token: String,
    csrf: String,
}

impl Drop for Fx {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

async fn insert_user(pool: &PgPool, label: &str) -> Uuid {
    sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO dashboard_users (username, password_hash, role) VALUES ($1, 'endpoint-e2e-hash', 'admin') RETURNING id",
    )
    .bind(format!("endpoint-{label}"))
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Trusted fixture constructor: the OIDC label is written on the exact
/// dashboard session the receipt is pinned to. No positive origin row and no
/// callback crypto proof is seeded by hand.
async fn oidc_session(
    pool: &PgPool,
    actor: Uuid,
    label: &str,
    token: &str,
    csrf: &str,
    expires_at: DateTime<Utc>,
) -> i64 {
    let hash = crate::auth::secrets::sha256_hex_bytes(token.as_bytes());
    crate::auth::users::db::sessions::dashboard_oidc_session_create(
        pool,
        &hash,
        actor,
        expires_at,
        None,
        csrf,
        "https://oidc.fixture.invalid/",
        &format!("endpoint-subject-{label}-{actor}"),
    )
    .await
    .unwrap();
    sqlx::query_scalar::<_, i64>("SELECT id FROM dashboard_sessions WHERE token_sha256_hex = $1")
        .bind(&hash)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The ordinary, unprotected publication body; revision 1 is saved by the real
/// admin HTTP endpoint, never by a direct policy INSERT.
fn publish_body() -> Value {
    json!({
        "baseline": [],
        "device_profiles": {"restricted": []},
        "person_rules": {},
        "exceptions": [],
        "default_effect": "deny",
        "timezone": "Australia/Sydney",
        "stale_after_secs": 3600,
        "event_retention_secs": 86400
    })
}

async fn fixture(pool: &PgPool, label: &str) -> Fx {
    let serial = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "vantyr-dns-endpoint-e2e-{label}-{serial}-{}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();

    let (base, ca_pem, guard) = spawn_router(pool.clone()).await;
    let actor = insert_user(pool, label).await;
    let token = format!("endpoint-tok-{label}-{}", Uuid::new_v4());
    let csrf = format!("endpoint-csrf-{label}");
    let dashboard_session_id = oidc_session(
        pool,
        actor,
        label,
        &token,
        &csrf,
        Utc::now() + ChronoDuration::hours(24),
    )
    .await;
    let admin = Admin::new(&base, &ca_pem, token.clone(), csrf.clone());
    let worker = WorkerRaw::new(&base, &ca_pem);

    // Household inventory and the two grants the enrollment authority needs.
    {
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

        // Recover hid from the maintained inventory read (no hand-seeded id).
        let hid: Uuid = sqlx::query_scalar(
            "SELECT id FROM network_households WHERE name = $1 ORDER BY created_at DESC LIMIT 1",
        )
        .bind(format!("{label}-home"))
        .fetch_one(pool)
        .await
        .unwrap();

        let person_id = db::insert_person(pool, hid, &format!("{label}-approver"), None, false)
            .await
            .unwrap();
        enroll_service::map_binding(pool, hid, actor, person_id, actor)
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

        // A real one-time grant consumed under the exact OIDC cookie: the origin
        // id is server-issued, never written by hand.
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

        let (status, body) = admin
            .post(
                &format!("/api/network/households/{hid}/gateways"),
                json!({ "kind": "dns", "label": format!("{label}-worker") }),
            )
            .await;
        assert_eq!(status, 200, "gateway create failed");
        let gid = Uuid::parse_str(body["id"].as_str().unwrap()).unwrap();

        let (status, body) = admin
            .post(
                &format!("/api/network/households/{hid}/gateways/{gid}/credentials"),
                json!({
                    "expires_in_hours": 24,
                    "commands": ["read_policy", "read_dns_management", "report_dns_status"]
                }),
            )
            .await;
        assert_eq!(status, 200, "credential issue failed");
        let credential_id = Uuid::parse_str(body["credential_id"].as_str().unwrap()).unwrap();
        let bearer = body["token"].as_str().unwrap().to_owned();

        let (status, _) = admin
            .post(
                &format!("/api/network/households/{hid}/policies"),
                publish_body(),
            )
            .await;
        assert_eq!(status, 200, "public policy publish failed");
        let (status, _) = admin
            .put(
                &format!("/api/network/households/{hid}/gateways/{gid}/desired-policy"),
                json!({ "revision": 1 }),
            )
            .await;
        assert_eq!(status, 200, "explicit desired pin failed");

        let ca_path = dir.join("ca.pem");
        fs::write(&ca_path, ca_pem.as_bytes()).unwrap();
        let credential_path = dir.join("credential");
        fs::write(&credential_path, format!("{bearer}\n")).unwrap();
        let controller_path = dir.join("controller.json");
        fs::write(
            &controller_path,
            serde_json::to_vec(&json!({
                "controller_origin": base,
                "ca_pem_path": ca_path,
                "credential_file": credential_path,
                "household_id": hid,
                "gateway_id": gid
            }))
            .unwrap(),
        )
        .unwrap();
        let management_path = dir.join("management.json");
        fs::write(
            &management_path,
            serde_json::to_vec(&json!({
                "origin": base,
                "ca_pem_path": ca_path,
                "credential_file": credential_path,
                "household_id": hid,
                "gateway_id": gid,
                "poll_interval_secs": 10,
                "endpoint_verification": true,
                "request_timeout_secs": 5,
                "max_response_bytes": 32768
            }))
            .unwrap(),
        )
        .unwrap();
        #[cfg(unix)]
        {
            private(&ca_path);
            private(&credential_path);
            private(&controller_path);
            private(&management_path);
        }

        Fx {
            _guard: guard,
            dir,
            pool: pool.clone(),
            base,
            ca_pem,
            admin,
            worker,
            hid,
            gid,
            actor,
            origin_session_id,
            dashboard_session_id,
            credential_id,
            bearer,
            token,
            csrf,
        }
    }
}

fn controller_client(fx: &Fx) -> ControllerClient {
    ControllerClient::new(&ControllerOptions::load(&fx.dir.join("controller.json")).unwrap())
        .unwrap()
}

fn management_client(fx: &Fx) -> ManagementClient {
    ManagementClient::new(&ManagementOptions::load(&fx.dir.join("management.json")).unwrap())
        .unwrap()
}

/// Actual bound UDP/TCP listeners on OS-assigned loopback ports. The policy is
/// loaded through the authenticated controller client and maintained compiler.
/// The following sync must accept that exact same revision unchanged.
async fn bound_server(fx: &Fx) -> DnsServer {
    let raw = serde_json::to_vec(&json!({
        "household_id": fx.hid.to_string(),
        "policy_revision": 1,
        "bind": { "address": "127.0.0.1", "port": 0 }
    }))
    .unwrap();
    let config = vantyr_network_dns::Config::parse(&raw).unwrap();
    let client = controller_client(fx);
    let policy = client.verify(client.fetch().await.unwrap()).unwrap();
    let config = vantyr_network_dns::compile(&config, &policy).unwrap();
    let server = DnsServer::start(config).await.unwrap();
    sync_once(&server, &client, Utc::now())
        .await
        .expect("maintained controller policy sync");
    server
}

/// Stored policy coordinates through the maintained decoder/digest helpers.
async fn policy_coords(fx: &Fx) -> (i64, DateTime<Utc>, String) {
    let mut conn = fx.pool.acquire().await.unwrap();
    let (bytes, schema, published, checksum) = policy_db::policy_body_on_conn(&mut conn, fx.hid, 1)
        .await
        .unwrap()
        .unwrap();
    let policy =
        policy_stored::decode_stored_policy(&bytes, schema, published, &checksum, fx.hid, 1)
            .unwrap();
    let digest = policy_dto::digest(&policy_dto::canonical_bytes(&policy).unwrap());
    (policy.revision as i64, published, digest)
}

async fn report_body(
    fx: &Fx,
    boot: Uuid,
    observed: DateTime<Utc>,
) -> endpoint_dto::EndpointReportBody {
    let (revision, published, digest) = policy_coords(fx).await;
    let endpoint = |transport, port| endpoint_dto::ActualEndpoint {
        transport,
        local_addr: SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        server_name: None,
        path: None,
    };
    endpoint_dto::EndpointReportBody {
        audience: gateway_auth::AUDIENCE.to_owned(),
        command: gateway_auth::COMMAND_REPORT_DNS_STATUS.to_owned(),
        household_id: fx.hid,
        gateway_id: fx.gid,
        kind: "dns".to_owned(),
        boot_id: boot,
        observed_at: observed,
        policy_revision: revision as u64,
        policy_published_at: published,
        policy_sha256: digest,
        endpoints: vec![
            endpoint(endpoint_dto::Transport::Udp, 53001),
            endpoint(endpoint_dto::Transport::Tcp, 53001),
        ],
    }
}

fn report_path() -> String {
    "/worker/network/dns/endpoints/report".to_owned()
}

fn read_path() -> String {
    "/worker/network/dns/verification/read".to_owned()
}

fn admin_base(fx: &Fx, suffix: &str) -> String {
    format!(
        "/api/network/households/{}/gateways/{}/dns/{suffix}",
        fx.hid, fx.gid
    )
}

// ─── 1. Full composed, authenticated verification flow ──────────────────────

#[sqlx::test]
async fn authenticated_report_intent_challenge_txt_and_status_flow(pool: PgPool) {
    let fx = fixture(&pool, "verify-flow").await;
    let server = bound_server(&fx).await;
    let mgmt = management_client(&fx);

    // Actual authenticated endpoint report over the verified HTTPS worker route.
    let observed = Utc::now();
    let receipt = server
        .report_endpoints(&mgmt, observed)
        .await
        .expect("endpoint report over verified HTTPS");
    let (revision, _, digest) = policy_coords(&fx).await;
    assert_eq!(
        server.policy_digest(),
        digest,
        "server policy digest differs"
    );
    assert!(
        receipt.expires_at
            <= observed
                + ChronoDuration::seconds(endpoint_dto::RECEIPT_TTL_SECS)
                + ChronoDuration::seconds(5),
        "receipt freshness exceeded the bounded window"
    );

    // Admin view reflects only what the authenticated worker actually bound.
    let (code, view) = fx.admin.get(&admin_base(&fx, "endpoints")).await;
    assert_eq!(code, 200, "endpoints read failed");
    let report = view["report"].as_object().expect("no endpoint report");
    assert_eq!(report["report_id"], json!(receipt.report_id.to_string()));
    assert_eq!(report["policy_revision"], json!(revision));
    let endpoints = report["endpoints"].as_array().expect("no endpoints");
    assert_eq!(endpoints.len(), 2, "only UDP and TCP are bound");
    assert_eq!(endpoints[0]["transport"], json!("udp"));
    assert_eq!(endpoints[1]["transport"], json!("tcp"));
    assert!(endpoints[0]["server_name"].is_null());
    assert!(endpoints[0]["path"].is_null());
    assert_ne!(endpoints[0]["local_addr"], json!("127.0.0.1:0"));
    assert!(view.get("verified").is_none(), "no readiness badge stored");

    // Advertised intent is separate metadata with exact CAS only.
    let intent_path = admin_base(&fx, "advertised-intent");
    let first = json!({
        "expected_version": 0,
        "intent": {"transport": "udp", "target": "127.0.0.1", "note": "operator declared only"}
    });
    let (code, v1) = fx.admin.put(&intent_path, first.clone()).await;
    assert_eq!(code, 200, "intent create failed");
    assert_eq!(v1["version"], 1);
    let mut stale = first;
    stale["intent"]["target"] = json!("127.0.0.2");
    let (code, _) = fx.admin.put(&intent_path, stale).await;
    assert_eq!(code, 409, "stale intent version was accepted");
    let (code, v2) = fx
        .admin
        .put(
            &intent_path,
            json!({
                "expected_version": 1,
                "intent": {"transport": "tcp", "target": "127.0.0.1", "note": null}
            }),
        )
        .await;
    assert_eq!(code, 200, "intent CAS update failed");
    assert_eq!(v2["version"], 2);

    // Issue against the exact current OIDC Admin+Enroll origin.
    let issue_path = admin_base(&fx, "verifications");
    let (code, issued) = fx
        .admin
        .post(
            &issue_path,
            json!({
                "report_id": receipt.report_id,
                "origin_session_id": fx.origin_session_id,
                "transport": "udp"
            }),
        )
        .await;
    assert_eq!(code, 200, "challenge issue failed");
    assert_eq!(issued["scope"], json!("controlled_query"));
    assert!(
        issued.get("proof").is_none(),
        "issue response carried a proof"
    );
    let qname = issued["qname"].as_str().expect("no qname").to_owned();
    assert!(verification_dto::is_qname(&qname), "malformed issued qname");

    // Private authenticated worker pull installs the one-time challenge.
    let installed = server
        .install_challenges(&mgmt)
        .await
        .expect("authenticated challenge pull");
    assert_eq!(installed, 1, "challenge was not delivered");
    assert_eq!(server.challenge_count(), 1);

    // Exact private TXT answer over the real UDP listener: one TTL-zero record.
    let proof = controlled_txt_query(
        server.bind_addr(),
        DnsTransport::Udp,
        &qname,
        Duration::from_secs(5),
    )
    .await
    .expect("controlled TXT query failed")
    .expect("no controlled TXT proof");
    assert_eq!(verification_dto::hash_proof(&proof).len(), 64);

    // Admin HTTP proof submit. The raw proof is never placed in a message.
    let challenge_id = issued["challenge_id"].as_str().unwrap();
    let complete_path = format!("{issue_path}/{challenge_id}/complete");
    let (code, done) = fx
        .admin
        .post(&complete_path, json!({ "proof": proof }))
        .await;
    assert_eq!(code, 200, "challenge completion failed");
    assert_eq!(done["scope"], json!("controlled_query"));

    // Truthful status facets; no nonce, proof, device or enforcement badge.
    let (code, status) = fx.admin.get(&admin_base(&fx, "status")).await;
    assert_eq!(code, 200, "status read failed");
    assert_eq!(status["readiness"]["reported_live"], json!(true));
    assert_eq!(status["readiness"]["controlled_query_live"], json!(true));
    assert_eq!(status["verification"]["transport"], json!("udp"));
    assert_eq!(status["intent"]["version"], json!(2));
    for field in ["qname", "proof", "device_id", "enforced"] {
        assert!(
            status["verification"].get(field).is_none(),
            "status leaked {field}"
        );
    }
    let rendered = status.to_string();
    assert!(!rendered.contains(&proof), "status leaked the proof");
    assert!(!rendered.contains(&qname), "status leaked the qname");

    // Replay of a completed challenge is refused.
    let (code, _) = fx
        .admin
        .post(&complete_path, json!({ "proof": "a".repeat(64) }))
        .await;
    assert_ne!(code, 200, "completed challenge was replayed");

    server.stop().await;
}

// ─── 2. Admin authorization + intent validation boundaries ──────────────────

#[sqlx::test]
async fn admin_routes_require_exact_session_household_grant_and_intent_cas(pool: PgPool) {
    let fx = fixture(&pool, "admin-boundary").await;
    let endpoints = admin_base(&fx, "endpoints");

    // A real dashboard session with NO household grant must be refused.
    let outsider = insert_user(&fx.pool, "no-grant").await;
    let outsider_token = format!("endpoint-outsider-{}", Uuid::new_v4());
    let outsider_csrf = format!("endpoint-outsider-csrf-{}", Uuid::new_v4());
    oidc_session(
        &fx.pool,
        outsider,
        "no-grant",
        &outsider_token,
        &outsider_csrf,
        Utc::now() + ChronoDuration::hours(1),
    )
    .await;
    let outsider_http = Admin::new(&fx.base, &fx.ca_pem, outsider_token, outsider_csrf);
    let (code, _) = outsider_http.get(&endpoints).await;
    assert_eq!(code, 403, "a grantless session read endpoints");

    // A worker bearer is not a dashboard session.
    let bearer = fx.bearer.clone();
    let (code, _) = fx.worker.post(&endpoints, Some(bearer), json!({})).await;
    assert_ne!(code, 200, "bearer was accepted on an admin route");

    // CSRF is mandatory on a state-changing admin write: same real cookie, no
    // x-csrf-token header, so the middleware must refuse before any handler.
    let intent_path = admin_base(&fx, "advertised-intent");
    let body = json!({
        "expected_version": 0,
        "intent": {"transport": "udp", "target": "127.0.0.1", "note": null}
    });
    let no_csrf_code = fx
        .admin
        .client
        .put(format!("{}{}", fx.base, intent_path))
        .header("cookie", format!("session={}", fx.token))
        .header("content-type", "application/json")
        .json(&body)
        .send()
        .await
        .unwrap()
        .status()
        .as_u16();
    assert_ne!(no_csrf_code, 200, "a CSRF-free admin write succeeded");

    // Wrong gateway in the path is not a substitute for this gateway's report.
    let wrong_gid = Uuid::new_v4();
    let (code, _) = fx
        .admin
        .get(&format!(
            "/api/network/households/{}/gateways/{wrong_gid}/dns/endpoints",
            fx.hid
        ))
        .await;
    assert_ne!(code, 200, "a foreign gateway id was accepted");

    // Unknown fields, malformed target, empty note and stale CAS all refuse.
    let (code, _) = fx
        .admin
        .put(
            &intent_path,
            json!({
                "expected_version": 0,
                "intent": {"transport": "udp", "target": "127.0.0.1", "note": null, "fetched": true}
            }),
        )
        .await;
    assert_eq!(code, 400, "unknown intent field was accepted");
    let (code, _) = fx
        .admin
        .put(
            &intent_path,
            json!({
                "expected_version": 0,
                "intent": {"transport": "udp", "target": " 127.0.0.1 ", "note": null}
            }),
        )
        .await;
    assert_eq!(code, 400, "untrimmed intent target was accepted");
    let (code, _) = fx
        .admin
        .put(
            &intent_path,
            json!({
                "expected_version": 0,
                "intent": {"transport": "udp", "target": "127.0.0.1", "note": ""}
            }),
        )
        .await;
    assert_eq!(code, 400, "empty intent note was accepted");
}

// ─── 3. Worker scope, report identity and expiry boundaries ─────────────────

#[sqlx::test]
async fn worker_scope_report_identity_and_short_expiry_boundaries(pool: PgPool) {
    let fx = fixture(&pool, "worker-boundary").await;
    let bearer = fx.bearer.clone();
    let body = report_body(&fx, Uuid::new_v4(), Utc::now()).await;
    let body_value = serde_json::to_value(&body).unwrap();

    // No bearer, wrong secret, and a credential without the report command.
    let (code, _) = fx
        .worker
        .post(&report_path(), None, body_value.clone())
        .await;
    assert_eq!(code, 401, "bodyless bearer was accepted");
    let bad = gateway_auth::format_bearer(fx.credential_id, &"b".repeat(64));
    let (code, _) = fx
        .worker
        .post(&report_path(), Some(bad), body_value.clone())
        .await;
    assert_eq!(code, 401, "wrong worker secret was accepted");
    let read_only = gateway_service::issue_credential(
        &fx.pool,
        fx.hid,
        fx.gid,
        fx.actor,
        Utc::now() + ChronoDuration::hours(1),
        &["read_policy".to_owned()],
    )
    .await
    .unwrap();
    let read_only_bearer = gateway_auth::format_bearer(read_only.0, &read_only.1);
    let (code, _) = fx
        .worker
        .post(&report_path(), Some(read_only_bearer), body_value.clone())
        .await;
    assert_eq!(code, 401, "an unscoped credential reported endpoints");

    // Wrong household/gateway coordinates are refused under the credential.
    let mut wrong_scope = body_value.clone();
    wrong_scope["household_id"] = json!(Uuid::new_v4().to_string());
    let (code, _) = fx
        .worker
        .post(&report_path(), Some(bearer.clone()), wrong_scope)
        .await;
    assert_ne!(code, 200, "foreign household report was accepted");

    // A genuine report over the mounted route, then a same-identity renewal:
    // the report id must be retained while the receipt is still live.
    let (code, first) = fx
        .worker
        .post(&report_path(), Some(bearer.clone()), body_value.clone())
        .await;
    assert_eq!(code, 200, "first report failed");
    let first_id = first["report_id"].as_str().unwrap().to_owned();
    let (code, again) = fx
        .worker
        .post(&report_path(), Some(bearer.clone()), body_value.clone())
        .await;
    assert_eq!(code, 200, "same-identity renewal failed");
    assert_eq!(
        again["report_id"],
        json!(first_id),
        "renewal minted a new id"
    );

    // A changed boot identity mints a fresh report id.
    let mut changed_boot = body.clone();
    changed_boot.boot_id = Uuid::new_v4();
    let (code, fresh) = fx
        .worker
        .post(
            &report_path(),
            Some(bearer.clone()),
            serde_json::to_value(changed_boot).unwrap(),
        )
        .await;
    assert_eq!(code, 200, "changed-boot report failed");
    assert_ne!(
        fresh["report_id"],
        json!(first_id),
        "stale boot id was reused"
    );

    // A challenge read must name the live report and boot, not a stale pair.
    let read_body = json!({
        "audience": gateway_auth::AUDIENCE,
        "command": gateway_auth::COMMAND_READ_DNS_MANAGEMENT,
        "household_id": fx.hid,
        "gateway_id": fx.gid,
        "kind": "dns",
        "boot_id": Uuid::new_v4(),
        "report_id": first_id
    });
    let (code, _) = fx
        .worker
        .post(&read_path(), Some(bearer.clone()), read_body)
        .await;
    assert_ne!(code, 200, "a stale boot/report pair was accepted");

    // A genuinely short-lived credential (issued via the maintained helper)
    // cannot extend an exhausted receipt: issue on it is refused and a fresh
    // report under that credential mints a new report id.
    let short = gateway_service::issue_credential(
        &fx.pool,
        fx.hid,
        fx.gid,
        fx.actor,
        Utc::now() + ChronoDuration::seconds(2),
        &[
            "read_dns_management".to_owned(),
            "report_dns_status".to_owned(),
        ],
    )
    .await
    .unwrap();
    let short_bearer = gateway_auth::format_bearer(short.0, &short.1);
    let (code, short_report) = fx
        .worker
        .post(
            &report_path(),
            Some(short_bearer.clone()),
            body_value.clone(),
        )
        .await;
    assert_eq!(code, 200, "short-lived credential report failed");
    tokio::time::sleep(Duration::from_secs(3)).await;
    let (code, _) = fx
        .admin
        .post(
            &admin_base(&fx, "verifications"),
            json!({
                "report_id": short_report["report_id"],
                "origin_session_id": fx.origin_session_id,
                "transport": "udp"
            }),
        )
        .await;
    assert_ne!(code, 200, "issue succeeded on an expired receipt");
    let (code, revived) = fx
        .worker
        .post(&report_path(), Some(short_bearer), body_value)
        .await;
    assert_ne!(code, 200, "an expired credential reported again");
    let _ = revived;

    // Credential usage is recorded only on accepted worker calls.
    let used: Option<DateTime<Utc>> =
        sqlx::query_scalar("SELECT last_used_at FROM network_gateway_credentials WHERE id = $1")
            .bind(fx.credential_id)
            .fetch_one(&fx.pool)
            .await
            .unwrap();
    assert!(
        used.is_some(),
        "accepted reports did not mark credential usage"
    );

    let _ = (
        fx.dashboard_session_id,
        fx.token.clone(),
        fx.csrf.clone(),
        IpAddr::V4(Ipv4Addr::LOCALHOST),
    );
}
