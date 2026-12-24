//! Real-HTTP / real-PostgreSQL / real-loopback-TLS tests for saved controllers.
//!
//! These tests own no production endpoint. They mount the real `network::routes()`
//! (which the integrating parent extends with `controller_api::routes()`) behind
//! the real session + CSRF middleware, over a fresh SQLx-migrated database and a
//! real dashboard session store. The "controller" is a private axum server on
//! loopback with an rcgen-generated CA/leaf pair and verified TLS: the operator's
//! public CA is pinned through the maintained adapter's `tls_certs_merge`, never
//! by disabling verification. No live controller, no copied serializer and no
//! mocked auth or storage is involved.
//!
//! Wiring assumed from the integrating agent (not owned by this file):
//!   `#[cfg(test)] mod controller_tests;` in `network/mod.rs`,
//!   `mod controller_service;` and `mod controller_api;` in the same module,
//!   `pub use` of nothing extra, and `controller_api::routes()` merged into
//!   `super::routes()` with these mounted paths:
//!     GET/POST   /api/network/households/{hid}/controllers
//!     PATCH      /api/network/households/{hid}/controllers/{cid}/sites
//!     POST       /api/network/households/{hid}/controllers/{cid}/credential
//!     DELETE     /api/network/households/{hid}/controllers/{cid}
//!     GET        /api/network/households/{hid}/controllers/{cid}/discovery
//!     GET        /api/network/households/{hid}/controllers/{cid}/sites/{site}/networks
//!
//! Every client here is bounded by an explicit timeout, every spawned server and
//! TLS task is aborted on drop, and every on-disk custody directory is private
//! and removed by a guard. No secret value is ever formatted into an assertion
//! message, log line or fixture path.

#![cfg(unix)]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::Request;
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use axum::serve::Listener;
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, KeyUsagePurpose, SanType};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::ServerConfig;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;
use uuid::Uuid;
use vantyr_network_unifi::config::LOCAL_BASE_PATH;
use vantyr_network_unifi::{
    ApiKey, ControllerConfig, Discovery, Error as UniFiError, HttpTransport,
};

use super::controller_custody::{self, ControllerCredentialStore, CredentialScope};
use super::controller_db::{self, ConnectionRow};
use crate::state::{AppState, Settings};

const SITE_A: &str = "11111111-1111-4111-8111-111111111111";
const SITE_B: &str = "22222222-2222-4222-8222-222222222222";
const NETWORK: &str = "33333333-3333-4333-8333-333333333333";
const APP_VERSION: &str = "9.9.9";
const API_KEY: &str = "controller-tests-private-key-material";
const REPLACEMENT_KEY: &str = "controller-tests-replacement-key-material";

// ─── Owned private fixtures ──────────────────────────────────────────────────

/// Private custody root. Created 0700 and removed even when a test panics. No
/// fixed/system path is ever used and no secret is written into its name.
struct PrivateCustody(PathBuf);

impl PrivateCustody {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "vantyr-controller-tests-{}",
            Uuid::new_v4().simple()
        ));
        let mut builder = std::fs::DirBuilder::new();
        builder.mode(0o700).create(&path).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o700
        );
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for PrivateCustody {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Owns the serving task. Aborting on drop is RAII cleanup even on panic, so no
/// listener, TLS accept loop or in-flight request task survives its test.
struct ServerGuard(JoinHandle<()>);

impl Drop for ServerGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

// ─── Real router over injected custody ───────────────────────────────────────

fn app_state_with_custody(
    pool: PgPool,
    store: Option<Arc<ControllerCredentialStore>>,
) -> Arc<AppState> {
    let settings = Settings {
        screen_history_dir: std::env::temp_dir().join(format!(
            "vantyr-controller-tests-blobs-{}",
            Uuid::new_v4().simple()
        )),
        ..Settings::for_tests()
    };
    let mut state = AppState::new(pool, settings, None, crate::notify::NotifyHub::new(vec![]));
    state.controller_credentials = store;
    Arc::new(state)
}

async fn spawn_router(
    pool: PgPool,
    store: Option<Arc<ControllerCredentialStore>>,
) -> (String, ServerGuard) {
    let state = app_state_with_custody(pool, store);
    spawn_router_state(state).await
}

async fn spawn_router_state(state: Arc<AppState>) -> (String, ServerGuard) {
    spawn_router_state_with_https(state, false).await
}
async fn spawn_router_state_with_https(
    state: Arc<AppState>,
    enforce: bool,
) -> (String, ServerGuard) {
    let api = Router::new().merge(super::routes());
    let app = Router::new()
        .nest("/api", api)
        .route_layer(from_fn_with_state(state.clone(), crate::auth::require_auth))
        .layer(axum::middleware::from_fn_with_state(
            enforce,
            crate::http::middleware::require_https,
        ))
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

    fn authed(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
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
        Self::send(self.authed(reqwest::Method::GET, path)).await
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        Self::send(
            self.authed(reqwest::Method::POST, path)
                .header("content-type", "application/json")
                .json(&body),
        )
        .await
    }

    async fn patch(&self, path: &str, body: Value) -> (u16, Value) {
        Self::send(
            self.authed(reqwest::Method::PATCH, path)
                .header("content-type", "application/json")
                .json(&body),
        )
        .await
    }

    async fn delete(&self, path: &str) -> (u16, Value) {
        Self::send(self.authed(reqwest::Method::DELETE, path)).await
    }

    /// Same body/session, but without the CSRF header. The middleware must
    /// reject this before any handler or controller I/O runs.
    async fn post_no_csrf(&self, path: &str, body: Value) -> (u16, Value) {
        Self::send(
            self.client
                .post(format!("{}{}", self.base, path))
                .header("cookie", format!("session={}", self.token))
                .header("content-type", "application/json")
                .json(&body)
                .timeout(Duration::from_secs(20)),
        )
        .await
    }
}

// ─── Loopback verified-TLS controller fixture ───────────────────────────────

type Calls = Arc<Mutex<Vec<(String, String, Option<String>)>>>;

struct TestCert {
    ca_pem: String,
    cert_der: Vec<u8>,
    key_der: Vec<u8>,
}

fn test_cert() -> TestCert {
    let mut ca_params =
        CertificateParams::new(vec!["vantyr controller test ca".to_owned()]).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let ca_key = KeyPair::generate().unwrap();
    let ca_cert = ca_params.self_signed(&ca_key).unwrap();

    let mut leaf_params = CertificateParams::new(vec!["localhost".to_owned()]).unwrap();
    leaf_params
        .subject_alt_names
        .push(SanType::IpAddress(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    let leaf_key = KeyPair::generate().unwrap();
    let issuer = Issuer::from_params(&ca_params, &ca_key);
    let leaf = leaf_params.signed_by(&leaf_key, &issuer).unwrap();

    TestCert {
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
    type Io = tokio_rustls::server::TlsStream<TcpStream>;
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

#[derive(Clone)]
struct FakeControllerOptions {
    session: bool,
    info_status: u16,
    put_status: u16,
    sites: Vec<String>,
}

impl Default for FakeControllerOptions {
    fn default() -> Self {
        Self {
            session: false,
            info_status: 200,
            put_status: 200,
            sites: vec![SITE_A.to_owned()],
        }
    }
}

struct FakeController {
    base: String,
    ca_pem: String,
    calls: Calls,
    sites: Arc<Mutex<Vec<String>>>,
    document: Arc<Mutex<Value>>,
    put_status: Arc<Mutex<u16>>,
    observed_clients: Arc<Mutex<Value>>,
    _server: ServerGuard,
}

fn record(calls: &Calls, request: &Request) {
    let method = request.method().as_str().to_owned();
    let path = request.uri().path().to_owned();
    let key = request
        .headers()
        .get("x-api-key")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    calls.lock().unwrap().push((method, path, key));
}

fn page(data: Value, offset: i64, total: i64) -> Response {
    (
        axum::http::StatusCode::OK,
        axum::Json(json!({
            "count": data.as_array().map(|items| items.len()).unwrap_or(0),
            "data": data,
            "limit": 100,
            "offset": offset,
            "totalCount": total,
        })),
    )
        .into_response()
}

impl FakeController {
    async fn start(options: FakeControllerOptions) -> Self {
        let cert = test_cert();
        let ca_pem = cert.ca_pem.clone();
        let calls: Calls = Arc::new(Mutex::new(Vec::new()));
        let sites = Arc::new(Mutex::new(options.sites.clone()));
        let info_status = Arc::new(Mutex::new(options.info_status));
        let put_status = Arc::new(Mutex::new(options.put_status));
        let document = Arc::new(Mutex::new(json!({
            "id":NETWORK,"name":"Home","management":"GATEWAY","vlanId":20,"enabled":true,"default":false,
            "cellularBackupEnabled":false,"internetAccessEnabled":true,"isolationEnabled":false,"mdnsForwardingEnabled":true,
            "zoneId":"33333333-3333-4333-8333-333333333333",
            "ipv4Configuration":{"autoScaleEnabled":true,"hostIpAddress":"192.168.1.1","prefixLength":24,
                "dhcpConfiguration":{"mode":"SERVER","ipAddressRange":{"start":"192.168.1.100","stop":"192.168.1.200"},
                    "leaseTimeSeconds":86400,"pingConflictDetectionEnabled":false,"domainName":"home.local",
                    "dnsServerIpAddressesOverride":["10.77.0.54"]}}
        })));

        let info_calls = calls.clone();
        let info_status_state = info_status.clone();
        let info = move |request: Request| {
            let calls = info_calls.clone();
            let status = info_status_state.clone();
            async move {
                record(&calls, &request);
                let code = *status.lock().unwrap();
                if code != 200 {
                    return (
                        axum::http::StatusCode::from_u16(code).unwrap(),
                        axum::Json(json!({"error": "denied"})),
                    )
                        .into_response();
                }
                axum::Json(json!({"applicationVersion": APP_VERSION})).into_response()
            }
        };

        let sites_calls = calls.clone();
        let sites_state = sites.clone();
        let sites_handler = move |request: Request| {
            let calls = sites_calls.clone();
            let sites = sites_state.clone();
            async move {
                record(&calls, &request);
                let offset: i64 = request
                    .uri()
                    .query()
                    .and_then(|query| {
                        query
                            .split('&')
                            .find(|pair| pair.starts_with("offset="))
                            .and_then(|pair| pair[7..].parse().ok())
                    })
                    .unwrap_or(0);
                let all = sites.lock().unwrap().clone();
                if offset == 0 {
                    let data: Vec<Value> = all
                        .iter()
                        .map(|id| {
                            json!({
                                "id": id,
                                "internalReference": "default",
                                "name": id,
                            })
                        })
                        .collect();
                    page(Value::Array(data), 0, all.len() as i64)
                } else {
                    page(json!([]), offset, all.len() as i64)
                }
            }
        };

        let networks_calls = calls.clone();
        let networks_handler = move |request: Request| {
            let calls = networks_calls.clone();
            async move {
                record(&calls, &request);
                page(
                    json!([{
                        "id": NETWORK,
                        "name": "Home",
                        "management": "GATEWAY",
                        "vlanId": 20,
                        "enabled": true,
                        "default": false,
                    }]),
                    0,
                    1,
                )
            }
        };

        let put_calls = calls.clone();
        let put_status_state = put_status.clone();
        let put_document = document.clone();
        let put_handler = move |request: Request| {
            let calls = put_calls.clone();
            let status = put_status_state.clone();
            let document = put_document.clone();
            async move {
                record(&calls, &request);
                let code = *status.lock().unwrap();
                if code == 200 {
                    let bytes = axum::body::to_bytes(request.into_body(), 256 * 1024)
                        .await
                        .unwrap();
                    let mut body: Value = serde_json::from_slice(&bytes).unwrap();
                    body["id"] = json!(NETWORK);
                    body["default"] = json!(false);
                    *document.lock().unwrap() = body;
                }
                (
                    axum::http::StatusCode::from_u16(code).unwrap(),
                    axum::Json(if code == 200 {
                        document.lock().unwrap().clone()
                    } else {
                        json!({"error":"fixture failure"})
                    }),
                )
                    .into_response()
            }
        };

        let detail_calls = calls.clone();
        let detail_document = document.clone();
        let detail = move |request: Request| {
            let calls = detail_calls.clone();
            let document = detail_document.clone();
            async move {
                record(&calls, &request);
                axum::Json(document.lock().unwrap().clone())
            }
        };
        let client_calls = calls.clone();
        let observed_clients = Arc::new(Mutex::new(
            json!([{"id":"phone","name":"Test phone","type":"WIRELESS","ipAddress":"192.0.2.20","macAddress":"aa:bb:cc:dd:ee:ff"}]),
        ));
        let client_rows = observed_clients.clone();
        let clients = move |request: Request| {
            let calls = client_calls.clone();
            let rows = client_rows.clone();
            async move {
                record(&calls, &request);
                let rows = rows.lock().unwrap().clone();
                let count = rows.as_array().unwrap().len();
                page(rows, 0, count as i64)
            }
        };

        if options.session {
            *document.lock().unwrap() = json!({"_id":NETWORK,"name":"Home","enabled":true,"purpose":"corporate","dhcpd_enabled":true,"ipv6_interface_type":"none","dhcpd_dns_enabled":false,"unrelated_setting":"preserve"});
        }
        let fallback_calls = calls.clone();
        let session_document = document.clone();
        let session = options.session;
        let fallback = move |request: Request| {
            let calls = fallback_calls.clone();
            let document = session_document.clone();
            async move {
                record(&calls, &request);
                if !session {
                    return axum::http::StatusCode::NOT_FOUND.into_response();
                }
                let path = request.uri().path().to_owned();
                if path == "/api/auth/login" {
                    let bytes = axum::body::to_bytes(request.into_body(), 4096)
                        .await
                        .unwrap();
                    let body: Value = serde_json::from_slice(&bytes).unwrap();
                    assert_eq!(body["username"], "fixture-parent");
                    assert_eq!(body["password"], "fixture-session-password");
                    return (
                        [
                            ("set-cookie", "TOKEN=fixture; Secure; HttpOnly; Path=/"),
                            ("x-csrf-token", "fixture-session-csrf"),
                        ],
                        axum::Json(json!({"ok":true})),
                    )
                        .into_response();
                }
                assert_eq!(request.headers().get("cookie").unwrap(), "TOKEN=fixture");
                assert!(!request.headers().contains_key("x-api-key"));
                if path == "/api/auth/logout" {
                    return axum::Json(json!({"ok":true})).into_response();
                }
                if path == format!("/proxy/network/api/s/{SITE_A}/stat/sysinfo") {
                    return axum::Json(
                        json!({"meta":{"rc":"ok"},"data":[{"version":APP_VERSION}]}),
                    )
                    .into_response();
                }
                if path == "/proxy/network/status" {
                    return axum::Json(
                        json!({"meta":{"rc":"ok","server_version":APP_VERSION},"data":[]}),
                    )
                    .into_response();
                }
                if path == "/proxy/network/api/self/sites" {
                    return axum::Json(json!({"meta":{"rc":"ok"},"data":[{"name":SITE_A,"desc":"Home","_id":"fixture-site"}]})).into_response();
                }
                if path == format!("/proxy/network/api/s/{SITE_A}/rest/networkconf") {
                    return axum::Json(
                        json!({"meta":{"rc":"ok"},"data":[document.lock().unwrap().clone()]}),
                    )
                    .into_response();
                }
                if path == format!("/proxy/network/api/s/{SITE_A}/rest/wlanconf") {
                    return axum::Json(json!({"meta":{"rc":"ok"},"data":[{
                        "_id":"fixture-wifi","name":"Family Wi-Fi","enabled":true,
                        "networkconf_id":NETWORK
                    }]}))
                    .into_response();
                }
                if path == format!("/proxy/network/api/s/{SITE_A}/rest/networkconf/{NETWORK}")
                    && request.method() == axum::http::Method::PUT
                {
                    assert_eq!(
                        request.headers().get("x-csrf-token").unwrap(),
                        "fixture-session-csrf"
                    );
                    let bytes = axum::body::to_bytes(request.into_body(), 65536)
                        .await
                        .unwrap();
                    let body: Value = serde_json::from_slice(&bytes).unwrap();
                    assert_eq!(body["unrelated_setting"], "preserve");
                    *document.lock().unwrap() = body;
                    return axum::Json(json!({"meta":{"rc":"ok"},"data":[]})).into_response();
                }
                axum::http::StatusCode::NOT_FOUND.into_response()
            }
        };

        let router = Router::new()
            .route("/proxy/network/integration/v1/info", get(info))
            .route("/proxy/network/integration/v1/sites", get(sites_handler))
            .route(
                "/proxy/network/integration/v1/sites/{site}/networks",
                get(networks_handler),
            )
            .route(
                "/proxy/network/integration/v1/sites/{site}/networks/{network}",
                put(put_handler).get(detail),
            )
            .route(
                "/proxy/network/integration/v1/sites/{site}/clients",
                get(clients),
            )
            .fallback(fallback);

        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let server_config = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS12, &rustls::version::TLS13])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(cert.cert_der)],
                PrivateKeyDer::try_from(cert.key_der).unwrap(),
            )
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let tls = TlsListener {
            inner: listener,
            acceptor: TlsAcceptor::from(Arc::new(server_config)),
        };
        let handle = tokio::spawn(async move {
            let _ = axum::serve(tls, router).await;
        });

        Self {
            base: format!("https://localhost:{}{}", port, LOCAL_BASE_PATH),
            ca_pem,
            calls,
            sites,
            document,
            put_status,
            observed_clients,
            _server: ServerGuard(handle),
        }
    }

    fn calls(&self) -> Vec<(String, String, Option<String>)> {
        self.calls.lock().unwrap().clone()
    }

    fn count(&self, method: &str, path_contains: &str) -> usize {
        self.calls()
            .iter()
            .filter(|(m, path, _)| m == method && path.contains(path_contains))
            .count()
    }

    fn set_sites(&self, sites: Vec<String>) {
        *self.sites.lock().unwrap() = sites;
    }
}

// ─── Route / body helpers ────────────────────────────────────────────────────

fn controllers_path(hid: Uuid) -> String {
    format!("/api/network/households/{hid}/controllers")
}

fn controller_path(hid: Uuid, cid: Uuid) -> String {
    format!("{}/{}", controllers_path(hid), cid)
}

fn sites_path(hid: Uuid, cid: Uuid) -> String {
    format!("{}/sites", controller_path(hid, cid))
}

fn credential_path(hid: Uuid, cid: Uuid) -> String {
    format!("{}/credential", controller_path(hid, cid))
}

fn discovery_path(hid: Uuid, cid: Uuid) -> String {
    format!("{}/discovery", controller_path(hid, cid))
}

fn networks_path(hid: Uuid, cid: Uuid, site: &str) -> String {
    format!("{}/sites/{}/networks", controller_path(hid, cid), site)
}

fn create_body(
    base: &str,
    key: &str,
    sites: &[&str],
    ca: Option<&str>,
    allow_hostname: bool,
) -> Value {
    json!({
        "label": "Local controller",
        "base_url": base,
        "api_key": key,
        "site_allowlist": sites,
        "trusted_ca_pem": ca,
        "allow_hostname": allow_hostname,
    })
}

// ─── Database / session helpers ──────────────────────────────────────────────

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
    let token = format!("controller-tok-{}-{}", label, Uuid::new_v4());
    let csrf = format!("controller-csrf-{label}");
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

async fn grant(http: &Http, hid: Uuid, user_id: Uuid, name: &str) {
    let (status, body) = http
        .post(
            &format!("/api/network/households/{hid}/grants"),
            json!({"user_id": user_id, "grant": name}),
        )
        .await;
    assert_eq!(status, 200, "grant rejected: {body}");
}

async fn insert_household(pool: &PgPool) -> Uuid {
    sqlx::query_scalar::<_, Uuid>("INSERT INTO network_households (name) VALUES ($1) RETURNING id")
        .bind(format!("controller-{}", Uuid::new_v4().simple()))
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn insert_admin_with_grant(pool: &PgPool, hid: Uuid) -> Uuid {
    let uid = insert_user(
        pool,
        &format!("controller-admin-{}", Uuid::new_v4().simple()),
        "admin",
    )
    .await;
    sqlx::query(
        "INSERT INTO network_grants (household_id, user_id, grant_name, granted_by) VALUES ($1, $2, 'network_admin', NULL)",
    )
    .bind(hid)
    .bind(uid)
    .execute(pool)
    .await
    .unwrap();
    uid
}

async fn connection_row(pool: &PgPool, hid: Uuid, cid: Uuid) -> Option<ConnectionRow> {
    let mut conn = pool.acquire().await.unwrap();
    controller_db::find_connection(&mut conn, hid, cid)
        .await
        .unwrap()
}

async fn connection_count(pool: &PgPool, hid: Uuid) -> i64 {
    sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM network_controller_connections WHERE household_id = $1",
    )
    .bind(hid)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn insert_plan(pool: &PgPool, hid: Uuid, cid: Uuid, revision: i64) -> Uuid {
    sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO network_controller_plans (household_id, connection_id, connection_revision, body, fingerprint, expires_at)
         VALUES ($1, $2, $3, '{\"version\":1}'::jsonb, $4, NOW() + interval '1 hour') RETURNING id",
    )
    .bind(hid)
    .bind(cid)
    .bind(revision)
    .bind("a".repeat(64))
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn insert_operation(pool: &PgPool, hid: Uuid, cid: Uuid, plan: Uuid, state: &str) -> Uuid {
    sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO network_controller_operations (household_id, connection_id, plan_id, kind, request_id, request_sha256, state, lease_expires_at)
         VALUES ($1, $2, $3, 'apply', $4, $5, $6, NOW() + interval '1 hour') RETURNING id",
    )
    .bind(hid)
    .bind(cid)
    .bind(plan)
    .bind(Uuid::new_v4())
    .bind("b".repeat(64))
    .bind(state)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn operation_exists(pool: &PgPool, hid: Uuid, operation: Uuid) -> bool {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM network_controller_operations WHERE household_id = $1 AND id = $2)",
    )
    .bind(hid)
    .bind(operation)
    .fetch_one(pool)
    .await
    .unwrap()
}

fn scope_of(row: &ConnectionRow) -> CredentialScope {
    CredentialScope {
        household_id: row.household_id,
        connection_id: row.id,
        credential_version: u64::try_from(row.credential_version).unwrap(),
    }
}

// ─── Tests ───────────────────────────────────────────────────────────────────

#[sqlx::test]
async fn session_grants_csrf_household_and_custody_are_enforced(pool: PgPool) {
    let (base, _server) = spawn_router(pool.clone(), None).await;
    let admin = insert_user(&pool, "admin", "admin").await;
    let (token, csrf) = session_for(&pool, admin, "admin").await;
    let http = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&http, "Home").await;

    // A current session plus an explicit household admin grant can list.
    let (status, body) = http.get(&controllers_path(hid)).await;
    assert_eq!(status, 200, "admin list failed: {body}");
    assert!(
        body["connections"].as_array().is_some(),
        "list must carry a bounded connections array"
    );

    // A parent can review the public certificate without a credential store;
    // the TLS review stops before any controller HTTP request.
    let console = FakeController::start(FakeControllerOptions::default()).await;
    let (status, review) = http
        .post(
            &format!("{}/certificate", controllers_path(hid)),
            json!({"base_url":console.base}),
        )
        .await;
    assert_eq!(status, 200, "{review}");
    assert_eq!(review["sha256"].as_str().unwrap().len(), 64);
    assert_eq!(review["requires_approval"], true);
    assert!(console.calls().is_empty());

    // No session at all is refused before any household data is read.
    let anonymous = http
        .client
        .get(format!("{base}{}", controllers_path(hid)))
        .send()
        .await
        .unwrap();
    assert_eq!(anonymous.status().as_u16(), 401);

    // A valid session without the CSRF header cannot create a connection.
    let (status, _) = http
        .post_no_csrf(
            &controllers_path(hid),
            create_body(
                "https://127.0.0.1:1/proxy/network/integration",
                API_KEY,
                &[],
                None,
                false,
            ),
        )
        .await;
    assert_eq!(status, 403, "missing CSRF must be denied");
    assert_eq!(connection_count(&pool, hid).await, 0);

    assert_eq!(
        http.post_no_csrf(
            &format!("{}/certificate", controllers_path(hid)),
            json!({"base_url":"https://127.0.0.1:1"})
        )
        .await
        .0,
        403
    );

    // Past those checks, a server without credential custody refuses: custody is
    // checked before validation and TLS, so nothing is contacted or stored.
    let (status, body) = http
        .post(
            &controllers_path(hid),
            create_body(
                "https://127.0.0.1:1/proxy/network/integration",
                API_KEY,
                &[],
                None,
                false,
            ),
        )
        .await;
    assert_eq!(status, 503, "no custody must disable mutations: {body}");
    assert_eq!(body["code"], json!("controller_custody_unavailable"));
    assert!(!body.to_string().contains(API_KEY));
    assert_eq!(connection_count(&pool, hid).await, 0);

    // A network_events-only grant is not an admin grant for either read or write.
    let events_user = insert_user(&pool, "events", "viewer").await;
    grant(&http, hid, events_user, "network_events").await;
    let (et, ec) = session_for(&pool, events_user, "events").await;
    let events_http = Http::new(&base, et, ec);
    assert_eq!(events_http.get(&controllers_path(hid)).await.0, 403);
    assert_eq!(
        events_http
            .post(
                &format!("{}/certificate", controllers_path(hid)),
                json!({"base_url":"https://127.0.0.1:1"})
            )
            .await
            .0,
        403
    );
    assert_eq!(
        events_http
            .post(
                &controllers_path(hid),
                create_body(
                    "https://127.0.0.1:1/proxy/network/integration",
                    API_KEY,
                    &[],
                    None,
                    false,
                ),
            )
            .await
            .0,
        403
    );
    assert_eq!(connection_count(&pool, hid).await, 0);

    // Another household cannot be probed with the valid admin session.
    assert_eq!(
        http.get(&controllers_path(Uuid::new_v4())).await.0,
        403,
        "cross-household access must be denied"
    );
    assert_eq!(connection_count(&pool, hid).await, 0);
}

#[sqlx::test]
async fn local_tls_connect_persists_encrypted_credential_only(pool: PgPool) {
    let fake = FakeController::start(FakeControllerOptions::default()).await;
    let custody = PrivateCustody::new();
    let store = Arc::new(ControllerCredentialStore::open_managed(custody.path(), &[]).unwrap());
    let (base, _server) = spawn_router(pool.clone(), Some(store.clone())).await;
    let admin = insert_user(&pool, "admin", "admin").await;
    let (token, csrf) = session_for(&pool, admin, "admin").await;
    let http = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&http, "Home").await;

    let (status, out) = http
        .post(
            &controllers_path(hid),
            create_body(&fake.base, API_KEY, &[SITE_A], Some(&fake.ca_pem), true),
        )
        .await;
    assert_eq!(status, 200, "real TLS connect failed: {out}");

    // No API key, ciphertext, private key or custody path may reach the client.
    let rendered = out.to_string();
    assert!(!rendered.contains(API_KEY), "API key leaked in response");
    for marker in [
        "credential_ciphertext",
        "private_key",
        "privateKey",
        "key_path",
        "controller-credential.key",
    ] {
        assert!(!rendered.contains(marker), "secret-shaped field leaked");
    }
    assert_eq!(out["application_version"], json!(APP_VERSION));
    assert_eq!(out["sites"].as_array().unwrap().len(), 1);

    let cid = Uuid::parse_str(out["connection"]["id"].as_str().unwrap()).unwrap();
    let row = connection_row(&pool, hid, cid).await.unwrap();
    assert_eq!(row.credential_key_id, store.key_id());
    assert_eq!(row.credential_version, 1);
    assert_eq!(row.revision, 1);
    assert!(row.trusted_ca_pem.is_some());
    assert_eq!(
        row.last_check_code.as_deref(),
        Some("controller_discovery_succeeded")
    );
    assert!(
        !row.credential_ciphertext
            .windows(API_KEY.len())
            .any(|window| window == API_KEY.as_bytes()),
        "plaintext key was persisted"
    );
    let opened = store
        .unseal(scope_of(&row), &row.credential_ciphertext)
        .unwrap();
    assert_eq!(opened.expose(), API_KEY.as_bytes());

    // The discovery read uses the same stored credential and stays secret-free.
    let (status, discovered) = http.get(&discovery_path(hid, cid)).await;
    assert_eq!(status, 200, "discovery read failed: {discovered}");
    assert!(!discovered.to_string().contains(API_KEY));
    assert!(
        fake.calls()
            .iter()
            .all(|(_, _, key)| key.as_deref() == Some(API_KEY)),
        "discovery must also use the stored credential"
    );

    // The adapter really talked HTTPS to the fixture with the sealed key.
    assert!(fake.count("GET", "/v1/info") >= 1);
    assert!(fake.count("GET", "/v1/sites") >= 1);
    assert!(
        fake.calls()
            .iter()
            .all(|(_, _, key)| key.as_deref() == Some(API_KEY)),
        "stored credential must be used for controller I/O"
    );
    assert_eq!(fake.count("PUT", ""), 0, "connect must not write");
}

#[sqlx::test]
async fn failed_connects_store_nothing(pool: PgPool) {
    let trusted = FakeController::start(FakeControllerOptions::default()).await;
    let denying = FakeController::start(FakeControllerOptions {
        info_status: 401,
        ..FakeControllerOptions::default()
    })
    .await;
    let custody = PrivateCustody::new();
    let store = Arc::new(ControllerCredentialStore::open_managed(custody.path(), &[]).unwrap());
    let (base, _server) = spawn_router(pool.clone(), Some(store)).await;
    let admin = insert_user(&pool, "admin", "admin").await;
    let (token, csrf) = session_for(&pool, admin, "admin").await;
    let http = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&http, "Home").await;

    for (fake, ca, code) in [
        // No pinned CA: the self-signed fixture must fail verification.
        (&trusted, None, "controller_unavailable"),
        (
            &denying,
            Some(denying.ca_pem.as_str()),
            "controller_auth_denied",
        ),
    ] {
        let (status, body) = http
            .post(
                &controllers_path(hid),
                create_body(&fake.base, API_KEY, &[SITE_A], ca, true),
            )
            .await;
        assert_eq!(status, 503, "{code}: {body}");
        assert_eq!(body["code"], json!(code));
        assert!(!body.to_string().contains(API_KEY));
        assert_eq!(connection_count(&pool, hid).await, 0);
    }
}

#[sqlx::test]
async fn site_selection_denies_unselected_sites_and_fences_revision_and_origin(pool: PgPool) {
    let fake = FakeController::start(FakeControllerOptions::default()).await;
    let custody = PrivateCustody::new();
    let store = Arc::new(ControllerCredentialStore::open_managed(custody.path(), &[]).unwrap());
    let (base, _server) = spawn_router(pool.clone(), Some(store.clone())).await;
    let admin = insert_user(&pool, "admin", "admin").await;
    let (token, csrf) = session_for(&pool, admin, "admin").await;
    let http = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&http, "Home").await;

    let (status, out) = http
        .post(
            &controllers_path(hid),
            create_body(&fake.base, API_KEY, &[], Some(&fake.ca_pem), true),
        )
        .await;
    assert_eq!(status, 200, "connect failed: {out}");
    let cid = Uuid::parse_str(out["connection"]["id"].as_str().unwrap()).unwrap();
    let row = connection_row(&pool, hid, cid).await.unwrap();
    assert!(row.site_allowlist.as_array().unwrap().is_empty());

    // The read route must deny an unselected site without asking the controller
    // for its networks and without any write.
    let (status, body) = http.get(&networks_path(hid, cid, SITE_A)).await;
    assert!(
        [400, 403, 503].contains(&status),
        "unselected networks must be denied: {body}"
    );
    assert_eq!(fake.count("GET", "/v1/sites/"), 0);
    assert_eq!(fake.count("PUT", ""), 0);

    // The same fence holds in the adapter itself, built from the stored row and
    // the stored credential generation, with no I/O at all.
    let unsealed = store
        .unseal(scope_of(&row), &row.credential_ciphertext)
        .unwrap();
    let key = std::str::from_utf8(unsealed.expose()).unwrap();
    let config =
        ControllerConfig::for_discovery(&row.base_url, ApiKey::new(key), row.allow_hostname)
            .unwrap();
    let config = match row.trusted_ca_pem.as_deref() {
        Some(pem) => config.with_trusted_ca_pem(pem),
        None => config,
    };
    assert!(!config.is_site_allowed(SITE_A));
    let transport = HttpTransport::new(&config).unwrap();
    let before = fake.count("GET", "/v1/sites");
    assert!(matches!(
        Discovery::new(&config, &transport)
            .list_networks(SITE_A)
            .await,
        Err(UniFiError::SiteNotAllowed(_))
    ));
    assert_eq!(
        fake.count("GET", "/v1/sites"),
        before,
        "no IO for denied site"
    );
    assert_eq!(fake.count("PUT", ""), 0);

    // Select a discovered site under revision 1 using the stored credential.
    let (status, out) = http
        .patch(
            &sites_path(hid, cid),
            json!({"expected_revision": 1, "site_ids": [SITE_A]}),
        )
        .await;
    assert_eq!(status, 200, "site selection failed: {out}");
    let row = connection_row(&pool, hid, cid).await.unwrap();
    assert_eq!(row.revision, 2);
    assert_eq!(row.site_allowlist, json!([SITE_A]));
    assert!(
        fake.calls()
            .iter()
            .any(|(_, _, key)| key.as_deref() == Some(API_KEY)),
        "discovery must use the stored credential"
    );
    assert_eq!(fake.count("PUT", ""), 0);

    // A stale revision is refused before any controller I/O.
    let sites_before = fake.count("GET", "/v1/sites");
    let (status, _) = http
        .patch(
            &sites_path(hid, cid),
            json!({"expected_revision": 1, "site_ids": [SITE_A]}),
        )
        .await;
    assert_eq!(status, 409, "stale selection must conflict");
    assert_eq!(fake.count("GET", "/v1/sites"), sites_before);

    // A site that the same origin no longer reports is refused; no network read
    // or controller write for the foreign site occurs.
    fake.set_sites(vec![SITE_B.to_owned()]);
    let networks_before = fake.count("GET", "/v1/sites/");
    let (status, body) = http
        .patch(
            &sites_path(hid, cid),
            json!({"expected_revision": 2, "site_ids": [SITE_A]}),
        )
        .await;
    assert!(
        [400, 403].contains(&status),
        "foreign site must be denied: {body}"
    );
    assert_eq!(fake.count("GET", "/v1/sites/"), networks_before);
    assert_eq!(fake.count("PUT", ""), 0);

    // Clearing the selection needs no controller I/O and invalidates revision 2.
    let sites_before = fake.count("GET", "/v1/sites");
    let (status, out) = http
        .patch(
            &sites_path(hid, cid),
            json!({"expected_revision": 2, "site_ids": []}),
        )
        .await;
    assert_eq!(status, 200, "clearing selection failed: {out}");
    let row = connection_row(&pool, hid, cid).await.unwrap();
    assert_eq!(row.revision, 3);
    assert!(row.site_allowlist.as_array().unwrap().is_empty());
    assert_eq!(fake.count("GET", "/v1/sites"), sites_before);
    let (status, _) = http
        .patch(
            &sites_path(hid, cid),
            json!({"expected_revision": 2, "site_ids": [SITE_B]}),
        )
        .await;
    assert_eq!(status, 409, "cleared revision must be stale");
}

#[sqlx::test]
async fn credential_replacement_cas_reseals_and_leaves_prior_plan_revision_unchanged(pool: PgPool) {
    let fake = FakeController::start(FakeControllerOptions::default()).await;
    let custody = PrivateCustody::new();
    let store = Arc::new(ControllerCredentialStore::open_managed(custody.path(), &[]).unwrap());
    let (base, _server) = spawn_router(pool.clone(), Some(store.clone())).await;
    let admin = insert_user(&pool, "admin", "admin").await;
    let (token, csrf) = session_for(&pool, admin, "admin").await;
    let http = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&http, "Home").await;

    let (status, out) = http
        .post(
            &controllers_path(hid),
            create_body(&fake.base, API_KEY, &[], Some(&fake.ca_pem), true),
        )
        .await;
    assert_eq!(status, 200, "connect failed: {out}");
    let cid = Uuid::parse_str(out["connection"]["id"].as_str().unwrap()).unwrap();
    let prior_plan = insert_plan(&pool, hid, cid, 1).await;

    // A stale CAS must leave both versions and the ciphertext untouched.
    let before = connection_row(&pool, hid, cid).await.unwrap();
    let (status, _) = http
        .post(
            &credential_path(hid, cid),
            json!({"expected_revision": 2, "api_key": REPLACEMENT_KEY}),
        )
        .await;
    assert_eq!(status, 409, "stale credential CAS must conflict");
    let unchanged = connection_row(&pool, hid, cid).await.unwrap();
    assert_eq!(unchanged.credential_version, before.credential_version);
    assert_eq!(unchanged.revision, before.revision);
    assert_eq!(
        unchanged.credential_ciphertext,
        before.credential_ciphertext
    );

    let (status, out) = http
        .post(
            &credential_path(hid, cid),
            json!({"expected_revision": 1, "api_key": REPLACEMENT_KEY}),
        )
        .await;
    assert_eq!(status, 200, "credential replacement failed: {out}");
    assert_eq!(out["credential_verified"], json!(false));
    assert!(!out.to_string().contains(REPLACEMENT_KEY));
    let row = connection_row(&pool, hid, cid).await.unwrap();
    assert_eq!(row.credential_version, 2);
    assert_eq!(row.revision, 2);
    assert_ne!(row.credential_ciphertext, before.credential_ciphertext);

    // The new ciphertext is bound to the new credential generation and to this
    // household/connection; the prior scope can no longer open it.
    let opened = store
        .unseal(scope_of(&row), &row.credential_ciphertext)
        .unwrap();
    assert_eq!(opened.expose(), REPLACEMENT_KEY.as_bytes());
    assert!(store
        .unseal(
            CredentialScope {
                credential_version: 1,
                ..scope_of(&row)
            },
            &row.credential_ciphertext,
        )
        .is_err());
    assert!(store
        .unseal(
            CredentialScope {
                connection_id: Uuid::new_v4(),
                ..scope_of(&row)
            },
            &row.credential_ciphertext,
        )
        .is_err());

    // This proves the stored revision differs after CAS, not rejection by an
    // execution consumer: plan/apply/recovery endpoints are not wired yet.
    let mut conn = pool.acquire().await.unwrap();
    let plan = controller_db::find_plan(&mut conn, hid, cid, prior_plan)
        .await
        .unwrap()
        .unwrap();
    drop(conn);
    assert_eq!(plan.connection_revision, 1);
    assert_ne!(plan.connection_revision, row.revision);
    let (status, _) = http
        .patch(
            &sites_path(hid, cid),
            json!({"expected_revision": 1, "site_ids": [SITE_A]}),
        )
        .await;
    assert_eq!(
        status, 409,
        "site selection rejects the old connection revision"
    );
}

#[sqlx::test]
async fn remove_connection_preserves_audit_and_never_writes_to_controller(pool: PgPool) {
    let fake = FakeController::start(FakeControllerOptions::default()).await;
    let custody = PrivateCustody::new();
    let store = Arc::new(ControllerCredentialStore::open_managed(custody.path(), &[]).unwrap());
    let (base, _server) = spawn_router(pool.clone(), Some(store)).await;
    let admin = insert_user(&pool, "admin", "admin").await;
    let (token, csrf) = session_for(&pool, admin, "admin").await;
    let http = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&http, "Home").await;

    let (status, out) = http
        .post(
            &controllers_path(hid),
            create_body(&fake.base, API_KEY, &[], Some(&fake.ca_pem), true),
        )
        .await;
    assert_eq!(status, 200, "connect failed: {out}");
    let cid = Uuid::parse_str(out["connection"]["id"].as_str().unwrap()).unwrap();
    let plan = insert_plan(&pool, hid, cid, 1).await;
    let running = insert_operation(&pool, hid, cid, plan, "running").await;

    // A live lease holds the connection: delete is refused, no controller write.
    let (status, _) = http.delete(&controller_path(hid, cid)).await;
    assert_eq!(status, 409, "running operation must block removal");
    assert!(connection_row(&pool, hid, cid).await.is_some());
    assert_eq!(fake.count("PUT", ""), 0);

    // Once terminal, removal deletes only the connection and its plans; the
    // historical operation row keeps its own id and plan reference.
    sqlx::query(
        "UPDATE network_controller_operations SET state = 'applied_verified', finished_at = NOW() WHERE id = $1",
    )
    .bind(running)
    .execute(&pool)
    .await
    .unwrap();
    let (status, _) = http.delete(&controller_path(hid, cid)).await;
    assert!([200, 204].contains(&status), "removal failed");
    assert!(connection_row(&pool, hid, cid).await.is_none());
    assert!(
        operation_exists(&pool, hid, running).await,
        "audit row must survive removal"
    );
    let mut conn = pool.acquire().await.unwrap();
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM network_controller_plans WHERE household_id = $1 AND connection_id = $2",
    )
    .bind(hid)
    .bind(cid)
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    drop(conn);
    assert_eq!(count, 0, "plans cascade with the connection");
    assert_eq!(fake.count("PUT", ""), 0, "removal is DB-only");
}

#[sqlx::test]
async fn startup_reload_decrypts_existing_row_and_deleted_key_never_regenerates(pool: PgPool) {
    let custody = PrivateCustody::new();
    let store = ControllerCredentialStore::open_managed(custody.path(), &[]).unwrap();
    let key_id = store.key_id();
    let hid = insert_household(&pool).await;
    let uid = insert_admin_with_grant(&pool, hid).await;
    let cid = Uuid::new_v4();
    let scope = CredentialScope {
        household_id: hid,
        connection_id: cid,
        credential_version: 1,
    };
    let secret = b"startup-reload-scope-bound-secret";
    let encrypted = store.seal(scope, secret).unwrap();
    {
        let mut conn = pool.acquire().await.unwrap();
        controller_db::create_connection(
            &mut conn,
            controller_db::ConnectionCreate {
                id: cid,
                household_id: hid,
                label: "Reload",
                base_url: "https://127.0.0.1:1/proxy/network/integration",
                site_allowlist: &json!([]),
                trusted_ca_pem: None,
                credential_ciphertext: &encrypted,
                credential_key_id: key_id,
                created_by: Some(uid),
                allow_hostname: false,
                auth_kind: "api_key",
                connect_ip: None,
            },
        )
        .await
        .unwrap();
    }

    // Startup reads only the distinct non-secret key ids from stored rows.
    let required = controller_db::required_key_ids(&pool).await.unwrap();
    assert_eq!(required, vec![key_id]);

    let (reloaded, error) = controller_custody::initialize(Some(custody.path()), None, &required);
    assert!(error.is_none());
    let reloaded = reloaded.unwrap();
    assert_eq!(reloaded.key_id(), key_id);
    let row = connection_row(&pool, hid, cid).await.unwrap();
    let opened = reloaded
        .unseal(scope_of(&row), &row.credential_ciphertext)
        .unwrap();
    assert_eq!(opened.expose(), secret);
    drop(reloaded);

    // Losing the key with an encrypted row present is recovery-required. No new
    // key or marker is silently generated, and mutations stay unavailable.
    let key_file = custody.path().join("controller-credential.key");
    assert!(key_file.exists());
    std::fs::remove_file(&key_file).unwrap();
    let (none, code) = controller_custody::initialize(Some(custody.path()), None, &required);
    assert!(none.is_none());
    assert_eq!(code, Some("controller_custody_key_missing"));
    assert!(!key_file.exists());
    assert_eq!(
        std::fs::read_dir(custody.path())
            .unwrap()
            .filter(|entry| entry
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains("key"))
            .count(),
        0,
        "no replacement key may be published"
    );
}

/// One complete parent-reviewed change over real HTTP/TLS, maintained DNS on
/// both transports and the real durable schema. The DNS fixture uses a high
/// loopback port; the production endpoint is fixed to the operator's LAN53.
#[sqlx::test]
async fn parent_preview_apply_recovery_and_rollback_use_saved_state(pool: PgPool) {
    let fake = FakeController::start(FakeControllerOptions::default()).await;
    let custody = PrivateCustody::new();
    let store = Arc::new(ControllerCredentialStore::open_managed(custody.path(), &[]).unwrap());
    let dns=vantyr_network_dns::DnsServer::start(vantyr_network_dns::Config::parse(json!({
        "household_id":Uuid::new_v4(),"policy_revision":1,"bind":{"address":"127.0.0.1","port":0},
        "local_zones":{"example.org.":[{"type":"a","name":"example.org.","ttl":30,"addr":"192.0.2.10"}]},
        "profiles":{"restricted":[{"effect":"allow","match":{"type":"exact","value":"example.org"},"reason":"owned fixture"}]},
        "default_device_profile":"restricted","devices":[]
    }).to_string().as_bytes()).unwrap()).await.unwrap();
    let local = PrivateCustody::new();
    let config = local.path().join("existing.json");
    std::fs::write(&config, b"{}").unwrap();
    let gid = Uuid::new_v4();
    let installation = super::local_appliance::LocalAppliance::open(
        local.path().join("state"),
        local.path(),
        Some("127.0.0.1".parse().unwrap()),
        Some(super::local_appliance::ExistingDns {
            gateway_id: gid,
            credential_id: Uuid::new_v4(),
            config_file: config,
        }),
    )
    .unwrap()
    .with_planning_test_port(dns.bind_addr().port());
    let mut state = app_state_with_custody(pool.clone(), Some(store.clone()));
    Arc::get_mut(&mut state).unwrap().local_appliance = Some(Arc::new(installation));
    let (base, _server) = spawn_router_state(state).await;
    let admin = insert_user(&pool, "admin", "admin").await;
    let (token, csrf) = session_for(&pool, admin, "admin").await;
    let http = Http::new(&base, token.clone(), csrf.clone());
    let hid = bootstrap_as(&http, "Home").await;
    sqlx::query("INSERT INTO network_gateways (id,household_id,kind,label) VALUES ($1,$2,'dns','Owned test DNS')").bind(gid).bind(hid).execute(&pool).await.unwrap();
    let (status, connected) = http
        .post(
            &controllers_path(hid),
            create_body(&fake.base, API_KEY, &[SITE_A], Some(&fake.ca_pem), true),
        )
        .await;
    assert_eq!(status, 200, "{connected}");
    let cid = Uuid::parse_str(connected["connection"]["id"].as_str().unwrap()).unwrap();
    let path = controller_path(hid, cid);
    let (status, clients) = http.get(&format!("{path}/sites/{SITE_A}/clients")).await;
    assert_eq!(status, 200, "{clients}");
    assert_eq!(clients["clients"][0]["label"], "Test phone");
    assert_eq!(clients["clients"][0]["canonical_key"], "aabbccddeeff");
    assert!(clients["clients"][0]["person_id"].is_null());
    let before = fake.document.lock().unwrap().clone();
    let (status, preview) = http
        .post(
            &format!("{path}/plans"),
            json!({"expected_revision":1,"site_id":SITE_A,"network_id":NETWORK}),
        )
        .await;
    assert_eq!(status, 200, "{preview}");
    assert_eq!(preview["plan"]["disposition"], "ready");
    assert_eq!(preview["dns_check"]["udp"], true);
    assert_eq!(preview["dns_check"]["tcp"], true);
    assert_eq!(
        fake.count("PUT", "/networks/"),
        0,
        "Preview cannot change the controller"
    );
    let pid = preview["id"].clone();
    let apply = json!({"plan_id":pid,"request_id":Uuid::new_v4(),"approved":true});
    let mut unapproved = apply.clone();
    unapproved["approved"] = json!(false);
    assert_eq!(http.post(&format!("{path}/apply"), unapproved).await.0, 400);
    assert_eq!(fake.count("PUT", "/networks/"), 0);
    let (status, result) = http.post(&format!("{path}/apply"), apply.clone()).await;
    assert_eq!(status, 200, "{result}");
    assert_eq!(result["operation"]["state"], "applied_verified");
    assert_eq!(fake.count("PUT", "/networks/"), 1);
    let applied = fake.document.lock().unwrap().clone();
    assert_eq!(
        applied["ipv4Configuration"]["dhcpConfiguration"]["dnsServerIpAddressesOverride"],
        json!(["127.0.0.1"])
    );
    assert_eq!(
        applied["ipv4Configuration"]["dhcpConfiguration"]["domainName"],
        before["ipv4Configuration"]["dhcpConfiguration"]["domainName"]
    );
    assert_eq!(
        http.post(&format!("{path}/apply"), apply.clone()).await.1["operation"]["id"],
        result["operation"]["id"]
    );
    assert_eq!(
        fake.count("PUT", "/networks/"),
        1,
        "Repeated request ID must not write twice"
    );
    let mut forged = apply.clone();
    forged["plan_id"] = json!(Uuid::new_v4());
    assert_eq!(http.post(&format!("{path}/apply"), forged).await.0, 409);
    // A second app instance recovers the stored plan/result without an in-memory plan.
    let (recovery_base, _recovery) = spawn_router(pool.clone(), Some(store)).await;
    let recovery = Http::new(&recovery_base, token, csrf);
    let (status, history) = recovery.get(&format!("{path}/plans")).await;
    assert_eq!(status, 200);
    assert_eq!(
        history["plans"][0]["operation"]["state"],
        "applied_verified"
    );
    let (status, verified) = recovery
        .post(
            &format!("{path}/verify"),
            json!({"plan_id":pid,"request_id":Uuid::new_v4()}),
        )
        .await;
    assert_eq!(status, 200, "{verified}");
    assert_eq!(verified["operation"]["state"], "already_applied");
    let (status, restored) = recovery
        .post(
            &format!("{path}/rollback"),
            json!({"plan_id":pid,"request_id":Uuid::new_v4(),"approved":true}),
        )
        .await;
    assert_eq!(status, 200, "{restored}");
    assert_eq!(restored["operation"]["state"], "restored_verified");
    assert_eq!(*fake.document.lock().unwrap(), before);
    // Failed writes remain uncertain. Changing again is blocked until a
    // separate verification or a new approved preview of the same target.
    *fake.put_status.lock().unwrap() = 503;
    let (status, unknown) = http
        .post(
            &format!("{path}/apply"),
            json!({"plan_id":pid,"request_id":Uuid::new_v4(),"approved":true}),
        )
        .await;
    assert_eq!(status, 200, "{unknown}");
    assert_eq!(unknown["operation"]["state"], "uncertain");
    assert_eq!(
        http.post(
            &format!("{path}/apply"),
            json!({"plan_id":pid,"request_id":Uuid::new_v4(),"approved":true})
        )
        .await
        .0,
        409
    );
    fake.document.lock().unwrap()["ipv4Configuration"]["dhcpConfiguration"]
        ["dnsServerIpAddressesOverride"] = json!(["192.168.1.21"]);
    let (_, checked) = http
        .post(
            &format!("{path}/verify"),
            json!({"plan_id":pid,"request_id":Uuid::new_v4()}),
        )
        .await;
    assert_eq!(checked["operation"]["state"], "uncertain");
    let (status, fresh) = http
        .post(
            &format!("{path}/plans"),
            json!({"expected_revision":1,"site_id":SITE_A,"network_id":NETWORK}),
        )
        .await;
    assert_eq!(status, 200, "{fresh}");
    assert_eq!(
        fresh["plan"]["changes"][0]["before"]["present"],
        json!(["192.168.1.21"])
    );
    *fake.put_status.lock().unwrap() = 200;
    let (status, applied_again) = http
        .post(
            &format!("{path}/apply"),
            json!({"plan_id":fresh["id"],"request_id":Uuid::new_v4(),"approved":true}),
        )
        .await;
    assert_eq!(status, 200, "{applied_again}");
    assert_eq!(applied_again["operation"]["state"], "applied_verified");
    let (status, restored_again) = http
        .post(
            &format!("{path}/rollback"),
            json!({"plan_id":fresh["id"],"request_id":Uuid::new_v4(),"approved":true}),
        )
        .await;
    assert_eq!(status, 200, "{restored_again}");
    assert_eq!(restored_again["operation"]["state"], "restored_verified");
    assert_eq!(
        fake.document.lock().unwrap()["ipv4Configuration"]["dhcpConfiguration"]
            ["dnsServerIpAddressesOverride"],
        json!(["192.168.1.21"]),
        "Recovery retains the parent's newly reviewed baseline"
    );
    dns.stop().await;
}

/// Phone scoping uses a freshly observed Wi-Fi/network association and an
/// explicit parent choice. Saving it never writes to the controller.
#[sqlx::test]
async fn phone_home_wifi_choice_is_persistent_scoped_and_compare_and_swap(pool: PgPool) {
    let fake = FakeController::start(FakeControllerOptions {
        session: true,
        ..Default::default()
    })
    .await;
    fake.document.lock().unwrap()["ip_subnet"] = json!("192.168.40.1/24");
    let custody = PrivateCustody::new();
    let store = Arc::new(ControllerCredentialStore::open_managed(custody.path(), &[]).unwrap());
    let (base, _server) = spawn_router(pool.clone(), Some(store)).await;
    let admin = insert_user(&pool, "phone-parent", "admin").await;
    let (token, csrf) = session_for(&pool, admin, "admin").await;
    let http = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&http, "Home").await;
    let path = format!("/api/network/households/{hid}/web-protection/home-network");
    assert_eq!(http.get(&path).await, (200, json!({"scope":null})));
    let (status, connected) = http.post(&controllers_path(hid), json!({
        "label":"Router","base_url":fake.base.strip_suffix(LOCAL_BASE_PATH).unwrap(),
        "auth_kind":"session","username":"fixture-parent","password":"fixture-session-password",
        "site_allowlist":[SITE_A],"allow_hostname":true,"connect_ip":"127.0.0.1",
        "trusted_ca_pem":fake.ca_pem
    })).await;
    assert_eq!(status, 200, "{connected}");
    let cid = Uuid::parse_str(connected["connection"]["id"].as_str().unwrap()).unwrap();
    let networks_path = format!(
        "{}/sites/{SITE_A}/phone-networks",
        controller_path(hid, cid)
    );
    let (status, choices) = http.get(&networks_path).await;
    assert_eq!(status, 200, "{choices}");
    assert_eq!(choices["networks"][0]["ranges"], json!(["192.168.40.0/24"]));
    assert_eq!(
        choices["networks"][0]["wifi_ssids"],
        json!(["Family Wi-Fi"])
    );
    let request = json!({"connection_id":cid,"site_id":SITE_A,"network_id":NETWORK,
        "expected_connection_revision":choices["connection_revision"],"expected_scope_revision":0,
        "candidate_fingerprint":choices["networks"][0]["fingerprint"],"approved":true});
    let mut unapproved = request.clone();
    unapproved["approved"] = json!(false);
    assert_eq!(http.post(&path, unapproved).await.0, 400);
    assert_eq!(http.post_no_csrf(&path, request.clone()).await.0, 403);
    assert_eq!(
        http.get(&format!(
            "{}/sites/{SITE_B}/phone-networks",
            controller_path(hid, cid)
        ))
        .await
        .0,
        403
    );
    let (status, saved) = http.post(&path, request.clone()).await;
    assert_eq!(status, 200, "{saved}");
    assert_eq!(saved["scope"]["revision"], 1);
    assert_eq!(http.get(&path).await, (200, saved.clone()));
    assert_eq!(http.post(&path, request.clone()).await.0, 409);
    let busy_plan = insert_plan(
        &pool,
        hid,
        cid,
        choices["connection_revision"].as_i64().unwrap(),
    )
    .await;
    let busy = insert_operation(&pool, hid, cid, busy_plan, "running").await;
    let mut during_change = request.clone();
    during_change["expected_scope_revision"] = json!(1);
    assert_eq!(http.post(&path, during_change).await.0, 409);
    assert_eq!(
        super::home_network_scope::load(&pool, hid)
            .await
            .unwrap()
            .unwrap()
            .revision,
        1
    );
    sqlx::query("UPDATE network_controller_operations SET state='rejected',finished_at=clock_timestamp() WHERE id=$1").bind(busy).execute(&pool).await.unwrap();

    // A router-side network change invalidates the preview before any save.
    fake.document.lock().unwrap()["ip_subnet"] = json!("192.168.50.1/24");
    let mut stale = request;
    stale["expected_scope_revision"] = json!(1);
    assert_eq!(http.post(&path, stale).await.0, 409);
    assert_eq!(http.get(&path).await, (200, saved));
    let stored = super::home_network_scope::load(&pool, hid)
        .await
        .unwrap()
        .unwrap();
    assert!(stored.profile_scope().is_ok());
    assert_eq!(fake.count("PUT", "/rest/networkconf/"), 0);
    // Revoking the exact source session cannot change the saved selection.
    sqlx::query("DELETE FROM dashboard_sessions WHERE user_id=$1")
        .bind(admin)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(http.get(&path).await.0, 401);
    assert_eq!(
        super::home_network_scope::load(&pool, hid)
            .await
            .unwrap()
            .unwrap()
            .revision,
        1
    );
}

/// Session credentials follow the same parent authority, durable plan and
/// explicit approval path as Integration keys, against real TLS and PG.
#[sqlx::test]
async fn parent_session_preview_apply_and_restore_are_scoped(pool: PgPool) {
    let fake = FakeController::start(FakeControllerOptions {
        session: true,
        ..Default::default()
    })
    .await;
    let custody = PrivateCustody::new();
    let store = Arc::new(ControllerCredentialStore::open_managed(custody.path(), &[]).unwrap());
    let dns = vantyr_network_dns::DnsServer::start(vantyr_network_dns::Config::parse(json!({
        "household_id":Uuid::new_v4(),"policy_revision":1,"bind":{"address":"127.0.0.1","port":0},
        "local_zones":{"example.org.":[{"type":"a","name":"example.org.","ttl":30,"addr":"192.0.2.10"}]},
        "profiles":{"restricted":[{"effect":"allow","match":{"type":"exact","value":"example.org"},"reason":"fixture"}]},
        "default_device_profile":"restricted","devices":[]
    }).to_string().as_bytes()).unwrap()).await.unwrap();
    let local = PrivateCustody::new();
    let config = local.path().join("existing.json");
    std::fs::write(&config, b"{}").unwrap();
    let gid = Uuid::new_v4();
    let installation = super::local_appliance::LocalAppliance::open(
        local.path().join("state"),
        local.path(),
        Some("127.0.0.1".parse().unwrap()),
        Some(super::local_appliance::ExistingDns {
            gateway_id: gid,
            credential_id: Uuid::new_v4(),
            config_file: config,
        }),
    )
    .unwrap()
    .with_planning_test_port(dns.bind_addr().port());
    let mut state = app_state_with_custody(pool.clone(), Some(store));
    Arc::get_mut(&mut state).unwrap().local_appliance = Some(Arc::new(installation));
    let (base, _server) = spawn_router_state(state).await;
    let admin = insert_user(&pool, "session-parent", "admin").await;
    let (token, csrf) = session_for(&pool, admin, "admin").await;
    let http = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&http, "Home").await;
    sqlx::query(
        "INSERT INTO network_gateways (id,household_id,kind,label) VALUES ($1,$2,'dns','Test DNS')",
    )
    .bind(gid)
    .bind(hid)
    .execute(&pool)
    .await
    .unwrap();
    let root = fake.base.strip_suffix(LOCAL_BASE_PATH).unwrap();
    let (status,connected)=http.post(&controllers_path(hid),json!({"label":"Router","base_url":root,"auth_kind":"session","username":"fixture-parent","password":"fixture-session-password","site_allowlist":[SITE_A],"allow_hostname":true,"connect_ip":"127.0.0.1","trusted_ca_pem":fake.ca_pem})).await;
    assert_eq!(status, 200, "{connected}");
    assert_eq!(connected["connection"]["auth_kind"], "session");
    let cid = Uuid::parse_str(connected["connection"]["id"].as_str().unwrap()).unwrap();
    let path = controller_path(hid, cid);
    let (status, networks) = http.get(&format!("{path}/sites/{SITE_A}/networks")).await;
    assert_eq!(status, 200, "{networks}");
    assert_eq!(networks["networks"][0]["id"], NETWORK);
    let before = fake.document.lock().unwrap().clone();
    let (status, preview) = http
        .post(
            &format!("{path}/plans"),
            json!({"expected_revision":1,"site_id":SITE_A,"network_id":NETWORK}),
        )
        .await;
    assert_eq!(status, 200, "{preview}");
    assert_eq!(preview["plan"]["disposition"], "ready");
    assert_eq!(fake.count("PUT", "/rest/networkconf/"), 0);
    let pid = preview["id"].clone();
    assert_eq!(
        http.post(
            &format!("{path}/apply"),
            json!({"plan_id":pid,"request_id":Uuid::new_v4(),"approved":false})
        )
        .await
        .0,
        400
    );
    let request = json!({"plan_id":pid,"request_id":Uuid::new_v4(),"approved":true});
    let (status, result) = http.post(&format!("{path}/apply"), request.clone()).await;
    assert_eq!(status, 200, "{result}");
    assert_eq!(result["operation"]["state"], "applied_verified");
    assert_eq!(fake.document.lock().unwrap()["dhcpd_dns_1"], "127.0.0.1");
    assert_eq!(http.post(&format!("{path}/apply"), request).await.0, 200);
    assert_eq!(fake.count("PUT", "/rest/networkconf/"), 1);
    let (status, result) = http
        .post(
            &format!("{path}/rollback"),
            json!({"plan_id":pid,"request_id":Uuid::new_v4(),"approved":true}),
        )
        .await;
    assert_eq!(status, 200, "{result}");
    assert_eq!(result["operation"]["state"], "restored_verified");
    assert_eq!(*fake.document.lock().unwrap(), before);
    dns.stop().await;
}

/// Real TLS/API-key polling, persisted status and scoped source-address DNS matching.
#[sqlx::test]
async fn api_key_observations_poll_connected_clients_and_scope_dns_history(pool: PgPool) {
    let fake = FakeController::start(FakeControllerOptions::default()).await;
    let custody = PrivateCustody::new();
    let store = Arc::new(ControllerCredentialStore::open_managed(custody.path(), &[]).unwrap());
    let state = app_state_with_custody(pool.clone(), Some(store));
    let (base, _server) = spawn_router_state(state.clone()).await;
    let admin = insert_user(&pool, "observation-admin", "admin").await;
    let (token, csrf) = session_for(&pool, admin, "observation-admin").await;
    let http = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&http, "Observation home").await;
    let (status, created) = http
        .post(
            &controllers_path(hid),
            create_body(&fake.base, API_KEY, &[SITE_A], Some(&fake.ca_pem), true),
        )
        .await;
    assert_eq!(status, 200, "{created}");
    let cid = Uuid::parse_str(created["connection"]["id"].as_str().unwrap()).unwrap();
    let before = Utc::now().timestamp();
    // The background selector, not merely the manual observe endpoint, must include API keys.
    let worker = ServerGuard(super::router_observations::start(Arc::downgrade(&state)));
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let count: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM network_router_observations WHERE household_id=$1",
            )
            .bind(hid)
            .fetch_one(&pool)
            .await
            .unwrap();
            if count > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("API-key background observation was not collected");
    drop(worker);
    let observed_path = format!("/api/network/households/{hid}/router-observations");
    let (status, observations) = http.get(&observed_path).await;
    assert_eq!(status, 200, "{observations}");
    let snapshot = &observations["sites"][0]["snapshot"];
    let client = &snapshot["clients"][0];
    assert_eq!(client["connected"], true);
    assert!(client["last_seen"].as_i64().unwrap() >= before);
    assert_eq!(snapshot["traffic_status"], "unavailable");
    assert!(client["applications"].as_array().unwrap().is_empty());
    let did = Uuid::parse_str(client["device_id"].as_str().unwrap()).unwrap();
    let since = client["address_since"]
        .as_str()
        .unwrap()
        .parse::<chrono::DateTime<Utc>>()
        .unwrap();
    let gateway = Uuid::new_v4();
    sqlx::query("INSERT INTO network_gateways(id,household_id,kind,label) VALUES($1,$2,'dns','Observation DNS')").bind(gateway).bind(hid).execute(&pool).await.unwrap();
    for (name, at) in [
        (
            "previous-device.example",
            since - ChronoDuration::minutes(1),
        ),
        ("current-device.example", Utc::now()),
    ] {
        sqlx::query("INSERT INTO network_dns_events(household_id,gateway_id,event_id,observed_at,name,query_type,protocol,allow,reason_code,cache_state,client_addr) VALUES($1,$2,$3,$4,$5,'A','udp',true,'allowed','miss','192.0.2.20')")
            .bind(hid).bind(gateway).bind(Uuid::new_v4()).bind(at).bind(name).execute(&pool).await.unwrap();
    }
    let dns_path = format!("{observed_path}/devices/{did}/dns");
    let (status, dns) = http.get(&dns_path).await;
    assert_eq!(status, 200, "{dns}");
    assert_eq!(dns["events"].as_array().unwrap().len(), 1);
    assert_eq!(dns["events"][0]["domain"], "current-device.example");
    let log = format!("/api/network/households/{hid}/dns/events?device_id={did}");
    let (status, page) = http.get(&log).await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["total"], 1);
    assert_eq!(page["rows"][0]["address_device_id"], json!(did));
    // An API key cannot read Wi-Fi networks; the page explains it from this code.
    let (status, refused) = http
        .get(&format!(
            "{}/sites/{SITE_A}/phone-networks",
            controller_path(hid, cid)
        ))
        .await;
    assert_eq!(status, 409, "{refused}");
    assert_eq!(refused["code"], "router_needs_password_login");
    // No ownership, trust, DNS policy mapping or enrolled connection is granted by observation.
    let connections: i64 =
        sqlx::query_scalar("SELECT count(*) FROM network_connections WHERE household_id=$1")
            .bind(hid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(connections, 0);
    let (_, body) = http
        .post(&format!("{}/observe", controller_path(hid, cid)), json!({}))
        .await;
    assert_eq!(body["refreshed"], true);
    assert_eq!(
        http.get(&format!(
            "/api/network/households/{}/router-observations",
            Uuid::new_v4()
        ))
        .await
        .0,
        403
    );
    let conflicting: Uuid = sqlx::query_scalar("INSERT INTO network_devices(household_id,canonical_key,label,device_type) VALUES($1,'020000000002','Conflicting address','other') RETURNING id").bind(hid).fetch_one(&pool).await.unwrap();
    let mut ambiguous = snapshot.clone();
    let mut duplicate = client.clone();
    duplicate["device_id"] = json!(conflicting);
    duplicate["canonical_key"] = json!("020000000002");
    ambiguous["clients"].as_array_mut().unwrap().push(duplicate);
    sqlx::query("UPDATE network_router_observations SET snapshot=$1 WHERE household_id=$2")
        .bind(ambiguous)
        .bind(hid)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        http.get(&dns_path).await.0,
        409,
        "shared source address must not borrow an identity"
    );
    assert_eq!(http.get(&log).await.1["total"], 0);
    *fake.observed_clients.lock().unwrap() = json!([]);
    let row = connection_row(&pool, hid, cid).await.unwrap();
    super::router_observations::collect(&state, &row)
        .await
        .unwrap();
    let (_, offline) = http.get(&observed_path).await;
    let remembered = offline["sites"][0]["snapshot"]["clients"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["device_id"] == json!(did))
        .unwrap();
    assert_eq!(remembered["connected"], false);
    assert_eq!(remembered["last_seen"], client["last_seen"]);
    assert!(remembered["address"].is_null());
    assert_eq!(http.get(&dns_path).await.0, 409);
    assert_eq!(fake.count("PUT", "/networks/"), 0);
}

/// An agent absent from UniFi still gets scoped DNS evidence, without enrollment.
#[sqlx::test]
async fn agent_observations_join_dns_without_router_and_reject_stale_or_shared_addresses(
    pool: PgPool,
) {
    let state = app_state_with_custody(pool.clone(), None);
    let (base, _server) = spawn_router_state(state.clone()).await;
    let admin = insert_user(&pool, "agent-observer", "admin").await;
    let (token, csrf) = session_for(&pool, admin, "agent-observer").await;
    let http = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&http, "Agent home").await;
    let aid = Uuid::new_v4();
    let cid = Uuid::new_v4();
    sqlx::query("INSERT INTO agents(id,name,api_token_hash) VALUES($1,'Sitting room','fixture')")
        .bind(aid)
        .execute(&pool)
        .await
        .unwrap();
    let (shutdown, _) = tokio::sync::watch::channel(None);
    state.agents.connections.lock().insert(
        aid,
        crate::state::AgentConn {
            conn_id: cid,
            connected_at: Utc::now(),
            session_id: 1,
            shutdown,
            screen_live_tuning: false,
        },
    );
    let info = json!({"adapters":[{"mac":"2c:f0:5d:a8:af:07","ips":["192.168.20.148","169.254.1.2"]}],"_server_network_evidence":{"addresses":[{"address":"1.2.3.4"}]}});
    crate::agents::db::upsert_agent_info(&pool, aid, &info, cid)
        .await
        .unwrap();
    let gateway = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO network_gateways(id,household_id,kind,label) VALUES($1,$2,'dns','DNS')",
    )
    .bind(gateway)
    .bind(hid)
    .execute(&pool)
    .await
    .unwrap();
    for (name, at) in [
        ("prior.example", Utc::now() - ChronoDuration::hours(1)),
        ("current.example", Utc::now()),
    ] {
        sqlx::query("INSERT INTO network_dns_events(household_id,gateway_id,event_id,observed_at,name,query_type,protocol,allow,reason_code,cache_state,client_addr) VALUES($1,$2,$3,$4,$5,'A','udp',true,'allowed','miss','192.168.20.148')").bind(hid).bind(gateway).bind(Uuid::new_v4()).bind(at).bind(name).execute(&pool).await.unwrap();
    }
    let path = format!("/api/network/households/{hid}/agent-observations");
    let (status, body) = http.get(&path).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["bindings"].as_array().unwrap().len(), 1);
    assert_eq!(body["bindings"][0]["address"], "192.168.20.148");
    assert!(body["bindings"][0]["last_dns_seen"].is_string());
    let dns_path = format!("{path}/{aid}/dns");
    let (status, body) = http.get(&dns_path).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["events"].as_array().unwrap().len(), 1);
    assert_eq!(body["events"][0]["domain"], "current.example");
    assert_eq!(
        http.get(&format!(
            "/api/network/households/{}/agent-observations/{aid}/dns",
            Uuid::new_v4()
        ))
        .await
        .0,
        403
    );
    let n: i64 = sqlx::query_scalar("SELECT (SELECT count(*) FROM network_household_agents)+(SELECT count(*) FROM network_connections)").fetch_one(&pool).await.unwrap();
    assert_eq!(n, 0);
    let outsider = insert_user(&pool, "agent-outsider", "admin").await;
    let (token, csrf) = session_for(&pool, outsider, "agent-outsider").await;
    let outside = Http::new(&base, token, csrf);
    assert_eq!(outside.get(&path).await.0, 403);
    assert_eq!(outside.get(&dns_path).await.0, 403);
    // The log names the household device behind that hardware address, only for
    // lookups made since it has held the IP, and filters and counts by it.
    let device: Uuid = sqlx::query_scalar("INSERT INTO network_devices(household_id,canonical_key,label,device_type) VALUES($1,'2cf05da8af07','Sitting room PC','computer') RETURNING id")
        .bind(hid)
        .fetch_one(&pool)
        .await
        .unwrap();
    let log = format!("/api/network/households/{hid}/dns/events");
    let (status, page) = http.get(&log).await;
    assert_eq!(status, 200, "{page}");
    let rows = page["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["domain"], "current.example");
    assert!(rows[0]["device_id"].is_null());
    assert_eq!(rows[0]["address_device_id"], json!(device));
    assert_eq!(rows[0]["address_device_label"], "Sitting room PC");
    assert!(rows[1]["address_device_id"].is_null());
    let (_, page) = http.get(&format!("{log}?device_id={device}")).await;
    assert_eq!(page["total"], 1, "{page}");
    assert_eq!(page["rows"][0]["domain"], "current.example");
    let stats_path = format!("/api/network/households/{hid}/dns/stats");
    let (status, stats) = http.get(&stats_path).await;
    assert_eq!(status, 200, "{stats}");
    assert_eq!(
        stats["top_devices"],
        json!([{"device_id":device,"count":1}])
    );
    assert_eq!(stats["unknown_device_queries"], 1);
    let (_, stats) = http.get(&format!("{stats_path}?device_id={device}")).await;
    assert_eq!(stats["total_queries"], 1, "{stats}");
    // A merged connection is part of the device it was merged into.
    let primary: Uuid = sqlx::query_scalar("INSERT INTO network_devices(household_id,canonical_key,label,device_type) VALUES($1,'2cf05da8af08','Whole PC','computer') RETURNING id")
        .bind(hid)
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO network_device_links(household_id,primary_device_id,secondary_device_id,created_by) VALUES($1,$2,$3,$4)")
        .bind(hid).bind(primary).bind(device).bind(admin).execute(&pool).await.unwrap();
    for id in [primary, device] {
        let (_, page) = http.get(&format!("{log}?device_id={id}")).await;
        assert_eq!(page["total"], 1, "{page}");
        assert_eq!(page["rows"][0]["address_device_id"], json!(primary));
    }
    let raw: i64 =
        sqlx::query_scalar("SELECT count(*) FROM network_dns_events WHERE device_id IS NOT NULL")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(raw, 0);
    // A second authenticated agent claiming this address makes it ambiguous.
    let other = Uuid::new_v4();
    let other_conn = Uuid::new_v4();
    sqlx::query("INSERT INTO agents(id,name,api_token_hash) VALUES($1,'Other','fixture')")
        .bind(other)
        .execute(&pool)
        .await
        .unwrap();
    let (shutdown, _) = tokio::sync::watch::channel(None);
    state.agents.connections.lock().insert(
        other,
        crate::state::AgentConn {
            conn_id: other_conn,
            connected_at: Utc::now(),
            session_id: 2,
            shutdown,
            screen_live_tuning: false,
        },
    );
    crate::agents::db::upsert_agent_info(&pool, other, &info, other_conn)
        .await
        .unwrap();
    assert_eq!(http.get(&dns_path).await.0, 409);
    let (_, page) = http.get(&log).await;
    assert_eq!(page["total"], 2);
    assert!(page["rows"][0]["address_device_id"].is_null(), "{page}");
    state.agents.connections.lock().remove(&other);
    assert_eq!(http.get(&dns_path).await.0, 200);
    state
        .agents
        .connections
        .lock()
        .get_mut(&aid)
        .unwrap()
        .conn_id = Uuid::new_v4();
    assert_eq!(
        http.get(&dns_path).await.0,
        409,
        "reconnect must require a new report"
    );
    state
        .agents
        .connections
        .lock()
        .get_mut(&aid)
        .unwrap()
        .conn_id = cid;
    sqlx::query("UPDATE agent_info SET updated_at=clock_timestamp()-interval '12 minutes' WHERE agent_id=$1").bind(aid).execute(&pool).await.unwrap();
    assert_eq!(http.get(&dns_path).await.0, 409);
}
