//! Source regressions for CAC-16 bounded bogus-answer CIDR matching.
//!
//! Every listener below is an ephemeral loopback UDP/TCP pair owned by the
//! test, every forwarded query is parsed and answered with maintained Hickory
//! message/typed-record APIs, and every background task is aborted on drop.
//! No host resolver, firewall, privileged port, real clock-driven sleep loop,
//! external network or on-disk fixture outside a unique RAII temp dir is used.
//!
//! Coverage limits, stated explicitly rather than claimed:
//!   * The maintained forwarder keeps only answer records from an upstream
//!     response before the handler sees it. Typed SVCB/HTTPS hint fixtures in
//!     authority/additional sections can be placed on the wire here, but the
//!     handler cannot observe them through the public server API. Direct
//!     typed-helper section evidence is therefore NOT claimed from this file;
//!     wire evidence is limited to the answer section.
//!   * `FilteringHandler::bogus_nxdomain_target` is crate-private, so an
//!     integration test cannot call it. No replacement wire codec or resolver
//!     is introduced to simulate the unobserved sections.
//!   * The management test checks only the public DTO shape; separate cases
//!     cover LOCAL durable reload. No actual management overlay/HTTPS delivery
//!     preservation claim is made.
//!   * These fixtures were authored, not executed, by the test worker.

mod support;

use std::collections::HashMap;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use hickory_server::proto::op::{
    Edns, Message, MessageType, Metadata, OpCode, Query, ResponseCode,
};
use hickory_server::proto::rr::rdata::svcb::{
    Alpn, EchConfigList, IpHint, Mandatory, SvcParamKey, SvcParamValue, Unknown,
};
use hickory_server::proto::rr::rdata::{A as AData, AAAA as AaaaData, HTTPS, SVCB};
use hickory_server::proto::rr::{Name, RData, Record, RecordType};
use serde_json::{json, Value};
use support::{assert_code, assert_flags, tcp_query, test_config, udp_query};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, UdpSocket};
use vantyr_network_dns::config::MAX_NAME_LEN;
use vantyr_network_dns::{
    CacheSettingsDto, Config, DecisionObservation, DnsEventDto, DnsServer, DurableOptions,
    EventQueue, ReloadError, MAX_BOGUS_NXDOMAIN_IPS,
};

const MAPPED_SOURCE: IpAddr = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2));
const MAX_LOGGED_UPSTREAM_QUERIES: usize = 4096;
const WORKER_ID: &str = "bogus-cidr-worker";

static DIR_SERIAL: AtomicU64 = AtomicU64::new(0);

fn policy_stamp() -> &'static str {
    static STAMP: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    STAMP.get_or_init(|| Utc::now().to_rfc3339()).as_str()
}

// --- RAII fixtures ----------------------------------------------------------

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
    let serial = DIR_SERIAL.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "vantyr-dns-bogus-cidr-{}-{name}-{serial}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    fs::create_dir(&dir).unwrap();
    Fixture {
        config: dir.join("dns.json"),
        state: dir.join("state.json"),
        dir,
    }
}

// --- Bounded, counted, owned loopback upstream ------------------------------

#[derive(Clone, Debug)]
struct QueryView {
    name: String,
}

#[derive(Default, Clone)]
struct ResponseSpec {
    answers: Vec<Record>,
    authorities: Vec<Record>,
    additionals: Vec<Record>,
}

struct CountedUpstream {
    addr: SocketAddr,
    queries: Arc<Mutex<Vec<QueryView>>>,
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
    fn count_for(&self, name: &str) -> usize {
        self.queries
            .lock()
            .unwrap()
            .iter()
            .filter(|view| view.name == name)
            .count()
    }
}

fn record_query(log: &Mutex<Vec<QueryView>>, view: QueryView) {
    let mut log = log.lock().unwrap();
    assert!(
        log.len() < MAX_LOGGED_UPSTREAM_QUERIES,
        "owned upstream query log overflow"
    );
    log.push(view);
}

fn view_request(request: &Message) -> QueryView {
    let question = request
        .queries
        .first()
        .expect("forwarded query carries one question");
    QueryView {
        name: question.name().to_string().to_ascii_lowercase(),
    }
}

fn answer_request(request: &Message, specs: &Mutex<HashMap<String, ResponseSpec>>) -> Message {
    let question = request
        .queries
        .first()
        .expect("forwarded query carries one question");
    let name = question.name().to_string().to_ascii_lowercase();
    let mut response = Message::new(request.metadata.id, MessageType::Response, OpCode::Query);
    response.metadata = Metadata::response_from_request(&request.metadata);
    response.metadata.response_code = ResponseCode::NoError;
    response.queries = request.queries.clone();
    let mut edns = Edns::new();
    edns.set_version(0);
    response.set_edns(edns);
    if let Some(spec) = specs.lock().unwrap().get(&name) {
        response.answers.extend(spec.answers.iter().cloned());
        response
            .authorities
            .extend(spec.authorities.iter().cloned());
        response
            .additionals
            .extend(spec.additionals.iter().cloned());
    }
    response
}

async fn read_exact_bounded<S: AsyncRead + Unpin>(stream: &mut S, buffer: &mut [u8]) -> bool {
    matches!(
        tokio::time::timeout(Duration::from_secs(6), stream.read_exact(buffer)).await,
        Ok(Ok(_))
    )
}

async fn spawn_upstream(specs: HashMap<String, ResponseSpec>) -> CountedUpstream {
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
            Err(error) => panic!("counted upstream TCP bind failed: {error}"),
        }
    }
    let (udp, tcp, addr) = pair.expect("no free UDP/TCP ephemeral pair after 32 attempts");
    let queries = Arc::new(Mutex::new(Vec::new()));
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
            let Ok(query) = Message::from_vec(&buffer[..len]) else {
                continue;
            };
            record_query(&udp_queries, view_request(&query));
            if let Ok(bytes) = answer_request(&query, &udp_specs).to_vec() {
                let _ = udp.send_to(&bytes, peer).await;
            }
        }
    });

    let tcp_queries = Arc::clone(&queries);
    let tcp_specs = Arc::clone(&specs);
    let tcp_task = tokio::spawn(async move {
        // Dropping this task drops the JoinSet, which aborts every connection.
        let mut connections = tokio::task::JoinSet::new();
        loop {
            while connections.try_join_next().is_some() {}
            let Ok((mut stream, _)) = tcp.accept().await else {
                break;
            };
            if connections.len() >= 32 {
                drop(stream);
                continue;
            }
            let queries = Arc::clone(&tcp_queries);
            let specs = Arc::clone(&tcp_specs);
            connections.spawn(async move {
                let _ = tokio::time::timeout(Duration::from_secs(6), async {
                    loop {
                        let mut prefix = [0u8; 2];
                        if !read_exact_bounded(&mut stream, &mut prefix).await {
                            break;
                        }
                        let length = u16::from_be_bytes(prefix) as usize;
                        if length > 4096 {
                            break;
                        }
                        let mut buffer = vec![0u8; length];
                        if !read_exact_bounded(&mut stream, &mut buffer).await {
                            break;
                        }
                        let Ok(query) = Message::from_vec(&buffer) else {
                            break;
                        };
                        record_query(&queries, view_request(&query));
                        let Ok(bytes) = answer_request(&query, &specs).to_vec() else {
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
                })
                .await;
            });
        }
    });

    CountedUpstream {
        addr,
        queries,
        tasks: vec![udp_task, tcp_task],
    }
}

// --- Config and durable helpers ---------------------------------------------

fn worker_config(upstream: SocketAddr, cache: Value, revision: u64) -> String {
    let mut value: Value = serde_json::from_str(&test_config(0, "")).unwrap();
    value["upstreams"] = json!([upstream.to_string()]);
    value["cache"] = cache;
    value["policy_revision"] = json!(revision);
    value.to_string()
}

fn durable_config(upstream: SocketAddr, cache: Value, revision: u64, published: &str) -> String {
    let mut value: Value = serde_json::from_str(&worker_config(upstream, cache, revision)).unwrap();
    value["policy_published_at"] = json!(published);
    value.to_string()
}

fn durable_options(st: &Fixture, now: DateTime<Utc>) -> DurableOptions {
    DurableOptions {
        state_path: st.state.clone(),
        worker_id: WORKER_ID.to_owned(),
        config_path: Some(st.config.clone()),
        now,
        hooks: None,
    }
}

// --- Typed record builders --------------------------------------------------

fn a_record(owner: &str, ip: Ipv4Addr) -> Record {
    Record::from_rdata(Name::from_str(owner).unwrap(), 60, RData::A(AData(ip)))
}

fn aaaa_record(owner: &str, ip: Ipv6Addr) -> Record {
    Record::from_rdata(
        Name::from_str(owner).unwrap(),
        60,
        RData::AAAA(AaaaData(ip)),
    )
}

fn hint_params(v4: &[Ipv4Addr], v6: &[Ipv6Addr]) -> Vec<(SvcParamKey, SvcParamValue)> {
    let mut params = Vec::new();
    if !v4.is_empty() {
        params.push((
            SvcParamKey::Ipv4Hint,
            SvcParamValue::Ipv4Hint(IpHint(v4.iter().copied().map(AData).collect())),
        ));
    }
    if !v6.is_empty() {
        params.push((
            SvcParamKey::Ipv6Hint,
            SvcParamValue::Ipv6Hint(IpHint(v6.iter().copied().map(AaaaData).collect())),
        ));
    }
    params
}

/// Keys emitted in increasing numeric order: alpn, port, ipv4hint, ech,
/// ipv6hint, private-use. Unrelated parameters must survive shaping untouched.
fn full_params(v4: &[Ipv4Addr], v6: &[Ipv6Addr]) -> Vec<(SvcParamKey, SvcParamValue)> {
    vec![
        (
            SvcParamKey::Alpn,
            SvcParamValue::Alpn(Alpn(vec!["h2".to_owned(), "http/1.1".to_owned()])),
        ),
        (SvcParamKey::Port, SvcParamValue::Port(8443)),
        (
            SvcParamKey::Ipv4Hint,
            SvcParamValue::Ipv4Hint(IpHint(v4.iter().copied().map(AData).collect())),
        ),
        (
            SvcParamKey::EchConfigList,
            SvcParamValue::EchConfigList(EchConfigList(vec![1, 2, 3])),
        ),
        (
            SvcParamKey::Ipv6Hint,
            SvcParamValue::Ipv6Hint(IpHint(v6.iter().copied().map(AaaaData).collect())),
        ),
        (
            SvcParamKey::Key(65280),
            SvcParamValue::Unknown(Unknown(vec![9, 8, 7])),
        ),
    ]
}

fn params_with_mandatory(
    v4: &[Ipv4Addr],
    v6: &[Ipv6Addr],
    mandatory: Vec<SvcParamKey>,
) -> Vec<(SvcParamKey, SvcParamValue)> {
    let mut values = vec![(
        SvcParamKey::Mandatory,
        SvcParamValue::Mandatory(Mandatory(mandatory)),
    )];
    values.extend(full_params(v4, v6));
    values
}

fn svcb_record(
    owner: &str,
    priority: u16,
    target: &str,
    params: Vec<(SvcParamKey, SvcParamValue)>,
) -> Record {
    Record::from_rdata(
        Name::from_str(owner).unwrap(),
        60,
        RData::SVCB(SVCB::new(priority, Name::from_str(target).unwrap(), params)),
    )
}

fn https_record(
    owner: &str,
    priority: u16,
    target: &str,
    params: Vec<(SvcParamKey, SvcParamValue)>,
) -> Record {
    Record::from_rdata(
        Name::from_str(owner).unwrap(),
        60,
        RData::HTTPS(HTTPS(SVCB::new(
            priority,
            Name::from_str(target).unwrap(),
            params,
        ))),
    )
}

fn svcb_of(data: &RData) -> Option<&SVCB> {
    match data {
        RData::SVCB(svcb) => Some(svcb),
        RData::HTTPS(https) => Some(&https.0),
        _ => None,
    }
}

fn hint_ips(message: &Message) -> Vec<IpAddr> {
    [&message.answers, &message.authorities, &message.additionals]
        .iter()
        .flat_map(|section| section.iter())
        .filter_map(|record| svcb_of(&record.data))
        .flat_map(|svcb| svcb.svc_params.iter())
        .flat_map(|(_, value)| match value {
            SvcParamValue::Ipv4Hint(IpHint(ips)) => {
                ips.iter().map(|ip| IpAddr::V4(ip.0)).collect::<Vec<_>>()
            }
            SvcParamValue::Ipv6Hint(IpHint(ips)) => {
                ips.iter().map(|ip| IpAddr::V6(ip.0)).collect::<Vec<_>>()
            }
            _ => Vec::new(),
        })
        .collect()
}

fn all_addresses(message: &Message) -> Vec<IpAddr> {
    [&message.answers, &message.authorities, &message.additionals]
        .iter()
        .flat_map(|section| section.iter())
        .filter_map(|record| match &record.data {
            RData::A(AData(ip)) => Some(IpAddr::V4(*ip)),
            RData::AAAA(AaaaData(ip)) => Some(IpAddr::V6(*ip)),
            _ => None,
        })
        .collect()
}

// --- Client query helpers ---------------------------------------------------

fn client_message(id: u16, name: &str, qtype: RecordType, do_bit: bool, payload: u16) -> Message {
    let mut message = Message::new(id, MessageType::Query, OpCode::Query);
    message.metadata.recursion_desired = true;
    message.metadata.checking_disabled = true;
    message.add_query(Query::query(Name::from_str(name).unwrap(), qtype));
    let mut edns = Edns::new();
    edns.set_dnssec_ok(do_bit);
    edns.set_max_payload(payload);
    edns.set_version(0);
    edns.flags_mut().z = 0x7fff;
    edns.options_mut()
        .insert(hickory_server::proto::rr::rdata::opt::EdnsOption::Unknown(
            65_200,
            vec![1, 2],
        ));
    message.set_edns(edns);
    message
}

async fn wire_query(server: SocketAddr, request: Message, tcp: bool) -> Message {
    tokio::time::timeout(Duration::from_secs(6), async {
        let bytes = request.to_vec().unwrap();
        if !tcp {
            let client = UdpSocket::bind(SocketAddr::new(MAPPED_SOURCE, 0))
                .await
                .unwrap();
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
            socket.bind(SocketAddr::new(MAPPED_SOURCE, 0)).unwrap();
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

async fn simple_query(server: &DnsServer, tcp: bool, name: &str, qtype: RecordType) -> Message {
    tokio::time::timeout(Duration::from_secs(6), async {
        if tcp {
            tcp_query(MAPPED_SOURCE, server.bind_addr(), name, qtype).await
        } else {
            udp_query(MAPPED_SOURCE, server.bind_addr(), name, qtype).await
        }
    })
    .await
    .expect("whole simple query timed out")
}

// --- Assertions -------------------------------------------------------------

fn assert_denied(message: &Message) {
    assert_code(message, ResponseCode::NXDomain);
    assert_flags(message);
    assert!(
        message.answers.is_empty()
            && message.authorities.is_empty()
            && message.additionals.is_empty(),
        "shaped denial leaked section records: {:?}",
        message
    );
    assert!(
        all_addresses(message).is_empty(),
        "shaped denial leaked A/AAAA data"
    );
    assert!(
        hint_ips(message).is_empty(),
        "shaped denial leaked SVCB/HTTPS hint data"
    );
}

fn assert_allowed(message: &Message) {
    assert_code(message, ResponseCode::NoError);
    assert_flags(message);
}

fn assert_header_preserved(response: &Message, request: &Message) {
    assert_eq!(
        response.metadata.id, request.metadata.id,
        "the original ID was replaced"
    );
    assert_eq!(
        response.queries, request.queries,
        "the question was replaced"
    );
    assert_eq!(response.message_type, MessageType::Response);
    assert_eq!(
        response.queries[0].name(),
        request.queries[0].name(),
        "the question name was replaced"
    );
    assert_eq!(
        response.queries[0].query_type(),
        request.queries[0].query_type(),
        "the question type was replaced"
    );
    assert!(
        response.metadata.recursion_desired,
        "RD was dropped on the shaped path"
    );
    assert!(
        response.metadata.checking_disabled,
        "CD was dropped on the shaped path"
    );
    let expected = request.edns.as_ref().expect("the request carries an OPT");
    let actual = response.edns.as_ref().expect("the response carries an OPT");
    assert_eq!(actual.version(), 0, "response OPT version is not zero");
    assert_eq!(actual.flags().z, 0, "reserved EDNS flags were echoed");
    assert_eq!(
        actual.flags().dnssec_ok,
        expected.flags().dnssec_ok,
        "client DO bit was not copied to the response"
    );
    assert_eq!(
        actual.max_payload(),
        expected.max_payload(),
        "client UDP payload was not echoed"
    );
    assert!(
        actual.options().as_ref().is_empty(),
        "unsupported client options were echoed"
    );
}

// A queue owned by the test records the final handler outcome only; no event
// client, reporting worker, HTTP sender or external endpoint is constructed.
async fn start_with_final_events(config: Config) -> (DnsServer, Arc<EventQueue>) {
    let events = Arc::new(EventQueue::new(256));
    let server = DnsServer::start_with_events(config, events.clone())
        .await
        .unwrap();
    (server, events)
}

async fn final_event(events: &EventQueue, name: &str) -> DnsEventDto {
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
                    "final bogus-answer event must record denial"
                );
                return event;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("owned final event did not arrive")
}

fn observation(server: &DnsServer, name: &str) -> DecisionObservation {
    server
        .observations()
        .into_iter()
        .rev()
        .find(|entry| entry.name == name)
        .unwrap_or_else(|| panic!("no observation for {name}"))
}

// --- 1. Parser/config boundaries: raw bytes and the literal-only accessor ---

#[test]
fn config_preserves_exact_and_cidr_input_strings_and_literal_accessor() {
    let literals = ["192.0.2.10", "2001:db8::10"];
    let cidrs = [
        "0.0.0.0/0",
        "::/0",
        "192.0.2.7/32",
        "2001:db8::7/128",
        "192.0.2.128/25",
        "192.0.2.129/24", // host bits are truncated for matching only, not rewritten
        "2001:db8:1::/48",
        "::ffff:192.0.2.0/120", // a mapped CIDR stays an IPv6 range
        "::192.0.2.0/120",      // a compatible CIDR stays an IPv6 range
    ];
    let mut all = literals.to_vec();
    all.extend_from_slice(&cidrs);
    let config = Config::parse(
        worker_config(
            "127.0.0.1:15353".parse().unwrap(),
            json!({ "bogus_nxdomain_ips": &all }),
            7,
        )
        .as_bytes(),
    )
    .unwrap();

    assert_eq!(
        config.cache.bogus_nxdomain_ips, all,
        "operator strings must survive verbatim"
    );
    let serialized = serde_json::to_value(&config).unwrap();
    assert_eq!(
        serialized["cache"]["bogus_nxdomain_ips"],
        json!(&all),
        "serialization must not expand a host-bit CIDR to a canonical network"
    );
    assert!(
        config
            .cache
            .bogus_nxdomain_ips
            .iter()
            .any(|raw| raw == "192.0.2.129/24"),
        "the truncation input string must be retained, not replaced"
    );

    // The legacy accessor stays literal-only: CIDRs are not returned by it and
    // it is not used as the enforcement selector.
    let literal_only = config.cache.bogus_ips();
    assert_eq!(literal_only.len(), literals.len());
    assert!(literal_only.contains(&"192.0.2.10".parse::<IpAddr>().unwrap()));
    assert!(literal_only.contains(&"2001:db8::10".parse::<IpAddr>().unwrap()));
    assert!(!literal_only.iter().any(|ip| ip.is_ipv6() && {
        let s = ip.to_string();
        s.starts_with("2001:db8:1:")
    }));

    let default_config = Config::parse(test_config(0, "").as_bytes()).unwrap();
    assert_eq!(
        default_config.cache,
        vantyr_network_dns::CacheConfig::default()
    );
    assert_eq!(
        serde_json::to_value(&default_config).unwrap()["cache"]["bogus_nxdomain_ips"],
        json!([]),
        "the default byte shape must be unchanged"
    );
}

#[test]
fn config_rejects_bad_prefixes_bad_syntax_overlong_entries_and_excess_counts() {
    let overlong = format!("192.0.2.1/24{}", "x".repeat(MAX_NAME_LEN));
    let invalid = [
        "192.0.2.1/33",
        "2001:db8::1/129",
        "192.0.2.1/",
        "192.0.2.1/abc",
        "192.0.2.1/24-25",
        "example.com",
        "::1%eth0",
        "http://192.0.2.1/24",
        "192.0.2.1/24 extra",
        overlong.as_str(),
    ];
    for raw in invalid {
        let json = worker_config(
            "127.0.0.1:15353".parse().unwrap(),
            json!({ "bogus_nxdomain_ips": [raw] }),
            7,
        );
        assert!(
            Config::parse(json.as_bytes()).is_err(),
            "invalid bogus entry was accepted: {raw}"
        );
    }

    let too_many: Vec<String> = (0..=MAX_BOGUS_NXDOMAIN_IPS)
        .map(|index| format!("192.0.2.{}/32", 1 + index % 200))
        .collect();
    let json = worker_config(
        "127.0.0.1:15353".parse().unwrap(),
        json!({ "bogus_nxdomain_ips": too_many }),
        7,
    );
    assert!(
        Config::parse(json.as_bytes()).is_err(),
        "a {}-entry list must be rejected",
        MAX_BOGUS_NXDOMAIN_IPS + 1
    );

    let at_cap: Vec<String> = (0..MAX_BOGUS_NXDOMAIN_IPS)
        .map(|index| format!("192.0.2.{}/32", index))
        .collect();
    let json = worker_config(
        "127.0.0.1:15353".parse().unwrap(),
        json!({ "bogus_nxdomain_ips": at_cap }),
        7,
    );
    assert!(
        Config::parse(json.as_bytes()).is_ok(),
        "exactly {} entries must remain valid",
        MAX_BOGUS_NXDOMAIN_IPS
    );

    // Overlap and exact duplicates remain bounded OR semantics, never a new
    // rejection of an old exact-duplicate configuration.
    let json = worker_config(
        "127.0.0.1:15353".parse().unwrap(),
        json!({ "bogus_nxdomain_ips": ["192.0.2.1", "192.0.2.1", "192.0.2.0/24"] }),
        7,
    );
    assert!(Config::parse(json.as_bytes()).is_ok());
}

// --- 2. Wire boundary: inside / network / end vs adjacent outside -----------

#[tokio::test]
async fn cidr_inside_network_end_and_adjacent_outside_over_udp_and_tcp() {
    let cases = [
        ("inside.cidr.test.", Ipv4Addr::new(192, 0, 2, 200), true),
        ("network.cidr.test.", Ipv4Addr::new(192, 0, 2, 128), true),
        ("end.cidr.test.", Ipv4Addr::new(192, 0, 2, 255), true),
        (
            "outside-below.cidr.test.",
            Ipv4Addr::new(192, 0, 2, 127),
            false,
        ),
        (
            "outside-next.cidr.test.",
            Ipv4Addr::new(192, 0, 3, 0),
            false,
        ),
    ];
    let mut specs = HashMap::new();
    for (name, ip, _) in cases {
        specs.insert(
            name.to_owned(),
            ResponseSpec {
                answers: vec![a_record(name, ip)],
                ..ResponseSpec::default()
            },
        );
    }
    let upstream = spawn_upstream(specs).await;
    let config = Config::parse(
        worker_config(
            upstream.addr,
            json!({ "bogus_nxdomain_ips": ["192.0.2.128/25"] }),
            7,
        )
        .as_bytes(),
    )
    .unwrap();
    let (server, events) = start_with_final_events(config).await;

    for tcp in [false, true] {
        for (name, ip, inside) in cases {
            let response = simple_query(&server, tcp, name, RecordType::A).await;
            if inside {
                assert_denied(&response);
                assert_eq!(
                    final_event(&events, name).await.reason_code,
                    "bogus_answer_ip",
                    "{name} must be shaped by the CIDR seam"
                );
            } else {
                assert_allowed(&response);
                assert_eq!(
                    support::addresses(&response),
                    vec![IpAddr::V4(ip)],
                    "{name} is adjacent outside the CIDR and must keep its genuine answer"
                );
            }
        }
    }
    for (name, _, _) in cases {
        assert_eq!(
            upstream.count_for(name),
            1,
            "the second transport query must reuse the cached origin answer"
        );
    }
    server.stop().await;

    let v6_cases = [
        ("v6-network.cidr.test.", "2001:db8::4", true),
        ("v6-inside.cidr.test.", "2001:db8::5", true),
        ("v6-end.cidr.test.", "2001:db8::7", true),
        ("v6-below.cidr.test.", "2001:db8::3", false),
        ("v6-above.cidr.test.", "2001:db8::8", false),
    ];
    let specs = v6_cases
        .iter()
        .map(|(name, ip, _)| {
            (
                (*name).to_owned(),
                ResponseSpec {
                    answers: vec![aaaa_record(name, ip.parse().unwrap())],
                    ..ResponseSpec::default()
                },
            )
        })
        .collect();
    let v6_upstream = spawn_upstream(specs).await;
    let (v6, v6_events) = start_with_final_events(
        Config::parse(
            worker_config(
                v6_upstream.addr,
                json!({"bogus_nxdomain_ips":["2001:db8::5/126"]}),
                7,
            )
            .as_bytes(),
        )
        .unwrap(),
    )
    .await;
    for tcp in [false, true] {
        for do_bit in [false, true] {
            for (index, (name, ip, inside)) in v6_cases.iter().enumerate() {
                let request =
                    client_message(0x4200 + index as u16, name, RecordType::AAAA, do_bit, 1232);
                let answer = wire_query(v6.bind_addr(), request.clone(), tcp).await;
                if *inside {
                    assert_denied(&answer);
                    assert_eq!(
                        final_event(&v6_events, name).await.reason_code,
                        "bogus_answer_ip"
                    );
                } else {
                    assert_allowed(&answer);
                    assert_eq!(
                        support::addresses(&answer),
                        vec![ip.parse::<IpAddr>().unwrap()]
                    );
                }
                assert_header_preserved(&answer, &request);
            }
        }
    }
    for (name, _, _) in v6_cases {
        assert_eq!(
            v6_upstream.count_for(name),
            1,
            "IPv6 warm queries re-fetched their origin"
        );
    }
    v6.stop().await;
}

#[tokio::test]
async fn exact_legacy_controls_and_default_keep_genuine_answers_on_both_transports() {
    let specs = HashMap::from([
        (
            "exact.cidr.test.".to_owned(),
            ResponseSpec {
                answers: vec![a_record("exact.cidr.test.", Ipv4Addr::new(192, 0, 2, 30))],
                ..ResponseSpec::default()
            },
        ),
        (
            "neighbor.cidr.test.".to_owned(),
            ResponseSpec {
                answers: vec![a_record(
                    "neighbor.cidr.test.",
                    Ipv4Addr::new(192, 0, 2, 31),
                )],
                ..ResponseSpec::default()
            },
        ),
    ]);
    let upstream = spawn_upstream(specs).await;

    let exact = DnsServer::start(
        Config::parse(
            worker_config(
                upstream.addr,
                json!({ "bogus_nxdomain_ips": ["192.0.2.30"] }),
                7,
            )
            .as_bytes(),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    for tcp in [false, true] {
        assert_denied(&simple_query(&exact, tcp, "exact.cidr.test.", RecordType::A).await);
        let neighbor = simple_query(&exact, tcp, "neighbor.cidr.test.", RecordType::A).await;
        assert_allowed(&neighbor);
        assert_eq!(
            support::addresses(&neighbor),
            vec![IpAddr::V4(Ipv4Addr::new(192, 0, 2, 31))]
        );
    }
    exact.stop().await;

    let default_server = DnsServer::start(
        Config::parse(worker_config(upstream.addr, json!({}), 7).as_bytes()).unwrap(),
    )
    .await
    .unwrap();
    for tcp in [false, true] {
        for (name, ip) in [
            ("exact.cidr.test.", Ipv4Addr::new(192, 0, 2, 30)),
            ("neighbor.cidr.test.", Ipv4Addr::new(192, 0, 2, 31)),
        ] {
            let response = simple_query(&default_server, tcp, name, RecordType::A).await;
            assert_allowed(&response);
            assert_eq!(support::addresses(&response), vec![IpAddr::V4(ip)]);
        }
    }
    default_server.stop().await;
    assert_eq!(
        upstream.count_for("exact.cidr.test."),
        2,
        "one fresh origin query per server; the other transport is a cache hit"
    );
    assert_eq!(upstream.count_for("neighbor.cidr.test."), 2);
}

// --- 3. Fresh then warm cache: observed origin counts prove reuse -----------

#[tokio::test]
async fn fresh_then_warm_queries_show_the_same_cidr_filtering_with_origin_counts() {
    let cases = [
        ("warm-in-u-do1.cidr.test.", true, false, true),
        ("warm-in-u-do0.cidr.test.", true, false, false),
        ("warm-in-t-do1.cidr.test.", true, true, true),
        ("warm-in-t-do0.cidr.test.", true, true, false),
        ("warm-out-u-do1.cidr.test.", false, false, true),
        ("warm-out-u-do0.cidr.test.", false, false, false),
        ("warm-out-t-do1.cidr.test.", false, true, true),
        ("warm-out-t-do0.cidr.test.", false, true, false),
    ];
    let mut specs = HashMap::new();
    for (name, inside, _, _) in cases {
        let ip = if inside {
            Ipv4Addr::new(192, 0, 2, 200)
        } else {
            Ipv4Addr::new(192, 0, 2, 127)
        };
        specs.insert(
            name.to_owned(),
            ResponseSpec {
                answers: vec![a_record(name, ip)],
                ..ResponseSpec::default()
            },
        );
    }
    let upstream = spawn_upstream(specs).await;
    let server = DnsServer::start(
        Config::parse(
            worker_config(
                upstream.addr,
                json!({ "max_entries": 32, "bogus_nxdomain_ips": ["192.0.2.128/25"] }),
                7,
            )
            .as_bytes(),
        )
        .unwrap(),
    )
    .await
    .unwrap();

    for (index, (name, inside, tcp, do_bit)) in cases.iter().copied().enumerate() {
        let id = 0x5000 + index as u16;
        let request = client_message(id, name, RecordType::A, do_bit, 1232);
        assert_eq!(upstream.count_for(name), 0, "{name} was pre-cached");
        let fresh = wire_query(server.bind_addr(), request.clone(), tcp).await;
        assert_eq!(upstream.count_for(name), 1, "{name} did not reach upstream");
        if inside {
            assert_denied(&fresh);
        } else {
            assert_allowed(&fresh);
        }
        assert_header_preserved(&fresh, &request);

        // A different DO value on the warm request exercises the accepted OPT
        // normalization while the cached origin answer is reused.
        let warm_request = client_message(id, name, RecordType::A, !do_bit, 4096);
        let warm = wire_query(server.bind_addr(), warm_request.clone(), tcp).await;
        assert_eq!(
            upstream.count_for(name),
            1,
            "{name} was re-fetched instead of using the cache"
        );
        if inside {
            assert_denied(&warm);
        } else {
            assert_allowed(&warm);
        }
        assert_header_preserved(&warm, &warm_request);
    }
    server.stop().await;
    // Origin counters establish reuse. Upstream CD/DO/transport behavior is
    // independent of the client response-metadata contract and is not inferred.
}

// --- 4. Header + typed-data clearing on the shaped path ---------------------

#[tokio::test]
async fn cidr_denial_clears_addresses_and_hints_and_preserves_header_metadata() {
    let clean_v4 = Ipv4Addr::new(192, 0, 2, 10);
    let clean_v6 = Ipv6Addr::from_str("2001:db8::10").unwrap();
    let bogus_v4 = Ipv4Addr::new(192, 0, 2, 200);
    let bogus_v6 = Ipv6Addr::from_str("2001:db8:1::66").unwrap();
    let specs = HashMap::from([
        (
            "hint-v4.cidr.test.".to_owned(),
            ResponseSpec {
                answers: vec![
                    a_record("hint-v4.cidr.test.", clean_v4),
                    svcb_record(
                        "hint-v4.cidr.test.",
                        1,
                        ".",
                        full_params(&[clean_v4, bogus_v4], &[clean_v6]),
                    ),
                ],
                ..ResponseSpec::default()
            },
        ),
        (
            "hint-v6.cidr.test.".to_owned(),
            ResponseSpec {
                answers: vec![https_record(
                    "hint-v6.cidr.test.",
                    1,
                    ".",
                    full_params(&[clean_v4], &[clean_v6, bogus_v6]),
                )],
                ..ResponseSpec::default()
            },
        ),
        (
            "hint-only.cidr.test.".to_owned(),
            ResponseSpec {
                answers: vec![svcb_record(
                    "hint-only.cidr.test.",
                    1,
                    ".",
                    hint_params(&[], &[bogus_v6]),
                )],
                ..ResponseSpec::default()
            },
        ),
    ]);
    let upstream = spawn_upstream(specs).await;
    let (server, events) = start_with_final_events(
        Config::parse(
            worker_config(
                upstream.addr,
                json!({ "bogus_nxdomain_ips": ["192.0.2.128/25", "2001:db8:1::/48"] }),
                7,
            )
            .as_bytes(),
        )
        .unwrap(),
    )
    .await;

    for (index, name) in [
        "hint-v4.cidr.test.",
        "hint-v6.cidr.test.",
        "hint-only.cidr.test.",
    ]
    .iter()
    .enumerate()
    {
        for tcp in [false, true] {
            for do_bit in [true, false] {
                let id = 0x6000u16 + index as u16 + if tcp { 0x0100u16 } else { 0u16 };
                let qtype = if *name == "hint-v6.cidr.test." {
                    RecordType::HTTPS
                } else {
                    RecordType::SVCB
                };
                let request = client_message(id, name, qtype, do_bit, 1232);
                let response = wire_query(server.bind_addr(), request.clone(), tcp).await;
                assert_denied(&response);
                assert_header_preserved(&response, &request);
            }
        }
        assert_eq!(
            final_event(&events, name).await.reason_code,
            "bogus_answer_ip"
        );
    }
    // The maintained forwarder keeps only answer records, so this wire coverage
    // is deliberately limited to the answer section; no authority/additional
    // branch is claimed here.
    server.stop().await;
}

// --- 5. IPv6 range matches before disable_ipv6; clean strip repairs mandatory

#[tokio::test]
async fn ipv6_cidr_matches_before_disable_ipv6_and_clean_hints_strip_with_mandatory() {
    let clean_v4 = Ipv4Addr::new(192, 0, 2, 20);
    let clean_v6 = Ipv6Addr::from_str("2001:db8:9::10").unwrap();
    let bogus_v6 = Ipv6Addr::from_str("2001:db8:1::66").unwrap();
    let mandatory_keys = vec![
        SvcParamKey::Alpn,
        SvcParamKey::Ipv6Hint,
        SvcParamKey::Key(65280),
    ];
    let specs = HashMap::from([
        (
            "v6-in.cidr.test.".to_owned(),
            ResponseSpec {
                answers: vec![
                    aaaa_record("v6-in.cidr.test.", bogus_v6),
                    svcb_record(
                        "v6-in.cidr.test.",
                        1,
                        ".",
                        full_params(&[clean_v4], &[bogus_v6]),
                    ),
                ],
                ..ResponseSpec::default()
            },
        ),
        (
            "v6-hint-only.cidr.test.".to_owned(),
            ResponseSpec {
                answers: vec![svcb_record(
                    "v6-hint-only.cidr.test.",
                    1,
                    ".",
                    hint_params(&[], &[bogus_v6]),
                )],
                ..ResponseSpec::default()
            },
        ),
        (
            "v6-https-only.cidr.test.".to_owned(),
            ResponseSpec {
                answers: vec![https_record(
                    "v6-https-only.cidr.test.",
                    1,
                    ".",
                    hint_params(&[], &[bogus_v6]),
                )],
                ..ResponseSpec::default()
            },
        ),
        (
            "v6-clean.cidr.test.".to_owned(),
            ResponseSpec {
                answers: vec![
                    svcb_record(
                        "v6-clean.cidr.test.",
                        1,
                        "svc.cidr.test.",
                        params_with_mandatory(&[clean_v4], &[clean_v6], mandatory_keys.clone()),
                    ),
                    https_record(
                        "v6-clean.cidr.test.",
                        2,
                        ".",
                        params_with_mandatory(&[clean_v4], &[clean_v6], mandatory_keys.clone()),
                    ),
                ],
                authorities: vec![aaaa_record("v6-clean.cidr.test.", clean_v6)],
                additionals: vec![aaaa_record("v6-clean.cidr.test.", clean_v6)],
            },
        ),
    ]);
    let upstream = spawn_upstream(specs).await;
    let (server, events) = start_with_final_events(
        Config::parse(
            worker_config(
                upstream.addr,
                json!({
                    "bogus_nxdomain_ips": ["2001:db8:1::/48"],
                    "disable_ipv6": true
                }),
                7,
            )
            .as_bytes(),
        )
        .unwrap(),
    )
    .await;

    for tcp in [false, true] {
        for (name, qtype) in [
            ("v6-in.cidr.test.", RecordType::AAAA),
            ("v6-hint-only.cidr.test.", RecordType::SVCB),
            ("v6-https-only.cidr.test.", RecordType::HTTPS),
        ] {
            let denied = simple_query(&server, tcp, name, qtype).await;
            assert_denied(&denied);
            assert_eq!(
                final_event(&events, name).await.reason_code,
                "bogus_answer_ip",
                "each IPv6 address/hint form must be matched before stripping"
            );
        }

        let clean = simple_query(&server, tcp, "v6-clean.cidr.test.", RecordType::SVCB).await;
        assert_allowed(&clean);
        for section in [&clean.answers, &clean.authorities, &clean.additionals] {
            assert!(
                section
                    .iter()
                    .all(|record| !matches!(&record.data, RData::AAAA(_))),
                "clean IPv6 data must still be stripped"
            );
        }
        assert_eq!(clean.answers.len(), 2);
        for record in &clean.answers {
            let svcb = svcb_of(&record.data).expect("typed SVCB/HTTPS answer survived");
            assert_eq!(record.name, Name::from_str("v6-clean.cidr.test.").unwrap());
            assert_eq!(record.ttl, 60);
            let expected_priority = if matches!(&record.data, RData::SVCB(_)) {
                1
            } else {
                2
            };
            let expected_target = if expected_priority == 1 {
                "svc.cidr.test."
            } else {
                "."
            };
            assert_eq!(svcb.svc_priority, expected_priority);
            assert_eq!(svcb.target_name, Name::from_str(expected_target).unwrap());
            let expected_params: Vec<_> = params_with_mandatory(
                &[clean_v4],
                &[clean_v6],
                vec![SvcParamKey::Alpn, SvcParamKey::Key(65280)],
            )
            .into_iter()
            .filter(|(key, _)| *key != SvcParamKey::Ipv6Hint)
            .collect();
            assert_eq!(
                svcb.svc_params, expected_params,
                "unrelated parameter values changed"
            );
            assert!(
                svcb.svc_params
                    .iter()
                    .all(|(key, _)| *key != SvcParamKey::Ipv6Hint),
                "clean ipv6hint must be removed"
            );
            let mandatory = svcb
                .svc_params
                .iter()
                .find_map(|(key, value)| match value {
                    SvcParamValue::Mandatory(list) if *key == SvcParamKey::Mandatory => {
                        Some(list.0.clone())
                    }
                    _ => None,
                })
                .expect("mandatory param is retained when other keys remain");
            assert_eq!(
                mandatory,
                vec![SvcParamKey::Alpn, SvcParamKey::Key(65280)],
                "mandatory must lose only the ipv6hint reference"
            );
            assert!(
                svcb.svc_params
                    .iter()
                    .any(|(key, _)| *key == SvcParamKey::Ipv4Hint),
                "related IPv4 params must survive"
            );
            assert!(
                svcb.svc_params
                    .iter()
                    .any(|(key, _)| *key == SvcParamKey::Key(65280)),
                "unrelated private-use params must survive"
            );
        }
    }
    server.stop().await;
}

// --- 6. Family-distinct v4 / v6 / mapped / compatible ranges ----------------

#[tokio::test]
async fn family_distinct_v4_v6_mapped_and_compatible_ranges_never_cross_match() {
    let v4 = Ipv4Addr::new(192, 0, 2, 30);
    let mapped_v6 = Ipv6Addr::from_str("::ffff:192.0.2.30").unwrap();
    let compatible_v6 = Ipv6Addr::from_str("::192.0.2.30").unwrap();
    let native_v6 = Ipv6Addr::from_str("2001:db8:1::30").unwrap();
    let specs = HashMap::from([
        (
            "v4-a.cidr.test.".to_owned(),
            ResponseSpec {
                answers: vec![a_record("v4-a.cidr.test.", v4)],
                ..ResponseSpec::default()
            },
        ),
        (
            "v4-hint.cidr.test.".to_owned(),
            ResponseSpec {
                answers: vec![svcb_record(
                    "v4-hint.cidr.test.",
                    1,
                    ".",
                    hint_params(&[v4], &[]),
                )],
                ..ResponseSpec::default()
            },
        ),
        (
            "mapped-v6-hint.cidr.test.".to_owned(),
            ResponseSpec {
                answers: vec![svcb_record(
                    "mapped-v6-hint.cidr.test.",
                    1,
                    ".",
                    hint_params(&[], &[mapped_v6]),
                )],
                ..ResponseSpec::default()
            },
        ),
        (
            "compat-v6-hint.cidr.test.".to_owned(),
            ResponseSpec {
                answers: vec![svcb_record(
                    "compat-v6-hint.cidr.test.",
                    1,
                    ".",
                    hint_params(&[], &[compatible_v6]),
                )],
                ..ResponseSpec::default()
            },
        ),
        (
            "native-v6-hint.cidr.test.".to_owned(),
            ResponseSpec {
                answers: vec![https_record(
                    "native-v6-hint.cidr.test.",
                    1,
                    ".",
                    hint_params(&[], &[native_v6]),
                )],
                ..ResponseSpec::default()
            },
        ),
    ]);
    let upstream = spawn_upstream(specs).await;

    let scenarios: [(&str, &[&str], &[&str]); 4] = [
        (
            "192.0.2.0/24",
            &["v4-a.cidr.test.", "v4-hint.cidr.test."],
            &[
                "mapped-v6-hint.cidr.test.",
                "compat-v6-hint.cidr.test.",
                "native-v6-hint.cidr.test.",
            ],
        ),
        (
            "2001:db8:1::/48",
            &["native-v6-hint.cidr.test."],
            &[
                "v4-a.cidr.test.",
                "v4-hint.cidr.test.",
                "mapped-v6-hint.cidr.test.",
                "compat-v6-hint.cidr.test.",
            ],
        ),
        (
            "::ffff:192.0.2.0/120",
            &["mapped-v6-hint.cidr.test."],
            &[
                "v4-a.cidr.test.",
                "v4-hint.cidr.test.",
                "compat-v6-hint.cidr.test.",
                "native-v6-hint.cidr.test.",
            ],
        ),
        (
            "::192.0.2.0/120",
            &["compat-v6-hint.cidr.test."],
            &[
                "v4-a.cidr.test.",
                "v4-hint.cidr.test.",
                "mapped-v6-hint.cidr.test.",
                "native-v6-hint.cidr.test.",
            ],
        ),
    ];

    for (range, denied_names, allowed_names) in scenarios {
        let server = DnsServer::start(
            Config::parse(
                worker_config(upstream.addr, json!({ "bogus_nxdomain_ips": [range] }), 7)
                    .as_bytes(),
            )
            .unwrap(),
        )
        .await
        .unwrap();
        for tcp in [false, true] {
            for name in denied_names {
                let qtype = if *name == "v4-a.cidr.test." {
                    RecordType::A
                } else if *name == "native-v6-hint.cidr.test." {
                    RecordType::HTTPS
                } else {
                    RecordType::SVCB
                };
                assert_denied(&simple_query(&server, tcp, name, qtype).await);
            }
            for name in allowed_names {
                let qtype = if *name == "v4-a.cidr.test." {
                    RecordType::A
                } else if *name == "native-v6-hint.cidr.test." {
                    RecordType::HTTPS
                } else {
                    RecordType::SVCB
                };
                assert_allowed(&simple_query(&server, tcp, name, qtype).await);
            }
        }
        server.stop().await;
    }
}

// --- 7. SVCB/HTTPS matrix, alias precedence and policy ordering -------------

#[tokio::test]
async fn svcb_https_hint_matrix_and_alias_policy_precedence() {
    let clean_v4 = Ipv4Addr::new(192, 0, 2, 10);
    let clean_v6 = Ipv6Addr::from_str("2001:db8::10").unwrap();
    let bogus_v4 = Ipv4Addr::new(192, 0, 2, 200);
    let bogus_v6 = Ipv6Addr::from_str("2001:db8:1::66").unwrap();
    let mut specs = HashMap::new();
    specs.insert(
        "svcb-v4.cidr.test.".to_owned(),
        ResponseSpec {
            answers: vec![svcb_record(
                "svcb-v4.cidr.test.",
                1,
                ".",
                full_params(&[clean_v4, bogus_v4], &[clean_v6]),
            )],
            ..ResponseSpec::default()
        },
    );
    specs.insert(
        "https-v6.cidr.test.".to_owned(),
        ResponseSpec {
            answers: vec![https_record(
                "https-v6.cidr.test.",
                1,
                ".",
                full_params(&[clean_v4], &[clean_v6, bogus_v6]),
            )],
            ..ResponseSpec::default()
        },
    );
    specs.insert(
        "alias-precedence.cidr.test.".to_owned(),
        ResponseSpec {
            answers: vec![svcb_record(
                "alias-precedence.cidr.test.",
                0,
                "policy-only.cidr.test.",
                full_params(&[clean_v4, bogus_v4], &[clean_v6]),
            )],
            ..ResponseSpec::default()
        },
    );
    specs.insert(
        "unrelated.cidr.test.".to_owned(),
        ResponseSpec {
            answers: vec![svcb_record(
                "unrelated.cidr.test.",
                1,
                "svc.cidr.test.",
                full_params(&[clean_v4], &[clean_v6]),
            )],
            ..ResponseSpec::default()
        },
    );
    let upstream = spawn_upstream(specs).await;

    let mut config: Value = serde_json::from_str(&worker_config(
        upstream.addr,
        json!({
            "bogus_nxdomain_ips": ["192.0.2.128/25", "2001:db8:1::/48"]
        }),
        7,
    ))
    .unwrap();
    config["profiles"]["adult"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "effect": "deny",
            "match": {"type": "exact", "value": "policy-only.cidr.test"},
            "reason": "policy-only deny"
        }));
    let (server, events) =
        start_with_final_events(Config::parse(&serde_json::to_vec(&config).unwrap()).unwrap())
            .await;

    for tcp in [false, true] {
        for (name, qtype) in [
            ("svcb-v4.cidr.test.", RecordType::SVCB),
            ("https-v6.cidr.test.", RecordType::HTTPS),
        ] {
            assert_denied(&simple_query(&server, tcp, name, qtype).await);
            assert_eq!(
                final_event(&events, name).await.reason_code,
                "bogus_answer_ip"
            );
        }
        // The owner is allowed, but its denied canonical target wins before the
        // bogus scan: the reason is the policy reason, with alias attribution.
        let aliased = simple_query(
            &server,
            tcp,
            "alias-precedence.cidr.test.",
            RecordType::SVCB,
        )
        .await;
        assert_denied(&aliased);
        // The owner decision stays allowed; the canonical target carries the
        // alias denial evidence, as in the existing alias tests.
        assert!(observation(&server, "alias-precedence.cidr.test.").allow);
        let seen = observation(&server, "policy-only.cidr.test.");
        assert!(!seen.allow);
        assert_ne!(seen.reason_code, "bogus_answer_ip");
        assert_eq!(
            seen.denied_alias_target.as_deref(),
            Some("policy-only.cidr.test.")
        );
        assert!(!seen.filter_blocked);

        // Direct policy denial never reaches the counted upstream and is not
        // re-labelled as a bogus-answer shaping event.
        assert_denied(&simple_query(&server, tcp, "policy-only.cidr.test.", RecordType::A).await);
        let direct = observation(&server, "policy-only.cidr.test.");
        assert_ne!(direct.reason_code, "bogus_answer_ip");

        let clean = simple_query(&server, tcp, "unrelated.cidr.test.", RecordType::SVCB).await;
        assert_allowed(&clean);
        let svcb = clean
            .answers
            .iter()
            .find_map(|record| match &record.data {
                RData::SVCB(svcb) => Some(svcb),
                _ => None,
            })
            .expect("clean SVCB answer survived");
        assert_eq!(svcb.svc_priority, 1);
        assert_eq!(svcb.target_name, Name::from_str("svc.cidr.test.").unwrap());
        assert!(svcb
            .svc_params
            .iter()
            .any(|(key, _)| *key == SvcParamKey::Alpn));
        assert!(svcb
            .svc_params
            .iter()
            .any(|(key, _)| *key == SvcParamKey::Port));
        assert!(svcb
            .svc_params
            .iter()
            .any(|(key, _)| *key == SvcParamKey::EchConfigList));
    }
    assert_eq!(
        upstream.count_for("policy-only.cidr.test."),
        0,
        "a direct policy denial must not reach the upstream"
    );
    server.stop().await;
}

// --- 8. Durability: raw config + original publication time -----------------

#[tokio::test]
async fn durable_startup_reload_and_restart_preserve_raw_cidrs_and_publication_time() {
    let upstream = spawn_upstream(HashMap::from([
        (
            "durable-in1.cidr.test.".to_owned(),
            ResponseSpec {
                answers: vec![a_record(
                    "durable-in1.cidr.test.",
                    Ipv4Addr::new(192, 0, 2, 200),
                )],
                ..ResponseSpec::default()
            },
        ),
        (
            "durable-in2.cidr.test.".to_owned(),
            ResponseSpec {
                answers: vec![a_record(
                    "durable-in2.cidr.test.",
                    Ipv4Addr::new(198, 51, 100, 9),
                )],
                ..ResponseSpec::default()
            },
        ),
    ]))
    .await;
    let st = fixture("durable");
    let published = policy_stamp();
    let now = published.parse::<DateTime<Utc>>().unwrap();
    let raw1 = vec!["192.0.2.128/25", "2001:db8:1::/48"];
    let raw2 = vec!["198.51.100.0/24"];
    fs::write(
        &st.config,
        durable_config(
            upstream.addr,
            json!({ "bogus_nxdomain_ips": &raw1 }),
            7,
            published,
        ),
    )
    .unwrap();

    let first = DnsServer::start_durable(durable_options(&st, now))
        .await
        .unwrap();
    assert_eq!(first.local_config().cache.bogus_nxdomain_ips, raw1);
    assert_eq!(first.status().policy_published_at, now);
    assert_eq!(first.published_at(), now);
    assert_denied(&simple_query(&first, false, "durable-in1.cidr.test.", RecordType::A).await);

    let outcome = first
        .reload(
            durable_config(
                upstream.addr,
                json!({ "bogus_nxdomain_ips": &raw2 }),
                8,
                published,
            )
            .as_bytes(),
            now,
        )
        .unwrap();
    assert_eq!(outcome.revision, 8);
    assert_eq!(
        outcome.published_at, now,
        "reload must keep the original publication time"
    );
    assert_eq!(first.local_config().cache.bogus_nxdomain_ips, raw2);
    assert_eq!(first.status().policy_published_at, now);
    assert_denied(&simple_query(&first, true, "durable-in2.cidr.test.", RecordType::A).await);
    assert_allowed(&simple_query(&first, false, "durable-in1.cidr.test.", RecordType::A).await);
    first.stop().await;

    let on_disk: Value = serde_json::from_slice(&fs::read(&st.state).unwrap()).unwrap();
    assert_eq!(
        on_disk["policy"]["config"]["cache"]["bogus_nxdomain_ips"],
        json!(&raw2)
    );
    assert_eq!(
        on_disk["policy"]["policy"]["published_at"]
            .as_str()
            .unwrap()
            .parse::<DateTime<Utc>>()
            .unwrap(),
        now
    );

    // An operator config changed while the worker was down must not replace
    // the persisted range semantics or refresh the publication time.
    fs::write(
        &st.config,
        durable_config(upstream.addr, json!({}), 42, "2026-11-27T00:00:00Z"),
    )
    .unwrap();
    let restarted = DnsServer::start_durable(durable_options(&st, now))
        .await
        .unwrap();
    assert_eq!(restarted.local_config().cache.bogus_nxdomain_ips, raw2);
    assert_eq!(restarted.published_at(), now);
    assert_eq!(restarted.status().policy_published_at, now);
    assert_denied(&simple_query(&restarted, false, "durable-in2.cidr.test.", RecordType::A).await);
    restarted.stop().await;
}

// --- 9. Invalid candidate leaves the whole LKG unchanged --------------------

#[tokio::test]
async fn invalid_cidr_candidate_leaves_lkg_files_runtime_config_policy_and_checksum_unchanged() {
    let upstream = spawn_upstream(HashMap::from([
        (
            "lkg-in.cidr.test.".to_owned(),
            ResponseSpec {
                answers: vec![a_record("lkg-in.cidr.test.", Ipv4Addr::new(192, 0, 2, 200))],
                ..ResponseSpec::default()
            },
        ),
        (
            "lkg-out.cidr.test.".to_owned(),
            ResponseSpec {
                answers: vec![a_record(
                    "lkg-out.cidr.test.",
                    Ipv4Addr::new(192, 0, 2, 127),
                )],
                ..ResponseSpec::default()
            },
        ),
    ]))
    .await;
    let st = fixture("lkg");
    let published = policy_stamp();
    let now = published.parse::<DateTime<Utc>>().unwrap();
    let raw = vec!["192.0.2.128/25"];
    fs::write(
        &st.config,
        durable_config(
            upstream.addr,
            json!({ "bogus_nxdomain_ips": raw }),
            7,
            published,
        ),
    )
    .unwrap();
    let server = DnsServer::start_durable(durable_options(&st, now))
        .await
        .unwrap();

    let state_bytes = fs::read(&st.state).unwrap();
    let config_bytes = fs::read(&st.config).unwrap();
    let disk: Value = serde_json::from_slice(&state_bytes).unwrap();
    let status = server.status();
    let local = server.local_config();
    let published_at = server.published_at();
    let file_count = fs::read_dir(&st.dir).unwrap().count();
    let denied_before = simple_query(&server, false, "lkg-in.cidr.test.", RecordType::A).await;
    let allowed_before = simple_query(&server, true, "lkg-out.cidr.test.", RecordType::A).await;

    let overlong = format!("192.0.2.1/24{}", "x".repeat(MAX_NAME_LEN));
    let too_many: Vec<String> = (0..=MAX_BOGUS_NXDOMAIN_IPS)
        .map(|index| format!("192.0.2.{}/24", 1 + index % 200))
        .collect();
    let invalid_ranges: Vec<Value> = vec![
        json!(["192.0.2.200/33"]),
        json!(["2001:db8::1/129"]),
        json!(["example.com/24"]),
        json!([overlong]),
        json!(too_many),
    ];
    for (index, ranges) in invalid_ranges.into_iter().enumerate() {
        let candidate = durable_config(
            upstream.addr,
            json!({ "bogus_nxdomain_ips": ranges }),
            8 + index as u64,
            published,
        );
        assert!(
            Config::parse(candidate.as_bytes()).is_err(),
            "candidate {index} was accepted by Config::parse"
        );
        let error = server.reload(candidate.as_bytes(), now).unwrap_err();
        assert!(
            matches!(&error, ReloadError::InvalidConfig(_)),
            "candidate {index}: {error}"
        );
        assert_eq!(
            fs::read(&st.state).unwrap(),
            state_bytes,
            "candidate {index} changed the LKG bytes/checksum"
        );
        assert_eq!(
            fs::read(&st.config).unwrap(),
            config_bytes,
            "candidate {index} changed the config file"
        );
        assert_eq!(
            server.status(),
            status,
            "candidate {index} changed runtime status"
        );
        assert_eq!(
            server.local_config().cache.bogus_nxdomain_ips,
            local.cache.bogus_nxdomain_ips,
            "candidate {index} changed the running config"
        );
        assert_eq!(
            serde_json::to_vec(&server.local_config()).unwrap(),
            serde_json::to_vec(&local).unwrap(),
            "candidate {index} changed part of the local config"
        );
        assert_eq!(
            server.published_at(),
            published_at,
            "candidate {index} changed policy age"
        );
        assert_denied(
            &simple_query(&server, index % 2 == 0, "lkg-in.cidr.test.", RecordType::A).await,
        );
        assert_allowed(
            &simple_query(&server, index % 2 != 0, "lkg-out.cidr.test.", RecordType::A).await,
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

    // Runtime remains usable: a valid newer candidate still applies as a whole.
    let valid = durable_config(
        upstream.addr,
        json!({ "bogus_nxdomain_ips": ["198.51.100.0/24"] }),
        64,
        published,
    );
    server.reload(valid.as_bytes(), now).unwrap();
    assert_eq!(
        server.local_config().cache.bogus_nxdomain_ips,
        vec!["198.51.100.0/24"]
    );
    assert_eq!(server.published_at(), published_at);
    assert_eq!(server.status().policy_revision, 64);
    assert_allowed(&simple_query(&server, true, "lkg-in.cidr.test.", RecordType::A).await);
    assert_denied(&denied_before);
    assert_allowed(&allowed_before);
    server.stop().await;
}

// --- 10. Management DTO shape keeps CIDRs operator-local --------------------

#[test]
fn management_runtime_dto_cannot_author_bogus_cidrs() {
    let attempted = r#"{"bogus_nxdomain_ips":["192.0.2.0/24"]}"#;
    assert!(
        serde_json::from_str::<CacheSettingsDto>(attempted).is_err(),
        "the management cache DTO must not expose operator-local bogus CIDRs"
    );
    let settings: vantyr_network_dns::RuntimeSettingsDto = serde_json::from_str(
        r#"{"cache":{"enabled":true,"max_entries":64},"deny":{"mode":"nxdomain"}}"#,
    )
    .unwrap();
    let encoded = serde_json::to_value(&settings).unwrap();
    assert!(encoded["cache"].get("bogus_nxdomain_ips").is_none());

    // Actual management delivery/overlay is not exercised by this pure DTO
    // check. Durable LOCAL reload preservation is covered by separate cases.
}
