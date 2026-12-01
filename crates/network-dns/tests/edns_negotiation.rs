//! Real UDP/TCP wire characterization of EDNS version negotiation.
//!
//! SOURCE-ONLY TESTS. Nothing in this file is run by the authoring worker; the
//! lead runs them only after the handler change is integrated.
//!
//! Every query is encoded and decoded by the maintained Hickory `Message` and
//! `Edns` types. Only the two-byte TCP length prefix is written by hand, as in
//! `edns_wire.rs`. Two raw-frame helpers splice or truncate bytes solely to
//! feed the maintained parser malformed input that its encoders cannot emit;
//! no DNS codec, OPT TTL encoder, resolver, or dependency is introduced.
//!
//! Scope honesty:
//! * BADVERS is asserted as numeric RCODE 16 with header low nibble 0 and OPT
//!   high byte 1. Pinned Hickory decodes 16 as BADSIG, so enum identity is
//!   deliberately not asserted.
//! * DO is a response-copying contract only. No DNSSEC validation, AD assurance
//!   or DNSSEC record synthesis is claimed or inferred.
//! * Unknown options stand in for client options; no ECS forwarding is claimed.
//! * GAP: pinned Hickory normalizes OPT payloads below 512 in `Edns::set_max_payload`,
//!   `DNSClass::for_opt` and `From<DNSClass> for u16`, so a literal sub-512 value
//!   cannot be emitted by a maintained encoder. Tests keep 400 as the notional
//!   input and assert the required 512 clamp; no raw CLASS byte edit is invented.
//! * Zero-upstream assertions are about the owned counted loopback listener in
//!   this file, not a system-wide network audit.
//! * The parser-error tests document the pinned limitation that Hickory builds
//!   its FORMERR with no OPT even when the rejected request carried one. That
//!   retention behaviour is not changed by this slice.

mod support;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hickory_server::proto::op::{
    Edns, Message, MessageType, Metadata, OpCode, Query, ResponseCode,
};
use hickory_server::proto::rr::rdata::opt::EdnsOption;
use hickory_server::proto::rr::rdata::A as AData;
use hickory_server::proto::rr::{Name, RData, Record, RecordType};
use hickory_server::proto::serialize::binary::BinEncodable;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, UdpSocket};
use vantyr_network_dns::{Config, DnsServer};

use support::{addresses, assert_code, assert_flags, cname_targets, test_config};

const ID: u16 = 0x4a21;
const UNKNOWN_OPTION_CODE: u16 = 65_200;
const UNKNOWN_OPTION_DATA: [u8; 4] = [0xde, 0xad, 0xbe, 0xef];
const RESERVED_Z: u16 = 0x7fff;
const NORMAL_WAIT: Duration = Duration::from_secs(6);
const DROP_WAIT: Duration = Duration::from_millis(400);

fn mapped_source() -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2))
}

/// Client EDNS description kept as values so the same frame can be replayed on
/// UDP and TCP and the expected response contract recomputed independently.
#[derive(Clone)]
struct WireEdns {
    version: u8,
    do_bit: bool,
    z: u16,
    /// Requested payload before the maintained encoder applies its 512 floor.
    payload: u16,
    unknown_option: bool,
}

impl WireEdns {
    fn new(version: u8, do_bit: bool, payload: u16) -> Self {
        Self {
            version,
            do_bit,
            z: RESERVED_Z,
            payload,
            unknown_option: true,
        }
    }

    fn into_edns(self) -> Edns {
        let mut edns = Edns::new();
        edns.set_version(self.version);
        edns.set_dnssec_ok(self.do_bit);
        edns.flags_mut().z = self.z;
        // The maintained setter normalizes below-512 values (see module docs);
        // `payload` remains the notional advertised value for clamp assertions.
        edns.set_max_payload(self.payload);
        if self.unknown_option {
            edns.options_mut().insert(EdnsOption::Unknown(
                UNKNOWN_OPTION_CODE,
                UNKNOWN_OPTION_DATA.to_vec(),
            ));
        }
        edns
    }
}

fn query_message(name: &str, qtype: RecordType, edns: Option<WireEdns>) -> Message {
    let mut message = Message::new(ID, MessageType::Query, OpCode::Query);
    message.metadata.recursion_desired = true;
    message.metadata.checking_disabled = true;
    message.add_query(Query::query(Name::from_str(name).unwrap(), qtype));
    if let Some(edns) = edns {
        message.set_edns(edns.into_edns());
    }
    message
}

/// Exchange one already encoded frame. `None` means the server stayed silent
/// within the bounded wait, which is how maintained drop behaviour is observed.
async fn exchange(
    source: IpAddr,
    server: SocketAddr,
    frame: &[u8],
    tcp: bool,
    wait: Duration,
) -> Option<(Message, Vec<u8>)> {
    tokio::time::timeout(wait, async {
        if !tcp {
            let client = UdpSocket::bind(SocketAddr::new(source, 0)).await.unwrap();
            client.send_to(frame, server).await.unwrap();
            let mut buffer = vec![0u8; 4096];
            let (len, _) = tokio::time::timeout(wait, client.recv_from(&mut buffer))
                .await
                .ok()?
                .ok()?;
            let bytes = buffer[..len].to_vec();
            Some((Message::from_vec(&bytes).unwrap(), bytes))
        } else {
            let socket = TcpSocket::new_v4().unwrap();
            socket.bind(SocketAddr::new(source, 0)).unwrap();
            let mut stream = socket.connect(server).await.unwrap();
            stream
                .write_all(&(frame.len() as u16).to_be_bytes())
                .await
                .unwrap();
            stream.write_all(frame).await.unwrap();
            let mut prefix = [0u8; 2];
            tokio::time::timeout(wait, stream.read_exact(&mut prefix))
                .await
                .ok()?
                .ok()?;
            let mut body = vec![0u8; u16::from_be_bytes(prefix) as usize];
            tokio::time::timeout(wait, stream.read_exact(&mut body))
                .await
                .ok()?
                .ok()?;
            Some((Message::from_vec(&body).unwrap(), body))
        }
    })
    .await
    .ok()
    .flatten()
}

async fn wire_query(
    source: IpAddr,
    server: SocketAddr,
    name: &str,
    qtype: RecordType,
    edns: Option<WireEdns>,
    tcp: bool,
) -> Option<(Message, Vec<u8>)> {
    let request = query_message(name, qtype, edns);
    let frame = request.to_vec().unwrap();
    let response = exchange(source, server, &frame, tcp, NORMAL_WAIT).await;
    if let Some((message, _)) = &response {
        assert_eq!(
            message.queries, request.queries,
            "response changed the question"
        );
    }
    response
}

/// Numeric BADVERS contract for the ordinary single-question case.
fn assert_badvers(result: (Message, Vec<u8>), do_bit: bool, payload: u16) {
    assert_badvers_with_questions(result, do_bit, payload, 1);
}

/// The raw frame is used only for the header low nibble; the OPT high byte is
/// read through `Edns::rcode_high()`. A multi-question request keeps both
/// questions on the negotiated error response, so the count is an input.
fn assert_badvers_with_questions(
    result: (Message, Vec<u8>),
    do_bit: bool,
    payload: u16,
    questions: usize,
) {
    let (message, raw) = result;
    assert!(raw.len() >= 12, "BADVERS frame shorter than a DNS header");
    assert_eq!(
        u16::from(message.response_code),
        16,
        "BADVERS must be numeric 16, got {:?}",
        message.response_code
    );
    assert_eq!(raw[3] & 0x0f, 0, "BADVERS header low RCODE must be zero");
    assert_eq!(message.id, ID, "BADVERS lost the request ID");
    assert_flags(&message);
    assert_eq!(message.message_type, MessageType::Response);
    assert!(!message.authentic_data, "BADVERS fabricated AD assurance");
    assert_eq!(
        u16::from_be_bytes([raw[10], raw[11]]),
        1,
        "BADVERS needs exactly one OPT"
    );
    assert_eq!(message.queries.len(), questions, "BADVERS lost questions");
    assert!(message.answers.is_empty(), "BADVERS carried answer records");
    assert!(
        message.authorities.is_empty(),
        "BADVERS carried authority records"
    );
    assert!(
        message.additionals.is_empty(),
        "BADVERS carried extra additional records"
    );
    // A successfully decoded message holds at most one OPT: the maintained
    // decoder rejects a second one with DuplicateEdns.
    let edns = message
        .edns
        .as_ref()
        .expect("BADVERS response lost its OPT");
    assert_eq!(edns.rcode_high(), 1, "OPT extended RCODE high byte");
    assert_eq!(edns.version(), 0, "response must advertise EDNS version 0");
    assert_eq!(edns.flags().z, 0, "reserved Z bits were echoed");
    assert_eq!(edns.flags().dnssec_ok, do_bit, "request DO was not copied");
    assert_eq!(
        edns.max_payload(),
        payload.max(512),
        "advertised payload was not clamped"
    );
    assert!(
        edns.options().as_ref().is_empty(),
        "unsupported client options were echoed"
    );
}

/// Shared version0 helper contract: version 0, zero reserved bits, copied DO,
/// clamped payload, no options, maintained RD/CD.
fn assert_normalized_edns(message: &Message, do_bit: bool, payload: u16) {
    assert_flags(message);
    let edns = message.edns.as_ref().expect("response OPT missing");
    assert_eq!(edns.rcode_high(), 0, "version0 response elevated its RCODE");
    assert_eq!(edns.version(), 0);
    assert_eq!(edns.flags().z, 0, "reserved Z bits were echoed");
    assert_eq!(edns.flags().dnssec_ok, do_bit, "request DO was not copied");
    assert_eq!(edns.max_payload(), payload.max(512));
    assert!(
        edns.options().as_ref().is_empty(),
        "unsupported client options were echoed"
    );
}

// --- Raw frames used only to exercise the maintained parser ----------------

fn duplicate_opt_frame(message: &Message) -> Vec<u8> {
    let edns = message.edns.as_ref().expect("request needs an OPT");
    let mut bytes = message.to_vec().unwrap();
    bytes.extend_from_slice(&Record::from(edns).to_bytes().unwrap());
    let ar = u16::from_be_bytes([bytes[10], bytes[11]]) + 1;
    bytes[10..12].copy_from_slice(&ar.to_be_bytes());
    bytes
}

fn truncated_opt_frame(message: &Message) -> Vec<u8> {
    let mut bytes = message.to_vec().unwrap();
    // The OPT RDLENGTH still claims two more bytes than the frame carries.
    bytes.pop();
    bytes.pop();
    bytes
}

fn malformed_question_frame(message: &Message) -> Vec<u8> {
    let mut bytes = message.to_vec().unwrap();
    // Byte 12 is the first QNAME label length; 0x40 claims 64 label bytes.
    bytes[12] = 0x40;
    bytes
}

// --- Counted, decoding loopback upstream -----------------------------------

/// Counts every forwarded query by name and answers only owned fixture names.
/// Tasks are aborted on drop; no socket or task outlives the test.
struct CountedUpstream {
    addr: SocketAddr,
    names: Arc<Mutex<Vec<String>>>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl CountedUpstream {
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
                    Err(error) => panic!("counted upstream bind: {error}"),
                }
            }
        };
        let names = Arc::new(Mutex::new(Vec::new()));

        let udp_names = names.clone();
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
                if request.queries.is_empty() {
                    continue;
                }
                udp_names.lock().unwrap().push(query_name(&request));
                if let Ok(bytes) = answer_request(&request).to_vec() {
                    let _ = udp.send_to(&bytes, peer).await;
                }
            }
        });

        let tcp_names = names.clone();
        let tcp_task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = tcp.accept().await else {
                    break;
                };
                let recorded = tcp_names.clone();
                let _ = tokio::time::timeout(NORMAL_WAIT, async move {
                    let mut prefix = [0u8; 2];
                    if stream.read_exact(&mut prefix).await.is_err() {
                        return;
                    }
                    let mut body = vec![0u8; u16::from_be_bytes(prefix) as usize];
                    if stream.read_exact(&mut body).await.is_err() {
                        return;
                    }
                    let Ok(request) = Message::from_vec(&body) else {
                        return;
                    };
                    if request.queries.is_empty() {
                        return;
                    }
                    recorded.lock().unwrap().push(query_name(&request));
                    if let Ok(bytes) = answer_request(&request).to_vec() {
                        let _ = stream.write_all(&(bytes.len() as u16).to_be_bytes()).await;
                        let _ = stream.write_all(&bytes).await;
                    }
                })
                .await;
            }
        });

        Self {
            addr,
            names,
            tasks: vec![udp_task, tcp_task],
        }
    }

    fn count(&self) -> usize {
        self.names.lock().unwrap().len()
    }

    fn observed(&self) -> Vec<String> {
        self.names.lock().unwrap().clone()
    }
}

impl Drop for CountedUpstream {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

fn query_name(request: &Message) -> String {
    request
        .queries
        .first()
        .map(|query| query.name().to_string().to_ascii_lowercase())
        .unwrap_or_default()
}

fn answer_request(request: &Message) -> Message {
    let owner = request
        .queries
        .first()
        .expect("forwarded query has a question")
        .name()
        .clone();
    let address = match query_name(request).as_str() {
        "app.upstream.test." => Some(Ipv4Addr::new(192, 0, 2, 30)),
        "second.upstream.test." => Some(Ipv4Addr::new(192, 0, 2, 31)),
        "forcesafesearch.google.com." => Some(Ipv4Addr::new(192, 0, 2, 120)),
        // No glue for the Bing canonical target: SafeSearch must fail closed.
        _ => None,
    };
    let mut metadata = Metadata::response_from_request(&request.metadata);
    metadata.response_code = if address.is_some() {
        ResponseCode::NoError
    } else {
        ResponseCode::NXDomain
    };
    let mut response = Message::new(metadata.id, MessageType::Response, OpCode::Query);
    if let Some(ip) = address {
        response
            .answers
            .push(Record::from_rdata(owner, 30, RData::A(AData::from(ip))));
    }
    let mut edns = Edns::new();
    edns.options_mut()
        .insert(EdnsOption::Unknown(65_201, vec![1, 2, 3]));
    response.set_edns(edns);
    response.queries = request.queries.clone();
    response.metadata = metadata;
    response
}

// --- Fixtures --------------------------------------------------------------

struct OwnedList(std::path::PathBuf);

impl Drop for OwnedList {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn merge(target: &mut Value, patch: Value) {
    match (target, patch) {
        (Value::Object(current), Value::Object(incoming)) => {
            for (key, value) in incoming {
                merge(current.entry(key).or_insert(Value::Null), value);
            }
        }
        (slot, value) => *slot = value,
    }
}

fn worker_config(upstream: SocketAddr, patch: Value) -> String {
    let mut value: Value = serde_json::from_str(&test_config(0, "")).unwrap();
    value["upstreams"] = json!([upstream.to_string()]);
    value["cache"] = json!({"max_entries": 16});
    merge(&mut value, patch);
    serde_json::to_string(&value).unwrap()
}

async fn start_worker(upstream: SocketAddr, patch: Value) -> DnsServer {
    let config = worker_config(upstream, patch);
    DnsServer::start(Config::parse(config.as_bytes()).unwrap())
        .await
        .unwrap()
}

fn allow_provider_profiles(value: &mut Value) {
    let adult = value["profiles"]["adult"].as_array_mut().unwrap();
    adult.push(json!({
        "effect": "allow",
        "match": {"type": "suffix", "value": "google.com"},
        "reason": "SafeSearch fixture question"
    }));
    adult.push(json!({
        "effect": "allow",
        "match": {"type": "suffix", "value": "bing.com"},
        "reason": "SafeSearch fixture question"
    }));
}

async fn start_safesearch_worker(upstream: SocketAddr) -> DnsServer {
    let mut value: Value = serde_json::from_str(&test_config(0, "")).unwrap();
    value["safe_search"] = json!({"enabled": true, "google": true, "bing": true});
    allow_provider_profiles(&mut value);
    value["upstreams"] = json!([upstream.to_string()]);
    value["cache"] = json!({"max_entries": 0});
    DnsServer::start(Config::parse(&serde_json::to_vec(&value).unwrap()).unwrap())
        .await
        .unwrap()
}

/// A version0 query whose semantic result must be unchanged while its response
/// EDNS is normalized by the maintained helper.
async fn check_version0<F>(
    upstream: &CountedUpstream,
    server: SocketAddr,
    question: (&str, RecordType),
    edns: WireEdns,
    tcp: bool,
    expected: ResponseCode,
    inspect: F,
) where
    F: FnOnce(&Message),
{
    let (name, qtype) = question;
    let before = upstream.count();
    let mut unsupported = edns.clone();
    unsupported.version = 1;
    let result = wire_query(mapped_source(), server, name, qtype, Some(unsupported), tcp)
        .await
        .expect("no BADVERS before the version0 branch control");
    assert_badvers(result, edns.do_bit, edns.payload);
    assert_eq!(
        upstream.count(),
        before,
        "unsupported version reached the upstream"
    );
    let (message, _) = wire_query(
        mapped_source(),
        server,
        name,
        qtype,
        Some(edns.clone()),
        tcp,
    )
    .await
    .expect("no version0 response");
    assert_code(&message, expected);
    assert_normalized_edns(&message, edns.do_bit, edns.payload);
    inspect(&message);
}

// --- 1. Unsupported versions win before forwarding, cache and ANY ----------

#[tokio::test]
async fn unsupported_version_badvers_precedes_forwarding_cache_and_any_guard() {
    let upstream = CountedUpstream::start().await;
    let worker = start_worker(upstream.addr, json!({"admission": {"any_guard": true}})).await;
    let addr = worker.bind_addr();
    let source = mapped_source();

    for tcp in [false, true] {
        // Distinct names keep the version0 control genuinely fresh per transport.
        let fresh_name = if tcp {
            "second.upstream.test."
        } else {
            "app.upstream.test."
        };

        // An otherwise allowed local answer is replaced by BADVERS.
        let before = upstream.count();
        let result = wire_query(
            source,
            addr,
            "www.lab.example.",
            RecordType::A,
            Some(WireEdns::new(1, false, 1232)),
            tcp,
        )
        .await
        .expect("no BADVERS reply for an allowed question");
        assert_badvers(result, false, 1232);
        assert_eq!(upstream.count(), before, "unsupported version forwarded");

        // Fresh upstream-eligible question, version 255, DO set, sub-512 payload.
        let before = upstream.count();
        let result = wire_query(
            source,
            addr,
            fresh_name,
            RecordType::A,
            Some(WireEdns::new(255, true, 400)),
            tcp,
        )
        .await
        .expect("no BADVERS reply for a forwarding question");
        assert_badvers(result, true, 400);
        assert_eq!(upstream.count(), before, "unsupported version forwarded");

        // Positive control: a real version0 query reaches the counted listener.
        let before = upstream.count();
        let (answer, _) = wire_query(
            source,
            addr,
            fresh_name,
            RecordType::A,
            Some(WireEdns::new(0, true, 1232)),
            tcp,
        )
        .await
        .expect("no version0 forwarding answer");
        assert_code(&answer, ResponseCode::NoError);
        let expected_ip = if tcp {
            Ipv4Addr::new(192, 0, 2, 31)
        } else {
            Ipv4Addr::new(192, 0, 2, 30)
        };
        assert!(addresses(&answer).contains(&IpAddr::V4(expected_ip)));
        assert_normalized_edns(&answer, true, 1232);
        assert!(
            upstream.count() > before,
            "version0 control never reached the counted upstream"
        );
        assert_eq!(query_name_counts(&upstream.observed(), fresh_name), 1);

        // Warm cache hit with a different DO and payload; no new egress.
        let warm_before = upstream.count();
        let (warm, _) = wire_query(
            source,
            addr,
            fresh_name,
            RecordType::A,
            Some(WireEdns::new(0, false, 4096)),
            tcp,
        )
        .await
        .expect("no warm cache answer");
        assert_code(&warm, ResponseCode::NoError);
        assert_normalized_edns(&warm, false, 4096);
        assert_eq!(upstream.count(), warm_before, "warm cache query egressed");

        // Unsupported version on the cached name still wins before cache use.
        let before = upstream.count();
        let result = wire_query(
            source,
            addr,
            fresh_name,
            RecordType::A,
            Some(WireEdns::new(1, true, 1232)),
            tcp,
        )
        .await
        .expect("no BADVERS reply for a cached question");
        assert_badvers(result, true, 1232);
        assert_eq!(upstream.count(), before);

        // ANY admission guard is a synthetic Refused; version 1 must still get
        // BADVERS, and a version0 control proves the guard itself is configured.
        let before = upstream.count();
        let result = wire_query(
            source,
            addr,
            "www.lab.example.",
            RecordType::ANY,
            Some(WireEdns::new(255, false, 1232)),
            tcp,
        )
        .await
        .expect("no BADVERS reply for ANY");
        assert_badvers(result, false, 1232);
        assert_eq!(upstream.count(), before);

        let (any, _) = wire_query(
            source,
            addr,
            "www.lab.example.",
            RecordType::ANY,
            Some(WireEdns::new(0, false, 1232)),
            tcp,
        )
        .await
        .expect("no version0 ANY answer");
        assert_code(&any, ResponseCode::Refused);
        assert_normalized_edns(&any, false, 1232);
        assert!(any.answers.is_empty());
        assert_eq!(upstream.count(), before, "ANY guard forwarded a query");
    }
    worker.stop().await;

    // Clock-dependent QPS token/refill proof is in handler::tests using the
    // maintained Admission<FakeClock>; real wall-clock scheduling cannot make
    // an immediate-refusal assertion deterministic here.
}

fn query_name_counts(names: &[String], name: &str) -> usize {
    names.iter().filter(|value| value.as_str() == name).count()
}

// --- 2. Unsupported versions win before synthetic answer branches ----------

#[tokio::test]
async fn unsupported_version_badvers_precedes_denials_and_exact_rewrites() {
    let source = mapped_source();
    let cases: Vec<(Value, &str, RecordType, ResponseCode, Option<IpAddr>)> = vec![
        (
            json!({}),
            "blocked.lab.example.",
            RecordType::A,
            ResponseCode::NXDomain,
            None,
        ),
        (
            json!({"deny": {"mode": "refused"}}),
            "blocked.lab.example.",
            RecordType::A,
            ResponseCode::Refused,
            None,
        ),
        (
            json!({"deny": {"mode": "sinkhole", "ipv4": "192.0.2.0", "ttl": 30}}),
            "blocked.lab.example.",
            RecordType::A,
            ResponseCode::NoError,
            Some(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 0))),
        ),
        (
            json!({"rewrites": [{"type": "a", "name": "rewrite.lab.example.", "ttl": 55, "addr": "192.0.2.55"}]}),
            "rewrite.lab.example.",
            RecordType::A,
            ResponseCode::NoError,
            Some(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 55))),
        ),
        (
            json!({"rewrites": [{"type": "a", "name": "rewrite.lab.example.", "ttl": 55, "addr": "192.0.2.55"}]}),
            "rewrite.lab.example.",
            RecordType::TXT,
            ResponseCode::NoError,
            None,
        ),
    ];

    for (patch, name, qtype, expected, address) in cases {
        let upstream = CountedUpstream::start().await;
        let worker = start_worker(upstream.addr, patch).await;
        let addr = worker.bind_addr();
        for tcp in [false, true] {
            for do_bit in [false, true] {
                let before = upstream.count();
                let result = wire_query(
                    source,
                    addr,
                    name,
                    qtype,
                    Some(WireEdns::new(1, do_bit, 400)),
                    tcp,
                )
                .await
                .expect("no BADVERS reply on a synthetic branch");
                assert_badvers(result, do_bit, 400);
                assert_eq!(upstream.count(), before, "unsupported version forwarded");

                let (answer, _) = wire_query(
                    source,
                    addr,
                    name,
                    qtype,
                    Some(WireEdns::new(0, do_bit, 400)),
                    tcp,
                )
                .await
                .expect("no version0 synthetic answer");
                assert_code(&answer, expected);
                assert_normalized_edns(&answer, do_bit, 400);
                if let Some(ip) = address {
                    assert!(addresses(&answer).contains(&ip), "synthetic answer missing");
                } else {
                    assert!(
                        answer.answers.is_empty(),
                        "unexpected synthetic answer data"
                    );
                }
                assert_eq!(upstream.count(), before, "synthetic branch forwarded");
            }
        }
        worker.stop().await;
    }
}

#[tokio::test]
async fn unsupported_version_badvers_precedes_list_rewrite_and_suppression() {
    let upstream = CountedUpstream::start().await;
    let path = std::env::temp_dir().join(format!(
        "vantyr-edns-negotiation-{}.txt",
        uuid::Uuid::new_v4()
    ));
    let owned_list = OwnedList(path.clone());
    std::fs::write(
        &path,
        "||rewrite.negotiation.test^$dnsrewrite=192.0.2.44\n\
         ||nx.negotiation.test^$dnsrewrite=NXDOMAIN\n\
         ||refused.negotiation.test^$dnsrewrite=REFUSED\n\
         ||nodata.negotiation.test^$dnsrewrite=NOERROR;;\n",
    )
    .unwrap();
    let patch = json!({
        "filter": {"sources": [{"id": "edns-negotiation", "format": "abp", "path": path.to_str().unwrap()}]}
    });
    let worker = start_worker(upstream.addr, patch).await;
    let addr = worker.bind_addr();
    let cases = [
        (
            "rewrite.negotiation.test.",
            RecordType::A,
            ResponseCode::NoError,
        ),
        (
            "nx.negotiation.test.",
            RecordType::A,
            ResponseCode::NXDomain,
        ),
        (
            "refused.negotiation.test.",
            RecordType::A,
            ResponseCode::Refused,
        ),
        (
            "nodata.negotiation.test.",
            RecordType::A,
            ResponseCode::NoError,
        ),
    ];

    for tcp in [false, true] {
        for (name, qtype, expected) in cases {
            for do_bit in [false, true] {
                let before = upstream.count();
                let result = wire_query(
                    mapped_source(),
                    addr,
                    name,
                    qtype,
                    Some(WireEdns::new(255, do_bit, 1232)),
                    tcp,
                )
                .await
                .expect("no BADVERS reply on a list branch");
                assert_badvers(result, do_bit, 1232);
                assert_eq!(upstream.count(), before, "unsupported version forwarded");

                let (answer, _) = wire_query(
                    mapped_source(),
                    addr,
                    name,
                    qtype,
                    Some(WireEdns::new(0, do_bit, 1232)),
                    tcp,
                )
                .await
                .expect("no version0 list answer");
                assert_code(&answer, expected);
                assert_normalized_edns(&answer, do_bit, 1232);
                if name == "rewrite.negotiation.test." {
                    assert!(addresses(&answer).contains(&IpAddr::V4(Ipv4Addr::new(192, 0, 2, 44))));
                } else {
                    assert!(answer.answers.is_empty());
                }
                assert_eq!(upstream.count(), before, "list branch forwarded");
            }
        }
    }
    worker.stop().await;
    assert!(
        upstream.observed().is_empty(),
        "list branches reached the counted upstream"
    );
    drop(owned_list);
}

#[tokio::test]
async fn unsupported_version_badvers_precedes_safesearch_success_and_failure() {
    let upstream = CountedUpstream::start().await;
    let worker = start_safesearch_worker(upstream.addr).await;
    let addr = worker.bind_addr();
    let source = mapped_source();

    for tcp in [false, true] {
        // SafeSearch success: the official target is resolved through the
        // counted upstream, so egress is observable.
        let before = upstream.count();
        let (answer, _) = wire_query(
            source,
            addr,
            "www.google.com.",
            RecordType::A,
            Some(WireEdns::new(0, true, 1232)),
            tcp,
        )
        .await
        .expect("no version0 SafeSearch answer");
        assert_code(&answer, ResponseCode::NoError);
        assert!(cname_targets(&answer).contains(&"forcesafesearch.google.com.".to_owned()));
        assert!(addresses(&answer).contains(&IpAddr::V4(Ipv4Addr::new(192, 0, 2, 120))));
        assert_normalized_edns(&answer, true, 1232);
        assert!(
            upstream.count() > before,
            "SafeSearch control did not reach the counted upstream"
        );
        assert!(
            upstream
                .observed()
                .iter()
                .any(|name| name == "forcesafesearch.google.com."),
            "canonical target was not looked up"
        );

        // Unsupported version on the same name must never start that lookup.
        let before = upstream.count();
        let result = wire_query(
            source,
            addr,
            "www.google.com.",
            RecordType::A,
            Some(WireEdns::new(1, false, 400)),
            tcp,
        )
        .await
        .expect("no BADVERS reply on the SafeSearch success path");
        assert_badvers(result, false, 400);
        assert_eq!(
            upstream.count(),
            before,
            "SafeSearch lookup escaped negotiation"
        );

        // SafeSearch failure: the Bing target has no glue at this upstream.
        let before = upstream.count();
        let (failed, _) = wire_query(
            source,
            addr,
            "www.bing.com.",
            RecordType::A,
            Some(WireEdns::new(0, false, 4096)),
            tcp,
        )
        .await
        .expect("no version0 SafeSearch failure answer");
        assert_code(&failed, ResponseCode::ServFail);
        assert!(
            upstream.count() > before,
            "SafeSearch failure control never reached upstream"
        );
        assert!(addresses(&failed).is_empty());
        assert_normalized_edns(&failed, false, 4096);

        let before = upstream.count();
        let result = wire_query(
            source,
            addr,
            "www.bing.com.",
            RecordType::A,
            Some(WireEdns::new(255, true, 1232)),
            tcp,
        )
        .await
        .expect("no BADVERS reply on the SafeSearch failure path");
        assert_badvers(result, true, 1232);
        assert_eq!(
            upstream.count(),
            before,
            "SafeSearch failure lookup escaped negotiation"
        );
    }
    worker.stop().await;
}

// --- 3. Version0 normalization across synthetic and ordinary paths --------

#[tokio::test]
async fn version0_normalizes_edns_on_synthetic_denial_and_rewrite_paths() {
    let upstream = CountedUpstream::start().await;

    for tcp in [false, true] {
        for do_bit in [false, true] {
            // Direct policy denial (NXDOMAIN).
            let worker = start_worker(upstream.addr, json!({})).await;
            check_version0(
                &upstream,
                worker.bind_addr(),
                ("blocked.lab.example.", RecordType::A),
                WireEdns::new(0, do_bit, 400),
                tcp,
                ResponseCode::NXDomain,
                |message| assert!(message.answers.is_empty()),
            )
            .await;
            worker.stop().await;

            // REFUSED denial.
            let worker = start_worker(upstream.addr, json!({"deny": {"mode": "refused"}})).await;
            check_version0(
                &upstream,
                worker.bind_addr(),
                ("blocked.lab.example.", RecordType::A),
                WireEdns::new(0, do_bit, 1232),
                tcp,
                ResponseCode::Refused,
                |message| assert!(message.answers.is_empty()),
            )
            .await;
            worker.stop().await;

            // Sinkhole denial synthesizes an answer.
            let worker = start_worker(
                upstream.addr,
                json!({"deny": {"mode": "sinkhole", "ipv4": "192.0.2.0", "ttl": 30}}),
            )
            .await;
            check_version0(
                &upstream,
                worker.bind_addr(),
                ("blocked.lab.example.", RecordType::A),
                WireEdns::new(0, do_bit, 400),
                tcp,
                ResponseCode::NoError,
                |message| {
                    assert!(addresses(message).contains(&IpAddr::V4(Ipv4Addr::new(192, 0, 2, 0))))
                },
            )
            .await;
            worker.stop().await;

            // Operator exact rewrite and its intentional NODATA sibling.
            let rewrite = json!({"rewrites": [
                {"type": "a", "name": "rewrite.lab.example.", "ttl": 55, "addr": "192.0.2.55"}
            ]});
            let worker = start_worker(upstream.addr, rewrite.clone()).await;
            check_version0(
                &upstream,
                worker.bind_addr(),
                ("rewrite.lab.example.", RecordType::A),
                WireEdns::new(0, do_bit, 1232),
                tcp,
                ResponseCode::NoError,
                |message| {
                    assert!(addresses(message).contains(&IpAddr::V4(Ipv4Addr::new(192, 0, 2, 55))))
                },
            )
            .await;
            check_version0(
                &upstream,
                worker.bind_addr(),
                ("rewrite.lab.example.", RecordType::TXT),
                WireEdns::new(0, do_bit, 400),
                tcp,
                ResponseCode::NoError,
                |message| assert!(message.answers.is_empty()),
            )
            .await;
            worker.stop().await;

            // Bogus-IP conversion of an allowed local answer into NXDOMAIN.
            let worker = start_worker(
                upstream.addr,
                json!({"cache": {"bogus_nxdomain_ips": ["192.0.2.10"]}}),
            )
            .await;
            check_version0(
                &upstream,
                worker.bind_addr(),
                ("www.lab.example.", RecordType::A),
                WireEdns::new(0, do_bit, 400),
                tcp,
                ResponseCode::NXDomain,
                |message| assert!(message.answers.is_empty()),
            )
            .await;
            worker.stop().await;

            // Deterministic QPS refusal metadata is asserted through the real
            // handler with frozen Admission<FakeClock> in its unit tests.
        }
    }
}

#[tokio::test]
async fn version0_normalizes_edns_on_catalog_alias_shaping_and_safesearch_paths() {
    let upstream = CountedUpstream::start().await;

    for tcp in [false, true] {
        for do_bit in [false, true] {
            // Ordinary catalog success from the local zone.
            let worker = start_worker(upstream.addr, json!({})).await;
            check_version0(
                &upstream,
                worker.bind_addr(),
                ("www.lab.example.", RecordType::A),
                WireEdns::new(0, do_bit, 1232),
                tcp,
                ResponseCode::NoError,
                |message| assert!(!addresses(message).is_empty()),
            )
            .await;

            // Alias that resolves to a denied target must still be denied.
            check_version0(
                &upstream,
                worker.bind_addr(),
                ("badalias.lab.example.", RecordType::A),
                WireEdns::new(0, do_bit, 400),
                tcp,
                ResponseCode::NXDomain,
                |message| assert!(message.answers.is_empty()),
            )
            .await;
            worker.stop().await;

            // IPv6 stripping on an otherwise successful catalog answer.
            let worker =
                start_worker(upstream.addr, json!({"cache": {"disable_ipv6": true}})).await;
            check_version0(
                &upstream,
                worker.bind_addr(),
                ("www.lab.example.", RecordType::AAAA),
                WireEdns::new(0, do_bit, 1232),
                tcp,
                ResponseCode::NoError,
                |message| assert!(addresses(message).is_empty()),
            )
            .await;
            worker.stop().await;

            // Catalog failure from the counted upstream (NXDOMAIN answer).
            let worker = start_worker(upstream.addr, json!({})).await;
            check_version0(
                &upstream,
                worker.bind_addr(),
                ("absent.upstream.test.", RecordType::A),
                WireEdns::new(0, do_bit, 400),
                tcp,
                ResponseCode::NXDomain,
                |message| assert!(message.answers.is_empty()),
            )
            .await;
            worker.stop().await;
        }

        // SafeSearch success and failure share one worker and the counted
        // upstream used by the version0 controls above.
        let worker = start_safesearch_worker(upstream.addr).await;
        check_version0(
            &upstream,
            worker.bind_addr(),
            ("www.google.com.", RecordType::A),
            WireEdns::new(0, true, 1232),
            tcp,
            ResponseCode::NoError,
            |message| {
                assert!(cname_targets(message).contains(&"forcesafesearch.google.com.".to_owned()));
                assert!(addresses(message).contains(&IpAddr::V4(Ipv4Addr::new(192, 0, 2, 120))))
            },
        )
        .await;
        check_version0(
            &upstream,
            worker.bind_addr(),
            ("www.bing.com.", RecordType::A),
            WireEdns::new(0, false, 400),
            tcp,
            ResponseCode::ServFail,
            |message| assert!(message.answers.is_empty()),
        )
        .await;
        worker.stop().await;
    }
}

// --- 4. No-OPT control -----------------------------------------------------

#[tokio::test]
async fn no_client_opt_keeps_no_response_opt_on_udp_and_tcp() {
    let upstream = CountedUpstream::start().await;
    let worker = start_worker(upstream.addr, json!({})).await;
    let addr = worker.bind_addr();

    for tcp in [false, true] {
        for (name, expected) in [
            ("www.lab.example.", ResponseCode::NoError),
            ("blocked.lab.example.", ResponseCode::NXDomain),
        ] {
            let (message, _) = wire_query(mapped_source(), addr, name, RecordType::A, None, tcp)
                .await
                .expect("no response to a no-OPT query");
            assert_code(&message, expected);
            assert_flags(&message);
            assert!(
                message.edns.is_none(),
                "a no-OPT request produced a response OPT"
            );
        }
    }
    worker.stop().await;
}

// --- 5. Parser controls ----------------------------------------------------

#[tokio::test]
async fn duplicate_and_truncated_opt_get_formerr_without_opt_or_upstream() {
    let upstream = CountedUpstream::start().await;
    let worker = start_worker(upstream.addr, json!({})).await;
    let addr = worker.bind_addr();

    // Both frames carry EDNS version 1, yet parsing fails before the handler,
    // so the maintained server emits FORMERR, not BADVERS.
    for tcp in [false, true] {
        for (label, frame) in [
            (
                "duplicate OPT",
                duplicate_opt_frame(&query_message(
                    "www.lab.example.",
                    RecordType::A,
                    Some(WireEdns::new(1, true, 1232)),
                )),
            ),
            (
                "truncated OPT option",
                truncated_opt_frame(&query_message(
                    "www.lab.example.",
                    RecordType::A,
                    Some(WireEdns::new(1, true, 1232)),
                )),
            ),
        ] {
            let before = upstream.count();
            let (message, _) = exchange(mapped_source(), addr, &frame, tcp, NORMAL_WAIT)
                .await
                .unwrap_or_else(|| panic!("{label} got no FORMERR reply (tcp={tcp})"));
            assert_eq!(
                message.response_code,
                ResponseCode::FormErr,
                "{label} did not get maintained FORMERR"
            );
            // DOCUMENTED LIMITATION: parser errors are answered through
            // MessageResponseBuilder::new(&queries, None) in pinned Hickory, so
            // even an OPT-bearing request gets no OPT on the FORMERR reply.
            assert!(
                message.edns.is_none(),
                "{label} unexpectedly retained a response OPT"
            );
            assert_eq!(upstream.count(), before, "{label} reached the upstream");
        }
    }
    worker.stop().await;
}

#[tokio::test]
async fn short_header_is_dropped_and_malformed_question_gets_formerr() {
    let upstream = CountedUpstream::start().await;
    let worker = start_worker(upstream.addr, json!({})).await;
    let addr = worker.bind_addr();

    for tcp in [false, true] {
        // Header::read rejects a frame shorter than 12 bytes and the server
        // returns without sending anything. Bounded wait keeps this cheap.
        let before = upstream.count();
        let dropped = exchange(mapped_source(), addr, &[0u8; 8], tcp, DROP_WAIT).await;
        assert!(dropped.is_none(), "a short header produced a response");
        assert_eq!(
            upstream.count(),
            before,
            "short header reached the upstream"
        );

        // A valid header with an unreadable QNAME fails message parsing after
        // the header was retained, so the maintained server sends FORMERR.
        let frame = malformed_question_frame(&query_message(
            "www.lab.example.",
            RecordType::A,
            Some(WireEdns::new(1, true, 1232)),
        ));
        let before = upstream.count();
        let (message, _) = exchange(mapped_source(), addr, &frame, tcp, NORMAL_WAIT)
            .await
            .expect("malformed question got no FORMERR reply");
        assert_code(&message, ResponseCode::FormErr);
        assert!(
            message.edns.is_none(),
            "parser FORMERR retained a response OPT"
        );
        assert_eq!(
            upstream.count(),
            before,
            "malformed question reached the upstream"
        );
    }
    worker.stop().await;
}

#[tokio::test]
async fn multi_question_and_unsupported_opcode_obey_version_precedence() {
    let upstream = CountedUpstream::start().await;
    let worker = start_worker(upstream.addr, json!({})).await;
    let addr = worker.bind_addr();

    // Two questions: a version0 request reaches Catalog's wrong-query-count
    // FORMERR; a version1 request must be rejected with BADVERS before that.
    let mut two = query_message("www.lab.example.", RecordType::A, None);
    two.add_query(Query::query(
        Name::from_str("second.upstream.test.").unwrap(),
        RecordType::A,
    ));
    two.set_edns(WireEdns::new(0, false, 1232).into_edns());
    let mut two_bad = two.clone();
    two_bad.set_edns(WireEdns::new(1, false, 1232).into_edns());

    // Unsupported opcode: Catalog answers NotImp for version0; version1 must
    // never reach that dispatch.
    let mut status = Message::new(ID, MessageType::Query, OpCode::Status);
    status.metadata.recursion_desired = true;
    status.metadata.checking_disabled = true;
    status.add_query(Query::query(
        Name::from_str("www.lab.example.").unwrap(),
        RecordType::A,
    ));
    status.set_edns(WireEdns::new(0, true, 1232).into_edns());
    let mut status_bad = status.clone();
    status_bad.set_edns(WireEdns::new(255, true, 1232).into_edns());

    for tcp in [false, true] {
        // (frame, maintained code for version0, DO, expected question count,
        // expected BADVERS). Version negotiation must beat both the wrong
        // query-count FORMERR and the unsupported-opcode NotImp dispatch.
        for (frame, expected_code, do_bit, questions, badvers) in [
            (
                two.to_vec().unwrap(),
                Some(ResponseCode::FormErr),
                false,
                2,
                false,
            ),
            (two_bad.to_vec().unwrap(), None, false, 2, true),
            (
                status.to_vec().unwrap(),
                Some(ResponseCode::NotImp),
                true,
                1,
                false,
            ),
            (status_bad.to_vec().unwrap(), None, true, 1, true),
        ] {
            let before = upstream.count();
            let result = exchange(mapped_source(), addr, &frame, tcp, NORMAL_WAIT)
                .await
                .expect("no reply to a parsed nonstandard request");
            if badvers {
                assert_eq!(result.0.queries, Message::from_vec(&frame).unwrap().queries);
                assert_badvers_with_questions(result, do_bit, 1232, questions);
            } else {
                let (message, _) = result;
                assert_eq!(
                    message.response_code,
                    expected_code.unwrap(),
                    "unexpected maintained catalog code"
                );
            }
            assert_eq!(upstream.count(), before, "dispatch reached the upstream");
        }
    }
    worker.stop().await;
}

#[tokio::test]
async fn private_reverse_negotiation_and_both_do_normalization_have_no_public_egress() {
    let upstream = CountedUpstream::start().await;
    let mut value: Value = serde_json::from_str(&worker_config(
        upstream.addr,
        json!({
            "private_reverse": {"enabled": true, "target": {"mode": "empty"}}
        }),
    ))
    .unwrap();
    value["profiles"]["adult"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "effect": "allow", "match": {"type": "suffix", "value": "arpa"},
            "reason": "reach private reverse catalog rather than policy denial"
        }));
    let worker = DnsServer::start(Config::parse(&serde_json::to_vec(&value).unwrap()).unwrap())
        .await
        .unwrap();
    for tcp in [false, true] {
        // Prove the counted public listener is connected to this worker.
        let before = upstream.count();
        let (positive, _) = wire_query(
            mapped_source(),
            worker.bind_addr(),
            if tcp {
                "second.upstream.test."
            } else {
                "app.upstream.test."
            },
            RecordType::A,
            Some(WireEdns::new(0, false, 1232)),
            tcp,
        )
        .await
        .expect("no public forwarding control");
        assert_code(&positive, ResponseCode::NoError);
        assert!(upstream.count() > before);
        for do_bit in [false, true] {
            let before = upstream.count();
            let unsupported = wire_query(
                mapped_source(),
                worker.bind_addr(),
                "1.0.10.in-addr.arpa.",
                RecordType::PTR,
                Some(WireEdns::new(255, do_bit, 1232)),
                tcp,
            )
            .await
            .expect("private reverse BADVERS missing");
            assert_badvers(unsupported, do_bit, 1232);
            let (negative, _) = wire_query(
                mapped_source(),
                worker.bind_addr(),
                "1.0.10.in-addr.arpa.",
                RecordType::PTR,
                Some(WireEdns::new(0, do_bit, 1232)),
                tcp,
            )
            .await
            .expect("private reverse version0 control missing");
            assert_code(&negative, ResponseCode::NXDomain);
            assert_normalized_edns(&negative, do_bit, 1232);
            assert!(negative.answers.is_empty());
            assert!(
                negative
                    .authorities
                    .iter()
                    .any(|rr| rr.record_type() == RecordType::SOA),
                "private catalog negative must retain SOA evidence"
            );
            assert_eq!(
                upstream.count(),
                before,
                "private reverse reached public upstream"
            );
        }
    }
    worker.stop().await;
}

#[tokio::test]
async fn full_admission_map_negotiates_before_refusing_both_do_values_on_udp_tcp() {
    let upstream = CountedUpstream::start().await;
    let worker = start_worker(
        upstream.addr,
        json!({
            "admission": {"enabled": true, "queries_per_second": 1, "burst": 1,
                "max_keys": 1, "prefix_v4": 32},
            "devices": [{"id":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee", "label":"Mapped fixture",
                "default_profile":"adult", "source_ips":["127.0.0.2","127.0.0.3"]}]
        }),
    )
    .await;
    // One real version0 query fills the sole /32 slot and reaches the owned
    // upstream. The other source has the SAME allowed profile but a new key.
    let before = upstream.count();
    let (positive, _) = wire_query(
        mapped_source(),
        worker.bind_addr(),
        "app.upstream.test.",
        RecordType::A,
        Some(WireEdns::new(0, false, 1232)),
        false,
    )
    .await
    .expect("initial admission/public-upstream control missing");
    assert_code(&positive, ResponseCode::NoError);
    assert!(upstream.count() > before);
    // This test concerns map capacity, independent of token refill. Keep the
    // bounded exchange sequence below the EXISTING default 300s idle eviction;
    // there is no raised QPS, burst, idle setting or wall-clock refill claim.
    tokio::time::timeout(NORMAL_WAIT, async {
        for tcp in [false, true] {
            for do_bit in [false, true] {
                let source = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 3));
                let before = upstream.count();
                let unsupported = wire_query(
                    source,
                    worker.bind_addr(),
                    "second.upstream.test.",
                    RecordType::A,
                    Some(WireEdns::new(1, do_bit, 1232)),
                    tcp,
                )
                .await
                .expect("full-map BADVERS missing");
                assert_badvers(unsupported, do_bit, 1232);
                let (refused, _) = wire_query(
                    source,
                    worker.bind_addr(),
                    "second.upstream.test.",
                    RecordType::A,
                    Some(WireEdns::new(0, do_bit, 1232)),
                    tcp,
                )
                .await
                .expect("full-map version0 refusal missing");
                assert_code(&refused, ResponseCode::Refused);
                assert_normalized_edns(&refused, do_bit, 1232);
                assert!(refused.answers.is_empty());
                assert_eq!(
                    upstream.count(),
                    before,
                    "full-map refusal reached upstream"
                );
            }
        }
    })
    .await
    .expect("map-full sequence exceeded its bounded pre-eviction window");
    worker.stop().await;
}
