//! Worker-side Stage B DNS-management consumer against a real verified local
//! HTTPS mock implementing the wire DTOs, real UDP/TCP DNS and durable disk.
//! No server crate code is linked; no live provider is contacted.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{serve::Listener, Json, Router};
use chrono::{DateTime, Utc};
use hickory_server::proto::op::{
    Edns, Message, MessageType, Metadata, OpCode, Query, ResponseCode,
};
use hickory_server::proto::rr::rdata::{A as AData, AAAA as AaaaData};
use hickory_server::proto::rr::{Name as DnsName, RData, Record, RecordType};
use http_body_util::{BodyExt, Empty};
use hyper::body::Bytes;
use hyper::client::conn::http1::handshake;
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, KeyUsagePurpose};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::ServerConfig;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream, UdpSocket};
use tokio_rustls::TlsAcceptor;
use uuid::Uuid;
use vantyr_network_dns::config::{YouTubeSafeSearch, MAX_NAME_LEN};
use vantyr_network_dns::{
    config_digest, CacheSettingsDto, Config, DenySettingsDto, DnsServer, DownloadState,
    DurableOptions, EventQueue, ListFormatDto, ListFormatSpec, ManagementClient, ManagementConfig,
    ManagementOptions, ManagementWorker, RuntimeSettingsDto, SafeSearchSettingsDto,
    SafeSearchYouTubeDto, ServiceCatalogDto, ServiceDomainDto, ServiceDto, SourceMetadataDto,
    SourceStatusDto, SubscriptionRuntime, SubscriptionSettings, SubscriptionSourceDto,
    WorkerReadResponse, WorkerStatusBody, MAX_BOGUS_NXDOMAIN_IPS,
};
use vantyr_network_subscriptions::config::SourceMetadata;
use vantyr_network_subscriptions::fetcher::Fetcher;
use vantyr_network_subscriptions::transport::{HttpTransport, ReqwestTransport};

use support::{
    addresses, assert_code, assert_flags, cname_targets, tcp_query, udp_query, HOUSEHOLD,
};

mod support;

const WORKER: &str = "dns-mgmt-worker";
// Real socket queries use the wall clock. Keep one consistent publication
// time for this process so this fixture does not become stale as time passes.
fn policy_stamp() -> &'static str {
    static STAMP: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    STAMP.get_or_init(|| Utc::now().to_rfc3339()).as_str()
}
/// Accepted by the settings bounds, rejected by the filter compiler.
const BAD_RULES: &str = "||example.test/path^";
const GATEWAY: &str = "22222222-3333-4444-5555-666666666666";
static COUNTER: AtomicU64 = AtomicU64::new(0);

fn mapped() -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2))
}

// ─── TLS helpers ────────────────────────────────────────────────────────────

struct Cert {
    ca_pem: String,
    cert_der: Vec<u8>,
    key_der: Vec<u8>,
}

fn cert() -> Cert {
    let mut ca = CertificateParams::new(vec!["local test ca".to_owned()]).unwrap();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let ca_key = KeyPair::generate().unwrap();
    let ca_cert = ca.self_signed(&ca_key).unwrap();
    let leaf_params = CertificateParams::new(vec!["localhost".to_owned()]).unwrap();
    let leaf_key = KeyPair::generate().unwrap();
    let issuer = Issuer::from_params(&ca, &ca_key);
    let leaf = leaf_params.signed_by(&leaf_key, &issuer).unwrap();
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
    type Io = tokio_rustls::server::TlsStream<TcpStream>;
    type Addr = SocketAddr;
    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (stream, addr) = self.inner.accept().await.expect("accept");
            if let Ok(tls) = self.acceptor.accept(stream).await {
                return (tls, addr);
            }
        }
    }
    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.inner.local_addr()
    }
}

fn server_config(cert: &Cert, alpn: &[&str]) -> Arc<ServerConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS12, &rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(cert.cert_der.clone())],
            PrivateKeyDer::try_from(cert.key_der.clone()).unwrap(),
        )
        .unwrap();
    config.alpn_protocols = alpn.iter().map(|v| v.as_bytes().to_vec()).collect();
    Arc::new(config)
}

struct Guard(tokio::task::JoinHandle<()>);
impl Drop for Guard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn tls_router(config: Arc<ServerConfig>, router: Router) -> (String, Guard) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let tls = TlsListener {
        inner: listener,
        acceptor: TlsAcceptor::from(config),
    };
    let handle = tokio::spawn(async move {
        let _ = axum::serve(tls, router).await;
    });
    (format!("https://localhost:{port}"), Guard(handle))
}

// ─── Mock control plane ─────────────────────────────────────────────────────

#[derive(Default)]
struct ControlState {
    version: u64,
    config: Option<ManagementConfig>,
    digest: String,
    pending: Vec<Value>,
    pending_clear: Vec<Value>,
    pending_probes: Vec<vantyr_network_dns_settings::DnsProbeRequest>,
    reports: Vec<WorkerStatusBody>,
    reject_auth: bool,
    reject_digest: bool,
    reject_schema: bool,
    bad_command: bool,
    /// Raw, not-yet-decoded desired `config` value injected into the read
    /// response. When set, the typed envelope is serialised and this value is
    /// substituted so the worker must reject it through the real closed HTTP
    /// DTO path. Default `None` keeps every existing case byte-identical.
    raw_config: Option<Value>,
    status_count: AtomicU64,
}

#[derive(Clone, Default)]
struct Control(Arc<Mutex<ControlState>>);

async fn read_handler(
    State(control): State<Control>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let expected = format!("Bearer {GATEWAY}.{}", "a".repeat(43));
    let authorized = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == expected);
    if !authorized {
        return axum::http::Response::builder()
            .status(401)
            .body(axum::body::Body::empty())
            .unwrap()
            .into_response();
    }
    let command_ok = body["command"] == json!("read_dns_management")
        && body["kind"] == json!("dns")
        && body["audience"] == json!("vantyr-gateway-worker");
    let state = control.0.lock().unwrap();
    if !command_ok || state.bad_command {
        return Json(json!({"error": "scope"})).into_response();
    }
    if state.reject_auth {
        return axum::http::Response::builder()
            .status(403)
            .body(axum::body::Body::empty())
            .unwrap()
            .into_response();
    }
    let version = state.version;
    let config = state.config.clone();
    let digest = state.digest.clone();
    let pending = state.pending.clone();
    let raw_config = state.raw_config.clone();
    let response = WorkerReadResponse {
        pending_probes: state.pending_probes.clone(),
        household_id: Uuid::parse_str(HOUSEHOLD).unwrap(),
        gateway_id: Uuid::parse_str(GATEWAY).unwrap(),
        kind: "dns".to_owned(),
        config_version: version,
        body_sha256: if version > 0 { Some(digest) } else { None },
        config: if version > 0 { config } else { None },
        pending_refreshes: pending
            .into_iter()
            .filter_map(|value| serde_json::from_value(value).ok())
            .collect(),
        pending_cache_clear: state
            .pending_clear
            .clone()
            .into_iter()
            .filter_map(|value| serde_json::from_value(value).ok())
            .collect(),
        server_time: Utc::now(),
    };
    if let Some(raw) = raw_config {
        let mut envelope = serde_json::to_value(&response).unwrap();
        envelope["config"] = raw;
        return Json(envelope).into_response();
    }
    Json(response).into_response()
}

async fn status_handler(
    State(control): State<Control>,
    headers: HeaderMap,
    Json(body): Json<WorkerStatusBody>,
) -> Response {
    state_count(&control);
    let authorized = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .is_some();
    if !authorized || body.command != "report_dns_status" {
        return axum::http::Response::builder()
            .status(401)
            .body(axum::body::Body::empty())
            .unwrap()
            .into_response();
    }
    let mut state = control.0.lock().unwrap();
    state.reports.push(body);
    drop(state);
    Json(json!({"ok": true, "report_id": Uuid::new_v4()})).into_response()
}

fn state_count(control: &Control) {
    control
        .0
        .lock()
        .unwrap()
        .status_count
        .fetch_add(1, Ordering::SeqCst);
}

async fn start_control() -> (String, String, Control, Guard) {
    let cert = cert();
    let ca = cert.ca_pem.clone();
    let state = Control(Arc::new(Mutex::new(ControlState::default())));
    let router = Router::new()
        .route("/worker/network/dns-management/read", post(read_handler))
        .route("/worker/network/dns/status", post(status_handler))
        .with_state(state.clone());
    let (base, guard) = tls_router(server_config(&cert, &[]), router).await;
    (base, ca, state, guard)
}

// ─── List server with loopback resolver ────────────────────────────────────

#[derive(Default)]
struct ListState {
    body: Mutex<Vec<u8>>,
    delay: Mutex<Duration>,
    hits: AtomicU64,
    /// Independent lists under `/lists/{name}`.
    named: Mutex<BTreeMap<String, NamedList>>,
}

#[derive(Clone, Default)]
struct NamedList {
    status: u16,
    body: &'static str,
    hits: u64,
}

impl ListState {
    fn serve(&self, name: &str, status: u16, body: &'static str) {
        let mut named = self.named.lock().unwrap();
        let list = named.entry(name.to_owned()).or_default();
        list.status = status;
        list.body = body;
    }

    fn hits_of(&self, name: &str) -> u64 {
        self.named.lock().unwrap()[name].hits
    }
}

async fn named_list_handler(
    State(state): State<Arc<ListState>>,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Response {
    let mut named = state.named.lock().unwrap();
    let list = named.get_mut(&name).expect("served list");
    list.hits += 1;
    axum::http::Response::builder()
        .status(list.status)
        .body(axum::body::Body::from(list.body))
        .unwrap()
        .into_response()
}

async fn list_handler(State(state): State<Arc<ListState>>) -> Response {
    state.hits.fetch_add(1, Ordering::SeqCst);
    let delay = *state.delay.lock().unwrap();
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    axum::http::Response::builder()
        .status(200)
        .body(axum::body::Body::from(state.body.lock().unwrap().clone()))
        .unwrap()
        .into_response()
}

struct LoopbackResolver(SocketAddr);
impl Resolve for LoopbackResolver {
    fn resolve(&self, _name: Name) -> Resolving {
        let addrs: Addrs = Box::new(std::iter::once(self.0));
        Box::pin(std::future::ready(Ok(addrs)))
    }
}

async fn start_list_server() -> (String, String, Arc<ListState>, Guard) {
    let cert = cert();
    let ca = cert.ca_pem.clone();
    let state = Arc::new(ListState {
        body: Mutex::new(Vec::new()),
        delay: Mutex::new(Duration::ZERO),
        hits: AtomicU64::new(0),
        named: Mutex::new(BTreeMap::new()),
    });
    let router = Router::new()
        .route("/list", get(list_handler))
        .route("/lists/{name}", get(named_list_handler))
        .with_state(state.clone());
    let (base, guard) = tls_router(server_config(&cert, &[]), router).await;
    (base, ca, state, guard)
}

// ─── Fixture ────────────────────────────────────────────────────────────────

struct Fixture {
    dir: PathBuf,
    config: PathBuf,
    state: PathBuf,
    options: PathBuf,
    credential: PathBuf,
    cache: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn fixture(name: &str) -> Fixture {
    let serial = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "vantyr-mgmt-{}-{name}-{serial}",
        std::process::id()
    ));
    fs::create_dir_all(dir.join("cache")).unwrap();
    Fixture {
        config: dir.join("dns.json"),
        state: dir.join("state.json"),
        options: dir.join("options.json"),
        credential: dir.join("credential"),
        cache: dir.join("cache"),
        dir,
    }
}

fn dns_config(port: u16, revision: u64) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "household_id": HOUSEHOLD,
        "policy_published_at": policy_stamp(),
        "policy_revision": revision,
        "bind": { "address": "127.0.0.1", "port": port },
        "deny": { "mode": "nxdomain" },
        "local_zones": { "block.test.": [
            { "type": "a", "name": "managed.block.test.", "ttl": 60, "addr": "192.0.2.20" },
            { "type": "a", "name": "other.block.test.", "ttl": 60, "addr": "192.0.2.21" },
            { "type": "a", "name": "svc.block.test.", "ttl": 60, "addr": "192.0.2.22" },
            { "type": "a", "name": "old.block.test.", "ttl": 60, "addr": "192.0.2.23" },
            { "type": "a", "name": "new.block.test.", "ttl": 60, "addr": "192.0.2.24" },
            { "type": "a", "name": "changed.block.test.", "ttl": 60, "addr": "192.0.2.25" },
            { "type": "a", "name": "local.block.test.", "ttl": 60, "addr": "192.0.2.26" }
        ]},
        "profiles": {
            "adult": [{ "effect": "allow", "match": { "type": "suffix", "value": "test" }, "reason": "adult" }],
            "restricted": [{ "effect": "deny", "match": { "type": "suffix", "value": "test" }, "reason": "restricted" }]
        },
        "default_device_profile": "restricted",
        "devices": [{
            "id": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
            "default_profile": "adult", "source_ips": ["127.0.0.2"]
        }]
    }))
    .unwrap()
}

fn config_with_local(port: u16, revision: u64, path: &Path) -> Vec<u8> {
    let mut value: Value = serde_json::from_slice(&dns_config(port, revision)).unwrap();
    value["filter"] = json!({
        "sources": [{
            "id": "local-list", "format": "hosts", "path": path,
            "enabled": true
        }]
    });
    serde_json::to_vec(&value).unwrap()
}

fn desired(url: &str, enabled: bool) -> ManagementConfig {
    ManagementConfig {
        sources: vec![SubscriptionSourceDto {
            id: "remote-list".to_owned(),
            url: url.to_owned(),
            format: ListFormatDto::Hosts,
            enabled,
            interval_secs: Some(300),
            max_stale_secs: Some(3600),
            metadata: SourceMetadataDto {
                title: "Operator list".to_owned(),
                publisher: "Operator".to_owned(),
                license: "asserted".to_owned(),
            },
        }],
        catalog: Some(ServiceCatalogDto {
            version: "remote-1".to_owned(),
            services: vec![ServiceDto {
                id: "remote-service".to_owned(),
                label: "Remote service".to_owned(),
                version: "1".to_owned(),
                domains: vec![ServiceDomainDto::Exact {
                    value: "svc.block.test".to_owned(),
                }],
                source: None,
                evidence: None,
                license: None,
            }],
        }),
        selected_services: vec!["remote-service".to_owned()],
        runtime: RuntimeSettingsDto::default(),
    }
}

fn set_desired(control: &Control, version: u64, config: &ManagementConfig) {
    let mut state = control.0.lock().unwrap();
    state.version = version;
    state.config = Some(config.clone());
    state.raw_config = None;
    state.digest = config_digest(config);
    state.reject_digest = false;
    state.reject_schema = false;
    state.reject_auth = false;
    state.bad_command = false;
}

struct Harness {
    server: Arc<DnsServer>,
    worker: Arc<ManagementWorker>,
    runtime: Arc<SubscriptionRuntime>,
}

impl Harness {
    async fn sync(&self) {
        self.worker.sync_once(&self.server).await;
    }
    async fn stop(self) {
        self.worker.shutdown().await;
        self.server.stop_shared().await;
    }
}

async fn harness(
    st: &Fixture,
    list_base: &str,
    list_ca: &str,
    mgmt_base: &str,
    ca_pem: &str,
) -> Harness {
    harness_with_timing(st, list_base, list_ca, mgmt_base, ca_pem, 3600, 60_000).await
}

async fn harness_with_poll(
    st: &Fixture,
    list_base: &str,
    list_ca: &str,
    mgmt_base: &str,
    ca_pem: &str,
    poll_secs: u64,
) -> Harness {
    harness_with_timing(st, list_base, list_ca, mgmt_base, ca_pem, poll_secs, 60_000).await
}

/// The injected seam differs from production in exactly two ways: the loopback
/// resolver and a unique local CA. The transport, source config/bounds and the
/// CACHE LAYOUT are otherwise identical — this factory honours the `root` it is
/// given, so staged caches hold real `<id>.json` snapshots just like production.
fn loopback_factory(
    list_ca: String,
) -> impl Fn(
    &vantyr_network_dns::SubscriptionSourceSpec,
    &Path,
    Option<&str>,
) -> Result<
    Fetcher<vantyr_network_dns::FormatValidator>,
    vantyr_network_subscriptions::error::Error,
> + Send
       + Sync
       + 'static {
    move |spec, root, _ca| {
        let cfg = vantyr_network_dns::single_source_config(spec);
        let limits = cfg.limits.clone();
        let url = reqwest::Url::parse(&spec.url).map_err(|e| {
            vantyr_network_subscriptions::error::Error::InvalidConfig(e.to_string())
        })?;
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), url.port().unwrap_or(443));
        let cert = reqwest::Certificate::from_pem(list_ca.as_bytes()).map_err(|e| {
            vantyr_network_subscriptions::error::Error::InvalidConfig(e.to_string())
        })?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .dns_resolver(Arc::new(LoopbackResolver(addr)) as Arc<dyn Resolve>)
            .tls_certs_merge([cert])
            .build()
            .map_err(|e| {
                vantyr_network_subscriptions::error::Error::InvalidConfig(e.to_string())
            })?;
        let transport = Arc::new(ReqwestTransport::from_client(
            client,
            limits.max_header_bytes,
            limits.request_timeout(),
        )) as Arc<dyn HttpTransport>;
        Fetcher::with_transport(
            root.to_path_buf(),
            &cfg,
            vantyr_network_dns::FormatValidator::new(spec.format),
            transport,
        )
    }
}

fn build_runtime(st: &Fixture, list_ca: &str, tick_ms: u64) -> Arc<SubscriptionRuntime> {
    let settings = SubscriptionSettings {
        cache_path: st.cache.to_string_lossy().into_owned(),
        trusted_ca_pem: None,
        sources: Vec::new(),
    };
    Arc::new(
        SubscriptionRuntime::new(&settings, None)
            .unwrap()
            .with_tick(Duration::from_millis(tick_ms))
            .with_fetcher_factory(loopback_factory(list_ca.to_owned())),
    )
}

async fn harness_with_timing(
    st: &Fixture,
    _list_base: &str,
    list_ca: &str,
    mgmt_base: &str,
    ca_pem: &str,
    poll_secs: u64,
    tick_ms: u64,
) -> Harness {
    fs::write(&st.config, dns_config(0, 2)).unwrap();
    let options_json = json!({
        "origin": mgmt_base,
        "ca_pem_path": st.dir.join("ca.pem"),
        "credential_file": st.credential,
        "household_id": HOUSEHOLD,
        "gateway_id": GATEWAY,
        "poll_interval_secs": poll_secs,
        "request_timeout_secs": 5,
        "max_response_bytes": 32768
    });
    fs::write(&st.options, serde_json::to_vec(&options_json).unwrap()).unwrap();
    fs::write(
        &st.credential,
        format!("Bearer {GATEWAY}.{}\n", "a".repeat(43)),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&st.options, fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(&st.credential, fs::Permissions::from_mode(0o600)).unwrap();
    }
    fs::write(st.dir.join("ca.pem"), ca_pem.as_bytes()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(st.dir.join("ca.pem"), fs::Permissions::from_mode(0o600)).unwrap();
    }

    let settings = SubscriptionSettings {
        cache_path: st.cache.to_string_lossy().into_owned(),
        trusted_ca_pem: None,
        sources: Vec::new(),
    };
    let runtime = Arc::new(
        SubscriptionRuntime::new(&settings, None)
            .unwrap()
            .with_tick(Duration::from_millis(tick_ms))
            .with_fetcher_factory(loopback_factory(list_ca.to_owned())),
    );

    let options = ManagementOptions::load(&st.options).unwrap();
    let client = Arc::new(ManagementClient::new(&options).unwrap());
    let durable = DurableOptions {
        state_path: st.state.clone(),
        worker_id: WORKER.to_owned(),
        config_path: Some(st.config.clone()),
        now: policy_stamp().parse().unwrap(),
        hooks: None,
    };
    let server = DnsServer::start_durable_with_subscriptions(durable, Some(runtime.clone()))
        .await
        .unwrap();
    let worker = Arc::new(ManagementWorker::new(
        options.clone(),
        client.clone(),
        Some(runtime.clone()),
    ));
    Harness {
        server: Arc::clone(&server),
        worker,
        runtime,
    }
}

async fn blocked(server: &DnsServer, name: &str, tcp: bool) -> bool {
    let message = if tcp {
        tcp_query(mapped(), server.bind_addr(), name, RecordType::A).await
    } else {
        udp_query(mapped(), server.bind_addr(), name, RecordType::A).await
    };
    assert_flags(&message);
    message.response_code == ResponseCode::NXDomain
}

fn reports(control: &Control) -> Vec<WorkerStatusBody> {
    control.0.lock().unwrap().reports.clone()
}

#[tokio::test]
async fn management_read_fetch_apply_status_and_dns_answer() {
    let st = fixture("apply");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    *lists.body.lock().unwrap() = b"managed.block.test\n".to_vec();
    let config = desired(&format!("{list}/list"), true);
    set_desired(&control, 1, &config);
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    h.sync().await;

    assert!(blocked(&h.server, "managed.block.test.", false).await);
    assert!(blocked(&h.server, "svc.block.test.", true).await);
    assert!(!blocked(&h.server, "other.block.test.", false).await);
    let state = h.server.management_state().unwrap();
    assert_eq!(state.config_version, 1);
    assert_eq!(state.digest, config_digest(&config));
    let report = reports(&control).pop().unwrap();
    let applied = report.applied.as_ref().unwrap();
    assert_eq!(applied.config_version, 1);
    assert_eq!(applied.filter_generation, 1);
    assert_eq!(report.sources.len(), 1);
    assert_eq!(
        report.sources[0]
            .downloaded_sha256
            .as_deref()
            .unwrap()
            .len(),
        64
    );
    assert_eq!(
        h.server.status().policy_published_at,
        policy_stamp().parse::<DateTime<Utc>>().unwrap()
    );
    h.stop().await;
}

#[tokio::test]
async fn unchanged_download_and_removal_keep_policy_age_and_advance_generation() {
    let st = fixture("lifecycle");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    *lists.body.lock().unwrap() = b"managed.block.test\n".to_vec();
    let config = desired(&format!("{list}/list"), true);
    set_desired(&control, 1, &config);
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    h.sync().await;
    let first = h.server.status();
    assert_eq!(first.filter_generation, 1);

    h.sync().await;
    assert_eq!(
        h.server.status(),
        first,
        "identical desired must not rewrite"
    );

    let removed = ManagementConfig {
        sources: Vec::new(),
        catalog: None,
        selected_services: Vec::new(),
        runtime: RuntimeSettingsDto::default(),
    };
    set_desired(&control, 2, &removed);
    h.sync().await;
    assert!(!blocked(&h.server, "managed.block.test.", false).await);
    let second = h.server.status();
    assert_eq!(second.policy_revision, first.policy_revision);
    assert_eq!(second.policy_published_at, first.policy_published_at);
    assert_eq!(second.bundle_generation, first.bundle_generation + 1);
    h.stop().await;
}

#[tokio::test]
async fn auth_digest_schema_and_transport_failures_preserve_runtime_and_disk() {
    let st = fixture("failures");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    *lists.body.lock().unwrap() = b"managed.block.test\n".to_vec();
    let config = desired(&format!("{list}/list"), true);
    set_desired(&control, 1, &config);
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    h.sync().await;
    let applied = h.server.status();
    let committed = fs::read(&st.state).unwrap();
    assert!(blocked(&h.server, "managed.block.test.", false).await);

    control.0.lock().unwrap().reject_auth = true;
    h.sync().await;
    assert_eq!(h.server.status(), applied);
    assert_eq!(fs::read(&st.state).unwrap(), committed);
    control.0.lock().unwrap().reject_auth = false;

    control.0.lock().unwrap().reject_schema = true;
    h.sync().await;
    assert_eq!(h.server.status(), applied);
    control.0.lock().unwrap().reject_schema = false;

    // A wrong digest must fail the read envelope before any write.
    {
        let mut state = control.0.lock().unwrap();
        state.digest = "0".repeat(64);
    }
    h.sync().await;
    assert_eq!(h.server.status(), applied);
    assert_eq!(fs::read(&st.state).unwrap(), committed);
    assert!(blocked(&h.server, "managed.block.test.", true).await);
    h.stop().await;
}

#[tokio::test]
async fn restart_offline_keeps_applied_material_version_digest_and_age() {
    let st = fixture("restart");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    *lists.body.lock().unwrap() = b"managed.block.test\n".to_vec();
    let config = desired(&format!("{list}/list"), true);
    set_desired(&control, 1, &config);
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    h.sync().await;
    let applied = h.server.status();
    let state = h.server.management_state().unwrap();
    h.stop().await;

    // Control plane and cache disappear; external config changes entirely.
    drop(_mgmt_guard);
    drop(_list_guard);
    for entry in fs::read_dir(&st.cache).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            fs::remove_file(path).unwrap();
        }
    }
    fs::write(&st.config, dns_config(0, 99)).unwrap();
    let restarted = DnsServer::start_durable(DurableOptions {
        state_path: st.state.clone(),
        worker_id: WORKER.to_owned(),
        config_path: Some(st.config.clone()),
        now: Utc::now(),
        hooks: None,
    })
    .await
    .unwrap();
    assert_eq!(restarted.status(), applied);
    assert_eq!(restarted.management_state().unwrap(), state);
    assert!(blocked(&restarted, "managed.block.test.", false).await);
    restarted.stop().await;
}

#[tokio::test]
async fn scoped_manual_token_is_replay_safe_and_bounded() {
    let st = fixture("manual-token");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    *lists.body.lock().unwrap() = b"managed.block.test\n".to_vec();
    let config = desired(&format!("{list}/list"), true);
    set_desired(&control, 1, &config);
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    h.sync().await;

    let token = json!({"source_id":"remote-list","refresh_seq":7,"config_version":1,"expires_at":"2027-01-01T00:00:00Z"});
    control.0.lock().unwrap().pending = vec![token.clone()];
    let before = h.server.status().bundle_generation;
    h.sync().await;
    let after = h.server.status().bundle_generation;
    assert_eq!(
        after,
        before + 1,
        "one receipt commit for one accepted token"
    );
    let state = h.server.management_state().unwrap();
    assert_eq!(state.receipts.len(), 1);
    assert_eq!(state.receipts[0].refresh_seq, 7);

    // Exact replay is idempotent; a foreign source/version is ignored.
    h.sync().await;
    assert_eq!(h.server.status().bundle_generation, after);
    control.0.lock().unwrap().pending = vec![
        json!({"source_id":"unknown","refresh_seq":9,"config_version":1,"expires_at":"2027-01-01T00:00:00Z"}),
        json!({"source_id":"remote-list","refresh_seq":9,"config_version":99,"expires_at":"2027-01-01T00:00:00Z"}),
    ];
    h.sync().await;
    assert_eq!(h.server.status().bundle_generation, after);
    h.stop().await;
}

#[tokio::test]
async fn local_remote_collision_and_oversized_aggregate_keep_old_answer() {
    let st = fixture("collision");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    *lists.body.lock().unwrap() = b"managed.block.test\n".to_vec();
    let config = desired(&format!("{list}/list"), true);
    set_desired(&control, 1, &config);
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    h.sync().await;
    let applied = h.server.status();
    let committed = fs::read(&st.state).unwrap();

    // A remote source id colliding with a configured local source is refused.
    let mut local = Config::parse(&fs::read(&st.config).unwrap()).unwrap();
    local.filter.subscriptions = Some(SubscriptionSettings {
        cache_path: st.cache.to_string_lossy().into_owned(),
        trusted_ca_pem: None,
        sources: vec![vantyr_network_dns::SubscriptionSourceSpec {
            id: "remote-list".to_owned(),
            url: format!("{list}/list"),
            format: ListFormatSpec::Hosts,
            enabled: false,
            interval_secs: None,
            max_stale_secs: None,
            metadata: SourceMetadata {
                title: "Local".to_owned(),
                publisher: "Local".to_owned(),
                license: "local".to_owned(),
            },
        }],
    });
    fs::write(&st.config, serde_json::to_vec(&local).unwrap()).unwrap();
    // The durable bundle keeps its original settings; a local reload that
    // would introduce the collision is rejected under the update mutex.
    assert!(matches!(
        h.server.reload(&fs::read(&st.config).unwrap(), Utc::now()),
        Err(vantyr_network_dns::ReloadError::InvalidConfig(_))
            | Err(vantyr_network_dns::ReloadError::NotNewer { .. })
    ));
    assert_eq!(h.server.status(), applied);
    assert_eq!(fs::read(&st.state).unwrap(), committed);
    assert!(blocked(&h.server, "managed.block.test.", false).await);
    h.stop().await;
}

#[tokio::test]
async fn controller_pull_and_local_reload_preserve_management_at_current_basis() {
    let st = fixture("basis");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    *lists.body.lock().unwrap() = b"managed.block.test\n".to_vec();
    let config = desired(&format!("{list}/list"), true);
    set_desired(&control, 1, &config);
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    h.sync().await;
    let management = h.server.management_state().unwrap();
    let applied = h.server.status();

    let mut policy_config = h.server.local_config();
    policy_config.policy_revision = 3;
    let policy = policy_config.policy_at(policy_stamp().parse().unwrap());
    assert!(matches!(
        h.server
            .apply_controller_policy(&policy, Utc::now())
            .unwrap(),
        vantyr_network_dns::SyncCapability::AppliedLocally { revision: 3 }
    ));
    assert_eq!(h.server.management_state().unwrap(), management);
    assert!(blocked(&h.server, "managed.block.test.", false).await);

    let mut local = Config::parse(&fs::read(&st.config).unwrap()).unwrap();
    local.policy_revision = 4;
    let changed = serde_json::to_vec(&local).unwrap();
    h.server.reload(&changed, Utc::now()).unwrap();
    assert_eq!(h.server.management_state().unwrap(), management);
    assert_eq!(h.server.status().filter_identity, applied.filter_identity);
    assert!(blocked(&h.server, "managed.block.test.", true).await);
    h.stop().await;
}

#[tokio::test]
async fn background_task_join_is_clean_without_forcing_refresh() {
    let st = fixture("task-lifecycle");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, _lists, _list_guard) = start_list_server().await;
    // No desired config: the task must stay idle, make no writes and join.
    set_desired(&control, 0, &desired(&format!("{list}/list"), true));
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    let before = h.server.status();
    let worker = h.worker.clone();
    worker.start(Arc::downgrade(&h.server));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(h.server.status(), before);
    assert!(reports(&control).is_empty());
    worker.shutdown().await;
    worker.shutdown().await; // idempotent
    assert!(!blocked(&h.server, "other.block.test.", false).await);
    h.stop().await;
}

#[tokio::test]
async fn background_coordinator_loop_applies_and_reports_without_direct_sync() {
    let st = fixture("background-loop");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    *lists.body.lock().unwrap() = b"managed.block.test\n".to_vec();
    let config = desired(&format!("{list}/list"), true);
    set_desired(&control, 1, &config);
    let h = harness_with_poll(&st, &list, &list_ca, &mgmt, &ca, 5).await;
    let worker = h.worker.clone();
    worker.start(Arc::downgrade(&h.server));

    let mut applied = false;
    for _ in 0..100 {
        if blocked(&h.server, "managed.block.test.", false).await {
            applied = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(applied, "background task never applied the desired config");
    assert_eq!(h.server.management_state().unwrap().config_version, 1);
    let report = reports(&control)
        .pop()
        .expect("no status report from the loop");
    assert_eq!(report.applied.unwrap().config_version, 1);

    worker.shutdown().await;
    assert!(!blocked(&h.server, "other.block.test.", false).await);
    h.stop().await;
}

#[tokio::test]
async fn stale_manual_token_from_a_previous_config_is_not_acknowledged() {
    let st = fixture("token-version");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    *lists.body.lock().unwrap() = b"managed.block.test\n".to_vec();
    let v1 = desired(&format!("{list}/list"), true);
    set_desired(&control, 1, &v1);
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    h.sync().await;

    // Desired config moves to v2 with a different list; a token still bound
    // to v1 must not be delivered, fetched or acknowledged against v2.
    let mut v2 = desired(&format!("{list}/list"), true);
    v2.sources[0].interval_secs = Some(600);
    set_desired(&control, 2, &v2);
    control.0.lock().unwrap().pending = vec![json!({
        "source_id":"remote-list","refresh_seq":11,"config_version":1,"expires_at":"2027-01-01T00:00:00Z"
    })];
    h.sync().await;
    let state = h.server.management_state().unwrap();
    assert_eq!(state.config_version, 2);
    assert!(state.receipts.is_empty(), "stale v1 token was acknowledged");
    let generation = h.server.status().bundle_generation;

    control.0.lock().unwrap().pending = vec![json!({
        "source_id":"remote-list","refresh_seq":12,"config_version":2,"expires_at":"2027-01-01T00:00:00Z"
    })];
    h.sync().await;
    let state = h.server.management_state().unwrap();
    assert_eq!(state.receipts.len(), 1);
    assert_eq!(state.receipts[0].refresh_seq, 12);
    assert_eq!(h.server.status().bundle_generation, generation + 1);
    h.stop().await;
}

#[tokio::test]
async fn reports_preserve_original_applied_and_fetched_timestamps() {
    let st = fixture("original-times");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    *lists.body.lock().unwrap() = b"managed.block.test\n".to_vec();
    set_desired(&control, 1, &desired(&format!("{list}/list"), true));
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    h.sync().await;
    let first = reports(&control).pop().unwrap();
    let applied_at = first.applied.unwrap().applied_at.unwrap();
    let fetched_at = first.sources[0].fetched_at.unwrap();

    h.sync().await;
    let second = reports(&control).pop().unwrap();
    assert_eq!(second.applied.unwrap().applied_at.unwrap(), applied_at);
    assert_eq!(second.sources[0].fetched_at.unwrap(), fetched_at);
    h.stop().await;
}

#[tokio::test]
async fn integrator_ticks_preserve_management_and_both_local_and_remote_filters() {
    let st = fixture("tick-authority");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    *lists.body.lock().unwrap() = b"managed.block.test\n".to_vec();
    set_desired(&control, 1, &desired(&format!("{list}/list"), true));
    let h = harness_with_timing(&st, &list, &list_ca, &mgmt, &ca, 3600, 100).await;

    // A local file source is added after bootstrap; both filters must coexist.
    let local = st.dir.join("local.txt");
    fs::write(&local, "local.block.test\n").unwrap();
    fs::write(&st.config, config_with_local(0, 3, &local)).unwrap();
    h.server
        .reload(&fs::read(&st.config).unwrap(), Utc::now())
        .unwrap();
    h.sync().await;
    let state = h.server.management_state().unwrap();
    let applied_at = state.applied_at;
    assert!(blocked(&h.server, "local.block.test.", false).await);
    assert!(blocked(&h.server, "managed.block.test.", false).await);

    // Change the remote list and deliver a manual force token. The NEXT
    // automatic tick (no direct apply call) must update only the remote part.
    *lists.body.lock().unwrap() = b"changed.block.test\n".to_vec();
    control.0.lock().unwrap().pending = vec![json!({
        "source_id":"remote-list","refresh_seq":2,"config_version":1,
        "expires_at":"2027-01-01T00:00:00Z"
    })];
    h.sync().await;
    let mut changed = false;
    for _ in 0..60 {
        if blocked(&h.server, "changed.block.test.", false).await {
            changed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(changed, "integrator did not apply changed remote bytes");
    assert!(blocked(&h.server, "local.block.test.", true).await);
    assert!(!blocked(&h.server, "managed.block.test.", false).await);
    let after = h.server.management_state().unwrap();
    assert_eq!(after.config_version, state.config_version);
    assert_eq!(after.digest, state.digest);
    assert_eq!(
        after.applied_at, applied_at,
        "receipt commit freshened applied_at"
    );
    assert_eq!(after.filter_identity, state.filter_identity);
    assert_eq!(after.digest, state.digest);
    assert_eq!(
        h.server.status().policy_published_at,
        policy_stamp().parse::<DateTime<Utc>>().unwrap()
    );
    h.stop().await;
}

#[tokio::test]
async fn failed_new_desired_keeps_active_fetchers_and_lkg_refresh() {
    let st = fixture("staged-fetchers");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    *lists.body.lock().unwrap() = b"managed.block.test\n".to_vec();
    set_desired(&control, 1, &desired(&format!("{list}/list"), true));
    let h = harness_with_timing(&st, &list, &list_ca, &mgmt, &ca, 3600, 100).await;
    h.sync().await;
    let ids: Vec<String> = h
        .runtime
        .status()
        .0
        .into_iter()
        .map(|source| source.id)
        .collect();
    assert_eq!(ids, vec!["remote-list".to_owned()]);

    let mut v2 = desired("https://localhost:1/dead", true);
    v2.sources[0].id = "remote-list-2".to_owned();
    v2.runtime.custom_rules = Some(BAD_RULES.to_owned());
    set_desired(&control, 2, &v2);
    let before = h.server.status();
    h.sync().await;
    assert_eq!(h.server.status(), before);
    let ids: Vec<String> = h
        .runtime
        .status()
        .0
        .into_iter()
        .map(|source| source.id)
        .collect();
    assert_eq!(
        ids,
        vec!["remote-list".to_owned()],
        "failed v2 replaced active fetchers"
    );
    assert_eq!(h.server.management_state().unwrap().config_version, 1);

    // The still-applied v1 source keeps refreshing once a current-version
    // delivery arrives again (the server only issues current tokens).
    set_desired(&control, 1, &desired(&format!("{list}/list"), true));
    *lists.body.lock().unwrap() = b"changed.block.test\n".to_vec();
    control.0.lock().unwrap().pending = vec![json!({
        "source_id":"remote-list","refresh_seq":4,"config_version":1,
        "expires_at":"2027-01-01T00:00:00Z"
    })];
    h.sync().await;
    let mut changed = false;
    for _ in 0..60 {
        if blocked(&h.server, "changed.block.test.", false).await {
            changed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(changed, "active v1 source no longer refreshes");
    h.stop().await;
}

#[tokio::test]
async fn refresh_ack_reports_never_exceed_server_limit() {
    let st = fixture("ack-bound");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    *lists.body.lock().unwrap() = b"managed.block.test\n".to_vec();
    let mut config = ManagementConfig {
        sources: Vec::new(),
        catalog: None,
        selected_services: Vec::new(),
        runtime: RuntimeSettingsDto::default(),
    };
    for index in 0..32 {
        let mut source = desired(&format!("{list}/list"), true).sources.remove(0);
        source.id = format!("list-{index:02}");
        config.sources.push(source);
    }
    set_desired(&control, 1, &config);
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    h.sync().await;
    let mut tokens = Vec::new();
    for index in 0..40 {
        tokens.push(json!({
            "source_id": format!("list-{:02}", index % 32),
            "refresh_seq": index + 1,
            "config_version": 1,
            "expires_at": "2027-01-01T00:00:00Z"
        }));
    }
    control.0.lock().unwrap().pending = tokens;
    h.sync().await;
    let state = h.server.management_state().unwrap();
    assert!(state.receipts.len() <= 32);
    let report = reports(&control).pop().unwrap();
    assert!(
        report.refresh_ack.len() <= 32,
        "server rejects >32 ack entries"
    );
    h.stop().await;
}

#[tokio::test]
async fn lower_and_same_version_conflicts_never_mutate_applied_management() {
    let st = fixture("version-gate");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    *lists.body.lock().unwrap() = b"managed.block.test\n".to_vec();
    let config = desired(&format!("{list}/list"), true);
    set_desired(&control, 1, &config);
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    h.sync().await;
    let state = h.server.management_state().unwrap();
    let generation = h.server.status().bundle_generation;

    // Same version with different bytes: conflict at admission.
    let mut changed = config.clone();
    changed.sources[0].interval_secs = Some(600);
    set_desired(&control, 1, &changed);
    h.sync().await;
    assert_eq!(h.server.management_state().unwrap(), state);
    assert_eq!(h.server.status().bundle_generation, generation);

    // Lower version: conflict, no mutation.
    control.0.lock().unwrap().version = 0;
    h.sync().await;
    assert_eq!(h.server.management_state().unwrap(), state);
    assert_eq!(h.server.status().bundle_generation, generation);
    assert!(blocked(&h.server, "managed.block.test.", false).await);
    h.stop().await;
}

#[tokio::test]
async fn delayed_fetch_cannot_restore_stale_local_bytes_after_concurrent_reload() {
    let st = fixture("delayed-basis");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    let old = st.dir.join("old.txt");
    let new = st.dir.join("new.txt");
    fs::write(&old, "old.block.test\n").unwrap();
    fs::write(&new, "new.block.test\n").unwrap();
    *lists.body.lock().unwrap() = b"managed.block.test\n".to_vec();
    set_desired(&control, 1, &desired(&format!("{list}/list"), true));
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    fs::write(&st.config, config_with_local(0, 3, &old)).unwrap();
    h.server
        .reload(&fs::read(&st.config).unwrap(), Utc::now())
        .unwrap();
    h.sync().await;
    assert!(blocked(&h.server, "old.block.test.", false).await);

    // Delay the download; during it a local reload repoints the SAME source id
    // to new bytes under a new policy revision.
    *lists.delay.lock().unwrap() = Duration::from_millis(800);
    *lists.body.lock().unwrap() = b"other.block.test\n".to_vec();
    fs::write(&st.config, config_with_local(0, 4, &new)).unwrap();
    let worker = h.worker.clone();
    let server = h.server.clone();
    let task = tokio::spawn(async move {
        worker.sync_once(&server).await;
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    h.server
        .reload(&fs::read(&st.config).unwrap(), Utc::now())
        .unwrap();
    task.await.unwrap();
    *lists.delay.lock().unwrap() = Duration::ZERO;

    assert_eq!(h.server.status().policy_revision, 4);
    assert!(!blocked(&h.server, "old.block.test.", false).await);
    assert!(blocked(&h.server, "new.block.test.", false).await);
    assert_eq!(h.server.management_state().unwrap().config_version, 1);
    h.stop().await;
}

#[tokio::test]
async fn restart_rehydrates_managed_fetcher_and_actual_manual_refresh_hits_origin() {
    let st = fixture("restart-fetcher");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    *lists.body.lock().unwrap() = b"managed.block.test\n".to_vec();
    let config = desired(&format!("{list}/list"), true);
    set_desired(&control, 1, &config);
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    h.sync().await;
    let original_state = h.server.management_state().unwrap();
    let original_status = h.server.status();
    let hits_before = lists.hits.load(Ordering::SeqCst);
    assert!(hits_before > 0);
    h.stop().await;

    // The list changes while the worker is down. A fresh runtime is built via
    // production settings; no manual install call is used.
    *lists.body.lock().unwrap() = b"changed.block.test\n".to_vec();
    let runtime = build_runtime(&st, &list_ca, 100);
    let options = ManagementOptions::load(&st.options).unwrap();
    let client = Arc::new(ManagementClient::new(&options).unwrap());
    let server = Arc::new(
        DnsServer::start_durable_with_subscriptions(
            DurableOptions {
                state_path: st.state.clone(),
                worker_id: WORKER.to_owned(),
                config_path: Some(st.config.clone()),
                now: Utc::now(),
                hooks: None,
            },
            Some(runtime.clone()),
        )
        .await
        .unwrap(),
    );
    assert!(blocked(&server, "managed.block.test.", false).await);
    control.0.lock().unwrap().pending = vec![json!({
        "source_id":"remote-list","refresh_seq":9,"config_version":1,
        "expires_at":"2027-01-01T00:00:00Z"
    })];
    let worker = Arc::new(ManagementWorker::new(options, client, Some(runtime)));
    worker.sync_once(&server).await;
    assert!(
        lists.hits.load(Ordering::SeqCst) > hits_before,
        "restarted source never contacted its origin"
    );
    let mut changed = false;
    for _ in 0..60 {
        if blocked(&server, "changed.block.test.", false).await {
            changed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        changed,
        "restarted manual refresh did not update the answer"
    );
    let after = server.status();
    assert_eq!(after.policy_revision, original_status.policy_revision);
    assert_eq!(
        after.policy_published_at,
        original_status.policy_published_at
    );
    assert!(after.bundle_generation > original_status.bundle_generation);
    assert!(after.filter_generation > original_status.filter_generation);
    let state = server.management_state().unwrap();
    assert_eq!(state.config_version, original_state.config_version);
    assert_eq!(state.digest, original_state.digest);
    assert_eq!(state.applied_at, original_state.applied_at);
    assert_eq!(state.receipts.len(), 1);
    worker.shutdown().await;
    server.stop_shared().await;
}

#[tokio::test]
async fn manual_request_without_a_fetcher_never_writes_a_receipt() {
    let st = fixture("no-fetcher-ack");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    *lists.body.lock().unwrap() = b"managed.block.test\n".to_vec();
    set_desired(&control, 1, &desired(&format!("{list}/list"), true));
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    h.sync().await;
    let before = h.server.management_state().unwrap();
    let disk = fs::read(&st.state).unwrap();
    let hits = lists.hits.load(Ordering::SeqCst);
    h.stop().await;

    // Restart WITHOUT a subscriptions runtime: the applied bundle still binds.
    let server = Arc::new(
        DnsServer::start_durable(DurableOptions {
            state_path: st.state.clone(),
            worker_id: WORKER.to_owned(),
            config_path: Some(st.config.clone()),
            now: Utc::now(),
            hooks: None,
        })
        .await
        .unwrap(),
    );
    assert!(blocked(&server, "managed.block.test.", false).await);
    control.0.lock().unwrap().pending = vec![json!({
        "source_id":"remote-list","refresh_seq":3,"config_version":1,
        "expires_at":"2027-01-01T00:00:00Z"
    })];
    let options = ManagementOptions::load(&st.options).unwrap();
    let client = Arc::new(ManagementClient::new(&options).unwrap());
    let worker = ManagementWorker::new(options, client, None);
    worker.sync_once(&server).await;
    assert_eq!(
        server.management_state().unwrap(),
        before,
        "no-attempt ack was written"
    );
    assert_eq!(
        fs::read(&st.state).unwrap(),
        disk,
        "receipt-only write changed disk"
    );
    assert_eq!(lists.hits.load(Ordering::SeqCst), hits);
    server.stop_shared().await;
}

#[tokio::test]
async fn status_report_is_scoped_and_never_attributes_an_unapplied_url() {
    let st = fixture("scope");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    *lists.body.lock().unwrap() = b"managed.block.test\n".to_vec();
    let mut local = Config::parse(support::test_config(0, "").as_bytes()).unwrap();
    local.filter.subscriptions = Some(SubscriptionSettings {
        cache_path: st.cache.to_string_lossy().into_owned(),
        trusted_ca_pem: None,
        sources: (0..30)
            .map(|index| vantyr_network_dns::SubscriptionSourceSpec {
                id: format!("unused-{index}"),
                url: format!("{list}/list"),
                format: ListFormatSpec::Hosts,
                enabled: false,
                interval_secs: None,
                max_stale_secs: None,
                metadata: SourceMetadata {
                    title: "Unused".to_owned(),
                    publisher: "Local".to_owned(),
                    license: "local".to_owned(),
                },
            })
            .collect(),
    });
    fs::write(&st.config, serde_json::to_vec(&local).unwrap()).unwrap();
    let mut managed = desired(&format!("{list}/list"), true);
    let mut second = managed.sources[0].clone();
    second.id = "remote-list-b".to_owned();
    managed.sources.push(second);
    set_desired(&control, 1, &managed);
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    // harness rewrites config; install the extra local sources afterwards.
    fs::write(&st.config, serde_json::to_vec(&local).unwrap()).unwrap();
    h.server
        .reload(&fs::read(&st.config).unwrap(), Utc::now())
        .unwrap();
    let extras: Vec<_> = (0..40)
        .map(|index| vantyr_network_dns::SubscriptionSourceSpec {
            id: format!("extra-{index}"),
            url: format!("{list}/list"),
            format: ListFormatSpec::Hosts,
            enabled: false,
            interval_secs: None,
            max_stale_secs: None,
            metadata: SourceMetadata {
                title: "Unused".to_owned(),
                publisher: "Local".to_owned(),
                license: "local".to_owned(),
            },
        })
        .collect();
    // Fidelity: install the 40 unrelated entries BEFORE the sync that emits
    // the report we inspect. Inspecting a report made before installation only
    // proves the old report was scoped, not the current worker state.
    h.runtime.install_managed(&extras).unwrap();
    let before_count = control
        .0
        .lock()
        .unwrap()
        .status_count
        .load(Ordering::SeqCst);
    let previous_id = reports(&control).last().map(|report| report.report_id);
    h.sync().await;
    assert_eq!(
        control
            .0
            .lock()
            .unwrap()
            .status_count
            .load(Ordering::SeqCst),
        before_count + 1,
        "no fresh report after installing the extra entries"
    );
    let all = reports(&control);
    let report = all.last().unwrap().clone();
    assert!(previous_id.is_none() || Some(report.report_id) != previous_id);
    assert!(
        report.sources.len() <= 32,
        "report exceeded the server bound"
    );
    assert_eq!(
        report.sources.len(),
        2,
        "unrelated local sources leaked into report"
    );
    assert!(report
        .sources
        .iter()
        .all(|source| source.id.starts_with("remote-list")));
    assert!(report.sources[0].downloaded_sha256.is_some());
    // Wire admission: round-trip through the exact strict server DTO mirror
    // (deny_unknown_fields + the server's 32-source/32-ack shape).
    let wire = serde_json::to_vec(&report).unwrap();
    let admitted: WorkerStatusBody = serde_json::from_slice(&wire).unwrap();
    assert_eq!(admitted.report_id, report.report_id);
    assert_eq!(admitted.config_version, report.config_version);
    assert!(admitted.sources.len() <= 32 && admitted.refresh_ack.len() <= 32);
    assert_ne!(admitted.report_id, Uuid::nil());

    // Same source id, different URL in a config that cannot apply: no old-hash
    // attribution, and the config problem is not blamed on the lists.
    let mut changed = desired("https://localhost:1/dead", true);
    changed.runtime.custom_rules = Some(BAD_RULES.to_owned());
    let mut second_changed = changed.sources[0].clone();
    second_changed.id = "remote-list-b".to_owned();
    changed.sources.push(second_changed);
    set_desired(&control, 2, &changed);
    let before_count = control
        .0
        .lock()
        .unwrap()
        .status_count
        .load(Ordering::SeqCst);
    h.sync().await;
    assert_eq!(
        control
            .0
            .lock()
            .unwrap()
            .status_count
            .load(Ordering::SeqCst),
        before_count + 1
    );
    let report = reports(&control).last().unwrap().clone();
    assert!(report.sources.len() <= 32);
    assert_eq!(report.sources.len(), 2);
    let applied = report.applied.as_ref().unwrap();
    assert_eq!(applied.config_version, 1);
    assert!(applied.last_error.is_some());
    assert_eq!(report.sources[0].downloaded_sha256, None);
    assert_eq!(report.sources[0].download, DownloadState::NeverFetched);
    assert_eq!(report.sources[0].last_error, None);
    h.stop().await;
}

fn named_source(base: &str, name: &str) -> SubscriptionSourceDto {
    let mut source = desired(&format!("{base}/lists/{name}"), true)
        .sources
        .remove(0);
    source.id = name.to_owned();
    source
}

fn config_with(base: &str, names: &[&str], custom_rules: &str) -> ManagementConfig {
    ManagementConfig {
        sources: names.iter().map(|name| named_source(base, name)).collect(),
        catalog: None,
        selected_services: Vec::new(),
        runtime: RuntimeSettingsDto {
            custom_rules: Some(custom_rules.to_owned()),
            ..Default::default()
        },
    }
}

fn request_refresh(control: &Control, id: &str, seq: u64, version: u64) {
    control.0.lock().unwrap().pending = vec![json!({
        "source_id": id, "refresh_seq": seq, "config_version": version,
        "expires_at": Utc::now() + chrono::Duration::minutes(10)
    })];
}

/// The reported status of one list plus the reported configuration error.
fn reported(control: &Control, id: &str) -> (SourceStatusDto, Option<String>) {
    let report = reports(control).pop().unwrap();
    let source = report.sources.iter().find(|source| source.id == id);
    (source.unwrap().clone(), report.applied.unwrap().last_error)
}

#[tokio::test]
async fn an_edit_applies_without_downloading_while_an_existing_list_fails() {
    let st = fixture("edit-while-failing");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    lists.serve("ads", 200, "managed.block.test\n");
    set_desired(&control, 1, &config_with(&list, &["ads"], ""));
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    h.sync().await;
    let checked_at = reported(&control, "ads").0.checked_at;
    assert_eq!(lists.hits_of("ads"), 1);

    lists.serve("ads", 500, "");
    set_desired(
        &control,
        2,
        &config_with(&list, &["ads"], "||other.block.test^"),
    );
    h.sync().await;
    assert_eq!(h.server.management_state().unwrap().config_version, 2);
    assert!(blocked(&h.server, "other.block.test.", false).await);
    assert!(blocked(&h.server, "managed.block.test.", false).await);
    assert_eq!(lists.hits_of("ads"), 1, "an unchanged list was downloaded");
    let (ads, error) = reported(&control, "ads");
    assert_eq!((ads.download, error), (DownloadState::Fresh, None));
    assert_eq!(ads.checked_at, checked_at);

    // A failing refresh is the list's own problem and backs off, even for a
    // forced request that is delivered again on every poll.
    request_refresh(&control, "ads", 1, 2);
    for _ in 0..3 {
        h.sync().await;
    }
    assert_eq!(
        lists.hits_of("ads"),
        2,
        "the failed refresh did not back off"
    );
    let (ads, error) = reported(&control, "ads");
    assert_eq!(ads.download, DownloadState::FailedWithLastGood);
    assert!(ads.last_error.is_some());
    assert_eq!(error, None);

    // The next edit neither waits for it nor forgets it.
    set_desired(
        &control,
        3,
        &config_with(&list, &["ads"], "||new.block.test^"),
    );
    h.sync().await;
    assert_eq!(h.server.management_state().unwrap().config_version, 3);
    assert!(blocked(&h.server, "new.block.test.", false).await);
    assert!(blocked(&h.server, "managed.block.test.", false).await);
    assert_eq!(lists.hits_of("ads"), 2);
    assert!(reported(&control, "ads").0.last_error.is_some());

    lists.serve("ads", 200, "changed.block.test\n");
    request_refresh(&control, "ads", 2, 3);
    h.sync().await;
    h.runtime.refresh_once(&h.server, false).await;
    let (ads, error) = reported(&control, "ads");
    assert_eq!(ads.download, DownloadState::Fresh);
    assert_eq!((ads.last_error, error), (None, None));
    assert!(blocked(&h.server, "changed.block.test.", false).await);

    // Receipt-only commits keep the applied lists for the commits after them.
    for seq in 3..5 {
        request_refresh(&control, "ads", seq, 3);
        h.sync().await;
        let receipts = h.server.management_state().unwrap().receipts;
        assert_eq!(receipts.last().unwrap().refresh_seq, seq);
    }
    h.stop().await;
}

#[tokio::test]
async fn a_new_list_that_cannot_be_downloaded_does_not_hold_back_the_rest() {
    let st = fixture("new-list-failing");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    lists.serve("ads", 200, "managed.block.test\n");
    lists.serve("broken", 500, "");
    set_desired(&control, 1, &config_with(&list, &["ads"], ""));
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    h.sync().await;

    set_desired(
        &control,
        2,
        &config_with(&list, &["ads", "broken"], "||other.block.test^"),
    );
    for _ in 0..3 {
        h.sync().await;
        h.runtime.refresh_once(&h.server, false).await;
    }
    assert_eq!(h.server.management_state().unwrap().config_version, 2);
    assert!(blocked(&h.server, "managed.block.test.", false).await);
    assert!(blocked(&h.server, "other.block.test.", false).await);
    assert_eq!((lists.hits_of("ads"), lists.hits_of("broken")), (1, 1));
    let (broken, error) = reported(&control, "broken");
    assert_eq!(broken.download, DownloadState::Unavailable);
    assert!(broken.last_error.is_some());
    assert_eq!((broken.rule_count, error), (None, None));
    assert_eq!(reported(&control, "ads").0.download, DownloadState::Fresh);

    // The gap is part of the durable bundle: a local reload and a restart with
    // everything offline still work.
    fs::write(&st.config, dns_config(0, 3)).unwrap();
    h.server
        .reload(&fs::read(&st.config).unwrap(), Utc::now())
        .unwrap();
    h.stop().await;
    let runtime = build_runtime(&st, &list_ca, 60_000);
    let server = DnsServer::start_durable_with_subscriptions(
        DurableOptions {
            state_path: st.state.clone(),
            worker_id: WORKER.to_owned(),
            config_path: Some(st.config.clone()),
            now: Utc::now(),
            hooks: None,
        },
        Some(runtime.clone()),
    )
    .await
    .unwrap();
    assert!(blocked(&server, "managed.block.test.", false).await);

    lists.serve("broken", 200, "changed.block.test\n");
    runtime.refresh_once(&server, true).await;
    assert!(blocked(&server, "changed.block.test.", false).await);
    let (sources, applied) = server.subscription_status().unwrap();
    let broken = sources.iter().find(|source| source.id == "broken").unwrap();
    assert_eq!(broken.download, "fresh");
    assert_eq!((&broken.last_error, applied.last_error), (&None, None));
    server.stop_shared().await;
}

#[tokio::test]
async fn a_changed_list_url_never_keeps_the_rules_of_the_old_one() {
    let st = fixture("changed-url");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    lists.serve("ads", 200, "managed.block.test\n");
    lists.serve("moved", 500, "");
    set_desired(&control, 1, &config_with(&list, &["ads"], ""));
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    h.sync().await;

    let mut moved = config_with(&list, &["ads"], "||other.block.test^");
    moved.sources[0].url = format!("{list}/lists/moved");
    set_desired(&control, 2, &moved);
    h.sync().await;
    assert!(blocked(&h.server, "other.block.test.", false).await);
    assert!(!blocked(&h.server, "managed.block.test.", false).await);
    let (ads, _) = reported(&control, "ads");
    assert_eq!(ads.download, DownloadState::Unavailable);
    assert_eq!(ads.downloaded_sha256, None);
    h.stop().await;
}

#[tokio::test]
async fn retrying_a_rejected_config_keeps_its_downloads() {
    let st = fixture("rejected-config");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    lists.serve("ads", 200, "managed.block.test\n");
    lists.serve("extra", 200, "changed.block.test\n");
    set_desired(&control, 1, &config_with(&list, &["ads"], ""));
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    h.sync().await;

    set_desired(
        &control,
        2,
        &config_with(&list, &["ads", "extra"], BAD_RULES),
    );
    for _ in 0..4 {
        h.sync().await;
        let (ads, error) = reported(&control, "ads");
        assert!(error.is_some(), "the waiting config must stay visible");
        assert_eq!((ads.download, ads.last_error), (DownloadState::Fresh, None));
    }
    assert_eq!(h.server.management_state().unwrap().config_version, 1);
    assert_eq!((lists.hits_of("ads"), lists.hits_of("extra")), (1, 1));

    // Correcting the edit applies at once, without waiting for the backoff.
    set_desired(&control, 3, &config_with(&list, &["ads", "extra"], ""));
    h.sync().await;
    assert_eq!(h.server.management_state().unwrap().config_version, 3);
    assert!(blocked(&h.server, "changed.block.test.", false).await);
    assert_eq!((lists.hits_of("ads"), lists.hits_of("extra")), (1, 1));
    assert_eq!(reported(&control, "ads").1, None);
    h.stop().await;
}

fn marker_text(instance: &str, pid: u32, digest: &str) -> String {
    format!("v1\n{instance}\n{pid}\n{digest}\n")
}

#[tokio::test]
async fn staging_cleanup_only_reclaims_proven_owned_inactive_directories() {
    let st = fixture("cache-cleanup");
    let digest = "a".repeat(64);
    let old = st.cache.join("staging-old");
    let live_same_process = st.cache.join("staging-live-same-process");
    let pointer_target = st.cache.join("staging-active-pointer");
    let foreign = st.cache.join("staging-foreign");
    let local_file = st.cache.join("local-cache.json");
    for dir in [&old, &live_same_process, &pointer_target, &foreign] {
        fs::create_dir_all(dir).unwrap();
    }
    // Dead predecessor, ours to reclaim.
    fs::write(
        old.join(".vantyr-managed-cache"),
        marker_text("dead-instance", 999_999, &digest),
    )
    .unwrap();
    // Another live instance in THIS process: never reclaimed.
    fs::write(
        live_same_process.join(".vantyr-managed-cache"),
        marker_text("other-runtime-instance", std::process::id(), &digest),
    )
    .unwrap();
    // Named by the authoritative locator: active even with a dead marker pid.
    fs::write(
        pointer_target.join(".vantyr-managed-cache"),
        marker_text("dead-instance-two", 999_998, &digest),
    )
    .unwrap();
    fs::write(
        st.cache.join(".vantyr-managed-active"),
        format!("v1\nstaging-active-pointer\n{digest}\n"),
    )
    .unwrap();
    // Unmarked, local cache file and symlink are never guessed at.
    fs::write(foreign.join("data.json"), "operator data").unwrap();
    fs::write(&local_file, "local").unwrap();
    let outside = st.dir.join("outside");
    fs::create_dir_all(&outside).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, st.cache.join("staging-link")).unwrap();

    #[cfg(unix)]
    let live_child = std::process::Command::new("sleep").arg("30").spawn().ok();
    #[cfg(unix)]
    if let Some(child) = &live_child {
        let live_other_pid = st.cache.join("staging-live-other-pid");
        fs::create_dir_all(&live_other_pid).unwrap();
        fs::write(
            live_other_pid.join(".vantyr-managed-cache"),
            marker_text("other-process", child.id(), &digest),
        )
        .unwrap();
    }

    let runtime = build_runtime(&st, "unused", 60_000);
    let staged = runtime.stage_managed(&[]).unwrap();
    assert!(
        !old.exists(),
        "owned inactive staging dir was not reclaimed"
    );
    assert!(
        live_same_process.exists(),
        "live other instance in this process was deleted"
    );
    assert!(pointer_target.exists(), "active locator target was deleted");
    assert!(foreign.exists(), "unmarked directory was removed");
    assert!(local_file.exists(), "local cache file was removed");
    assert!(
        st.cache.join("staging-link").exists(),
        "symlink was followed/removed"
    );
    #[cfg(unix)]
    if live_child.is_some() {
        assert!(
            st.cache.join("staging-live-other-pid").exists(),
            "live other process cache was deleted"
        );
    }
    drop(staged);
    runtime.shutdown().await;
    #[cfg(unix)]
    if let Some(mut child) = live_child {
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[tokio::test]
async fn corrupt_cache_restart_binds_and_recovers_after_manual_retry() {
    let st = fixture("corrupt-cache");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    *lists.body.lock().unwrap() = b"managed.block.test\n".to_vec();
    set_desired(&control, 1, &desired(&format!("{list}/list"), true));
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    h.sync().await;
    let original = h.server.status();
    let original_applied = h.server.management_state().unwrap();
    h.stop().await;

    let active_file = fs::read_dir(&st.cache)
        .unwrap()
        .flat_map(|entry| {
            let dir = entry.unwrap().path();
            if dir.is_dir() {
                fs::read_dir(dir)
                    .unwrap()
                    .map(|inner| inner.unwrap().path())
                    .collect::<Vec<_>>()
            } else {
                vec![dir]
            }
        })
        .find(|path| path.extension().is_some_and(|ext| ext == "json"))
        .expect("activated managed cache");
    fs::write(&active_file, b"{corrupt").unwrap();
    let hits_before_restart = lists.hits.load(Ordering::SeqCst);
    let runtime = build_runtime(&st, &list_ca, 100);
    let options = ManagementOptions::load(&st.options).unwrap();
    let client = Arc::new(ManagementClient::new(&options).unwrap());
    let server = Arc::new(
        DnsServer::start_durable_with_subscriptions(
            DurableOptions {
                state_path: st.state.clone(),
                worker_id: WORKER.to_owned(),
                config_path: Some(st.config.clone()),
                now: Utc::now(),
                hooks: None,
            },
            Some(runtime.clone()),
        )
        .await
        .unwrap(),
    );
    assert_eq!(server.status(), original);
    assert!(
        lists.hits.load(Ordering::SeqCst) == hits_before_restart,
        "restart downloaded before binding the applied bundle"
    );
    assert!(blocked(&server, "managed.block.test.", false).await);
    let (sources, _) = runtime.status();
    assert_eq!(sources[0].download, "quarantined");

    // Operator removes the corrupt cache; the next manual request attempts a
    // real fetch and only then writes a receipt.
    for path in fs::read_dir(&st.cache).unwrap().flat_map(|entry| {
        let dir = entry.unwrap().path();
        if dir.is_dir() {
            fs::read_dir(dir)
                .unwrap()
                .map(|inner| inner.unwrap().path())
                .collect::<Vec<_>>()
        } else {
            vec![dir]
        }
    }) {
        if path.extension().is_some_and(|ext| ext == "json") {
            fs::remove_file(path).unwrap();
        }
    }
    let hits = lists.hits.load(Ordering::SeqCst);
    // The origin content changes while the cache is repaired. The ONLY trigger
    // is the ordinary coordinator/manual path: production never calls the
    // rehydrate helper, so recovery must come from `sync_once` alone.
    *lists.body.lock().unwrap() = b"changed.block.test\n".to_vec();
    control.0.lock().unwrap().pending = vec![json!({
        "source_id":"remote-list","refresh_seq":5,"config_version":1,
        "expires_at":"2027-01-01T00:00:00Z"
    })];
    let worker = Arc::new(ManagementWorker::new(
        options,
        client,
        Some(runtime.clone()),
    ));
    worker.sync_once(&server).await;
    assert!(
        lists.hits.load(Ordering::SeqCst) > hits,
        "repaired quarantined source never contacted the origin"
    );
    assert_eq!(server.management_state().unwrap().receipts.len(), 1);
    let mut recovered = false;
    for _ in 0..60 {
        if blocked(&server, "changed.block.test.", false).await
            && blocked(&server, "changed.block.test.", true).await
        {
            recovered = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(recovered, "changed answer never applied over UDP and TCP");
    assert_eq!(
        server.management_state().unwrap().applied_at,
        original_applied.applied_at,
        "recovery must not freshen the original management applied age"
    );
    worker.shutdown().await;
    server.stop_shared().await;
}

#[tokio::test]
async fn restart_preserves_exact_active_cache_view_and_serves_offline() {
    let st = fixture("restart-cache-view");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    *lists.body.lock().unwrap() = b"managed.block.test\n".to_vec();
    set_desired(&control, 1, &desired(&format!("{list}/list"), true));
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    h.sync().await;
    let (before_all, _) = h.runtime.status();
    assert_eq!(before_all.len(), 1);
    let before = before_all[0].clone();
    assert!(before.bytes > 0, "no bytes cached before restart");
    assert!(before.content_version.is_some(), "no hash before restart");
    let hits = lists.hits.load(Ordering::SeqCst);
    h.stop().await;

    // Fresh runtime, durable bundle intact, control plane not polled.
    let runtime = build_runtime(&st, &list_ca, 60_000);
    let server = Arc::new(
        DnsServer::start_durable_with_subscriptions(
            DurableOptions {
                state_path: st.state.clone(),
                worker_id: WORKER.to_owned(),
                config_path: Some(st.config.clone()),
                now: Utc::now(),
                hooks: None,
            },
            Some(runtime.clone()),
        )
        .await
        .unwrap(),
    );
    assert_eq!(
        lists.hits.load(Ordering::SeqCst),
        hits,
        "restart downloaded before binding the applied bundle"
    );
    let (after_all, _) = runtime.status();
    assert_eq!(after_all.len(), 1);
    let after = after_all[0].clone();
    assert_eq!(after.id, before.id);
    assert_eq!(after.download, before.download);
    assert_eq!(
        after.bytes, before.bytes,
        "restarted fetcher lost cached bytes"
    );
    assert_eq!(
        after.content_version, before.content_version,
        "restarted fetcher lost the applied hash"
    );
    assert_eq!(
        after.fetched_at, before.fetched_at,
        "fetched_at was freshened"
    );
    assert_eq!(
        after.content_changed_at, before.content_changed_at,
        "content time was freshened"
    );
    assert_eq!(after.rule_count, before.rule_count);
    assert!(blocked(&server, "managed.block.test.", false).await);

    // The production-faithful layout keeps the snapshot inside the active
    // staging cache named by the authoritative locator.
    let locator = fs::read_to_string(st.cache.join(".vantyr-managed-active")).unwrap();
    let name = locator.lines().nth(1).unwrap();
    let snapshot = st.cache.join(name).join("remote-list.json");
    assert!(snapshot.exists(), "active cache snapshot is missing");
    let persisted: serde_json::Value =
        serde_json::from_slice(&fs::read(&snapshot).unwrap()).unwrap();
    assert_eq!(
        persisted["sha256"].as_str().unwrap(),
        after.content_version.unwrap()
    );
    server.stop_shared().await;
}

#[tokio::test]
async fn two_instances_same_process_shared_root_keep_each_others_active_cache() {
    let st = fixture("two-runtimes");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    *lists.body.lock().unwrap() = b"managed.block.test\n".to_vec();
    set_desired(&control, 1, &desired(&format!("{list}/list"), true));
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    h.sync().await;
    let locator = fs::read_to_string(st.cache.join(".vantyr-managed-active")).unwrap();
    let name = locator.lines().nth(1).unwrap().to_owned();
    let active = st.cache.join(&name);
    let snapshot = active.join("remote-list.json");
    assert!(snapshot.exists(), "no activated managed cache");
    let bytes = fs::read(&snapshot).unwrap();

    // Independent runtime B shares the same root and pid. Staging runs its
    // reclaim pass; A's ACTIVE cache must survive untouched.
    let runtime_b = build_runtime(&st, &list_ca, 60_000);
    let staged_b = runtime_b.stage_managed(&[]).unwrap();
    assert!(
        active.exists(),
        "B reclaimed A's active cache in this process"
    );
    assert_eq!(
        fs::read(&snapshot).unwrap(),
        bytes,
        "A's cache was modified"
    );
    drop(staged_b);
    runtime_b.shutdown().await;
    assert!(active.exists());
    h.stop().await;
}

#[tokio::test]
async fn reclaim_only_old_inactive_owned_cache_after_a_valid_switch() {
    let st = fixture("reclaim-after-switch");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    *lists.body.lock().unwrap() = b"managed.block.test\n".to_vec();
    set_desired(&control, 1, &desired(&format!("{list}/list"), true));
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    h.sync().await;
    let first = fs::read_to_string(st.cache.join(".vantyr-managed-active"))
        .unwrap()
        .lines()
        .nth(1)
        .unwrap()
        .to_owned();
    let first_dir = st.cache.join(&first);
    assert!(first_dir.exists(), "v1 active cache is missing");

    // A second, valid config publishes a NEW candidate and switches the
    // locator to it. Only then is the old cache inactive and reclaimable.
    let mut second_config = desired(&format!("{list}/list"), true);
    second_config.sources[0].interval_secs = Some(600);
    set_desired(&control, 2, &second_config);
    h.sync().await;
    assert_eq!(
        h.server.management_state().unwrap().config_version,
        2,
        "second config was not applied"
    );
    let second = fs::read_to_string(st.cache.join(".vantyr-managed-active"))
        .unwrap()
        .lines()
        .nth(1)
        .unwrap()
        .to_owned();
    assert_ne!(
        first, second,
        "valid switch did not move the active pointer"
    );
    assert!(st.cache.join(&second).exists());
    assert!(
        first_dir.exists(),
        "old cache was reclaimed before the switch was durable"
    );
    let staged = h.runtime.stage_managed(&[]).unwrap();
    assert!(
        !first_dir.exists(),
        "old inactive owned cache was never reclaimed"
    );
    assert!(
        st.cache.join(&second).exists(),
        "valid switch target was reclaimed"
    );
    drop(staged);
    h.stop().await;
}

#[test]
fn single_source_config_matches_stage_a_stale_bound_without_network() {
    let base = vantyr_network_dns::SubscriptionSourceSpec {
        id: "operator-list".to_owned(),
        url: "https://example.test/hosts.txt".to_owned(),
        format: ListFormatSpec::Hosts,
        enabled: true,
        interval_secs: None,
        max_stale_secs: None,
        metadata: SourceMetadata {
            title: "Operator list".to_owned(),
            publisher: "Operator".to_owned(),
            license: "asserted".to_owned(),
        },
    };
    let default_cfg = vantyr_network_dns::single_source_config(&base);
    assert_eq!(default_cfg.limits.max_stale_secs, 3 * 24 * 60 * 60);
    default_cfg.validate().unwrap();

    // Stage A accepts 7 days; the production factory must not reject it by
    // validating against the library's 3-day default. No socket is opened.
    let legal = vantyr_network_dns::SubscriptionSourceSpec {
        max_stale_secs: Some(7 * 24 * 60 * 60),
        ..base.clone()
    };
    let cfg = vantyr_network_dns::single_source_config(&legal);
    assert_eq!(cfg.limits.max_stale_secs, 7 * 24 * 60 * 60);
    cfg.validate().unwrap();
    let st = fixture("bounds-parity");
    Fetcher::new(
        &st.cache,
        &cfg,
        vantyr_network_dns::FormatValidator::new(legal.format),
    )
    .unwrap();

    // One second beyond the hard library bound is rejected, never clipped.
    let illegal = vantyr_network_dns::SubscriptionSourceSpec {
        max_stale_secs: Some(7 * 24 * 60 * 60 + 1),
        ..base
    };
    assert!(vantyr_network_dns::single_source_config(&illegal)
        .validate()
        .is_err());
}

#[tokio::test]
async fn active_cache_locator_write_failure_is_reported_without_freshening() {
    let st = fixture("locator-write-failure");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    *lists.body.lock().unwrap() = b"managed.block.test\n".to_vec();
    set_desired(&control, 1, &desired(&format!("{list}/list"), true));
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    // A directory at the destination forces atomic rename to fail even when
    // tests run as root; permission-based fault injection would be unreliable.
    fs::create_dir(st.cache.join(".vantyr-managed-active")).unwrap();
    h.sync().await;
    assert!(blocked(&h.server, "managed.block.test.", false).await);
    let state = h.server.management_state().unwrap();
    let generation = h.server.status().bundle_generation;
    let diagnostic = h.runtime.status().1.cache_error.unwrap();
    assert!(diagnostic.starts_with("active cache locator write failed:"));
    assert!(diagnostic.len() <= 200);
    // The configuration itself is applied, so that is what the server is told.
    let report = reports(&control).pop().unwrap();
    assert_eq!(report.applied.unwrap().last_error, None);
    h.sync().await;
    assert_eq!(
        h.server.management_state().unwrap().applied_at,
        state.applied_at
    );
    assert_eq!(h.server.status().bundle_generation, generation);
    h.stop().await;
}

#[tokio::test]
async fn active_cache_locator_removal_failure_is_reported() {
    let st = fixture("locator-removal-failure");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let (list, list_ca, lists, _list_guard) = start_list_server().await;
    *lists.body.lock().unwrap() = b"managed.block.test\n".to_vec();
    set_desired(&control, 1, &desired(&format!("{list}/list"), true));
    let h = harness(&st, &list, &list_ca, &mgmt, &ca).await;
    h.sync().await;
    let locator = st.cache.join(".vantyr-managed-active");
    fs::remove_file(&locator).unwrap();
    fs::create_dir(&locator).unwrap();
    set_desired(&control, 2, &ManagementConfig::default());
    h.sync().await;
    assert_eq!(h.server.management_state().unwrap().config_version, 2);
    let report = reports(&control).pop().unwrap();
    assert_eq!(report.applied.unwrap().last_error, None);
    let diagnostic = h.runtime.status().1.cache_error.unwrap();
    assert!(diagnostic.starts_with("active cache locator removal failed:"));
    assert!(diagnostic.len() <= 200);
    h.stop().await;
}

/// v2 desired runtime settings are applied through the one durable bundle;
/// the version gate and a failed desired read never poison last-known-good;
/// a clear command executes against the live cache without a generation bump;
/// and an offline restart keeps the applied settings and their original age.
#[tokio::test]
async fn v2_runtime_settings_apply_clear_and_survive_restart() {
    let st = fixture("runtime-settings");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let selection = json!({"strategy": "user_provided_order", "concurrency": 1});
    let mut local: Value = serde_json::from_slice(&dns_config(0, 2)).unwrap();
    local["upstream_selection"] = selection.clone();
    local["private_reverse"] = json!({"enabled":false});
    fs::write(&st.config, serde_json::to_vec(&local).unwrap()).unwrap();
    fs::write(
        &st.options,
        serde_json::to_vec(&json!({
            "origin": mgmt,
            "ca_pem_path": st.dir.join("ca.pem"),
            "credential_file": st.credential,
            "household_id": HOUSEHOLD,
            "gateway_id": GATEWAY,
            "poll_interval_secs": 3600,
            "request_timeout_secs": 5,
            "max_response_bytes": 32768
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        &st.credential,
        format!("Bearer {GATEWAY}.{}\n", "a".repeat(43)),
    )
    .unwrap();
    fs::write(st.dir.join("ca.pem"), ca.as_bytes()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for file in [&st.options, &st.credential, &st.dir.join("ca.pem")] {
            fs::set_permissions(file, fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    let settings = RuntimeSettingsDto {
        cache: CacheSettingsDto {
            dnssec: false,
            enabled: true,
            max_entries: 64,
            positive_min_ttl_secs: Some(60),
            positive_max_ttl_secs: Some(60),
            negative_min_ttl_secs: None,
            negative_max_ttl_secs: None,
        },
        deny: DenySettingsDto::Refused,
        safe_search: None,
        device_safe_search: BTreeMap::new(),
        block_page_html: None,
        local_records: None,
        upstream_settings: None,
        access_settings: None,
        device_dns: BTreeMap::new(),
        custom_rules: None,
        answer_settings: None,
    };
    let desired = ManagementConfig {
        sources: Vec::new(),
        catalog: None,
        selected_services: Vec::new(),
        runtime: settings,
    };
    set_desired(&control, 7, &desired);
    let options = ManagementOptions::load(&st.options).unwrap();
    let client = Arc::new(ManagementClient::new(&options).unwrap());
    let durable = || DurableOptions {
        state_path: st.state.clone(),
        worker_id: WORKER.to_owned(),
        config_path: Some(st.config.clone()),
        now: policy_stamp().parse().unwrap(),
        hooks: None,
    };
    let server = Arc::new(DnsServer::start_durable(durable()).await.unwrap());
    let policy_before = server.status();
    let worker = ManagementWorker::new(options, client, None);
    worker.sync_once(&server).await;
    let applied = server
        .management_state()
        .expect("settings were not applied");
    assert_eq!(applied.config_version, 7);
    assert_eq!(applied.config.runtime.cache.max_entries, 64);
    assert_eq!(server.local_config().cache.max_entries, 64);
    assert!(
        !server
            .local_config()
            .private_reverse
            .as_ref()
            .unwrap()
            .enabled
    );
    assert_eq!(
        serde_json::to_value(server.local_config()).unwrap()["upstream_selection"],
        selection
    );
    assert_eq!(server.local_config().cache.positive_min_ttl_secs, Some(60));
    assert!(matches!(
        server.local_config().deny,
        vantyr_network_dns::config::DenyConfig::Refused
    ));
    let policy_after = server.status();
    assert_eq!(policy_after.policy_revision, policy_before.policy_revision);
    assert_eq!(
        policy_after.policy_published_at,
        policy_before.policy_published_at
    );
    let generation = policy_after.bundle_generation;

    // A failed desired read refuses honestly: no new apply, no LKG mutation.
    control.0.lock().unwrap().reject_digest = true;
    worker.sync_once(&server).await;
    assert_eq!(server.management_state().unwrap(), applied);
    assert_eq!(server.local_config().cache.max_entries, 64);
    assert!(
        !server
            .local_config()
            .private_reverse
            .as_ref()
            .unwrap()
            .enabled
    );
    assert_eq!(
        serde_json::to_value(server.local_config()).unwrap()["upstream_selection"],
        selection
    );
    control.0.lock().unwrap().reject_digest = false;

    // One delivered clear is executed once and reported truthfully. It never
    // persists a receipt, so it must not bump the bundle generation.
    control.0.lock().unwrap().pending_clear = vec![json!({
        "clear_seq": 1,
        "config_version": 7,
        "expires_at": "2027-01-01T00:00:00Z"
    })];
    worker.sync_once(&server).await;
    let all_reports = reports(&control);
    let last = all_reports.last().unwrap();
    assert_eq!(last.clear_ack.len(), 1);
    assert_eq!(last.clear_ack[0].clear_seq, 1);
    assert_eq!(last.clear_ack[0].config_version, 7);
    assert_eq!(server.status().bundle_generation, generation);
    assert_eq!(
        server.management_state().unwrap().applied_at,
        applied.applied_at
    );
    // The exact in-memory ack is replayed, not a second fabricated clear.
    worker.sync_once(&server).await;
    let all_reports = reports(&control);
    assert_eq!(all_reports.last().unwrap().clear_ack.len(), 1);

    // Offline restart from the single bundle keeps settings and original age.
    server.stop_shared().await;
    let restarted = DnsServer::start_durable(durable()).await.unwrap();
    assert_eq!(restarted.local_config().cache.max_entries, 64);
    assert!(
        !restarted
            .local_config()
            .private_reverse
            .as_ref()
            .unwrap()
            .enabled
    );
    assert_eq!(
        serde_json::to_value(restarted.local_config()).unwrap()["upstream_selection"],
        selection
    );
    assert_eq!(
        restarted.management_state().unwrap().applied_at,
        applied.applied_at
    );
    assert_eq!(
        restarted.status().policy_published_at,
        policy_before.policy_published_at
    );
    restarted.stop().await;
}

// ─── Managed global SafeSearch foundation ───────────────────────────────────

fn config_value(port: u16, revision: u64) -> Value {
    serde_json::from_slice(&dns_config(port, revision)).unwrap()
}

/// Local operator config with the fixed block-page listener enabled on an OS
/// assigned loopback port. The page is a transport only: no DNS policy, Host,
/// device or reason is consulted by its service.
fn config_value_with_page(port: u16, revision: u64) -> Value {
    let mut value = config_value(port, revision);
    value["sinkhole_page_listener"] = json!({
        "enabled": true,
        "bind": { "address": "127.0.0.1", "port": 0 }
    });
    value
}

fn managed_block_page(html: Option<String>) -> ManagementConfig {
    let mut desired = managed_safe_search(None);
    desired.runtime.block_page_html = html;
    desired
}

/// One HTTP/1 request through the maintained hyper client. Only the method and
/// target are supplied; every response byte is collected so HEAD can be
/// checked for an empty entity with the same Content-Length.
async fn page_get(addr: SocketAddr, method: Method) -> (StatusCode, axum::http::HeaderMap, Bytes) {
    let stream = TcpStream::connect(addr).await.unwrap();
    let (mut sender, conn) = handshake(TokioIo::new(stream)).await.unwrap();
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let request = Request::builder()
        .method(method)
        .uri("http://blocked.example/")
        .body(Empty::<Bytes>::new())
        .unwrap();
    let response = sender.send_request(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = BodyExt::collect(response.into_body())
        .await
        .unwrap()
        .to_bytes();
    (status, headers, body)
}

fn write_worker_files(st: &Fixture, mgmt_base: &str, ca_pem: &str) {
    fs::write(
        &st.options,
        serde_json::to_vec(&json!({
            "origin": mgmt_base,
            "ca_pem_path": st.dir.join("ca.pem"),
            "credential_file": st.credential,
            "household_id": HOUSEHOLD,
            "gateway_id": GATEWAY,
            "poll_interval_secs": 3600,
            "request_timeout_secs": 5,
            "max_response_bytes": 32768
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        &st.credential,
        format!("Bearer {GATEWAY}.{}\n", "a".repeat(43)),
    )
    .unwrap();
    fs::write(st.dir.join("ca.pem"), ca_pem.as_bytes()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for file in [&st.options, &st.credential, &st.dir.join("ca.pem")] {
            fs::set_permissions(file, fs::Permissions::from_mode(0o600)).unwrap();
        }
    }
}

fn durable_options(st: &Fixture) -> DurableOptions {
    DurableOptions {
        state_path: st.state.clone(),
        worker_id: WORKER.to_owned(),
        config_path: Some(st.config.clone()),
        now: policy_stamp().parse().unwrap(),
        hooks: None,
    }
}

fn local_worker(st: &Fixture) -> ManagementWorker {
    let options = ManagementOptions::load(&st.options).unwrap();
    let client = Arc::new(ManagementClient::new(&options).unwrap());
    ManagementWorker::new(options, client, None)
}

/// Real loopback control plane, real durable worker and a real local operator
/// file. No subscription runtime is needed: these tests exercise the runtime
/// settings overlay and its local/baseline bookkeeping, not list delivery.
async fn standalone(
    st: &Fixture,
    mgmt_base: &str,
    ca_pem: &str,
    local: Value,
) -> (Arc<DnsServer>, ManagementWorker) {
    fs::write(&st.config, serde_json::to_vec(&local).unwrap()).unwrap();
    write_worker_files(st, mgmt_base, ca_pem);
    let server = Arc::new(DnsServer::start_durable(durable_options(st)).await.unwrap());
    let worker = local_worker(st);
    (server, worker)
}

fn safe(
    enabled: bool,
    google: bool,
    bing: bool,
    youtube: SafeSearchYouTubeDto,
) -> SafeSearchSettingsDto {
    SafeSearchSettingsDto {
        enabled,
        google,
        bing,
        youtube,
    }
}

fn managed_safe_search(safe_search: Option<SafeSearchSettingsDto>) -> ManagementConfig {
    ManagementConfig {
        sources: Vec::new(),
        catalog: None,
        selected_services: Vec::new(),
        runtime: RuntimeSettingsDto {
            cache: CacheSettingsDto::default(),
            deny: DenySettingsDto::default(),
            safe_search,
            ..Default::default()
        },
    }
}

#[tokio::test]
async fn managed_safe_search_off_reset_restores_local_on() {
    let st = fixture("safesearch-on-off-reset");
    let (mgmt, ca, control, _guard) = start_control().await;
    let mut local = config_value(0, 2);
    local["safe_search"] = json!({"enabled": true, "google": true});
    let (server, worker) = standalone(&st, &mgmt, &ca, local).await;
    assert!(server.local_config().safe_search.enabled);

    // A disabled master may retain requested providers: no invented restriction.
    set_desired(
        &control,
        1,
        &managed_safe_search(Some(safe(false, true, true, SafeSearchYouTubeDto::Off))),
    );
    worker.sync_once(&server).await;
    assert!(!server.local_config().safe_search.enabled);
    assert!(server.local_config().safe_search.google);
    assert!(server.local_config().safe_search.bing);
    let applied = server.management_state().unwrap();
    let baseline = applied.captured_local_safe_search.clone().unwrap();
    assert!(baseline.enabled && baseline.google && !baseline.bing);

    // Reset is an ordinary newer desired config whose runtime omits the
    // optional field; it advances the generation once and clears bookkeeping.
    let generation = server.status().bundle_generation;
    set_desired(&control, 2, &managed_safe_search(None));
    worker.sync_once(&server).await;
    assert_eq!(server.local_config().safe_search, baseline);
    let after = server.management_state().unwrap();
    assert!(after.config.runtime.safe_search.is_none());
    assert!(after.captured_local_safe_search.is_none());
    assert_eq!(after.config_version, 2);
    assert_eq!(server.status().bundle_generation, generation + 1);
    server.stop_shared().await;
}

#[tokio::test]
async fn managed_safe_search_on_reset_restores_local_off() {
    let st = fixture("safesearch-off-on-reset");
    let (mgmt, ca, control, _guard) = start_control().await;
    let mut local = config_value(0, 2);
    local["safe_search"] = json!({"enabled": false, "google": true});
    let (server, worker) = standalone(&st, &mgmt, &ca, local).await;
    assert!(!server.local_config().safe_search.enabled);

    set_desired(
        &control,
        1,
        &managed_safe_search(Some(safe(true, false, true, SafeSearchYouTubeDto::Strict))),
    );
    worker.sync_once(&server).await;
    assert!(server.local_config().safe_search.enabled);
    assert!(server.local_config().safe_search.bing);
    assert_eq!(
        server.local_config().safe_search.youtube,
        YouTubeSafeSearch::Strict
    );
    let baseline = server
        .management_state()
        .unwrap()
        .captured_local_safe_search
        .clone()
        .unwrap();
    assert!(!baseline.enabled);

    set_desired(&control, 2, &managed_safe_search(None));
    worker.sync_once(&server).await;
    assert_eq!(server.local_config().safe_search, baseline);
    assert!(server
        .management_state()
        .unwrap()
        .captured_local_safe_search
        .is_none());
    server.stop_shared().await;
}

#[tokio::test]
async fn local_reload_while_managed_refreshes_baseline_before_reset() {
    let st = fixture("safesearch-reload-baseline");
    let (mgmt, ca, control, _guard) = start_control().await;
    let mut local = config_value(0, 2);
    local["safe_search"] = json!({"enabled": true, "google": true});
    let (server, worker) = standalone(&st, &mgmt, &ca, local).await;

    set_desired(
        &control,
        1,
        &managed_safe_search(Some(safe(false, true, true, SafeSearchYouTubeDto::Off))),
    );
    worker.sync_once(&server).await;
    assert!(!server.local_config().safe_search.enabled);
    assert_eq!(
        server
            .management_state()
            .unwrap()
            .captured_local_safe_search
            .as_ref()
            .unwrap()
            .youtube,
        YouTubeSafeSearch::Off
    );

    // A genuine local file reload carries fresh raw operator intent. It must
    // become the new baseline BEFORE the managed effective value is carried on.
    let mut reloaded = config_value(0, 3);
    reloaded["safe_search"] = json!({"enabled": true, "youtube": "moderate"});
    fs::write(&st.config, serde_json::to_vec(&reloaded).unwrap()).unwrap();
    server
        .reload(&fs::read(&st.config).unwrap(), Utc::now())
        .unwrap();
    assert!(!server.local_config().safe_search.enabled);
    let baseline = server
        .management_state()
        .unwrap()
        .captured_local_safe_search
        .clone()
        .unwrap();
    assert!(baseline.enabled);
    assert_eq!(baseline.youtube, YouTubeSafeSearch::Moderate);

    set_desired(&control, 2, &managed_safe_search(None));
    worker.sync_once(&server).await;
    let restored = server.local_config().safe_search;
    assert!(restored.enabled);
    assert_eq!(restored.youtube, YouTubeSafeSearch::Moderate);
    assert!(server
        .management_state()
        .unwrap()
        .captured_local_safe_search
        .is_none());
    server.stop_shared().await;
}

#[tokio::test]
async fn durable_restart_then_reset_restores_persisted_local_baseline() {
    let st = fixture("safesearch-restart-reset");
    let (mgmt, ca, control, _guard) = start_control().await;
    let mut local = config_value(0, 2);
    local["safe_search"] = json!({"enabled": false, "bing": true});
    let (server, worker) = standalone(&st, &mgmt, &ca, local).await;

    set_desired(
        &control,
        1,
        &managed_safe_search(Some(safe(
            true,
            true,
            false,
            SafeSearchYouTubeDto::Moderate,
        ))),
    );
    worker.sync_once(&server).await;
    let baseline = server
        .management_state()
        .unwrap()
        .captured_local_safe_search
        .clone()
        .unwrap();
    assert!(!baseline.enabled);
    let persisted: Value = serde_json::from_slice(&fs::read(&st.state).unwrap()).unwrap();
    assert!(persisted["policy"]["management"]["captured_local_safe_search"].is_object());

    server.stop_shared().await;
    let restarted = Arc::new(
        DnsServer::start_durable(durable_options(&st))
            .await
            .unwrap(),
    );
    assert_eq!(
        restarted
            .management_state()
            .unwrap()
            .captured_local_safe_search,
        Some(baseline.clone())
    );
    assert!(restarted.local_config().safe_search.enabled);

    let worker = local_worker(&st);
    set_desired(&control, 2, &managed_safe_search(None));
    worker.sync_once(&restarted).await;
    assert_eq!(restarted.local_config().safe_search, baseline);
    assert!(restarted
        .management_state()
        .unwrap()
        .captured_local_safe_search
        .is_none());
    restarted.stop_shared().await;
}

#[tokio::test]
async fn device_safe_search_override_stays_authoritative_through_managed_global() {
    let st = fixture("safesearch-device-override");
    let (mgmt, ca, control, _guard) = start_control().await;
    let mut local = config_value(0, 2);
    local["safe_search"] = json!({"enabled": true, "google": true});
    local["devices"][0]["safe_search"] = json!({"enabled": true, "bing": true});
    let (server, worker) = standalone(&st, &mgmt, &ca, local).await;

    set_desired(
        &control,
        1,
        &managed_safe_search(Some(safe(false, true, true, SafeSearchYouTubeDto::Off))),
    );
    worker.sync_once(&server).await;
    assert!(!server.local_config().safe_search.enabled);
    let device = server
        .local_config()
        .effective_safe_search(mapped())
        .clone();
    assert!(device.enabled && device.bing && !device.google);

    set_desired(&control, 2, &managed_safe_search(None));
    worker.sync_once(&server).await;
    assert!(server.local_config().safe_search.enabled);
    assert_eq!(
        server.local_config().effective_safe_search(mapped()),
        &device
    );
    server.stop_shared().await;
}

#[test]
fn omitted_safe_search_keeps_pinned_fixture_bytes_and_digest() {
    const READ: &str = include_str!("../../../tests/network-contracts/dns-management/read.json");
    let expected: Value = serde_json::from_str(READ).unwrap();
    let response: WorkerReadResponse = serde_json::from_value(expected.clone()).unwrap();
    let config = response.config.unwrap();
    assert!(config.runtime.safe_search.is_none());
    assert!(config.runtime.device_safe_search.is_empty());
    assert_eq!(
        config_digest(&config),
        "4652ce3244e14658db02de0c05520507d0d92619a434a6a455a8309f5dbb6d37"
    );
    assert_eq!(serde_json::to_value(&config).unwrap(), expected["config"]);
}

#[test]
fn safe_search_dto_rejects_unknown_mode_fields_and_missing_required_enabled() {
    const READ: &str = include_str!("../../../tests/network-contracts/dns-management/read.json");
    let base: Value = serde_json::from_str::<Value>(READ).unwrap()["config"].clone();

    for bad in [
        json!({"enabled": true, "youtube": "bogus"}),
        json!({"enabled": true, "ipv4": "192.0.2.1"}),
        json!({"enabled": true, "domain": "example.invalid"}),
        json!({"youtube": "strict"}),
    ] {
        let mut value = base.clone();
        value["runtime"]["safe_search"] = bad;
        assert!(
            serde_json::from_value::<ManagementConfig>(value).is_err(),
            "invalid safe_search accepted"
        );
    }
    let mut good = base.clone();
    good["runtime"]["safe_search"] = json!({"enabled": true, "youtube": "moderate"});
    let parsed: ManagementConfig = serde_json::from_value(good).unwrap();
    assert_eq!(
        parsed.runtime.safe_search.unwrap().youtube,
        SafeSearchYouTubeDto::Moderate
    );

    let mut old = base.clone();
    old.as_object_mut().unwrap().remove("runtime");
    assert!(serde_json::from_value::<ManagementConfig>(old).is_err());
}

#[tokio::test]
async fn equal_version_with_changed_safe_search_digest_is_rejected() {
    let st = fixture("safesearch-equal-version");
    let (mgmt, ca, control, _guard) = start_control().await;
    let (server, worker) = standalone(&st, &mgmt, &ca, config_value(0, 2)).await;

    set_desired(
        &control,
        1,
        &managed_safe_search(Some(safe(true, true, false, SafeSearchYouTubeDto::Off))),
    );
    worker.sync_once(&server).await;
    let state = server.management_state().unwrap();
    let generation = server.status().bundle_generation;

    set_desired(
        &control,
        1,
        &managed_safe_search(Some(safe(true, false, true, SafeSearchYouTubeDto::Strict))),
    );
    worker.sync_once(&server).await;
    assert_eq!(server.management_state().unwrap(), state);
    assert_eq!(server.status().bundle_generation, generation);
    assert!(server.local_config().safe_search.google);
    server.stop_shared().await;
}

// ─── Managed per-device SafeSearch (worker/DTO foundation) ──────────────────

const DEVICE_A: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
const DEVICE_B: &str = "bbbbbbbb-cccc-dddd-eeee-ffffffffffff";
const DEVICE_C: &str = "cccccccc-dddd-eeee-ffff-000000000000";

fn device_id(raw: &str) -> Uuid {
    Uuid::parse_str(raw).unwrap()
}

/// Minimal authoritative loopback upstream for the two rewrite targets and the
/// original question names. Every target is local to this process: no public
/// resolver, host DNS or provider address is used.
fn safesearch_upstream_config(port: u16) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "household_id": HOUSEHOLD,
        "policy_revision": 3,
        "bind": { "address": "127.0.0.1", "port": port },
        "local_zones": {
            "forcesafesearch.google.com.": [
                { "type": "a", "name": "forcesafesearch.google.com.", "ttl": 60, "addr": "192.0.2.120" }
            ],
            "strict.bing.com.": [
                { "type": "a", "name": "strict.bing.com.", "ttl": 60, "addr": "192.0.2.220" }
            ],
            "www.google.com.": [
                { "type": "a", "name": "www.google.com.", "ttl": 30, "addr": "192.0.2.10" }
            ],
            "www.bing.com.": [
                { "type": "a", "name": "www.bing.com.", "ttl": 30, "addr": "192.0.2.20" }
            ]
        },
        "profiles": {
            "adult": [
                { "effect": "allow", "match": { "type": "suffix", "value": "com" }, "reason": "upstream allow" }
            ],
            "restricted": [
                { "effect": "deny", "match": { "type": "suffix", "value": "com" }, "reason": "upstream deny" }
            ]
        },
        "default_device_profile": "adult"
    }))
    .unwrap()
}

/// Two real operator devices: A has a raw local override (a `Some` baseline),
/// B has none (a `None` baseline that means inherit global). An optional third
/// device has no managed entry and must keep inheriting the global default.
fn safesearch_local(upstream: SocketAddr, third_device: bool) -> Value {
    let mut value = config_value(0, 2);
    value["upstreams"] = json!([upstream.to_string()]);
    value["safe_search"] = json!({ "enabled": true, "google": true, "bing": false });
    value["profiles"]["adult"] = json!([
        { "effect": "allow", "match": { "type": "suffix", "value": "google.com" }, "reason": "google" },
        { "effect": "allow", "match": { "type": "suffix", "value": "bing.com" }, "reason": "bing" }
    ]);
    let mut devices = json!([
        {
            "id": DEVICE_A,
            "default_profile": "adult",
            "source_ips": ["127.0.0.2"],
            "safe_search": { "enabled": false, "bing": true }
        },
        { "id": DEVICE_B, "default_profile": "adult", "source_ips": ["127.0.0.3"] }
    ]);
    if third_device {
        devices.as_array_mut().unwrap().push(
            json!({ "id": DEVICE_C, "default_profile": "adult", "source_ips": ["127.0.0.4"] }),
        );
    }
    value["devices"] = devices;
    value
}

fn managed_runtime(
    safe_search: Option<SafeSearchSettingsDto>,
    entries: BTreeMap<Uuid, SafeSearchSettingsDto>,
) -> ManagementConfig {
    let mut config = managed_safe_search(safe_search);
    config.runtime.device_safe_search = entries;
    config
}

const GOOGLE_TARGET: &str = "forcesafesearch.google.com.";
const BING_TARGET: &str = "strict.bing.com.";

#[tokio::test]
async fn managed_device_safe_search_two_baselines_and_live_udp_tcp_queries() {
    let st = fixture("device-safesearch-live");
    let (mgmt, ca, control, _guard) = start_control().await;
    let upstream = DnsServer::start(Config::parse(&safesearch_upstream_config(0)).unwrap())
        .await
        .unwrap();
    let (server, worker) = standalone(
        &st,
        &mgmt,
        &ca,
        safesearch_local(upstream.bind_addr(), true),
    )
    .await;

    let mut entries = BTreeMap::new();
    // A: Bing only, so Google must not leak in from the global default.
    entries.insert(
        device_id(DEVICE_A),
        safe(true, false, true, SafeSearchYouTubeDto::Off),
    );
    // B: disabled master, so even requested providers do not rewrite.
    entries.insert(
        device_id(DEVICE_B),
        safe(false, true, true, SafeSearchYouTubeDto::Off),
    );
    set_desired(&control, 1, &managed_runtime(None, entries));
    worker.sync_once(&server).await;

    let state = server.management_state().unwrap();
    let baseline_a = state
        .captured_device_safe_search
        .get(&device_id(DEVICE_A))
        .unwrap()
        .clone()
        .unwrap();
    assert!(!baseline_a.enabled && baseline_a.bing && !baseline_a.google);
    assert_eq!(
        state.captured_device_safe_search.get(&device_id(DEVICE_B)),
        Some(&None)
    );
    assert_eq!(server.local_config().devices.len(), 3);

    // UDP, device A: its managed Bing override is authoritative, and the
    // global Google switch does not leak into the whole-policy replacement.
    let a = udp_query(mapped(), server.bind_addr(), "www.bing.com.", RecordType::A).await;
    assert_code(&a, ResponseCode::NoError);
    assert!(cname_targets(&a).contains(&BING_TARGET.to_owned()));
    assert!(addresses(&a).contains(&IpAddr::V4(Ipv4Addr::new(192, 0, 2, 220))));
    let a_google = udp_query(
        mapped(),
        server.bind_addr(),
        "www.google.com.",
        RecordType::A,
    )
    .await;
    assert_code(&a_google, ResponseCode::NoError);
    assert!(cname_targets(&a_google).is_empty());

    // TCP, device B: a disabled whole-policy override beats the enabled global.
    let from_b = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 3));
    let b_google = tcp_query(from_b, server.bind_addr(), "www.google.com.", RecordType::A).await;
    assert_code(&b_google, ResponseCode::NoError);
    assert!(cname_targets(&b_google).is_empty());

    // UDP, unmanaged device C: inherits the independent global Google default.
    let from_c = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 4));
    let inherited = udp_query(from_c, server.bind_addr(), "www.google.com.", RecordType::A).await;
    assert_code(&inherited, ResponseCode::NoError);
    assert!(cname_targets(&inherited).contains(&GOOGLE_TARGET.to_owned()));

    // An unknown source keeps the restrictive profile: no override and no
    // inferred identity can weaken the household decision.
    let unknown = udp_query(
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 99)),
        server.bind_addr(),
        "www.google.com.",
        RecordType::A,
    )
    .await;
    assert_eq!(unknown.response_code, ResponseCode::NXDomain);
    assert!(cname_targets(&unknown).is_empty());

    server.stop_shared().await;
    upstream.stop().await;
}

#[tokio::test]
async fn managed_device_narrow_and_clear_restore_only_matching_baselines() {
    let st = fixture("device-safesearch-narrow");
    let (mgmt, ca, control, _guard) = start_control().await;
    let upstream = DnsServer::start(Config::parse(&safesearch_upstream_config(0)).unwrap())
        .await
        .unwrap();
    let (server, worker) = standalone(
        &st,
        &mgmt,
        &ca,
        safesearch_local(upstream.bind_addr(), false),
    )
    .await;

    let mut entries = BTreeMap::new();
    entries.insert(
        device_id(DEVICE_A),
        safe(true, true, false, SafeSearchYouTubeDto::Off),
    );
    entries.insert(
        device_id(DEVICE_B),
        safe(true, false, true, SafeSearchYouTubeDto::Off),
    );
    // Global management stays independent of the per-device map.
    let global = safe(true, false, true, SafeSearchYouTubeDto::Off);
    set_desired(&control, 1, &managed_runtime(Some(global.clone()), entries));
    worker.sync_once(&server).await;
    let baseline_a = server
        .management_state()
        .unwrap()
        .captured_device_safe_search
        .get(&device_id(DEVICE_A))
        .unwrap()
        .clone()
        .unwrap();

    let mut narrower = BTreeMap::new();
    narrower.insert(
        device_id(DEVICE_A),
        safe(true, true, false, SafeSearchYouTubeDto::Off),
    );
    set_desired(
        &control,
        2,
        &managed_runtime(Some(global.clone()), narrower),
    );
    worker.sync_once(&server).await;
    let devices = server.local_config().devices;
    // A is still managed; only B was removed and must recover its baseline.
    assert_eq!(
        devices[0].safe_search,
        Some(safe(true, true, false, SafeSearchYouTubeDto::Off).to_local())
    );
    assert_eq!(devices[1].safe_search, None);
    let state = server.management_state().unwrap();
    assert_eq!(
        state
            .captured_device_safe_search
            .keys()
            .copied()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([device_id(DEVICE_A)])
    );
    assert_eq!(server.local_config().safe_search, global.to_local());
    assert!(state.captured_local_safe_search.is_some());

    set_desired(
        &control,
        3,
        &managed_runtime(Some(global.clone()), BTreeMap::new()),
    );
    worker.sync_once(&server).await;
    let devices = server.local_config().devices;
    assert_eq!(devices[0].safe_search, Some(baseline_a));
    assert_eq!(devices[1].safe_search, None);
    let state = server.management_state().unwrap();
    assert!(state.captured_device_safe_search.is_empty());
    assert_eq!(server.local_config().safe_search, global.to_local());
    assert!(state.captured_local_safe_search.is_some());

    server.stop_shared().await;
    upstream.stop().await;
}

#[tokio::test]
async fn managed_device_safe_search_durable_restart_then_reset() {
    let st = fixture("device-safesearch-restart");
    let (mgmt, ca, control, _guard) = start_control().await;
    let upstream = DnsServer::start(Config::parse(&safesearch_upstream_config(0)).unwrap())
        .await
        .unwrap();
    let (server, worker) = standalone(
        &st,
        &mgmt,
        &ca,
        safesearch_local(upstream.bind_addr(), false),
    )
    .await;

    let mut entries = BTreeMap::new();
    entries.insert(
        device_id(DEVICE_A),
        safe(true, true, false, SafeSearchYouTubeDto::Moderate),
    );
    set_desired(&control, 1, &managed_runtime(None, entries));
    worker.sync_once(&server).await;
    let state = server.management_state().unwrap();
    assert_eq!(
        state
            .captured_device_safe_search
            .keys()
            .copied()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([device_id(DEVICE_A)])
    );
    let persisted: Value = serde_json::from_slice(&fs::read(&st.state).unwrap()).unwrap();
    assert!(persisted["policy"]["management"]["captured_device_safe_search"].is_object());

    server.stop_shared().await;
    let restarted = Arc::new(
        DnsServer::start_durable(durable_options(&st))
            .await
            .unwrap(),
    );
    assert_eq!(
        restarted
            .management_state()
            .unwrap()
            .captured_device_safe_search,
        state.captured_device_safe_search
    );
    assert_eq!(
        restarted.local_config().devices[0].safe_search,
        Some(safe(true, true, false, SafeSearchYouTubeDto::Moderate).to_local())
    );

    let worker = local_worker(&st);
    set_desired(&control, 2, &managed_runtime(None, BTreeMap::new()));
    worker.sync_once(&restarted).await;
    assert_eq!(
        restarted.local_config().devices[0].safe_search,
        state.captured_device_safe_search[&device_id(DEVICE_A)].clone()
    );
    assert!(restarted
        .management_state()
        .unwrap()
        .captured_device_safe_search
        .is_empty());
    restarted.stop_shared().await;
    upstream.stop().await;
}

#[tokio::test]
async fn raw_local_reload_refreshes_device_baselines_and_rejects_missing_target() {
    let st = fixture("device-safesearch-reload");
    let (mgmt, ca, control, _guard) = start_control().await;
    let upstream = DnsServer::start(Config::parse(&safesearch_upstream_config(0)).unwrap())
        .await
        .unwrap();
    let (server, worker) = standalone(
        &st,
        &mgmt,
        &ca,
        safesearch_local(upstream.bind_addr(), false),
    )
    .await;

    let mut entries = BTreeMap::new();
    entries.insert(
        device_id(DEVICE_A),
        safe(true, true, false, SafeSearchYouTubeDto::Off),
    );
    entries.insert(
        device_id(DEVICE_B),
        safe(true, false, true, SafeSearchYouTubeDto::Off),
    );
    set_desired(&control, 1, &managed_runtime(None, entries));
    worker.sync_once(&server).await;
    let before = server.management_state().unwrap();
    let before_devices = server.local_config().devices.clone();

    // A raw file that lost a managed device is rejected atomically: the old
    // bundle, its state and every device override stay exactly as they were.
    let mut missing = safesearch_local(upstream.bind_addr(), false);
    missing["policy_revision"] = json!(3);
    missing["devices"].as_array_mut().unwrap().remove(1);
    let error = server
        .reload(&serde_json::to_vec(&missing).unwrap(), Utc::now())
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("absent from the reloaded config"),
        "unexpected reload rejection: {error}"
    );
    assert_eq!(server.management_state().unwrap(), before);
    assert_eq!(server.local_config().devices, before_devices);

    // A valid raw reload captures the NEW local override as the baseline
    // BEFORE the managed effective value is carried forward.
    let mut reloaded = safesearch_local(upstream.bind_addr(), false);
    reloaded["policy_revision"] = json!(4);
    reloaded["devices"][0]["safe_search"] = json!({ "enabled": true, "youtube": "strict" });
    server
        .reload(&serde_json::to_vec(&reloaded).unwrap(), Utc::now())
        .unwrap();
    let state = server.management_state().unwrap();
    let refreshed = state.captured_device_safe_search[&device_id(DEVICE_A)]
        .clone()
        .unwrap();
    assert!(refreshed.enabled);
    assert_eq!(refreshed.youtube, YouTubeSafeSearch::Strict);
    assert_eq!(
        server.local_config().devices[0].safe_search,
        Some(safe(true, true, false, SafeSearchYouTubeDto::Off).to_local())
    );
    assert_eq!(state.captured_device_safe_search.len(), 2);

    set_desired(&control, 2, &managed_runtime(None, BTreeMap::new()));
    worker.sync_once(&server).await;
    assert_eq!(
        server.local_config().devices[0].safe_search,
        Some(refreshed)
    );
    assert_eq!(server.local_config().devices[1].safe_search, None);
    assert!(server
        .management_state()
        .unwrap()
        .captured_device_safe_search
        .is_empty());

    server.stop_shared().await;
    upstream.stop().await;
}

#[tokio::test]
async fn malformed_captured_device_key_set_is_rejected_on_load() {
    let st = fixture("device-safesearch-malformed-baseline");
    let (mgmt, ca, control, _guard) = start_control().await;
    let upstream = DnsServer::start(Config::parse(&safesearch_upstream_config(0)).unwrap())
        .await
        .unwrap();
    let (server, worker) = standalone(
        &st,
        &mgmt,
        &ca,
        safesearch_local(upstream.bind_addr(), false),
    )
    .await;

    let mut entries = BTreeMap::new();
    entries.insert(
        device_id(DEVICE_A),
        safe(true, true, false, SafeSearchYouTubeDto::Off),
    );
    entries.insert(
        device_id(DEVICE_B),
        safe(true, false, true, SafeSearchYouTubeDto::Off),
    );
    set_desired(&control, 1, &managed_runtime(None, entries));
    worker.sync_once(&server).await;
    server.stop_shared().await;

    let original: Value = serde_json::from_slice(&fs::read(&st.state).unwrap()).unwrap();
    // Missing baselines and extra baselines are both malformed state, never a
    // chance to invent a default or drop the unknown key on load.
    for extra in [false, true] {
        let mut tampered = original.clone();
        if extra {
            tampered["policy"]["management"]["captured_device_safe_search"][DEVICE_C] = json!(null);
        } else {
            tampered["policy"]["management"]["captured_device_safe_search"] = json!({});
        }
        fs::write(&st.state, serde_json::to_vec(&tampered).unwrap()).unwrap();
        assert!(
            DnsServer::start_durable(durable_options(&st))
                .await
                .is_err(),
            "malformed captured device key set was accepted"
        );
    }
    // Equal key sets alone are insufficient: every managed UUID must still
    // name an actual configured device in the persisted bundle.
    let mut missing = original;
    const ABSENT: &str = "dddddddd-eeee-ffff-aaaa-000000000000";
    for field in ["config", "captured_device_safe_search"] {
        let entries = if field == "config" {
            &mut missing["policy"]["management"]["config"]["runtime"]["device_safe_search"]
        } else {
            &mut missing["policy"]["management"][field]
        };
        let value = entries.as_object_mut().unwrap().remove(DEVICE_A).unwrap();
        entries[ABSENT] = value;
    }
    let desired: ManagementConfig =
        serde_json::from_value(missing["policy"]["management"]["config"].clone()).unwrap();
    missing["policy"]["management"]["digest"] = json!(vantyr_network_dns::config_digest(&desired));
    let bytes = serde_json::to_vec(&missing).unwrap();
    fs::write(&st.state, &bytes).unwrap();
    let error = match DnsServer::start_durable(durable_options(&st)).await {
        Ok(server) => {
            server.stop_shared().await;
            panic!("persisted managed device without a local target was accepted");
        }
        Err(error) => error,
    };
    assert!(
        error.to_string().contains("absent from persisted config"),
        "{error}"
    );
    assert_eq!(fs::read(&st.state).unwrap(), bytes);
    upstream.stop().await;
}

#[test]
fn device_safe_search_dto_rejects_malformed_keys_and_keeps_deterministic_order() {
    const READ: &str = include_str!("../../../tests/network-contracts/dns-management/read.json");
    let base: Value = serde_json::from_str::<Value>(READ).unwrap()["config"].clone();

    for bad in [
        json!({"not-a-uuid": {"enabled": true}}),
        json!({DEVICE_A: {"enabled": true, "provider_ip": "192.0.2.1"}}),
        json!({DEVICE_A: {"youtube": "strict"}}),
    ] {
        let mut value = base.clone();
        value["runtime"]["device_safe_search"] = bad;
        assert!(
            serde_json::from_value::<ManagementConfig>(value).is_err(),
            "invalid device_safe_search accepted"
        );
    }

    let mut good = base.clone();
    good["runtime"]["device_safe_search"] = json!({
        DEVICE_B: {"enabled": true, "bing": true},
        DEVICE_A: {"enabled": false}
    });
    let parsed: ManagementConfig = serde_json::from_value(good).unwrap();
    let serialized = serde_json::to_value(&parsed).unwrap();
    let keys: Vec<&str> = serialized["runtime"]["device_safe_search"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, vec![DEVICE_A, DEVICE_B]);
}

#[tokio::test]
async fn block_page_html_real_apply_changes_body_on_one_socket_and_none_resets_builtin() {
    let st = fixture("block-page-apply");
    let (mgmt, ca, control, _guard) = start_control().await;
    let (server, worker) = standalone(&st, &mgmt, &ca, config_value_with_page(0, 2)).await;
    let addr = server.sinkhole_page_bound_addr().unwrap();
    let (builtin_status, builtin_headers, builtin_body) = page_get(addr, Method::GET).await;
    assert_eq!(builtin_status, StatusCode::FORBIDDEN);
    assert!(String::from_utf8_lossy(&builtin_body)
        .contains("This request was blocked by the network policy."));

    let canonical = vantyr_network_block_page::canonicalize(
        "<h1>Operator notice</h1><p>Blocked by household policy.</p>",
    )
    .unwrap()
    .into_string();
    let mut desired = managed_block_page(Some(canonical.clone()));
    desired.runtime.cache.max_entries = 2048;
    set_desired(&control, 1, &desired);
    worker.sync_once(&server).await;

    let applied = server.management_state().unwrap();
    assert_eq!(
        applied.config.runtime.block_page_html.as_deref(),
        Some(canonical.as_str())
    );
    assert_eq!(applied.config_version, 1);
    assert_eq!(
        applied.digest,
        config_digest(&desired),
        "real read must verify the server-owned digest"
    );
    assert!(
        !reports(&control).is_empty(),
        "status report was not delivered"
    );

    // Same bound socket, new immutable body, fixed shell and headers.
    let (status, headers, body) = page_get(addr, Method::GET).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.starts_with(b"<!doctype html>"));
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("Operator notice"));
    assert!(!text.contains("This request was blocked by the network policy."));
    assert_eq!(
        headers.get("content-length").unwrap().to_str().unwrap(),
        body.len().to_string()
    );
    assert_eq!(
        headers.get("content-security-policy").unwrap(),
        "sandbox; default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; \
         form-action 'none'; frame-ancestors 'none'"
    );
    assert!(!headers.contains_key("set-cookie"));

    let (head_status, head_headers, head_body) = page_get(addr, Method::HEAD).await;
    assert_eq!(head_status, StatusCode::FORBIDDEN);
    assert!(head_body.is_empty());
    assert_eq!(
        head_headers
            .get("content-length")
            .unwrap()
            .to_str()
            .unwrap(),
        body.len().to_string()
    );
    assert_eq!(
        builtin_headers.get("content-security-policy").unwrap(),
        headers.get("content-security-policy").unwrap(),
        "custom content must not relax the fixed policy"
    );

    // Narrow None reset: the whole runtime default clears HTML while every
    // other managed field stays authoritative and the one generation advances.
    let mut reset = managed_block_page(None);
    reset.runtime.cache = desired.runtime.cache.clone();
    let generation = server.status().bundle_generation;
    set_desired(&control, 2, &reset);
    worker.sync_once(&server).await;
    assert_eq!(server.status().bundle_generation, generation + 1);
    let after = server.management_state().unwrap();
    assert!(after.config.runtime.block_page_html.is_none());
    assert_eq!(after.config.runtime.cache, desired.runtime.cache);
    assert_eq!(after.config.runtime.deny, desired.runtime.deny);
    assert_eq!(
        after.config.runtime.safe_search,
        desired.runtime.safe_search
    );
    assert_eq!(
        after.config.runtime.device_safe_search,
        desired.runtime.device_safe_search
    );
    assert_eq!(after.config.sources, desired.sources);
    assert_eq!(after.config.catalog, desired.catalog);
    assert_eq!(after.config.selected_services, desired.selected_services);
    assert_eq!(page_get(addr, Method::GET).await.2, builtin_body);
    server.stop_shared().await;
}

#[tokio::test]
async fn noncanonical_block_page_html_fails_read_and_commit_without_changing_lkg() {
    let st = fixture("block-page-reject");
    let (mgmt, ca, control, _guard) = start_control().await;
    let (server, worker) = standalone(&st, &mgmt, &ca, config_value_with_page(0, 2)).await;
    let addr = server.sinkhole_page_bound_addr().unwrap();
    let canonical = vantyr_network_block_page::canonicalize("<p>Allowed notice.</p>")
        .unwrap()
        .into_string();
    set_desired(&control, 1, &managed_block_page(Some(canonical)));
    worker.sync_once(&server).await;
    let applied = server.management_state().unwrap();
    let disk = fs::read(&st.state).unwrap();
    let body = page_get(addr, Method::GET).await.2;

    // Raw/unsafe content at a NEWER version: the strict read rejects it before
    // any apply, so the last-known-good bytes and served body stay untouched.
    set_desired(
        &control,
        2,
        &managed_block_page(Some("<p onclick=alert(1)>unsafe</p>".to_owned())),
    );
    worker.sync_once(&server).await;
    assert_eq!(server.management_state().unwrap(), applied);
    assert_eq!(fs::read(&st.state).unwrap(), disk);
    assert_eq!(page_get(addr, Method::GET).await.2, body);

    // Same version with a different (even canonical) digest is fenced.
    set_desired(
        &control,
        1,
        &managed_block_page(Some("<p>Different notice.</p>".to_owned())),
    );
    worker.sync_once(&server).await;
    assert_eq!(server.management_state().unwrap(), applied);
    assert_eq!(fs::read(&st.state).unwrap(), disk);

    // A direct worker commit carrying a noncanonical value is rejected by the
    // same shared validator used on load and state checks; no state is forged.
    let mut forged = applied.clone();
    forged.config_version = 3;
    forged.config.runtime.block_page_html = Some("<script>x</script><p>unsafe</p>".to_owned());
    let basis = server.status().bundle_generation;
    assert!(server
        .commit_management(None, None, forged, basis, Utc::now())
        .is_err());
    assert_eq!(server.management_state().unwrap(), applied);
    assert_eq!(fs::read(&st.state).unwrap(), disk);
    assert_eq!(page_get(addr, Method::GET).await.2, body);
    server.stop_shared().await;
}

#[tokio::test]
async fn block_page_html_survives_controller_pull_local_reload_and_durable_restart() {
    let st = fixture("block-page-carry");
    let (mgmt, ca, control, _guard) = start_control().await;
    let (server, worker) = standalone(&st, &mgmt, &ca, config_value_with_page(0, 2)).await;
    let addr = server.sinkhole_page_bound_addr().unwrap();
    let canonical = vantyr_network_block_page::canonicalize(
        "<h1>Stable</h1><p>This notice survives reloads.</p>",
    )
    .unwrap()
    .into_string();
    set_desired(&control, 1, &managed_block_page(Some(canonical.clone())));
    worker.sync_once(&server).await;
    let applied = server.management_state().unwrap();
    let custom = page_get(addr, Method::GET).await.2;

    // Controller pull compiles a newer policy onto the same transport; the
    // applied management HTML is carried verbatim, not re-read from a file.
    let mut policy_config = server.local_config();
    policy_config.policy_revision = 3;
    let policy = policy_config.policy_at(policy_stamp().parse().unwrap());
    server.apply_controller_policy(&policy, Utc::now()).unwrap();
    assert_eq!(server.management_state().unwrap(), applied);
    assert_eq!(page_get(addr, Method::GET).await.2, custom);

    // Local reload parses fresh raw operator bytes; applied HTML still wins.
    let mut fresh = Config::parse(&fs::read(&st.config).unwrap()).unwrap();
    fresh.policy_revision = 4;
    server
        .reload(&serde_json::to_vec(&fresh).unwrap(), Utc::now())
        .unwrap();
    assert_eq!(server.management_state().unwrap(), applied);
    assert_eq!(page_get(addr, Method::GET).await.2, custom);

    // Capture the LATEST durable bytes after those legitimate commits; a
    // restart must preserve this state, not the pre-pull snapshot.
    let disk = fs::read(&st.state).unwrap();

    // Durable restart with a changed external config file keeps the exact
    // applied bytes and serves the same page from the persisted state.
    server.stop_shared().await;
    worker.shutdown().await;
    fs::write(
        &st.config,
        serde_json::to_vec(&config_value_with_page(0, 9)).unwrap(),
    )
    .unwrap();
    let restarted = Arc::new(
        DnsServer::start_durable(durable_options(&st))
            .await
            .unwrap(),
    );
    assert_eq!(fs::read(&st.state).unwrap(), disk);
    assert_eq!(
        restarted
            .management_state()
            .unwrap()
            .config
            .runtime
            .block_page_html
            .as_deref(),
        Some(canonical.as_str())
    );
    let restarted_addr = restarted.sinkhole_page_bound_addr().unwrap();
    assert_eq!(page_get(restarted_addr, Method::GET).await.2, custom);
    restarted.stop_shared().await;
}

#[test]
fn omitted_block_page_html_keeps_the_pinned_fixture_bytes_and_digest() {
    const READ: &str = include_str!("../../../tests/network-contracts/dns-management/read.json");
    let expected: Value = serde_json::from_str(READ).unwrap();
    let response: vantyr_network_dns::WorkerReadResponse =
        serde_json::from_value(expected.clone()).unwrap();
    let config = response.config.as_ref().unwrap();
    assert!(config.runtime.block_page_html.is_none());
    assert_eq!(
        config_digest(config),
        "4652ce3244e14658db02de0c05520507d0d92619a434a6a455a8309f5dbb6d37"
    );
    assert_eq!(serde_json::to_value(response).unwrap(), expected);
}

// ─── Managed CIDR preservation (actual HTTPS delivery + durable DNS) ────────
//
// Every listener below is an ephemeral loopback UDP/TCP pair owned by the test,
// every response is encoded/decoded with maintained Hickory message APIs, and
// every spawned task is aborted on drop. No host resolver, firewall, privileged
// port, external network, EventClient/EventWorker/HTTP event reporter or manual
// Config clone is used to substitute real management delivery or a real reload.

/// Local operator config with a real counted upstream and raw bogus-answer
/// CIDRs. Only wires the upstream and the operator strings; the management
/// overlay is delivered later by the real worker over the trust CA.
fn cidr_config(upstream: SocketAddr, revision: u64, raw: &[&str], published: &str) -> Vec<u8> {
    let mut value: Value = serde_json::from_slice(&dns_config(0, revision)).unwrap();
    value["upstreams"] = json!([upstream.to_string()]);
    value["cache"] = json!({ "bogus_nxdomain_ips": raw });
    value["policy_published_at"] = json!(published);
    serde_json::to_vec(&value).unwrap()
}

const MAX_UPSTREAM_QUERIES: usize = 128;
const MAX_UPSTREAM_CONNECTIONS: usize = 32;

fn upstream_answer(
    request: &Message,
    specs: &Mutex<BTreeMap<String, Vec<IpAddr>>>,
) -> Option<Message> {
    let question = request.queries.first()?;
    let name = question.name().to_string().to_ascii_lowercase();
    let mut response = Message::new(request.metadata.id, MessageType::Response, OpCode::Query);
    response.metadata = Metadata::response_from_request(&request.metadata);
    response.metadata.response_code = ResponseCode::NoError;
    response.queries = request.queries.clone();
    let mut edns = Edns::new();
    edns.set_version(0);
    response.set_edns(edns);
    if let Some(ips) = specs.lock().unwrap().get(&name) {
        for ip in ips {
            let data = match (question.query_type(), ip) {
                (RecordType::A, IpAddr::V4(v4)) => RData::A(AData(*v4)),
                (RecordType::AAAA, IpAddr::V6(v6)) => RData::AAAA(AaaaData(*v6)),
                _ => continue,
            };
            response
                .answers
                .push(Record::from_rdata(question.name().clone(), 60, data));
        }
    }
    Some(response)
}

fn record_upstream_query(state: &Mutex<BTreeMap<String, usize>>, request: &Message) {
    let Some(question) = request.queries.first() else {
        return;
    };
    let name = question.name().to_string().to_ascii_lowercase();
    let mut map = state.lock().unwrap();
    assert!(
        map.len() < MAX_UPSTREAM_QUERIES,
        "owned upstream query map overflow"
    );
    *map.entry(name).or_insert(0) += 1;
}

/// Bounded, counted, RAII loopback origin. The counter is private to this
/// fixture, never a process-global or library counter.
struct CountedUpstream {
    addr: SocketAddr,
    queries: Arc<Mutex<BTreeMap<String, usize>>>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for CountedUpstream {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

impl CountedUpstream {
    fn count(&self, name: &str) -> usize {
        *self
            .queries
            .lock()
            .unwrap()
            .get(&name.to_ascii_lowercase())
            .unwrap_or(&0)
    }
}

async fn counted_upstream(specs: BTreeMap<String, Vec<IpAddr>>) -> CountedUpstream {
    let mut pair = None;
    for _ in 0..32 {
        let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = udp.local_addr().unwrap();
        match TcpListener::bind(addr).await {
            Ok(tcp) => {
                pair = Some((udp, tcp, addr));
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => continue,
            Err(error) => panic!("owned counted upstream TCP bind failed: {error}"),
        }
    }
    let (udp, tcp, addr) = pair.expect("no free loopback UDP/TCP pair after 32 attempts");
    let queries = Arc::new(Mutex::new(BTreeMap::new()));
    let specs = Arc::new(Mutex::new(specs));

    let udp_queries = Arc::clone(&queries);
    let udp_specs = Arc::clone(&specs);
    let udp_task = tokio::spawn(async move {
        let mut buffer = vec![0u8; 4096];
        loop {
            let (len, peer) = match udp.recv_from(&mut buffer).await {
                Ok(value) => value,
                Err(_) => break,
            };
            let Ok(request) = Message::from_vec(&buffer[..len]) else {
                continue;
            };
            record_upstream_query(&udp_queries, &request);
            if let Some(response) = upstream_answer(&request, &udp_specs) {
                if let Ok(bytes) = response.to_vec() {
                    let _ = udp.send_to(&bytes, peer).await;
                }
            }
        }
    });

    let tcp_queries = Arc::clone(&queries);
    let tcp_specs = Arc::clone(&specs);
    let tcp_task = tokio::spawn(async move {
        // Dropping this task drops its JoinSet, aborting every connection task.
        let mut connections = tokio::task::JoinSet::new();
        loop {
            while connections.try_join_next().is_some() {}
            let Ok((mut stream, _)) = tcp.accept().await else {
                break;
            };
            if connections.len() >= MAX_UPSTREAM_CONNECTIONS {
                drop(stream);
                continue;
            }
            let queries = Arc::clone(&tcp_queries);
            let specs = Arc::clone(&tcp_specs);
            connections.spawn(async move {
                loop {
                    let mut prefix = [0u8; 2];
                    match tokio::time::timeout(
                        Duration::from_secs(6),
                        stream.read_exact(&mut prefix),
                    )
                    .await
                    {
                        Ok(Ok(_)) => {}
                        _ => break,
                    }
                    let length = u16::from_be_bytes(prefix) as usize;
                    if length > 4096 {
                        break;
                    }
                    let mut buffer = vec![0u8; length];
                    match tokio::time::timeout(
                        Duration::from_secs(6),
                        stream.read_exact(&mut buffer),
                    )
                    .await
                    {
                        Ok(Ok(_)) => {}
                        _ => break,
                    }
                    let Ok(request) = Message::from_vec(&buffer) else {
                        break;
                    };
                    record_upstream_query(&queries, &request);
                    let Some(response) = upstream_answer(&request, &specs) else {
                        break;
                    };
                    let Ok(bytes) = response.to_vec() else {
                        break;
                    };
                    let sent = tokio::time::timeout(Duration::from_secs(6), async {
                        stream
                            .write_all(&(bytes.len() as u16).to_be_bytes())
                            .await?;
                        stream.write_all(&bytes).await
                    })
                    .await;
                    if !matches!(sent, Ok(Ok(()))) {
                        break;
                    }
                }
            });
        }
    });

    CountedUpstream {
        addr,
        queries,
        tasks: vec![udp_task, tcp_task],
    }
}

/// A client query carrying a real OPT record so both DO values are exercised.
fn cidr_client_message(id: u16, name: &str, qtype: RecordType, do_bit: bool) -> Message {
    let mut message = Message::new(id, MessageType::Query, OpCode::Query);
    message.metadata.recursion_desired = true;
    message.metadata.checking_disabled = true;
    message.add_query(Query::query(DnsName::from_str(name).unwrap(), qtype));
    let mut edns = Edns::new();
    edns.set_version(0);
    edns.set_dnssec_ok(do_bit);
    edns.set_max_payload(1232);
    message.set_edns(edns);
    message
}

async fn cidr_wire_query(server: SocketAddr, request: &Message, tcp: bool) -> Message {
    tokio::time::timeout(Duration::from_secs(6), async {
        let bytes = request.to_vec().unwrap();
        if !tcp {
            let client = UdpSocket::bind(SocketAddr::new(mapped(), 0)).await.unwrap();
            client.send_to(&bytes, server).await.unwrap();
            let mut buffer = vec![0u8; 4096];
            let (len, _) =
                tokio::time::timeout(Duration::from_secs(6), client.recv_from(&mut buffer))
                    .await
                    .expect("UDP query timed out")
                    .unwrap();
            Message::from_vec(&buffer[..len]).unwrap()
        } else {
            let socket = TcpSocket::new_v4().unwrap();
            socket.bind(SocketAddr::new(mapped(), 0)).unwrap();
            let mut stream = socket.connect(server).await.unwrap();
            stream
                .write_all(&(bytes.len() as u16).to_be_bytes())
                .await
                .unwrap();
            stream.write_all(&bytes).await.unwrap();
            let mut prefix = [0u8; 2];
            tokio::time::timeout(Duration::from_secs(6), stream.read_exact(&mut prefix))
                .await
                .expect("TCP header timed out")
                .unwrap();
            let length = u16::from_be_bytes(prefix) as usize;
            assert!(
                length <= 4096,
                "owned fixture response exceeded its bounded buffer"
            );
            let mut body = vec![0u8; length];
            tokio::time::timeout(Duration::from_secs(6), stream.read_exact(&mut body))
                .await
                .expect("TCP body timed out")
                .unwrap();
            Message::from_vec(&body).unwrap()
        }
    })
    .await
    .expect("whole wire exchange timed out")
}

async fn cidr_bounded_support_query(
    server: SocketAddr,
    name: &str,
    qtype: RecordType,
    tcp: bool,
) -> Message {
    tokio::time::timeout(Duration::from_secs(6), async {
        if tcp {
            support::tcp_query(mapped(), server, name, qtype).await
        } else {
            support::udp_query(mapped(), server, name, qtype).await
        }
    })
    .await
    .expect("whole support DNS exchange timed out")
}

/// Final, post-shaping decision only. This is an owned local EventQueue: no
/// EventClient, EventWorker, HTTP reporter or stopped reporting composition.
async fn final_bogus_event(events: &EventQueue, name: &str) {
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            let metrics = events.metrics();
            assert_eq!(metrics.lost_queue, 0, "owned final event queue overflowed");
            assert_eq!(metrics.invalid, 0, "owned final event was invalid");
            if let Some(event) = events
                .drain(256)
                .into_iter()
                .rev()
                .find(|event| event.name.as_deref() == Some(name.trim_end_matches('.')))
            {
                assert_eq!(
                    event.allow,
                    Some(false),
                    "final bogus-answer event must record a denial"
                );
                assert_eq!(event.reason_code, "bogus_answer_ip");
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("owned final bogus-answer event did not arrive");
}

async fn assert_cidr_wire(
    server: &DnsServer,
    events: Option<&EventQueue>,
    cases: &[(&str, RecordType, bool, IpAddr)],
) {
    for (name, qtype, inside, expected) in cases {
        for tcp in [false, true] {
            for do_bit in [false, true] {
                let request = cidr_client_message(0x7000, name, *qtype, do_bit);
                let response = cidr_wire_query(server.bind_addr(), &request, tcp).await;
                assert_eq!(response.metadata.id, request.metadata.id);
                assert_eq!(response.queries, request.queries);
                assert_eq!(
                    response.metadata.recursion_desired,
                    request.metadata.recursion_desired
                );
                assert_eq!(
                    response.metadata.checking_disabled,
                    request.metadata.checking_disabled
                );
                let edns = response.edns.as_ref().expect("client OPT lost");
                assert_eq!(edns.version(), 0);
                assert_eq!(edns.flags().z, 0);
                assert_eq!(edns.flags().dnssec_ok, do_bit);
                assert!(edns.options().as_ref().is_empty());
                if *inside {
                    assert!(
                        response.answers.is_empty()
                            && response.authorities.is_empty()
                            && response.additionals.is_empty(),
                        "CIDR denial leaked response data"
                    );
                    assert_code(&response, ResponseCode::NXDomain);
                    assert_flags(&response);
                } else {
                    assert_code(&response, ResponseCode::NoError);
                    assert_flags(&response);
                    assert_eq!(
                        support::addresses(&response),
                        vec![*expected],
                        "{name} lost its genuine answer"
                    );
                }
            }
        }
        if *inside {
            if let Some(events) = events {
                final_bogus_event(events, name).await;
            }
        }
    }
}

fn managed_cache(cache: CacheSettingsDto) -> ManagementConfig {
    ManagementConfig {
        sources: Vec::new(),
        catalog: None,
        selected_services: Vec::new(),
        runtime: RuntimeSettingsDto {
            cache,
            ..Default::default()
        },
    }
}

fn managed_cache_entries(entries: u64) -> CacheSettingsDto {
    CacheSettingsDto {
        enabled: true,
        max_entries: entries,
        positive_min_ttl_secs: Some(45),
        positive_max_ttl_secs: Some(45),
        ..Default::default()
    }
}

fn set_raw_desired(control: &Control, version: u64, digest: &str, raw: Value) {
    let mut state = control.0.lock().unwrap();
    state.version = version;
    state.digest = digest.to_owned();
    state.raw_config = Some(raw);
    state.reject_digest = false;
    state.reject_schema = false;
    state.reject_auth = false;
    state.bad_command = false;
}

struct CidrHarness {
    server: Arc<DnsServer>,
    worker: Arc<ManagementWorker>,
}

impl CidrHarness {
    async fn sync(&self) {
        self.worker.sync_once(&self.server).await;
    }
    async fn stop(self) {
        self.worker.shutdown().await;
        self.server.stop_shared().await;
    }
}

async fn cidr_harness(
    st: &Fixture,
    local_bytes: &[u8],
    list_ca: &str,
    mgmt: &str,
    ca: &str,
    events: Option<Arc<EventQueue>>,
) -> CidrHarness {
    fs::write(&st.config, local_bytes).unwrap();
    write_worker_files(st, mgmt, ca);
    let runtime = build_runtime(st, list_ca, 60_000);
    let server = match events {
        Some(queue) => {
            DnsServer::start_durable_with_events(durable_options(st), Some(runtime.clone()), queue)
                .await
                .unwrap()
        }
        None => {
            DnsServer::start_durable_with_subscriptions(durable_options(st), Some(runtime.clone()))
                .await
                .unwrap()
        }
    };
    let options = ManagementOptions::load(&st.options).unwrap();
    let client = Arc::new(ManagementClient::new(&options).unwrap());
    let worker = Arc::new(ManagementWorker::new(options, client, Some(runtime)));
    CidrHarness { server, worker }
}

#[tokio::test]
async fn managed_cache_apply_preserves_local_cidr_strings_and_wire_selector() {
    let st = fixture("cidr-managed-apply");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let events = Arc::new(EventQueue::new(256));
    let upstream = counted_upstream(BTreeMap::from([
        (
            "v4-in.cidr.test.".to_owned(),
            vec![IpAddr::V4(Ipv4Addr::new(192, 0, 2, 200))],
        ),
        (
            "v4-out.cidr.test.".to_owned(),
            vec![IpAddr::V4(Ipv4Addr::new(192, 0, 2, 127))],
        ),
        (
            "v4-exact.cidr.test.".to_owned(),
            vec![IpAddr::V4(Ipv4Addr::new(192, 0, 2, 30))],
        ),
        (
            "v4-hostbits.cidr.test.".to_owned(),
            vec![IpAddr::V4(Ipv4Addr::new(192, 0, 2, 201))],
        ),
        (
            "v6-in.cidr.test.".to_owned(),
            vec![IpAddr::V6("2001:db8:1::5".parse().unwrap())],
        ),
        (
            "v6-out.cidr.test.".to_owned(),
            vec![IpAddr::V6("2001:db8:2::5".parse().unwrap())],
        ),
    ]))
    .await;
    let published = policy_stamp();
    let raw = [
        "192.0.2.30",
        "192.0.2.129/25",
        "192.0.2.128/25",
        "2001:db8:1::/48",
    ];
    let raw_vec: Vec<String> = raw.iter().map(|value| (*value).to_owned()).collect();
    let local = cidr_config(upstream.addr, 7, &raw, published);
    let h = cidr_harness(&st, &local, &ca, &mgmt, &ca, Some(events.clone())).await;
    let cases: [(&str, RecordType, bool, IpAddr); 6] = [
        (
            "v4-in.cidr.test.",
            RecordType::A,
            true,
            IpAddr::V4(Ipv4Addr::new(192, 0, 2, 200)),
        ),
        (
            "v4-out.cidr.test.",
            RecordType::A,
            false,
            IpAddr::V4(Ipv4Addr::new(192, 0, 2, 127)),
        ),
        (
            "v4-exact.cidr.test.",
            RecordType::A,
            true,
            IpAddr::V4(Ipv4Addr::new(192, 0, 2, 30)),
        ),
        (
            "v4-hostbits.cidr.test.",
            RecordType::A,
            true,
            IpAddr::V4(Ipv4Addr::new(192, 0, 2, 201)),
        ),
        (
            "v6-in.cidr.test.",
            RecordType::AAAA,
            true,
            "2001:db8:1::5".parse().unwrap(),
        ),
        (
            "v6-out.cidr.test.",
            RecordType::AAAA,
            false,
            "2001:db8:2::5".parse().unwrap(),
        ),
    ];

    // Before any management apply, the local raw strings drive the selector.
    assert_eq!(h.server.local_config().cache.bogus_nxdomain_ips, raw_vec);
    assert_cidr_wire(&h.server, Some(&events), &cases).await;

    // Real HTTPS delivery of a different supported cache setting set.
    let desired = managed_cache(managed_cache_entries(128));
    set_desired(&control, 7, &desired);
    h.sync().await;
    let state = h.server.management_state().unwrap();
    assert_eq!(state.config_version, 7);
    assert_eq!(state.digest, config_digest(&desired));
    assert_eq!(state.config.runtime.cache, desired.runtime.cache);
    assert_eq!(h.server.local_config().cache.max_entries, 128);
    assert_eq!(
        h.server.local_config().cache.positive_min_ttl_secs,
        Some(45)
    );
    assert!(!h.server.local_config().cache.disable_ipv6);
    assert_eq!(h.server.local_config().cache.bogus_nxdomain_ips, raw_vec);
    let on_disk: Value = serde_json::from_slice(&fs::read(&st.state).unwrap()).unwrap();
    assert_eq!(
        on_disk["policy"]["config"]["cache"]["bogus_nxdomain_ips"],
        json!(raw)
    );
    let published_at = published.parse::<chrono::DateTime<Utc>>().unwrap();
    assert_eq!(h.server.status().policy_published_at, published_at);
    assert_eq!(h.server.status().policy_revision, 7);
    assert_eq!(h.server.published_at(), published_at);

    // After the apply the same raw CIDRs still shape both transports under both
    // DO values; typed A/AAAA names are queried with their own qtype so one
    // family's choice cannot mask another's.
    assert_cidr_wire(&h.server, Some(&events), &cases).await;
    h.stop().await;
}

#[tokio::test]
async fn managed_cache_clear_and_reset_keep_local_cidr_filtering() {
    let st = fixture("cidr-cache-clear");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let upstream = counted_upstream(BTreeMap::from([
        (
            "clear-in.cidr.test.".to_owned(),
            vec![IpAddr::V4(Ipv4Addr::new(192, 0, 2, 200))],
        ),
        (
            "clear-out.cidr.test.".to_owned(),
            vec![IpAddr::V4(Ipv4Addr::new(192, 0, 2, 127))],
        ),
    ]))
    .await;
    let published = policy_stamp();
    let raw = ["192.0.2.128/25"];
    let local = cidr_config(upstream.addr, 7, &raw, published);
    let h = cidr_harness(&st, &local, &ca, &mgmt, &ca, None).await;
    let desired = managed_cache(managed_cache_entries(64));
    set_desired(&control, 7, &desired);
    h.sync().await;
    let applied = h.server.management_state().unwrap();
    let generation = h.server.status().bundle_generation;
    let cases: [(&str, RecordType, bool, IpAddr); 2] = [
        (
            "clear-in.cidr.test.",
            RecordType::A,
            true,
            IpAddr::V4(Ipv4Addr::new(192, 0, 2, 200)),
        ),
        (
            "clear-out.cidr.test.",
            RecordType::A,
            false,
            IpAddr::V4(Ipv4Addr::new(192, 0, 2, 127)),
        ),
    ];
    assert_cidr_wire(&h.server, None, &cases).await;

    // A genuine answer is cached: the second identical query is a cache hit.
    let req = cidr_client_message(0x7100, "clear-out.cidr.test.", RecordType::A, false);
    let _ = cidr_wire_query(h.server.bind_addr(), &req, false).await;
    assert_eq!(upstream.count("clear-out.cidr.test."), 1);
    let _ = cidr_wire_query(h.server.bind_addr(), &req, true).await;
    assert_eq!(
        upstream.count("clear-out.cidr.test."),
        1,
        "warm query must reuse the cached origin answer"
    );

    // One delivered clear, executed once against the live cache and acked
    // truthfully. It persists no receipt and bumps no generation.
    control.0.lock().unwrap().pending_clear = vec![json!({
        "clear_seq": 1,
        "config_version": 7,
        "expires_at": "2027-01-01T00:00:00Z"
    })];
    h.sync().await;
    let report = reports(&control).last().unwrap().clone();
    assert_eq!(report.clear_ack.len(), 1);
    assert_eq!(report.clear_ack[0].clear_seq, 1);
    assert_eq!(report.clear_ack[0].config_version, 7);
    assert!(
        report.clear_ack[0].cleared_at <= Utc::now() + chrono::Duration::minutes(1),
        "clear ack carried a future cleared_at"
    );
    assert_eq!(h.server.status().bundle_generation, generation);
    assert_eq!(
        h.server.management_state().unwrap().applied_at,
        applied.applied_at
    );
    assert_eq!(h.server.management_state().unwrap(), applied);
    assert_eq!(
        h.server.local_config().cache.bogus_nxdomain_ips,
        vec![raw[0].to_owned()]
    );

    // The next origin query is a genuine re-fetch; no entries count is claimed.
    let req = cidr_client_message(0x7101, "clear-out.cidr.test.", RecordType::A, true);
    let after_clear = cidr_wire_query(h.server.bind_addr(), &req, false).await;
    assert_code(&after_clear, ResponseCode::NoError);
    assert_eq!(upstream.count("clear-out.cidr.test."), 2);
    assert_cidr_wire(&h.server, None, &cases).await;

    // Empty/default managed cache settings leave the operator rules intact.
    let reset = managed_cache(CacheSettingsDto::default());
    set_desired(&control, 8, &reset);
    h.sync().await;
    let after = h.server.management_state().unwrap();
    assert_eq!(after.config_version, 8);
    assert_eq!(after.config.runtime.cache, CacheSettingsDto::default());
    assert_eq!(
        h.server.local_config().cache.bogus_nxdomain_ips,
        vec![raw[0].to_owned()]
    );
    let on_disk: Value = serde_json::from_slice(&fs::read(&st.state).unwrap()).unwrap();
    assert_eq!(
        on_disk["policy"]["config"]["cache"]["bogus_nxdomain_ips"],
        json!(raw)
    );
    assert_eq!(h.server.status().bundle_generation, generation + 1);
    assert_eq!(
        h.server.published_at(),
        published.parse::<chrono::DateTime<Utc>>().unwrap()
    );
    assert_cidr_wire(&h.server, None, &cases).await;
    h.stop().await;
}

#[tokio::test]
async fn local_cidr_reload_while_managed_then_restart_keeps_whole_bundle() {
    let st = fixture("cidr-reload-restart");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let upstream = counted_upstream(BTreeMap::from([
        (
            "old-in.cidr.test.".to_owned(),
            vec![IpAddr::V4(Ipv4Addr::new(192, 0, 2, 200))],
        ),
        (
            "new-in.cidr.test.".to_owned(),
            vec![IpAddr::V4(Ipv4Addr::new(198, 51, 100, 9))],
        ),
        (
            "stable-out.cidr.test.".to_owned(),
            vec![IpAddr::V4(Ipv4Addr::new(192, 0, 2, 127))],
        ),
    ]))
    .await;
    let published = policy_stamp();
    let published_at = published.parse::<chrono::DateTime<Utc>>().unwrap();
    let old_raw = ["192.0.2.128/25"];
    let new_raw = ["198.51.100.0/24"];
    let local = cidr_config(upstream.addr, 7, &old_raw, published);
    let h = cidr_harness(&st, &local, &ca, &mgmt, &ca, None).await;
    let desired = managed_cache(managed_cache_entries(128));
    set_desired(&control, 7, &desired);
    h.sync().await;
    let management = h.server.management_state().unwrap();
    assert!(support::addresses(
        &cidr_bounded_support_query(
            h.server.bind_addr(),
            "old-in.cidr.test.",
            RecordType::A,
            false
        )
        .await
    )
    .is_empty());
    assert_eq!(
        cidr_bounded_support_query(
            h.server.bind_addr(),
            "old-in.cidr.test.",
            RecordType::A,
            false
        )
        .await
        .response_code,
        ResponseCode::NXDomain
    );
    assert_code(
        &cidr_bounded_support_query(
            h.server.bind_addr(),
            "new-in.cidr.test.",
            RecordType::A,
            false,
        )
        .await,
        ResponseCode::NoError,
    );

    // A genuine local file reload, not a manual Config clone: it changes the
    // raw CIDR while the applied managed cache fields stay authoritative.
    let reloaded = cidr_config(upstream.addr, 8, &new_raw, published);
    fs::write(&st.config, &reloaded).unwrap();
    h.server.reload(&reloaded, Utc::now()).unwrap();
    assert_eq!(
        h.server.local_config().cache.bogus_nxdomain_ips,
        vec![new_raw[0].to_owned()]
    );
    assert_eq!(h.server.local_config().cache.max_entries, 128);
    assert_eq!(h.server.management_state().unwrap(), management);
    for tcp in [false, true] {
        let old = if tcp {
            cidr_bounded_support_query(
                h.server.bind_addr(),
                "old-in.cidr.test.",
                RecordType::A,
                true,
            )
            .await
        } else {
            cidr_bounded_support_query(
                h.server.bind_addr(),
                "old-in.cidr.test.",
                RecordType::A,
                false,
            )
            .await
        };
        assert_code(&old, ResponseCode::NoError);
        let fresh = if tcp {
            cidr_bounded_support_query(
                h.server.bind_addr(),
                "new-in.cidr.test.",
                RecordType::A,
                true,
            )
            .await
        } else {
            cidr_bounded_support_query(
                h.server.bind_addr(),
                "new-in.cidr.test.",
                RecordType::A,
                false,
            )
            .await
        };
        assert_eq!(fresh.response_code, ResponseCode::NXDomain);
    }
    let reloaded_status = h.server.status();
    let disk = fs::read(&st.state).unwrap();
    h.stop().await;

    // Control plane disappears; the external config file changes entirely. The
    // offline restart binds the persisted whole bundle, not the file.
    drop(_mgmt_guard);
    fs::write(&st.config, cidr_config(upstream.addr, 99, &[], published)).unwrap();
    let restarted = DnsServer::start_durable(durable_options(&st))
        .await
        .unwrap();
    assert_eq!(restarted.status(), reloaded_status);
    assert_eq!(restarted.management_state().unwrap(), management);
    assert_eq!(fs::read(&st.state).unwrap(), disk);
    assert_eq!(
        restarted.local_config().cache.bogus_nxdomain_ips,
        vec![new_raw[0].to_owned()]
    );
    assert_eq!(restarted.local_config().cache.max_entries, 128);
    assert_eq!(restarted.published_at(), published_at);
    assert_code(
        &cidr_bounded_support_query(
            restarted.bind_addr(),
            "old-in.cidr.test.",
            RecordType::A,
            false,
        )
        .await,
        ResponseCode::NoError,
    );
    assert_eq!(
        cidr_bounded_support_query(
            restarted.bind_addr(),
            "new-in.cidr.test.",
            RecordType::A,
            true
        )
        .await
        .response_code,
        ResponseCode::NXDomain
    );
    restarted.stop().await;
}

#[tokio::test]
async fn invalid_local_cidr_while_managed_keeps_runtime_and_disk_exact() {
    let st = fixture("cidr-invalid-lkg");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let upstream = counted_upstream(BTreeMap::from([
        (
            "lkg-in.cidr.test.".to_owned(),
            vec![IpAddr::V4(Ipv4Addr::new(192, 0, 2, 200))],
        ),
        (
            "lkg-out.cidr.test.".to_owned(),
            vec![IpAddr::V4(Ipv4Addr::new(192, 0, 2, 127))],
        ),
        (
            "lkg-new.cidr.test.".to_owned(),
            vec![IpAddr::V4(Ipv4Addr::new(198, 51, 100, 9))],
        ),
    ]))
    .await;
    let published = policy_stamp();
    let published_at = published.parse::<chrono::DateTime<Utc>>().unwrap();
    let raw = ["192.0.2.128/25"];
    let local = cidr_config(upstream.addr, 7, &raw, published);
    let h = cidr_harness(&st, &local, &ca, &mgmt, &ca, None).await;
    let desired = managed_cache(managed_cache_entries(128));
    set_desired(&control, 7, &desired);
    h.sync().await;

    let state_bytes = fs::read(&st.state).unwrap();
    let config_bytes = fs::read(&st.config).unwrap();
    let disk: Value = serde_json::from_slice(&state_bytes).unwrap();
    let status = h.server.status();
    let local_config = h.server.local_config();
    let management = h.server.management_state().unwrap();
    let file_count = fs::read_dir(&st.dir).unwrap().count();

    let overlong = format!("192.0.2.1/24{}", "x".repeat(MAX_NAME_LEN));
    let too_many: Vec<String> = (0..=MAX_BOGUS_NXDOMAIN_IPS)
        .map(|index| format!("192.0.2.{}/24", 1 + index % 200))
        .collect();
    let bad_sets: Vec<Value> = vec![
        json!(["192.0.2.200/33"]),
        json!(["2001:db8::1/129"]),
        json!(["example.com/24"]),
        json!([overlong]),
        json!(too_many),
    ];
    for (index, bad) in bad_sets.into_iter().enumerate() {
        let mut candidate: Value = serde_json::from_slice(&config_bytes).unwrap();
        candidate["policy_revision"] = json!(8 + index as u64);
        candidate["cache"]["bogus_nxdomain_ips"] = bad;
        let bytes = serde_json::to_vec(&candidate).unwrap();
        assert!(Config::parse(&bytes).is_err(), "candidate {index} parsed");
        let error = h.server.reload(&bytes, Utc::now()).unwrap_err();
        assert!(
            matches!(error, vantyr_network_dns::ReloadError::InvalidConfig(_)),
            "candidate {index}: {error}"
        );
        assert_eq!(
            fs::read(&st.state).unwrap(),
            state_bytes,
            "candidate {index} changed LKG bytes/checksum"
        );
        assert_eq!(
            fs::read(&st.config).unwrap(),
            config_bytes,
            "candidate {index} changed config file"
        );
        assert_eq!(
            h.server.status(),
            status,
            "candidate {index} changed runtime status"
        );
        assert_eq!(
            serde_json::to_value(h.server.local_config()).unwrap(),
            serde_json::to_value(&local_config).unwrap(),
            "candidate {index} changed the running config"
        );
        assert_eq!(h.server.management_state().unwrap(), management);
        assert_eq!(h.server.published_at(), published_at);
        assert_eq!(
            cidr_bounded_support_query(
                h.server.bind_addr(),
                "lkg-in.cidr.test.",
                RecordType::A,
                false
            )
            .await
            .response_code,
            ResponseCode::NXDomain
        );
        assert_code(
            &cidr_bounded_support_query(
                h.server.bind_addr(),
                "lkg-out.cidr.test.",
                RecordType::A,
                true,
            )
            .await,
            ResponseCode::NoError,
        );
        assert_eq!(
            fs::read_dir(&st.dir).unwrap().count(),
            file_count,
            "candidate {index} leaked a file"
        );
        let after: Value = serde_json::from_slice(&fs::read(&st.state).unwrap()).unwrap();
        assert_eq!(
            after, disk,
            "candidate {index} changed persisted config/policy"
        );
    }

    // The managed server stays available: a valid newer local candidate applies
    // as a whole and moves the live selector.
    let mut valid: Value = serde_json::from_slice(&config_bytes).unwrap();
    valid["policy_revision"] = json!(64);
    valid["cache"]["bogus_nxdomain_ips"] = json!(["198.51.100.0/24"]);
    let bytes = serde_json::to_vec(&valid).unwrap();
    h.server.reload(&bytes, Utc::now()).unwrap();
    assert_eq!(
        h.server.local_config().cache.bogus_nxdomain_ips,
        vec!["198.51.100.0/24".to_owned()]
    );
    assert_eq!(h.server.local_config().cache.max_entries, 128);
    assert_eq!(h.server.management_state().unwrap(), management);
    assert_eq!(h.server.published_at(), published_at);
    assert_eq!(h.server.status().policy_revision, 64);
    assert_code(
        &cidr_bounded_support_query(
            h.server.bind_addr(),
            "lkg-in.cidr.test.",
            RecordType::A,
            false,
        )
        .await,
        ResponseCode::NoError,
    );
    assert_eq!(
        cidr_bounded_support_query(
            h.server.bind_addr(),
            "lkg-new.cidr.test.",
            RecordType::A,
            true
        )
        .await
        .response_code,
        ResponseCode::NXDomain
    );
    h.stop().await;
}

#[tokio::test]
async fn malformed_managed_cache_cannot_author_cidrs_or_mutate_lkg() {
    let st = fixture("cidr-malformed-wire");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let upstream = counted_upstream(BTreeMap::from([(
        "wire-in.cidr.test.".to_owned(),
        vec![IpAddr::V4(Ipv4Addr::new(192, 0, 2, 200))],
    )]))
    .await;
    let published = policy_stamp();
    let raw = ["192.0.2.128/25"];
    let local = cidr_config(upstream.addr, 7, &raw, published);
    let h = cidr_harness(&st, &local, &ca, &mgmt, &ca, None).await;
    let valid = managed_cache(managed_cache_entries(64));
    set_desired(&control, 7, &valid);
    h.sync().await;
    let applied = h.server.management_state().unwrap();
    let status = h.server.status();
    let state_bytes = fs::read(&st.state).unwrap();
    let config_bytes = fs::read(&st.config).unwrap();
    let disk: Value = serde_json::from_slice(&state_bytes).unwrap();

    // A real raw HTTPS desired body whose cache object attempts the local-only
    // bogus field. The closed `CacheSettingsDto` (deny_unknown_fields) rejects
    // it on the worker; no locally rebuilt valid DTO is substituted.
    let mut malformed = serde_json::to_value(&valid).unwrap();
    malformed["runtime"]["cache"]["bogus_nxdomain_ips"] = json!(["198.51.100.0/24"]);
    set_raw_desired(&control, 8, &config_digest(&valid), malformed);
    h.sync().await;
    assert_eq!(h.server.management_state().unwrap(), applied);
    assert_eq!(h.server.status(), status);
    assert_eq!(fs::read(&st.state).unwrap(), state_bytes);
    assert_eq!(fs::read(&st.config).unwrap(), config_bytes);
    let after: Value = serde_json::from_slice(&fs::read(&st.state).unwrap()).unwrap();
    assert_eq!(after, disk);
    assert_eq!(
        h.server.local_config().cache.bogus_nxdomain_ips,
        vec![raw[0].to_owned()]
    );
    assert_eq!(
        cidr_bounded_support_query(
            h.server.bind_addr(),
            "wire-in.cidr.test.",
            RecordType::A,
            false
        )
        .await
        .response_code,
        ResponseCode::NXDomain
    );
    h.stop().await;
}

#[tokio::test]
async fn failed_managed_cache_candidate_keeps_local_cidr_state_and_age() {
    let st = fixture("cidr-failed-candidate");
    let (mgmt, ca, control, _mgmt_guard) = start_control().await;
    let upstream = counted_upstream(BTreeMap::from([
        (
            "age-in.cidr.test.".to_owned(),
            vec![IpAddr::V4(Ipv4Addr::new(192, 0, 2, 200))],
        ),
        (
            "age-out.cidr.test.".to_owned(),
            vec![IpAddr::V4(Ipv4Addr::new(192, 0, 2, 127))],
        ),
    ]))
    .await;
    let published = policy_stamp();
    let published_at = published.parse::<chrono::DateTime<Utc>>().unwrap();
    let raw = ["192.0.2.128/25"];
    let local = cidr_config(upstream.addr, 7, &raw, published);
    let h = cidr_harness(&st, &local, &ca, &mgmt, &ca, None).await;
    let v7 = managed_cache(managed_cache_entries(64));
    set_desired(&control, 7, &v7);
    h.sync().await;
    let applied = h.server.management_state().unwrap();
    let status = h.server.status();
    let state_bytes = fs::read(&st.state).unwrap();
    let raw_vec = h.server.local_config().cache.bogus_nxdomain_ips.clone();

    // Deliver a NEW version with an actual wrong digest through read_handler.
    // The historical reject_digest flag is not read by that handler.
    set_desired(&control, 8, &v7);
    assert_ne!(config_digest(&v7), "0".repeat(64));
    control.0.lock().unwrap().digest = "0".repeat(64);
    h.sync().await;
    assert_eq!(h.server.management_state().unwrap(), applied);
    assert_eq!(h.server.status(), status);
    assert_eq!(fs::read(&st.state).unwrap(), state_bytes);
    assert_eq!(h.server.local_config().cache.bogus_nxdomain_ips, raw_vec);
    assert_eq!(
        cidr_bounded_support_query(
            h.server.bind_addr(),
            "age-in.cidr.test.",
            RecordType::A,
            false
        )
        .await
        .response_code,
        ResponseCode::NXDomain
    );
    assert_code(
        &cidr_bounded_support_query(
            h.server.bind_addr(),
            "age-out.cidr.test.",
            RecordType::A,
            true,
        )
        .await,
        ResponseCode::NoError,
    );

    // An invalid managed runtime setting at a newer version also fails before
    // any durable write.
    let mut bad = managed_cache(managed_cache_entries(64));
    bad.runtime.cache.max_entries = vantyr_network_dns::MAX_CACHE_ENTRIES + 1;
    set_desired(&control, 8, &bad);
    h.sync().await;
    assert_eq!(h.server.management_state().unwrap(), applied);
    assert_eq!(h.server.status(), status);
    assert_eq!(fs::read(&st.state).unwrap(), state_bytes);
    assert_eq!(h.server.local_config().cache.bogus_nxdomain_ips, raw_vec);
    assert_eq!(
        cidr_bounded_support_query(
            h.server.bind_addr(),
            "age-in.cidr.test.",
            RecordType::A,
            false
        )
        .await
        .response_code,
        ResponseCode::NXDomain
    );
    assert_code(
        &cidr_bounded_support_query(
            h.server.bind_addr(),
            "age-out.cidr.test.",
            RecordType::A,
            true,
        )
        .await,
        ResponseCode::NoError,
    );

    // A valid higher version succeeds without freshening the policy age.
    let good = managed_cache(managed_cache_entries(256));
    set_desired(&control, 9, &good);
    h.sync().await;
    let after = h.server.management_state().unwrap();
    assert_eq!(after.config_version, 9);
    assert_eq!(after.digest, config_digest(&good));
    assert_eq!(after.config.runtime.cache.max_entries, 256);
    assert_eq!(h.server.local_config().cache.max_entries, 256);
    assert_eq!(h.server.local_config().cache.bogus_nxdomain_ips, raw_vec);
    assert_eq!(h.server.status().policy_published_at, published_at);
    assert_eq!(h.server.status().policy_revision, status.policy_revision);
    assert_eq!(h.server.published_at(), published_at);
    assert_eq!(
        cidr_bounded_support_query(
            h.server.bind_addr(),
            "age-in.cidr.test.",
            RecordType::A,
            false
        )
        .await
        .response_code,
        ResponseCode::NXDomain
    );
    assert_code(
        &cidr_bounded_support_query(
            h.server.bind_addr(),
            "age-out.cidr.test.",
            RecordType::A,
            true,
        )
        .await,
        ResponseCode::NoError,
    );
    h.stop().await;
}

#[tokio::test]
async fn managed_local_records_apply_edit_delete_restart_and_restore_local_baseline() {
    use vantyr_network_dns::management_dto::LocalRecordDto;
    let st = fixture("local-records");
    let (mgmt, ca, control, _guard) = start_control().await;
    let mut local = config_value(0, 2);
    local["rewrites"] = json!([{"type":"a","name":"printer.test.","ttl":60,"addr":"192.0.2.10"}]);
    let (server, worker) = standalone(&st, &mgmt, &ca, local.clone()).await;
    let mut desired = managed_safe_search(None);
    desired.runtime.local_records = Some(vec![
        LocalRecordDto::A {
            name: "printer.test.".into(),
            ttl: 60,
            addr: "192.0.2.20".into(),
        },
        LocalRecordDto::Aaaa {
            name: "v6.test.".into(),
            ttl: 60,
            addr: "2001:db8::20".into(),
        },
        LocalRecordDto::Cname {
            name: "alias.test.".into(),
            ttl: 60,
            target: "printer.test.".into(),
        },
    ]);
    set_desired(&control, 1, &desired);
    worker.sync_once(&server).await;
    assert_eq!(server.management_state().unwrap().config_version, 1);
    let v6 = udp_query(mapped(), server.bind_addr(), "v6.test.", RecordType::AAAA).await;
    assert_eq!(
        addresses(&v6),
        vec!["2001:db8::20".parse::<IpAddr>().unwrap()]
    );
    let alias = tcp_query(mapped(), server.bind_addr(), "alias.test.", RecordType::A).await;
    assert!(cname_targets(&alias).contains(&"printer.test.".to_owned()));
    let answer = udp_query(mapped(), server.bind_addr(), "printer.test.", RecordType::A).await;
    assert_eq!(
        addresses(&answer),
        vec!["192.0.2.20".parse::<IpAddr>().unwrap()]
    );
    desired.runtime.local_records = Some(vec![LocalRecordDto::A {
        name: "printer.test.".into(),
        ttl: 60,
        addr: "192.0.2.30".into(),
    }]);
    set_desired(&control, 2, &desired);
    worker.sync_once(&server).await;
    let answer = tcp_query(mapped(), server.bind_addr(), "printer.test.", RecordType::A).await;
    assert_eq!(
        addresses(&answer),
        vec!["192.0.2.30".parse::<IpAddr>().unwrap()]
    );
    let mut invalid = desired.clone();
    invalid.runtime.local_records = Some(vec![LocalRecordDto::A {
        name: "bad.test.".into(),
        ttl: 0,
        addr: "192.0.2.99".into(),
    }]);
    let generation = server.status().bundle_generation;
    set_desired(&control, 3, &invalid);
    worker.sync_once(&server).await;
    assert_eq!(server.status().bundle_generation, generation);
    assert_eq!(server.management_state().unwrap().config_version, 2);
    // A raw config reload refreshes the baseline while managed values still win.
    local["policy_revision"] = json!(3);
    local["rewrites"][0]["addr"] = json!("192.0.2.11");
    server
        .reload(&serde_json::to_vec(&local).unwrap(), Utc::now())
        .unwrap();
    server.stop_shared().await;
    worker.shutdown().await;
    let server = Arc::new(
        DnsServer::start_durable(durable_options(&st))
            .await
            .unwrap(),
    );
    let worker = local_worker(&st);
    assert!(server
        .management_state()
        .unwrap()
        .captured_local_records
        .is_some());
    let answer = udp_query(mapped(), server.bind_addr(), "printer.test.", RecordType::A).await;
    assert_eq!(
        addresses(&answer),
        vec!["192.0.2.30".parse::<IpAddr>().unwrap()]
    );
    // Deleting all managed records is different from unmanaging the list.
    desired.runtime.local_records = Some(vec![]);
    set_desired(&control, 4, &desired);
    worker.sync_once(&server).await;
    assert!(server.local_config().rewrites.is_empty());
    desired.runtime.local_records = None;
    set_desired(&control, 5, &desired);
    worker.sync_once(&server).await;
    let answer = udp_query(mapped(), server.bind_addr(), "printer.test.", RecordType::A).await;
    assert_eq!(
        addresses(&answer),
        vec!["192.0.2.11".parse::<IpAddr>().unwrap()]
    );
    assert!(server
        .management_state()
        .unwrap()
        .captured_local_records
        .is_none());
    server.stop_shared().await;
    worker.shutdown().await;
}

#[tokio::test]
async fn managed_upstreams_route_queries_and_restore_original_servers_after_restart() {
    use vantyr_network_dns_settings::{
        UpstreamGroup, UpstreamRoute, UpstreamSettings, UpstreamStrategy,
    };
    let names = ["external.test.", "service.internal.test."];
    let origin = |address: &str| {
        names
            .iter()
            .map(|name| (name.to_string(), vec![address.parse::<IpAddr>().unwrap()]))
            .collect()
    };
    let first = counted_upstream(origin("192.0.2.10")).await;
    let second = counted_upstream(origin("192.0.2.20")).await;
    let st = fixture("upstream-management");
    let (mgmt, ca, control, _guard) = start_control().await;
    let mut local = config_value(0, 2);
    local["upstreams"] = json!([first.addr.to_string()]);
    let (server, worker) = standalone(&st, &mgmt, &ca, local).await;
    let mut desired = managed_safe_search(None);
    desired.runtime.upstream_settings = Some(UpstreamSettings {
        primary: UpstreamGroup::Plain {
            upstreams: vec![second.addr.to_string()],
        },
        fallback: None,
        routes: vec![UpstreamRoute {
            suffix: "internal.test".into(),
            target: UpstreamGroup::Plain {
                upstreams: vec![first.addr.to_string()],
            },
        }],
        strategy: UpstreamStrategy::RoundRobin,
        concurrency: 1,
    });
    set_desired(&control, 1, &desired);
    worker.sync_once(&server).await;
    assert_eq!(server.management_state().unwrap().config_version, 1);
    let external = udp_query(mapped(), server.bind_addr(), names[0], RecordType::A).await;
    assert_eq!(
        addresses(&external),
        vec!["192.0.2.20".parse::<IpAddr>().unwrap()]
    );
    let internal = tcp_query(mapped(), server.bind_addr(), names[1], RecordType::A).await;
    assert_eq!(
        addresses(&internal),
        vec!["192.0.2.10".parse::<IpAddr>().unwrap()]
    );
    server.stop_shared().await;
    worker.shutdown().await;
    let server = Arc::new(
        DnsServer::start_durable(durable_options(&st))
            .await
            .unwrap(),
    );
    let worker = local_worker(&st);
    assert!(server
        .management_state()
        .unwrap()
        .captured_upstreams
        .is_some());
    desired.runtime.upstream_settings = None;
    set_desired(&control, 2, &desired);
    worker.sync_once(&server).await;
    let external = udp_query(mapped(), server.bind_addr(), names[0], RecordType::A).await;
    assert_eq!(
        addresses(&external),
        vec!["192.0.2.10".parse::<IpAddr>().unwrap()]
    );
    assert!(server
        .management_state()
        .unwrap()
        .captured_upstreams
        .is_none());
    server.stop_shared().await;
    worker.shutdown().await;
}

#[tokio::test]
async fn managed_access_refuses_disallowed_clients_limits_requests_and_resets_live() {
    use vantyr_network_dns_settings::{AccessSettings, ClientAccess, RateLimitSettings};
    let st = fixture("access-management");
    let (mgmt, ca, control, _guard) = start_control().await;
    let mut local = config_value(0, 2);
    local["rewrites"] = json!([{"type":"a","name":"managed.test.","ttl":60,"addr":"192.0.2.30"}]);
    let (server, worker) = standalone(&st, &mgmt, &ca, local).await;
    let mut desired = managed_safe_search(None);
    desired.runtime.access_settings = Some(AccessSettings {
        clients: ClientAccess {
            allowed_clients: vec!["127.0.0.2".into()],
            blocked_clients: vec![],
        },
        rate_limit: RateLimitSettings {
            enabled: true,
            queries_per_second: 1,
            burst: 1,
        },
        limit_exemptions: vec![],
        refuse_any: true,
    });
    set_desired(&control, 1, &desired);
    worker.sync_once(&server).await;
    assert_eq!(server.management_state().unwrap().config_version, 1);
    let first = udp_query(mapped(), server.bind_addr(), "managed.test.", RecordType::A).await;
    assert_eq!(
        addresses(&first),
        vec!["192.0.2.30".parse::<IpAddr>().unwrap()]
    );
    let second = udp_query(mapped(), server.bind_addr(), "managed.test.", RecordType::A).await;
    assert_eq!(second.response_code, ResponseCode::Refused);
    let blocked = tcp_query(
        "127.0.0.3".parse().unwrap(),
        server.bind_addr(),
        "managed.test.",
        RecordType::A,
    )
    .await;
    assert_eq!(blocked.response_code, ResponseCode::Refused);
    // Removing management replaces both the access rules and limiter in one snapshot.
    desired.runtime.access_settings = None;
    set_desired(&control, 2, &desired);
    worker.sync_once(&server).await;
    assert_eq!(server.management_state().unwrap().config_version, 2);
    assert!(!server.local_config().admission.enabled);
    let restored = udp_query(mapped(), server.bind_addr(), "managed.test.", RecordType::A).await;
    assert_eq!(
        addresses(&restored),
        vec!["192.0.2.30".parse::<IpAddr>().unwrap()]
    );
    server.stop_shared().await;
    worker.shutdown().await;
}

#[tokio::test]
async fn dns_diagnostics_use_actual_gateway_and_configured_upstreams() {
    use vantyr_network_dns_settings::{
        DnsProbeRequest, ProbeOutcome, ProbeRecordType, ProbeTarget,
    };
    let origin = counted_upstream(BTreeMap::from([(
        "external.test.".into(),
        vec!["192.0.2.90".parse().unwrap()],
    )]))
    .await;
    let st = fixture("dns-diagnostics");
    let (mgmt, ca, _control, _guard) = start_control().await;
    let mut local = config_value(0, 2);
    local["default_device_profile"] = json!("adult");
    local["upstreams"] = json!([origin.addr.to_string()]);
    local["rewrites"] = json!([{"type":"a","name":"local.test.","ttl":60,"addr":"192.0.2.80"}]);
    let (server, worker) = standalone(&st, &mgmt, &ca, local).await;
    let mut request = DnsProbeRequest {
        id: Uuid::new_v4(),
        name: "local.test".into(),
        record_type: ProbeRecordType::A,
        expires_at: Utc::now() + chrono::Duration::seconds(30),
        target: ProbeTarget::Gateway,
    };
    let gateway = vantyr_network_dns::diagnostics::run(&server, &request).await;
    assert_eq!(gateway.outcome, ProbeOutcome::Answered);
    assert_eq!(gateway.response_code.as_deref(), Some("NoError"));
    assert!(gateway.answers.iter().any(|a| a.contains("192.0.2.80")));
    gateway.validate().unwrap();
    request.target = ProbeTarget::Upstream;
    request.name = "external.test".into();
    let upstream = vantyr_network_dns::diagnostics::run(&server, &request).await;
    assert_eq!(upstream.outcome, ProbeOutcome::Answered);
    assert!(upstream.answers.iter().any(|a| a.contains("192.0.2.90")));
    upstream.validate().unwrap();
    assert!(origin.count("external.test.") > 0);
    request.expires_at = Utc::now() - chrono::Duration::seconds(1);
    assert_eq!(
        vantyr_network_dns::diagnostics::run(&server, &request)
            .await
            .outcome,
        ProbeOutcome::Failed
    );
    server.stop_shared().await;
    worker.shutdown().await;
}

#[tokio::test]
async fn device_dns_overrides_select_upstreams_keep_policy_and_restore_after_restart() {
    use vantyr_network_dns_settings::{
        DeviceDnsSettings, UpstreamGroup, UpstreamSettings, UpstreamStrategy,
    };
    let name = "external.test.";
    let first = counted_upstream(BTreeMap::from([(
        name.into(),
        vec!["192.0.2.10".parse().unwrap()],
    )]))
    .await;
    let second = counted_upstream(BTreeMap::from([(
        name.into(),
        vec!["192.0.2.20".parse().unwrap()],
    )]))
    .await;
    let st = fixture("device-dns");
    let (mgmt, ca, control, _guard) = start_control().await;
    let mut local = config_value(0, 2);
    local["upstreams"] = json!([first.addr.to_string()]);
    // The broader inventory mapping already exists in the operator configuration.
    let device: Uuid = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".parse().unwrap();
    let (server, worker) = standalone(&st, &mgmt, &ca, local).await;
    let policy_before = server.local_config().policy_at(Utc::now());
    let mut desired = managed_safe_search(None);
    desired.runtime.device_dns.insert(
        device,
        DeviceDnsSettings {
            client_addresses: Some(vec!["127.0.0.2".into()]),
            upstream_settings: Some(UpstreamSettings {
                primary: UpstreamGroup::Plain {
                    upstreams: vec![second.addr.to_string()],
                },
                fallback: None,
                routes: vec![],
                strategy: UpstreamStrategy::QueryStatistics,
                concurrency: 1,
            }),
            filtering_enabled: false,
            log_queries: false,
            safe_search: None,
        },
    );
    set_desired(&control, 1, &desired);
    worker.sync_once(&server).await;
    assert_eq!(server.management_state().unwrap().config_version, 1);
    assert_eq!(
        server.local_config().policy_at(policy_before.published_at),
        policy_before
    );
    assert_eq!(
        addresses(&udp_query(mapped(), server.bind_addr(), name, RecordType::A).await),
        vec!["192.0.2.20".parse::<IpAddr>().unwrap()]
    );
    assert_eq!(
        udp_query(
            "127.0.0.3".parse().unwrap(),
            server.bind_addr(),
            name,
            RecordType::A
        )
        .await
        .response_code,
        ResponseCode::NXDomain
    );
    assert_eq!(
        first.count(name),
        0,
        "the unrecognized client must not bypass household policy"
    );
    server.stop_shared().await;
    worker.shutdown().await;
    let server = Arc::new(
        DnsServer::start_durable(durable_options(&st))
            .await
            .unwrap(),
    );
    let worker = local_worker(&st);
    assert_eq!(
        addresses(&tcp_query(mapped(), server.bind_addr(), name, RecordType::A).await),
        vec!["192.0.2.20".parse::<IpAddr>().unwrap()]
    );
    desired.runtime.device_dns.clear();
    set_desired(&control, 2, &desired);
    worker.sync_once(&server).await;
    assert_eq!(server.management_state().unwrap().config_version, 2);
    assert!(server.local_config().device_dns.is_empty());
    assert_eq!(
        addresses(&udp_query(mapped(), server.bind_addr(), name, RecordType::A).await),
        vec!["192.0.2.10".parse::<IpAddr>().unwrap()]
    );
    server.stop_shared().await;
    worker.shutdown().await;
}

#[tokio::test]
async fn device_dns_filter_and_activity_settings_apply_without_disabling_household_policy() {
    use vantyr_network_dns_settings::DeviceDnsSettings;
    let st = fixture("device-dns-privacy");
    let (mgmt, ca, control, _guard) = start_control().await;
    let list = st.dir.join("hosts");
    fs::write(&list, "0.0.0.0 managed.block.test.\n").unwrap();
    let local = config_with_local(0, 2, &list);
    let events = Arc::new(EventQueue::new(64));
    let harness = cidr_harness(&st, &local, &ca, &mgmt, &ca, Some(events.clone())).await;
    let device: Uuid = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".parse().unwrap();
    let mut desired = managed_safe_search(None);
    desired.runtime.device_dns.insert(
        device,
        DeviceDnsSettings {
            client_addresses: None,
            upstream_settings: None,
            filtering_enabled: false,
            log_queries: false,
            safe_search: None,
        },
    );
    set_desired(&control, 1, &desired);
    harness.sync().await;
    assert_eq!(harness.server.management_state().unwrap().config_version, 1);
    let answer = udp_query(
        mapped(),
        harness.server.bind_addr(),
        "managed.block.test.",
        RecordType::A,
    )
    .await;
    assert_eq!(
        addresses(&answer),
        vec!["192.0.2.20".parse::<IpAddr>().unwrap()]
    );
    assert!(
        events.is_empty(),
        "excluded queries must not enter the event queue"
    );
    assert!(
        harness.server.observations().is_empty(),
        "excluded queries must not enter the decision ring"
    );
    desired
        .runtime
        .device_dns
        .get_mut(&device)
        .unwrap()
        .filtering_enabled = true;
    desired
        .runtime
        .device_dns
        .get_mut(&device)
        .unwrap()
        .log_queries = true;
    set_desired(&control, 2, &desired);
    harness.sync().await;
    assert_eq!(
        udp_query(
            mapped(),
            harness.server.bind_addr(),
            "managed.block.test.",
            RecordType::A
        )
        .await
        .response_code,
        ResponseCode::NXDomain
    );
    assert!(!events.is_empty());
    harness.stop().await;
}

#[tokio::test]
async fn custom_rules_block_except_and_rewrite_with_durable_reset() {
    let st = fixture("custom-rules");
    let (mgmt, ca, control, _guard) = start_control().await;
    let (server, worker) = standalone(&st, &mgmt, &ca, config_value(0, 2)).await;
    let mut desired = managed_safe_search(None);
    desired.runtime.custom_rules = Some(
        "||block.test^\n@@||other.block.test^\n||printer.test^$dnsrewrite=NOERROR;A;192.0.2.99"
            .into(),
    );
    set_desired(&control, 1, &desired);
    worker.sync_once(&server).await;
    assert!(
        server.management_state().is_some(),
        "reports: {:?}",
        control.0.lock().unwrap().reports
    );
    assert_eq!(server.management_state().unwrap().config_version, 1);
    assert_eq!(
        udp_query(
            mapped(),
            server.bind_addr(),
            "managed.block.test.",
            RecordType::A
        )
        .await
        .response_code,
        ResponseCode::NXDomain
    );
    assert_eq!(
        addresses(
            &tcp_query(
                mapped(),
                server.bind_addr(),
                "other.block.test.",
                RecordType::A
            )
            .await
        ),
        vec!["192.0.2.21".parse::<IpAddr>().unwrap()]
    );
    assert_eq!(
        addresses(&udp_query(mapped(), server.bind_addr(), "printer.test.", RecordType::A).await),
        vec!["192.0.2.99".parse::<IpAddr>().unwrap()]
    );
    server.stop_shared().await;
    worker.shutdown().await;
    let server = Arc::new(
        DnsServer::start_durable(durable_options(&st))
            .await
            .unwrap(),
    );
    let worker = local_worker(&st);
    assert_eq!(
        udp_query(
            mapped(),
            server.bind_addr(),
            "managed.block.test.",
            RecordType::A
        )
        .await
        .response_code,
        ResponseCode::NXDomain
    );
    desired.runtime.custom_rules = None;
    set_desired(&control, 2, &desired);
    worker.sync_once(&server).await;
    assert_eq!(
        addresses(
            &udp_query(
                mapped(),
                server.bind_addr(),
                "managed.block.test.",
                RecordType::A
            )
            .await
        ),
        vec!["192.0.2.20".parse::<IpAddr>().unwrap()]
    );
    server.stop_shared().await;
    worker.shutdown().await;
}

#[tokio::test]
async fn dnssec_validation_rejects_unverifiable_answers_and_keeps_local_records() {
    let name = "unverifiable.test.";
    let upstream = counted_upstream(BTreeMap::from([(
        name.into(),
        vec!["192.0.2.50".parse().unwrap()],
    )]))
    .await;
    let st = fixture("dnssec-managed");
    let (mgmt, ca, control, _guard) = start_control().await;
    let mut local = config_value(0, 2);
    local["upstreams"] = json!([upstream.addr.to_string()]);
    let (server, worker) = standalone(&st, &mgmt, &ca, local).await;
    assert_eq!(
        addresses(&udp_query(mapped(), server.bind_addr(), name, RecordType::A).await),
        vec!["192.0.2.50".parse::<IpAddr>().unwrap()]
    );
    let mut desired = managed_safe_search(None);
    desired.runtime.cache.dnssec = true;
    set_desired(&control, 1, &desired);
    worker.sync_once(&server).await;
    assert_eq!(server.management_state().unwrap().config_version, 1);
    let answer = udp_query(mapped(), server.bind_addr(), name, RecordType::A).await;
    assert_eq!(
        answer.response_code,
        ResponseCode::ServFail,
        "an unprovable unsigned upstream answer must fail closed"
    );
    assert!(answer.answers.is_empty());
    assert_eq!(
        addresses(
            &udp_query(
                mapped(),
                server.bind_addr(),
                "managed.block.test.",
                RecordType::A
            )
            .await
        ),
        vec!["192.0.2.20".parse::<IpAddr>().unwrap()]
    );
    desired.runtime.cache.dnssec = false;
    set_desired(&control, 2, &desired);
    worker.sync_once(&server).await;
    assert_eq!(
        addresses(&udp_query(mapped(), server.bind_addr(), name, RecordType::A).await),
        vec!["192.0.2.50".parse::<IpAddr>().unwrap()]
    );
    server.stop_shared().await;
    worker.shutdown().await;
}

#[tokio::test]
async fn managed_answer_controls_shape_ipv6_reject_bogus_and_restore_after_restart() {
    use vantyr_network_dns_settings::AnswerSettings;
    let upstream = counted_upstream(BTreeMap::from([
        ("v6.test.".into(), vec!["2001:db8::25".parse().unwrap()]),
        ("bogus.test.".into(), vec!["192.0.2.25".parse().unwrap()]),
    ]))
    .await;
    let st = fixture("managed-answers");
    let (mgmt, ca, control, _guard) = start_control().await;
    let mut local = config_value(0, 2);
    local["upstreams"] = json!([upstream.addr.to_string()]);
    let (server, worker) = standalone(&st, &mgmt, &ca, local).await;
    let mut desired = managed_safe_search(None);
    desired.runtime.answer_settings = Some(AnswerSettings {
        edns_client_subnet: None,
        disable_ipv6: true,
        use_hosts_file: false,
        bogus_nxdomain_ips: vec!["192.0.2.0/24".into()],
    });
    set_desired(&control, 1, &desired);
    worker.sync_once(&server).await;
    assert_eq!(server.management_state().unwrap().config_version, 1);
    let answer = udp_query(mapped(), server.bind_addr(), "v6.test.", RecordType::AAAA).await;
    assert_eq!(answer.response_code, ResponseCode::NoError);
    assert!(answer.answers.is_empty());
    assert!(!answer.metadata.authentic_data);
    assert_eq!(
        tcp_query(mapped(), server.bind_addr(), "bogus.test.", RecordType::A)
            .await
            .response_code,
        ResponseCode::NXDomain
    );
    server.stop_shared().await;
    worker.shutdown().await;
    let server = Arc::new(
        DnsServer::start_durable(durable_options(&st))
            .await
            .unwrap(),
    );
    let worker = local_worker(&st);
    assert!(server.local_config().cache.disable_ipv6);
    desired.runtime.answer_settings = None;
    set_desired(&control, 2, &desired);
    worker.sync_once(&server).await;
    assert_eq!(server.management_state().unwrap().config_version, 2);
    assert_eq!(
        addresses(&udp_query(mapped(), server.bind_addr(), "v6.test.", RecordType::AAAA).await),
        vec!["2001:db8::25".parse::<IpAddr>().unwrap()]
    );
    assert_eq!(
        addresses(&tcp_query(mapped(), server.bind_addr(), "bogus.test.", RecordType::A).await),
        vec!["192.0.2.25".parse::<IpAddr>().unwrap()]
    );
    server.stop_shared().await;
    worker.shutdown().await;
}

#[tokio::test]
async fn managed_global_and_device_upstreams_cannot_forward_to_actual_listener() {
    use vantyr_network_dns_settings::{
        DeviceDnsSettings, UpstreamGroup, UpstreamSettings, UpstreamStrategy,
    };
    let st = fixture("managed-self-loop");
    let (mgmt, ca, control, _guard) = start_control().await;
    let (server, worker) = standalone(&st, &mgmt, &ca, config_value(0, 2)).await;
    let original = server.status();
    let settings = UpstreamSettings {
        primary: UpstreamGroup::Plain {
            upstreams: vec![server.bind_addr().to_string()],
        },
        fallback: None,
        routes: vec![],
        strategy: UpstreamStrategy::QueryStatistics,
        concurrency: 1,
    };
    let mut desired = managed_safe_search(None);
    desired.runtime.upstream_settings = Some(settings.clone());
    set_desired(&control, 1, &desired);
    worker.sync_once(&server).await;
    assert_eq!(server.status(), original);
    assert!(server.management_state().is_none());
    desired.runtime.upstream_settings = None;
    desired.runtime.device_dns.insert(
        "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".parse().unwrap(),
        DeviceDnsSettings {
            client_addresses: None,
            upstream_settings: Some(settings),
            filtering_enabled: true,
            log_queries: true,
            safe_search: None,
        },
    );
    set_desired(&control, 2, &desired);
    worker.sync_once(&server).await;
    assert_eq!(server.status(), original);
    assert!(server.management_state().is_none());
    assert_eq!(
        addresses(
            &udp_query(
                mapped(),
                server.bind_addr(),
                "managed.block.test.",
                RecordType::A
            )
            .await
        ),
        vec!["192.0.2.20".parse::<IpAddr>().unwrap()]
    );
    server.stop_shared().await;
    worker.shutdown().await;
}

#[tokio::test]
async fn fixed_edns_subnet_is_opt_in_masked_and_isolated_across_cache_generations() {
    use hickory_server::proto::rr::rdata::opt::{ClientSubnet, EdnsCode, EdnsOption};
    use vantyr_network_dns_settings::AnswerSettings;
    let origin = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = origin.local_addr().unwrap();
    let seen: Arc<Mutex<Vec<Option<ClientSubnet>>>> = Default::default();
    let observed = seen.clone();
    let _origin = Guard(tokio::spawn(async move {
        let mut bytes = [0u8; 4096];
        while let Ok((len, peer)) = origin.recv_from(&mut bytes).await {
            let request = Message::from_vec(&bytes[..len]).unwrap();
            let subnet = request
                .edns
                .as_ref()
                .and_then(|edns| edns.options().get(EdnsCode::Subnet))
                .and_then(|option| match option {
                    EdnsOption::Subnet(subnet) => Some(*subnet),
                    _ => None,
                });
            observed.lock().unwrap().push(subnet);
            let octet = match subnet.map(|s| s.source_prefix()) {
                Some(24) => 20,
                Some(25) => 30,
                _ => 10,
            };
            let mut response =
                Message::new(request.metadata.id, MessageType::Response, OpCode::Query);
            response.metadata.recursion_available = true;
            response.metadata.recursion_desired = true;
            response.queries = request.queries.clone();
            response.answers.push(Record::from_rdata(
                request.queries[0].name().clone(),
                60,
                RData::A(AData(Ipv4Addr::new(192, 0, 2, octet))),
            ));
            origin
                .send_to(&response.to_vec().unwrap(), peer)
                .await
                .unwrap();
        }
    }));
    let st = fixture("fixed-ecs");
    let (mgmt, ca, control, _guard) = start_control().await;
    let mut local = config_value(0, 2);
    local["upstreams"] = json!([addr.to_string()]);
    let (server, worker) = standalone(&st, &mgmt, &ca, local).await;
    let name = "location.test.";
    assert_eq!(
        addresses(&udp_query(mapped(), server.bind_addr(), name, RecordType::A).await),
        vec!["192.0.2.10".parse::<IpAddr>().unwrap()]
    );
    assert_eq!(seen.lock().unwrap().as_slice(), &[None]);
    let mut desired = managed_safe_search(None);
    desired.runtime.answer_settings = Some(AnswerSettings {
        edns_client_subnet: Some("203.0.113.77/24".into()),
        ..Default::default()
    });
    set_desired(&control, 1, &desired);
    worker.sync_once(&server).await;
    assert_eq!(server.management_state().unwrap().config_version, 1);
    for _ in 0..2 {
        assert_eq!(
            addresses(&udp_query(mapped(), server.bind_addr(), name, RecordType::A).await),
            vec!["192.0.2.20".parse::<IpAddr>().unwrap()]
        );
    }
    let subnet = seen.lock().unwrap()[1].unwrap();
    assert_eq!(subnet.addr(), "203.0.113.0".parse::<IpAddr>().unwrap());
    assert_eq!(subnet.source_prefix(), 24);
    assert_eq!(subnet.scope_prefix(), 0);
    assert_eq!(
        seen.lock().unwrap().len(),
        2,
        "same-context requests should use the maintained cache"
    );
    desired
        .runtime
        .answer_settings
        .as_mut()
        .unwrap()
        .edns_client_subnet = Some("203.0.113.77/25".into());
    set_desired(&control, 2, &desired);
    worker.sync_once(&server).await;
    assert_eq!(
        addresses(&tcp_query(mapped(), server.bind_addr(), name, RecordType::A).await),
        vec!["192.0.2.30".parse::<IpAddr>().unwrap()]
    );
    assert_eq!(seen.lock().unwrap().len(), 3);
    // A client cannot request a private reverse name through the public subnet pool.
    udp_query(
        mapped(),
        server.bind_addr(),
        "1.1.168.192.in-addr.arpa.",
        RecordType::PTR,
    )
    .await;
    assert_eq!(seen.lock().unwrap().len(), 3);
    desired.runtime.answer_settings = None;
    set_desired(&control, 3, &desired);
    worker.sync_once(&server).await;
    assert_eq!(
        addresses(&udp_query(mapped(), server.bind_addr(), name, RecordType::A).await),
        vec!["192.0.2.10".parse::<IpAddr>().unwrap()]
    );
    assert_eq!(seen.lock().unwrap().as_slice().last(), Some(&None));
    server.stop_shared().await;
    worker.shutdown().await;
}

#[tokio::test]
async fn diagnostics_are_delivered_executed_reported_and_retried_without_duplicate_queries() {
    use vantyr_network_dns_settings::{
        DnsProbeRequest, ProbeOutcome, ProbeRecordType, ProbeTarget,
    };
    let upstream = counted_upstream(BTreeMap::from([(
        "probe.test.".into(),
        vec!["192.0.2.90".parse().unwrap()],
    )]))
    .await;
    let st = fixture("diagnostic-delivery");
    let (mgmt, ca, control, _guard) = start_control().await;
    let mut local = config_value(0, 2);
    local["upstreams"] = json!([upstream.addr.to_string()]);
    let (server, worker) = standalone(&st, &mgmt, &ca, local).await;
    set_desired(&control, 1, &managed_safe_search(None));
    let id = Uuid::new_v4();
    control.0.lock().unwrap().pending_probes = vec![DnsProbeRequest {
        id,
        name: "probe.test".into(),
        record_type: ProbeRecordType::A,
        target: ProbeTarget::Upstream,
        expires_at: Utc::now() + chrono::Duration::seconds(30),
    }];
    worker.sync_once(&server).await;
    let report = control.0.lock().unwrap().reports.last().unwrap().clone();
    assert_eq!(report.probe_results.len(), 1);
    let result = report.probe_results[0].clone();
    assert_eq!(result.id, id);
    assert_eq!(result.outcome, ProbeOutcome::Answered);
    assert!(result.answers.iter().any(|a| a.contains("192.0.2.90")));
    assert_eq!(upstream.count("probe.test."), 1);
    worker.sync_once(&server).await;
    assert_eq!(
        control
            .0
            .lock()
            .unwrap()
            .reports
            .last()
            .unwrap()
            .probe_results,
        vec![result]
    );
    assert_eq!(
        upstream.count("probe.test."),
        1,
        "retrying a delivered result must not re-run the lookup"
    );
    control.0.lock().unwrap().pending_probes.clear();
    worker.sync_once(&server).await;
    assert!(control
        .0
        .lock()
        .unwrap()
        .reports
        .last()
        .unwrap()
        .probe_results
        .is_empty());
    server.stop_shared().await;
    worker.shutdown().await;
}

#[tokio::test]
async fn managed_client_addresses_replace_old_bindings_and_reset_restores_them() {
    use vantyr_network_dns_settings::DeviceDnsSettings;
    let st = fixture("client-address-replacement");
    let (mgmt, ca, control, _guard) = start_control().await;
    let (server, worker) = standalone(&st, &mgmt, &ca, config_value(0, 2)).await;
    let mut desired = managed_safe_search(None);
    desired.runtime.device_dns.insert(
        "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".parse().unwrap(),
        DeviceDnsSettings {
            client_addresses: Some(vec!["127.0.0.3".into()]),
            upstream_settings: None,
            filtering_enabled: true,
            log_queries: true,
            safe_search: None,
        },
    );
    set_desired(&control, 1, &desired);
    worker.sync_once(&server).await;
    assert_eq!(server.management_state().unwrap().config_version, 1);
    let name = "managed.block.test.";
    assert_eq!(
        udp_query(mapped(), server.bind_addr(), name, RecordType::A)
            .await
            .response_code,
        ResponseCode::NXDomain
    );
    assert_eq!(
        addresses(
            &tcp_query(
                "127.0.0.3".parse().unwrap(),
                server.bind_addr(),
                name,
                RecordType::A
            )
            .await
        ),
        vec!["192.0.2.20".parse::<IpAddr>().unwrap()]
    );
    desired.runtime.device_dns.clear();
    set_desired(&control, 2, &desired);
    worker.sync_once(&server).await;
    assert_eq!(
        addresses(&udp_query(mapped(), server.bind_addr(), name, RecordType::A).await),
        vec!["192.0.2.20".parse::<IpAddr>().unwrap()]
    );
    assert_eq!(
        tcp_query(
            "127.0.0.3".parse().unwrap(),
            server.bind_addr(),
            name,
            RecordType::A
        )
        .await
        .response_code,
        ResponseCode::NXDomain
    );
    server.stop_shared().await;
    worker.shutdown().await;
}
