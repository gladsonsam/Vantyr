//! Real UDP/TCP wire tests for the bounded operator-local upstream ordering and
//! concurrency settings. Every upstream is an in-process, counted DNS responder
//! (or a silent peer) on an ephemeral loopback socket. No public resolver, host
//! resolver, hosts file, firewall, privileged port or socket outside loopback
//! is used.
//!
//! These tests measure only observable peer selection and completion: they do
//! not assert a "fastest" guarantee, an active health probe, an exact RTT or a
//! parallel first-success cancellation. The response cache is disabled in
//! every worker here so each client query performs one real upstream lookup.

mod support;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};
use tokio::task::JoinHandle;

use family_dns::{Config, DnsServer};
use hickory_server::proto::op::{Message, MessageType, Metadata, OpCode, ResponseCode};
use hickory_server::proto::rr::rdata::A as AData;
use hickory_server::proto::rr::{RData, Record, RecordType};
use serde_json::json;
use support::{addresses, assert_code, tcp_query, test_config, udp_query};

fn source() -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2))
}

fn answer_ip(last: u8) -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(192, 0, 2, last))
}

fn question_name(index: usize, scope: &str) -> String {
    format!("q{index}.{scope}.test.")
}

/// Build a worker config with one explicit selection block and the cache off.
fn worker_config(upstreams: &[SocketAddr], strategy: &str, concurrency: usize) -> String {
    let peers: Vec<String> = upstreams.iter().map(ToString::to_string).collect();
    let extra = format!(
        r#","upstreams":{},"cache":{{"enabled":false}},"upstream_selection":{{"strategy":"{}","concurrency":{}}}"#,
        json!(peers),
        strategy,
        concurrency
    );
    test_config(0, &extra)
}

/// A valid A response for the question actually received, so a real Hickory
/// resolver accepts it and the worker's policy can shape it normally.
fn answer_message(query: &Message, answer: Ipv4Addr) -> Message {
    let mut response = Message::new(query.metadata.id, MessageType::Response, OpCode::Query);
    response.metadata = Metadata::response_from_request(&query.metadata);
    response.metadata.response_code = ResponseCode::NoError;
    if let Some(question) = query.queries.first() {
        response.queries.push(question.clone());
        response.answers.push(Record::from_rdata(
            question.name().clone(),
            30,
            RData::A(AData(answer)),
        ));
    }
    response
}

/// Bind a UDP socket and a TCP listener on the same loopback port, retrying the
/// pair on the rare port collision exactly as the existing socket tests do.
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

/// One counted upstream that answers every A question with a fixed address.
/// The counters are incremented on each received DNS message, on both UDP and
/// TCP, so a fan-out or a retry cannot hide behind an unanswered query.
struct CountedUpstream {
    addr: SocketAddr,
    udp_queries: Arc<AtomicU64>,
    tcp_queries: Arc<AtomicU64>,
    tasks: Vec<JoinHandle<()>>,
}

impl CountedUpstream {
    async fn start(answer: Ipv4Addr) -> Self {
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
                    if let Ok(bytes) = answer_message(&query, answer).to_vec() {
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
                            let Ok(bytes) = answer_message(&query, answer).to_vec() else {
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

    fn queries(&self) -> u64 {
        self.udp_queries.load(Ordering::SeqCst) + self.tcp_queries.load(Ordering::SeqCst)
    }
}

impl Drop for CountedUpstream {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// A terminal SERVFAIL response, used to make a failing peer fail fast. The
/// maintained pool treats this error as terminal for that peer and moves to the
/// next one; it is not converted into a DNS answer or an implicit fallback.
fn servfail_message(query: &Message) -> Message {
    let mut response = Message::error_msg(query.metadata.id, OpCode::Query, ResponseCode::ServFail);
    response.metadata = Metadata::response_from_request(&query.metadata);
    response.metadata.response_code = ResponseCode::ServFail;
    if let Some(question) = query.queries.first() {
        response.queries.push(question.clone());
    }
    response
}

/// A counted failing peer in one of two honest modes:
/// `Servfail` replies immediately with a terminal SERVFAIL, so the maintained
/// pool can move to the next peer within the same bounded lookup; `Silent`
/// never replies, so its transport timeout is recorded as a failure penalty
/// for the decayed-SRTT ordering test. Both modes count every received query.
struct FailingPeer {
    addr: SocketAddr,
    udp_queries: Arc<AtomicU64>,
    tcp_queries: Arc<AtomicU64>,
    tasks: Vec<JoinHandle<()>>,
}

impl FailingPeer {
    async fn start(servfail: bool) -> Self {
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
                    if servfail {
                        if let Ok(bytes) = servfail_message(&query).to_vec() {
                            let _ = udp.send_to(&bytes, peer).await;
                        }
                    }
                }
            })
        };
        let tcp_task = {
            let counter = tcp_queries.clone();
            tokio::spawn(async move {
                let mut held = Vec::new();
                while let Ok((mut stream, _)) = tcp.accept().await {
                    counter.fetch_add(1, Ordering::SeqCst);
                    if !servfail {
                        if held.len() < 32 {
                            held.push(stream);
                        }
                        continue;
                    }
                    let mut prefix = [0u8; 2];
                    while stream.read_exact(&mut prefix).await.is_ok() {
                        let mut buffer = vec![0u8; u16::from_be_bytes(prefix) as usize];
                        if stream.read_exact(&mut buffer).await.is_err() {
                            break;
                        }
                        let Ok(query) = Message::from_vec(&buffer) else {
                            break;
                        };
                        let Ok(bytes) = servfail_message(&query).to_vec() else {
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

    fn queries(&self) -> u64 {
        self.udp_queries.load(Ordering::SeqCst) + self.tcp_queries.load(Ordering::SeqCst)
    }
}

impl Drop for FailingPeer {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

async fn assert_answered(server: SocketAddr, name: &str, expected: IpAddr, tcp: bool) {
    let message = if tcp {
        tcp_query(source(), server, name, RecordType::A).await
    } else {
        udp_query(source(), server, name, RecordType::A).await
    };
    assert_code(&message, ResponseCode::NoError);
    assert!(
        addresses(&message).contains(&expected),
        "{name} (tcp={tcp}) expected {expected}, got {:?}",
        addresses(&message)
    );
}

#[tokio::test]
async fn user_provided_order_with_serial_concurrency_never_fans_out() {
    let first = CountedUpstream::start(Ipv4Addr::new(192, 0, 2, 41)).await;
    let second = CountedUpstream::start(Ipv4Addr::new(192, 0, 2, 42)).await;
    let third = CountedUpstream::start(Ipv4Addr::new(192, 0, 2, 43)).await;
    let worker = DnsServer::start(
        Config::parse(
            worker_config(
                &[first.addr, second.addr, third.addr],
                "user_provided_order",
                1,
            )
            .as_bytes(),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let addr = worker.bind_addr();

    for tcp in [false, true] {
        let before = [first.queries(), second.queries(), third.queries()];
        for index in 0..6 {
            assert_answered(addr, &question_name(index, "fixed"), answer_ip(41), tcp).await;
        }
        let after = [first.queries(), second.queries(), third.queries()];
        assert_eq!(after[0] - before[0], 6, "first peer served every query");
        assert_eq!(after[1] - before[1], 0, "second peer was queried");
        assert_eq!(after[2] - before[2], 0, "third peer was queried");
    }
    worker.stop().await;
}

#[tokio::test]
async fn round_robin_with_serial_concurrency_distributes_every_query() {
    let first = CountedUpstream::start(Ipv4Addr::new(192, 0, 2, 51)).await;
    let second = CountedUpstream::start(Ipv4Addr::new(192, 0, 2, 52)).await;
    let third = CountedUpstream::start(Ipv4Addr::new(192, 0, 2, 53)).await;
    let worker = DnsServer::start(
        Config::parse(
            worker_config(&[first.addr, second.addr, third.addr], "round_robin", 1).as_bytes(),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let addr = worker.bind_addr();

    for tcp in [false, true] {
        let before = [first.queries(), second.queries(), third.queries()];
        let mut seen = std::collections::BTreeSet::new();
        for index in 0..9 {
            let expected = match index % 3 {
                0 => answer_ip(51),
                1 => answer_ip(52),
                _ => answer_ip(53),
            };
            assert_answered(addr, &question_name(index, "rotate"), expected, tcp).await;
            seen.insert(expected);
        }
        let after = [first.queries(), second.queries(), third.queries()];
        let deltas = [
            after[0] - before[0],
            after[1] - before[1],
            after[2] - before[2],
        ];
        assert_eq!(deltas, [3, 3, 3], "rotation did not spread evenly");
        assert_eq!(seen.len(), 3, "all three peers must serve an answer");
    }
    worker.stop().await;
}

#[tokio::test]
async fn failing_first_peer_recovers_within_the_client_ceiling() {
    let failing = FailingPeer::start(true).await;
    let good = CountedUpstream::start(Ipv4Addr::new(192, 0, 2, 61)).await;
    let worker = DnsServer::start(
        Config::parse(
            worker_config(&[failing.addr, good.addr], "user_provided_order", 1).as_bytes(),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let addr = worker.bind_addr();

    for tcp in [false, true] {
        let good_before = good.queries();
        let started = Instant::now();
        assert_answered(addr, &question_name(0, "recover"), answer_ip(61), tcp).await;
        let elapsed = started.elapsed();
        // The test client's own ceiling is six seconds. Completing inside it
        // proves the failing first peer did not consume the whole client wait;
        // it is not a claim about an exact library RTT.
        assert!(
            elapsed < Duration::from_secs(6),
            "recovery exceeded the client ceiling: {elapsed:?}"
        );
        assert!(
            failing.queries() > 0,
            "fixed order did not try the first peer at all"
        );
        assert_eq!(
            good.queries() - good_before,
            1,
            "exactly one successful upstream lookup should follow the failure"
        );
    }
    worker.stop().await;
}
