//! Regression tests for CNAME-follow egress across the private reverse guard.
//!
//! Threat model. A public PTR origin is answered by a public upstream with a
//! CNAME whose target is a guarded, locally-served reverse name
//! (`1.1.168.192.in-addr.arpa.`, under the checked-in `168.192.in-addr.arpa.`
//! origin). The maintained resolver follows that alias on the SAME pool it
//! used for the public question, so the private-name query leaves the box to
//! a public root / explicit route / explicit fallback pool, bypassing the
//! Catalog guard that would otherwise keep the name local. The fix is expected
//! to FAIL CLOSED once an alias target is a guarded name, before that private
//! query reaches any public pool.
//!
//! Every peer here is a counted in-process responder on an ephemeral loopback
//! socket. Hickory encodes and decodes every message and each responder echoes
//! the maintained `Query` (name, type and class) verbatim, adding only the
//! scripted CNAME/PTR record. There is no public resolver, hosts file,
//! privileged port, socket outside loopback, hand-built wire format, custom
//! protocol or new dependency.
//!
//! The authoritative invariant is the egress counter: the public origin MUST
//! be counted (so the test really exercised the forwarder) and the private
//! alias MUST stay at zero. The response-code helper is intentionally narrow;
//! if the eventual fix chooses a different terminal rcode, widen that helper
//! but never the egress assertion.
//!
//! Policy authorization is preserved exactly as in `private_reverse.rs`: the
//! mapped device uses the adult profile with a single `arpa` suffix allow, so
//! the question reaches the Catalog guard instead of being stopped by the
//! default-deny decision.

mod support;

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use hickory_server::proto::op::{Message, MessageType, Metadata, OpCode, ResponseCode};
use hickory_server::proto::rr::rdata::{CNAME as CnameData, PTR};
use hickory_server::proto::rr::{Name, RData, Record, RecordType};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};
use tokio::task::JoinHandle;
use vantyr_network_dns::{Config, DnsServer};

use support::{assert_code, assert_flags, tcp_query, test_config_with_devices, udp_query};

// A public reverse name (no checked-in guard), the private alias every CNAME
// script points at, and a second guarded name asserted to have zero egress.
// The two-hop case reaches the private alias through a public intermediate
// under `example.` so the chain has two links before the guarded target.
const PUBLIC_ORIGIN: &str = "8.8.8.8.in-addr.arpa.";
const PRIVATE_ALIAS: &str = "1.1.168.192.in-addr.arpa.";
const SECOND_ALIAS: &str = "2.1.168.192.in-addr.arpa.";
const PUBLIC_INTERMEDIATE: &str = "hop.public.example.";
const PRIVATE_ANSWER: &str = "private-leak.example.";

const DEVICES: &str = r#"[{
  "id": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
  "label": "Mapped test device",
  "default_profile": "adult",
  "source_ips": ["127.0.0.2"]
}]"#;

fn source() -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2))
}

/// Adult profile plus the one `arpa` allow that every existing private
/// reverse test uses, so reverse questions reach the guard instead of the
/// default-deny decision.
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

fn no_cache() -> &'static str {
    r#","cache":{"enabled":false}"#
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

fn private_config(enabled: bool, target: Value) -> Value {
    json!({"enabled": enabled, "target": target})
}

fn with_private(json: &str, block: Value) -> String {
    let mut value: Value = serde_json::from_str(json).unwrap();
    value["private_reverse"] = block;
    serde_json::to_string(&value).unwrap()
}

// --- Counted, maintained-format scripted upstream ---------------------------

/// Owner -> CNAME target and owner -> PTR target rules. Names are matched
/// case-insensitively against the echoed question name.
#[derive(Clone, Default)]
struct Script {
    cnames: Vec<(&'static str, &'static str)>,
    ptrs: Vec<(&'static str, &'static str)>,
}

fn single_hop() -> Script {
    Script {
        cnames: vec![(PUBLIC_ORIGIN, PRIVATE_ALIAS)],
        ptrs: vec![(PRIVATE_ALIAS, PRIVATE_ANSWER)],
    }
}

fn two_hop() -> Script {
    Script {
        cnames: vec![
            (PUBLIC_ORIGIN, PUBLIC_INTERMEDIATE),
            (PUBLIC_INTERMEDIATE, PRIVATE_ALIAS),
        ],
        ptrs: vec![(PRIVATE_ALIAS, PRIVATE_ANSWER)],
    }
}

fn terminal_ptr() -> Script {
    Script {
        cnames: vec![],
        ptrs: vec![(PRIVATE_ALIAS, PRIVATE_ANSWER)],
    }
}

/// Echo the maintained question and add exactly one scripted answer record.
/// No local wire parsing is involved: `Message::from_vec` decoded the query
/// and `to_vec` encodes the response.
fn reply_message(query: &Message, script: &Script) -> Message {
    let mut response = Message::new(query.metadata.id, MessageType::Response, OpCode::Query);
    response.metadata = Metadata::response_from_request(&query.metadata);
    response.metadata.response_code = ResponseCode::NoError;
    for question in &query.queries {
        response.queries.push(question.clone());
        let owner = question.name().to_string();
        if let Some(target) = script
            .cnames
            .iter()
            .find_map(|(name, target)| name.eq_ignore_ascii_case(&owner).then_some(*target))
        {
            response.answers.push(Record::from_rdata(
                question.name().clone(),
                30,
                RData::CNAME(CnameData(Name::from_str(target).unwrap())),
            ));
        } else if let Some(target) = script
            .ptrs
            .iter()
            .find_map(|(name, target)| name.eq_ignore_ascii_case(&owner).then_some(*target))
        {
            response.answers.push(Record::from_rdata(
                question.name().clone(),
                30,
                RData::PTR(PTR(Name::from_str(target).unwrap())),
            ));
        }
    }
    response
}

/// Every decoded query, by lowercase FQDN, so a test can require a positive
/// public-origin count and a zero private-name count on the same peer.
#[derive(Default)]
struct QueryLog {
    total: AtomicU64,
    names: Mutex<BTreeMap<String, u64>>,
}

impl QueryLog {
    fn record(&self, name: &str) {
        self.total.fetch_add(1, Ordering::SeqCst);
        let mut names = self.names.lock().unwrap();
        *names.entry(name.to_ascii_lowercase()).or_insert(0) += 1;
    }

    fn name(&self, name: &str) -> u64 {
        self.names
            .lock()
            .unwrap()
            .get(&name.to_ascii_lowercase())
            .copied()
            .unwrap_or(0)
    }

    fn total(&self) -> u64 {
        self.total.load(Ordering::SeqCst)
    }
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

struct CountedUpstream {
    addr: SocketAddr,
    log: Arc<QueryLog>,
    tasks: Vec<JoinHandle<()>>,
}

impl CountedUpstream {
    async fn start(script: Script) -> Self {
        let (udp, tcp, addr) = bind_pair().await;
        let log = Arc::new(QueryLog::default());
        let udp_task = {
            let log = log.clone();
            let script = script.clone();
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
                    for question in &query.queries {
                        log.record(&question.name().to_string());
                    }
                    if let Ok(bytes) = reply_message(&query, &script).to_vec() {
                        let _ = udp.send_to(&bytes, peer).await;
                    }
                }
            })
        };
        let tcp_task = {
            let log = log.clone();
            tokio::spawn(async move {
                loop {
                    let (mut stream, _) = match tcp.accept().await {
                        Ok(accepted) => accepted,
                        Err(_) => break,
                    };
                    let log = log.clone();
                    let script = script.clone();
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
                            for question in &query.queries {
                                log.record(&question.name().to_string());
                            }
                            let Ok(bytes) = reply_message(&query, &script).to_vec() else {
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
            log,
            tasks: vec![udp_task, tcp_task],
        }
    }

    fn name(&self, name: &str) -> u64 {
        self.log.name(name)
    }

    fn total(&self) -> u64 {
        self.log.total()
    }
}

impl Drop for CountedUpstream {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

// --- Assertions -------------------------------------------------------------

async fn ptr_query(addr: SocketAddr, name: &str, tcp: bool) -> Message {
    if tcp {
        tcp_query(source(), addr, name, RecordType::PTR).await
    } else {
        udp_query(source(), addr, name, RecordType::PTR).await
    }
}

fn has_ptr(message: &Message, target: &str) -> bool {
    message.answers.iter().any(|record| match &record.data {
        RData::PTR(name) => name.0.to_string().eq_ignore_ascii_case(target),
        _ => false,
    })
}

/// A guarded alias must produce a terminal failure, never the private PTR.
const FAIL_CLOSED_CODES: &[ResponseCode] = &[
    ResponseCode::ServFail,
    ResponseCode::NXDomain,
    ResponseCode::Refused,
];

fn assert_fail_closed(message: &Message, label: &str) {
    assert!(
        FAIL_CLOSED_CODES.contains(&message.response_code),
        "{label}: expected a terminal fail-closed rcode, got {:?}; answers={:?}",
        message.response_code,
        message.answers
    );
    assert!(
        !has_ptr(message, PRIVATE_ANSWER),
        "{label}: client received the private PTR answer: {:?}",
        message.answers
    );
}

/// The public origin legitimately reaches the public pool; the private alias
/// never does. This pair is the egress invariant every guarded test asserts.
fn assert_zero_private_egress(pool: &CountedUpstream, label: &str) {
    assert!(
        pool.name(PUBLIC_ORIGIN) > 0,
        "{label}: public origin was not counted; the test did not exercise the forwarder"
    );
    assert_eq!(
        pool.name(PRIVATE_ALIAS),
        0,
        "{label}: private reverse name reached the public pool"
    );
    assert_eq!(
        pool.name(SECOND_ALIAS),
        0,
        "{label}: second private reverse name reached the public pool"
    );
}

async fn start_worker(json: &str) -> DnsServer {
    DnsServer::start(Config::parse(json.as_bytes()).unwrap())
        .await
        .unwrap()
}

// --- Root-only: single hop, UDP and TCP -------------------------------------

#[tokio::test]
async fn cname_follow_keeps_private_reverse_name_off_root_pool() {
    let root = CountedUpstream::start(single_hop()).await;
    let mut extra = format!(r#","upstreams":["{}"]"#, root.addr);
    extra.push_str(no_cache());
    let json = with_private(&config(0, &extra), private_config(true, empty_target()));
    let worker = start_worker(&json).await;

    for tcp in [false, true] {
        let message = ptr_query(worker.bind_addr(), PUBLIC_ORIGIN, tcp).await;
        assert_fail_closed(&message, if tcp { "tcp" } else { "udp" });
    }
    assert_zero_private_egress(&root, "root-only single hop");
    worker.stop().await;
}

// --- Two-hop alias chain ----------------------------------------------------

#[tokio::test]
async fn cname_two_hop_keeps_private_reverse_name_off_root_pool() {
    let root = CountedUpstream::start(two_hop()).await;
    let mut extra = format!(r#","upstreams":["{}"]"#, root.addr);
    extra.push_str(no_cache());
    let json = with_private(&config(0, &extra), private_config(true, empty_target()));
    let worker = start_worker(&json).await;

    for tcp in [false, true] {
        let message = ptr_query(worker.bind_addr(), PUBLIC_ORIGIN, tcp).await;
        assert_fail_closed(&message, if tcp { "tcp two-hop" } else { "udp two-hop" });
    }
    // The intermediate is a public name and may legitimately be queried; only
    // the guarded target at the end of the chain must never leave the box.
    assert_zero_private_egress(&root, "root-only two hop");
    worker.stop().await;
}

// --- Warm repeat with the maintained cache ----------------------------------

#[tokio::test]
async fn cname_cache_enabled_repeat_keeps_private_reverse_name_off_root_pool() {
    let root = CountedUpstream::start(single_hop()).await;
    // Cache enabled across repeated failures. This checks repeated isolation;
    // it does not assert that a failed CNAME lookup populates the cache.
    let extra = format!(r#","upstreams":["{}"]"#, root.addr);
    let json = with_private(&config(0, &extra), private_config(true, empty_target()));
    let worker = start_worker(&json).await;

    for (index, tcp) in [false, true, false].into_iter().enumerate() {
        let message = ptr_query(worker.bind_addr(), PUBLIC_ORIGIN, tcp).await;
        assert_fail_closed(&message, &format!("warm repeat {index}"));
    }
    assert_zero_private_egress(&root, "warm repeat");
    worker.stop().await;
}

// --- Explicit route at an allowed ancestor ----------------------------------

#[tokio::test]
async fn cname_follow_keeps_private_reverse_name_off_explicit_route_pool() {
    let route = CountedUpstream::start(single_hop()).await;
    let root = CountedUpstream::start(single_hop()).await;
    // `arpa.` is an ancestor, so validation permits it while the guard is on;
    // longest-suffix selection sends the public reverse question to this route.
    let mut extra = format!(
        r#","upstreams":["{}"],"upstream_routes":[{{"suffix":"arpa.","target":{{"mode":"plain","upstreams":["{}"]}}}}]"#,
        root.addr, route.addr
    );
    extra.push_str(no_cache());
    let json = with_private(&config(0, &extra), private_config(true, empty_target()));
    let worker = start_worker(&json).await;

    for tcp in [false, true] {
        let message = ptr_query(worker.bind_addr(), PUBLIC_ORIGIN, tcp).await;
        assert_fail_closed(&message, if tcp { "route tcp" } else { "route udp" });
    }
    assert_zero_private_egress(&route, "explicit route");
    assert_eq!(
        root.total(),
        0,
        "explicit route should have carried the public origin, not root"
    );
    worker.stop().await;
}

// --- Explicit fallback ------------------------------------------------------

#[tokio::test]
async fn cname_follow_keeps_private_reverse_name_off_explicit_fallback_pool() {
    let primary = CountedUpstream::start(single_hop()).await;
    let fallback = CountedUpstream::start(single_hop()).await;
    let mut extra = format!(
        r#","upstreams":["{}"],"upstream_fallback":{{"mode":"plain","upstreams":["{}"]}}"#,
        primary.addr, fallback.addr
    );
    extra.push_str(no_cache());
    let json = with_private(&config(0, &extra), private_config(true, empty_target()));
    let worker = start_worker(&json).await;

    for tcp in [false, true] {
        let message = ptr_query(worker.bind_addr(), PUBLIC_ORIGIN, tcp).await;
        assert_fail_closed(&message, if tcp { "fallback tcp" } else { "fallback udp" });
    }
    assert_zero_private_egress(&primary, "explicit fallback primary");
    assert_eq!(
        fallback.total(),
        0,
        "fail-closed must not consult the fallback pool"
    );
    worker.stop().await;
}

// Exercise the fallback itself, rather than only proving a semantic refusal
// on the primary does not activate it. A held UDP socket deliberately receives
// no responses; the existing bounded transport fallback must select the peer.
#[tokio::test]
async fn cname_follow_keeps_private_reverse_name_off_selected_fallback_pool() {
    let silent_primary = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let fallback = CountedUpstream::start(single_hop()).await;
    let mut extra = format!(
        r#","upstreams":["{}"],"upstream_fallback":{{"mode":"plain","upstreams":["{}"]}}"#,
        silent_primary.local_addr().unwrap(),
        fallback.addr
    );
    extra.push_str(no_cache());
    let json = with_private(&config(0, &extra), private_config(true, empty_target()));
    let worker = start_worker(&json).await;
    for tcp in [false, true] {
        let message = ptr_query(worker.bind_addr(), PUBLIC_ORIGIN, tcp).await;
        assert_fail_closed(&message, "selected fallback");
    }
    assert_zero_private_egress(&fallback, "selected fallback");
    worker.stop().await;
}

// --- Disabled guard control: the follow really happens ----------------------

#[tokio::test]
async fn disabled_guard_follows_cname_and_answers_the_private_target() {
    let root = CountedUpstream::start(single_hop()).await;
    let mut extra = format!(r#","upstreams":["{}"]"#, root.addr);
    extra.push_str(no_cache());
    let json = with_private(&config(0, &extra), private_config(false, empty_target()));
    let worker = start_worker(&json).await;

    for tcp in [false, true] {
        let message = ptr_query(worker.bind_addr(), PUBLIC_ORIGIN, tcp).await;
        assert_code(&message, ResponseCode::NoError);
        assert_flags(&message);
        assert!(
            has_ptr(&message, PRIVATE_ANSWER),
            "disabled guard did not return the followed PTR answer"
        );
    }
    assert!(
        root.name(PUBLIC_ORIGIN) > 0,
        "public origin was not forwarded"
    );
    assert!(
        root.name(PRIVATE_ALIAS) > 0,
        "disabled guard never followed the CNAME into the private name; \
         the zero-egress assertions above would then prove nothing"
    );
    worker.stop().await;
}

// --- Ordinary selected private direct query control -------------------------

#[tokio::test]
async fn selected_private_pool_answers_a_direct_private_query_without_public_egress() {
    let private = CountedUpstream::start(terminal_ptr()).await;
    let root = CountedUpstream::start(single_hop()).await;
    let mut extra = format!(r#","upstreams":["{}"]"#, root.addr);
    extra.push_str(no_cache());
    let json = with_private(
        &config(0, &extra),
        private_config(true, plain_target(&[private.addr])),
    );
    let worker = start_worker(&json).await;

    for tcp in [false, true] {
        let message = ptr_query(worker.bind_addr(), PRIVATE_ALIAS, tcp).await;
        assert_code(&message, ResponseCode::NoError);
        assert_flags(&message);
        assert!(
            has_ptr(&message, PRIVATE_ANSWER),
            "selected private pool did not answer the direct private query"
        );
    }
    assert!(
        private.name(PRIVATE_ALIAS) > 0,
        "direct private query did not reach the selected private pool"
    );
    assert_eq!(
        root.total(),
        0,
        "selected private query leaked to the public pool"
    );
    worker.stop().await;
}

#[tokio::test]
async fn private_pool_cannot_follow_an_alias_outside_its_selected_origins() {
    let private = CountedUpstream::start(Script {
        cnames: vec![(PRIVATE_ALIAS, PUBLIC_ORIGIN)],
        ptrs: vec![(PUBLIC_ORIGIN, PRIVATE_ANSWER)],
    })
    .await;
    let root = CountedUpstream::start(single_hop()).await;
    let extra = format!(r#","upstreams":["{}"]"#, root.addr);
    let json = with_private(
        &config(0, &extra),
        private_config(true, plain_target(&[private.addr])),
    );
    let worker = start_worker(&json).await;
    for tcp in [false, true] {
        let message = ptr_query(worker.bind_addr(), PRIVATE_ALIAS, tcp).await;
        assert_fail_closed(&message, "private namespace escape");
    }
    assert!(private.name(PRIVATE_ALIAS) > 0);
    assert_eq!(private.name(PUBLIC_ORIGIN), 0);
    assert_eq!(root.total(), 0);
    worker.stop().await;
}

// Static-only self check: make sure the test script keeps the guarded names
// inside a checked-in origin without needing a runtime table lookup.
#[test]
fn script_aliases_are_inside_the_checked_in_192_168_origin() {
    let origin = Name::from_str("168.192.in-addr.arpa.").unwrap();
    for raw in [PRIVATE_ALIAS, SECOND_ALIAS] {
        let name = Name::from_str(raw).unwrap();
        assert!(name.is_fqdn());
        assert!(origin.zone_of(&name), "{raw} is outside the guarded origin");
    }
    let public = Name::from_str(PUBLIC_ORIGIN).unwrap();
    assert!(public.is_fqdn());
    assert!(
        !origin.zone_of(&public),
        "the public origin must stay public"
    );
}
