//! Real local-TLS mock-controller contract tests for the guarded remote
//! executor. The controller is an axum router served over rustls on a loopback
//! listener; certificates are generated in-test with rcgen and the CA is added
//! to reqwest with `tls_certs_merge`. Verification is never bypassed.
//!
//! Scope discipline: these tests exercise the documented read/PUT/read/info
//! contract only. They do not claim traffic coverage, client trust, or that a
//! plan fingerprint authorizes anything. Fingerprints are treated strictly as
//! accidental-modification detectors; tampered plans are tested as integrity
//! failures rather than by forging a recomputed fingerprint. Request records
//! never capture headers (so the API key is never stored), are bounded, and the
//! listener task is aborted when the mock is dropped.

use std::{
    collections::{BTreeMap, VecDeque},
    future::Future,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::body::to_bytes;
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::serve::Listener;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, KeyUsagePurpose, SanType};
use rustls::{
    pki_types::{CertificateDer, PrivateKeyDer},
    ServerConfig,
};
use serde_json::{json, Value};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;
use vantyr_network_unifi::remote_execution::{RemoteExecutor, RemoteState};
use vantyr_network_unifi::*;

const SITE: &str = "11111111-1111-4111-8111-111111111111";
const GATEWAY: &str = "22222222-2222-4222-8222-222222222222";
const SWITCH_NET: &str = "44444444-4444-4444-8444-444444444444";
const FOREIGN_SITE: &str = "99999999-9999-4999-8999-999999999999";
const INFO_PATH: &str = "/proxy/network/integration/v1/info";
const NETWORK_PATH_TEMPLATE: &str =
    "/proxy/network/integration/v1/sites/{siteId}/networks/{networkId}";
const APP_VERSION: &str = "9.1.0";
const KEY: &str = "super-secret-key";
const MAX_RECORDS: usize = 64;
const MAX_CAPTURE_BYTES: usize = 8192;

fn now() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
        .unwrap()
        .with_timezone(&Utc)
}

fn network_path(network: &str) -> String {
    format!("/proxy/network/integration/v1/sites/{SITE}/networks/{network}")
}

async fn timed<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(5), future)
        .await
        .expect("operation deadline exceeded")
}

// ---------------------------------------------------------------------------
// Certificate, TLS listener, and abort-on-drop ownership.
// ---------------------------------------------------------------------------

struct TestCert {
    ca_pem: String,
    cert_der: Vec<u8>,
    key_der: Vec<u8>,
}

fn test_cert() -> TestCert {
    let mut ca_params = CertificateParams::new(vec!["localhost".to_owned()]).unwrap();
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
            let (stream, addr) = self.inner.accept().await.expect("tcp accept");
            if let Ok(tls) = self.acceptor.accept(stream).await {
                return (tls, addr);
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.inner.local_addr()
    }
}

struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

// ---------------------------------------------------------------------------
// Bounded, scriptable mock state. Request records deliberately contain only
// method, path, and an optional bounded PUT body: never headers or credentials.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Mutation {
    Set { path: String, value: Value },
    Remove { path: String },
    Replace { value: Value },
}

#[derive(Clone, Debug)]
enum Hook {
    None,
    /// Apply scripted mutations on the first network read after a PUT.
    AfterPut(Vec<Mutation>),
    /// Make the first verification read fail with HTTP 500.
    FailVerifyRead,
    /// Change the reported application version on the info read after a PUT.
    AfterPutVersion(String),
}

#[derive(Clone, Debug, Default)]
struct Record {
    method: String,
    path: String,
    put_fields: Option<usize>,
    put_body: Option<Value>,
}

#[derive(Clone)]
struct MockState {
    networks: BTreeMap<String, Value>,
    info_version: String,
    requests: VecDeque<Record>,
    dropped_records: u64,
    put_count: usize,
    put_seen: bool,
    hook: Hook,
    hook_done: bool,
    put_status: Option<u16>,
    put_ack: Option<String>,
    put_delay: Duration,
}

impl MockState {
    fn new(networks: Vec<Value>, version: &str) -> Self {
        let mut map = BTreeMap::new();
        for doc in networks {
            let id = doc
                .get("id")
                .and_then(Value::as_str)
                .expect("fixture has an id")
                .to_owned();
            map.insert(id, doc);
        }
        Self {
            networks: map,
            info_version: version.to_owned(),
            requests: VecDeque::new(),
            dropped_records: 0,
            put_count: 0,
            put_seen: false,
            hook: Hook::None,
            hook_done: false,
            put_status: None,
            put_ack: None,
            put_delay: Duration::ZERO,
        }
    }

    fn record(&mut self, method: &str, path: &str) {
        if self.requests.len() >= MAX_RECORDS {
            self.requests.pop_front();
            self.dropped_records += 1;
        }
        self.requests.push_back(Record {
            method: method.to_owned(),
            path: path.to_owned(),
            ..Default::default()
        });
    }

    fn attach_put_body(&mut self, body: &Value) {
        if let Some(last) = self.requests.back_mut() {
            last.put_fields = body.as_object().map(|object| object.len());
            if body.to_string().len() <= MAX_CAPTURE_BYTES {
                last.put_body = Some(body.clone());
            }
        }
    }
}

type Shared = Arc<Mutex<MockState>>;

async fn info_handler(State(state): State<Shared>) -> Response {
    let mut guard = state.lock().unwrap();
    guard.record("GET", INFO_PATH);
    let hook = guard.hook.clone();
    if guard.put_seen && !guard.hook_done {
        if let Hook::AfterPutVersion(version) = hook {
            guard.info_version = version;
            guard.hook_done = true;
        }
    }
    let version = guard.info_version.clone();
    (
        StatusCode::OK,
        Json(json!({ "applicationVersion": version })),
    )
        .into_response()
}

async fn network_handler(
    State(state): State<Shared>,
    Path((_site, network)): Path<(String, String)>,
) -> Response {
    let path = network_path(&network);
    let mut guard = state.lock().unwrap();
    guard.record("GET", &path);
    let mut failed = false;

    let hook = guard.hook.clone();
    if guard.put_seen && !guard.hook_done {
        match hook {
            Hook::FailVerifyRead => {
                guard.hook_done = true;
                failed = true;
            }
            Hook::AfterPut(mutations) => {
                guard.hook_done = true;
                if let Some(doc) = guard.networks.get_mut(&network) {
                    for mutation in &mutations {
                        let applied = match mutation {
                            Mutation::Set { path, value } => set_field(doc, path, value.clone()),
                            Mutation::Remove { path } => remove_field(doc, path),
                            Mutation::Replace { value } => {
                                *doc = value.clone();
                                Ok(())
                            }
                        };
                        if applied.is_err() {
                            failed = true;
                        }
                    }
                }
            }
            Hook::AfterPutVersion(_) | Hook::None => {}
        }
    }

    if failed {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    match guard.networks.get(&network) {
        Some(doc) => (StatusCode::OK, Json(doc.clone())).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn put_handler(
    State(state): State<Shared>,
    Path((_site, network)): Path<(String, String)>,
    req: Request,
) -> Response {
    let path = req.uri().path().to_owned();
    let bytes = match to_bytes(req.into_body(), MAX_CAPTURE_BYTES).await {
        Ok(bytes) => bytes,
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    let parsed = serde_json::from_slice::<Value>(&bytes).ok();

    let (status, ack, delay) = {
        let mut guard = state.lock().unwrap();
        guard.record("PUT", &path);
        guard.put_count += 1;
        guard.put_seen = true;
        if let Some(body) = &parsed {
            guard.attach_put_body(body);
        }
        (
            guard.put_status.unwrap_or(200),
            guard.put_ack.clone().unwrap_or_else(|| network.clone()),
            guard.put_delay,
        )
    };

    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    if status != 200 {
        return StatusCode::from_u16(status)
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
            .into_response();
    }

    if let Some(body) = parsed {
        let mut guard = state.lock().unwrap();
        let mut doc = body;
        if let Some(previous) = guard.networks.get(&network) {
            if let Some(value) = previous.get("default") {
                doc["default"] = value.clone();
            }
            if let Some(value) = previous.get("metadata") {
                doc["metadata"] = value.clone();
            }
        }
        doc["id"] = json!(network);
        guard.networks.insert(network, doc);
    }

    (StatusCode::OK, Json(json!({ "id": ack }))).into_response()
}

async fn sites_handler(State(state): State<Shared>) -> Response {
    state
        .lock()
        .unwrap()
        .record("GET", "/proxy/network/integration/v1/sites");
    Json(
        json!({"count": 1, "limit": 100, "offset": 0, "totalCount": 1,
        "data": [{"id": SITE, "internalReference": "fixture", "name": "Fixture site"}]}),
    )
    .into_response()
}

fn router(state: Shared) -> Router {
    Router::new()
        .route(INFO_PATH, get(info_handler))
        .route("/proxy/network/integration/v1/sites", get(sites_handler))
        .route(NETWORK_PATH_TEMPLATE, get(network_handler).put(put_handler))
        .fallback(|| async { StatusCode::NOT_FOUND })
        .with_state(state)
}

struct MockController {
    base: String,
    ca_pem: String,
    state: Shared,
    _server: AbortOnDrop,
}

impl MockController {
    async fn spawn(networks: Vec<Value>, version: &str) -> Self {
        let state = Arc::new(Mutex::new(MockState::new(networks, version)));
        let cert = test_cert();
        let ca_pem = cert.ca_pem.clone();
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
        let address = listener.local_addr().unwrap();
        let tls = TlsListener {
            inner: listener,
            acceptor: TlsAcceptor::from(Arc::new(server_config)),
        };
        let server_state = state.clone();
        let server = tokio::spawn(async move {
            axum::serve(tls, router(server_state)).await.expect("serve");
        });
        Self {
            base: format!("https://localhost:{}{}", address.port(), LOCAL_BASE_PATH),
            ca_pem,
            state,
            _server: AbortOnDrop(server),
        }
    }

    fn config(&self) -> ControllerConfig {
        ControllerConfig::from_base_url_allow_hostname(
            &self.base,
            ApiKey::new(KEY),
            vec![SITE.to_owned()],
        )
        .unwrap()
        .with_trusted_ca_pem(self.ca_pem.clone())
    }

    fn untrusted_config(&self) -> ControllerConfig {
        ControllerConfig::from_base_url_allow_hostname(
            &self.base,
            ApiKey::new(KEY),
            vec![SITE.to_owned()],
        )
        .unwrap()
    }

    fn edit<F: FnOnce(&mut MockState)>(&self, edit: F) {
        edit(&mut self.state.lock().unwrap());
    }

    fn snapshot(&self) -> MockState {
        self.state.lock().unwrap().clone()
    }

    fn records(&self) -> Vec<Record> {
        self.snapshot().requests.into_iter().collect()
    }

    fn put_count(&self) -> usize {
        self.snapshot().put_count
    }

    fn doc(&self, id: &str) -> Value {
        self.snapshot()
            .networks
            .get(id)
            .cloned()
            .expect("network fixture")
    }
}

// ---------------------------------------------------------------------------
// Official-schema fixtures and trusted plan inputs.
// ---------------------------------------------------------------------------

fn gateway_detail(id: &str, with_ipv6: bool) -> Value {
    let mut doc = json!({
        "id": id,
        "name": "Home",
        "management": "GATEWAY",
        "vlanId": 20,
        "enabled": true,
        "default": false,
        "metadata": {"owner": "system"},
        "cellularBackupEnabled": false,
        "internetAccessEnabled": true,
        "isolationEnabled": false,
        "mdnsForwardingEnabled": true,
        "zoneId": "33333333-3333-4333-8333-333333333333",
        "dhcpGuarding": {"trustedDhcpServerIpAddresses": ["192.168.1.1"]},
        "ipv4Configuration": {
            "autoScaleEnabled": true,
            "hostIpAddress": "192.168.1.1",
            "prefixLength": 24,
            "dhcpConfiguration": {
                "mode": "SERVER",
                "ipAddressRange": {"start": "192.168.1.100", "stop": "192.168.1.200"},
                "leaseTimeSeconds": 86400,
                "pingConflictDetectionEnabled": false,
                "domainName": "home.local",
                "ntpServerIpAddresses": ["192.168.1.1"],
                "wpadUrl": "http://proxy.local/wpad.dat"
            }
        }
    });
    if with_ipv6 {
        doc["ipv6Configuration"] = json!({
            "interfaceType": "PREFIX_DELEGATION",
            "prefixDelegationWanInterfaceId": "55555555-5555-4555-8555-555555555555",
            "routerAdvertisement": {"priority": "MEDIUM"},
            "clientAddressAssignment": {"slaacEnabled": true}
        });
    }
    doc
}

fn switch_detail(id: &str) -> Value {
    json!({
        "id": id,
        "name": "Servers",
        "management": "SWITCH",
        "vlanId": 30,
        "enabled": true,
        "default": false,
        "metadata": {"owner": "system"},
        "cellularBackupEnabled": false,
        "deviceId": "switch-1",
        "isolationEnabled": false,
        "dhcpGuarding": {"trustedDhcpServerIpAddresses": ["192.168.30.1"]},
        "ipv4Configuration": {
            "autoScaleEnabled": false,
            "hostIpAddress": "192.168.30.1",
            "prefixLength": 24,
            "dhcpConfiguration": {
                "mode": "SERVER",
                "ipAddressRange": {"start": "192.168.30.100", "stop": "192.168.30.200"},
                "leaseTimeSeconds": 86400,
                "domainName": "servers.local"
            }
        }
    })
}

fn obs(detail: Value) -> NetworkObservation {
    NetworkObservation::from_raw(detail)
}

fn identity(authority: &str, version: Option<&str>) -> ControllerIdentity {
    ControllerIdentity {
        authority: authority.to_owned(),
        site_id: SITE.to_owned(),
        application_version: version.map(str::to_owned),
        api_doc_version: API_DOC_VERSION.to_owned(),
    }
}

fn inputs_with(mock: &MockController, networks: Vec<NetworkObservation>) -> SetupInputs {
    SetupInputs {
        identity: identity(mock.config().authority(), Some(APP_VERSION)),
        networks,
        workers: vec![WorkerEndpoint {
            label: "dns-1".to_owned(),
            ipv4: Some("10.0.0.10".parse().unwrap()),
            ipv6: Some("fd00::10".parse().unwrap()),
        }],
        dependency_evidence: DependencyEvidence {
            vantyr_dns_reachable: true,
            external_port_53_mapped_to_worker: true,
        },
        api_update_supported: true,
        operator_approved_dns_override: false,
        now: now(),
        ttl_secs: 600,
    }
}

fn ready_plan(mock: &MockController, networks: Vec<NetworkObservation>) -> SetupPlan {
    let plan = plan(&inputs_with(mock, networks)).unwrap();
    assert_eq!(plan.disposition, PlanDisposition::Ready);
    assert!(plan_integrity_holds(&plan));
    plan
}

fn assert_no_secret(records: &[Record]) {
    let debug = format!("{records:?}");
    assert!(!debug.contains(KEY), "request records leaked the API key");
}

fn calls(records: &[Record]) -> Vec<(String, String)> {
    records
        .iter()
        .map(|record| (record.method.clone(), record.path.clone()))
        .collect()
}

// ---------------------------------------------------------------------------
// Contract tests.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn apply_reads_info_and_fresh_detail_writes_once_then_verifies() {
    let mock = MockController::spawn(vec![gateway_detail(GATEWAY, true)], APP_VERSION).await;
    let config = mock.config();
    let transport = HttpTransport::new(&config).unwrap();
    let plan = ready_plan(&mock, vec![obs(gateway_detail(GATEWAY, true))]);
    let mut executor = RemoteExecutor::new(&config, &transport);

    let result = timed(executor.apply(&plan, now())).await.unwrap();
    assert_eq!(result.state, RemoteState::AppliedAndVerified);
    assert_eq!(result.reason, "controller_configuration_verified");
    assert_eq!(result.fingerprint, plan.fingerprint);

    let records = mock.records();
    assert_no_secret(&records);
    assert_eq!(
        calls(&records),
        vec![
            ("GET".to_owned(), INFO_PATH.to_owned()),
            ("GET".to_owned(), network_path(GATEWAY)),
            ("PUT".to_owned(), network_path(GATEWAY)),
            ("GET".to_owned(), network_path(GATEWAY)),
            ("GET".to_owned(), INFO_PATH.to_owned()),
        ]
    );
    assert_eq!(mock.put_count(), 1);
    assert_eq!(executor.audit().len(), 1);
    assert_eq!(executor.audit()[0].action, "apply");
    assert_eq!(executor.audit()[0].state, RemoteState::AppliedAndVerified);
    assert_eq!(executor.audit()[0].network_id, GATEWAY);
    assert_eq!(executor.dropped_audit_records(), 0);
    assert_eq!(mock.snapshot().dropped_records, 0);
}

#[tokio::test]
async fn apply_preserves_unrelated_known_fields() {
    let mock = MockController::spawn(vec![gateway_detail(GATEWAY, false)], APP_VERSION).await;
    let config = mock.config();
    let transport = HttpTransport::new(&config).unwrap();
    let plan = ready_plan(&mock, vec![obs(gateway_detail(GATEWAY, false))]);
    let mut executor = RemoteExecutor::new(&config, &transport);

    let result = timed(executor.apply(&plan, now())).await.unwrap();
    assert_eq!(result.state, RemoteState::AppliedAndVerified);

    let records = mock.records();
    assert_no_secret(&records);
    let put = records
        .iter()
        .find(|record| record.method == "PUT")
        .expect("put");
    assert_eq!(
        put.put_fields,
        put.put_body
            .as_ref()
            .map(|body| body.as_object().unwrap().len())
    );
    let body = put.put_body.as_ref().expect("bounded put body captured");
    assert!(body.get("id").is_none());
    assert!(body.get("default").is_none());
    assert!(body.get("metadata").is_none());
    assert_eq!(body["mdnsForwardingEnabled"], json!(true));
    assert_eq!(
        body["zoneId"],
        json!("33333333-3333-4333-8333-333333333333")
    );
    assert_eq!(
        body["dhcpGuarding"]["trustedDhcpServerIpAddresses"],
        json!(["192.168.1.1"])
    );
    assert_eq!(
        body["ipv4Configuration"]["dhcpConfiguration"]["domainName"],
        json!("home.local")
    );
    assert_eq!(
        body["ipv4Configuration"]["dhcpConfiguration"]["wpadUrl"],
        json!("http://proxy.local/wpad.dat")
    );
    assert_eq!(
        body["ipv4Configuration"]["dhcpConfiguration"]["ntpServerIpAddresses"],
        json!(["192.168.1.1"])
    );
    assert_eq!(
        get_field(body, IPV4_DNS_PATH),
        Some(&plan.changes[0].proposed)
    );

    let final_doc = mock.doc(GATEWAY);
    assert_eq!(
        get_field(&final_doc, IPV4_DNS_PATH),
        Some(&plan.changes[0].proposed)
    );
    assert_eq!(final_doc["mdnsForwardingEnabled"], json!(true));
}

#[tokio::test]
async fn switch_managed_network_applies_one_dns_change_without_gateway_fields() {
    let mock = MockController::spawn(vec![switch_detail(SWITCH_NET)], APP_VERSION).await;
    let config = mock.config();
    let transport = HttpTransport::new(&config).unwrap();
    let plan = ready_plan(&mock, vec![obs(switch_detail(SWITCH_NET))]);
    assert_eq!(plan.changes.len(), 1);
    assert_eq!(plan.changes[0].field_path, IPV4_DNS_PATH);
    let mut executor = RemoteExecutor::new(&config, &transport);

    let result = timed(executor.apply(&plan, now())).await.unwrap();
    assert_eq!(result.state, RemoteState::AppliedAndVerified);
    assert_eq!(mock.put_count(), 1);

    let records = mock.records();
    assert_no_secret(&records);
    let put = records
        .iter()
        .find(|record| record.method == "PUT")
        .expect("put");
    let body = put.put_body.as_ref().expect("bounded put body captured");
    assert_eq!(body["management"], json!("SWITCH"));
    assert_eq!(body["deviceId"], json!("switch-1"));
    assert_eq!(
        body["ipv4Configuration"]["dhcpConfiguration"]["domainName"],
        json!("servers.local")
    );
    assert_eq!(
        get_field(body, IPV4_DNS_PATH),
        Some(&plan.changes[0].proposed)
    );
    for gateway_only in [
        "internetAccessEnabled",
        "mdnsForwardingEnabled",
        "zoneId",
        "ipv6Configuration",
    ] {
        assert!(
            body.get(gateway_only).is_none(),
            "gateway field leaked: {gateway_only}"
        );
    }
    assert!(body["ipv4Configuration"]["dhcpConfiguration"]
        .get("pingConflictDetectionEnabled")
        .is_none());
}

#[tokio::test]
async fn second_apply_is_idempotent_without_another_put() {
    let mock = MockController::spawn(vec![gateway_detail(GATEWAY, false)], APP_VERSION).await;
    let config = mock.config();
    let transport = HttpTransport::new(&config).unwrap();
    let plan = ready_plan(&mock, vec![obs(gateway_detail(GATEWAY, false))]);
    let mut executor = RemoteExecutor::new(&config, &transport);

    let first = timed(executor.apply(&plan, now())).await.unwrap();
    assert_eq!(first.state, RemoteState::AppliedAndVerified);
    let after_first = mock.records();
    assert_eq!(after_first.iter().filter(|r| r.method == "PUT").count(), 1);

    let second = timed(executor.apply(&plan, now())).await.unwrap();
    assert_eq!(second.state, RemoteState::AlreadyApplied);
    assert_eq!(second.reason, "current_fields_match");
    assert_eq!(second.fingerprint, plan.fingerprint);
    assert_eq!(mock.put_count(), 1);

    let all_records = mock.records();
    let recent: Vec<&Record> = all_records.iter().skip(after_first.len()).collect();
    assert_eq!(recent.len(), 2, "idempotent apply only re-reads");
    assert!(recent.iter().all(|record| record.method == "GET"));
    assert_eq!(executor.audit().len(), 2);
    assert_eq!(executor.audit()[1].state, RemoteState::AlreadyApplied);
    assert_eq!(executor.audit()[1].action, "apply");
}

#[tokio::test]
async fn stale_target_field_before_apply_is_conflict_without_a_put() {
    let mock = MockController::spawn(vec![gateway_detail(GATEWAY, false)], APP_VERSION).await;
    let plan = ready_plan(&mock, vec![obs(gateway_detail(GATEWAY, false))]);
    mock.edit(|state| {
        set_field(
            state.networks.get_mut(GATEWAY).unwrap(),
            IPV4_DNS_PATH,
            json!(["10.9.9.9"]),
        )
        .unwrap();
    });
    let config = mock.config();
    let transport = HttpTransport::new(&config).unwrap();
    let mut executor = RemoteExecutor::new(&config, &transport);

    let error = timed(executor.apply(&plan, now())).await.unwrap_err();
    assert_eq!(error, Error::Conflict(IPV4_DNS_PATH.to_owned()));
    assert_eq!(mock.put_count(), 0);
    assert_no_secret(&mock.records());
    assert!(executor.audit().is_empty());
}

#[tokio::test]
async fn expired_plan_is_rejected_before_any_request() {
    let mock = MockController::spawn(vec![gateway_detail(GATEWAY, false)], APP_VERSION).await;
    let config = mock.config();
    let transport = HttpTransport::new(&config).unwrap();
    let plan = ready_plan(&mock, vec![obs(gateway_detail(GATEWAY, false))]);
    let mut executor = RemoteExecutor::new(&config, &transport);

    let error = timed(executor.apply(&plan, plan.expires_at))
        .await
        .unwrap_err();
    assert_eq!(error, Error::PlanExpired);
    assert!(mock.records().is_empty());
    assert_eq!(mock.put_count(), 0);
    assert!(executor.audit().is_empty());
}

#[tokio::test]
async fn foreign_and_unverified_identity_plans_are_rejected_before_any_request() {
    let mock = MockController::spawn(vec![gateway_detail(GATEWAY, false)], APP_VERSION).await;
    let config = mock.config();
    let transport = HttpTransport::new(&config).unwrap();
    let mut executor = RemoteExecutor::new(&config, &transport);

    let mut authority_inputs = inputs_with(&mock, vec![obs(gateway_detail(GATEWAY, false))]);
    authority_inputs.identity.authority = "attacker.example".to_owned();
    let authority_plan = plan(&authority_inputs).unwrap();
    assert_eq!(
        timed(executor.apply(&authority_plan, now()))
            .await
            .unwrap_err(),
        Error::InvalidPlan("controller identity is not verified".into())
    );

    let mut site_inputs = inputs_with(&mock, vec![obs(gateway_detail(GATEWAY, false))]);
    site_inputs.identity.site_id = FOREIGN_SITE.to_owned();
    let site_plan = plan(&site_inputs).unwrap();
    assert_eq!(
        timed(executor.apply(&site_plan, now())).await.unwrap_err(),
        Error::SiteNotAllowed(FOREIGN_SITE.to_owned())
    );

    let mut doc_version_inputs = inputs_with(&mock, vec![obs(gateway_detail(GATEWAY, false))]);
    doc_version_inputs.identity.api_doc_version = "9.9.9".to_owned();
    let doc_version_plan = plan(&doc_version_inputs).unwrap();
    assert_eq!(
        timed(executor.apply(&doc_version_plan, now()))
            .await
            .unwrap_err(),
        Error::InvalidPlan("controller identity is not verified".into())
    );

    let mut version_inputs = inputs_with(&mock, vec![obs(gateway_detail(GATEWAY, false))]);
    version_inputs.identity.application_version = None;
    let version_plan = plan(&version_inputs).unwrap();
    assert_eq!(
        timed(executor.apply(&version_plan, now()))
            .await
            .unwrap_err(),
        Error::InvalidPlan("controller identity is not verified".into())
    );

    assert!(mock.records().is_empty());
    assert_eq!(mock.put_count(), 0);
    assert!(executor.audit().is_empty());
}

#[tokio::test]
async fn multi_network_plan_is_rejected_before_any_request() {
    let second_gateway = "66666666-6666-4666-8666-666666666666";
    let mock = MockController::spawn(
        vec![
            gateway_detail(GATEWAY, false),
            gateway_detail(second_gateway, false),
        ],
        APP_VERSION,
    )
    .await;
    let config = mock.config();
    let transport = HttpTransport::new(&config).unwrap();
    let plan = ready_plan(
        &mock,
        vec![
            obs(gateway_detail(GATEWAY, false)),
            obs(gateway_detail(second_gateway, false)),
        ],
    );
    assert_eq!(plan.selected_network_ids.len(), 2);
    let mut executor = RemoteExecutor::new(&config, &transport);

    assert!(matches!(
        timed(executor.apply(&plan, now())).await.unwrap_err(),
        Error::InvalidPlan(_)
    ));
    assert!(mock.records().is_empty());
    assert_eq!(mock.put_count(), 0);
}

#[tokio::test]
async fn tampered_plans_fail_integrity_before_any_request() {
    let mock = MockController::spawn(vec![gateway_detail(GATEWAY, false)], APP_VERSION).await;
    let config = mock.config();
    let transport = HttpTransport::new(&config).unwrap();
    let trusted = ready_plan(&mock, vec![obs(gateway_detail(GATEWAY, false))]);
    let mut executor = RemoteExecutor::new(&config, &transport);

    // Mutating a plan is detected by its genuine fingerprint. We do NOT
    // recompute the fingerprint: doing so would manufacture a "valid" plan and
    // falsely claim the executor authorizes field content. An unsupported field
    // path can only reach the executor this way, so its rejection here is an
    // integrity rejection (StalePlan), which is the honest contract.
    let mut unknown_field = trusted.clone();
    unknown_field.changes[0].field_path = "management".to_owned();
    assert!(!plan_integrity_holds(&unknown_field));
    assert_eq!(
        timed(executor.apply(&unknown_field, now()))
            .await
            .unwrap_err(),
        Error::StalePlan
    );

    let mut changed_value = trusted.clone();
    changed_value.changes[0].proposed = json!(["10.9.9.9"]);
    assert_eq!(
        timed(executor.apply(&changed_value, now()))
            .await
            .unwrap_err(),
        Error::StalePlan
    );

    let mut changed_network = trusted;
    changed_network.selected_network_ids[0] = FOREIGN_SITE.to_owned();
    assert_eq!(
        timed(executor.apply(&changed_network, now()))
            .await
            .unwrap_err(),
        Error::StalePlan
    );

    assert!(mock.records().is_empty());
    assert_eq!(mock.put_count(), 0);
    assert!(executor.audit().is_empty());
}

#[tokio::test]
async fn post_write_external_edit_yields_uncertain_without_rollback() {
    let mock = MockController::spawn(vec![gateway_detail(GATEWAY, false)], APP_VERSION).await;
    mock.edit(|state| {
        state.hook = Hook::AfterPut(vec![Mutation::Set {
            path: IPV4_DNS_PATH.to_owned(),
            value: json!(["10.9.9.9"]),
        }]);
    });
    let config = mock.config();
    let transport = HttpTransport::new(&config).unwrap();
    let plan = ready_plan(&mock, vec![obs(gateway_detail(GATEWAY, false))]);
    let mut executor = RemoteExecutor::new(&config, &transport);

    let result = timed(executor.apply(&plan, now())).await.unwrap();
    assert_eq!(result.state, RemoteState::Uncertain);
    assert_eq!(result.reason, "verification_mismatch");
    assert_eq!(result.fingerprint, plan.fingerprint);
    assert_eq!(mock.put_count(), 1, "no retry and no compensating write");
    assert_eq!(executor.audit().len(), 1);
    assert_eq!(executor.audit()[0].state, RemoteState::Uncertain);
    assert_eq!(executor.audit()[0].action, "apply");
    assert_eq!(
        get_field(&mock.doc(GATEWAY), IPV4_DNS_PATH),
        Some(&json!(["10.9.9.9"]))
    );
}

#[tokio::test]
async fn write_timeout_is_uncertain_and_never_retried_or_rolled_back() {
    let mock = MockController::spawn(vec![gateway_detail(GATEWAY, false)], APP_VERSION).await;
    mock.edit(|state| state.put_delay = Duration::from_millis(500));
    let config = mock
        .config()
        .with_limits(Duration::from_millis(120), 1 << 20, 100, 100)
        .unwrap();
    let transport = HttpTransport::new(&config).unwrap();
    let plan = ready_plan(&mock, vec![obs(gateway_detail(GATEWAY, false))]);
    let mut executor = RemoteExecutor::new(&config, &transport);

    let result = timed(executor.apply(&plan, now())).await.unwrap();
    assert_eq!(result.state, RemoteState::Uncertain);
    assert_eq!(result.reason, "write_not_acknowledged");
    assert_eq!(mock.put_count(), 1, "a timed-out write is never replayed");
    assert_eq!(executor.audit().len(), 1);
    assert_eq!(executor.audit()[0].state, RemoteState::Uncertain);
    assert_eq!(executor.audit()[0].action, "apply");
}

#[tokio::test]
async fn unacknowledged_write_statuses_are_uncertain_and_not_rolled_back() {
    for (status, ack) in [
        (500u16, None),
        (200, Some("wrong-network-id".to_owned())),
        (201, None),
    ] {
        let mock = MockController::spawn(vec![gateway_detail(GATEWAY, false)], APP_VERSION).await;
        mock.edit(|state| {
            state.put_status = Some(status);
            state.put_ack = ack.clone();
        });
        let config = mock.config();
        let transport = HttpTransport::new(&config).unwrap();
        let plan = ready_plan(&mock, vec![obs(gateway_detail(GATEWAY, false))]);
        let mut executor = RemoteExecutor::new(&config, &transport);

        let result = timed(executor.apply(&plan, now())).await.unwrap();
        assert_eq!(result.state, RemoteState::Uncertain, "status {status}");
        assert_eq!(result.reason, "write_not_acknowledged", "status {status}");
        assert_eq!(mock.put_count(), 1, "status {status}");
        assert_eq!(executor.audit().len(), 1, "status {status}");
        assert_eq!(executor.audit()[0].state, RemoteState::Uncertain);
    }
}

#[tokio::test]
async fn rollback_preserves_later_unrelated_setting_and_refuses_owned_field_drift() {
    let mock = MockController::spawn(vec![gateway_detail(GATEWAY, false)], APP_VERSION).await;
    let config = mock.config();
    let transport = HttpTransport::new(&config).unwrap();
    let plan = ready_plan(&mock, vec![obs(gateway_detail(GATEWAY, false))]);
    let mut executor = RemoteExecutor::new(&config, &transport);

    let applied = timed(executor.apply(&plan, now())).await.unwrap();
    assert_eq!(applied.state, RemoteState::AppliedAndVerified);

    mock.edit(|state| {
        set_field(
            state.networks.get_mut(GATEWAY).unwrap(),
            "ipv4Configuration.dhcpConfiguration.domainName",
            json!("changed.example"),
        )
        .unwrap();
    });
    let restored = timed(executor.rollback(&plan, now())).await.unwrap();
    assert_eq!(restored.state, RemoteState::RestoredAndVerified);
    assert_eq!(restored.reason, "controller_configuration_verified");
    let doc = mock.doc(GATEWAY);
    assert_eq!(get_field(&doc, IPV4_DNS_PATH), None);
    assert_eq!(
        doc["ipv4Configuration"]["dhcpConfiguration"]["domainName"],
        json!("changed.example")
    );
    assert_eq!(doc["mdnsForwardingEnabled"], json!(true));
    assert_eq!(mock.put_count(), 2);

    let already = timed(executor.rollback(&plan, now())).await.unwrap();
    assert_eq!(already.state, RemoteState::AlreadyRestored);
    assert_eq!(already.reason, "current_fields_match");
    assert_eq!(mock.put_count(), 2);

    let reapplied = timed(executor.apply(&plan, now())).await.unwrap();
    assert_eq!(reapplied.state, RemoteState::AppliedAndVerified);
    mock.edit(|state| {
        set_field(
            state.networks.get_mut(GATEWAY).unwrap(),
            IPV4_DNS_PATH,
            json!(["10.9.9.9"]),
        )
        .unwrap();
    });
    let error = timed(executor.rollback(&plan, now())).await.unwrap_err();
    assert_eq!(error, Error::Conflict(IPV4_DNS_PATH.to_owned()));
    assert_eq!(
        mock.put_count(),
        3,
        "a drifted owned field is never overwritten"
    );
    assert_eq!(
        get_field(&mock.doc(GATEWAY), IPV4_DNS_PATH),
        Some(&json!(["10.9.9.9"]))
    );
}

#[tokio::test]
async fn unavailable_verification_yields_uncertain() {
    let mock = MockController::spawn(vec![gateway_detail(GATEWAY, false)], APP_VERSION).await;
    mock.edit(|state| state.hook = Hook::FailVerifyRead);
    let config = mock.config();
    let transport = HttpTransport::new(&config).unwrap();
    let plan = ready_plan(&mock, vec![obs(gateway_detail(GATEWAY, false))]);
    let mut executor = RemoteExecutor::new(&config, &transport);

    let result = timed(executor.apply(&plan, now())).await.unwrap();
    assert_eq!(result.state, RemoteState::Uncertain);
    assert_eq!(result.reason, "verification_unavailable");
    assert_eq!(mock.put_count(), 1);
    assert_eq!(executor.audit().len(), 1);
    assert_eq!(executor.audit()[0].state, RemoteState::Uncertain);
}

#[tokio::test]
async fn verification_shape_change_yields_uncertain() {
    let mock = MockController::spawn(vec![gateway_detail(GATEWAY, false)], APP_VERSION).await;
    mock.edit(|state| {
        state.hook = Hook::AfterPut(vec![Mutation::Replace {
            value: json!({
                "id": GATEWAY,
                "name": "Home",
                "management": "ROUTER",
                "vlanId": 20,
                "enabled": true
            }),
        }]);
    });
    let config = mock.config();
    let transport = HttpTransport::new(&config).unwrap();
    let plan = ready_plan(&mock, vec![obs(gateway_detail(GATEWAY, false))]);
    let mut executor = RemoteExecutor::new(&config, &transport);

    let result = timed(executor.apply(&plan, now())).await.unwrap();
    assert_eq!(result.state, RemoteState::Uncertain);
    assert_eq!(result.reason, "verification_shape_changed");
    assert_eq!(mock.put_count(), 1);
    assert_eq!(executor.audit().len(), 1);
}

#[tokio::test]
async fn application_version_drift_before_write_fails() {
    let mock = MockController::spawn(vec![gateway_detail(GATEWAY, false)], "9.2.0").await;
    let config = mock.config();
    let transport = HttpTransport::new(&config).unwrap();
    let plan = ready_plan(&mock, vec![obs(gateway_detail(GATEWAY, false))]);
    let mut executor = RemoteExecutor::new(&config, &transport);

    let error = timed(executor.apply(&plan, now())).await.unwrap_err();
    assert_eq!(error, Error::StalePlan);
    assert_eq!(
        calls(&mock.records()),
        vec![("GET".to_owned(), INFO_PATH.to_owned())]
    );
    assert_eq!(mock.put_count(), 0);
}

#[tokio::test]
async fn application_version_drift_after_write_yields_uncertain() {
    let mock = MockController::spawn(vec![gateway_detail(GATEWAY, false)], APP_VERSION).await;
    mock.edit(|state| state.hook = Hook::AfterPutVersion("9.2.0".to_owned()));
    let config = mock.config();
    let transport = HttpTransport::new(&config).unwrap();
    let plan = ready_plan(&mock, vec![obs(gateway_detail(GATEWAY, false))]);
    let mut executor = RemoteExecutor::new(&config, &transport);

    let result = timed(executor.apply(&plan, now())).await.unwrap();
    assert_eq!(result.state, RemoteState::Uncertain);
    assert_eq!(result.reason, "verification_identity_changed");
    assert_eq!(mock.put_count(), 1);
    assert_eq!(executor.audit().len(), 1);
}

#[tokio::test]
async fn invalid_current_shapes_are_rejected_without_a_put() {
    let cases: Vec<(Value, Value, &str)> = vec![
        (
            gateway_detail(GATEWAY, false),
            {
                let mut doc = gateway_detail(GATEWAY, false);
                doc["management"] = json!("ROUTER");
                doc
            },
            GATEWAY,
        ),
        (
            switch_detail(SWITCH_NET),
            {
                let mut doc = switch_detail(SWITCH_NET);
                doc["mdnsForwardingEnabled"] = json!(true);
                doc
            },
            SWITCH_NET,
        ),
        (
            gateway_detail(GATEWAY, false),
            {
                let mut doc = gateway_detail(GATEWAY, false);
                doc["ipv4Configuration"]["dhcpConfiguration"]["mode"] = json!("CLIENT");
                doc
            },
            GATEWAY,
        ),
    ];

    for (valid, malformed, network) in cases {
        let mock = MockController::spawn(vec![malformed], APP_VERSION).await;
        let config = mock.config();
        let transport = HttpTransport::new(&config).unwrap();
        let plan = ready_plan(&mock, vec![obs(valid)]);
        let mut executor = RemoteExecutor::new(&config, &transport);

        assert_eq!(
            timed(executor.apply(&plan, now())).await.unwrap_err(),
            Error::Unsupported("network update")
        );
        assert_eq!(mock.put_count(), 0);
        assert!(executor.audit().is_empty());
        assert_eq!(
            calls(&mock.records()),
            vec![
                ("GET".to_owned(), INFO_PATH.to_owned()),
                ("GET".to_owned(), network_path(network)),
            ]
        );
    }
}

#[tokio::test]
async fn tls_verification_is_not_bypassed() {
    let mock = MockController::spawn(vec![gateway_detail(GATEWAY, false)], APP_VERSION).await;
    let config = mock.untrusted_config();
    let transport = HttpTransport::new(&config).unwrap();
    let plan = ready_plan(&mock, vec![obs(gateway_detail(GATEWAY, false))]);
    let mut executor = RemoteExecutor::new(&config, &transport);

    assert!(!format!("{config:?}").contains(KEY));
    assert!(!format!("{transport:?}").contains(KEY));
    let error = timed(executor.apply(&plan, now())).await.unwrap_err();
    assert_eq!(error, Error::Transport("info"));
    assert!(mock.records().is_empty(), "no request reached the mock");
    assert_eq!(mock.put_count(), 0);
    assert!(executor.audit().is_empty());
}

#[tokio::test]
async fn verify_is_read_only_and_recovery_survives_plan_expiry() {
    let mock = MockController::spawn(vec![gateway_detail(GATEWAY, true)], APP_VERSION).await;
    let config = mock.config();
    let transport = HttpTransport::new(&config).unwrap();
    let plan = ready_plan(&mock, vec![obs(gateway_detail(GATEWAY, true))]);
    let mut executor = RemoteExecutor::new(&config, &transport);
    let expired = plan.expires_at + chrono::Duration::seconds(1);
    let result = timed(executor.verify(&plan, expired)).await.unwrap();
    assert_eq!(result.state, RemoteState::AlreadyRestored);
    assert_eq!(mock.put_count(), 0);
    assert_eq!(executor.audit()[0].action, "verify");
    assert_eq!(
        calls(&mock.records()),
        vec![
            ("GET".into(), INFO_PATH.into()),
            ("GET".into(), network_path(GATEWAY)),
            ("GET".into(), INFO_PATH.into()),
        ]
    );
}

#[tokio::test]
async fn verify_reports_current_proposed_fields_without_writing_again() {
    let mock = MockController::spawn(vec![gateway_detail(GATEWAY, true)], APP_VERSION).await;
    let config = mock.config();
    let transport = HttpTransport::new(&config).unwrap();
    let plan = ready_plan(&mock, vec![obs(gateway_detail(GATEWAY, true))]);
    let mut executor = RemoteExecutor::new(&config, &transport);
    timed(executor.apply(&plan, now())).await.unwrap();
    let before = mock.put_count();
    let result = timed(executor.verify(&plan, now())).await.unwrap();
    assert_eq!(result.state, RemoteState::AlreadyApplied);
    assert_eq!(mock.put_count(), before);
    assert_eq!(executor.audit().back().unwrap().action, "verify");
}

#[tokio::test]
async fn verify_drift_is_uncertain_and_never_compensates() {
    let mock = MockController::spawn(vec![gateway_detail(GATEWAY, true)], APP_VERSION).await;
    let config = mock.config();
    let transport = HttpTransport::new(&config).unwrap();
    let plan = ready_plan(&mock, vec![obs(gateway_detail(GATEWAY, true))]);
    mock.edit(|state| {
        let network = state.networks.get_mut(GATEWAY).unwrap();
        vantyr_network_unifi::model::set_field(
            network,
            vantyr_network_unifi::model::IPV4_DNS_PATH,
            json!(["10.0.0.99"]),
        )
        .unwrap();
    });
    let mut executor = RemoteExecutor::new(&config, &transport);
    let result = timed(executor.verify(&plan, now())).await.unwrap();
    assert_eq!(result.state, RemoteState::Uncertain);
    assert_eq!(result.reason, "verification_owned_fields_changed");
    assert_eq!(mock.put_count(), 0);
    assert!(mock.records().iter().all(|record| record.method == "GET"));
}

#[tokio::test]
async fn discovery_only_lists_sites_but_scoped_reads_and_writes_have_zero_io() {
    let mock = MockController::spawn(vec![gateway_detail(GATEWAY, true)], APP_VERSION).await;
    let config = ControllerConfig::for_discovery(&mock.base, ApiKey::new(KEY), true)
        .unwrap()
        .with_trusted_ca_pem(mock.ca_pem.clone());
    let transport = HttpTransport::new(&config).unwrap();
    let discovery = Discovery::new(&config, &transport);
    assert_eq!(
        timed(discovery.info()).await.unwrap().application_version,
        APP_VERSION
    );
    let sites = timed(discovery.list_sites()).await.unwrap();
    assert_eq!(sites.len(), 1);
    assert_eq!(sites[0].id, SITE);
    let before = mock.records().len();
    assert!(matches!(
        timed(discovery.list_networks(SITE)).await,
        Err(Error::SiteNotAllowed(_))
    ));
    assert!(matches!(
        timed(discovery.list_clients(SITE)).await,
        Err(Error::SiteNotAllowed(_))
    ));
    assert!(matches!(
        timed(transport.get(Endpoint::Network {
            site: SITE,
            network: GATEWAY
        }))
        .await,
        Err(Error::SiteNotAllowed(_))
    ));
    let update = NetworkUpdate::from_observation(&gateway_detail(GATEWAY, true)).unwrap();
    assert!(matches!(
        timed(transport.put_network(SITE, GATEWAY, &update)).await,
        Err(Error::SiteNotAllowed(_))
    ));
    assert_eq!(
        mock.records().len(),
        before,
        "denied scoped requests must never reach controller"
    );
    assert_eq!(mock.put_count(), 0);
    assert!(
        ControllerConfig::from_base_url_allow_hostname(&mock.base, ApiKey::new(KEY), vec![])
            .is_err(),
        "ordinary constructors remain strict"
    );
}

fn combined_plan(mock: &MockController) -> SetupPlan {
    use vantyr_network_unifi::proxy_discovery::{
        ProxyEndpoint, ProxySetupInputs, WpadReplacementApproval,
    };
    let inputs = inputs_with(mock, vec![obs(gateway_detail(GATEWAY, true))]);
    let proxy = ProxySetupInputs {
        selected_network_id: GATEWAY.into(),
        pac_url: "http://10.0.0.20/wpad.dat".into(),
        proxy_endpoints: vec![ProxyEndpoint::new("fixture", "10.0.0.20", 3128)],
        approved_wpad_replacement: Some(WpadReplacementApproval::new(
            GATEWAY,
            "http://proxy.local/wpad.dat",
        )),
        proxy_readiness_evidence: Some(
            "explicit local fixture declaration; not traffic coverage".into(),
        ),
        trust_enrollment_evidence: Some(
            "explicit local fixture declaration; not installed trust".into(),
        ),
        client_auth_readiness_evidence: Some(
            "explicit local fixture declaration; not client coverage".into(),
        ),
    };
    let plan = vantyr_network_unifi::planner::plan_with_proxy(&inputs, &proxy).unwrap();
    assert_eq!(plan.disposition, PlanDisposition::Ready);
    assert!(plan.changes.iter().any(|c| c.field_path == IPV4_DNS_PATH));
    assert!(plan
        .changes
        .iter()
        .any(|c| c.field_path == vantyr_network_unifi::proxy_discovery::WPAD_PATH));
    assert!(plan_integrity_holds(&plan));
    plan
}

#[tokio::test]
async fn combined_dns_and_wpad_apply_and_rollback_use_one_put_each() {
    let original = gateway_detail(GATEWAY, true);
    let mock = MockController::spawn(vec![original.clone()], APP_VERSION).await;
    let config = mock.config();
    let transport = HttpTransport::new(&config).unwrap();
    let plan = combined_plan(&mock);
    let mut executor = RemoteExecutor::new(&config, &transport);
    assert_eq!(
        timed(executor.apply(&plan, now())).await.unwrap().state,
        RemoteState::AppliedAndVerified
    );
    assert_eq!(mock.put_count(), 1);
    let applied = mock.snapshot().networks[GATEWAY].clone();
    for change in &plan.changes {
        assert_eq!(
            get_field(&applied, &change.field_path),
            Some(&change.proposed)
        );
    }
    assert_eq!(
        timed(executor.rollback(&plan, now())).await.unwrap().state,
        RemoteState::RestoredAndVerified
    );
    assert_eq!(mock.put_count(), 2);
    let restored = mock.snapshot().networks[GATEWAY].clone();
    for change in &plan.changes {
        assert_eq!(
            get_field(&restored, &change.field_path),
            get_field(&original, &change.field_path)
        );
    }
    assert_eq!(restored["name"], original["name"]);
    assert_eq!(restored["zoneId"], original["zoneId"]);
}

#[tokio::test]
async fn combined_partial_owned_state_reconciles_but_foreign_wpad_edit_conflicts() {
    let original = gateway_detail(GATEWAY, true);
    let mock = MockController::spawn(vec![original.clone()], APP_VERSION).await;
    let config = mock.config();
    let transport = HttpTransport::new(&config).unwrap();
    let plan = combined_plan(&mock);
    let first = &plan.changes[0];
    mock.edit(|state| {
        set_field(
            state.networks.get_mut(GATEWAY).unwrap(),
            &first.field_path,
            first.proposed.clone(),
        )
        .unwrap()
    });
    let mut executor = RemoteExecutor::new(&config, &transport);
    assert_eq!(
        timed(executor.apply(&plan, now())).await.unwrap().state,
        RemoteState::AppliedAndVerified
    );
    // An independently restored owned field is an allowed partial recovery state.
    mock.edit(|state| match &first.before {
        BeforeValue::Absent => {
            remove_field(state.networks.get_mut(GATEWAY).unwrap(), &first.field_path).unwrap()
        }
        BeforeValue::Present(value) => set_field(
            state.networks.get_mut(GATEWAY).unwrap(),
            &first.field_path,
            value.clone(),
        )
        .unwrap(),
    });
    assert_eq!(
        timed(executor.rollback(&plan, now())).await.unwrap().state,
        RemoteState::RestoredAndVerified
    );
    let before = mock.put_count();
    mock.edit(|state| {
        set_field(
            state.networks.get_mut(GATEWAY).unwrap(),
            vantyr_network_unifi::proxy_discovery::WPAD_PATH,
            json!("http://10.0.0.99/changed.dat"),
        )
        .unwrap()
    });
    assert!(matches!(
        timed(executor.apply(&plan, now())).await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(
        mock.put_count(),
        before,
        "foreign edit must not be overwritten"
    );
}

#[tokio::test]
async fn expired_combined_plan_can_verify_but_cannot_regain_apply_permission() {
    let mock = MockController::spawn(vec![gateway_detail(GATEWAY, true)], APP_VERSION).await;
    let config = mock.config();
    let transport = HttpTransport::new(&config).unwrap();
    let plan = combined_plan(&mock);
    let mut executor = RemoteExecutor::new(&config, &transport);
    let expired = plan.expires_at + chrono::Duration::seconds(1);
    assert_eq!(
        timed(executor.verify(&plan, expired)).await.unwrap().state,
        RemoteState::AlreadyRestored
    );
    let before = mock.records().len();
    assert!(matches!(
        timed(executor.apply(&plan, expired)).await,
        Err(Error::PlanExpired)
    ));
    assert_eq!(mock.records().len(), before);
    assert_eq!(mock.put_count(), 0);
}

#[tokio::test]
async fn current_site_scope_revocation_denies_expired_verification_without_io() {
    let mock = MockController::spawn(vec![gateway_detail(GATEWAY, true)], APP_VERSION).await;
    let plan = combined_plan(&mock);
    let config = ControllerConfig::for_discovery(&mock.base, ApiKey::new(KEY), true)
        .unwrap()
        .with_trusted_ca_pem(mock.ca_pem.clone());
    let transport = HttpTransport::new(&config).unwrap();
    let mut executor = RemoteExecutor::new(&config, &transport);
    assert!(matches!(
        timed(executor.verify(&plan, plan.expires_at + chrono::Duration::seconds(1))).await,
        Err(Error::SiteNotAllowed(_))
    ));
    assert_eq!(mock.records().len(), 0);
    assert_eq!(mock.put_count(), 0);
}

#[tokio::test]
async fn combined_partial_write_is_uncertain_before_guarded_recovery() {
    let mock = MockController::spawn(vec![gateway_detail(GATEWAY, true)], APP_VERSION).await;
    let config = mock.config();
    let transport = HttpTransport::new(&config).unwrap();
    let plan = combined_plan(&mock);
    assert!(plan
        .changes
        .iter()
        .any(|change| change.field_path == IPV4_DNS_PATH && change.before == BeforeValue::Absent));
    mock.edit(|state| {
        state.hook = Hook::AfterPut(vec![Mutation::Remove {
            path: IPV4_DNS_PATH.into(),
        }])
    });
    let mut executor = RemoteExecutor::new(&config, &transport);
    let result = timed(executor.apply(&plan, now())).await.unwrap();
    assert_eq!(result.state, RemoteState::Uncertain);
    assert_eq!(result.reason, "verification_mismatch");
    assert_eq!(mock.put_count(), 1, "no automatic compensation is allowed");
    let result = timed(executor.rollback(&plan, now())).await.unwrap();
    assert_eq!(result.state, RemoteState::RestoredAndVerified);
    assert_eq!(
        mock.put_count(),
        2,
        "explicit guarded recovery issues one PUT"
    );
}
