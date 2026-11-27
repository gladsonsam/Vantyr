//! Real-loopback tests for the bounded fixed block-page HTTP listener.
//!
//! HTTP clients use the maintained hyper HTTP/1 client over `TokioIo`; no
//! browser, host port 80, CA, firewall change or host DNS change is involved.
//! Tests only assert the fixed page, its fixed headers and the lifecycle of
//! the loopback socket. There is no claim that a browser is intercepted here.

use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use chrono::Utc;
use family_dns::{Config, DnsServer, DurableOptions, ReloadError};
use http_body_util::{BodyExt, Empty};
use hyper::body::Bytes;
use hyper::header::HeaderMap;
use hyper::client::conn::http1::handshake;
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const HOUSEHOLD: &str = "11111111-2222-3333-4444-555555555555";
const STAMP: &str = "2026-11-26T10:00:00Z";
const WORKER: &str = "dns-page-listener-worker";
static COUNTER: AtomicU64 = AtomicU64::new(0);

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.local_addr().unwrap().port()
}

fn two_free_ports() -> (u16, u16) {
    (free_port(), free_port())
}

/// Fixed absolute target. The Host is deliberately a name the listener never
/// reads; the socket address alone selects the server under test.
fn local() -> &'static str {
    "http://blocked.example/"
}

fn page_spec(port: u16, enabled: bool, allow_privileged_port: bool) -> Value {
    json!({
        "enabled": enabled,
        "bind": { "address": "127.0.0.1", "port": port },
        "allow_privileged_port": allow_privileged_port
    })
}

/// A minimal valid worker config. `deny` is deliberately sinkhole in most
/// tests: page availability must not be derived from the deny mode.
fn config(plain_port: u16, page: Option<Value>, deny: Value) -> Vec<u8> {
    let mut doc = json!({
        "household_id": HOUSEHOLD,
        "policy_published_at": STAMP,
        "policy_revision": 2,
        "bind": { "address": "127.0.0.1", "port": plain_port },
        "deny": deny,
        "profiles": { "restricted": [
            { "effect": "deny", "match": { "type": "any" }, "reason": "default deny" }
        ]},
        "default_device_profile": "restricted"
    });
    if let Some(page) = page {
        doc["sinkhole_page_listener"] = page;
    }
    serde_json::to_vec(&doc).unwrap()
}

fn sinkhole_deny() -> Value {
    json!({ "mode": "sinkhole", "ipv4": "127.0.0.1", "ttl": 60 })
}

/// One HTTP/1 request through the maintained hyper client. Only the requested
/// method, target and caller-supplied headers are used; the response is fully
/// collected so HEAD can be checked for an empty body with a matching length.
async fn send(
    addr: SocketAddr,
    method: Method,
    target: &str,
    headers: &[(&str, &str)],
) -> Result<(StatusCode, HeaderMap, Bytes), String> {
    let stream = TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
    let (mut sender, conn) = handshake(TokioIo::new(stream))
        .await
        .map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let mut builder = Request::builder().method(method).uri(target);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let request = builder.body(Empty::<Bytes>::new()).map_err(|e| e.to_string())?;
    let response = sender.send_request(request).await.map_err(|e| e.to_string())?;
    let status = response.status();
    let response_headers = response.headers().clone();
    let body = BodyExt::collect(response.into_body())
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    Ok((status, response_headers, body))
}

/// Raw exchange for cases the hyper client would itself reject before sending
/// (a declared body length with no body, an oversized header block, an
/// unterminated header block). The assertion only inspects the status line or
/// connection close, never a request-derived byte.
async fn raw_exchange(addr: SocketAddr, bytes: &[u8], read_limit: Duration) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(bytes).await.unwrap();
    let mut buffer = vec![0u8; 4096];
    let read = tokio::time::timeout(read_limit, stream.read(&mut buffer))
        .await
        .expect("the server must respond or close within the read limit")
        .expect("read must not fail");
    String::from_utf8_lossy(&buffer[..read]).into_owned()
}

struct Fixture {
    dir: PathBuf,
    config: PathBuf,
    state: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let serial = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "vantyr-page-listener-{}-{name}-{serial}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        Self {
            config: dir.join("dns.json"),
            state: dir.join("state.json"),
            dir,
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn durable_options(fixture: &Fixture) -> DurableOptions {
    DurableOptions {
        state_path: fixture.state.clone(),
        worker_id: WORKER.to_owned(),
        config_path: Some(fixture.config.clone()),
        now: STAMP.parse().unwrap(),
        hooks: None,
    }
}

#[tokio::test]
async fn get_gets_fixed_403_page_and_head_has_no_body_with_matching_length() {
    let (plain, page) = two_free_ports();
    let server = DnsServer::start(
        Config::parse(&config(
            plain,
            Some(page_spec(page, true, false)),
            sinkhole_deny(),
        ))
        .unwrap(),
    )
    .await
    .unwrap();
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), page);
    assert_eq!(server.sinkhole_page_bound_addr(), Some(addr));

    let (status, headers, body) = send(addr, Method::GET, local(), &[])
        .await
        .unwrap();
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.starts_with(b"<!doctype html>"));
    assert!(String::from_utf8_lossy(&body).contains("Access blocked"));
    assert_eq!(
        headers.get("content-type").unwrap(),
        "text/html; charset=utf-8"
    );
    assert_eq!(headers.get("cache-control").unwrap(), "no-store");
    assert_eq!(headers.get("referrer-policy").unwrap(), "no-referrer");
    assert_eq!(headers.get("x-content-type-options").unwrap(), "nosniff");
    assert_eq!(
        headers.get("content-security-policy").unwrap(),
        "sandbox; default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; \
         form-action 'none'; frame-ancestors 'none'"
    );
    assert!(!headers.contains_key("set-cookie"));
    assert!(!headers.contains_key("access-control-allow-origin"));
    assert!(!headers.contains_key("www-authenticate"));

    let (head_status, head_headers, head_body) = send(addr, Method::HEAD, local(), &[])
        .await
        .unwrap();
    assert_eq!(head_status, StatusCode::FORBIDDEN);
    assert!(head_body.is_empty());
    assert_eq!(
        head_headers.get("content-length").unwrap().to_str().unwrap(),
        body.len().to_string()
    );
    assert_eq!(
        headers.get("content-length").unwrap().to_str().unwrap(),
        body.len().to_string()
    );

    server.stop().await;
}

#[tokio::test]
async fn hostile_headers_host_and_query_produce_the_identical_page() {
    let (plain, page) = two_free_ports();
    let server = DnsServer::start(
        Config::parse(&config(
            plain,
            Some(page_spec(page, true, false)),
            json!({ "mode": "nxdomain" }),
        ))
        .unwrap(),
    )
    .await
    .unwrap();
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), page);

    let (_, _, baseline) = send(addr, Method::GET, local(), &[]).await.unwrap();
    let (status, headers, body) = send(
        addr,
        Method::GET,
        "http://blocked.example/evil?token=secret-value",
        &[
            ("host", "real-bank.example"),
            ("cookie", "session=secret-cookie; theme=dark"),
            ("authorization", "Bearer secret-token"),
            ("referer", "https://secret.example/private"),
            ("x-suspicious", "secret-header"),
        ],
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body, baseline, "every request must return the same fixed bytes");
    let text = String::from_utf8_lossy(&body);
    for leaked in [
        "secret",
        "real-bank",
        "secret-cookie",
        "Bearer",
        "secret-token",
        "evil",
    ] {
        assert!(!text.contains(leaked), "request data was reflected: {leaked}");
    }
    assert!(!headers.contains_key("set-cookie"));
    assert!(!headers.contains_key("access-control-allow-origin"));

    server.stop().await;
}

#[tokio::test]
async fn other_methods_body_framing_oversized_head_and_uri_are_rejected() {
    let (plain, page) = two_free_ports();
    let server = DnsServer::start(
        Config::parse(&config(
            plain,
            Some(page_spec(page, true, false)),
            sinkhole_deny(),
        ))
        .unwrap(),
    )
    .await
    .unwrap();
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), page);

    let (status, _, _) = send(addr, Method::PUT, local(), &[]).await.unwrap();
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);

    // Declared body with no body bytes: rejected before any drain, with a
    // fixed bad-request status and no request data in the response.
    let framed = raw_exchange(
        addr,
        b"GET / HTTP/1.1\r\nHost: blocked.example\r\nContent-Length: 5\r\n\r\n",
        Duration::from_secs(3),
    )
    .await;
    assert!(
        framed.starts_with("HTTP/1.1 400") || framed.is_empty(),
        "body-framed request was not rejected: {framed:?}"
    );

    let chunked = raw_exchange(
        addr,
        b"GET / HTTP/1.1\r\nHost: blocked.example\r\nTransfer-Encoding: chunked\r\n\r\n",
        Duration::from_secs(3),
    )
    .await;
    assert!(
        chunked.starts_with("HTTP/1.1 400") || chunked.is_empty(),
        "chunked request was not rejected: {chunked:?}"
    );

    // More than 32 header fields: the maintained builder rejects the block.
    let mut many = String::from("GET / HTTP/1.1\r\nHost: blocked.example\r\n");
    for index in 0..40 {
        many.push_str(&format!("X-Field-{index}: v\r\n"));
    }
    many.push_str("\r\n");
    let oversized = raw_exchange(addr, many.as_bytes(), Duration::from_secs(3)).await;
    assert!(
        oversized.is_empty() || oversized.starts_with("HTTP/1.1 4"),
        "oversized header block was not bounded: {oversized:?}"
    );

    let long_target = format!("http://blocked.example/{}", "a".repeat(3000));
    let (uri_status, _, _) = send(addr, Method::GET, &long_target, &[]).await.unwrap();
    assert_eq!(uri_status, StatusCode::BAD_REQUEST);

    server.stop().await;
}

#[tokio::test]
async fn undertermined_headers_hit_the_header_read_timeout() {
    let (plain, page) = two_free_ports();
    let server = DnsServer::start(
        Config::parse(&config(
            plain,
            Some(page_spec(page, true, false)),
            sinkhole_deny(),
        ))
        .unwrap(),
    )
    .await
    .unwrap();
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), page);
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: blocked.example\r\n")
        .await
        .unwrap();
    let started = Instant::now();
    let mut buffer = [0u8; 64];
    let read = tokio::time::timeout(Duration::from_secs(4), stream.read(&mut buffer))
        .await
        .expect("header read timeout must close the connection within four seconds")
        .expect("read must not fail");
    let text = String::from_utf8_lossy(&buffer[..read]);
    assert!(
        !text.contains("403"),
        "a timed-out header block must not receive the fixed page: {text:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(4));

    server.stop().await;
}

#[tokio::test]
async fn disabled_page_binds_nothing() {
    let (plain, page) = two_free_ports();
    let server = DnsServer::start(
        Config::parse(&config(
            plain,
            Some(page_spec(page, false, false)),
            sinkhole_deny(),
        ))
        .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(server.sinkhole_page_bound_addr(), None);
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), page);
    assert!(
        std::net::TcpListener::bind(addr).is_ok(),
        "a disabled page must leave its port free"
    );
    server.stop().await;
}

#[test]
fn bind_guards_reject_privileged_public_unspecified_multicast_and_broadcast() {
    let base = config(
        15353,
        Some(page_spec(80, true, false)),
        sinkhole_deny(),
    );
    let error = Config::parse(&base).unwrap_err().to_string();
    assert!(error.contains("allow_privileged_port"), "{error}");

    // A privileged port other than 80 stays forbidden even with the opt-in.
    let other = config(
        15353,
        Some(page_spec(81, true, true)),
        sinkhole_deny(),
    );
    assert!(Config::parse(&other).is_err());

    // Port 80 is accepted by validation with the explicit opt-in. No socket is
    // opened here: privileged binds are never performed by these tests.
    let allowed = config(
        15353,
        Some(page_spec(80, true, true)),
        sinkhole_deny(),
    );
    assert!(Config::parse(&allowed).is_ok());

    // Port zero is the bounded loopback test seam.
    assert!(Config::parse(&config(
        15353,
        Some(page_spec(0, true, false)),
        sinkhole_deny()
    ))
    .is_ok());

    for address in ["0.0.0.0", "224.0.0.1", "255.255.255.255", "8.8.8.8"] {
        let doc = json!({
            "enabled": true,
            "bind": { "address": address, "port": 15354, "allow_non_loopback": true }
        });
        let bytes = config(15353, Some(doc), sinkhole_deny());
        assert!(
            Config::parse(&bytes).is_err(),
            "{address} must be rejected as a page bind"
        );
    }

    // A private non-loopback bind is allowed only with the explicit opt-in.
    let private_doc = json!({
        "enabled": true,
        "bind": { "address": "10.0.0.5", "port": 15354 }
    });
    assert!(Config::parse(&config(
        15353,
        Some(private_doc.clone()),
        sinkhole_deny()
    ))
    .is_err());
    let mut opted = private_doc;
    opted["bind"]["allow_non_loopback"] = json!(true);
    assert!(Config::parse(&config(15353, Some(opted), sinkhole_deny())).is_ok());
}

#[tokio::test]
async fn same_port_duplicate_and_binding_failure_roll_back_startup() {
    // Config-level duplicate with the plaintext listener.
    let duplicate = config(
        15353,
        Some(page_spec(15353, true, false)),
        sinkhole_deny(),
    );
    assert!(Config::parse(&duplicate).is_err());

    // Config-level duplicate with an enabled DoT listener (paths validated,
    // never read: no certificate file exists in this test).
    let with_dot = {
        let mut doc: Value = serde_json::from_slice(&config(
            15353,
            Some(page_spec(15354, true, false)),
            sinkhole_deny(),
        ))
        .unwrap();
        doc["dot_listener"] = json!({
            "enabled": true,
            "bind": { "address": "127.0.0.1", "port": 15354 },
            "cert_path": "/tmp/vantyr-page-nonexistent.pem",
            "key_path": "/tmp/vantyr-page-nonexistent.key"
        });
        serde_json::to_vec(&doc).unwrap()
    };
    assert!(Config::parse(&with_dot).is_err());

    // Startup rollback: the page bind is held by an unrelated socket, so the
    // whole start fails and the already-bound plaintext port is released.
    let (plain, page) = two_free_ports();
    let held = std::net::TcpListener::bind(("127.0.0.1", page)).unwrap();
    let candidate = config(plain, Some(page_spec(page, true, false)), sinkhole_deny());
    assert!(DnsServer::start(Config::parse(&candidate).unwrap())
        .await
        .is_err());
    drop(held);
    let plain_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), plain);
    assert!(
        std::net::TcpListener::bind(plain_addr).is_ok(),
        "a failed page bind must release the earlier DNS sockets"
    );
}

#[tokio::test]
async fn exact_bind_is_held_for_lifetime_and_released_after_stop() {
    let (plain, page) = two_free_ports();
    let server = DnsServer::start(
        Config::parse(&config(
            plain,
            Some(page_spec(page, true, false)),
            sinkhole_deny(),
        ))
        .unwrap(),
    )
    .await
    .unwrap();
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), page);
    assert!(
        std::net::TcpListener::bind(addr).is_err(),
        "a live page must hold its exact TCP bind"
    );
    server.stop().await;
    assert!(
        std::net::TcpListener::bind(addr).is_ok(),
        "the exact page bind must be free after stop"
    );
}

#[tokio::test]
async fn durable_cold_start_and_restart_use_the_selected_persisted_page_config() {
    let fixture = Fixture::new("durable");
    let (plain, page, changed) = {
        let a = free_port();
        let b = free_port();
        let c = free_port();
        (a, b, c)
    };
    let bootstrap = config(
        plain,
        Some(page_spec(page, true, false)),
        sinkhole_deny(),
    );
    fs::write(&fixture.config, &bootstrap).unwrap();
    let server = DnsServer::start_durable(durable_options(&fixture))
        .await
        .unwrap();
    assert!(fixture.state.exists());
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), page);
    let (status, _, _) = send(addr, Method::GET, local(), &[]).await.unwrap();
    assert_eq!(status, StatusCode::FORBIDDEN);
    let persisted = fs::read(&fixture.state).unwrap();
    server.stop().await;

    // A changed bootstrap file cannot move, disable or re-permission the page.
    fs::write(
        &fixture.config,
        config(
            plain,
            Some(page_spec(changed, false, true)),
            json!({ "mode": "refused" }),
        ),
    )
    .unwrap();
    let server = DnsServer::start_durable(durable_options(&fixture))
        .await
        .unwrap();
    assert_eq!(
        fs::read(&fixture.state).unwrap(),
        persisted,
        "a restart must not rewrite the last good state"
    );
    let (status, _, _) = send(addr, Method::GET, local(), &[]).await.unwrap();
    assert_eq!(status, StatusCode::FORBIDDEN, "the persisted page must still serve");
    assert_eq!(server.sinkhole_page_bound_addr(), Some(addr));
    let changed_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), changed);
    assert!(
        std::net::TcpListener::bind(changed_addr).is_ok(),
        "the changed bootstrap port must not be bound"
    );
    server.stop().await;
}

#[tokio::test]
async fn shared_stop_and_stop_and_wait_also_join_the_page_task() {
    let (plain, page) = two_free_ports();
    let server = DnsServer::start(
        Config::parse(&config(
            plain,
            Some(page_spec(page, true, false)),
            sinkhole_deny(),
        ))
        .unwrap(),
    )
    .await
    .unwrap();
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), page);
    server.stop_shared().await;
    assert!(std::net::TcpListener::bind(addr).is_ok());

    let server = DnsServer::start(
        Config::parse(&config(
            plain,
            Some(page_spec(page, true, false)),
            sinkhole_deny(),
        ))
        .unwrap(),
    )
    .await
    .unwrap();
    server
        .stop_and_wait(Duration::from_secs(5))
        .await
        .unwrap();
    assert!(std::net::TcpListener::bind(addr).is_ok());
}

#[tokio::test]
async fn reload_rejects_every_block_page_transport_change() {
    let fixture = Fixture::new("reload");
    let (plain, page) = two_free_ports();
    fs::write(
        &fixture.config,
        config(
            plain,
            Some(page_spec(page, true, false)),
            sinkhole_deny(),
        ),
    )
    .unwrap();
    let server = DnsServer::start_durable(durable_options(&fixture))
        .await
        .unwrap();
    let before = fs::read(&fixture.state).unwrap();

    let mut candidate: Value = serde_json::from_slice(&config(
        plain,
        Some(page_spec(free_port(), true, false)),
        sinkhole_deny(),
    ))
    .unwrap();
    candidate["policy_revision"] = json!(3);
    let moved = serde_json::to_vec(&candidate).unwrap();
    assert!(matches!(
        server.reload(&moved, Utc::now()),
        Err(ReloadError::TransportChange(_))
    ));

    let mut candidate: Value = serde_json::from_slice(&config(
        plain,
        Some(page_spec(page, false, false)),
        sinkhole_deny(),
    ))
    .unwrap();
    candidate["policy_revision"] = json!(3);
    let disabled = serde_json::to_vec(&candidate).unwrap();
    assert!(matches!(
        server.reload(&disabled, Utc::now()),
        Err(ReloadError::TransportChange(_))
    ));

    assert_eq!(fs::read(&fixture.state).unwrap(), before);
    server.stop().await;
}
