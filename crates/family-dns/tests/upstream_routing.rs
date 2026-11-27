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
use std::time::Duration;

use chrono::{DateTime, Utc};
use family_dns::{Config, DnsServer, DurableOptions};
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

    // `example.` is an ancestor of the local `lab.example.` zone. Validation
    // accepts it; the maintained Catalog still selects the local zone.
    let routes = json!([plain_route("example.", private.bind_addr())]);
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

    let routes = json!([plain_route("priv-a.test.", private.bind_addr())]);
    let first = worker_config(0, root.bind_addr(), routes.clone(), None);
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

    // A config that never mentioned routes persists without that key.
    let mut old: Value =
        serde_json::from_str(&worker_config(0, root.bind_addr(), json!([]), None)).unwrap();
    old.as_object_mut().unwrap().remove("upstream_routes");
    let old = serde_json::to_string(&old).unwrap();
    let old_st = test_state("omitted", &old);
    let old_worker = DnsServer::start_durable(durable(&old_st)).await.unwrap();
    old_worker.stop().await;
    let bytes = fs::read(&old_st.state).unwrap();
    assert!(
        !String::from_utf8_lossy(&bytes).contains("upstream_routes"),
        "an omitted route set must not appear in persisted bytes"
    );

    root.stop().await;
    private.stop().await;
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
                _ => unreachable!(),
            }
            let error = worker
                .reload(&serde_json::to_vec(&candidate).unwrap(), Utc::now())
                .expect_err("self-loop reload must be rejected before publication");
            assert!(
                matches!(&error, family_dns::ReloadError::InvalidConfig(message) if message.contains("points back at the bound listener")),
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
