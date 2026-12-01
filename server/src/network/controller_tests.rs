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
        .merge(super::family_routes())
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
    guest: bool,
    creation: bool,
    firewall: bool,
    info_status: u16,
    put_status: u16,
    sites: Vec<String>,
}

impl Default for FakeControllerOptions {
    fn default() -> Self {
        Self {
            session: false,
            guest: false,
            creation: false,
            firewall: false,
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
    guest_authorized: Arc<Mutex<bool>>,
    guest_revoke_ambiguous: Arc<Mutex<bool>>,
    guest_settings: Arc<Mutex<Value>>,
    created_wifi: Arc<Mutex<Option<Value>>>,
    firewall_policies: Arc<Mutex<Vec<Value>>>,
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

fn fixture_service_address() -> Ipv4Addr {
    if_addrs::get_if_addrs()
        .unwrap()
        .into_iter()
        .find_map(|i| match i.ip() {
            IpAddr::V4(ip) if ip.is_private() => Some(ip),
            _ => None,
        })
        .expect("owned service fixture needs a private interface")
}
fn fixture_firewall_rule(id: &str, index: i64, action: &str, predefined: bool) -> Value {
    json!({"_id":id,"index":index,"action":action,"enabled":true,"predefined":predefined,
        "protocol":"all","ip_version":"IPV4","connection_state_type":"ALL","connection_states":[],
        "source":{"zone_id":"inside","matching_target":"ANY","port_matching_type":"ANY"},
        "destination":{"zone_id":"inside","matching_target":"ANY","port_matching_type":"ANY"}})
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
        let clients = move |request: Request| {
            let calls = client_calls.clone();
            async move {
                record(&calls, &request);
                page(
                    json!([{"id":"phone","name":"Test phone","type":"WIRELESS","ipAddress":"192.0.2.20","macAddress":"aa:bb:cc:dd:ee:ff"}]),
                    0,
                    1,
                )
            }
        };

        if options.session {
            *document.lock().unwrap() = json!({"_id":NETWORK,"name":"Home","enabled":true,"purpose":"corporate","dhcpd_enabled":true,"ipv6_interface_type":"none","dhcpd_dns_enabled":false,"unrelated_setting":"preserve"});
        }
        let guest_authorized = Arc::new(Mutex::new(false));
        let guest_state = guest_authorized.clone();
        let guest_revoke_ambiguous = Arc::new(Mutex::new(false));
        let revoke_ambiguous = guest_revoke_ambiguous.clone();
        let guest_settings = Arc::new(Mutex::new(
            json!({"_id":"fixture-settings","site_id":"fixture-site","key":"guest_access","portal_enabled":true,"auth":"custom","custom_ip":"10.77.0.53","portal_use_hostname":false,"redirect_to_https":false,"redirect_https":false,"unrelated_setting":"keep"}),
        ));
        let session_guest_settings = guest_settings.clone();
        let guest = options.guest;
        let creation = options.creation;
        let created_wifi = Arc::new(Mutex::new(None::<Value>));
        let session_created_wifi = created_wifi.clone();
        let associated_at = Utc::now().timestamp() - 10;
        if guest {
            document.lock().unwrap()["ip_subnet"] = json!("192.168.40.1/24");
            document.lock().unwrap()["site_id"] = json!("fixture-site");
        }
        if creation {
            let mut network = document.lock().unwrap();
            network["site_id"] = json!("fixture-site");
            network["vlan_enabled"] = json!(false);
            network["ip_subnet"] = json!("192.168.40.1/24");
        }
        let enterprise_wifi = Arc::new(Mutex::new(
            json!({"_id":"fixture-wifi","name":"Family Wi-Fi","enabled":true,"is_guest":true,"networkconf_id":NETWORK,
            "security":"wpapsk","wpa_mode":"wpa2","x_passphrase":"private-enterprise-old-psk","radius_mac_auth_enabled":false,"hotspot2conf_enabled":false,"ap_group_mode":"all"}),
        ));
        let enterprise_profiles = Arc::new(Mutex::new(vec![
            json!({"_id":"fixture-profile","name":"Existing accounts","auth_servers":[{"ip":"192.0.2.10","port":1812,"x_secret":"private-enterprise-radius"}],"x_client_private_key":"private-enterprise-key"}),
        ]));
        let firewall = options.firewall;
        let firewall_policies = Arc::new(Mutex::new(vec![
            fixture_firewall_rule("existing-isolation", 10, "BLOCK", false),
            fixture_firewall_rule("existing-default", 2147483647, "ALLOW", true),
        ]));
        let session_firewall = firewall_policies.clone();
        let fallback_calls = calls.clone();
        let session_document = document.clone();
        let session = options.session;
        let fallback = move |request: Request| {
            let calls = fallback_calls.clone();
            let document = session_document.clone();
            let guest_authorized = guest_state.clone();
            let revoke_ambiguous = revoke_ambiguous.clone();
            let guest_settings = session_guest_settings.clone();
            let created_wifi = session_created_wifi.clone();
            let firewall_policies = session_firewall.clone();
            let enterprise_wifi = enterprise_wifi.clone();
            let enterprise_profiles = enterprise_profiles.clone();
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
                if firewall {
                    let legacy = format!("/proxy/network/api/s/{SITE_A}");
                    if path == format!("{legacy}/rest/wlanconf") {
                        assert_eq!(request.method(), axum::http::Method::GET);
                        return axum::Json(json!({"meta":{"rc":"ok"},"data":[enterprise_wifi.lock().unwrap().clone()]})).into_response();
                    }
                    if path == format!("{legacy}/rest/radiusprofile") {
                        if request.method() == axum::http::Method::POST {
                            let bytes = axum::body::to_bytes(request.into_body(), 16384)
                                .await
                                .unwrap();
                            let mut body: Value = serde_json::from_slice(&bytes).unwrap();
                            body["_id"] = json!("owned-personal-profile");
                            enterprise_profiles.lock().unwrap().push(body);
                            return axum::Json(json!({"meta":{"rc":"ok"},"data":[{"_id":"owned-personal-profile"}]})).into_response();
                        }
                        assert_eq!(request.method(), axum::http::Method::GET);
                        return axum::Json(json!({"meta":{"rc":"ok"},"data":enterprise_profiles.lock().unwrap().clone()})).into_response();
                    }
                    if path == format!("{legacy}/rest/wlanconf/fixture-wifi")
                        && request.method() == axum::http::Method::PUT
                    {
                        let bytes = axum::body::to_bytes(request.into_body(), 65536)
                            .await
                            .unwrap();
                        *enterprise_wifi.lock().unwrap() = serde_json::from_slice(&bytes).unwrap();
                        return axum::Json(json!({"meta":{"rc":"ok"},"data":[]})).into_response();
                    }
                    if path == format!("{legacy}/rest/radiusprofile/owned-personal-profile")
                        && request.method() == axum::http::Method::DELETE
                    {
                        enterprise_profiles
                            .lock()
                            .unwrap()
                            .retain(|p| p["_id"] != "owned-personal-profile");
                        return axum::Json(json!({"meta":{"rc":"ok"},"data":[]})).into_response();
                    }
                    if path == format!("{legacy}/stat/device") {
                        return axum::Json(json!({"meta":{"rc":"ok"},"data":[{"_id":"fixture-ap","name":"Living room","type":"uap","adopted":true,"state":1,"ip":"192.168.40.4","mac":"aa:bb:cc:dd:ee:99","x_ssh_password":"private-enterprise-ssh"}]})).into_response();
                    }
                    if path == format!("/proxy/network/v2/api/site/{SITE_A}/apgroups") {
                        return axum::Json(json!([])).into_response();
                    }
                    let v2 = format!("/proxy/network/v2/api/site/{SITE_A}/firewall-policies");
                    if path == format!("/proxy/network/api/s/{SITE_A}/rest/firewallgroup")
                        || path == format!("/proxy/network/api/s/{SITE_A}/rest/firewallrule")
                    {
                        return axum::Json(json!({"meta":{"rc":"ok"},"data":[]})).into_response();
                    }
                    if path == format!("/proxy/network/v2/api/site/{SITE_A}/firewall/zone") {
                        return axum::Json(json!([{"_id":"inside","zone_key":"internal","network_ids":[NETWORK,"fixture-services"]}])).into_response();
                    }
                    if path == v2 && request.method() == axum::http::Method::GET {
                        return axum::Json(json!(firewall_policies.lock().unwrap().clone()))
                            .into_response();
                    }
                    if path == v2 && request.method() == axum::http::Method::POST {
                        assert_eq!(request.headers()["x-csrf-token"], "fixture-session-csrf");
                        let mut body: Value = serde_json::from_slice(
                            &axum::body::to_bytes(request.into_body(), 65536)
                                .await
                                .unwrap(),
                        )
                        .unwrap();
                        let mut policies = firewall_policies.lock().unwrap();
                        let id = format!("owned-{}", policies.len());
                        body["_id"] = json!(id);
                        body["index"] = json!(10000 + policies.len());
                        body["predefined"] = json!(false);
                        policies.push(body.clone());
                        return (axum::http::StatusCode::CREATED, axum::Json(body)).into_response();
                    }
                    if path == format!("{v2}/batch-reorder") {
                        assert_eq!(request.method(), axum::http::Method::PUT);
                        let body: Value = serde_json::from_slice(
                            &axum::body::to_bytes(request.into_body(), 65536)
                                .await
                                .unwrap(),
                        )
                        .unwrap();
                        let mut policies = firewall_policies.lock().unwrap();
                        let wanted = body["before_predefined_ids"].as_array().unwrap();
                        let existing: std::collections::BTreeSet<_> = policies
                            .iter()
                            .filter(|r| r["predefined"] == false)
                            .map(|r| r["_id"].as_str().unwrap().to_owned())
                            .collect();
                        assert_eq!(
                            existing,
                            wanted
                                .iter()
                                .map(|id| id.as_str().unwrap().to_owned())
                                .collect()
                        );
                        for (index, id) in wanted.iter().enumerate() {
                            policies.iter_mut().find(|p| p["_id"] == *id).unwrap()["index"] =
                                json!(index + 10000);
                        }
                        return axum::Json(json!({})).into_response();
                    }
                    if let Some(id) = path.strip_prefix(&format!("{v2}/")) {
                        assert_eq!(request.method(), axum::http::Method::DELETE);
                        assert!(id.starts_with("owned-"), "never delete existing policy");
                        firewall_policies.lock().unwrap().retain(|p| p["_id"] != id);
                        return axum::Json(json!({})).into_response();
                    }
                }
                if creation {
                    if path == format!("/proxy/network/api/s/{SITE_A}/get/setting") {
                        return axum::Json(json!({"meta":{"rc":"ok"},"data":[{"key":"teleport","subnet_cidr":"192.168.2.0/24","x_password":"never-project-vpn-secret"}]})).into_response();
                    }
                    if path == format!("/proxy/network/api/s/{SITE_A}/list/usergroup")
                        || path == format!("/proxy/network/api/s/{SITE_A}/list/wlangroup")
                    {
                        return axum::Json(json!({"meta":{"rc":"ok"},"data":[{"_id":"fixture-group","name":"Home"}]})).into_response();
                    }
                    if path == format!("/proxy/network/v2/api/site/{SITE_A}/apgroups") {
                        return axum::Json(json!([{"_id":"fixture-group","name":"Home"}]))
                            .into_response();
                    }
                    if path == format!("/proxy/network/api/s/{SITE_A}/add/wlanconf") {
                        assert_eq!(request.method(), axum::http::Method::POST);
                        assert_eq!(request.headers()["x-csrf-token"], "fixture-session-csrf");
                        assert!(
                            created_wifi.lock().unwrap().is_none(),
                            "CREATE must not be retried"
                        );
                        let mut body: Value = serde_json::from_slice(
                            &axum::body::to_bytes(request.into_body(), 4096)
                                .await
                                .unwrap(),
                        )
                        .unwrap();
                        assert_eq!(body["enabled"], false);
                        assert_eq!(body["is_guest"], false);
                        assert_eq!(body["security"], "wpapsk");
                        body["_id"] = json!("created-wifi");
                        body["site_id"] = json!("fixture-site");
                        *created_wifi.lock().unwrap() = Some(body);
                        return axum::Json(
                            json!({"meta":{"rc":"ok"},"data":[{"_id":"created-wifi"}]}),
                        )
                        .into_response();
                    }
                    if path == format!("/proxy/network/api/s/{SITE_A}/rest/wlanconf")
                        || path
                            == format!("/proxy/network/api/s/{SITE_A}/rest/wlanconf/created-wifi")
                    {
                        let rows: Vec<Value> =
                            created_wifi.lock().unwrap().iter().cloned().collect();
                        return axum::Json(json!({"meta":{"rc":"ok"},"data":rows})).into_response();
                    }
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
                        json!({"meta":{"rc":"ok"},"data":if firewall {vec![document.lock().unwrap().clone(),json!({"_id":"fixture-services","purpose":"corporate","enabled":true,"ip_subnet":format!("{}/32",fixture_service_address())})]}else{vec![document.lock().unwrap().clone()]} }),
                    )
                    .into_response();
                }
                if guest
                    && request.method() == axum::http::Method::GET
                    && path == format!("/proxy/network/api/s/{SITE_A}/rest/setting/guest_access")
                {
                    return axum::Json(
                        json!({"meta":{"rc":"ok"},"data":[guest_settings.lock().unwrap().clone()]}),
                    )
                    .into_response();
                }
                if guest
                    && path == format!("/proxy/network/api/s/{SITE_A}/rest/setting/guest_access")
                    && request.method() == axum::http::Method::PUT
                {
                    assert_eq!(request.headers()["x-csrf-token"], "fixture-session-csrf");
                    let body: Value = serde_json::from_slice(
                        &axum::body::to_bytes(request.into_body(), 4096)
                            .await
                            .unwrap(),
                    )
                    .unwrap();
                    let values = body.as_object().unwrap();
                    if values.len() == 32 {
                        for i in 1..=32 {
                            assert!(values
                                .get(&format!("allowed_subnet_{i}"))
                                .is_some_and(Value::is_string));
                        }
                    } else {
                        assert_eq!(values.len(), 3);
                        assert!(
                            values.contains_key("portal_enabled")
                                && values.contains_key("auth")
                                && values.contains_key("custom_ip")
                        );
                    }
                    let mut settings = guest_settings.lock().unwrap();
                    for (k, v) in values {
                        settings[k] = v.clone();
                    }
                    return axum::Json(json!({"meta":{"rc":"ok"},"data":[]})).into_response();
                }
                if guest && path == format!("/proxy/network/api/s/{SITE_A}/stat/sta") {
                    return axum::Json(json!({"meta":{"rc":"ok"},"data":[{"_id":"fixture-client","mac":"aa:bb:cc:11:22:33","ap_mac":"aa:bb:cc:44:55:66","site_id":"fixture-site","is_guest":true,"is_wired":false,"network_id":NETWORK,"wlanconf_id":"fixture-wifi","essid":"Family Wi-Fi","last_seen":Utc::now().timestamp(),"latest_assoc_time":associated_at,"authorized":*guest_authorized.lock().unwrap()}]})).into_response();
                }
                if guest && path == format!("/proxy/network/api/s/{SITE_A}/cmd/stamgr") {
                    assert_eq!(request.headers()["x-csrf-token"], "fixture-session-csrf");
                    let body: Value = serde_json::from_slice(
                        &axum::body::to_bytes(request.into_body(), 4096)
                            .await
                            .unwrap(),
                    )
                    .unwrap();
                    assert_eq!(body["mac"], "aa:bb:cc:11:22:33");
                    assert!(matches!(
                        body["cmd"].as_str(),
                        Some("authorize-guest" | "unauthorize-guest")
                    ));
                    if body["cmd"] == "authorize-guest" {
                        assert_eq!(body["minutes"], 60);
                    }
                    *guest_authorized.lock().unwrap() = body["cmd"] == "authorize-guest";
                    if body["cmd"] == "unauthorize-guest" && *revoke_ambiguous.lock().unwrap() {
                        return (
                            axum::http::StatusCode::BAD_GATEWAY,
                            "Ambiguous fixture result",
                        )
                            .into_response();
                    }
                    return axum::Json(json!({"meta":{"rc":"ok"},"data":[]})).into_response();
                }
                if guest && path == format!("/proxy/network/api/s/{SITE_A}/rest/wlanconf") {
                    return axum::Json(json!({"meta":{"rc":"ok"},"data":[{"_id":"fixture-wifi","name":"Family Wi-Fi","enabled":true,"is_guest":true,"networkconf_id":NETWORK,"site_id":"fixture-site"}]})).into_response();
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
            guest_authorized,
            guest_revoke_ambiguous,
            guest_settings,
            created_wifi,
            firewall_policies,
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
async fn http_admin_session_grants_csrf_and_cross_household_are_enforced(pool: PgPool) {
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
async fn custody_unavailable_returns_503_and_writes_nothing(pool: PgPool) {
    let (base, _server) = spawn_router(pool.clone(), None).await;
    let admin = insert_user(&pool, "admin", "admin").await;
    let (token, csrf) = session_for(&pool, admin, "admin").await;
    let http = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&http, "Home").await;

    // connect() checks custody before validation/TLS, so an unconfigured server
    // neither opens a network connection nor persists a stored credential.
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
async fn untrusted_tls_create_fails_without_row(pool: PgPool) {
    let fake = FakeController::start(FakeControllerOptions::default()).await;
    let custody = PrivateCustody::new();
    let store = Arc::new(ControllerCredentialStore::open_managed(custody.path(), &[]).unwrap());
    let (base, _server) = spawn_router(pool.clone(), Some(store)).await;
    let admin = insert_user(&pool, "admin", "admin").await;
    let (token, csrf) = session_for(&pool, admin, "admin").await;
    let http = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&http, "Home").await;

    // No pinned CA: the self-signed fixture must fail verification.
    let (status, body) = http
        .post(
            &controllers_path(hid),
            create_body(&fake.base, API_KEY, &[SITE_A], None, true),
        )
        .await;
    assert_eq!(status, 503, "untrusted TLS must fail: {body}");
    assert_eq!(body["code"], json!("controller_unavailable"));
    assert!(!body.to_string().contains(API_KEY));
    assert_eq!(connection_count(&pool, hid).await, 0);
}

#[sqlx::test]
async fn auth_denied_create_fails_without_row(pool: PgPool) {
    let fake = FakeController::start(FakeControllerOptions {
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

    let (status, body) = http
        .post(
            &controllers_path(hid),
            create_body(&fake.base, API_KEY, &[SITE_A], Some(&fake.ca_pem), true),
        )
        .await;
    assert_eq!(status, 503, "auth denial must fail: {body}");
    assert_eq!(body["code"], json!("controller_auth_denied"));
    assert!(!body.to_string().contains(API_KEY));
    assert_eq!(connection_count(&pool, hid).await, 0);
}

#[sqlx::test]
async fn empty_selection_is_discovery_only_and_denies_networks_and_put(pool: PgPool) {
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
    assert_eq!(status, 200, "discovery-only connect failed: {out}");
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
}

#[sqlx::test]
async fn select_sites_fences_revision_origin_and_credential(pool: PgPool) {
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
    drop(store);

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

/// Legacy entry is a fixed HTTPS handoff, never a caller-directed redirect or
/// network grant. Without enabled, uniquely scoped Home it creates no context.
#[sqlx::test]
async fn family_guest_entry_requires_https_and_scoped_home(pool: PgPool) {
    let mut state = app_state_with_custody(pool.clone(), None);
    let settings = &mut Arc::get_mut(&mut state).unwrap().settings;
    settings.public_base_url = Some("https://home.example.test".into());
    settings.trusted_proxies =
        Arc::new(crate::http::trusted_proxy::TrustedProxies::parse_list("127.0.0.1/32").0);
    let (base, _server) = spawn_router_state_with_https(state, true).await;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let response = client
        .get(format!(
            "{base}/guest/s/default/?id=AA:BB:CC:11:22:33&url=https://elsewhere.invalid&ssid=other"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 303);
    assert_eq!(
        response.headers()["location"],
        "https://home.example.test/api/family/guest/default?id=aa%3Abb%3Acc%3A11%3A22%3A33"
    );
    assert!(!response.headers().contains_key("set-cookie"));
    let endpoint = base.strip_prefix("http://").unwrap().parse().unwrap();
    assert!(
        super::controller_portal::entry_reachable(endpoint, "https://home.example.test", "default")
            .await
    );
    assert!(
        !super::controller_portal::entry_reachable(
            endpoint,
            "https://wrong.example.test",
            "default"
        )
        .await
    );
    let secure = format!("{base}/api/family/guest/default?id=aa:bb:cc:11:22:33");
    assert_eq!(
        client.get(&secure).send().await.unwrap().status().as_u16(),
        426
    );
    assert_eq!(
        client
            .post(format!("{base}/guest/s/default/?id=aa:bb:cc:11:22:33"))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        426
    );
    assert_eq!(
        client
            .get(format!("{base}/guest/s/default/status"))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        426
    );

    let response = client
        .get(&secure)
        .header("x-forwarded-proto", "https")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 409);
    assert!(!response.headers().contains_key("set-cookie"));
    assert_eq!(
        client
            .get(format!("{base}/guest/s/default/?id=not-a-mac"))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        400
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM network_family_guest_entries")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    // A shared site name must not silently pick one Home.
    for label in ["First", "Second"] {
        sqlx::query("INSERT INTO network_households(name,family_portal_enabled,phone_network_scope) VALUES($1,true,$2)")
            .bind(label).bind(json!({"site_id":"default"})).execute(&pool).await.unwrap();
    }
    let response = client
        .get(&secure)
        .header("x-forwarded-proto", "https")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 409);
    assert!(!response.headers().contains_key("set-cookie"));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM network_family_guest_entries")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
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
    let portal_wifi_path = format!("{}/portal/wifi", controller_path(hid, cid));
    assert_eq!(http.get(&portal_wifi_path).await.0, 409);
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
    let (status, portal_wifi) = http.get(&portal_wifi_path).await;
    assert_eq!(status, 200, "{portal_wifi}");
    assert_eq!(
        portal_wifi["wifi"],
        json!([{"id":"fixture-wifi","label":"Family Wi-Fi","guest":null}])
    );
    assert_eq!(portal_wifi["scope_revision"], 1);
    let portal_preview = format!("{}/portal/preview", controller_path(hid, cid));
    let portal_body = json!({"expected_revision":choices["connection_revision"],"expected_scope_revision":1,"wifi_id":"fixture-wifi"});
    assert_eq!(
        http.post_no_csrf(&portal_preview, portal_body.clone())
            .await
            .0,
        403
    );
    let mut injected = portal_body;
    injected["ready"] = json!(true);
    assert_eq!(http.post(&portal_preview, injected).await.0, 422);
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

/// One vertical access attempt through real HTTP, verified controller TLS and
/// SQL storage. The prior parent-applied portal is an explicit fixture receipt;
/// this is not proof of production ingress or an actual OIDC browser login.
#[sqlx::test]
async fn family_wifi_confirm_is_scoped_journaled_and_parent_recoverable(pool: PgPool) {
    use vantyr_network_unifi::session_portal::{self, PortalReadiness, PortalTarget};
    let fake = FakeController::start(FakeControllerOptions {
        session: true,
        guest: true,
        ..Default::default()
    })
    .await;
    let custody = PrivateCustody::new();
    let store = Arc::new(ControllerCredentialStore::open_managed(custody.path(), &[]).unwrap());
    let local = PrivateCustody::new();
    let config = local.path().join("dns.json");
    std::fs::write(&config, b"{}").unwrap();
    let gid = Uuid::new_v4();
    let installation = super::local_appliance::LocalAppliance::open(
        local.path().join("state"),
        local.path(),
        Some("10.77.0.53".parse().unwrap()),
        Some(super::local_appliance::ExistingDns {
            gateway_id: gid,
            credential_id: Uuid::new_v4(),
            config_file: config,
        }),
    )
    .unwrap();
    let mut state = app_state_with_custody(pool.clone(), Some(store.clone()));
    let settings = &mut Arc::get_mut(&mut state).unwrap().settings;
    settings.public_base_url = Some("https://home.example.test".into());
    settings.trusted_proxies =
        Arc::new(crate::http::trusted_proxy::TrustedProxies::parse_list("127.0.0.1/32").0);
    let oidc = crate::auth::oidc::OidcConfig {
        issuer_url: "https://identity.example.test".into(),
        client_id: "owned-family".into(),
        client_secret: "owned-secret".into(),
        redirect_url: "https://home.example.test/api/auth/oidc/callback".into(),
        scopes: vec!["openid".into()],
        admin_group: None,
        operator_group: None,
        allowed_groups: vec![],
        auto_login: false,
    };
    let tag = crate::auth::secrets::sha256_hex_bytes(
        &serde_json::to_vec(&json!([
            oidc.issuer_url,
            oidc.client_id,
            oidc.client_secret,
            oidc.scopes,
            "https://home.example.test/api/family/callback"
        ]))
        .unwrap(),
    );
    settings.oidc = Some(oidc);
    Arc::get_mut(&mut state).unwrap().local_appliance = Some(Arc::new(installation));
    let owner = super::home_proxy_runtime::start_optional(
        Arc::downgrade(&state),
        state.home_web_protection.clone(),
        None,
    );
    tokio::task::yield_now().await;
    assert!(state.home_web_protection.wifi_cleanup_running());
    let (base, _server) = spawn_router_state(state.clone()).await;
    let admin = insert_user(&pool, "wifi-parent", "admin").await;
    let (token, csrf) = session_for(&pool, admin, "wifi-parent").await;
    let parent = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&parent, "Home").await;
    sqlx::query(
        "INSERT INTO network_gateways(id,household_id,kind,label) VALUES($1,$2,'dns','Owned DNS')",
    )
    .bind(gid)
    .bind(hid)
    .execute(&pool)
    .await
    .unwrap();
    let (status,connected)=parent.post(&controllers_path(hid),json!({"label":"Router","base_url":fake.base.strip_suffix(LOCAL_BASE_PATH).unwrap(),"auth_kind":"session","username":"fixture-parent","password":"fixture-session-password","site_allowlist":[SITE_A],"allow_hostname":true,"connect_ip":"127.0.0.1","trusted_ca_pem":fake.ca_pem})).await;
    assert_eq!(status, 200, "{connected}");
    let cid = Uuid::parse_str(connected["connection"]["id"].as_str().unwrap()).unwrap();
    let (_, choices) = parent
        .get(&format!(
            "{}/sites/{SITE_A}/phone-networks",
            controller_path(hid, cid)
        ))
        .await;
    let (status,saved)=parent.post(&format!("/api/network/households/{hid}/web-protection/home-network"),json!({"connection_id":cid,"site_id":SITE_A,"network_id":NETWORK,"expected_connection_revision":1,"expected_scope_revision":0,"candidate_fingerprint":choices["networks"][0]["fingerprint"],"approved":true})).await;
    assert_eq!(status, 200, "{saved}");
    let (status, family) = Http::send(
        parent
            .authed(
                reqwest::Method::PUT,
                &format!("/api/network/households/{hid}/family"),
            )
            .json(&json!({"enabled":true,"expected_revision":0})),
    )
    .await;
    assert_eq!(status, 200, "{family}");
    let person: Uuid = sqlx::query_scalar(
        "INSERT INTO network_persons(household_id,display_name) VALUES($1,'Child') RETURNING id",
    )
    .bind(hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    let device:Uuid=sqlx::query_scalar("INSERT INTO network_devices(canonical_key,label,device_type,household_id) VALUES('aabbcc112233','Child phone','phone',$1) RETURNING id").bind(hid).fetch_one(&pool).await.unwrap();
    sqlx::query("INSERT INTO network_assignments(household_id,person_id,device_id,role) VALUES($1,$2,$3,'member')").bind(hid).bind(person).bind(device).execute(&pool).await.unwrap();
    let member:Uuid=sqlx::query_scalar("INSERT INTO network_family_members(household_id,issuer,subject,display_name,person_id,approved_at) VALUES($1,'https://identity.example.test','owned-subject','Child',$2,clock_timestamp()) RETURNING id").bind(hid).bind(person).fetch_one(&pool).await.unwrap();
    let family_token = super::enroll_auth::new_secret();
    let family_csrf = super::enroll_auth::new_secret();
    sqlx::query("INSERT INTO network_family_sessions(token_hash,household_id,member_id,config_hash,csrf,expires_at) VALUES($1,$2,$3,$4,$5,clock_timestamp()+interval '8 hours')")
        .bind(super::enroll_auth::hash_secret(&family_token)).bind(hid).bind(member).bind(tag).bind(family_csrf.expose()).execute(&pool).await.unwrap();
    let browser = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap();
    let entry = browser
        .get(format!(
            "{base}/api/family/guest/{SITE_A}?id=aa:bb:cc:11:22:33"
        ))
        .header("x-forwarded-proto", "https")
        .send()
        .await
        .unwrap();
    assert_eq!(entry.status().as_u16(), 303);
    let guest_cookie = entry.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let cookies = format!(
        "{guest_cookie}; __Host-vantyr-family={}",
        family_token.expose()
    );
    let get = |path: &str| {
        browser
            .get(format!("{base}{path}"))
            .header("x-forwarded-proto", "https")
            .header("cookie", &cookies)
    };
    let post = |path: &str| {
        browser
            .post(format!("{base}{path}"))
            .header("x-forwarded-proto", "https")
            .header("cookie", &cookies)
            .header("origin", "https://home.example.test")
            .header("x-csrf-token", family_csrf.expose())
    };
    let (status, entry) = Http::send(get("/api/family/wifi")).await;
    assert_eq!(status, 200, "{entry}");
    assert_eq!(entry["device_id"], json!(device));
    assert_eq!(entry["access_minutes"], 60);
    let (status, _) = Http::send(
        browser
            .post(format!("{base}/api/family/wifi/preview"))
            .header("x-forwarded-proto", "https")
            .header("cookie", &cookies)
            .header("origin", "https://home.example.test"),
    )
    .await;
    assert_eq!(status, 403);
    assert_eq!(
        Http::send(post("/api/family/wifi/preview")).await.0,
        409,
        "no parent-applied portal, no grant preview"
    );
    let mut tx = pool.begin().await.unwrap();
    let row = controller_db::find_connection(&mut tx, hid, cid)
        .await
        .unwrap()
        .unwrap();
    tx.commit().await.unwrap();
    let client = super::controller_service::stored_session(&row, &store).unwrap();
    let plan = session_portal::preview_with_preauthorization(
        &client,
        SITE_A,
        NETWORK,
        "fixture-wifi",
        &PortalTarget::new("10.77.0.53".parse().unwrap(), "https://home.example.test").unwrap(),
        PortalReadiness {
            local_bootstrap_reachable: true,
            family_signin_ready: true,
            provider_preauthorization_ready: true,
            authority_closure_ready: true,
        },
        &["10.77.0.53".parse().unwrap()],
        Utc::now(),
    )
    .await
    .unwrap();
    assert_eq!(plan.changes.len(), 3);
    // The parent approval/sign-in readiness remains an explicit fixture. The
    // actual verified SDK wire apply establishes the new owned allowance here.
    assert_eq!(
        session_portal::PortalExecutor::new(&client)
            .apply(&plan, Utc::now())
            .await
            .unwrap()
            .state,
        vantyr_network_unifi::RemoteState::AppliedAndVerified
    );
    assert_eq!(
        fake.guest_settings.lock().unwrap()["allowed_subnet_1"],
        "10.77.0.53/32"
    );
    let plan=session_portal::bind_signin_destinations(plan,serde_json::to_string(&json!({"app":"https://home.example.test","identity_provider":"https://identity.example.test","addresses":["10.77.0.53"]})).unwrap()).unwrap();
    let plan = session_portal::bind_scope_revision(plan, 1).unwrap();
    client.logout().await.unwrap();
    let portal_id = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    controller_db::insert_plan(
        &mut tx,
        portal_id,
        hid,
        cid,
        1,
        &serde_json::to_value(&plan).unwrap(),
        &plan.fingerprint,
        plan.expires_at,
        Some(admin),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    insert_operation(&pool, hid, cid, portal_id, "applied_verified").await;
    let (status, portal_history) = parent
        .get(&format!("{}/portal/plans", controller_path(hid, cid)))
        .await;
    assert_eq!(status, 200, "{portal_history}");
    assert_eq!(portal_history["plans"][0]["id"], json!(portal_id));
    let (status, review) = Http::send(post("/api/family/wifi/preview")).await;
    assert_eq!(status, 200, "{review}");
    assert_eq!(review["device_id"], json!(device));
    assert_eq!(review["minutes"], 60);
    let pid = Uuid::parse_str(review["plan_id"].as_str().unwrap()).unwrap();
    let request = Uuid::new_v4();
    let body = json!({"plan_id":pid,"expected_revision":review["revision"],"request_id":request,"approved":true});
    let mut no = body.clone();
    no["approved"] = json!(false);
    assert_eq!(
        Http::send(post("/api/family/wifi/connect").json(&no))
            .await
            .0,
        400
    );
    let (status, result) = Http::send(post("/api/family/wifi/connect").json(&body)).await;
    assert_eq!(status, 200, "{result}");
    assert_eq!(result["operation"]["state"], "applied_verified");
    assert!(*fake.guest_authorized.lock().unwrap());
    let (status, replayed) = Http::send(post("/api/family/wifi/connect").json(&body)).await;
    assert_eq!(status, 200, "{replayed}");
    assert_eq!(result, replayed);
    assert_eq!(fake.count("POST", "/cmd/stamgr"), 1);
    let history = format!("{}/wifi-access", controller_path(hid, cid));
    let (status, rows) = parent.get(&history).await;
    assert_eq!(status, 200, "{rows}");
    assert_eq!(rows["plans"][0]["device_label"], "Child phone");
    assert!(rows["plans"][0].get("plan").is_none());
    let (_, legacy) = parent
        .get(&format!("{}/plans", controller_path(hid, cid)))
        .await;
    assert!(!legacy["plans"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["id"] == json!(pid)));
    // Router configuration cannot be removed while an issued grant is open.
    assert_eq!(
        Http::send(
            parent
                .authed(
                    reqwest::Method::PATCH,
                    &format!("{}/sites", controller_path(hid, cid))
                )
                .json(&json!({"expected_revision":1,"site_ids":[]}))
        )
        .await
        .0,
        409
    );
    assert_eq!(
        parent
            .post(
                &format!("{}/rollback", controller_path(hid, cid)),
                json!({"plan_id":portal_id,"request_id":Uuid::new_v4(),"approved":true})
            )
            .await
            .0,
        409,
        "portal access stays while issued phone access needs recovery"
    );
    let (status, stored) = parent
        .get(&format!("{}/plans/{portal_id}", controller_path(hid, cid)))
        .await;
    assert_eq!(status, 200, "{stored}");
    assert_eq!(stored["plan"]["changes"].as_array().unwrap().len(), 3);
    let count_before: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM network_controller_operations WHERE household_id=$1",
    )
    .bind(hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    let recovery = format!("{history}/{pid}");
    let (status,checked)=parent.post(&format!("{recovery}/verify"),json!({"request_id":Uuid::new_v4(),"expected_revision":result["revision"],"approved":false})).await;
    assert_eq!(status, 200, "{checked}");
    assert_eq!(checked["operation"]["state"], "already_applied");
    let rollback = json!({"request_id":Uuid::new_v4(),"expected_revision":checked["revision"],"approved":true});
    assert_eq!(
        parent
            .post_no_csrf(&format!("{recovery}/revoke"), rollback.clone())
            .await
            .0,
        403
    );
    let (status, revoked) = parent
        .post(&format!("{recovery}/revoke"), rollback.clone())
        .await;
    assert_eq!(status, 200, "{revoked}");
    assert_eq!(revoked["operation"]["state"], "restored_verified");
    assert!(!*fake.guest_authorized.lock().unwrap());
    assert_eq!(
        parent.post(&format!("{recovery}/revoke"), rollback).await,
        (200, revoked.clone())
    );
    assert_eq!(
        fake.count("POST", "/cmd/stamgr"),
        2,
        "one grant and one explicit revoke; no replay write"
    );
    // A new sign-in replaces the closed latest record, not configuration history.
    let (status, review2) = Http::send(post("/api/family/wifi/preview")).await;
    assert_eq!(status, 200, "{review2}");
    assert_ne!(review2["plan_id"], review["plan_id"]);
    let body2 = json!({"plan_id":review2["plan_id"],"expected_revision":review2["revision"],"request_id":Uuid::new_v4(),"approved":true});
    let (status, granted2) = Http::send(post("/api/family/wifi/connect").json(&body2)).await;
    assert_eq!(status, 200, "{granted2}");
    assert_eq!(parent.post(&format!("{recovery}/revoke"),json!({"request_id":Uuid::new_v4(),"expected_revision":revoked["revision"],"approved":true})).await.0,409,"closed old review cannot revoke new access");
    assert_eq!(fake.count("POST", "/cmd/stamgr"), 3);
    let count_after: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM network_controller_operations WHERE household_id=$1",
    )
    .bind(hid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        count_before, count_after,
        "phone logins do not accumulate router configuration operations"
    );
    let latest: i64 =
        sqlx::query_scalar("SELECT count(*) FROM network_family_wifi_access WHERE household_id=$1")
            .bind(hid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(latest, 1);
    // Parent revocation triggers one automatic closure with proxy disabled.
    // The simulated router applies it but loses its reply. Never repeat it.
    *fake.guest_revoke_ambiguous.lock().unwrap() = true;
    sqlx::query("UPDATE network_family_members SET revoked_at=clock_timestamp(),revision=revision+1 WHERE id=$1").bind(member).execute(&pool).await.unwrap();
    assert_eq!(
        Http::send(post("/api/family/wifi/connect").json(&body2))
            .await
            .0,
        401
    );
    tokio::time::timeout(Duration::from_secs(15),async{
        loop{
            let pending:bool=sqlx::query_scalar("SELECT state='uncertain' AND auto_close_attempted FROM network_family_wifi_access WHERE household_id=$1").bind(hid).fetch_one(&pool).await.unwrap();
            if pending{break;}tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }).await.unwrap();
    assert!(!*fake.guest_authorized.lock().unwrap());
    assert_eq!(fake.count("POST", "/cmd/stamgr"), 4);
    let id2 = review2["plan_id"].as_str().unwrap();
    let (_, rows) = parent.get(&history).await;
    let pending = &rows["plans"][0];
    assert_eq!(parent.post(&format!("{history}/{id2}/revoke"),json!({"expected_revision":pending["revision"],"request_id":Uuid::new_v4(),"approved":true})).await.0,409);
    let (status,checked2)=parent.post(&format!("{history}/{id2}/verify"),json!({"expected_revision":pending["revision"],"request_id":Uuid::new_v4(),"approved":false})).await;
    assert_eq!(status, 200, "{checked2}");
    assert_eq!(checked2["operation"]["state"], "already_restored");
    assert_eq!(
        fake.count("POST", "/cmd/stamgr"),
        4,
        "Check only reads, never repeats the unknown command"
    );
    // Restoring approval permits a new reviewed grant, then removing just the
    // exact device assignment also causes a confirmed automatic closure.
    sqlx::query("UPDATE network_family_members SET revoked_at=NULL WHERE id=$1")
        .bind(member)
        .execute(&pool)
        .await
        .unwrap();
    *fake.guest_revoke_ambiguous.lock().unwrap() = false;
    let (status, review3) = Http::send(post("/api/family/wifi/preview")).await;
    assert_eq!(status, 200, "{review3}");
    let (status,granted3)=Http::send(post("/api/family/wifi/connect").json(&json!({"plan_id":review3["plan_id"],"expected_revision":review3["revision"],"request_id":Uuid::new_v4(),"approved":true}))).await;
    assert_eq!(status, 200, "{granted3}");
    sqlx::query(
        "UPDATE network_assignments SET active=false WHERE household_id=$1 AND device_id=$2",
    )
    .bind(hid)
    .bind(device)
    .execute(&pool)
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(15),async{loop{
        let closed:bool=sqlx::query_scalar("SELECT closed_at IS NOT NULL AND auto_close_attempted FROM network_family_wifi_access WHERE household_id=$1").bind(hid).fetch_one(&pool).await.unwrap();
        if closed{break;}tokio::time::sleep(Duration::from_millis(30)).await;
    }}).await.unwrap();
    assert!(!*fake.guest_authorized.lock().unwrap());
    assert_eq!(fake.count("POST", "/cmd/stamgr"), 6);
    // Recovery is the real parent HTTP path over the stored three-change plan.
    let (status, restored) = parent
        .post(
            &format!("{}/rollback", controller_path(hid, cid)),
            json!({"plan_id":portal_id,"request_id":Uuid::new_v4(),"approved":true}),
        )
        .await;
    assert_eq!(status, 200, "{restored}");
    assert_eq!(restored["operation"]["state"], "restored_verified");
    assert_eq!(fake.guest_settings.lock().unwrap()["allowed_subnet_1"], "");
    assert_eq!(
        fake.guest_settings.lock().unwrap()["unrelated_setting"],
        "keep"
    );
    owner.stop().await;
    assert!(!state.home_web_protection.wifi_cleanup_running());
}

/// Real parent routes, current session/CSRF, private PostgreSQL and verified
/// controller TLS. Only this fixture's disabled WLAN is created; no live router.
#[sqlx::test]
async fn parent_prepared_wifi_selection_keeps_keys_private_and_recovers_exact_ids(pool: PgPool) {
    let address = if_addrs::get_if_addrs()
        .unwrap()
        .into_iter()
        .find_map(|i| match i.ip() {
            IpAddr::V4(ip) if ip.is_private() => Some(ip),
            _ => None,
        })
        .expect("owned DNS fixture needs a local private IPv4 interface");
    let dns = vantyr_network_dns::DnsServer::start(vantyr_network_dns::Config::parse(json!({
        "household_id":Uuid::new_v4(),"policy_revision":1,
        "bind":{"address":address,"port":0,"allow_non_loopback":true},
        "local_zones":{"example.org.":[{"type":"a","name":"example.org.","ttl":30,"addr":"192.0.2.10"}]},
        "profiles":{"fixture":[{"effect":"allow","match":{"type":"exact","value":"example.org"},"reason":"owned fixture"}]},
        "default_device_profile":"fixture","devices":[]
    }).to_string().as_bytes()).unwrap()).await.unwrap();
    let fake = FakeController::start(FakeControllerOptions {
        session: true,
        creation: true,
        ..Default::default()
    })
    .await;
    {
        let mut network = fake.document.lock().unwrap();
        network["dhcpd_dns_enabled"] = json!(true);
        network["dhcpd_dns_1"] = json!(address.to_string());
    }
    let custody = PrivateCustody::new();
    let store = Arc::new(ControllerCredentialStore::open_managed(custody.path(), &[]).unwrap());
    let local = PrivateCustody::new();
    let config = local.path().join("dns.json");
    std::fs::write(&config, b"{}").unwrap();
    let gid = Uuid::new_v4();
    let installation = super::local_appliance::LocalAppliance::open(
        local.path().join("state"),
        local.path(),
        Some(address.into()),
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
    let admin = insert_user(&pool, "creation-parent", "admin").await;
    let (token, csrf) = session_for(&pool, admin, "creation-parent").await;
    let parent = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&parent, "Home").await;
    sqlx::query(
        "INSERT INTO network_gateways(id,household_id,kind,label) VALUES($1,$2,'dns','Owned DNS')",
    )
    .bind(gid)
    .bind(hid)
    .execute(&pool)
    .await
    .unwrap();
    let (status,connected)=parent.post(&controllers_path(hid),json!({"label":"Router","base_url":fake.base.strip_suffix(LOCAL_BASE_PATH).unwrap(),"auth_kind":"session","username":"fixture-parent","password":"fixture-session-password","site_allowlist":[SITE_A],"allow_hostname":true,"connect_ip":"127.0.0.1","trusted_ca_pem":fake.ca_pem})).await;
    assert_eq!(status, 200, "{connected}");
    let cid = Uuid::parse_str(connected["connection"]["id"].as_str().unwrap()).unwrap();
    let path = format!("{}/provisioning", controller_path(hid, cid));
    let (status, choices) = parent
        .post(
            &format!("{path}/choices"),
            json!({"site_id":SITE_A,"expected_revision":1}),
        )
        .await;
    assert_eq!(status, 200, "{choices}");
    assert_eq!(choices["networks"][0]["dns_ready"], true);
    let (status,preview)=parent.post(&format!("{path}/preview"),json!({"site_id":SITE_A,"expected_revision":1,"draft":{
        "network":{"mode":"existing","network_id":NETWORK},"wifi":{"name":"Family prepared","user_group_id":"fixture-group","wlan_group_id":"fixture-group","ap_group_ids":["fixture-group"]}
    }})).await;
    assert_eq!(status, 200, "{preview}");
    assert_eq!(fake.count("POST", "/add/wlanconf"), 0);
    let pid = Uuid::parse_str(preview["plan_id"].as_str().unwrap()).unwrap();
    let encrypted:Vec<u8>=sqlx::query_scalar("SELECT wifi_key_ciphertext FROM network_controller_creations WHERE household_id=$1 AND connection_id=$2 AND plan_id=$3").bind(hid).bind(cid).bind(pid).fetch_one(&pool).await.unwrap();
    let scope = controller_custody::WifiKeyScope {
        household_id: hid,
        connection_id: cid,
        plan_id: pid,
    };
    let key = store.unseal_wifi_key(scope, &encrypted).unwrap();
    assert!(store
        .unseal_wifi_key(
            controller_custody::WifiKeyScope {
                plan_id: Uuid::new_v4(),
                ..scope
            },
            &encrypted
        )
        .is_err());
    let password = std::str::from_utf8(key.expose()).unwrap();
    assert!(!preview.to_string().contains(password));
    let request = Uuid::new_v4();
    assert_eq!(
        parent
            .post(
                &format!("{path}/prepare"),
                json!({"plan_id":pid,"request_id":request,"approved":false})
            )
            .await
            .0,
        400
    );
    let approved = json!({"plan_id":pid,"request_id":request,"approved":true});
    let (status, receipt) = parent
        .post(&format!("{path}/prepare"), approved.clone())
        .await;
    assert_eq!(status, 200, "{receipt}");
    assert_eq!(receipt["stage"], "prepared");
    assert_eq!(
        parent.post(&format!("{path}/prepare"), approved).await.0,
        200
    );
    assert_eq!(fake.count("POST", "/add/wlanconf"), 1);
    {
        let wifi = fake.created_wifi.lock().unwrap();
        let wifi = wifi.as_ref().unwrap();
        assert_eq!(wifi["enabled"], false);
        assert_eq!(wifi["is_guest"], false);
        assert!(wifi["x_passphrase"].as_str() == Some(password));
    }
    let (status,saved)=parent.post(&format!("{path}/select"),json!({"plan_id":pid,"expected_connection_revision":1,"expected_scope_revision":0,"approved":true})).await;
    assert_eq!(status, 200, "{saved}");
    assert_eq!(
        saved["scope"]["network"]["creation_plan_id"],
        pid.to_string()
    );
    let revision = saved["scope"]["revision"].as_i64().unwrap();
    let selection = json!({"plan_id":pid,"expected_connection_revision":1,"expected_scope_revision":revision,"approved":true});
    assert_eq!(
        parent
            .post(&format!("{path}/select"), selection.clone())
            .await
            .1["scope"]["revision"],
        revision
    );
    let (status, join) = parent
        .post(
            &format!("{path}/{pid}/join"),
            json!({"expected_scope_revision":revision}),
        )
        .await;
    assert_eq!(status, 409);
    assert!(!join.to_string().contains(password));
    fake.created_wifi.lock().unwrap().as_mut().unwrap()["client_isolation"] = json!(true);
    assert_eq!(
        parent.post(&format!("{path}/select"), selection).await.0,
        409
    );
    fake.created_wifi.lock().unwrap().take();
    let (status, recovered) = parent
        .post(
            &format!("{path}/check"),
            json!({"plan_id":pid,"request_id":Uuid::new_v4()}),
        )
        .await;
    assert_eq!(status, 200, "{recovered}");
    assert_eq!(recovered["stage"], "recovered");
    assert_eq!(fake.count("POST", "/add/wlanconf"), 1);
    for url in [format!("{path}/plans"), format!("{path}/{pid}")] {
        let (status, view) = parent.get(&url).await;
        assert_eq!(status, 200);
        assert!(!view.to_string().contains(password));
    }
    let (status,reserved)=parent.post(&format!("{path}/preview"),json!({"site_id":SITE_A,"expected_revision":1,"draft":{
        "network":{"mode":"new","settings":{"name":"Family absent","gateway_cidr":"192.168.2.1/24","vlan_id":2,"dhcp_start":"192.168.2.20","dhcp_end":"192.168.2.240"}},
        "wifi":{"name":"Family absent Wi-Fi","user_group_id":"fixture-group","wlan_group_id":"fixture-group","ap_group_ids":["fixture-group"]}
    }})).await;
    assert_eq!(status, 409, "{reserved}");
    assert_eq!(reserved["code"], "controller_subnet_reserved");
    let (status,preview)=parent.post(&format!("{path}/preview"),json!({"site_id":SITE_A,"expected_revision":1,"draft":{
        "network":{"mode":"new","settings":{"name":"Family absent","gateway_cidr":"192.168.3.1/24","vlan_id":2,"dhcp_start":"192.168.3.20","dhcp_end":"192.168.3.240"}},
        "wifi":{"name":"Family absent Wi-Fi","user_group_id":"fixture-group","wlan_group_id":"fixture-group","ap_group_ids":["fixture-group"]}
    }})).await;
    assert_eq!(status, 200, "{preview}");
    assert!(!preview.to_string().contains("never-project-vpn-secret"));
    let missing = Uuid::parse_str(preview["plan_id"].as_str().unwrap()).unwrap();
    // Model a lost network reply with no usable ID. Check must read only and
    // refuse any resource conflict rather than guess ownership from a name.
    sqlx::query("UPDATE network_controller_creations SET stage='network_uncertain' WHERE household_id=$1 AND connection_id=$2 AND plan_id=$3")
        .bind(hid).bind(cid).bind(missing).execute(&pool).await.unwrap();
    let original_name = fake.document.lock().unwrap()["name"].clone();
    fake.document.lock().unwrap()["name"] = json!("Family absent");
    assert_eq!(
        parent
            .post(
                &format!("{path}/check"),
                json!({"plan_id":missing,"request_id":Uuid::new_v4()})
            )
            .await
            .0,
        503
    );
    fake.document.lock().unwrap()["name"] = original_name;
    let (status, recovered) = parent
        .post(
            &format!("{path}/check"),
            json!({"plan_id":missing,"request_id":Uuid::new_v4()}),
        )
        .await;
    assert_eq!(status, 200, "{recovered}");
    assert_eq!(recovered["stage"], "recovered");
    assert!(recovered["network_id"].is_null() && recovered["wifi_id"].is_null());
    assert_eq!(fake.count("POST", "/rest/networkconf"), 0);
    assert_eq!(fake.count("POST", "/add/wlanconf"), 1);
    dns.stop().await;
}

/// Parent HTTP/session/CSRF + private PostgreSQL + verified controller TLS.
/// Resolver answers come from the owned home DNS, not public DNS or server NSS.
#[sqlx::test]
async fn parent_network_access_is_reviewed_journaled_scoped_and_recoverable(pool: PgPool) {
    let address = fixture_service_address();
    let dns_config = json!({
        "household_id":Uuid::new_v4(),"policy_revision":1,
        "bind":{"address":address,"port":0,"allow_non_loopback":true},
        "local_zones":{
            "home.example.test.":[{"type":"a","name":"home.example.test.","ttl":30,"addr":address}],
            "identity.example.test.":[{"type":"a","name":"identity.example.test.","ttl":30,"addr":address}]
        },
        "profiles":{"fixture":[{"effect":"allow","match":{"type":"suffix","value":"example.test"},"reason":"owned fixture"}]},
        "default_device_profile":"fixture","devices":[]
    });
    let dns = vantyr_network_dns::DnsServer::start(
        vantyr_network_dns::Config::parse(dns_config.to_string().as_bytes()).unwrap(),
    )
    .await
    .unwrap();
    let fake = FakeController::start(FakeControllerOptions {
        session: true,
        guest: true,
        firewall: true,
        ..Default::default()
    })
    .await;
    let custody = PrivateCustody::new();
    let store = Arc::new(ControllerCredentialStore::open_managed(custody.path(), &[]).unwrap());
    let local = PrivateCustody::new();
    let config = local.path().join("dns.json");
    std::fs::write(&config, b"{}").unwrap();
    let gateway = Uuid::new_v4();
    let installation = super::local_appliance::LocalAppliance::open(
        local.path().join("state"),
        local.path(),
        Some(address.into()),
        Some(super::local_appliance::ExistingDns {
            gateway_id: gateway,
            credential_id: Uuid::new_v4(),
            config_file: config,
        }),
    )
    .unwrap()
    .with_planning_test_port(dns.bind_addr().port());
    let personal_file = local.path().join("personal-wifi.json");
    let personal_config = |home: Uuid| {
        json!({"version":1,"home_id":home,"wifi_id":"fixture-wifi","network_id":NETWORK,
        "server_name":"wifi.home.example.test","listen_address":"192.168.40.30","port":1812,"nas_addresses":["192.168.40.4"],
        "certificate_expires_at":Utc::now()+chrono::Duration::days(90),"ca_pem":fake.ca_pem,"nas_secret":"ab".repeat(32)})
    };
    std::fs::write(&personal_file, personal_config(Uuid::new_v4()).to_string()).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&personal_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let mut state = app_state_with_custody(pool.clone(), Some(store));
    let settings = &mut Arc::get_mut(&mut state).unwrap().settings;
    settings.public_base_url = Some("https://home.example.test".into());
    settings.oidc = Some(crate::auth::oidc::OidcConfig {
        issuer_url: "https://identity.example.test".into(),
        client_id: "fixture".into(),
        client_secret: "fixture".into(),
        redirect_url: "https://home.example.test/api/auth/oidc/callback".into(),
        scopes: vec!["openid".into()],
        admin_group: None,
        operator_group: None,
        allowed_groups: vec![],
        auto_login: false,
    });
    Arc::get_mut(&mut state).unwrap().local_appliance = Some(Arc::new(installation));
    Arc::get_mut(&mut state).unwrap().personal_wifi = Some(Arc::new(
        super::controller_enterprise_runtime::Service::open(personal_file.clone()).unwrap(),
    ));
    let (base, _server) = spawn_router_state(state).await;
    let admin = insert_user(&pool, "access-parent", "admin").await;
    let (token, csrf) = session_for(&pool, admin, "access-parent").await;
    let parent = Http::new(&base, token, csrf);
    let hid = bootstrap_as(&parent, "Home").await;
    std::fs::write(&personal_file, personal_config(hid).to_string()).unwrap();
    sqlx::query(
        "INSERT INTO network_gateways(id,household_id,kind,label) VALUES($1,$2,'dns','Owned DNS')",
    )
    .bind(gateway)
    .bind(hid)
    .execute(&pool)
    .await
    .unwrap();
    let (status, connected) = parent
        .post(
            &controllers_path(hid),
            json!({"label":"Router",
        "base_url":fake.base.strip_suffix(LOCAL_BASE_PATH).unwrap(),"auth_kind":"session",
        "username":"fixture-parent","password":"fixture-session-password","site_allowlist":[SITE_A],
        "allow_hostname":true,"connect_ip":"127.0.0.1","trusted_ca_pem":fake.ca_pem}),
        )
        .await;
    assert_eq!(status, 200, "{connected}");
    let cid = Uuid::parse_str(connected["connection"]["id"].as_str().unwrap()).unwrap();
    let path = controller_path(hid, cid);
    let (status, choices) = parent
        .get(&format!("{path}/sites/{SITE_A}/phone-networks"))
        .await;
    assert_eq!(status, 200, "{choices}");
    let (status,saved)=parent.post(&format!("/api/network/households/{hid}/web-protection/home-network"),json!({
        "connection_id":cid,"site_id":SITE_A,"network_id":NETWORK,"expected_connection_revision":1,
        "expected_scope_revision":0,"candidate_fingerprint":choices["networks"][0]["fingerprint"],"approved":true})).await;
    assert_eq!(status, 200, "{saved}");
    let (status, personal) = parent.get(&format!("{path}/enterprise/options")).await;
    assert_eq!(status, 200, "{personal}");
    assert_eq!(personal["connection_revision"], 1);
    assert_eq!(personal["scope_revision"], 1);
    assert_eq!(personal["wifi"][0]["access_points"][0]["id"], "fixture-ap");
    assert_eq!(personal["wifi"][0]["issues"], json!([]));
    for private in [
        "private-enterprise-old-psk",
        "private-enterprise-radius",
        "private-enterprise-key",
        "private-enterprise-ssh",
    ] {
        assert!(!personal.to_string().contains(private));
    }
    let access = format!("{path}/access");
    let preview = json!({"expected_revision":1,"expected_scope_revision":1});
    assert_eq!(
        parent
            .post_no_csrf(&format!("{access}/preview"), preview.clone())
            .await
            .0,
        403
    );
    let (status, review) = parent.post(&format!("{access}/preview"), preview).await;
    assert_eq!(status, 200, "{review}");
    assert_eq!(review["client_verification"], "pending");
    assert_eq!(review["plan"]["exceptions"].as_array().unwrap().len(), 4);
    assert_eq!(fake.count("POST", "/firewall-policies"), 0);
    assert_eq!(
        parent.get(&format!("{path}/plans")).await.1["plans"],
        json!([]),
        "access plans do not appear as DNS plans"
    );
    let pid = Uuid::parse_str(review["plan_id"].as_str().unwrap()).unwrap();
    let request = json!({"plan_id":pid,"request_id":Uuid::new_v4(),"approved":true});
    let mut unapproved = request.clone();
    unapproved["approved"] = json!(false);
    assert_eq!(
        parent.post(&format!("{access}/apply"), unapproved).await.0,
        400
    );
    // A changed home-DNS answer invalidates the reviewed destinations before any write.
    let mut changed = dns_config.clone();
    changed["policy_revision"] = json!(2);
    changed["local_zones"]["identity.example.test."][0]["addr"] = json!("192.0.2.55");
    dns.reload(changed.to_string().as_bytes(), Utc::now())
        .unwrap();
    let mut drift = request.clone();
    drift["request_id"] = json!(Uuid::new_v4());
    let (status, rejected) = parent.post(&format!("{access}/apply"), drift).await;
    assert_eq!(status, 200, "{rejected}");
    assert_eq!(rejected["state"], "rejected");
    assert_eq!(fake.count("POST", "/firewall-policies"), 0);
    let mut restored_dns = dns_config.clone();
    restored_dns["policy_revision"] = json!(3);
    dns.reload(restored_dns.to_string().as_bytes(), Utc::now())
        .unwrap();
    let (status, applied) = parent
        .post(&format!("{access}/apply"), request.clone())
        .await;
    assert_eq!(status, 200, "{applied}");
    assert_eq!(applied["state"], "applied_verified");
    assert_eq!(fake.count("POST", "/firewall-policies"), 4);
    let enterprise = format!("{path}/enterprise");
    let personal_preview = json!({"expected_revision":1,"expected_scope_revision":1});
    assert_eq!(
        parent
            .post_no_csrf(&format!("{enterprise}/preview"), personal_preview.clone())
            .await
            .0,
        403
    );
    let (status, personal_review) = parent
        .post(&format!("{enterprise}/preview"), personal_preview.clone())
        .await;
    assert_eq!(status, 200, "{personal_review}");
    assert_eq!(personal_review["phone_verification"], "pending");
    let private_id = Uuid::parse_str(personal_review["plan_id"].as_str().unwrap()).unwrap();
    let (public,cipher):(Value,Vec<u8>)=sqlx::query_as("SELECT p.body,e.backup_ciphertext FROM network_controller_plans p JOIN network_controller_enterprise_changes e ON e.plan_id=p.id AND e.household_id=p.household_id AND e.connection_id=p.connection_id WHERE p.id=$1").bind(private_id).fetch_one(&pool).await.unwrap();
    assert!(!public.to_string().contains("private-enterprise-old-psk"));
    assert!(!public.to_string().contains(&"ab".repeat(32)));
    assert!(!cipher
        .windows(26)
        .any(|w| w == b"private-enterprise-old-psk"));
    let personal_request =
        json!({"plan_id":private_id,"request_id":Uuid::new_v4(),"approved":true});
    let (status, switched) = parent
        .post(&format!("{enterprise}/apply"), personal_request.clone())
        .await;
    assert_eq!(status, 200, "{switched}");
    assert_eq!(switched["state"], "applied_verified");
    assert_eq!(fake.count("POST", "/rest/radiusprofile"), 1);
    assert_eq!(
        parent
            .post(&format!("{enterprise}/apply"), personal_request)
            .await
            .0,
        200
    );
    assert_eq!(
        fake.count("POST", "/rest/radiusprofile"),
        1,
        "A repeated request must not create another provider"
    );
    assert_eq!(
        parent
            .post(&format!("{enterprise}/preview"), personal_preview)
            .await
            .0,
        409
    );
    assert_eq!(
        parent.delete(&path).await.0,
        409,
        "Router deletion must preserve personal Wi-Fi recovery"
    );
    assert_eq!(
        parent
            .post(
                &format!("{access}/recover"),
                json!({"plan_id":pid,"request_id":Uuid::new_v4(),"approved":true})
            )
            .await
            .0,
        409,
        "Keep required access until personal sign-in is restored"
    );
    let (status, unswitched) = parent
        .post(
            &format!("{enterprise}/recover"),
            json!({"plan_id":private_id,"request_id":Uuid::new_v4(),"approved":true}),
        )
        .await;
    assert_eq!(status, 200, "{unswitched}");
    assert_eq!(unswitched["state"], "restored_verified");
    assert_eq!(fake.count("DELETE", "/rest/radiusprofile/"), 1);
    assert_eq!(
        parent.get(&format!("{path}/plans")).await.1["plans"],
        json!([]),
        "Secret-free personal reviews have their own history"
    );

    assert_eq!(
        parent.post(&format!("{access}/apply"), request).await.1["operation_id"],
        applied["operation_id"]
    );
    assert_eq!(fake.count("POST", "/firewall-policies"), 4);
    let journal:Value=sqlx::query_scalar("SELECT journal FROM network_controller_firewall_changes WHERE household_id=$1 AND connection_id=$2 AND plan_id=$3")
        .bind(hid).bind(cid).bind(pid).fetch_one(&pool).await.unwrap();
    assert_eq!(journal["applied"], true);
    assert!(journal["rules"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["semantic_fingerprint"].is_string()));
    assert_eq!(
        parent.delete(&path).await.0,
        409,
        "retain recovery authority while owned rules exist"
    );
    // Model process loss after durable effects, then read/recover with a fresh app/custody instance.
    sqlx::query("UPDATE network_controller_operations SET state='running',finished_at=NULL,started_at=clock_timestamp()-interval '2 minutes',lease_expires_at=clock_timestamp()-interval '1 second' WHERE household_id=$1 AND connection_id=$2 AND id=$3")
        .bind(hid).bind(cid).bind(Uuid::parse_str(applied["operation_id"].as_str().unwrap()).unwrap()).execute(&pool).await.unwrap();
    drop(_server);
    let fresh_store =
        Arc::new(ControllerCredentialStore::open_managed(custody.path(), &[]).unwrap());
    let (base, _restarted) = spawn_router(pool.clone(), Some(fresh_store)).await;
    let parent = Http::new(&base, parent.token.clone(), parent.csrf.clone());
    let (status, history) = parent.get(&access).await;
    assert_eq!(status, 200, "{history}");
    assert_eq!(history["reviews"][0]["state"], "uncertain");
    assert_eq!(
        fake.count("POST", "/firewall-policies"),
        4,
        "refresh only reconciles local operation status"
    );
    // Existing admin in another home cannot see or mutate this connection.
    let stranger = insert_user(&pool, "access-other-parent", "admin").await;
    let (token, csrf) = session_for(&pool, stranger, "access-other-parent").await;
    let other = Http::new(&base, token, csrf);
    let other_home = insert_household(&pool).await;
    assert_ne!(other_home, hid);
    assert_eq!(
        other.get(&format!("{path}/enterprise/options")).await.0,
        403
    );
    assert_eq!(other.get(&access).await.0, 403);
    let recovery = json!({"plan_id":pid,"request_id":Uuid::new_v4(),"approved":true});
    assert_eq!(
        other
            .post(&format!("{access}/recover"), recovery.clone())
            .await
            .0,
        403
    );
    let (status, restored) = parent
        .post(&format!("{access}/recover"), recovery.clone())
        .await;
    assert_eq!(status, 200, "{restored}");
    assert_eq!(restored["state"], "restored_verified");
    assert_eq!(fake.count("DELETE", "/firewall-policies/"), 4);
    assert_eq!(
        parent.post(&format!("{access}/recover"), recovery).await.0,
        200
    );
    assert_eq!(fake.count("DELETE", "/firewall-policies/"), 4);
    let policies = fake.firewall_policies.lock().unwrap().clone();
    assert_eq!(policies.len(), 2);
    assert!(policies
        .iter()
        .all(|r| r["_id"].as_str().unwrap().starts_with("existing-")));
    dns.stop().await;
}
