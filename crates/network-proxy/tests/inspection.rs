//! Real loopback TLS tests for the OPTIONAL inspection path.
//!
//! No host DNS, router, CA trust store, SSO or live controller is touched. A
//! private origin is pinned to a loopback socket, a test-only CA is used as the
//! upstream trust anchor through the explicit test seam, and clients verify the
//! issued leaf against the unique inspection CA. Production always uses normal
//! roots; that choice is not available through the binary or `start()`.

mod support;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rama::tls::client::TlsClientConfig;
use rustls::pki_types::CertificateDer;
use support::{connect, read_head, status_line, NoDnsResolver, GOOD_AUTH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsConnector;
use vantyr_network_pki::{CaSigner, LeafRequest};
use vantyr_network_proxy::{Config, InspectionRuntime, ProxyServer};

const CLIENT_ID: &str = "22222222-3333-4444-5555-666666666666";
const DEVICE_ID: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";

fn now() -> time::OffsetDateTime {
    time::OffsetDateTime::now_utc()
}

fn ca() -> CaSigner {
    CaSigner::generate(now(), now() + time::Duration::days(1)).unwrap()
}

fn config_with_connections(
    origin: SocketAddr,
    leaf_validity_secs: u64,
    exceptions: serde_json::Value,
    max_connections: usize,
) -> Config {
    let value = serde_json::json!({
        "household_id": "11111111-2222-3333-4444-555555555555",
        "policy_revision": 1,
        "bind": { "address": "127.0.0.1", "port": 0 },
        "limits": {
            "max_connections": max_connections,
            "max_header_bytes": 16384,
            "max_body_bytes": 65536,
            "connect_timeout_ms": 1000,
            "request_timeout_secs": 2,
            "tunnel_idle_secs": 30
        },
        "profiles": { "restricted": [
            { "effect": "allow", "match": { "type": "suffix", "value": "origin.test" } }
        ]},
        "default_device_profile": "restricted",
        "devices": [{ "id": DEVICE_ID, "default_profile": "restricted" }],
        "clients": [{
            "id": CLIENT_ID,
            "token": "vantyr-proxy-bootstrap-token-0001",
            "device_id": DEVICE_ID
        }],
        "destinations": [{
            "host": "origin.test", "port": origin.port(),
            "pin": format!("127.0.0.1:{}", origin.port())
        }],
        "inspection": {
            "enabled": true,
            "ca_dir": "/tmp/unused-inspection-ca-dir",
            "ca_name": "inspection-ca",
            "secret_file_path": "/tmp/unused-inspection-secret",
            "leaf_validity_secs": leaf_validity_secs,
            "handshake_timeout_secs": 2,
            "enabled_client_ids": [CLIENT_ID],
            "exceptions": exceptions
        }
    });
    Config::parse(&serde_json::to_vec(&value).unwrap()).unwrap()
}

fn config_with(
    origin: SocketAddr,
    leaf_validity_secs: u64,
    exceptions: serde_json::Value,
) -> Config {
    config_with_connections(origin, leaf_validity_secs, exceptions, 32)
}

/// Accepts TCP but never writes a TLS ServerHello: stalls the upstream handshake.
struct StallTlsOrigin {
    addr: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl StallTlsOrigin {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let _held = stream;
                    std::future::pending::<()>().await;
                });
            }
        });
        Self { addr, task }
    }
}

impl Drop for StallTlsOrigin {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct TlsOrigin {
    addr: SocketAddr,
    accepts: Arc<AtomicUsize>,
    http: Arc<AtomicUsize>,
    seen: Arc<Mutex<Vec<String>>>,
    task: tokio::task::JoinHandle<()>,
}

impl TlsOrigin {
    async fn start(ca: &CaSigner, dns_name: &str) -> Self {
        Self::start_with_response(
            ca,
            dns_name,
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
        )
        .await
    }

    async fn start_with_response(ca: &CaSigner, dns_name: &str, response: &str) -> Self {
        let response = response.to_owned();
        let mut request = LeafRequest::new(vec![dns_name.to_owned()], Vec::new());
        request.validity_secs = 3600;
        let leaf = ca.issue_server_leaf(request).unwrap();
        let chain = leaf
            .chain_der
            .into_iter()
            .map(CertificateDer::from)
            .collect();
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(
            rustls::pki_types::PrivatePkcs8KeyDer::from(leaf.private_key_der.to_vec()),
        );
        let mut cfg = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .unwrap();
        cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(cfg));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let accepts = Arc::new(AtomicUsize::new(0));
        let http = Arc::new(AtomicUsize::new(0));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (a, h, s) = (accepts.clone(), http.clone(), seen.clone());
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                a.fetch_add(1, Ordering::SeqCst);
                let acceptor = acceptor.clone();
                let h = h.clone();
                let s = s.clone();
                let response = response.clone();
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(stream).await else {
                        return;
                    };
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 2048];
                    while let Ok(n) = tls.read(&mut tmp).await {
                        if n == 0 || buf.len() > 16 * 1024 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    if !buf.is_empty() {
                        h.fetch_add(1, Ordering::SeqCst);
                        s.lock()
                            .unwrap()
                            .push(String::from_utf8_lossy(&buf).to_string());
                    }
                    let _ = tls.write_all(response.as_bytes()).await;
                });
            }
        });
        Self {
            addr,
            accepts,
            http,
            seen,
            task,
        }
    }

    fn http_hits(&self) -> usize {
        self.http.load(Ordering::SeqCst)
    }
    fn accepts(&self) -> usize {
        self.accepts.load(Ordering::SeqCst)
    }
    fn requests(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

impl Drop for TlsOrigin {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn client_connector(trust_der: &[u8]) -> TlsConnector {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(CertificateDer::from(trust_der.to_vec())).unwrap();
    let mut cfg = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    TlsConnector::from(Arc::new(cfg))
}

async fn start_inspected(
    config: Config,
    inspection_ca: CaSigner,
    upstream_ca: &CaSigner,
) -> ProxyServer {
    let runtime = InspectionRuntime::from_signer_test_seam(inspection_ca, &config)
        .expect("test seam runtime");
    let trust = TlsClientConfig::new()
        .with_alpn_http_1()
        .try_with_server_trust_anchors([CertificateDer::from(
            upstream_ca.public_cert_der().to_vec(),
        )])
        .unwrap();
    ProxyServer::start_with_test_tls(config, NoDnsResolver, runtime, trust)
        .await
        .expect("proxy start")
}

/// Perform a real CONNECT and then a real TLS handshake inside the tunnel.
/// `root_der` is the single trust anchor the client is willing to accept.
async fn inspected_request(
    proxy: SocketAddr,
    port: u16,
    root_der: &[u8],
    sni: &str,
    inner: &str,
) -> Result<String, String> {
    let mut stream = connect(proxy).await;
    let request = format!(
        "CONNECT origin.test:{port} HTTP/1.1\r\nHost: origin.test:{port}\r\nProxy-Authorization: {GOOD_AUTH}\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let connect_head = read_head(&mut stream).await;
    if status_line(&connect_head) != 200 {
        return Err(connect_head);
    }
    let tls = client_connector(root_der)
        .connect(
            rustls::pki_types::ServerName::try_from(sni.to_owned()).unwrap(),
            stream,
        )
        .await
        .map_err(|error| format!("client TLS failed: {error}"))?;
    let mut tls = tls;
    tls.write_all(inner.as_bytes())
        .await
        .map_err(|error| format!("inner write failed: {error}"))?;
    Ok(tokio::time::timeout(Duration::from_secs(4), async {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 2048];
        loop {
            let n = tls.read(&mut tmp).await.expect("inner read");
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        String::from_utf8_lossy(&buf).to_string()
    })
    .await
    .expect("inner response timeout"))
}

fn inner_request(host: &str, extra: &str) -> String {
    format!("GET / HTTP/1.1\r\nHost: {host}\r\n{extra}\r\n\r\n")
}

/// Inner requests inside an inspected tunnel must carry the full CONNECT
/// authority, including its explicit non-default port.
fn inner_request_for(port: u16, extra: &str) -> String {
    inner_request(&format!("origin.test:{port}"), extra)
}

async fn raw_connect(proxy: SocketAddr, port: u16) -> TcpStream {
    let mut stream = connect(proxy).await;
    let request = format!(
        "CONNECT origin.test:{port} HTTP/1.1\r\nHost: origin.test:{port}\r\nProxy-Authorization: {GOOD_AUTH}\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    stream
}

#[tokio::test]
async fn inspected_connect_uses_unique_ca_and_reaches_verified_origin() {
    let origin_ca = ca();
    let origin = TlsOrigin::start(&origin_ca, "origin.test").await;
    let inspection_ca = ca();
    let inspection_root = inspection_ca.public_cert_der().to_vec();
    let config = config_with(origin.addr, 60, serde_json::json!([]));
    let proxy = start_inspected(config, inspection_ca, &origin_ca).await;

    let response = inspected_request(
        proxy.bind_addr(),
        origin.addr.port(),
        &inspection_root,
        "origin.test",
        &inner_request_for(origin.addr.port(), ""),
    )
    .await
    .expect("client trusting only the inspection CA verifies the leaf");
    assert_eq!(status_line(&response), 200, "{response}");
    assert!(response.ends_with("ok"), "{response}");
    assert_eq!(
        origin.http_hits(),
        1,
        "one real decrypted origin HTTP request"
    );
    proxy.stop().await;
}

#[tokio::test]
async fn default_roots_reject_the_inspection_leaf() {
    let origin_ca = ca();
    let origin = TlsOrigin::start(&origin_ca, "origin.test").await;
    let inspection_ca = ca();
    let config = config_with(origin.addr, 60, serde_json::json!([]));
    let proxy = start_inspected(config, inspection_ca, &origin_ca).await;

    // The origin CA alone must not verify a leaf issued by the inspection CA.
    let result = inspected_request(
        proxy.bind_addr(),
        origin.addr.port(),
        origin_ca.public_cert_der(),
        "origin.test",
        &inner_request_for(origin.addr.port(), ""),
    )
    .await;
    assert!(result.is_err(), "an unrelated root must reject the leaf");
    assert_eq!(
        origin.http_hits(),
        0,
        "no decrypted HTTP may reach the origin"
    );
    proxy.stop().await;
}

#[tokio::test]
async fn bad_upstream_certificate_fails_before_200_without_origin_http() {
    let trusted_ca = ca();
    let rogue_ca = ca();
    let origin = TlsOrigin::start(&rogue_ca, "origin.test").await;
    let inspection_ca = ca();
    let config = config_with(origin.addr, 60, serde_json::json!([]));
    let proxy = start_inspected(config, inspection_ca, &trusted_ca).await;

    let mut stream = raw_connect(proxy.bind_addr(), origin.addr.port()).await;
    let head = read_head(&mut stream).await;
    assert!(
        matches!(status_line(&head), 502 | 504),
        "upstream verification must fail before the 200: {head}"
    );
    assert!(
        origin.accepts() >= 1,
        "TCP was dialled through the pinned socket"
    );
    assert_eq!(
        origin.http_hits(),
        0,
        "no HTTP request may be written upstream"
    );
    proxy.stop().await;
}

#[tokio::test]
async fn bad_upstream_hostname_fails_before_200_without_origin_http() {
    let origin_ca = ca();
    // The origin presents a certificate for other.test, not origin.test.
    let origin = TlsOrigin::start(&origin_ca, "other.test").await;
    let inspection_ca = ca();
    let config = config_with(origin.addr, 60, serde_json::json!([]));
    let proxy = start_inspected(config, inspection_ca, &origin_ca).await;

    let mut stream = raw_connect(proxy.bind_addr(), origin.addr.port()).await;
    let head = read_head(&mut stream).await;
    assert!(
        matches!(status_line(&head), 502 | 504),
        "hostname mismatch must fail before the 200: {head}"
    );
    assert_eq!(
        origin.http_hits(),
        0,
        "no HTTP request may be written upstream"
    );
    proxy.stop().await;
}

#[tokio::test]
async fn leaf_issuance_failure_never_falls_back_to_an_opaque_tunnel() {
    let origin_ca = ca();
    let origin = TlsOrigin::start(&origin_ca, "origin.test").await;
    // A 7-day leaf cannot be issued by a 1-day CA: no fallback is allowed.
    let inspection_ca = ca();
    let config = config_with(origin.addr, 7 * 24 * 3600, serde_json::json!([]));
    let proxy = start_inspected(config, inspection_ca, &origin_ca).await;

    let mut stream = raw_connect(proxy.bind_addr(), origin.addr.port()).await;
    let head = read_head(&mut stream).await;
    assert_eq!(
        status_line(&head),
        502,
        "leaf failure must be pre-200: {head}"
    );
    assert_eq!(
        origin.accepts(),
        0,
        "no upstream socket may be dialled on failure"
    );
    proxy.stop().await;
}

#[tokio::test]
async fn sni_and_inner_host_mismatch_cannot_escape_the_connect_authority() {
    let origin_ca = ca();
    let origin = TlsOrigin::start(&origin_ca, "origin.test").await;
    let inspection_ca = ca();
    let inspection_root = inspection_ca.public_cert_der().to_vec();
    let config = config_with(origin.addr, 60, serde_json::json!([]));
    let proxy = start_inspected(config, inspection_ca, &origin_ca).await;

    // A different SNI is rejected by the SNI guard during the handshake.
    let bad_sni = inspected_request(
        proxy.bind_addr(),
        origin.addr.port(),
        &inspection_root,
        "evil.test",
        &inner_request_for(origin.addr.port(), ""),
    )
    .await;
    assert!(bad_sni.is_err(), "SNI mismatch must fail the handshake");
    assert_eq!(origin.http_hits(), 0);

    // A different inner Host is rejected by the decrypted middleware.
    let bad_host = inspected_request(
        proxy.bind_addr(),
        origin.addr.port(),
        &inspection_root,
        "origin.test",
        &inner_request("evil.test", ""),
    )
    .await
    .expect("the request itself is served a rejection response");
    assert_eq!(status_line(&bad_host), 403, "{bad_host}");
    assert_eq!(
        origin.http_hits(),
        0,
        "the hostile Host cannot route upstream"
    );
    proxy.stop().await;
}

#[tokio::test]
async fn decrypted_credentials_are_stripped_before_the_origin() {
    let origin_ca = ca();
    let origin = TlsOrigin::start(&origin_ca, "origin.test").await;
    let inspection_ca = ca();
    let inspection_root = inspection_ca.public_cert_der().to_vec();
    let config = config_with(origin.addr, 60, serde_json::json!([]));
    let proxy = start_inspected(config, inspection_ca, &origin_ca).await;

    let response = inspected_request(
        proxy.bind_addr(),
        origin.addr.port(),
        &inspection_root,
        "origin.test",
        &inner_request_for(
            origin.addr.port(),
            &format!("Proxy-Authorization: {GOOD_AUTH}\r\nX-Forwarded-For: 1.2.3.4"),
        ),
    )
    .await
    .expect("request succeeds");
    assert_eq!(status_line(&response), 200);
    let seen = origin.requests();
    assert_eq!(seen.len(), 1);
    let lower = seen[0].to_ascii_lowercase();
    assert!(
        !lower.contains("proxy-authorization"),
        "client credential leaked: {}",
        seen[0]
    );
    assert!(
        !lower.contains("x-forwarded-for"),
        "forwarding metadata leaked: {}",
        seen[0]
    );
    proxy.stop().await;
}

#[tokio::test]
async fn scoped_raw_exception_preserves_client_tls_then_expiry_returns_to_inspection() {
    let origin_ca = ca();
    let origin = TlsOrigin::start(&origin_ca, "origin.test").await;
    let inspection_ca = ca();

    // Active exception: the client's own TLS reaches the origin unchanged.
    let active = serde_json::json!([{
        "host": "origin.test", "port": origin.addr.port(),
        "client_id": CLIENT_ID,
        "expires_at": (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339()
    }]);
    let config = config_with(origin.addr, 60, active);
    let proxy = start_inspected(config, inspection_ca, &origin_ca).await;
    let response = inspected_request(
        proxy.bind_addr(),
        origin.addr.port(),
        origin_ca.public_cert_der(),
        "origin.test",
        &inner_request_for(origin.addr.port(), ""),
    )
    .await
    .expect("the exception keeps the client TLS end to end");
    assert_eq!(status_line(&response), 200);
    proxy.stop().await;

    // The same exception, now expired, must go back to inspection and must not
    // let a client that only trusts the origin CA through.
    let expired = serde_json::json!([{
        "host": "origin.test", "port": origin.addr.port(),
        "client_id": CLIENT_ID, "expires_at": "2000-01-01T00:00:00Z"
    }]);
    let inspection_ca = ca();
    let config = config_with(origin.addr, 60, expired);
    let proxy = start_inspected(config, inspection_ca, &origin_ca).await;
    let result = inspected_request(
        proxy.bind_addr(),
        origin.addr.port(),
        origin_ca.public_cert_der(),
        "origin.test",
        &inner_request_for(origin.addr.port(), ""),
    )
    .await;
    assert!(
        result.is_err(),
        "an expired exception must return to inspection"
    );
    proxy.stop().await;
}

#[tokio::test]
async fn stalled_upstream_tls_handshake_times_out_and_releases_the_permit() {
    let origin = StallTlsOrigin::start().await;
    let origin_ca = ca();
    let inspection_ca = ca();
    // A single permit: if the timed-out handshake leaked it, the second
    // CONNECT would be dropped instead of answered.
    let config = config_with_connections(origin.addr, 60, serde_json::json!([]), 1);
    let proxy = start_inspected(config, inspection_ca, &origin_ca).await;

    for _ in 0..2 {
        let mut stream = raw_connect(proxy.bind_addr(), origin.addr.port()).await;
        let head = read_head(&mut stream).await;
        assert_eq!(status_line(&head), 504, "upstream TLS stall: {head}");
    }
    proxy.stop().await;
}

#[tokio::test]
async fn stalled_downstream_tls_handshake_times_out_and_releases_the_permit() {
    let origin_ca = ca();
    let origin = TlsOrigin::start(&origin_ca, "origin.test").await;
    let inspection_ca = ca();
    let config = config_with_connections(origin.addr, 60, serde_json::json!([]), 1);
    let proxy = start_inspected(config, inspection_ca, &origin_ca).await;

    // First client completes CONNECT but never sends a ClientHello.
    let mut stalled = raw_connect(proxy.bind_addr(), origin.addr.port()).await;
    let head = read_head(&mut stalled).await;
    assert_eq!(status_line(&head), 200, "{head}");
    tokio::time::sleep(Duration::from_millis(2600)).await;

    // The permit must have been released; a fresh CONNECT is answered again.
    let mut fresh = raw_connect(proxy.bind_addr(), origin.addr.port()).await;
    let head = read_head(&mut fresh).await;
    assert_eq!(
        status_line(&head),
        200,
        "downstream TLS stall leaked a permit: {head}"
    );
    drop(stalled);
    proxy.stop().await;
}

#[tokio::test]
async fn inner_authority_port_must_match_the_connect_port() {
    let origin_ca = ca();
    let origin = TlsOrigin::start(&origin_ca, "origin.test").await;
    let inspection_ca = ca();
    let inspection_root = inspection_ca.public_cert_der().to_vec();
    let config = config_with(origin.addr, 60, serde_json::json!([]));
    let proxy = start_inspected(config, inspection_ca, &origin_ca).await;
    let port = origin.addr.port();

    // A different explicit port is refused before the pinned socket is used.
    let wrong = inner_request(&format!("origin.test:{}", port.wrapping_add(1)), "");
    let response = inspected_request(
        proxy.bind_addr(),
        port,
        &inspection_root,
        "origin.test",
        &wrong,
    )
    .await
    .expect("the request itself is served a rejection response");
    assert_eq!(status_line(&response), 403, "{response}");

    // Omitting a non-default port is not the CONNECT authority either.
    let implicit = inner_request("origin.test", "");
    let response = inspected_request(
        proxy.bind_addr(),
        port,
        &inspection_root,
        "origin.test",
        &implicit,
    )
    .await
    .expect("the request itself is served a rejection response");
    assert_eq!(status_line(&response), 403, "{response}");

    assert_eq!(
        origin.http_hits(),
        0,
        "no hostile request reached the origin"
    );
    assert_eq!(
        origin.accepts(),
        2,
        "one pinned upstream dial per CONNECT, and no second dial"
    );
    proxy.stop().await;
}

#[tokio::test]
async fn absolute_form_uri_and_host_must_agree() {
    let origin_ca = ca();
    let origin = TlsOrigin::start(&origin_ca, "origin.test").await;
    let inspection_ca = ca();
    let inspection_root = inspection_ca.public_cert_der().to_vec();
    let config = config_with(origin.addr, 60, serde_json::json!([]));
    let proxy = start_inspected(config, inspection_ca, &origin_ca).await;
    let port = origin.addr.port();

    // A matching absolute-form authority is accepted and the pinned Host is
    // forwarded with its explicit port.
    let matching =
        format!("GET https://origin.test:{port}/ HTTP/1.1\r\nHost: origin.test:{port}\r\n\r\n");
    let response = inspected_request(
        proxy.bind_addr(),
        port,
        &inspection_root,
        "origin.test",
        &matching,
    )
    .await
    .expect("matching authorities are accepted");
    assert_eq!(status_line(&response), 200, "{response}");
    assert!(
        origin.requests()[0]
            .to_ascii_lowercase()
            .contains(&format!("host: origin.test:{port}")),
        "the origin must see the pinned authority with its explicit port"
    );

    // Rama's parser lets the request target replace a Host that differs from
    // it (RFC 9112 section 3.2.2), so the other name never leaves the proxy.
    let differing_host =
        format!("GET https://origin.test:{port}/ HTTP/1.1\r\nHost: evil.test:{port}\r\n\r\n");
    let response = inspected_request(
        proxy.bind_addr(),
        port,
        &inspection_root,
        "origin.test",
        &differing_host,
    )
    .await
    .expect("the request target names the CONNECT authority");
    assert_eq!(status_line(&response), 200, "{response}");
    let forwarded = origin.requests()[1].to_ascii_lowercase();
    assert!(
        forwarded.contains(&format!("host: origin.test:{port}")),
        "{forwarded}"
    );
    assert!(!forwarded.contains("evil.test"), "{forwarded}");

    // A target that names another authority is refused whatever Host says.
    let differing_target =
        format!("GET https://evil.test:{port}/ HTTP/1.1\r\nHost: origin.test:{port}\r\n\r\n");
    let response = inspected_request(
        proxy.bind_addr(),
        port,
        &inspection_root,
        "origin.test",
        &differing_target,
    )
    .await
    .expect("the request itself is served a rejection response");
    assert_eq!(status_line(&response), 403, "{response}");

    assert_eq!(
        origin.http_hits(),
        2,
        "only requests for the pinned authority went upstream"
    );
    assert_eq!(origin.accepts(), 3, "one pinned dial per CONNECT");
    proxy.stop().await;
}

#[tokio::test]
async fn missing_duplicate_and_malformed_inner_host_are_rejected() {
    let origin_ca = ca();
    let origin = TlsOrigin::start(&origin_ca, "origin.test").await;
    let inspection_ca = ca();
    let inspection_root = inspection_ca.public_cert_der().to_vec();
    let config = config_with(origin.addr, 60, serde_json::json!([]));
    let proxy = start_inspected(config, inspection_ca, &origin_ca).await;
    let port = origin.addr.port();

    let cases = [
        "GET / HTTP/1.1\r\n\r\n".to_owned(),
        format!("GET / HTTP/1.1\r\nHost: origin.test:{port}\r\nHost: origin.test:{port}\r\n\r\n"),
        "GET / HTTP/1.1\r\nHost: origin.test:\r\n\r\n".to_owned(),
        "GET / HTTP/1.1\r\nHost: origin.test:notaport\r\n\r\n".to_owned(),
    ];
    for inner in &cases {
        let response = inspected_request(
            proxy.bind_addr(),
            port,
            &inspection_root,
            "origin.test",
            inner,
        )
        .await
        .expect("CONNECT and verifying TLS must succeed before Host rejection");
        assert!(
            matches!(status_line(&response), 400 | 403),
            "unexpected Host rejection: {response:?}"
        );
    }

    assert_eq!(
        origin.http_hits(),
        0,
        "no malformed request reached the origin"
    );
    assert_eq!(
        origin.accepts(),
        cases.len(),
        "one pinned dial per CONNECT, and no second dial"
    );
    proxy.stop().await;
}

#[tokio::test]
async fn nested_connect_is_rejected_without_a_second_dial() {
    let origin_ca = ca();
    let origin = TlsOrigin::start(&origin_ca, "origin.test").await;
    let inspection_ca = ca();
    let inspection_root = inspection_ca.public_cert_der().to_vec();
    let config = config_with(origin.addr, 60, serde_json::json!([]));
    let proxy = start_inspected(config, inspection_ca, &origin_ca).await;
    let port = origin.addr.port();

    let nested = "CONNECT evil.test:8443 HTTP/1.1\r\nHost: evil.test:8443\r\n\r\n";
    let response = inspected_request(
        proxy.bind_addr(),
        port,
        &inspection_root,
        "origin.test",
        nested,
    )
    .await
    .expect("the nested CONNECT is served a rejection response");
    assert_eq!(status_line(&response), 405, "{response}");
    assert_eq!(
        origin.http_hits(),
        0,
        "the nested CONNECT was not forwarded"
    );
    assert_eq!(
        origin.accepts(),
        1,
        "the nested CONNECT caused no second upstream dial"
    );
    proxy.stop().await;
}

#[tokio::test]
async fn inspected_scheme_and_connection_fields_fail_before_origin_http() {
    let origin_ca = ca();
    let origin = TlsOrigin::start(&origin_ca, "origin.test").await;
    let inspection_ca = ca();
    let root = inspection_ca.public_cert_der().to_vec();
    let proxy = start_inspected(
        config_with(origin.addr, 60, serde_json::json!([])),
        inspection_ca,
        &origin_ca,
    )
    .await;
    let port = origin.addr.port();
    let cases = [
        (
            format!("GET http://origin.test:{port}/ HTTP/1.1\r\nHost: origin.test:{port}\r\n\r\n"),
            403,
        ),
        (
            format!("GET ftp://origin.test:{port}/ HTTP/1.1\r\nHost: origin.test:{port}\r\n\r\n"),
            403,
        ),
        (
            inner_request_for(port, "Connection: X-Leak;\r\nX-Leak: private"),
            400,
        ),
    ];
    for (request, expected) in cases {
        let response = inspected_request(proxy.bind_addr(), port, &root, "origin.test", &request)
            .await
            .expect("verified inspected connection");
        assert_eq!(status_line(&response), expected, "{response:?}");
    }
    assert_eq!(origin.http_hits(), 0);
    proxy.stop().await;
}

#[tokio::test]
async fn inspected_origin_response_hop_fields_are_removed_or_rejected() {
    for (origin_response, expected) in [
        (
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: X-Injected, close\r\nX-Injected: private\r\nProxy-Authenticate: Basic realm=origin\r\nX-Keep: visible\r\n\r\nok",
            200,
        ),
        (
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: X-Injected;\r\nX-Injected: private\r\n\r\nok",
            502,
        ),
    ] {
        let origin_ca = ca();
        let origin =
            TlsOrigin::start_with_response(&origin_ca, "origin.test", origin_response).await;
        let inspection_ca = ca();
        let root = inspection_ca.public_cert_der().to_vec();
        let proxy = start_inspected(
            config_with(origin.addr, 60, serde_json::json!([])),
            inspection_ca,
            &origin_ca,
        )
        .await;
        let response = inspected_request(
            proxy.bind_addr(),
            origin.addr.port(),
            &root,
            "origin.test",
            &inner_request_for(origin.addr.port(), ""),
        )
        .await
        .expect("verified inspected connection");
        assert_eq!(status_line(&response), expected, "{response:?}");
        let lower = response.to_ascii_lowercase();
        assert!(!lower.contains("x-injected"), "{response:?}");
        assert!(!lower.contains("proxy-authenticate"), "{response:?}");
        if expected == 200 {
            assert!(lower.contains("x-keep: visible"));
        }
        proxy.stop().await;
    }
}

#[tokio::test]
async fn inspected_connection_nomination_cannot_remove_the_pinned_host() {
    let origin_ca = ca();
    let origin = TlsOrigin::start(&origin_ca, "origin.test").await;
    let inspection_ca = ca();
    let root = inspection_ca.public_cert_der().to_vec();
    let proxy = start_inspected(
        config_with(origin.addr, 60, serde_json::json!([])),
        inspection_ca,
        &origin_ca,
    )
    .await;
    let response = inspected_request(
        proxy.bind_addr(),
        origin.addr.port(),
        &root,
        "origin.test",
        &inner_request_for(origin.addr.port(), "Connection: Host"),
    )
    .await
    .expect("verified inspected connection");
    assert_eq!(status_line(&response), 200, "{response:?}");
    let requests = origin.requests();
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0]
            .to_ascii_lowercase()
            .contains(&format!("host: origin.test:{}\r\n", origin.addr.port())),
        "{:?}",
        requests[0]
    );
    assert_eq!(origin.accepts(), 1);
    proxy.stop().await;
}

#[tokio::test]
async fn url_policy_separates_connect_from_actual_homepage_and_redacts_query_evidence() {
    use vantyr_network_policy::Effect;
    use vantyr_network_proxy::{MatchSpec, RuleSpec};
    let origin_ca = ca();
    let origin = TlsOrigin::start(&origin_ca, "origin.test").await;
    let inspection_ca = ca();
    let root = inspection_ca.public_cert_der().to_vec();
    let mut config = config_with(origin.addr, 60, serde_json::json!([]));
    config
        .profiles
        .get_mut("restricted")
        .unwrap()
        .push(RuleSpec {
            effect: Effect::Deny,
            matcher: MatchSpec::HttpPathExact {
                host: "origin.test".into(),
                path: "/".into(),
            },
            reason: None,
        });
    config
        .profiles
        .get_mut("restricted")
        .unwrap()
        .push(RuleSpec {
            effect: Effect::Deny,
            matcher: MatchSpec::HttpPathPrefix {
                host: "origin.test".into(),
                path: "/blocked".into(),
            },
            reason: None,
        });
    let proxy = start_inspected(config, inspection_ca, &origin_ca).await;
    for (path, expected) in [
        ("/feed?token=private-query-value", 200),
        ("/", 403),
        ("/blocked/item", 403),
        ("/blocked%2Fitem", 400),
    ] {
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: origin.test:{}\r\n\r\n",
            origin.addr.port()
        );
        let response = inspected_request(
            proxy.bind_addr(),
            origin.addr.port(),
            &root,
            "origin.test",
            &request,
        )
        .await
        .expect("CONNECT admission and verified TLS");
        assert_eq!(status_line(&response), expected, "{response:?}");
    }
    assert_eq!(
        origin.http_hits(),
        1,
        "only the allowed actual path reaches origin"
    );
    let events = proxy.observations().snapshot(chrono::Utc::now());
    assert_eq!(events.events.len(), 3);
    assert!(!events.history_complete);
    assert_eq!(events.events[0].path, "/feed");
    assert!(events.events[0].allowed);
    assert_eq!(events.events[0].response_status, Some(200));
    assert!(events
        .events
        .iter()
        .all(|event| event.verified_person_id.is_none()));
    let rendered = format!("{events:?}");
    assert!(!rendered.contains("private-query-value"));
    assert!(!rendered.contains(GOOD_AUTH));
    proxy.stop().await;
}

#[tokio::test]
async fn opaque_tunnel_cannot_bypass_applicable_url_policy() {
    use vantyr_network_policy::Effect;
    use vantyr_network_proxy::{MatchSpec, RuleSpec};
    let origin_ca = ca();
    let origin = TlsOrigin::start(&origin_ca, "origin.test").await;
    let mut config = config_with(origin.addr, 60, serde_json::json!([]));
    config.inspection.enabled = false;
    config.inspection.enabled_client_ids.clear();
    config
        .profiles
        .get_mut("restricted")
        .unwrap()
        .push(RuleSpec {
            effect: Effect::Deny,
            matcher: MatchSpec::HttpPathExact {
                host: "origin.test".into(),
                path: "/".into(),
            },
            reason: None,
        });
    let proxy = ProxyServer::start_with(config, NoDnsResolver)
        .await
        .unwrap();
    let mut stream = raw_connect(proxy.bind_addr(), origin.addr.port()).await;
    let response = read_head(&mut stream).await;
    assert_eq!(status_line(&response), 403, "{response:?}");
    assert!(response.contains("inspection_required_by_url_policy"));
    assert_eq!(origin.accepts(), 0);
    proxy.stop().await;
}
