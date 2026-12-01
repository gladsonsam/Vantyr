//! Real UDP/TCP characterization of client EDNS handling.
//!
//! Every query below is encoded and decoded by the maintained Hickory message
//! types; only the two-byte TCP length prefix is written here, exactly as in
//! the existing socket helpers. The upstream is a counted loopback listener
//! that decodes each forwarded query with Hickory and records its OPT record,
//! so the resolver's own wire behaviour is observed rather than inferred.
//!
//! Baseline characterization against unchanged production source established
//! client-option echo. These regressions now require unsupported options to be
//! absent while preserving response header semantics and client DO copying.
//! They do not implement configurable upstream DO or ECS forwarding. Default
//! upstream behaviour is characterized only for this no-validator config.

mod support;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hickory_server::proto::op::{
    Edns, Message, MessageType, Metadata, OpCode, Query, ResponseCode,
};
use hickory_server::proto::rr::rdata::opt::{ClientSubnet, EdnsCode, EdnsOption};
use hickory_server::proto::rr::rdata::A as AData;
use hickory_server::proto::rr::{Name, RData, Record, RecordType};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, UdpSocket};
use vantyr_network_dns::{Config, DnsServer};

use support::{addresses, assert_code, test_config};

const UNKNOWN_OPTION_CODE: u16 = 65_200;
const UNKNOWN_OPTION_DATA: [u8; 4] = [0xde, 0xad, 0xbe, 0xef];

fn mapped_source() -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2))
}

/// One client OPT record, kept as values so the same expectation can be
/// checked against the decoded response and replayed on another transport.
#[derive(Clone)]
struct ClientEdns {
    dnssec_ok: bool,
    max_payload: u16,
    ecs: Option<(IpAddr, u8, u8)>,
    unknown_code: u16,
    unknown_data: Vec<u8>,
}

fn client_edns(dnssec_ok: bool, max_payload: u16, ecs: Option<(IpAddr, u8, u8)>) -> ClientEdns {
    ClientEdns {
        dnssec_ok,
        max_payload,
        ecs,
        unknown_code: UNKNOWN_OPTION_CODE,
        unknown_data: UNKNOWN_OPTION_DATA.to_vec(),
    }
}

impl ClientEdns {
    fn into_edns(self) -> Edns {
        let mut edns = Edns::new();
        edns.set_dnssec_ok(self.dnssec_ok);
        edns.set_max_payload(self.max_payload);
        edns.set_version(0);
        if let Some((address, source_prefix, scope_prefix)) = self.ecs {
            edns.options_mut()
                .insert(EdnsOption::Subnet(ClientSubnet::new(
                    address,
                    source_prefix,
                    scope_prefix,
                )));
        }
        edns.options_mut()
            .insert(EdnsOption::Unknown(self.unknown_code, self.unknown_data));
        edns
    }
}

/// Keep header/DO contracts while unsupported options remain absent.
fn assert_response_edns(response: &Message, expected: &ClientEdns) {
    let edns = response.edns.as_ref().expect("response OPT missing");
    assert_eq!(edns.flags().dnssec_ok, expected.dnssec_ok);
    assert_eq!(edns.max_payload(), expected.max_payload);
    assert_eq!(edns.version(), 0);
    assert!(
        edns.options().as_ref().is_empty(),
        "unsupported options echoed"
    );
    support::assert_flags(response);
}

fn client_message(name: &str, qtype: RecordType, edns: ClientEdns) -> Message {
    let mut message = Message::new(0x4a21, MessageType::Query, OpCode::Query);
    message.metadata.recursion_desired = true;
    message.metadata.checking_disabled = true;
    message.add_query(Query::query(Name::from_str(name).unwrap(), qtype));
    message.set_edns(edns.into_edns());
    message
}

async fn edns_query(
    source: IpAddr,
    server: SocketAddr,
    name: &str,
    qtype: RecordType,
    edns: ClientEdns,
    tcp: bool,
) -> Message {
    wire_query(source, server, client_message(name, qtype, edns), tcp).await
}

async fn wire_query(source: IpAddr, server: SocketAddr, message: Message, tcp: bool) -> Message {
    let bytes = message.to_vec().unwrap();
    if !tcp {
        let client = UdpSocket::bind(SocketAddr::new(source, 0)).await.unwrap();
        client.send_to(&bytes, server).await.unwrap();
        let mut buffer = vec![0u8; 4096];
        let (len, _) = tokio::time::timeout(Duration::from_secs(6), client.recv_from(&mut buffer))
            .await
            .expect("UDP EDNS query timed out")
            .unwrap();
        Message::from_vec(&buffer[..len]).unwrap()
    } else {
        let socket = TcpSocket::new_v4().unwrap();
        socket.bind(SocketAddr::new(source, 0)).unwrap();
        let mut stream = socket.connect(server).await.unwrap();
        stream
            .write_all(&(bytes.len() as u16).to_be_bytes())
            .await
            .unwrap();
        stream.write_all(&bytes).await.unwrap();
        let mut prefix = [0u8; 2];
        tokio::time::timeout(Duration::from_secs(6), stream.read_exact(&mut prefix))
            .await
            .expect("TCP EDNS header timed out")
            .unwrap();
        let mut body = vec![0u8; u16::from_be_bytes(prefix) as usize];
        tokio::time::timeout(Duration::from_secs(6), stream.read_exact(&mut body))
            .await
            .expect("TCP EDNS body timed out")
            .unwrap();
        Message::from_vec(&body).unwrap()
    }
}

// --- Counted, decoding loopback upstream ------------------------------------

#[derive(Clone, Debug)]
struct UpstreamEdnsView {
    version: u8,
    dnssec_ok: bool,
    max_payload: u16,
    has_ecs: bool,
    option_count: usize,
}

#[derive(Clone, Debug)]
struct UpstreamQueryView {
    name: String,
    edns: Option<UpstreamEdnsView>,
}

/// A loopback UDP/TCP listener that counts forwarded queries and records what
/// the maintained resolver actually put on the wire. Encoding and decoding are
/// Hickory's; only the TCP length prefix is handled by hand.
struct CountedUpstream {
    addr: SocketAddr,
    queries: Arc<Mutex<Vec<UpstreamQueryView>>>,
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
        let queries = Arc::new(Mutex::new(Vec::new()));

        let udp_queries = queries.clone();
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
                udp_queries.lock().unwrap().push(view_request(&request));
                if let Ok(bytes) = answer_request(&request).to_vec() {
                    let _ = udp.send_to(&bytes, peer).await;
                }
            }
        });

        let tcp_queries = queries.clone();
        let tcp_task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = tcp.accept().await else {
                    break;
                };
                let recorded = tcp_queries.clone();
                tokio::spawn(async move {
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
                    recorded.lock().unwrap().push(view_request(&request));
                    if let Ok(bytes) = answer_request(&request).to_vec() {
                        let _ = stream.write_all(&(bytes.len() as u16).to_be_bytes()).await;
                        let _ = stream.write_all(&bytes).await;
                    }
                });
            }
        });

        Self {
            addr,
            queries,
            tasks: vec![udp_task, tcp_task],
        }
    }

    fn recorded(&self) -> Vec<UpstreamQueryView> {
        self.queries.lock().unwrap().clone()
    }
}

impl Drop for CountedUpstream {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

fn view_request(request: &Message) -> UpstreamQueryView {
    let name = request
        .queries
        .first()
        .map(|query| query.name().to_string().to_ascii_lowercase())
        .unwrap_or_default();
    let edns = request.edns.as_ref().map(|edns| UpstreamEdnsView {
        version: edns.version(),
        dnssec_ok: edns.flags().dnssec_ok,
        max_payload: edns.max_payload(),
        has_ecs: edns.option(EdnsCode::Subnet).is_some(),
        option_count: edns.options().as_ref().len(),
    });
    UpstreamQueryView { name, edns }
}

fn answer_request(request: &Message) -> Message {
    let owner = request
        .queries
        .first()
        .expect("forwarded query has one question")
        .name()
        .clone();
    let address = match owner.to_string().to_ascii_lowercase().as_str() {
        "app.upstream.test." => Some(Ipv4Addr::new(192, 0, 2, 30)),
        "second.upstream.test." => Some(Ipv4Addr::new(192, 0, 2, 31)),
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
        .insert(EdnsOption::Unknown(65201, vec![1, 2, 3]));
    response.set_edns(edns);
    response.queries = request.queries.clone();
    response.metadata = metadata;
    response
}

// --- Fixtures ---------------------------------------------------------------

async fn start_worker(extra: &str) -> DnsServer {
    let config = test_config(0, extra);
    DnsServer::start(Config::parse(config.as_bytes()).unwrap())
        .await
        .unwrap()
}

fn forwarding_config(port: u16, upstream: SocketAddr, max_entries: u64) -> String {
    let mut value: Value = serde_json::from_str(&test_config(port, "")).unwrap();
    value["upstreams"] = json!([upstream.to_string()]);
    value["cache"] = json!({"max_entries": max_entries});
    serde_json::to_string(&value).unwrap()
}

// --- UDP/TCP wire behaviour -------------------------------------------------

#[tokio::test]
async fn do_payload_and_version_zero_are_preserved_on_udp_and_tcp() {
    let worker = start_worker("").await;
    let addr = worker.bind_addr();
    let source = mapped_source();

    for tcp in [false, true] {
        for (do_bit, payload) in [
            (false, 512u16),
            (true, 1232u16),
            (false, 4096u16),
            (true, 4096u16),
        ] {
            let expected = client_edns(do_bit, payload, None);
            let response = edns_query(
                source,
                addr,
                "www.lab.example.",
                RecordType::A,
                expected.clone(),
                tcp,
            )
            .await;
            assert_code(&response, ResponseCode::NoError);
            assert!(
                !addresses(&response).is_empty(),
                "allowed local answer missing on tcp={tcp}"
            );
            assert_response_edns(&response, &expected);
        }
    }
    worker.stop().await;
}

#[tokio::test]
async fn unsupported_options_omitted_on_fresh_and_warm_cache_over_both_transports() {
    let upstream = CountedUpstream::start().await;
    let config = forwarding_config(0, upstream.addr, 16);
    let worker = DnsServer::start(Config::parse(config.as_bytes()).unwrap())
        .await
        .unwrap();
    let addr = worker.bind_addr();
    let source = mapped_source();

    // Fresh UDP resolution: the answer is really from the counted upstream.
    let first = client_edns(
        true,
        1232,
        Some((IpAddr::V4(Ipv4Addr::new(203, 0, 113, 0)), 24, 0)),
    );
    let response = edns_query(
        source,
        addr,
        "app.upstream.test.",
        RecordType::A,
        first.clone(),
        false,
    )
    .await;
    assert_code(&response, ResponseCode::NoError);
    assert!(addresses(&response).contains(&IpAddr::V4(Ipv4Addr::new(192, 0, 2, 30))));
    assert_response_edns(&response, &first);

    // Warm cache with a DIFFERENT client subnet, DNSSEC bit and payload. The
    // answer is the cached one, but response metadata still follows this request, with no options.
    let cached = client_edns(
        false,
        4096,
        Some((IpAddr::V4(Ipv4Addr::new(198, 51, 100, 0)), 24, 0)),
    );
    let response = edns_query(
        source,
        addr,
        "app.upstream.test.",
        RecordType::A,
        cached.clone(),
        false,
    )
    .await;
    assert_code(&response, ResponseCode::NoError);
    assert!(addresses(&response).contains(&IpAddr::V4(Ipv4Addr::new(192, 0, 2, 30))));
    assert_response_edns(&response, &cached);

    // TCP fresh on a second name, then TCP cache hit with a third subnet.
    let tcp_fresh = client_edns(
        true,
        1232,
        Some((IpAddr::V4(Ipv4Addr::new(192, 0, 2, 0)), 24, 0)),
    );
    let response = edns_query(
        source,
        addr,
        "second.upstream.test.",
        RecordType::A,
        tcp_fresh.clone(),
        true,
    )
    .await;
    assert_code(&response, ResponseCode::NoError);
    assert!(addresses(&response).contains(&IpAddr::V4(Ipv4Addr::new(192, 0, 2, 31))));
    assert_response_edns(&response, &tcp_fresh);

    let tcp_cached = client_edns(
        false,
        1232,
        Some((IpAddr::V4(Ipv4Addr::new(10, 0, 0, 0)), 8, 0)),
    );
    let response = edns_query(
        source,
        addr,
        "second.upstream.test.",
        RecordType::A,
        tcp_cached.clone(),
        true,
    )
    .await;
    assert_code(&response, ResponseCode::NoError);
    assert!(addresses(&response).contains(&IpAddr::V4(Ipv4Addr::new(192, 0, 2, 31))));
    assert_response_edns(&response, &tcp_cached);

    // Upstream negative answer: an error response carries sanitized response OPT.
    let error = client_edns(
        true,
        1232,
        Some((IpAddr::V4(Ipv4Addr::new(203, 0, 113, 0)), 24, 0)),
    );
    let response = edns_query(
        source,
        addr,
        "app.absent.upstream.test.",
        RecordType::A,
        error.clone(),
        false,
    )
    .await;
    assert_code(&response, ResponseCode::NXDomain);
    assert_response_edns(&response, &error);

    worker.stop().await;

    let recorded = upstream.recorded();
    assert!(
        recorded.len() >= 2,
        "counted upstream saw no forwarded queries"
    );
    for name in ["app.upstream.test.", "second.upstream.test."] {
        assert_eq!(
            recorded.iter().filter(|view| view.name == name).count(),
            1,
            "warm query must reuse one cached origin answer for {name}"
        );
    }
    for view in &recorded {
        let edns = view
            .edns
            .as_ref()
            .expect("the forwarder sends an OPT record to its upstream");
        assert_eq!(edns.option_count, 0, "client options reached upstream");
        assert!(
            !edns.has_ecs,
            "client subnet reached the upstream for {}",
            view.name
        );
        assert_eq!(edns.version, 0, "unexpected upstream EDNS version");
        assert!(edns.max_payload >= 512);
    }
}

#[tokio::test]
async fn unsupported_options_omitted_on_denial_error_and_synthetic_paths() {
    let source = mapped_source();
    let subnet = Some((IpAddr::V4(Ipv4Addr::new(203, 0, 113, 0)), 24, 0));

    // Direct NXDOMAIN denial.
    let worker = start_worker("").await;
    let edns = client_edns(true, 1232, subnet);
    let response = edns_query(
        source,
        worker.bind_addr(),
        "blocked.lab.example.",
        RecordType::A,
        edns.clone(),
        false,
    )
    .await;
    assert_code(&response, ResponseCode::NXDomain);
    assert_response_edns(&response, &edns);
    worker.stop().await;

    // REFUSED denial.
    let worker = start_worker(r#", "deny": {"mode": "refused"}"#).await;
    let edns = client_edns(false, 4096, subnet);
    let response = edns_query(
        source,
        worker.bind_addr(),
        "blocked.lab.example.",
        RecordType::A,
        edns.clone(),
        true,
    )
    .await;
    assert_code(&response, ResponseCode::Refused);
    assert_response_edns(&response, &edns);
    worker.stop().await;

    // Sinkhole denial carries synthesized answers.
    let worker =
        start_worker(r#", "deny": {"mode": "sinkhole", "ipv4": "192.0.2.0", "ttl": 30}"#).await;
    let edns = client_edns(true, 1232, subnet);
    let response = edns_query(
        source,
        worker.bind_addr(),
        "blocked.lab.example.",
        RecordType::A,
        edns.clone(),
        false,
    )
    .await;
    assert_code(&response, ResponseCode::NoError);
    assert!(addresses(&response).contains(&IpAddr::V4(Ipv4Addr::new(192, 0, 2, 0))));
    assert_response_edns(&response, &edns);
    worker.stop().await;

    // Synthetic operator answer, built without consulting an upstream.
    let worker = start_worker(
        r#", "rewrites": [{"type": "a", "name": "rewrite.lab.example.", "ttl": 55, "addr": "192.0.2.55"}]"#,
    )
    .await;
    let edns = client_edns(false, 1232, subnet);
    let response = edns_query(
        source,
        worker.bind_addr(),
        "rewrite.lab.example.",
        RecordType::A,
        edns.clone(),
        true,
    )
    .await;
    assert_code(&response, ResponseCode::NoError);
    assert!(addresses(&response).contains(&IpAddr::V4(Ipv4Addr::new(192, 0, 2, 55))));
    assert_response_edns(&response, &edns);
    worker.stop().await;

    // Final shaping turns an allowed answer into an error.
    let worker = start_worker(r#", "cache": {"bogus_nxdomain_ips": ["192.0.2.10"]}"#).await;
    let edns = client_edns(true, 4096, subnet);
    let response = edns_query(
        source,
        worker.bind_addr(),
        "www.lab.example.",
        RecordType::A,
        edns.clone(),
        false,
    )
    .await;
    assert_code(&response, ResponseCode::NXDomain);
    assert_response_edns(&response, &edns);
    worker.stop().await;
}

#[tokio::test]
async fn default_resolver_upstream_gets_no_client_subnet_and_its_do_is_independent() {
    let upstream = CountedUpstream::start().await;
    let config = forwarding_config(0, upstream.addr, 0);
    let worker = DnsServer::start(Config::parse(config.as_bytes()).unwrap())
        .await
        .unwrap();
    let addr = worker.bind_addr();
    let source = mapped_source();

    // With the response cache disabled, both client DNSSEC values force a real
    // upstream query, while the two client subnets differ from each other.
    for (do_bit, subnet_address) in [
        (true, Ipv4Addr::new(203, 0, 113, 0)),
        (false, Ipv4Addr::new(198, 51, 100, 0)),
    ] {
        let edns = client_edns(do_bit, 1232, Some((IpAddr::V4(subnet_address), 24, 0)));
        let response = edns_query(
            source,
            addr,
            "app.upstream.test.",
            RecordType::A,
            edns.clone(),
            false,
        )
        .await;
        assert_code(&response, ResponseCode::NoError);
        assert_response_edns(&response, &edns);
    }
    worker.stop().await;

    let recorded = upstream.recorded();
    assert!(
        recorded.len() >= 2,
        "both uncached queries must reach the counted upstream"
    );
    let mut upstream_do = None;
    for view in &recorded {
        let edns = view
            .edns
            .as_ref()
            .expect("the forwarder sends an OPT record to its upstream");
        assert_eq!(edns.option_count, 0, "client options reached upstream");
        assert!(
            !edns.has_ecs,
            "client subnet reached the upstream for {}",
            view.name
        );
        match upstream_do {
            Some(observed) => assert_eq!(
                edns.dnssec_ok, observed,
                "upstream DNSSEC bit followed the client bit"
            ),
            None => upstream_do = Some(edns.dnssec_ok),
        }
    }
    assert_eq!(
        upstream_do,
        Some(false),
        "no validator is configured, so the forwarder must not set DO upstream"
    );
}

#[tokio::test]
async fn no_client_opt_means_no_response_opt_on_udp_and_tcp() {
    let worker = start_worker("").await;
    for tcp in [false, true] {
        for (name, code) in [
            ("www.lab.example.", ResponseCode::NoError),
            ("blocked.lab.example.", ResponseCode::NXDomain),
        ] {
            let mut message = client_message(name, RecordType::A, client_edns(true, 1232, None));
            message.edns = None;
            let response = wire_query(mapped_source(), worker.bind_addr(), message, tcp).await;
            assert_code(&response, code);
            support::assert_flags(&response);
            assert!(response.edns.is_none());
        }
    }
    worker.stop().await;
}

#[tokio::test]
async fn list_rewrite_and_any_refusal_omit_options_without_origin_egress() {
    let upstream = CountedUpstream::start().await;
    let path = std::env::temp_dir().join(format!("vantyr-edns-{}.txt", uuid::Uuid::new_v4()));
    std::fs::write(
        &path,
        "||rewrite.test^$dnsrewrite=192.0.2.44\n||empty.test^$dnsrewrite=NOERROR;;\n",
    )
    .unwrap();
    let mut config: Value = serde_json::from_str(&forwarding_config(0, upstream.addr, 16)).unwrap();
    config["admission"] = json!({"any_guard": true});
    config["filter"] = json!({"sources": [{"id": "edns-test", "format": "abp", "path": path}]});
    let worker = DnsServer::start(Config::parse(&serde_json::to_vec(&config).unwrap()).unwrap())
        .await
        .unwrap();
    // Compiled source bytes now live in the immutable worker snapshot.
    std::fs::remove_file(path).unwrap();
    for tcp in [false, true] {
        for (name, qtype, code) in [
            ("rewrite.test.", RecordType::A, ResponseCode::NoError),
            ("rewrite.test.", RecordType::TXT, ResponseCode::NoError),
            ("empty.test.", RecordType::A, ResponseCode::NoError),
            ("any.test.", RecordType::ANY, ResponseCode::Refused),
        ] {
            let edns = client_edns(true, 1232, Some(("203.0.113.0".parse().unwrap(), 24, 0)));
            let response = edns_query(
                mapped_source(),
                worker.bind_addr(),
                name,
                qtype,
                edns.clone(),
                tcp,
            )
            .await;
            assert_code(&response, code);
            assert_response_edns(&response, &edns);
            if name == "rewrite.test." && qtype == RecordType::A {
                assert!(addresses(&response).contains(&"192.0.2.44".parse().unwrap()));
            } else {
                assert!(response.answers.is_empty());
            }
        }
    }
    worker.stop().await;
    assert!(upstream.recorded().is_empty());
}
