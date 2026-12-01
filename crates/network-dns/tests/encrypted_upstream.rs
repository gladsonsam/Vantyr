//! Verified encrypted UPSTREAM DoT/DoH/DoQ against real local TLS/QUIC servers
//! with a generated CA. All worker transport/security paths are production
//! code; only the mock resolvers, config/state paths and generated material are
//! local fixtures. The DoQ cases reuse the accepted production DoQ listener as
//! the mock upstream. The worker under test creates no encrypted listener and
//! uses no plaintext fallback, system resolver or live provider.

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use hickory_server::net::runtime::TokioRuntimeProvider;
use hickory_server::proto::op::{MessageType, OpCode, Query};
use hickory_server::proto::rr::rdata::A as AData;
use hickory_server::proto::rr::{Name, RData, Record, RecordSet, RecordType, RrKey};
use hickory_server::server::Server;
use hickory_server::zone_handler::{AxfrPolicy, Catalog, ZoneType};
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, KeyUsagePurpose};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::ServerConfig;
use serde_json::json;
use support::{assert_code, assert_flags, tcp_query, udp_query, HOUSEHOLD};
use vantyr_network_dns::{Config, DnsServer, DurableOptions, SyncCapability, MAX_CA_PEM_BYTES};

const WORKER: &str = "dns-encrypted-worker";
// Socket queries use the wall clock; one per-process publication instant
// keeps fixture policies fresh without changing production expiry rules.
fn policy_stamp() -> &'static str {
    static STAMP: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    STAMP
        .get_or_init(|| Utc::now().to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true))
        .as_str()
}
const ANSWER: &str = "192.0.2.77";
/// Upper bound for the production DoQ release gate used by the mock upstreams.
const RELEASE_TIMEOUT: Duration = Duration::from_secs(5);
static COUNTER: AtomicU64 = AtomicU64::new(0);

struct Cert {
    ca_pem: String,
    cert_der: Vec<u8>,
    key_der: Vec<u8>,
    /// PEM forms for the production listener's protected material custody.
    cert_pem: String,
    key_pem: String,
}

fn cert_for(names: &[&str]) -> Cert {
    let mut ca_params = CertificateParams::new(vec!["local test ca".to_owned()]).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let ca_key = KeyPair::generate().unwrap();
    let ca_cert = ca_params.self_signed(&ca_key).unwrap();

    let dns_names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
    let leaf_params = CertificateParams::new(dns_names).unwrap();
    let leaf_key = KeyPair::generate().unwrap();
    let issuer = Issuer::from_params(&ca_params, &ca_key);
    let leaf = leaf_params.signed_by(&leaf_key, &issuer).unwrap();
    Cert {
        ca_pem: ca_cert.pem(),
        cert_der: leaf.der().as_ref().to_vec(),
        key_der: leaf_key.serialize_der(),
        cert_pem: leaf.pem(),
        key_pem: leaf_key.serialize_pem(),
    }
}

struct Guard(tokio::task::JoinHandle<()>);
impl Drop for Guard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn tls_config(cert: &Cert, alpn: &[&str]) -> Arc<ServerConfig> {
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
    config.alpn_protocols = alpn.iter().map(|value| value.as_bytes().to_vec()).collect();
    Arc::new(config)
}

async fn mock_catalog() -> Catalog {
    let origin = Name::from_str("secure.example.").unwrap();
    let name = Name::from_str("app.secure.example.").unwrap();
    let mut map = BTreeMap::new();
    let soa = Record::from_rdata(
        origin.clone(),
        3600,
        RData::SOA(hickory_server::proto::rr::rdata::SOA::new(
            origin.clone(),
            Name::from_str("hostmaster.invalid.").unwrap(),
            1,
            3600,
            600,
            86400,
            60,
        )),
    );
    map.insert(
        RrKey::new(origin.clone().into(), RecordType::SOA),
        soa.into(),
    );
    let key = RrKey::new(name.clone().into(), RecordType::A);
    let mut set = RecordSet::with_ttl(name.clone(), RecordType::A, 60);
    set.insert(
        Record::from_rdata(
            name,
            60,
            RData::A(AData::from(ANSWER.parse::<Ipv4Addr>().unwrap())),
        ),
        0,
    );
    map.insert(key, set);
    let handler =
        hickory_server::store::in_memory::InMemoryZoneHandler::<TokioRuntimeProvider>::new(
            origin.clone(),
            map,
            ZoneType::Primary,
            AxfrPolicy::Deny,
        )
        .unwrap();
    let mut catalog = Catalog::new();
    catalog.upsert(origin.into(), vec![Arc::new(handler)]);
    catalog
}

async fn spawn_dot(names: &[&str], alpn: &[&str]) -> (u16, String, Guard) {
    let cert = cert_for(names);
    let ca_pem = cert.ca_pem.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut server = Server::new(mock_catalog().await);
    server
        .register_tls_listener_with_tls_config(
            listener,
            Duration::from_secs(5),
            tls_config(&cert, alpn),
        )
        .unwrap();
    let handle = tokio::spawn(async move {
        let _ = server.block_until_done().await;
    });
    (port, ca_pem, Guard(handle))
}

async fn spawn_doh(names: &[&str], endpoint: &str) -> (u16, String, Guard) {
    let cert = cert_for(names);
    let ca_pem = cert.ca_pem.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut server = Server::new(mock_catalog().await);
    server
        .register_https_listener_with_tls_config(
            listener,
            Duration::from_secs(5),
            tls_config(&cert, &["h2"]),
            None,
            endpoint.to_owned(),
        )
        .unwrap();
    let handle = tokio::spawn(async move {
        let _ = server.block_until_done().await;
    });
    (port, ca_pem, Guard(handle))
}

struct Fixture {
    dir: PathBuf,
    config: PathBuf,
    state: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn fixture(name: &str) -> Fixture {
    let serial = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "vantyr-encrypted-{}-{name}-{serial}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    Fixture {
        config: dir.join("dns.json"),
        state: dir.join("state.json"),
        dir,
    }
}

fn config(port: u16, revision: u64, spec: serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "household_id": HOUSEHOLD,
        "policy_published_at": policy_stamp(),
        "policy_revision": revision,
        "bind": { "address": "127.0.0.1", "port": port },
        "deny": { "mode": "nxdomain" },
        "local_zones": {},
        "profiles": {
            "adult": [{ "effect": "allow", "match": { "type": "suffix", "value": "example" }, "reason": "adult" }],
            "restricted": [{ "effect": "deny", "match": { "type": "suffix", "value": "example" }, "reason": "restricted" }]
        },
        "default_device_profile": "restricted",
        "devices": [{
            "id": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
            "default_profile": "adult",
            "source_ips": ["127.0.0.2"]
        }],
        "encrypted_upstreams": [spec]
    }))
    .unwrap()
}

fn dot_spec(port: u16, name: &str, ca: Option<&str>) -> serde_json::Value {
    let mut value = json!({
        "scheme": "dot",
        "bootstrap": "127.0.0.1",
        "port": port,
        "server_name": name
    });
    if let Some(ca) = ca {
        value["ca_pem"] = json!(ca);
    }
    value
}

fn doh_spec(port: u16, name: &str, path: &str, ca: Option<&str>) -> serde_json::Value {
    let mut value = json!({
        "scheme": "doh",
        "bootstrap": "127.0.0.1",
        "port": port,
        "server_name": name,
        "path": path
    });
    if let Some(ca) = ca {
        value["ca_pem"] = json!(ca);
    }
    value
}

fn doq_spec(port: u16, name: &str, ca: Option<&str>) -> serde_json::Value {
    let mut value = json!({
        "scheme": "doq",
        "bootstrap": "127.0.0.1",
        "port": port,
        "server_name": name
    });
    if let Some(ca) = ca {
        value["ca_pem"] = json!(ca);
    }
    value
}

/// Two reserved loopback ports so the mock upstream's plaintext and QUIC
/// listeners cannot collide with each other or with the worker's ephemeral bind.
fn two_free_ports() -> (u16, u16) {
    let a = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let b = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    (
        a.local_addr().unwrap().port(),
        b.local_addr().unwrap().port(),
    )
}

/// Protected generated material for the accepted production DoQ listener used
/// as the mock upstream. No host trust store or public address is touched.
fn write_upstream_material(st: &Fixture, cert: &Cert) -> (String, String) {
    let cert_path = st.dir.join("upstream.pem");
    let key_path = st.dir.join("upstream.key");
    fs::write(&cert_path, &cert.cert_pem).unwrap();
    fs::write(&key_path, &cert.key_pem).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    (
        cert_path.to_str().unwrap().to_owned(),
        key_path.to_str().unwrap().to_owned(),
    )
}

/// The mock upstream is the accepted production DoQ listener answering the same
/// `app.secure.example.` A question from its local zone. Its policy allows the
/// worker's loopback QUIC source, and it has no plaintext upstream of its own.
fn doq_upstream_config(plain_port: u16, doq_port: u16, cert_path: &str, key_path: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "household_id": HOUSEHOLD,
        "policy_published_at": policy_stamp(),
        "policy_revision": 2,
        "bind": { "address": "127.0.0.1", "port": plain_port },
        "deny": { "mode": "nxdomain" },
        "local_zones": { "secure.example.": [
            { "type": "a", "name": "app.secure.example.", "ttl": 60, "addr": ANSWER }
        ]},
        "profiles": {
            "adult": [{ "effect": "allow", "match": { "type": "suffix", "value": "example" }, "reason": "upstream allow" }],
            "restricted": [{ "effect": "deny", "match": { "type": "any" }, "reason": "default deny" }]
        },
        "default_device_profile": "restricted",
        "devices": [{
            "id": "bbbbbbbb-cccc-dddd-eeee-ffffffffffff",
            "default_profile": "adult",
            "source_ips": ["127.0.0.1"]
        }],
        "doq_listener": {
            "enabled": true,
            "bind": { "address": "127.0.0.1", "port": doq_port },
            "cert_path": cert_path,
            "key_path": key_path
        }
    }))
    .unwrap()
}

async fn spawn_doq_upstream(st: &Fixture, cert: &Cert) -> (u16, DnsServer) {
    let (cert_path, key_path) = write_upstream_material(st, cert);
    let (plain_port, doq_port) = two_free_ports();
    let cfg = Config::parse(&doq_upstream_config(
        plain_port, doq_port, &cert_path, &key_path,
    ))
    .unwrap();
    let server = DnsServer::start(cfg).await.unwrap();
    (doq_port, server)
}

async fn answer(server: &DnsServer) -> hickory_server::proto::op::Message {
    udp_query(
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)),
        server.bind_addr(),
        "app.secure.example.",
        RecordType::A,
    )
    .await
}

/// Hickory's maintained QUIC client runs its own bounded 5s handshake timeout
/// before a dead upstream surfaces as ServFail. This helper allows for that
/// without changing the shared 6s socket deadline used by the rest of the
/// suite; it is only used by cases that expect a verification/handshake failure.
async fn answer_after_quic_handshake_deadline(
    server: &DnsServer,
) -> hickory_server::proto::op::Message {
    let mut query =
        hickory_server::proto::op::Message::new(0x4a21, MessageType::Query, OpCode::Query);
    query.metadata.recursion_desired = true;
    query.metadata.checking_disabled = true;
    query.add_query(Query::query(
        Name::from_str("app.secure.example.").unwrap(),
        RecordType::A,
    ));
    let client =
        tokio::net::UdpSocket::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)), 0))
            .await
            .unwrap();
    client
        .send_to(&query.to_vec().unwrap(), server.bind_addr())
        .await
        .unwrap();
    let mut buffer = vec![0u8; 4096];
    let (len, _) = tokio::time::timeout(Duration::from_secs(15), client.recv_from(&mut buffer))
        .await
        .expect("slow UDP query timed out")
        .unwrap();
    hickory_server::proto::op::Message::from_vec(&buffer[..len]).unwrap()
}

fn assert_answered(message: &hickory_server::proto::op::Message) {
    assert_code(message, hickory_server::proto::op::ResponseCode::NoError);
    assert_flags(message);
    assert!(message.answers.iter().any(|record| match &record.data {
        RData::A(AData(ip)) => ip.to_string() == ANSWER,
        _ => false,
    }));
}

fn options(st: &Fixture, now: DateTime<Utc>) -> DurableOptions {
    DurableOptions {
        state_path: st.state.clone(),
        worker_id: WORKER.to_owned(),
        config_path: Some(st.config.clone()),
        now,
        hooks: None,
    }
}

#[tokio::test]
async fn dot_trusted_ca_answers_on_udp_and_tcp() {
    let (port, ca, _guard) = spawn_dot(&["dns.example.test"], &["dot"]).await;
    let st = fixture("dot-ok");
    fs::write(
        &st.config,
        config(0, 2, dot_spec(port, "dns.example.test", Some(&ca))),
    )
    .unwrap();
    let server = DnsServer::start(Config::parse(&fs::read(&st.config).unwrap()).unwrap())
        .await
        .unwrap();
    assert_answered(&answer(&server).await);
    let tcp = support::tcp_query(
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)),
        server.bind_addr(),
        "app.secure.example.",
        RecordType::A,
    )
    .await;
    assert_answered(&tcp);
    server.stop().await;
}

#[tokio::test]
async fn doh_trusted_ca_and_custom_path_answers() {
    let (port, ca, _guard) = spawn_doh(&["dns.example.test"], "/custom-dns-query").await;
    let st = fixture("doh-ok");
    fs::write(
        &st.config,
        config(
            0,
            2,
            doh_spec(port, "dns.example.test", "/custom-dns-query", Some(&ca)),
        ),
    )
    .unwrap();
    let server = DnsServer::start(Config::parse(&fs::read(&st.config).unwrap()).unwrap())
        .await
        .unwrap();
    assert_answered(&answer(&server).await);
    server.stop().await;
}

#[tokio::test]
async fn dot_rejects_unrelated_ca_missing_ca_and_wrong_name() {
    let (port, ca, _guard) = spawn_dot(&["dns.example.test"], &["dot"]).await;
    let unrelated = cert_for(&["unrelated.invalid"]).ca_pem;
    let mut cases = Vec::new();
    cases.push(dot_spec(port, "dns.example.test", Some(&unrelated)));
    cases.push(dot_spec(port, "dns.example.test", None));
    cases.push(dot_spec(port, "other.example.test", Some(&ca)));
    for (index, spec) in cases.into_iter().enumerate() {
        let cfg = Config::parse(&config(0, 2, spec)).unwrap();
        let server = DnsServer::start(cfg).await.unwrap();
        let message = answer(&server).await;
        assert!(
            message.response_code != hickory_server::proto::op::ResponseCode::NoError
                || message.answers.is_empty(),
            "case {index} must not accept an unverified upstream"
        );
        server.stop().await;
    }
}

#[tokio::test]
async fn literal_bootstrap_succeeds_with_unresolvable_verified_name() {
    let name = "no-such-host.invalid";
    let (port, ca, _guard) = spawn_dot(&[name], &["dot"]).await;
    let cfg = Config::parse(&config(0, 2, dot_spec(port, name, Some(&ca)))).unwrap();
    let server = DnsServer::start(cfg).await.unwrap();
    assert_answered(&answer(&server).await);
    server.stop().await;
}

#[tokio::test]
async fn encrypted_route_never_falls_back_to_plaintext_on_the_same_port() {
    use std::sync::atomic::AtomicBool;

    let (port, ca, _guard) = spawn_dot(&["dns.example.test"], &["dot"]).await;
    // A plaintext UDP listener on the same port would receive any accidental
    // plaintext fallback. It answers nothing; we only count datagrams.
    let udp = std::net::UdpSocket::bind(("127.0.0.1", port)).unwrap();
    udp.set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let hits = Arc::new(AtomicU64::new(0));
    let stop_reader = stop.clone();
    let hits_reader = hits.clone();
    let reader = std::thread::spawn(move || {
        let mut buf = [0u8; 512];
        while !stop_reader.load(Ordering::SeqCst) {
            match udp.recv_from(&mut buf) {
                Ok(_) => {
                    hits_reader.fetch_add(1, Ordering::SeqCst);
                }
                Err(ref error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        || error.kind() == std::io::ErrorKind::TimedOut => {}
                Err(_) => break,
            }
        }
    });

    let cfg = Config::parse(&config(0, 2, dot_spec(port, "dns.example.test", Some(&ca)))).unwrap();
    let server = DnsServer::start(cfg).await.unwrap();
    assert_answered(&answer(&server).await);
    server.stop().await;
    stop.store(true, Ordering::SeqCst);
    reader.join().unwrap();
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "encrypted upstream must never send a plaintext query"
    );
}

#[tokio::test]
async fn plaintext_upstreams_are_never_added_and_bounds_fail_before_bind() {
    let good = dot_spec(853, "dns.example.test", Some("unused"));
    let mixed = json!({
        "household_id": HOUSEHOLD,
        "policy_revision": 2,
        "bind": { "address": "127.0.0.1", "port": 15400 },
        "upstreams": ["127.0.0.1:5353"],
        "encrypted_upstreams": [good.clone()]
    });
    assert!(Config::parse(serde_json::to_vec(&mixed).unwrap().as_slice()).is_err());

    let self_loop = json!({
        "household_id": HOUSEHOLD,
        "policy_revision": 2,
        "bind": { "address": "127.0.0.1", "port": 15400 },
        "encrypted_upstreams": [dot_spec(15400, "dns.example.test", None)]
    });
    assert!(Config::parse(serde_json::to_vec(&self_loop).unwrap().as_slice()).is_err());

    let url_bootstrap = json!({
        "household_id": HOUSEHOLD,
        "policy_revision": 2,
        "encrypted_upstreams": [{
            "scheme": "doh", "bootstrap": "https://example.invalid@1.2.3.4",
            "server_name": "dns.example.test", "path": "/dns-query"
        }]
    });
    assert!(Config::parse(serde_json::to_vec(&url_bootstrap).unwrap().as_slice()).is_err());

    let oversized_ca = json!({
        "household_id": HOUSEHOLD,
        "policy_revision": 2,
        "encrypted_upstreams": [dot_spec(853, "dns.example.test", Some(&"x".repeat(MAX_CA_PEM_BYTES + 1)))]
    });
    assert!(Config::parse(serde_json::to_vec(&oversized_ca).unwrap().as_slice()).is_err());

    let zero_port = json!({
        "household_id": HOUSEHOLD,
        "policy_revision": 2,
        "encrypted_upstreams": [dot_spec(0, "dns.example.test", None)]
    });
    assert!(Config::parse(serde_json::to_vec(&zero_port).unwrap().as_slice()).is_err());
}

#[tokio::test]
async fn failed_reload_and_controller_pull_keep_the_encrypted_route() {
    let (port, ca, _guard) = spawn_dot(&["dns.example.test"], &["dot"]).await;
    let st = fixture("reload-controller");
    let valid = config(0, 2, dot_spec(port, "dns.example.test", Some(&ca)));
    fs::write(&st.config, &valid).unwrap();
    let server = DnsServer::start_durable(options(&st, policy_stamp().parse().unwrap()))
        .await
        .unwrap();
    assert_answered(&answer(&server).await);

    // A candidate with an unverifiable CA is rejected entirely.
    let bad = config(0, 3, dot_spec(port, "dns.example.test", Some("not-a-ca")));
    assert!(server.reload(&bad, Utc::now()).is_err());
    assert_answered(&answer(&server).await);

    // A controller policy update preserves the local encrypted upstream.
    let mut local = server.local_config();
    local.policy_revision = 4;
    let policy = local.policy_at(policy_stamp().parse().unwrap());
    assert!(matches!(
        server.apply_controller_policy(&policy, Utc::now()).unwrap(),
        SyncCapability::AppliedLocally { revision: 4 }
    ));
    assert_answered(&answer(&server).await);
    server.stop().await;
}

#[tokio::test]
async fn durable_restart_keeps_encrypted_route_after_external_config_change() {
    let (port, ca, _guard) = spawn_dot(&["dns.example.test"], &["dot"]).await;
    let st = fixture("restart");
    let valid = config(0, 2, dot_spec(port, "dns.example.test", Some(&ca)));
    fs::write(&st.config, &valid).unwrap();
    let server = DnsServer::start_durable(options(&st, policy_stamp().parse().unwrap()))
        .await
        .unwrap();
    assert_answered(&answer(&server).await);
    server.stop().await;

    // The external config changes to a plaintext upstream and the CA file
    // disappears; the single bundle remains authoritative with original age.
    fs::write(
        &st.config,
        serde_json::to_vec(&json!({
            "household_id": HOUSEHOLD,
            "policy_revision": 99,
            "bind": { "address": "127.0.0.1", "port": 0 },
            "upstreams": ["127.0.0.1:5353"]
        }))
        .unwrap(),
    )
    .unwrap();
    let restarted = DnsServer::start_durable(options(&st, Utc::now()))
        .await
        .unwrap();
    assert_eq!(
        restarted.published_at(),
        policy_stamp().parse::<DateTime<Utc>>().unwrap()
    );
    assert_eq!(restarted.revision(), 2);
    assert_answered(&answer(&restarted).await);
    restarted.stop().await;
}

/// The encrypted resolver receives the same bounded cache options and the same
/// clear handle as the plaintext path. Stopping the only verified upstream
/// proves the answer came from that cache; clearing it removes the answer
/// without changing any policy version. No plaintext fallback is introduced.
#[tokio::test]
async fn encrypted_upstream_uses_the_shared_cache_settings_and_clear_handle() {
    let (port, ca, guard) = spawn_dot(&["dns.example.test"], &["dot"]).await;
    let st = fixture("dot-cache");
    let mut candidate: serde_json::Value =
        serde_json::from_slice(&config(0, 2, dot_spec(port, "dns.example.test", Some(&ca))))
            .unwrap();
    candidate["cache"] = json!({ "max_entries": 16, "positive_max_ttl_secs": 45 });
    fs::write(&st.config, serde_json::to_vec(&candidate).unwrap()).unwrap();
    let server = DnsServer::start(Config::parse(&fs::read(&st.config).unwrap()).unwrap())
        .await
        .unwrap();
    assert_answered(&answer(&server).await);

    drop(guard);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_answered(&answer(&server).await);

    let before = server.status();
    server.clear_cache();
    assert_eq!(server.status(), before, "clear must not bump any version");
    let failed = answer(&server).await;
    assert_code(&failed, hickory_server::proto::op::ResponseCode::ServFail);
    server.stop().await;
}

/// A DoQ upstream uses the accepted production DoQ listener as its mock server.
/// The certificate name is deliberately unresolvable: the literal bootstrap is
/// the only address contacted, and the name exists solely for verification.
#[tokio::test]
async fn doq_trusted_ca_answers_on_udp_and_tcp_with_unresolvable_verified_name() {
    let name = "no-such-host.invalid";
    let cert = cert_for(&[name]);
    let st = fixture("doq-ok");
    let (doq_port, upstream) = spawn_doq_upstream(&st, &cert).await;
    fs::write(
        &st.config,
        config(0, 2, doq_spec(doq_port, name, Some(&cert.ca_pem))),
    )
    .unwrap();
    let worker = DnsServer::start(Config::parse(&fs::read(&st.config).unwrap()).unwrap())
        .await
        .unwrap();
    assert_answered(&answer(&worker).await);
    let tcp = tcp_query(
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)),
        worker.bind_addr(),
        "app.secure.example.",
        RecordType::A,
    )
    .await;
    assert_answered(&tcp);
    worker.stop().await;
    upstream
        .stop_and_wait(RELEASE_TIMEOUT)
        .await
        .expect("owned mock DoQ endpoint must be released");
}

/// Wrong CA, missing CA and wrong verification name all fail closed. No second
/// resolver, plaintext listener or system fallback is configured for this route.
#[tokio::test]
async fn doq_rejects_wrong_ca_missing_ca_and_wrong_name() {
    let name = "dns.example.test";
    let cert = cert_for(&[name]);
    let st = fixture("doq-verify");
    let (doq_port, upstream) = spawn_doq_upstream(&st, &cert).await;
    let unrelated = cert_for(&["unrelated.invalid"]).ca_pem;
    let cases = [
        doq_spec(doq_port, name, Some(&unrelated)),
        doq_spec(doq_port, name, None),
        doq_spec(doq_port, "other.example.test", Some(&cert.ca_pem)),
    ];
    for (index, spec) in cases.into_iter().enumerate() {
        let worker = DnsServer::start(Config::parse(&config(0, 2, spec)).unwrap())
            .await
            .unwrap();
        let message = answer(&worker).await;
        assert!(
            message.response_code != hickory_server::proto::op::ResponseCode::NoError
                || message.answers.is_empty(),
            "case {index} must not accept an unverified DoQ upstream"
        );
        worker.stop().await;
    }
    upstream
        .stop_and_wait(RELEASE_TIMEOUT)
        .await
        .expect("owned mock DoQ endpoint must be released");
}

/// Even when a plaintext DNS responder is listening at the literal bootstrap,
/// a DoQ route that cannot complete its verified handshake never falls back to
/// it. The bogus plaintext answer is never returned; the query fails closed.
#[tokio::test]
async fn doq_verification_failure_never_falls_back_to_plaintext_udp() {
    let plaintext = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = plaintext.local_addr().unwrap().port();
    plaintext
        .set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_reader = stop.clone();
    let responder = std::thread::spawn(move || {
        let mut buf = [0u8; 512];
        while !stop_reader.load(Ordering::SeqCst) {
            let (len, peer) = match plaintext.recv_from(&mut buf) {
                Ok(value) => value,
                Err(_) => continue,
            };
            // QUIC Initial packets do not decode as DNS messages and are
            // ignored. Only a genuine plaintext DNS query gets a bogus answer.
            let Ok(query) = hickory_server::proto::op::Message::from_vec(&buf[..len]) else {
                continue;
            };
            let mut response = query.into_response();
            response.add_answer(Record::from_rdata(
                Name::from_str("app.secure.example.").unwrap(),
                60,
                RData::A(AData::from(Ipv4Addr::new(203, 0, 113, 9))),
            ));
            if let Ok(bytes) = response.to_vec() {
                let _ = plaintext.send_to(&bytes, peer);
            }
        }
    });

    let ca = cert_for(&["dns.example.test"]).ca_pem;
    let worker = DnsServer::start(
        Config::parse(&config(0, 2, doq_spec(port, "dns.example.test", Some(&ca)))).unwrap(),
    )
    .await
    .unwrap();
    let message = answer_after_quic_handshake_deadline(&worker).await;
    assert!(
        message.response_code != hickory_server::proto::op::ResponseCode::NoError
            || !message.answers.iter().any(|record| matches!(
                &record.data,
                RData::A(AData(ip)) if ip.to_string() == "203.0.113.9"
            )),
        "a failed DoQ handshake must not consume a plaintext UDP answer"
    );
    worker.stop().await;
    stop.store(true, Ordering::SeqCst);
    responder.join().unwrap();
}

/// The same immutable worker policy allows one loopback source and denies
/// another, over both UDP and TCP, while every allowed answer travels through
/// the one verified DoQ route.
#[tokio::test]
async fn doq_allow_and_deny_through_udp_and_tcp_client_worker() {
    let name = "dns.example.test";
    let cert = cert_for(&[name]);
    let st = fixture("doq-policy");
    let (doq_port, upstream) = spawn_doq_upstream(&st, &cert).await;
    fs::write(
        &st.config,
        config(0, 2, doq_spec(doq_port, name, Some(&cert.ca_pem))),
    )
    .unwrap();
    let worker = DnsServer::start(Config::parse(&fs::read(&st.config).unwrap()).unwrap())
        .await
        .unwrap();

    let allowed_source = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2));
    let denied_source = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 3));
    for (source, transport) in [(allowed_source, "udp"), (allowed_source, "tcp")] {
        let message = if transport == "udp" {
            udp_query(
                source,
                worker.bind_addr(),
                "app.secure.example.",
                RecordType::A,
            )
            .await
        } else {
            tcp_query(
                source,
                worker.bind_addr(),
                "app.secure.example.",
                RecordType::A,
            )
            .await
        };
        assert_answered(&message);
        assert_flags(&message);
    }
    for (source, transport) in [(denied_source, "udp"), (denied_source, "tcp")] {
        let message = if transport == "udp" {
            udp_query(
                source,
                worker.bind_addr(),
                "app.secure.example.",
                RecordType::A,
            )
            .await
        } else {
            tcp_query(
                source,
                worker.bind_addr(),
                "app.secure.example.",
                RecordType::A,
            )
            .await
        };
        assert_code(&message, hickory_server::proto::op::ResponseCode::NXDomain);
        assert_flags(&message);
    }
    worker.stop().await;
    upstream
        .stop_and_wait(RELEASE_TIMEOUT)
        .await
        .expect("owned mock DoQ endpoint must be released");
}

/// The DoQ route is compiled through the SAME maintained resolver cache and the
/// SAME `CacheControl` handle as DoT/DoH: stopping the only upstream leaves a
/// warm cache answer, and clearing that cache makes the next query fail closed.
#[tokio::test]
async fn doq_route_uses_the_shared_cache_settings_and_clear_handle() {
    let name = "dns.example.test";
    let cert = cert_for(&[name]);
    let st = fixture("doq-cache");
    let (doq_port, upstream) = spawn_doq_upstream(&st, &cert).await;
    let mut candidate: serde_json::Value =
        serde_json::from_slice(&config(0, 2, doq_spec(doq_port, name, Some(&cert.ca_pem))))
            .unwrap();
    candidate["cache"] = json!({ "max_entries": 16, "positive_max_ttl_secs": 45 });
    fs::write(&st.config, serde_json::to_vec(&candidate).unwrap()).unwrap();
    let worker = DnsServer::start(Config::parse(&fs::read(&st.config).unwrap()).unwrap())
        .await
        .unwrap();
    assert_answered(&answer(&worker).await);

    upstream
        .stop_and_wait(RELEASE_TIMEOUT)
        .await
        .expect("owned mock DoQ endpoint must be released");
    assert_answered(&answer(&worker).await);

    let before = worker.status();
    worker.clear_cache();
    assert_eq!(worker.status(), before, "clear must not bump any version");
    let failed = answer_after_quic_handshake_deadline(&worker).await;
    assert_code(&failed, hickory_server::proto::op::ResponseCode::ServFail);
    worker.stop().await;
}

/// Rejected reloads and controller pulls leave the persisted DoQ route intact.
#[tokio::test]
async fn doq_failed_reload_and_controller_pull_keep_the_route() {
    let name = "dns.example.test";
    let cert = cert_for(&[name]);
    let st = fixture("doq-reload");
    let (doq_port, upstream) = spawn_doq_upstream(&st, &cert).await;
    let valid = config(0, 2, doq_spec(doq_port, name, Some(&cert.ca_pem)));
    fs::write(&st.config, &valid).unwrap();
    let server = DnsServer::start_durable(options(&st, policy_stamp().parse().unwrap()))
        .await
        .unwrap();
    assert_answered(&answer(&server).await);

    let bad = config(0, 3, doq_spec(doq_port, name, Some("not-a-ca")));
    assert!(server.reload(&bad, Utc::now()).is_err());
    assert_answered(&answer(&server).await);

    let mut local = server.local_config();
    local.policy_revision = 4;
    let policy = local.policy_at(policy_stamp().parse().unwrap());
    assert!(matches!(
        server.apply_controller_policy(&policy, Utc::now()).unwrap(),
        SyncCapability::AppliedLocally { revision: 4 }
    ));
    assert_answered(&answer(&server).await);
    server.stop().await;
    upstream
        .stop_and_wait(RELEASE_TIMEOUT)
        .await
        .expect("owned mock DoQ endpoint must be released");
}

/// A durable DoQ route survives an external config that has changed to a
/// plaintext upstream; the single bundle remains authoritative with its
/// original publication time and revision.
#[tokio::test]
async fn doq_durable_restart_keeps_route_after_external_config_change() {
    let name = "dns.example.test";
    let cert = cert_for(&[name]);
    let st = fixture("doq-restart");
    let (doq_port, upstream) = spawn_doq_upstream(&st, &cert).await;
    let valid = config(0, 2, doq_spec(doq_port, name, Some(&cert.ca_pem)));
    fs::write(&st.config, &valid).unwrap();
    let server = DnsServer::start_durable(options(&st, policy_stamp().parse().unwrap()))
        .await
        .unwrap();
    assert_answered(&answer(&server).await);
    server.stop().await;

    fs::write(
        &st.config,
        serde_json::to_vec(&json!({
            "household_id": HOUSEHOLD,
            "policy_revision": 99,
            "bind": { "address": "127.0.0.1", "port": 0 },
            "upstreams": ["127.0.0.1:5353"]
        }))
        .unwrap(),
    )
    .unwrap();
    let restarted = DnsServer::start_durable(options(&st, Utc::now()))
        .await
        .unwrap();
    assert_eq!(
        restarted.published_at(),
        policy_stamp().parse::<DateTime<Utc>>().unwrap()
    );
    assert_eq!(restarted.revision(), 2);
    assert_answered(&answer(&restarted).await);
    restarted.stop().await;
    upstream
        .stop_and_wait(RELEASE_TIMEOUT)
        .await
        .expect("owned mock DoQ endpoint must be released");
}

/// Malformed DoQ fields, oversized CA material, a bad verification name and a
/// mapped self-loop are all rejected before any listener is bound.
#[tokio::test]
async fn doq_malformed_fields_and_mapped_self_loop_are_rejected() {
    let rejects = |spec: serde_json::Value| {
        let doc = json!({
            "household_id": HOUSEHOLD,
            "policy_revision": 2,
            "encrypted_upstreams": [spec]
        });
        Config::parse(serde_json::to_vec(&doc).unwrap().as_slice()).is_err()
    };

    // DoQ has no HTTP path; `deny_unknown_fields` rejects one.
    assert!(rejects(json!({
        "scheme": "doq", "bootstrap": "127.0.0.1", "port": 853,
        "server_name": "dns.example.test", "path": "/dns-query"
    })));
    assert!(rejects(doq_spec(0, "dns.example.test", None)));
    assert!(rejects(doq_spec(853, "bad name.invalid", None)));
    assert!(rejects(doq_spec(
        853,
        "dns.example.test",
        Some(&"x".repeat(MAX_CA_PEM_BYTES + 1))
    )));
    assert!(rejects(json!({
        "scheme": "doq", "bootstrap": "https://example.invalid@1.2.3.4",
        "server_name": "dns.example.test"
    })));

    let mut mapped = doq_spec(15400, "dns.example.test", None);
    mapped["bootstrap"] = json!("::ffff:127.0.0.1");
    let self_loop = json!({
        "household_id": HOUSEHOLD,
        "policy_revision": 2,
        "bind": { "address": "127.0.0.1", "port": 15400 },
        "encrypted_upstreams": [mapped]
    });
    assert!(Config::parse(serde_json::to_vec(&self_loop).unwrap().as_slice()).is_err());
}

#[tokio::test]
async fn h3_upstream_verifies_ca_and_hostname_and_answers_real_queries() {
    let name = "dns.example.test";
    let cert = cert_for(&[name]);
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let port = socket.local_addr().unwrap().port();
    let mut upstream = Server::new(mock_catalog().await);
    upstream
        .register_h3_listener_with_tls_config(
            socket,
            Duration::from_secs(5),
            tls_config(&cert, &["h3"]),
            Some(name.into()),
        )
        .unwrap();
    let _guard = Guard(tokio::spawn(async move {
        let _ = upstream.block_until_done().await;
    }));
    let spec = |hostname: &str| json!({"scheme":"h3","bootstrap":"127.0.0.1","port":port,"server_name":hostname,"path":"/dns-query","ca_pem":cert.ca_pem});
    let worker = DnsServer::start(Config::parse(&config(0, 2, spec(name))).unwrap())
        .await
        .unwrap();
    for answer in [
        udp_query(
            "127.0.0.2".parse().unwrap(),
            worker.bind_addr(),
            "app.secure.example.",
            RecordType::A,
        )
        .await,
        tcp_query(
            "127.0.0.2".parse().unwrap(),
            worker.bind_addr(),
            "app.secure.example.",
            RecordType::A,
        )
        .await,
    ] {
        assert_eq!(
            answer.response_code,
            hickory_server::proto::op::ResponseCode::NoError
        );
        assert!(support::addresses(&answer).contains(&ANSWER.parse().unwrap()));
    }
    worker.stop().await;
    let bad = DnsServer::start(Config::parse(&config(0, 2, spec("wrong.example.test"))).unwrap())
        .await
        .unwrap();
    let answer = answer_after_quic_handshake_deadline(&bad).await;
    assert_eq!(
        answer.response_code,
        hickory_server::proto::op::ResponseCode::ServFail
    );
    assert!(answer.answers.is_empty());
    bad.stop().await;
}
