//! Real UDP/TCP tests for the locally-served reverse origins.
//!
//! Every peer is either a counted in-process responder on an ephemeral
//! loopback socket or a maintained Hickory listener with a generated CA. There
//! is no public resolver, host resolver, hosts file, privileged port, socket
//! outside loopback, hand-built DNS wire format or second parser here: Hickory
//! encodes and decodes every message and counted peers echo the maintained
//! question (name, type and class) back verbatim.
//!
//! The guard set is the exact checked-in IANA origin table. These tests use
//! names at or below those origins; they never treat a private CIDR as a
//! catch-all, and they do not invent guarded namespaces beyond that table.

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use hickory_server::net::runtime::TokioRuntimeProvider;
use hickory_server::proto::op::{Message, MessageType, Metadata, OpCode, ResponseCode};
use hickory_server::proto::rr::rdata::{PTR, SOA};
use hickory_server::proto::rr::{Name, RData, Record, RecordType, RrKey};
use hickory_server::server::Server;
use hickory_server::zone_handler::{AxfrPolicy, Catalog, ZoneType};
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, KeyUsagePurpose};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::ServerConfig;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};
use tokio::task::JoinHandle;
use vantyr_network_dns::{Config, DnsServer, DurableOptions, ReloadError, SyncCapability};

use support::{
    addresses, assert_code, assert_flags, tcp_query, test_config_with_devices, udp_query,
};

const WORKER: &str = "dns-private-reverse-worker";
const RELEASE_TIMEOUT: Duration = Duration::from_secs(5);
static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

/// The mapped device from the shared support fixture. No identity is claimed
/// beyond that synthetic device id: only its adult profile and source address
/// matter to policy here.
const DEVICES: &str = r#"[{
  "id": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
  "label": "Mapped test device",
  "default_profile": "adult",
  "source_ips": ["127.0.0.2"]
}]"#;

fn policy_stamp() -> &'static str {
    static STAMP: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    STAMP
        .get_or_init(|| Utc::now().to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true))
        .as_str()
}

fn source() -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2))
}

/// `::ffff:127.0.0.2` is the same device as the plain IPv4 spelling after
/// canonicalisation, so it must select the same policy and the same guard.
fn mapped_source() -> IpAddr {
    IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0x7f00, 2))
}

fn mapped_bind() -> IpAddr {
    IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0x7f00, 1))
}

/// The shared template's mapped device uses the adult profile. Add one suffix
/// allow for `arpa` so reverse questions reach the catalog instead of being
/// stopped by the default-deny decision; deny and rewrite tests add their own
/// narrow rules on top of this same policy.
fn config(port: u16, extra: &str) -> String {
    let mut value: Value =
        serde_json::from_str(&test_config_with_devices(port, DEVICES, extra)).unwrap();
    value["profiles"]["adult"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "effect": "allow",
            "match": {"type": "suffix", "value": "arpa"},
            "reason": "reverse origin allow"
        }));
    serde_json::to_string(&value).unwrap()
}

fn push_adult_rules(json: &str, rules: &[Value]) -> String {
    let mut value: Value = serde_json::from_str(json).unwrap();
    let adults = value["profiles"]["adult"].as_array_mut().unwrap();
    for rule in rules {
        adults.push(rule.clone());
    }
    serde_json::to_string(&value).unwrap()
}

fn with_bind(json: &str, address: &str) -> String {
    let mut value: Value = serde_json::from_str(json).unwrap();
    value["bind"]["address"] = json!(address);
    serde_json::to_string(&value).unwrap()
}

fn empty_target() -> Value {
    json!({"mode": "empty"})
}

fn plain_target(addrs: &[SocketAddr]) -> Value {
    json!({
        "mode": "plain",
        "upstreams": addrs.iter().map(ToString::to_string).collect::<Vec<_>>()
    })
}

fn dot_spec(port: u16, server_name: &str, ca_pem: &str) -> Value {
    json!({
        "scheme": "dot",
        "bootstrap": "127.0.0.1",
        "port": port,
        "server_name": server_name,
        "ca_pem": ca_pem
    })
}

fn private_config(enabled: bool, target: Value) -> Value {
    json!({"enabled": enabled, "target": target})
}

fn private_with_zones(enabled: bool, target: Value, zones: Value) -> Value {
    let mut block = private_config(enabled, target);
    block["zones"] = zones;
    block
}

fn with_private(json: &str, block: Value) -> String {
    let mut value: Value = serde_json::from_str(json).unwrap();
    value["private_reverse"] = block;
    serde_json::to_string(&value).unwrap()
}

fn no_cache() -> &'static str {
    r#","cache":{"enabled":false}"#
}

// --- Counted, maintained-format upstream ------------------------------------

#[derive(Clone, Copy)]
enum Reply {
    /// Echo the question and return one PTR at that target.
    Ptr(&'static str),
    /// Echo the question and return a terminal SERVFAIL.
    Servfail,
}

fn reply_message(query: &Message, reply: Reply) -> Message {
    let mut response = Message::new(query.metadata.id, MessageType::Response, OpCode::Query);
    response.metadata = Metadata::response_from_request(&query.metadata);
    response.metadata.response_code = ResponseCode::NoError;
    for question in &query.queries {
        // Push the maintained Query itself: name, record type and class all
        // survive unchanged, and no local wire parsing is involved.
        response.queries.push(question.clone());
        match &reply {
            Reply::Ptr(target) if question.query_type() == RecordType::PTR => {
                response.answers.push(Record::from_rdata(
                    question.name().clone(),
                    30,
                    RData::PTR(PTR(Name::from_str(target).unwrap())),
                ));
            }
            Reply::Servfail => {
                response.metadata.response_code = ResponseCode::ServFail;
            }
            _ => {}
        }
    }
    response
}

async fn bind_pair() -> (UdpSocket, TcpListener, SocketAddr) {
    let mut attempts = 0;
    loop {
        let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = udp.local_addr().unwrap();
        match TcpListener::bind(addr).await {
            Ok(tcp) => return (udp, tcp, addr),
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse && attempts < 31 => {
                attempts += 1
            }
            Err(error) => panic!("counted upstream bind failed: {error}"),
        }
    }
}

/// One responder counting every decoded DNS message on both transports. A
/// query that reaches the wrong pool is visible both in the counter and, for
/// `Ptr`, in the answer target.
struct CountedUpstream {
    addr: SocketAddr,
    udp_queries: Arc<AtomicU64>,
    tcp_queries: Arc<AtomicU64>,
    tasks: Vec<JoinHandle<()>>,
}

impl CountedUpstream {
    async fn start(reply: Reply) -> Self {
        let (udp, tcp, addr) = bind_pair().await;
        let udp_queries = Arc::new(AtomicU64::new(0));
        let tcp_queries = Arc::new(AtomicU64::new(0));
        let udp_task = {
            let counter = udp_queries.clone();
            tokio::spawn(async move {
                let mut buffer = [0u8; 4096];
                loop {
                    let (len, peer) = match udp.recv_from(&mut buffer).await {
                        Ok(received) => received,
                        Err(_) => break,
                    };
                    let Ok(query) = Message::from_vec(&buffer[..len]) else {
                        continue;
                    };
                    counter.fetch_add(1, Ordering::SeqCst);
                    if let Ok(bytes) = reply_message(&query, reply).to_vec() {
                        let _ = udp.send_to(&bytes, peer).await;
                    }
                }
            })
        };
        let tcp_task = {
            let counter = tcp_queries.clone();
            tokio::spawn(async move {
                loop {
                    let (mut stream, _) = match tcp.accept().await {
                        Ok(accepted) => accepted,
                        Err(_) => break,
                    };
                    let counter = counter.clone();
                    tokio::spawn(async move {
                        let mut prefix = [0u8; 2];
                        while stream.read_exact(&mut prefix).await.is_ok() {
                            let mut buffer = vec![0u8; u16::from_be_bytes(prefix) as usize];
                            if stream.read_exact(&mut buffer).await.is_err() {
                                break;
                            }
                            let Ok(query) = Message::from_vec(&buffer) else {
                                break;
                            };
                            counter.fetch_add(1, Ordering::SeqCst);
                            let Ok(bytes) = reply_message(&query, reply).to_vec() else {
                                break;
                            };
                            if stream
                                .write_all(&(bytes.len() as u16).to_be_bytes())
                                .await
                                .is_err()
                                || stream.write_all(&bytes).await.is_err()
                            {
                                break;
                            }
                        }
                    });
                }
            })
        };
        Self {
            addr,
            udp_queries,
            tcp_queries,
            tasks: vec![udp_task, tcp_task],
        }
    }

    fn udp(&self) -> u64 {
        self.udp_queries.load(Ordering::SeqCst)
    }

    fn tcp(&self) -> u64 {
        self.tcp_queries.load(Ordering::SeqCst)
    }

    fn queries(&self) -> u64 {
        self.udp() + self.tcp()
    }

    fn abort_tasks(&self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

impl Drop for CountedUpstream {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

async fn assert_queries(addr: SocketAddr, name: &str, tcp: bool) -> Message {
    if tcp {
        tcp_query(source(), addr, name, RecordType::PTR).await
    } else {
        udp_query(source(), addr, name, RecordType::PTR).await
    }
}

async fn assert_a_queries(addr: SocketAddr, name: &str, tcp: bool) -> Message {
    if tcp {
        tcp_query(source(), addr, name, RecordType::A).await
    } else {
        udp_query(source(), addr, name, RecordType::A).await
    }
}

fn assert_negative(message: &Message, code: ResponseCode) {
    assert_code(message, code);
    assert_flags(message);
    assert!(
        message.answers.is_empty(),
        "locally served negative answer carried records: {:?}",
        message.answers
    );
    assert!(
        message
            .authorities
            .iter()
            .any(|record| matches!(&record.data, RData::SOA(_))),
        "locally served negative answer carried no SOA: {:?}",
        message.authorities
    );
}

fn assert_soa_shape(message: &Message, origin: &str) {
    let (record, soa) = message
        .answers
        .iter()
        .chain(message.authorities.iter())
        .find_map(|record| match &record.data {
            RData::SOA(soa) => Some((record, soa)),
            _ => None,
        })
        .expect("empty locally served zone must publish an SOA");
    assert_eq!(record.ttl, 10_800);
    assert_eq!(record.name.to_string(), origin);
    assert_eq!(
        soa.mname.to_string(),
        origin,
        "SOA MNAME is not the zone apex"
    );
    assert_eq!(soa.rname.to_string(), "nobody.invalid.");
    assert_eq!(soa.serial, 1);
    assert_eq!(soa.refresh, 3600);
    assert_eq!(soa.retry, 1200);
    assert_eq!(soa.expire, 604800);
    assert_eq!(soa.minimum, 10800);
}

/// Build a full 32-nibble IPv6 reverse name whose high nibbles are `prefix`.
fn v6_reverse(prefix: &str) -> String {
    let high = prefix.split('.').count();
    let mut labels = vec!["1".to_owned()];
    labels.extend(std::iter::repeat_n("0".to_owned(), 32 - high - 1));
    labels.extend(prefix.split('.').map(str::to_owned));
    format!("{}.ip6.arpa.", labels.join("."))
}

fn zero_v6_reverse() -> String {
    format!(
        "{}.ip6.arpa.",
        std::iter::repeat_n("0".to_owned(), 32)
            .collect::<Vec<_>>()
            .join(".")
    )
}

/// Representative names from every branch of the exact IANA table: the 10/8,
/// loopback, 192.168/16, CGN 100.64/10, link local, and documentation ranges.
/// The two `V6_` markers are expanded to full canonical 32-nibble names below.
const REVERSES: &[(&str, &str)] = &[
    ("10.in-addr.arpa.", "1.0.10.in-addr.arpa."),
    ("127.in-addr.arpa.", "1.0.127.in-addr.arpa."),
    ("168.192.in-addr.arpa.", "1.0.168.192.in-addr.arpa."),
    ("64.100.in-addr.arpa.", "1.64.100.in-addr.arpa."),
    ("254.169.in-addr.arpa.", "1.254.169.in-addr.arpa."),
    ("8.e.f.ip6.arpa.", "V6_LINK_LOCAL"),
    ("8.b.d.0.1.0.0.2.ip6.arpa.", "V6_DOC"),
];

// --- Real-CA DoT upstream reused from the accepted fixture shape ------------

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

struct Guard(JoinHandle<()>);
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

async fn dot_catalog() -> Catalog {
    let origin = Name::from_str("10.in-addr.arpa.").unwrap();
    let owner = Name::from_str("1.0.10.in-addr.arpa.").unwrap();
    let mut map = BTreeMap::new();
    let soa = Record::from_rdata(
        origin.clone(),
        3600,
        RData::SOA(SOA::new(
            origin.clone(),
            Name::from_str("nobody.invalid.").unwrap(),
            1,
            3600,
            1200,
            604800,
            10800,
        )),
    );
    map.insert(
        RrKey::new(origin.clone().into(), RecordType::SOA),
        soa.into(),
    );
    let ptr = Record::from_rdata(
        owner.clone(),
        60,
        RData::PTR(PTR(Name::from_str("dot.example.").unwrap())),
    );
    map.insert(RrKey::new(owner.into(), RecordType::PTR), ptr.into());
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
    let cert = cert_for(&["dns.reverse.test"]);
    let ca_pem = cert.ca_pem.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut server = Server::new(dot_catalog().await);
    server
        .register_tls_listener_with_tls_config(listener, RELEASE_TIMEOUT, tls_config(&cert))
        .unwrap();
    let handle = tokio::spawn(async move {
        let _ = server.block_until_done().await;
    });
    (port, ca_pem, Guard(handle))
}

// --- Durable fixture --------------------------------------------------------

struct Fixture {
    dir: PathBuf,
    config_path: PathBuf,
    state_path: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn fixture(name: &str, json: &str) -> Fixture {
    let serial = DIR_COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "vantyr-dns-private-reverse-{name}-{serial}-{}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    let config_path = dir.join("dns.json");
    let state_path = dir.join("state.json");
    fs::write(&config_path, json).unwrap();
    Fixture {
        dir,
        config_path,
        state_path,
    }
}

fn durable(st: &Fixture) -> DurableOptions {
    DurableOptions {
        state_path: st.state_path.clone(),
        worker_id: WORKER.to_owned(),
        config_path: Some(st.config_path.clone()),
        now: policy_stamp().parse::<DateTime<Utc>>().unwrap(),
        hooks: None,
    }
}

// --- Default guard: zero egress over UDP and TCP ----------------------------

#[tokio::test]
async fn default_guard_serves_locally_served_origins_with_zero_root_and_fallback_egress() {
    let root = CountedUpstream::start(Reply::Ptr("root-leak.example.")).await;
    let fallback = CountedUpstream::start(Reply::Ptr("fallback-leak.example.")).await;
    let mut extra = format!(
        r#","upstreams":["{}"],"upstream_fallback":{{"mode":"plain","upstreams":["{}"]}}"#,
        root.addr, fallback.addr
    );
    extra.push_str(no_cache());
    // No `private_reverse` block: omission is the enabled, empty, authoritative
    // default. Old bundles keep their exact bytes and digest.
    let old = config(0, &extra);
    let canonical = serde_json::to_string(&Config::parse(old.as_bytes()).unwrap()).unwrap();
    assert_eq!(
        serde_json::to_string(&Config::parse(canonical.as_bytes()).unwrap()).unwrap(),
        canonical,
        "an omitted private_reverse must round-trip byte-for-byte"
    );
    let worker = DnsServer::start(Config::parse(canonical.as_bytes()).unwrap())
        .await
        .unwrap();
    let addr = worker.bind_addr();
    assert!(
        !serde_json::to_string(&worker.local_config())
            .unwrap()
            .contains("private_reverse"),
        "the omitted field must stay omitted on serialisation"
    );

    for (origin, name) in REVERSES {
        let name = match *name {
            "V6_LINK_LOCAL" => v6_reverse("8.e.f"),
            "V6_DOC" => v6_reverse("8.b.d.0.1.0.0.2"),
            other => other.to_owned(),
        };
        for tcp in [false, true] {
            let negative = assert_queries(addr, &name, tcp).await;
            assert_negative(&negative, ResponseCode::NXDomain);
            assert_soa_shape(&negative, origin);
        }
        for tcp in [false, true] {
            let soa = if tcp {
                support::tcp_query(source(), addr, origin, RecordType::SOA).await
            } else {
                support::udp_query(source(), addr, origin, RecordType::SOA).await
            };
            assert_code(&soa, ResponseCode::NoError);
            assert_flags(&soa);
            assert_soa_shape(&soa, origin);

            let ns = if tcp {
                support::tcp_query(source(), addr, origin, RecordType::NS).await
            } else {
                support::udp_query(source(), addr, origin, RecordType::NS).await
            };
            assert_code(&ns, ResponseCode::NoError);
            assert_flags(&ns);
            assert!(
                ns.answers.iter().any(|record| matches!(
                    &record.data,
                    RData::NS(target) if target.0.to_string() == *origin
                )),
                "apex NS must name the zone apex: {origin}"
            );
        }
    }
    // The exact all-zero and leading-one 32-nibble origins are also guarded.
    for name in [zero_v6_reverse(), v6_reverse("0.0.0")] {
        let message = support::udp_query(source(), addr, &name, RecordType::PTR).await;
        assert_negative(&message, ResponseCode::NoError);
    }

    assert_eq!(root.queries(), 0, "default guard leaked to the root pool");
    assert_eq!(
        fallback.queries(),
        0,
        "default guard leaked to the fallback pool"
    );
    worker.stop().await;
}

#[tokio::test]
async fn mapped_client_source_selects_the_same_guard_and_policy() {
    let root = CountedUpstream::start(Reply::Ptr("root-leak.example.")).await;
    let mut extra = format!(r#","upstreams":["{}"]"#, root.addr);
    extra.push_str(no_cache());
    let json = with_bind(&config(0, &extra), "::ffff:127.0.0.1");
    let worker = DnsServer::start(Config::parse(json.as_bytes()).unwrap())
        .await
        .unwrap();
    let bound = worker.bind_addr();
    let dest = SocketAddr::new(mapped_bind(), bound.port());

    for (label, client_source, destination) in [
        (
            "native",
            source(),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), bound.port()),
        ),
        ("mapped", mapped_source(), dest),
    ] {
        let message = udp_query(
            client_source,
            destination,
            "1.0.10.in-addr.arpa.",
            RecordType::PTR,
        )
        .await;
        assert_negative(&message, ResponseCode::NXDomain);
        assert!(
            worker.observations().iter().any(|event| {
                event.allow
                    && event.device_id.is_some()
                    && vantyr_network_dns::config::normalize_ip(event.source_ip) == source()
            }),
            "{label} source did not select the mapped device's adult policy"
        );
    }
    let tcp = tcp_query(
        mapped_source(),
        dest,
        "1.0.127.in-addr.arpa.",
        RecordType::PTR,
    )
    .await;
    assert_negative(&tcp, ResponseCode::NXDomain);
    assert_eq!(root.queries(), 0, "mapped source leaked to the root pool");
    worker.stop().await;
}

// --- Public reverse and ancestor routes -------------------------------------

#[tokio::test]
async fn public_reverse_still_reaches_the_configured_root_pool() {
    let root = CountedUpstream::start(Reply::Ptr("root-answer.example.")).await;
    let fallback = CountedUpstream::start(Reply::Ptr("fallback-leak.example.")).await;
    let extra = format!(
        r#","upstreams":["{}"],"upstream_fallback":{{"mode":"plain","upstreams":["{}"]}}"#,
        root.addr, fallback.addr
    );
    let json = with_private(&config(0, &extra), private_config(true, empty_target()));
    let worker = DnsServer::start(Config::parse(json.as_bytes()).unwrap())
        .await
        .unwrap();

    for tcp in [false, true] {
        let message = assert_queries(worker.bind_addr(), "8.8.8.8.in-addr.arpa.", tcp).await;
        assert_code(&message, ResponseCode::NoError);
        assert!(message.answers.iter().any(|record| matches!(
            &record.data,
            RData::PTR(target) if target.0.to_string() == "root-answer.example."
        )));
    }
    assert!(root.queries() > 0, "public reverse did not reach root");
    assert_eq!(fallback.queries(), 0, "healthy root reached its fallback");
    worker.stop().await;
}

#[tokio::test]
async fn explicit_arpa_ancestor_route_cannot_override_the_private_guard() {
    let route = CountedUpstream::start(Reply::Ptr("route-leak.example.")).await;
    let root = CountedUpstream::start(Reply::Ptr("root-leak.example.")).await;
    let extra = format!(
        r#","upstreams":["{}"],"upstream_routes":[{{"suffix":"arpa.","target":{{"mode":"plain","upstreams":["{}"]}}}}]"#,
        root.addr, route.addr
    );
    let json = with_private(&config(0, &extra), private_config(true, empty_target()));
    let worker = DnsServer::start(Config::parse(json.as_bytes()).unwrap())
        .await
        .unwrap();
    let addr = worker.bind_addr();

    // The ancestor route is accepted, but the guard at the exact origin wins
    // longest-suffix selection for every locally served name.
    let guarded = assert_queries(addr, "1.0.10.in-addr.arpa.", false).await;
    assert_negative(&guarded, ResponseCode::NXDomain);
    let guarded_tcp = assert_queries(addr, "1.0.10.in-addr.arpa.", true).await;
    assert_negative(&guarded_tcp, ResponseCode::NXDomain);
    assert_eq!(route.queries(), 0, "guard was outranked by the arpa route");
    assert_eq!(root.queries(), 0, "guard leaked to the root pool");

    // A public reverse name has no guard and legitimately follows the route.
    let public = assert_queries(addr, "8.8.8.8.in-addr.arpa.", false).await;
    assert_code(&public, ResponseCode::NoError);
    assert!(
        route.queries() > 0,
        "public reverse did not reach the route"
    );
    worker.stop().await;
}

#[tokio::test]
async fn route_conflict_validation_tracks_the_guard_switch_before_a_listener_exists() {
    let base = config(0, "");
    for suffix in [
        "10.in-addr.arpa.",
        "1.0.10.in-addr.arpa.",
        "64.100.in-addr.arpa.",
        "d.f.ip6.arpa.",
    ] {
        let mut value: Value = serde_json::from_str(&base).unwrap();
        value["upstream_routes"] = json!([{
            "suffix": suffix,
            "target": {"mode": "plain", "upstreams": ["127.0.0.1:15399"]}
        }]);
        let plain = serde_json::to_string(&value).unwrap();
        // Omission and an explicit enabled block are both guard-on.
        assert!(
            Config::parse(plain.as_bytes()).is_err(),
            "guard-on default must reject a route at or below {suffix}"
        );
        let enabled = with_private(&plain, private_config(true, empty_target()));
        assert!(
            Config::parse(enabled.as_bytes()).is_err(),
            "explicitly enabled guard must reject a route at or below {suffix}"
        );
        // The deliberate opt-out restores the ordinary route space; no
        // automatic on-load repair or rewrite of the old bundle is involved.
        let disabled = with_private(&plain, private_config(false, empty_target()));
        assert!(
            Config::parse(disabled.as_bytes()).is_ok(),
            "explicit opt-out must permit a legacy reverse route at {suffix}"
        );
    }
    // An ancestor remains a legal ordinary route even with the guard on.
    let mut ancestor: Value = serde_json::from_str(&base).unwrap();
    ancestor["upstream_routes"] = json!([{
        "suffix": "in-addr.arpa.",
        "target": {"mode": "plain", "upstreams": ["127.0.0.1:15399"]}
    }]);
    assert!(
        Config::parse(serde_json::to_string(&ancestor).unwrap().as_bytes()).is_ok(),
        "an ancestor route must remain configurable"
    );
}

// --- Explicit local resolver opt-in -----------------------------------------

#[tokio::test]
async fn explicit_plaintext_local_resolver_receives_guarded_ptr_only() {
    let private = CountedUpstream::start(Reply::Ptr("private-answer.example.")).await;
    let root = CountedUpstream::start(Reply::Ptr("root-leak.example.")).await;
    let fallback = CountedUpstream::start(Reply::Ptr("fallback-leak.example.")).await;
    let mut extra = format!(
        r#","upstreams":["{}"],"upstream_fallback":{{"mode":"plain","upstreams":["{}"]}}"#,
        root.addr, fallback.addr
    );
    extra.push_str(no_cache());
    let json = with_private(
        &config(0, &extra),
        private_config(true, plain_target(&[private.addr])),
    );
    let worker = DnsServer::start(Config::parse(json.as_bytes()).unwrap())
        .await
        .unwrap();
    let addr = worker.bind_addr();
    let before = private.queries();

    for tcp in [false, true] {
        let message = assert_queries(addr, "1.0.10.in-addr.arpa.", tcp).await;
        assert_code(&message, ResponseCode::NoError);
        assert!(message.answers.iter().any(|record| matches!(
            &record.data,
            RData::PTR(target) if target.0.to_string() == "private-answer.example."
        )));
    }
    assert_eq!(
        private.queries() - before,
        2,
        "two guarded PTRs must be counted"
    );
    assert_eq!(root.queries(), 0, "guarded PTR leaked to root");
    assert_eq!(fallback.queries(), 0, "guarded PTR leaked to fallback");

    // An unguarded public reverse name keeps the ordinary root path.
    let public = assert_queries(addr, "8.8.8.8.in-addr.arpa.", false).await;
    assert_code(&public, ResponseCode::NoError);
    assert!(root.queries() > 0, "public reverse did not reach root");
    assert_eq!(
        private.queries() - before,
        2,
        "public reverse reached the private pool"
    );
    worker.stop().await;
}

#[tokio::test]
async fn per_zone_override_selects_a_local_resolver_for_one_guarded_zone_only() {
    let private = CountedUpstream::start(Reply::Ptr("zone-answer.example.")).await;
    let root = CountedUpstream::start(Reply::Ptr("root-leak.example.")).await;
    let mut extra = format!(r#","upstreams":["{}"]"#, root.addr);
    extra.push_str(no_cache());
    let block = private_with_zones(
        true,
        empty_target(),
        json!({"10.in-addr.arpa.": plain_target(&[private.addr])}),
    );
    let json = with_private(&config(0, &extra), block);
    let worker = DnsServer::start(Config::parse(json.as_bytes()).unwrap())
        .await
        .unwrap();
    let addr = worker.bind_addr();

    let overridden = assert_queries(addr, "1.0.10.in-addr.arpa.", false).await;
    assert_code(&overridden, ResponseCode::NoError);
    assert!(overridden.answers.iter().any(|record| matches!(
        &record.data,
        RData::PTR(target) if target.0.to_string() == "zone-answer.example."
    )));

    // Sibling guarded origins keep the global empty target with zero egress.
    for name in ["1.0.127.in-addr.arpa.".to_owned(), v6_reverse("8.e.f")] {
        let message = assert_queries(addr, &name, true).await;
        assert_negative(&message, ResponseCode::NXDomain);
    }
    assert_eq!(
        private.queries(),
        1,
        "override served more than its exact zone"
    );
    assert_eq!(root.queries(), 0, "guarded names leaked to root");
    worker.stop().await;
}

#[tokio::test]
async fn encrypted_local_resolver_fails_closed_without_any_root_or_fallback_egress() {
    let (dot_port, ca_pem, dot) = spawn_dot().await;
    let root = CountedUpstream::start(Reply::Ptr("root-leak.example.")).await;
    let fallback = CountedUpstream::start(Reply::Ptr("fallback-leak.example.")).await;
    let mut extra = format!(
        r#","upstreams":["{}"],"upstream_fallback":{{"mode":"plain","upstreams":["{}"]}}"#,
        root.addr, fallback.addr
    );
    extra.push_str(no_cache());

    let good = with_private(
        &config(0, &extra),
        private_config(
            true,
            json!({"mode":"encrypted","upstreams":[dot_spec(dot_port, "dns.reverse.test", &ca_pem)]}),
        ),
    );
    let trusted = DnsServer::start(Config::parse(good.as_bytes()).unwrap())
        .await
        .unwrap();
    let answer = assert_queries(trusted.bind_addr(), "1.0.10.in-addr.arpa.", false).await;
    assert_code(&answer, ResponseCode::NoError);
    assert!(answer.answers.iter().any(|record| matches!(
        &record.data,
        RData::PTR(target) if target.0.to_string() == "dot.example."
    )));
    trusted.stop().await;

    // Wrong verification identity: the TLS handshake fails, no plaintext or
    // root retry is attempted on either transport.
    let bad = with_private(
        &config(0, &extra),
        private_config(
            true,
            json!({"mode":"encrypted","upstreams":[dot_spec(dot_port, "wrong.reverse.test", &ca_pem)]}),
        ),
    );
    let untrusted = DnsServer::start(Config::parse(bad.as_bytes()).unwrap())
        .await
        .unwrap();
    for tcp in [false, true] {
        let message = assert_queries(untrusted.bind_addr(), "1.0.10.in-addr.arpa.", tcp).await;
        assert_code(&message, ResponseCode::ServFail);
        assert!(message.answers.is_empty());
    }
    assert_eq!(root.queries(), 0, "encrypted failure fell back to root");
    assert_eq!(fallback.queries(), 0, "encrypted failure used the fallback");
    untrusted.stop().await;
    drop(dot);
}

// --- Failure, precedence and disable semantics ------------------------------

#[tokio::test]
async fn private_resolver_failure_and_unparseable_names_never_reach_root_or_fallback() {
    let failing = CountedUpstream::start(Reply::Servfail).await;
    let root = CountedUpstream::start(Reply::Ptr("root-leak.example.")).await;
    let fallback = CountedUpstream::start(Reply::Ptr("fallback-leak.example.")).await;
    let mut extra = format!(
        r#","upstreams":["{}"],"upstream_fallback":{{"mode":"plain","upstreams":["{}"]}}"#,
        root.addr, fallback.addr
    );
    extra.push_str(no_cache());
    let json = with_private(
        &config(0, &extra),
        private_config(true, plain_target(&[failing.addr])),
    );
    let worker = DnsServer::start(Config::parse(json.as_bytes()).unwrap())
        .await
        .unwrap();
    let addr = worker.bind_addr();

    for tcp in [false, true] {
        let message = assert_queries(addr, "1.0.10.in-addr.arpa.", tcp).await;
        assert_code(&message, ResponseCode::ServFail);
    }
    // Terminal parse/containment failure inside the guard: no forwarder call,
    // no public answer, on both transports.
    for tcp in [false, true] {
        let message = assert_queries(addr, "gg.10.in-addr.arpa.", tcp).await;
        assert_code(&message, ResponseCode::NXDomain);
        assert!(message.answers.is_empty());
    }
    let before = failing.queries();
    let overlong = assert_queries(addr, "1.0.0.0.10.in-addr.arpa.", false).await;
    assert_code(&overlong, ResponseCode::NXDomain);
    assert_eq!(
        failing.queries(),
        before,
        "unparseable name reached the forwarder"
    );
    assert_eq!(root.queries(), 0, "guard failure leaked to root");
    assert_eq!(fallback.queries(), 0, "guard failure leaked to fallback");
    worker.stop().await;
}

#[tokio::test]
async fn denial_and_exact_rewrite_keep_their_precedence_inside_a_guarded_zone() {
    let root = CountedUpstream::start(Reply::Ptr("root-leak.example.")).await;
    let extra = format!(r#","upstreams":["{}"]"#, root.addr);
    let mut json = with_private(&config(0, &extra), private_config(true, empty_target()));
    let rewrite = json!({"rewrites":[{
        "type": "a", "name": "2.0.10.in-addr.arpa.", "ttl": 45, "addr": "192.0.2.40"
    }]});
    let mut value: Value = serde_json::from_str(&json).unwrap();
    value["rewrites"] = rewrite["rewrites"].clone();
    json = push_adult_rules(
        &serde_json::to_string(&value).unwrap(),
        &[json!({
            "effect": "deny",
            "match": {"type": "exact", "value": "3.0.10.in-addr.arpa"},
            "reason": "narrow reverse deny"
        })],
    );
    let worker = DnsServer::start(Config::parse(json.as_bytes()).unwrap())
        .await
        .unwrap();
    let addr = worker.bind_addr();

    // A household denial is decided before the catalog guard is consulted.
    let denied = assert_queries(addr, "3.0.10.in-addr.arpa.", false).await;
    assert_code(&denied, ResponseCode::NXDomain);
    assert!(denied.answers.is_empty());
    assert!(worker
        .observations()
        .iter()
        .any(|event| event.name == "3.0.10.in-addr.arpa."
            && !event.allow
            && event.device_id.is_some()));

    // An exact rewrite is served locally after the policy allow, with its TTL.
    for tcp in [false, true] {
        let rewritten = assert_a_queries(addr, "2.0.10.in-addr.arpa.", tcp).await;
        assert_code(&rewritten, ResponseCode::NoError);
        assert_eq!(
            addresses(&rewritten),
            vec![IpAddr::V4(Ipv4Addr::new(192, 0, 2, 40))]
        );
        assert!(rewritten.answers.iter().all(|record| record.ttl == 45));
    }
    // Other names under the same guard stay empty and local.
    let empty = assert_queries(addr, "4.0.10.in-addr.arpa.", true).await;
    assert_negative(&empty, ResponseCode::NXDomain);
    assert_eq!(root.queries(), 0, "guard zone leaked to root");
    worker.stop().await;
}

#[tokio::test]
async fn operator_zone_at_or_above_a_guard_origin_wins_without_egress() {
    let root = CountedUpstream::start(Reply::Ptr("root-leak.example.")).await;
    let extra = format!(r#","upstreams":["{}"]"#, root.addr);

    // Exact origin: the operator zone owns the namespace and the automatic
    // guard at that origin must not replace it. A more-specific local zone
    // still wins through normal longest-suffix selection.
    let mut exact: Value = serde_json::from_str(&config(0, &extra)).unwrap();
    exact["local_zones"]["10.in-addr.arpa."] = json!([
        {"type":"a","name":"child.10.in-addr.arpa.","ttl":60,"addr":"192.0.2.10"}
    ]);
    exact["local_zones"]["1.0.10.in-addr.arpa."] = json!([
        {"type":"a","name":"1.0.10.in-addr.arpa.","ttl":60,"addr":"192.0.2.11"}
    ]);
    let exact_worker = DnsServer::start(
        Config::parse(
            with_private(
                &serde_json::to_string(&exact).unwrap(),
                private_config(true, empty_target()),
            )
            .as_bytes(),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let descendant =
        assert_a_queries(exact_worker.bind_addr(), "1.0.10.in-addr.arpa.", false).await;
    assert_code(&descendant, ResponseCode::NoError);
    assert_eq!(
        addresses(&descendant),
        vec![IpAddr::V4(Ipv4Addr::new(192, 0, 2, 11))]
    );
    let owned = assert_queries(exact_worker.bind_addr(), "2.0.10.in-addr.arpa.", true).await;
    assert_code(&owned, ResponseCode::NXDomain);
    assert_eq!(root.queries(), 0, "operator zone leaked to root");
    exact_worker.stop().await;

    // Ancestor: an operator zone above every guard origin owns the namespace
    // below it, so no automatic guard is registered under that ancestor.
    let mut ancestor: Value = serde_json::from_str(&config(0, &extra)).unwrap();
    ancestor["local_zones"]["in-addr.arpa."] = json!([
        {"type":"a","name":"child.in-addr.arpa.","ttl":60,"addr":"192.0.2.12"}
    ]);
    let ancestor_worker = DnsServer::start(
        Config::parse(
            with_private(
                &serde_json::to_string(&ancestor).unwrap(),
                private_config(true, empty_target()),
            )
            .as_bytes(),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let owned = assert_queries(ancestor_worker.bind_addr(), "1.0.127.in-addr.arpa.", false).await;
    assert_code(&owned, ResponseCode::NXDomain);
    let local = assert_a_queries(ancestor_worker.bind_addr(), "child.in-addr.arpa.", true).await;
    assert_code(&local, ResponseCode::NoError);
    assert_eq!(
        addresses(&local),
        vec![IpAddr::V4(Ipv4Addr::new(192, 0, 2, 12))]
    );
    assert_eq!(root.queries(), 0, "operator ancestor leaked to root");
    ancestor_worker.stop().await;
}

#[tokio::test]
async fn disabled_private_reverse_restores_ordinary_root_routing() {
    let root = CountedUpstream::start(Reply::Ptr("root-answer.example.")).await;
    let extra = format!(r#","upstreams":["{}"]"#, root.addr);
    let json = with_private(&config(0, &extra), private_config(false, empty_target()));
    let worker = DnsServer::start(Config::parse(json.as_bytes()).unwrap())
        .await
        .unwrap();

    for tcp in [false, true] {
        let message = assert_queries(worker.bind_addr(), "1.0.10.in-addr.arpa.", tcp).await;
        assert_code(&message, ResponseCode::NoError);
        assert!(message.answers.iter().any(|record| matches!(
            &record.data,
            RData::PTR(target) if target.0.to_string() == "root-answer.example."
        )));
    }
    assert!(
        root.queries() > 0,
        "disabled mode did not restore root routing"
    );
    worker.stop().await;
}

#[tokio::test]
async fn disabled_private_reverse_restores_legacy_reverse_routes_and_fallback() {
    let primary = CountedUpstream::start(Reply::Ptr("legacy-primary.example.")).await;
    let fallback = CountedUpstream::start(Reply::Ptr("legacy-fallback.example.")).await;
    let root = CountedUpstream::start(Reply::Ptr("root-leak.example.")).await;
    let mut extra = format!(r#","upstreams":["{}"]"#, root.addr);
    extra.push_str(no_cache());
    let mut value: Value = serde_json::from_str(&config(0, &extra)).unwrap();
    value["upstream_routes"] = json!([{
        "suffix": "10.in-addr.arpa.",
        "target": {"mode": "plain", "upstreams": [primary.addr.to_string()]},
        "fallback": {"mode": "plain", "upstreams": [fallback.addr.to_string()]}
    }]);
    let json = with_private(
        &serde_json::to_string(&value).unwrap(),
        private_config(false, empty_target()),
    );
    let worker = DnsServer::start(Config::parse(json.as_bytes()).unwrap())
        .await
        .unwrap();
    let addr = worker.bind_addr();

    for tcp in [false, true] {
        let message = assert_queries(addr, "1.0.10.in-addr.arpa.", tcp).await;
        assert_code(&message, ResponseCode::NoError);
        assert!(message.answers.iter().any(|record| matches!(
            &record.data,
            RData::PTR(target) if target.0.to_string() == "legacy-primary.example."
        )));
    }
    assert!(primary.queries() > 0, "legacy route was not used");
    assert_eq!(fallback.queries(), 0, "healthy primary used its fallback");

    // The explicit fallback is still consulted when that legacy route's
    // primary is unreachable, and never returns to the public root pool.
    primary.abort_tasks();
    let recovered = assert_queries(addr, "1.0.10.in-addr.arpa.", false).await;
    assert_code(&recovered, ResponseCode::NoError);
    assert!(recovered.answers.iter().any(|record| matches!(
        &record.data,
        RData::PTR(target) if target.0.to_string() == "legacy-fallback.example."
    )));
    assert_eq!(root.queries(), 0, "legacy recovery leaked to root");
    worker.stop().await;
}

// --- Reload, restart, controller pull, self-loop, shared budget -------------

#[tokio::test]
async fn invalid_private_reverse_candidate_keeps_last_known_good_guard() {
    let root = CountedUpstream::start(Reply::Ptr("root-leak.example.")).await;
    let extra = format!(r#","upstreams":["{}"]"#, root.addr);
    let base = config(0, &extra);
    let st = fixture("invalid", &base);
    let worker = DnsServer::start_durable(durable(&st)).await.unwrap();
    let status = worker.status();
    let committed = fs::read(&st.state_path).unwrap();

    for block in [
        private_with_zones(
            true,
            empty_target(),
            json!({"8.8.8.8.in-addr.arpa.": {"mode": "empty"}}),
        ),
        private_with_zones(
            true,
            empty_target(),
            json!({"10.in-addr.arpa.": {"mode": "empty"}, "10.IN-ADDR.ARPA.": {"mode": "empty"}}),
        ),
        private_config(true, json!({"mode": "default"})),
        json!({"enabled": "yes", "target": {"mode": "empty"}}),
        private_config(
            true,
            json!({"mode": "plain", "upstreams": ["not-an-ip:53"]}),
        ),
    ] {
        let mut candidate: Value = serde_json::from_str(&base).unwrap();
        candidate["policy_revision"] = json!(8);
        candidate["private_reverse"] = block;
        let error = worker
            .reload(&serde_json::to_vec(&candidate).unwrap(), Utc::now())
            .expect_err("invalid candidate must be rejected before publication");
        assert!(
            matches!(error, ReloadError::InvalidConfig(_)),
            "unexpected error: {error}"
        );
        assert_eq!(worker.status(), status, "rejected candidate changed status");
        assert_eq!(
            fs::read(&st.state_path).unwrap(),
            committed,
            "rejected candidate changed durable bytes"
        );
    }
    let still_guarded = assert_queries(worker.bind_addr(), "1.0.10.in-addr.arpa.", false).await;
    assert_negative(&still_guarded, ResponseCode::NXDomain);
    assert_eq!(root.queries(), 0, "last-known-good guard was lost");
    worker.stop().await;
}

#[tokio::test]
async fn guard_survives_reload_controller_pull_and_durable_restart() {
    let private_upstream = CountedUpstream::start(Reply::Ptr("persisted-answer.example.")).await;
    let root = CountedUpstream::start(Reply::Ptr("root-leak.example.")).await;
    let old = config(0, &format!(r#","upstreams":["{}"]"#, root.addr));
    let st = fixture("durable", &old);
    let worker = DnsServer::start_durable(durable(&st)).await.unwrap();
    let addr = worker.bind_addr();
    assert_negative(
        &assert_queries(addr, "1.0.10.in-addr.arpa.", false).await,
        ResponseCode::NXDomain,
    );
    assert!(
        !serde_json::to_string(&worker.local_config())
            .unwrap()
            .contains("private_reverse"),
        "an old bundle must keep the omitted field on serialisation"
    );

    // Explicit opt-in on reload: the guard target, not the bind, is allowed to
    // change. The candidate is persisted in the one durable bundle.
    let mut candidate: Value = serde_json::from_str(&old).unwrap();
    candidate["policy_revision"] = json!(8);
    candidate["private_reverse"] = private_config(true, plain_target(&[private_upstream.addr]));
    worker
        .reload(&serde_json::to_vec(&candidate).unwrap(), Utc::now())
        .unwrap();
    let answered = assert_queries(addr, "1.0.10.in-addr.arpa.", false).await;
    assert_code(&answered, ResponseCode::NoError);
    assert_eq!(private_upstream.queries(), 1);

    // A controller pull compiles from the local base; the private policy must
    // travel with it rather than being silently dropped on the field-by-field
    // rebuild.
    let mut policy_config = worker.local_config();
    policy_config.policy_revision = 9;
    let policy = policy_config.policy_at(policy_stamp().parse().unwrap());
    assert!(matches!(
        worker.apply_controller_policy(&policy, Utc::now()).unwrap(),
        SyncCapability::AppliedLocally { revision: 9 }
    ));
    let pulled = assert_queries(addr, "1.0.168.192.in-addr.arpa.", true).await;
    assert_code(&pulled, ResponseCode::NoError);
    assert_eq!(
        private_upstream.queries(),
        2,
        "controller pull dropped the private target"
    );
    worker.stop().await;

    // An external change to the file config cannot roll the persisted bundle
    // back to the old omission on restart.
    let stale: Value = serde_json::from_str(&old).unwrap();
    fs::write(&st.config_path, serde_json::to_vec(&stale).unwrap()).unwrap();
    let restarted = DnsServer::start_durable(durable(&st)).await.unwrap();
    let from_restart = assert_queries(restarted.bind_addr(), "1.0.10.in-addr.arpa.", false).await;
    assert_code(&from_restart, ResponseCode::NoError);
    assert_eq!(
        private_upstream.queries(),
        3,
        "restart lost the persisted opt-in"
    );
    assert_eq!(
        root.queries(),
        0,
        "guarded names leaked to root across restart"
    );
    restarted.stop().await;
}

#[tokio::test]
async fn private_reverse_forwarder_self_loop_is_rejected_at_start_and_on_reload() {
    // Parse time, with an explicitly configured bind address.
    let base = config(15401, "");
    for target in [
        plain_target(&["127.0.0.1:15401".parse().unwrap()]),
        plain_target(&["[::ffff:127.0.0.1]:15401".parse().unwrap()]),
        json!({"mode":"encrypted","upstreams":[{
            "scheme":"dot", "bootstrap":"::ffff:127.0.0.1", "port":15401,
            "server_name":"dns.reverse.test"
        }]}),
    ] {
        let mut value: Value = serde_json::from_str(&base).unwrap();
        value["private_reverse"] = private_config(true, target);
        assert!(
            Config::parse(&serde_json::to_vec(&value).unwrap()).is_err(),
            "configured self-loop must be rejected before a listener exists"
        );
    }

    // Runtime, against the actual ephemeral bind, for the global target and a
    // zone override on both transports' ports.
    let st = fixture("self-loop", &config(0, ""));
    let worker = DnsServer::start_durable(durable(&st)).await.unwrap();
    let status = worker.status();
    let committed = fs::read(&st.state_path).unwrap();
    let bound = worker.bind_addr();
    let valid_ca = cert_for(&["dns.reverse.test"]).ca_pem;
    for (label, block) in [
        ("global-plain", private_config(true, plain_target(&[bound]))),
        (
            "global-mapped",
            private_config(
                true,
                plain_target(&[format!("[::ffff:127.0.0.1]:{}", bound.port())
                    .parse()
                    .unwrap()]),
            ),
        ),
        (
            "global-encrypted",
            private_config(
                true,
                json!({"mode":"encrypted","upstreams":[dot_spec(bound.port(), "dns.reverse.test", &valid_ca)]}),
            ),
        ),
        (
            "zone-plain",
            private_with_zones(
                true,
                empty_target(),
                json!({"10.in-addr.arpa.": plain_target(&[bound])}),
            ),
        ),
    ] {
        let mut candidate: Value = serde_json::from_str(&config(0, "")).unwrap();
        candidate["policy_revision"] = json!(8);
        candidate["private_reverse"] = block;
        let error = worker
            .reload(&serde_json::to_vec(&candidate).unwrap(), Utc::now())
            .expect_err("{label} self-loop must be rejected on reload");
        let text = error.to_string().to_ascii_lowercase();
        assert!(
            text.contains("points back")
                || text.contains("bound listener")
                || text.contains("self-loop"),
            "{label}: {error}"
        );
        assert_eq!(worker.status(), status);
        assert_eq!(fs::read(&st.state_path).unwrap(), committed);
    }
    worker.stop().await;
}

#[tokio::test]
async fn private_forwarders_join_the_one_budget_and_one_clear_handle() {
    let first = CountedUpstream::start(Reply::Ptr("shared-answer.example.")).await;
    let root = CountedUpstream::start(Reply::Ptr("root-leak.example.")).await;
    let mut extra = format!(r#","upstreams":["{}"]"#, root.addr);
    extra.push_str(r#","cache":{"max_entries":6},"upstream_selection":{"strategy":"user_provided_order","concurrency":1}"#);
    let json = with_private(
        &config(0, &extra),
        private_config(true, plain_target(&[first.addr])),
    );
    let worker = DnsServer::start(Config::parse(json.as_bytes()).unwrap())
        .await
        .unwrap();
    let addr = worker.bind_addr();
    let before = first.queries();

    // Two distinct guard origins share one global pool: the first upstream
    // serves both, over both transports, and the root pool sees neither.
    for name in ["1.0.10.in-addr.arpa.", "1.0.168.192.in-addr.arpa."] {
        for tcp in [false, true] {
            let message = assert_queries(addr, name, tcp).await;
            assert_code(&message, ResponseCode::NoError);
        }
    }
    assert_eq!(
        first.queries() - before,
        2,
        "each guard origin must populate one cached answer"
    );
    assert_eq!(root.queries(), 0, "shared private pool leaked to root");

    // One coherent clear covers that shared resolver: after the upstream dies
    // a cleared cache cannot answer from a warm entry.
    first.abort_tasks();
    worker.clear_cache();
    let message = assert_queries(addr, "1.0.10.in-addr.arpa.", false).await;
    assert_code(&message, ResponseCode::ServFail);
    assert!(message.answers.is_empty());
    worker.stop().await;
}

#[tokio::test]
async fn explicit_private_loopback_override_is_unsupported_without_public_egress() {
    let selected = CountedUpstream::start(Reply::Ptr("private-answer.example.")).await;
    let root = CountedUpstream::start(Reply::Ptr("root-leak.example.")).await;
    let extra = format!(r#","upstreams":["{}"]"#, root.addr);
    let json = with_private(
        &config(0, &extra),
        private_config(true, plain_target(&[selected.addr])),
    );
    let worker = DnsServer::start(Config::parse(json.as_bytes()).unwrap())
        .await
        .unwrap();
    for tcp in [false, true] {
        let message = assert_queries(worker.bind_addr(), "1.0.0.127.in-addr.arpa.", tcp).await;
        assert_code(&message, ResponseCode::NoError);
        assert!(message.answers.iter().any(|record| matches!(&record.data,
            RData::PTR(target) if target.0.to_string() == "localhost.")));
    }
    assert_eq!(
        selected.queries(),
        0,
        "maintained loopback answer was bypassed"
    );
    assert_eq!(root.queries(), 0);
    worker.stop().await;
}
