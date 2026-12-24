//! Loopback HTTP contract tests for the forwarding boundary.
//!
//! Real sockets only: an ephemeral origin records the exact request head it
//! receives and replies with a caller-supplied head, so both hops can be
//! observed without DNS, router, firewall or CA state.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use crate::support::*;

/// Origin that records raw request heads and answers with a supplied head.
struct HeaderOrigin {
    addr: SocketAddr,
    seen: Arc<Mutex<Vec<String>>>,
    hits: Arc<AtomicUsize>,
    task: JoinHandle<()>,
}

impl HeaderOrigin {
    async fn start(response: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let hits = Arc::new(AtomicUsize::new(0));
        let (s, h) = (seen.clone(), hits.clone());
        let response = response.to_owned();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let s = s.clone();
                let h = h.clone();
                let response = response.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 2048];
                    while let Ok(n) = stream.read(&mut tmp).await {
                        if n == 0 || buf.len() > 16 * 1024 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    h.fetch_add(1, Ordering::SeqCst);
                    s.lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&buf).to_string());
                    let _ = stream.write_all(response.as_bytes()).await;
                });
            }
        });
        Self {
            addr,
            seen,
            hits,
            task,
        }
    }

    fn requests(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }

    fn connections(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }
}

impl Drop for HeaderOrigin {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn authority(origin: &HeaderOrigin) -> String {
    format!("origin.test:{}", origin.addr.port())
}

fn get(authority: &str, extra: &str) -> String {
    format!(
        "GET http://{authority}/allowed HTTP/1.1\r\n\
         Host: {authority}\r\n\
         Proxy-Authorization: {GOOD_AUTH}\r\n\
         {extra}\r\n"
    )
}

async fn exchange(proxy_addr: SocketAddr, request: &str) -> String {
    let mut client = connect(proxy_addr).await;
    send(&mut client, request).await;
    let head = read_head(&mut client).await;
    drop(client);
    head
}

#[tokio::test]
async fn request_hop_by_hop_and_forwarding_metadata_never_reach_origin() {
    let origin =
        HeaderOrigin::start("HTTP/1.1 200 OK\r\nContent-Length: 2\r\nX-Keep: yes\r\n\r\nok").await;
    let echo = EchoOrigin::start().await;
    let proxy = start_proxy(test_config(origin.addr, echo.addr)).await;
    let auth = authority(&origin);

    let request = get(
        &auth,
        "Proxy-Connection: keep-alive\r\n\
         Connection: X-Leak\r\n\
         X-Leak: must-not-reach-origin\r\n\
         X-Forwarded-For: 203.0.113.9\r\n\
         Via: 1.1 attacker\r\n\
         X-Echo: visible\r\n",
    );
    let head = exchange(proxy.bind_addr(), &request).await;
    assert_eq!(status_line(&head), 200, "response was: {head:?}");

    let seen = origin.requests();
    assert_eq!(seen.len(), 1, "exactly one origin dial");
    let seen = seen[0].to_ascii_lowercase();
    assert!(seen.contains("x-echo: visible"), "{seen:?}");
    assert!(seen.contains("host: origin.test"), "{seen:?}");
    // End-to-end metadata from the origin must still reach the client.
    assert!(head.to_ascii_lowercase().contains("x-keep: yes"));
    for leaked in [
        "proxy-authorization",
        "proxy-connection",
        "connection:",
        "x-leak",
        "x-forwarded-for",
        "via:",
    ] {
        assert!(
            !seen.contains(leaked),
            "{leaked} leaked to origin: {seen:?}"
        );
    }
    proxy.stop().await;
}

#[tokio::test]
async fn response_hop_by_hop_never_reaches_downstream() {
    let origin = HeaderOrigin::start(
        "HTTP/1.1 200 OK\r\n\
         Content-Length: 2\r\n\
         Connection: X-Injected, close\r\n\
         X-Injected: origin-secret\r\n\
         Proxy-Authenticate: Basic realm=origin\r\n\
         Keep-Alive: timeout=5\r\n\
         X-Keep: visible\r\n\
         \r\nok",
    )
    .await;
    let echo = EchoOrigin::start().await;
    let proxy = start_proxy(test_config(origin.addr, echo.addr)).await;
    let auth = authority(&origin);

    let request = get(&auth, "Connection: close\r\n");
    let head = exchange(proxy.bind_addr(), &request).await;
    let lower = head.to_ascii_lowercase();
    assert_eq!(status_line(&head), 200, "response was: {head:?}");
    assert!(lower.contains("x-keep: visible"), "{head:?}");
    assert!(lower.contains("content-length: 2"), "{head:?}");
    // The proxy's own server may add a `Connection` field for downstream
    // framing; what must not survive is anything nominated by the origin.
    for leaked in ["x-injected", "proxy-authenticate", "timeout=5"] {
        assert!(
            !lower.contains(leaked),
            "{leaked} leaked downstream: {head:?}"
        );
    }
    if let Some(connection) = head
        .lines()
        .find(|line| line.to_ascii_lowercase().starts_with("connection:"))
    {
        assert!(
            !connection.to_ascii_lowercase().contains("x-injected"),
            "origin nomination survived in Connection: {head:?}"
        );
    }
    proxy.stop().await;
}

#[tokio::test]
async fn malformed_request_connection_is_rejected_before_egress() {
    let origin = HeaderOrigin::start("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").await;
    let echo = EchoOrigin::start().await;
    let proxy = start_proxy(test_config(origin.addr, echo.addr)).await;
    let auth = authority(&origin);

    // `X-Leak;` is not a valid token, so the maintained typed Connection
    // decoder rejects the field before hop-by-hop scrubbing can miss it.
    let request = get(
        &auth,
        "Connection: X-Leak;\r\nX-Leak: must-not-reach-origin\r\n",
    );
    let head = exchange(proxy.bind_addr(), &request).await;
    assert_eq!(status_line(&head), 400, "response was: {head:?}");
    assert_eq!(
        origin.connections(),
        0,
        "malformed Connection must not trigger egress"
    );
    proxy.stop().await;
}

#[tokio::test]
async fn malformed_origin_connection_fails_closed() {
    let origin = HeaderOrigin::start(
        "HTTP/1.1 200 OK\r\n\
         Content-Length: 2\r\n\
         Connection: X-Injected;\r\n\
         X-Injected: origin-secret\r\n\
         \r\nok",
    )
    .await;
    let echo = EchoOrigin::start().await;
    let proxy = start_proxy(test_config(origin.addr, echo.addr)).await;
    let auth = authority(&origin);

    let head = exchange(proxy.bind_addr(), &get(&auth, "Connection: close\r\n")).await;
    let lower = head.to_ascii_lowercase();
    assert_eq!(status_line(&head), 502, "response was: {head:?}");
    assert!(
        !lower.contains("x-injected"),
        "origin nomination leaked downstream: {head:?}"
    );
    proxy.stop().await;
}

#[tokio::test]
async fn non_http_schemes_never_emit_plaintext_to_approved_port() {
    let origin = HeaderOrigin::start("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").await;
    let echo = EchoOrigin::start().await;
    let proxy = start_proxy(test_config(origin.addr, echo.addr)).await;
    let auth = authority(&origin);

    for scheme in ["https", "ftp"] {
        let request = format!(
            "GET {scheme}://{auth}/allowed HTTP/1.1\r\n\
             Host: {auth}\r\n\
             Proxy-Authorization: {GOOD_AUTH}\r\n\
             Connection: close\r\n\
             \r\n"
        );
        let head = exchange(proxy.bind_addr(), &request).await;
        assert_eq!(status_line(&head), 400, "{scheme} response was: {head:?}");
    }
    assert_eq!(
        origin.connections(),
        0,
        "no egress for non-http absolute targets"
    );
    proxy.stop().await;
}

#[tokio::test]
async fn mixed_case_connection_upgrade_is_rejected() {
    let origin = HeaderOrigin::start("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").await;
    let echo = EchoOrigin::start().await;
    let proxy = start_proxy(test_config(origin.addr, echo.addr)).await;
    let auth = authority(&origin);

    // No `Upgrade` field: only the mixed-case Connection token reveals it.
    let request = get(&auth, "Connection: UpGrAdE\r\n");
    let head = exchange(proxy.bind_addr(), &request).await;
    assert_eq!(status_line(&head), 405, "response was: {head:?}");
    assert_eq!(
        origin.connections(),
        0,
        "upgrade attempt must not reach the origin"
    );
    proxy.stop().await;
}

#[tokio::test]
async fn connection_nominations_cannot_bypass_auth_or_evidence() {
    let origin = HeaderOrigin::start("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").await;
    let echo = EchoOrigin::start().await;
    let proxy = start_proxy(test_config(origin.addr, echo.addr)).await;
    let auth = authority(&origin);

    // Nominating the evidence field in Connection does not let a forged
    // receipt slip past verification: bootstrap credentials reject any
    // supplied artifact before egress.
    let forged = get(
        &auth,
        "Connection: x-vantyr-session-evidence\r\n\
         x-vantyr-session-evidence: forged\r\n",
    );
    let head = exchange(proxy.bind_addr(), &forged).await;
    assert_eq!(status_line(&head), 403, "forged evidence: {head:?}");
    assert_eq!(origin.connections(), 0, "no egress with forged evidence");

    // Nominating the proxy credential does not bypass authentication, and the
    // credential is consumed by auth before the scrubber removes it upstream.
    let nominated = format!(
        "GET http://{auth}/allowed HTTP/1.1\r\n\
         Host: {auth}\r\n\
         Connection: proxy-authorization\r\n\
         Proxy-Authorization: {GOOD_AUTH}\r\n\
         \r\n"
    );
    let head = exchange(proxy.bind_addr(), &nominated).await;
    assert_eq!(status_line(&head), 200, "nominated credential: {head:?}");
    let seen = origin.requests();
    assert_eq!(seen.len(), 1);
    assert!(
        !seen[0].to_ascii_lowercase().contains("proxy-authorization"),
        "proxy credential leaked to origin"
    );
    assert_eq!(origin.connections(), 1);
    proxy.stop().await;
}

#[tokio::test]
async fn absolute_uri_controls_origin_host_even_when_host_is_nominated() {
    let origin = HeaderOrigin::start("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").await;
    let echo = EchoOrigin::start().await;
    let proxy = start_proxy(test_config(origin.addr, echo.addr)).await;
    let authority = authority(&origin);
    for connection in ["close", "Host, close"] {
        let request = format!(
            "GET http://{authority}/allowed?token=not-recorded HTTP/1.1\r\nHost: unapproved.test:8443\r\nProxy-Authorization: {GOOD_AUTH}\r\nConnection: {connection}\r\n\r\n"
        );
        let response = exchange(proxy.bind_addr(), &request).await;
        assert_eq!(status_line(&response), 200, "{response:?}");
    }
    let requests = origin.requests();
    assert_eq!(requests.len(), 2);
    for request in requests {
        assert!(
            request.starts_with("GET /allowed?token=not-recorded HTTP/1.1\r\n"),
            "path and query reach the origin unchanged: {request:?}"
        );
        let lower = request.to_ascii_lowercase();
        assert!(
            lower.contains(&format!("host: {authority}\r\n")),
            "{request:?}"
        );
        assert!(!lower.contains("unapproved.test"), "{request:?}");
        assert!(!lower.contains("proxy-authorization"), "{request:?}");
    }
    let snapshot = proxy.observations().snapshot(chrono::Utc::now());
    assert_eq!(snapshot.events.len(), 2);
    assert!(!snapshot.history_complete);
    for event in snapshot.events {
        assert_eq!(
            event.visibility,
            vantyr_network_proxy::observations::HttpVisibility::PlainHttp
        );
        assert_eq!(event.path, "/allowed");
        assert_eq!(event.response_status, Some(200));
        assert!(!event.origin.contains("unapproved.test"));
        assert!(event.verified_person_id.is_none());
    }
    proxy.stop().await;
}
