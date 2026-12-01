//! Real UDP/TCP tests for explicit per-suffix upstream routes.
//!
//! Every upstream is either a second in-process Vantyr DNS server with its own
//! authoritative zones or a maintained Hickory DoT listener with a generated
//! CA. No public resolver, host resolver, hosts file, privileged port or socket
//! outside loopback is used. Distinct zone answers prove which isolated pool
//! served a name; a name reaching the wrong pool gets NXDOMAIN rather than the
//! expected address.

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::net::{TcpListener, UdpSocket};

use chrono::{DateTime, Utc};
use hickory_server::net::runtime::TokioRuntimeProvider;
use hickory_server::proto::op::ResponseCode;
use hickory_server::proto::rr::rdata::{A as AData, SOA};
use hickory_server::proto::rr::{Name, RData, Record, RecordSet, RecordType, RrKey};
use hickory_server::server::Server;
use hickory_server::zone_handler::{AxfrPolicy, Catalog, ZoneType};
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, KeyUsagePurpose};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::ServerConfig;
use serde_json::{json, Value};
use support::{
    addresses, assert_code, tcp_query, test_config, udp_query, HOUSEHOLD, MAPPED_DEVICE,
};
use vantyr_network_dns::{Config, DnsServer, DurableOptions};

const WORKER: &str = "dns-upstream-routing";
const RELEASE_TIMEOUT: Duration = Duration::from_secs(5);
static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

fn source() -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2))
}

fn v4(value: u8) -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(192, 0, 2, value))
}

fn policy_stamp() -> &'static str {
    static STAMP: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    STAMP.get_or_init(|| Utc::now().to_rfc3339()).as_str()
}

/// One authoritative in-process upstream. Zones are supplied as
/// `(fully qualified name, address literal)` pairs so a query answered by the
/// wrong isolated pool is visibly wrong.
fn upstream_config(port: u16, zones: &[(&str, &str)]) -> String {
    let mut map = serde_json::Map::new();
    for (name, addr) in zones {
        // Every assertion asks `app.<zone>`; the A record must be at that
        // owner, not at the zone apex, or the authoritative upstream correctly
        // answers NXDOMAIN with the zone SOA.
        let owner = format!("app.{name}");
        map.insert(
            (*name).to_owned(),
            json!([{"type": "a", "name": owner, "ttl": 30, "addr": addr}]),
        );
    }
    let mut value = json!({
        "household_id": HOUSEHOLD,
        "policy_revision": 3,
        "bind": {"address": "127.0.0.1", "port": port},
        "profiles": {
            "adult": [
                {"effect": "allow", "match": {"type": "suffix", "value": "test"}, "reason": "upstream test"},
                {"effect": "allow", "match": {"type": "suffix", "value": "example"}, "reason": "upstream example"}
            ],
            "restricted": [{"effect": "deny", "match": {"type": "suffix", "value": "test"}, "reason": "upstream deny"}]
        },
        "default_device_profile": "restricted",
        "devices": [{
            "id": MAPPED_DEVICE,
            "default_profile": "adult",
            "source_ips": ["127.0.0.1"]
        }]
    });
    value["local_zones"] = Value::Object(map);
    serde_json::to_string(&value).unwrap()
}

fn worker_config(port: u16, root: SocketAddr, routes: Value, cache: Option<Value>) -> String {
    let mut value: Value = serde_json::from_str(&test_config(port, "")).unwrap();
    value["upstreams"] = json!([root.to_string()]);
    value["upstream_routes"] = routes;
    if let Some(cache) = cache {
        value["cache"] = cache;
    }
    serde_json::to_string(&value).unwrap()
}

fn plain_route(suffix: &str, addr: SocketAddr) -> Value {
    json!({"suffix": suffix, "target": {"mode": "plain", "upstreams": [addr.to_string()]}})
}

fn default_route(suffix: &str) -> Value {
    json!({"suffix": suffix, "target": {"mode": "default"}})
}

async fn assert_address(addr: SocketAddr, name: &str, expected: IpAddr, tcp: bool) {
    let message = if tcp {
        tcp_query(source(), addr, name, RecordType::A).await
    } else {
        udp_query(source(), addr, name, RecordType::A).await
    };
    assert_code(&message, ResponseCode::NoError);
    assert!(
        addresses(&message).contains(&expected),
        "{name} (tcp={tcp}) expected {expected}, got {:?}",
        addresses(&message)
    );
}

#[tokio::test]
async fn udp_and_tcp_route_by_longest_label_with_isolated_pools_and_explicit_default() {
    let root = DnsServer::start(
        Config::parse(
            upstream_config(
                0,
                &[
                    ("root.test.", "192.0.2.30"),
                    ("fallback.test.", "192.0.2.70"),
                    ("notpriv-a.test.", "192.0.2.80"),
                    // If an encrypted/plain route ever fell back globally, this
                    // different answer would appear instead of SERVFAIL.
                    ("secure.example.", "192.0.2.99"),
                ],
            )
            .as_bytes(),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let private_a = DnsServer::start(
        Config::parse(upstream_config(0, &[("priv-a.test.", "192.0.2.40")]).as_bytes()).unwrap(),
    )
    .await
    .unwrap();
    let private_b = DnsServer::start(
        Config::parse(
            upstream_config(
                0,
                &[
                    ("priv-b.test.", "192.0.2.50"),
                    ("sub.priv-a.test.", "192.0.2.55"),
                ],
            )
            .as_bytes(),
        )
        .unwrap(),
    )
    .await
    .unwrap();

    let routes = json!([
        plain_route("priv-a.test.", private_a.bind_addr()),
        plain_route("priv-b.test.", private_b.bind_addr()),
        // More specific route wins over the broader `priv-a.test.` route.
        plain_route("sub.priv-a.test.", private_b.bind_addr()),
        // Explicit, name-based return to the root pool. No error fallback.
        default_route("fallback.test.")
    ]);
    let worker = DnsServer::start(
        Config::parse(&worker_config(0, root.bind_addr(), routes, None).into_bytes()).unwrap(),
    )
    .await
    .unwrap();
    let addr = worker.bind_addr();

    for tcp in [false, true] {
        assert_address(addr, "app.root.test.", v4(30), tcp).await;
        assert_address(addr, "app.priv-a.test.", v4(40), tcp).await;
        assert_address(addr, "app.priv-b.test.", v4(50), tcp).await;
        assert_address(addr, "app.sub.priv-a.test.", v4(55), tcp).await;
        // `notpriv-a.test.` is a sibling label, not part of `priv-a.test.`.
        assert_address(addr, "app.notpriv-a.test.", v4(80), tcp).await;
        assert_address(addr, "app.fallback.test.", v4(70), tcp).await;
    }

    worker.stop().await;
    root.stop().await;
    private_a.stop().await;
    private_b.stop().await;
}

#[tokio::test]
async fn authoritative_local_zone_wins_over_a_route_ancestor_without_egress() {
    let root = DnsServer::start(
        Config::parse(upstream_config(0, &[("root.test.", "192.0.2.30")]).as_bytes()).unwrap(),
    )
    .await
    .unwrap();
    let private = DnsServer::start(
        Config::parse(upstream_config(0, &[("example.", "192.0.2.44")]).as_bytes()).unwrap(),
    )
    .await
    .unwrap();

    let blackhole = CountedBlackhole::start().await;
    // `example.` is an ancestor of the local `lab.example.` zone. Validation
    // accepts it; the maintained Catalog still selects the local zone. Even an
    // explicitly configured fallback on that route must not be reached.
    let mut route = plain_route("example.", private.bind_addr());
    route["fallback"] = json!({"mode": "plain", "upstreams": [blackhole.addr.to_string()]});
    let routes = json!([route]);
    let worker = DnsServer::start(
        Config::parse(&worker_config(0, root.bind_addr(), routes, None).into_bytes()).unwrap(),
    )
    .await
    .unwrap();
    let addr = worker.bind_addr();
    assert_address(addr, "www.lab.example.", v4(10), false).await;

    root.stop().await;
    private.stop().await;
    // No upstream is alive: the local authoritative answer still works.
    assert_address(addr, "www.lab.example.", v4(10), true).await;
    assert_eq!(blackhole.udp(), 0, "local zone egressed to a fallback pool");
    assert_eq!(blackhole.tcp(), 0, "local zone egressed to a fallback pool");
    worker.stop().await;
}

#[tokio::test]
async fn clear_cache_covers_root_and_every_route_group() {
    let root = DnsServer::start(
        Config::parse(upstream_config(0, &[("root.test.", "192.0.2.30")]).as_bytes()).unwrap(),
    )
    .await
    .unwrap();
    let private_a = DnsServer::start(
        Config::parse(upstream_config(0, &[("priv-a.test.", "192.0.2.40")]).as_bytes()).unwrap(),
    )
    .await
    .unwrap();
    let private_b = DnsServer::start(
        Config::parse(upstream_config(0, &[("priv-b.test.", "192.0.2.50")]).as_bytes()).unwrap(),
    )
    .await
    .unwrap();
    let routes = json!([
        plain_route("priv-a.test.", private_a.bind_addr()),
        plain_route("priv-b.test.", private_b.bind_addr())
    ]);
    // One configured total, partitioned across root + two groups. Each group
    // still gets a nonzero configured slice.
    let worker = DnsServer::start(
        Config::parse(
            &worker_config(0, root.bind_addr(), routes, Some(json!({"max_entries": 8})))
                .into_bytes(),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let addr = worker.bind_addr();
    let names = ["app.root.test.", "app.priv-a.test.", "app.priv-b.test."];
    for name in names {
        let expected = match name {
            "app.root.test." => v4(30),
            "app.priv-a.test." => v4(40),
            _ => v4(50),
        };
        assert_address(addr, name, expected, false).await;
    }
    root.stop().await;
    private_a.stop().await;
    private_b.stop().await;
    // Each group has its own warm maintained cache.
    for name in names {
        let expected = match name {
            "app.root.test." => v4(30),
            "app.priv-a.test." => v4(40),
            _ => v4(50),
        };
        assert_address(addr, name, expected, false).await;
    }

    let before = worker.status();
    worker.clear_cache();
    assert_eq!(worker.status(), before, "clear must not bump any version");
    for name in names {
        let message = udp_query(source(), addr, name, RecordType::A).await;
        assert_code(&message, ResponseCode::ServFail);
    }
    worker.stop().await;
}

struct TestState {
    dir: PathBuf,
    config: PathBuf,
    state: PathBuf,
}

impl Drop for TestState {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn test_state(name: &str, json: &str) -> TestState {
    let serial = DIR_COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "vantyr-dns-routes-{}-{name}-{serial}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    let config = dir.join("dns.json");
    let state = dir.join("state.json");
    fs::write(&config, json).unwrap();
    TestState { dir, config, state }
}

fn durable(st: &TestState) -> DurableOptions {
    DurableOptions {
        state_path: st.state.clone(),
        worker_id: WORKER.to_owned(),
        config_path: Some(st.config.clone()),
        now: DateTime::parse_from_rfc3339(policy_stamp())
            .unwrap()
            .with_timezone(&Utc),
        hooks: None,
    }
}

#[tokio::test]
async fn routes_survive_reload_and_restart_and_old_omission_bytes_stay_stable() {
    let root = DnsServer::start(
        Config::parse(upstream_config(0, &[("root.test.", "192.0.2.30")]).as_bytes()).unwrap(),
    )
    .await
    .unwrap();
    let private = DnsServer::start(
        Config::parse(upstream_config(0, &[("priv-a.test.", "192.0.2.40")]).as_bytes()).unwrap(),
    )
    .await
    .unwrap();
    let fallback = DnsServer::start(
        Config::parse(upstream_config(0, &[("priv-a.test.", "192.0.2.41")]).as_bytes()).unwrap(),
    )
    .await
    .unwrap();

    let mut route = plain_route("priv-a.test.", private.bind_addr());
    route["fallback"] = json!({"mode": "plain", "upstreams": [fallback.bind_addr().to_string()]});
    let routes = json!([route]);
    let mut first_value: Value =
        serde_json::from_str(&worker_config(0, root.bind_addr(), routes, None)).unwrap();
    first_value["upstream_fallback"] =
        json!({"mode": "plain", "upstreams": [fallback.bind_addr().to_string()]});
    let first = serde_json::to_string(&first_value).unwrap();
    let st = test_state("reload", &first);
    let worker = DnsServer::start_durable(durable(&st)).await.unwrap();
    let addr = worker.bind_addr();
    assert_address(addr, "app.priv-a.test.", v4(40), false).await;

    // A reload with a newer policy revision keeps the same routes.
    let mut candidate: Value = serde_json::from_str(&first).unwrap();
    candidate["policy_revision"] = json!(8);
    let outcome = worker
        .reload(
            serde_json::to_string(&candidate).unwrap().as_bytes(),
            Utc::now(),
        )
        .unwrap();
    assert_eq!(outcome.revision, 8);
    assert_address(addr, "app.priv-a.test.", v4(40), true).await;
    worker.stop().await;

    // Restart rehydrates the same routes from the single durable bundle.
    let restarted = DnsServer::start_durable(durable(&st)).await.unwrap();
    assert_address(restarted.bind_addr(), "app.priv-a.test.", v4(40), false).await;
    restarted.stop().await;

    // A config that never mentioned routes or fallback persists without them.
    let mut old: Value =
        serde_json::from_str(&worker_config(0, root.bind_addr(), json!([]), None)).unwrap();
    old.as_object_mut().unwrap().remove("upstream_routes");
    let old = serde_json::to_string(&old).unwrap();
    let old_st = test_state("omitted", &old);
    let old_worker = DnsServer::start_durable(durable(&old_st)).await.unwrap();
    old_worker.stop().await;
    let bytes = fs::read(&old_st.state).unwrap();
    let old_text = String::from_utf8_lossy(&bytes);
    assert!(
        !old_text.contains("upstream_routes") && !old_text.contains("fallback"),
        "omitted routing keys must not appear in persisted bytes"
    );

    root.stop().await;
    private.stop().await;
    fallback.stop().await;
}

// --- Real-CA encrypted route -------------------------------------------------

struct Cert {
    ca_pem: String,
    cert_der: Vec<u8>,
    key_der: Vec<u8>,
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
    }
}

struct Guard(tokio::task::JoinHandle<()>);
impl Drop for Guard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A real loopback socket that counts queries and never answers. UDP and TCP
/// share one port; accepted TCP streams are held open so both paths time out
/// rather than returning a fast connection-close. No DNS parsing is involved.
struct CountedBlackhole {
    addr: SocketAddr,
    udp_count: Arc<AtomicU64>,
    tcp_count: Arc<AtomicU64>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl CountedBlackhole {
    async fn start() -> Self {
        let (udp, tcp, addr) = {
            let mut attempts = 0;
            loop {
                let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
                let addr = udp.local_addr().unwrap();
                match TcpListener::bind(addr).await {
                    Ok(tcp) => break (udp, tcp, addr),
                    Err(error)
                        if error.kind() == std::io::ErrorKind::AddrInUse && attempts < 31 =>
                    {
                        attempts += 1
                    }
                    Err(error) => panic!("blackhole bind: {error}"),
                }
            }
        };
        let udp_count = Arc::new(AtomicU64::new(0));
        let tcp_count = Arc::new(AtomicU64::new(0));
        let udp_task = {
            let counter = udp_count.clone();
            tokio::spawn(async move {
                let mut buffer = [0u8; 4096];
                loop {
                    if udp.recv_from(&mut buffer).await.is_err() {
                        break;
                    }
                    counter.fetch_add(1, Ordering::SeqCst);
                }
            })
        };
        let tcp_task = {
            let counter = tcp_count.clone();
            tokio::spawn(async move {
                let mut held = Vec::new();
                while let Ok((stream, _)) = tcp.accept().await {
                    counter.fetch_add(1, Ordering::SeqCst);
                    if held.len() < 32 {
                        held.push(stream);
                    }
                }
            })
        };
        Self {
            addr,
            udp_count,
            tcp_count,
            tasks: vec![udp_task, tcp_task],
        }
    }

    fn udp(&self) -> u64 {
        self.udp_count.load(Ordering::SeqCst)
    }

    fn tcp(&self) -> u64 {
        self.tcp_count.load(Ordering::SeqCst)
    }
}

impl Drop for CountedBlackhole {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

fn tls_config(cert: &Cert) -> Arc<ServerConfig> {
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
    config.alpn_protocols = vec![b"dot".to_vec()];
    Arc::new(config)
}

async fn mock_dot_catalog() -> Catalog {
    let origin = Name::from_str("secure.example.").unwrap();
    let name = Name::from_str("app.secure.example.").unwrap();
    let mut map = BTreeMap::new();
    let soa = Record::from_rdata(
        origin.clone(),
        3600,
        RData::SOA(SOA::new(
            origin.clone(),
            Name::from_str("hostmaster.invalid.").unwrap(),
            1,
            3600,
            600,
            86_400,
            60,
        )),
    );
    map.insert(
        RrKey::new(origin.clone().into(), RecordType::SOA),
        soa.into(),
    );
    let mut set = RecordSet::with_ttl(name.clone(), RecordType::A, 60);
    set.insert(
        Record::from_rdata(
            name.clone(),
            60,
            RData::A(AData::from(Ipv4Addr::new(192, 0, 2, 77))),
        ),
        0,
    );
    map.insert(RrKey::new(name.into(), RecordType::A), set);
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

async fn spawn_dot() -> (u16, String, Guard) {
    let cert = cert_for(&["dns.route.test"]);
    let ca_pem = cert.ca_pem.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut server = Server::new(mock_dot_catalog().await);
    server
        .register_tls_listener_with_tls_config(listener, RELEASE_TIMEOUT, tls_config(&cert))
        .unwrap();
    let handle = tokio::spawn(async move {
        let _ = server.block_until_done().await;
    });
    (port, ca_pem, Guard(handle))
}

#[tokio::test]
async fn encrypted_route_uses_real_ca_and_fails_closed_without_global_fallback() {
    let (dot_port, ca_pem, dot) = spawn_dot().await;
    let root = DnsServer::start(
        Config::parse(
            upstream_config(
                0,
                &[
                    ("root.test.", "192.0.2.30"),
                    ("secure.example.", "192.0.2.99"),
                ],
            )
            .as_bytes(),
        )
        .unwrap(),
    )
    .await
    .unwrap();

    let routes = json!([{
        "suffix": "secure.example.",
        "target": {"mode": "encrypted", "upstreams": [{
            "scheme": "dot",
            "bootstrap": "127.0.0.1",
            "port": dot_port,
            "server_name": "dns.route.test",
            "ca_pem": ca_pem
        }]}
    }]);
    // No cache: stopping the verified upstream must produce SERVFAIL, not a
    // warm answer and not the root pool's conflicting 192.0.2.99.
    let worker = DnsServer::start(
        Config::parse(
            &worker_config(0, root.bind_addr(), routes, Some(json!({"max_entries": 0})))
                .into_bytes(),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let addr = worker.bind_addr();
    assert_address(addr, "app.secure.example.", v4(77), false).await;

    drop(dot);
    let message = udp_query(source(), addr, "app.secure.example.", RecordType::A).await;
    assert_code(&message, ResponseCode::ServFail);
    assert!(
        !addresses(&message).contains(&v4(99)),
        "encrypted route fell back to the root pool"
    );

    worker.stop().await;
    root.stop().await;
}

#[tokio::test]
async fn reload_rejects_self_loops_to_actual_dns_and_page_ports_without_writes() {
    let first = test_config(
        0,
        r#", "sinkhole_page_listener": {
        "enabled": true, "bind": {"address": "127.0.0.1", "port": 0}
    }"#,
    );
    let st = test_state("reload-self-loop", &first);
    let worker = DnsServer::start_durable(durable(&st)).await.unwrap();
    let before_status = worker.status();
    let before_bytes = fs::read(&st.state).unwrap();
    for bound in [
        worker.bind_addr(),
        worker.sinkhole_page_bound_addr().unwrap(),
    ] {
        for mode in [
            "root-plain",
            "root-mapped",
            "root-encrypted",
            "route-plain",
            "route-encrypted",
            "root-fallback-plain",
            "root-fallback-encrypted",
            "route-fallback-plain",
            "route-fallback-encrypted",
        ] {
            let mut candidate: Value = serde_json::from_str(&first).unwrap();
            candidate["policy_revision"] = json!(8);
            let encrypted = json!([{"scheme": "dot", "bootstrap": "127.0.0.1", "port": bound.port(), "server_name": "dns.example.test"}]);
            match mode {
                "root-plain" => candidate["upstreams"] = json!([bound.to_string()]),
                "root-mapped" => {
                    candidate["upstreams"] = json!([format!("[::ffff:127.0.0.1]:{}", bound.port())])
                }
                "root-encrypted" => candidate["encrypted_upstreams"] = encrypted,
                "route-plain" => {
                    candidate["upstream_routes"] = json!([plain_route("priv.test.", bound)])
                }
                "route-encrypted" => {
                    candidate["upstream_routes"] = json!([{"suffix": "priv.test.", "target": {"mode": "encrypted", "upstreams": encrypted}}])
                }
                "root-fallback-plain" => {
                    candidate["upstreams"] = json!(["127.0.0.1:15401"]);
                    candidate["upstream_fallback"] =
                        json!({"mode": "plain", "upstreams": [bound.to_string()]});
                }
                "root-fallback-encrypted" => {
                    candidate["upstreams"] = json!(["127.0.0.1:15401"]);
                    candidate["upstream_fallback"] =
                        json!({"mode": "encrypted", "upstreams": encrypted});
                }
                "route-fallback-plain" => {
                    let mut route = plain_route(
                        "priv.test.",
                        "127.0.0.1:15402".parse::<SocketAddr>().unwrap(),
                    );
                    route["fallback"] = json!({"mode": "plain", "upstreams": [bound.to_string()]});
                    candidate["upstream_routes"] = json!([route]);
                }
                "route-fallback-encrypted" => {
                    candidate["upstream_routes"] = json!([{
                        "suffix": "priv.test.",
                        "target": {"mode": "plain", "upstreams": ["127.0.0.1:15402"]},
                        "fallback": {"mode": "encrypted", "upstreams": encrypted}
                    }]);
                }
                _ => unreachable!(),
            }
            let error = worker
                .reload(&serde_json::to_vec(&candidate).unwrap(), Utc::now())
                .expect_err("self-loop reload must be rejected before publication");
            assert!(
                matches!(&error, vantyr_network_dns::ReloadError::InvalidConfig(message) if message.contains("points back at the bound listener")),
                "{mode} targeting {bound}: {error}"
            );
            assert_eq!(worker.status(), before_status);
            assert_eq!(fs::read(&st.state).unwrap(), before_bytes);
        }
    }
    assert_address(worker.bind_addr(), "www.lab.example.", v4(10), false).await;
    assert_address(worker.bind_addr(), "www.lab.example.", v4(10), true).await;
    worker.stop().await;
}

// --- Explicit fallback (UP-04) ----------------------------------------------

#[tokio::test]
async fn healthy_plaintext_primary_never_queries_its_explicit_fallback() {
    let root = DnsServer::start(
        Config::parse(upstream_config(0, &[("root.test.", "192.0.2.30")]).as_bytes()).unwrap(),
    )
    .await
    .unwrap();
    let primary = DnsServer::start(
        Config::parse(upstream_config(0, &[("priv.test.", "192.0.2.40")]).as_bytes()).unwrap(),
    )
    .await
    .unwrap();
    let fallback = CountedBlackhole::start().await;
    let routes = json!([{
        "suffix": "priv.test.",
        "target": {"mode": "plain", "upstreams": [primary.bind_addr().to_string()]},
        "fallback": {"mode": "plain", "upstreams": [fallback.addr.to_string()]}
    }]);
    let worker = DnsServer::start(
        Config::parse(
            &worker_config(0, root.bind_addr(), routes, Some(json!({"max_entries": 0})))
                .into_bytes(),
        )
        .unwrap(),
    )
    .await
    .unwrap();

    for tcp in [false, true] {
        assert_address(worker.bind_addr(), "app.priv.test.", v4(40), tcp).await;
    }
    assert_eq!(
        fallback.udp(),
        0,
        "healthy primary queried fallback over UDP"
    );
    assert_eq!(
        fallback.tcp(),
        0,
        "healthy primary queried fallback over TCP"
    );

    worker.stop().await;
    primary.stop().await;
    root.stop().await;
}

#[tokio::test]
async fn unreachable_plaintext_primary_uses_only_its_explicit_fallback() {
    let root = DnsServer::start(
        Config::parse(
            upstream_config(
                0,
                &[("root.test.", "192.0.2.30"), ("priv.test.", "192.0.2.99")],
            )
            .as_bytes(),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let primary = CountedBlackhole::start().await;
    let fallback = DnsServer::start(
        Config::parse(upstream_config(0, &[("priv.test.", "192.0.2.41")]).as_bytes()).unwrap(),
    )
    .await
    .unwrap();
    let routes = json!([{
        "suffix": "priv.test.",
        "target": {"mode": "plain", "upstreams": [primary.addr.to_string()]},
        "fallback": {"mode": "plain", "upstreams": [fallback.bind_addr().to_string()]}
    }]);
    let worker = DnsServer::start(
        Config::parse(
            &worker_config(0, root.bind_addr(), routes, Some(json!({"max_entries": 0})))
                .into_bytes(),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let addr = worker.bind_addr();

    for tcp in [false, true] {
        assert_address(addr, "app.priv.test.", v4(41), tcp).await;
    }
    assert!(
        primary.udp() > 0 || primary.tcp() > 0,
        "unreachable primary was never queried"
    );
    let message = udp_query(source(), addr, "app.priv.test.", RecordType::A).await;
    assert_code(&message, ResponseCode::NoError);
    assert!(
        !addresses(&message).contains(&v4(99)),
        "private route leaked to the global root pool"
    );

    let mut shaped: Value = serde_json::from_str(&worker_config(0, root.bind_addr(), json!([{
        "suffix": "priv.test.", "target": {"mode": "plain", "upstreams": [primary.addr.to_string()]},
        "fallback": {"mode": "plain", "upstreams": [fallback.bind_addr().to_string()]}
    }]), Some(json!({"max_entries": 0})))).unwrap();
    shaped["policy_revision"] = json!(8);
    shaped["cache"]["bogus_nxdomain_ips"] = json!(["192.0.2.41"]);
    worker
        .reload(&serde_json::to_vec(&shaped).unwrap(), Utc::now())
        .unwrap();
    let bogus = udp_query(source(), addr, "app.priv.test.", RecordType::A).await;
    assert_code(&bogus, ResponseCode::NXDomain);
    assert!(
        bogus.answers.is_empty(),
        "fallback bypassed final response shaping"
    );
    assert!(
        root.observations().is_empty(),
        "private fallback reached root"
    );

    let mut root_config: Value = serde_json::from_str(&worker_config(
        0,
        primary.addr,
        json!([default_route("priv.test.")]),
        Some(json!({"max_entries": 0})),
    ))
    .unwrap();
    root_config["upstream_fallback"] =
        json!({"mode": "plain", "upstreams": [fallback.bind_addr().to_string()]});
    let root_worker =
        DnsServer::start(Config::parse(&serde_json::to_vec(&root_config).unwrap()).unwrap())
            .await
            .unwrap();
    assert_address(root_worker.bind_addr(), "app.priv.test.", v4(41), true).await;
    root_worker.stop().await;

    worker.stop().await;
    fallback.stop().await;
    root.stop().await;
}

#[tokio::test]
async fn negative_primary_rcodes_do_not_use_the_fallback() {
    let root = DnsServer::start(
        Config::parse(upstream_config(0, &[("root.test.", "192.0.2.30")]).as_bytes()).unwrap(),
    )
    .await
    .unwrap();
    let primary = DnsServer::start(
        Config::parse(upstream_config(0, &[("priv.test.", "192.0.2.40")]).as_bytes()).unwrap(),
    )
    .await
    .unwrap();
    let fallback = CountedBlackhole::start().await;
    let routes = json!([{
        "suffix": "priv.test.",
        "target": {"mode": "plain", "upstreams": [primary.bind_addr().to_string()]},
        "fallback": {"mode": "plain", "upstreams": [fallback.addr.to_string()]}
    }]);
    let config = worker_config(
        0,
        root.bind_addr(),
        routes.clone(),
        Some(json!({"max_entries": 0})),
    );
    let worker = DnsServer::start(Config::parse(config.as_bytes()).unwrap())
        .await
        .unwrap();
    let addr = worker.bind_addr();

    // Unknown name in the primary's authoritative zone: NXDOMAIN with SOA.
    let nxdomain = udp_query(source(), addr, "app.absent.priv.test.", RecordType::A).await;
    assert_code(&nxdomain, ResponseCode::NXDomain);
    // The name exists but has no AAAA record: NODATA, not a transport failure.
    let nodata = udp_query(source(), addr, "app.priv.test.", RecordType::AAAA).await;
    assert_code(&nodata, ResponseCode::NoError);
    assert!(addresses(&nodata).is_empty());

    // REFUSED from worker policy is terminal and never egresses either.
    let mut refused_config: Value = serde_json::from_str(&config).unwrap();
    refused_config["deny"] = json!({"mode": "refused"});
    let refused_worker = DnsServer::start(
        Config::parse(serde_json::to_string(&refused_config).unwrap().as_bytes()).unwrap(),
    )
    .await
    .unwrap();
    let unknown_source = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 3));
    let refused = udp_query(
        unknown_source,
        refused_worker.bind_addr(),
        "app.priv.test.",
        RecordType::A,
    )
    .await;
    assert_code(&refused, ResponseCode::Refused);

    let mut refusing_primary: Value =
        serde_json::from_str(&upstream_config(0, &[("priv.test.", "192.0.2.40")])).unwrap();
    refusing_primary["deny"] = json!({"mode": "refused"});
    refusing_primary["profiles"]["adult"].as_array_mut().unwrap().push(json!({
        "effect": "deny", "match": {"type": "suffix", "value": "priv.test"}, "reason": "upstream refusal"
    }));
    let refusing_primary =
        DnsServer::start(Config::parse(&serde_json::to_vec(&refusing_primary).unwrap()).unwrap())
            .await
            .unwrap();
    let mut upstream_refused: Value = serde_json::from_str(&config).unwrap();
    upstream_refused["upstream_routes"][0]["target"]["upstreams"] =
        json!([refusing_primary.bind_addr().to_string()]);
    let upstream_refused =
        DnsServer::start(Config::parse(&serde_json::to_vec(&upstream_refused).unwrap()).unwrap())
            .await
            .unwrap();
    let failed = tcp_query(
        source(),
        upstream_refused.bind_addr(),
        "app.priv.test.",
        RecordType::A,
    )
    .await;
    assert_code(&failed, ResponseCode::ServFail);
    assert!(refusing_primary
        .observations()
        .iter()
        .any(|event| !event.allow));
    upstream_refused.stop().await;
    refusing_primary.stop().await;

    assert_eq!(fallback.udp(), 0, "a DNS answer triggered fallback egress");
    assert_eq!(fallback.tcp(), 0, "a DNS answer triggered fallback egress");

    refused_worker.stop().await;
    worker.stop().await;
    primary.stop().await;
    root.stop().await;
}

#[tokio::test]
async fn verified_encrypted_fallback_with_wrong_identity_fails_closed() {
    let (dot_port, ca_pem, dot) = spawn_dot().await;
    let other_ca = cert_for(&["dns.route.test"]).ca_pem;
    let primary = CountedBlackhole::start().await;
    let root = DnsServer::start(
        Config::parse(
            upstream_config(
                0,
                &[
                    ("root.test.", "192.0.2.30"),
                    ("secure.example.", "192.0.2.99"),
                ],
            )
            .as_bytes(),
        )
        .unwrap(),
    )
    .await
    .unwrap();

    // Wrong verification name and an untrusted CA both fail at the TLS layer.
    for (fallback_upstream, expected) in [
        (
            json!({"scheme": "dot", "bootstrap": "127.0.0.1", "port": dot_port,
               "server_name": "wrong.route.test", "ca_pem": ca_pem.clone()}),
            ResponseCode::ServFail,
        ),
        (
            json!({"scheme": "dot", "bootstrap": "127.0.0.1", "port": dot_port,
               "server_name": "dns.route.test", "ca_pem": other_ca.clone()}),
            ResponseCode::ServFail,
        ),
        (
            json!({"scheme": "dot", "bootstrap": "127.0.0.1", "port": dot_port,
               "server_name": "dns.route.test", "ca_pem": ca_pem.clone()}),
            ResponseCode::NoError,
        ),
    ] {
        let routes = json!([{
            "suffix": "secure.example.",
            "target": {"mode": "plain", "upstreams": [primary.addr.to_string()]},
            "fallback": {"mode": "encrypted", "upstreams": [fallback_upstream]}
        }]);
        let worker = DnsServer::start(
            Config::parse(
                &worker_config(0, root.bind_addr(), routes, Some(json!({"max_entries": 0})))
                    .into_bytes(),
            )
            .unwrap(),
        )
        .await
        .unwrap();
        let message = udp_query(
            source(),
            worker.bind_addr(),
            "app.secure.example.",
            RecordType::A,
        )
        .await;
        assert_code(&message, expected);
        if expected == ResponseCode::NoError {
            assert_eq!(addresses(&message), vec![v4(77)]);
        } else {
            assert!(
                addresses(&message).is_empty(),
                "failed verification produced a plaintext or root answer"
            );
        }
        worker.stop().await;
    }
    assert!(
        primary.udp() > 0 || primary.tcp() > 0,
        "primary was not tried before the encrypted fallback"
    );
    drop(dot);
    root.stop().await;
}

#[tokio::test]
async fn fallback_resolver_is_in_the_one_clear_handle() {
    let root = DnsServer::start(
        Config::parse(upstream_config(0, &[("root.test.", "192.0.2.30")]).as_bytes()).unwrap(),
    )
    .await
    .unwrap();
    let primary = DnsServer::start(
        Config::parse(upstream_config(0, &[("priv.test.", "192.0.2.40")]).as_bytes()).unwrap(),
    )
    .await
    .unwrap();
    let fallback = DnsServer::start(
        Config::parse(upstream_config(0, &[("priv.test.", "192.0.2.41")]).as_bytes()).unwrap(),
    )
    .await
    .unwrap();
    let routes = json!([{
        "suffix": "priv.test.",
        "target": {"mode": "plain", "upstreams": [primary.bind_addr().to_string()]},
        "fallback": {"mode": "plain", "upstreams": [fallback.bind_addr().to_string()]}
    }]);
    let worker = DnsServer::start(
        Config::parse(
            &worker_config(0, root.bind_addr(), routes, Some(json!({"max_entries": 6})))
                .into_bytes(),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let addr = worker.bind_addr();
    assert_address(addr, "app.priv.test.", v4(40), false).await;

    primary.stop().await;
    worker.clear_cache();
    assert_address(addr, "app.priv.test.", v4(41), false).await;
    fallback.stop().await;
    // The fallback's maintained cache keeps answering after its upstream dies.
    assert_address(addr, "app.priv.test.", v4(41), false).await;
    worker.clear_cache();
    let message = udp_query(source(), addr, "app.priv.test.", RecordType::A).await;
    assert_code(&message, ResponseCode::ServFail);

    root.stop().await;
    worker.stop().await;
}

#[tokio::test]
async fn fallback_chain_stays_inside_one_fixed_deadline() {
    let root = DnsServer::start(
        Config::parse(upstream_config(0, &[("root.test.", "192.0.2.30")]).as_bytes()).unwrap(),
    )
    .await
    .unwrap();
    let primary = CountedBlackhole::start().await;
    let fallback = CountedBlackhole::start().await;
    let routes = json!([{
        "suffix": "priv.test.",
        "target": {"mode": "plain", "upstreams": [primary.addr.to_string()]},
        "fallback": {"mode": "plain", "upstreams": [fallback.addr.to_string()]}
    }]);
    let worker = DnsServer::start(
        Config::parse(
            &worker_config(0, root.bind_addr(), routes, Some(json!({"max_entries": 0})))
                .into_bytes(),
        )
        .unwrap(),
    )
    .await
    .unwrap();

    let started = Instant::now();
    let message = udp_query(
        source(),
        worker.bind_addr(),
        "app.priv.test.",
        RecordType::A,
    )
    .await;
    let elapsed = started.elapsed();
    assert_code(&message, ResponseCode::ServFail);
    assert!(
        elapsed < Duration::from_secs(5),
        "fallback chain exceeded its fixed ceiling: {elapsed:?}"
    );
    assert!(
        primary.udp() > 0 && fallback.udp() > 0,
        "both sequential attempts must be made before the deadline"
    );

    worker.stop().await;
    root.stop().await;
}

#[tokio::test]
async fn safesearch_glue_uses_the_selected_explicit_fallback_without_root_egress() {
    let primary = CountedBlackhole::start().await;
    let root = DnsServer::start(
        Config::parse(upstream_config(0, &[("root.test.", "192.0.2.30")]).as_bytes()).unwrap(),
    )
    .await
    .unwrap();
    let canonical = "forcesafesearch.google.com.";
    let allow = json!({"effect": "allow", "match": {"type": "suffix", "value": "google.com"}, "reason": "SafeSearch fixture"});
    let mut backup: Value = serde_json::from_str(&upstream_config(0, &[])).unwrap();
    backup["profiles"]["adult"]
        .as_array_mut()
        .unwrap()
        .push(allow.clone());
    backup["local_zones"][canonical] =
        json!([{"type": "a", "name": canonical, "ttl": 60, "addr": "192.0.2.41"}]);
    let backup = DnsServer::start(Config::parse(&serde_json::to_vec(&backup).unwrap()).unwrap())
        .await
        .unwrap();
    let routes = json!([{"suffix": canonical,
        "target": {"mode": "plain", "upstreams": [primary.addr.to_string()]},
        "fallback": {"mode": "plain", "upstreams": [backup.bind_addr().to_string()]}
    }]);
    let mut config: Value = serde_json::from_str(&worker_config(
        0,
        root.bind_addr(),
        routes,
        Some(json!({"max_entries": 0})),
    ))
    .unwrap();
    config["safe_search"] = json!({"enabled": true, "google": true});
    config["profiles"]["adult"]
        .as_array_mut()
        .unwrap()
        .push(allow);
    let worker = DnsServer::start(Config::parse(&serde_json::to_vec(&config).unwrap()).unwrap())
        .await
        .unwrap();
    let answer = udp_query(
        source(),
        worker.bind_addr(),
        "www.google.com.",
        RecordType::A,
    )
    .await;
    assert_code(&answer, ResponseCode::NoError);
    assert_eq!(addresses(&answer), vec![v4(41)]);
    assert!(answer.answers.iter().any(
        |record| matches!(&record.data, RData::CNAME(target) if target.0.to_string() == canonical)
    ));
    assert!(root.observations().is_empty());
    assert!(backup
        .observations()
        .iter()
        .any(|event| event.name.trim_end_matches('.') == canonical.trim_end_matches('.')));
    worker.stop().await;
    backup.stop().await;
    root.stop().await;
}

// --- Independent ANY guard (CAC-12) over explicit routes (UP-05) ------------

#[tokio::test]
async fn any_guard_refuses_routed_name_before_root_primary_or_fallback_egress() {
    // The root carries a conflicting decoy for the routed zone, the route
    // primary answers the real address and records observations, and the
    // explicit fallback is a counted blackhole. A normal A control proves the
    // mapped adult source is permitted and the route is genuinely forwardable;
    // the enabled ANY guard must then refuse the very same name before any of
    // the three pools sees either transport's wire egress.
    let root = DnsServer::start(
        Config::parse(
            upstream_config(
                0,
                &[("root.test.", "192.0.2.30"), ("priv.test.", "192.0.2.99")],
            )
            .as_bytes(),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let primary = DnsServer::start(
        Config::parse(upstream_config(0, &[("priv.test.", "192.0.2.40")]).as_bytes()).unwrap(),
    )
    .await
    .unwrap();
    let fallback = CountedBlackhole::start().await;
    let routes = json!([{
        "suffix": "priv.test.",
        "target": {"mode": "plain", "upstreams": [primary.bind_addr().to_string()]},
        "fallback": {"mode": "plain", "upstreams": [fallback.addr.to_string()]}
    }]);
    let mut config: Value = serde_json::from_str(&worker_config(
        0,
        root.bind_addr(),
        routes,
        Some(json!({"max_entries": 0})),
    ))
    .unwrap();
    config["admission"] = json!({"any_guard": true});
    let worker = DnsServer::start(Config::parse(&serde_json::to_vec(&config).unwrap()).unwrap())
        .await
        .unwrap();
    let addr = worker.bind_addr();

    // A control on both transports: this exact name is allowed by policy and
    // reaches only the authoritative route primary, never root or fallback.
    for tcp in [false, true] {
        assert_address(addr, "app.priv.test.", v4(40), tcp).await;
    }
    assert!(
        primary
            .observations()
            .iter()
            .any(|event| event.name == "app.priv.test."),
        "A control did not reach the authoritative route primary"
    );
    assert!(root.observations().is_empty(), "A control leaked to root");
    assert_eq!(fallback.udp(), 0, "A control reached the fallback over UDP");
    assert_eq!(fallback.tcp(), 0, "A control reached the fallback over TCP");
    primary.clear_observations();
    root.clear_observations();

    // The same permitted name as ANY is refused by the guard with no answer,
    // authority or additional records, over UDP and TCP alike.
    for tcp in [false, true] {
        let message = if tcp {
            tcp_query(source(), addr, "app.priv.test.", RecordType::ANY).await
        } else {
            udp_query(source(), addr, "app.priv.test.", RecordType::ANY).await
        };
        assert_code(&message, ResponseCode::Refused);
        assert!(
            message.answers.is_empty(),
            "ANY guard answered over tcp={tcp}"
        );
        assert!(
            message.authorities.is_empty(),
            "ANY guard added authorities over tcp={tcp}"
        );
        assert!(
            message.additionals.is_empty(),
            "ANY guard added additionals over tcp={tcp}"
        );
    }
    assert!(
        root.observations().is_empty(),
        "ANY guard forwarded to the root pool"
    );
    assert!(
        primary.observations().is_empty(),
        "ANY guard forwarded to the route primary"
    );
    assert_eq!(
        fallback.udp(),
        0,
        "ANY guard reached the explicit fallback over UDP"
    );
    assert_eq!(
        fallback.tcp(),
        0,
        "ANY guard reached the explicit fallback over TCP"
    );

    worker.stop().await;
    primary.stop().await;
    root.stop().await;
}
