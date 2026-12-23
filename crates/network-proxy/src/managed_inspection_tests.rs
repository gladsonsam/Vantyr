//! Integrated managed-inspection unit-test fixture.
//!
//! Every test here drives the real path end to end: a TLS-verified mock central
//! authority on `authority.test` (pinned to loopback only by a `cfg(test)` DNS
//! extension) publishes a hash-only credential sync, a `RemoteCredentialStore`
//! pulls it over HTTPS with a scoped worker Bearer, `HttpEvidenceVerifier`
//! introspects real single-use receipts, an authenticated CONNECT is terminated
//! with a short-lived inspection-CA leaf, and the decrypted requests reach an
//! independently verified TLS origin over one pinned socket. Multiple inner
//! HTTP heads share that socket and the same CONNECT authority.
//!
//! The authority CA roots and the loopback DNS pin are test-only injection
//! seams; normal certificate-chain and hostname verification stay active. No
//! production secret is disclosed: the credential plaintext is issued locally
//! by `CredentialStore::issue`, and the sync carries only its SHA-256 digest
//! computed with the same maintained helper the worker uses.
//!
//! Deliberate limitations asserted below: revocation/removal/scope changes take
//! effect on the NEXT decrypted request only after a sync, not instantaneously
//! before it; a receipt is single-use at CONNECT and is never re-consumed by
//! inner requests, so a reconnect with the same receipt fails; observations are
//! in-memory, incomplete, and describe only inspected HTTPS on a managed device
//! - opaque tunnels and other devices are not claimed visible.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use rama::dns::client::resolver::DnsAddressResolver;
use rama::error::BoxError;
use rama::futures::stream;
use rama::http::headers::{HeaderEncode, ProxyAuthorization};
use rama::net::user::Basic;
use rama::tls::client::TlsClientConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::client::TlsStream as ClientTlsStream;
use tokio_rustls::server::TlsStream as ServerTlsStream;
use tokio_rustls::{TlsAcceptor, TlsConnector};
use uuid::Uuid;
use vantyr_network_pki::metadata::sha256_hex;
use vantyr_network_pki::{CaSigner, LeafRequest};

use crate::config::map_rule_path;
use crate::credentials::{
    CredentialStore, HouseholdKind, Secret, COMMAND_PROXY_CONNECT, COMMAND_PROXY_HTTP,
};
use crate::inspection::InspectionRuntime;
use crate::observations::{HttpVisibility, ObservationSnapshot};
use crate::server_authority::{
    HttpEvidenceVerifier, RemoteCredentialStore, COMMAND_INTROSPECT_PROXY, WORKER_AUDIENCE,
    WORKER_KIND_PROXY,
};
use crate::session_evidence::{
    SessionEvidence, EVIDENCE_SCHEMA, SESSION_EVIDENCE_AUDIENCE, SESSION_EVIDENCE_HEADER,
};
use crate::{Config, ProxyServer};

const HOUSEHOLD: &str = "11111111-2222-3333-4444-555555555555";
const GATEWAY: &str = "eeeeeeee-1111-4222-8333-444444444444";
/// The configured personal device whose id opts inspection in.
const DEVICE: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
/// A second configured personal device that is deliberately NOT in scope.
const OTHER_DEVICE: &str = "cccccccc-dddd-eeee-ffff-000000000001";
/// Bootstrap client from config: never the id of a central credential.
const CLIENT_ID: &str = "22222222-3333-4444-5555-666666666666";
const PERSON: &str = "bbbbbbbb-cccc-dddd-eeee-ffffffffffff";
const GENERATION: u64 = 1;
const WORKER_BEARER: &str = "Bearer managed-inspection-worker-fixture";

fn now() -> DateTime<Utc> {
    Utc::now()
}

fn household() -> Uuid {
    Uuid::parse_str(HOUSEHOLD).unwrap()
}

fn device() -> Uuid {
    Uuid::parse_str(DEVICE).unwrap()
}

fn other_device() -> Uuid {
    Uuid::parse_str(OTHER_DEVICE).unwrap()
}

fn person() -> Uuid {
    Uuid::parse_str(PERSON).unwrap()
}

fn ca() -> CaSigner {
    let at = time::OffsetDateTime::now_utc();
    CaSigner::generate(at, at + time::Duration::days(1)).unwrap()
}

/// Pinned destinations make a resolver call impossible. The central authority
/// uses its own bridge with a test-only loopback DNS extension, never this one.
#[derive(Clone, Debug)]
struct NoDnsResolver;

impl DnsAddressResolver for NoDnsResolver {
    type Error = BoxError;

    fn lookup_ipv4(
        &self,
        _domain: rama::net::address::Domain,
    ) -> impl stream::Stream<Item = Result<std::net::Ipv4Addr, Self::Error>> + Send + '_ {
        panic!("a pinned managed-inspection destination must not trigger DNS");
        #[allow(unreachable_code)]
        stream::empty()
    }

    fn lookup_ipv6(
        &self,
        _domain: rama::net::address::Domain,
    ) -> impl stream::Stream<Item = Result<rama::net::address::Ipv6AddrWithOptZone, Self::Error>>
           + Send
           + '_ {
        panic!("a pinned managed-inspection destination must not trigger DNS");
        #[allow(unreachable_code)]
        stream::empty()
    }
}

fn auth_header(id: Uuid, secret: &str) -> String {
    let basic = Basic::try_from(format!("{id}:{secret}").as_str()).unwrap();
    let mut values: Vec<rama::http::HeaderValue> = Vec::new();
    HeaderEncode::encode(&ProxyAuthorization(basic), &mut values);
    values[0].to_str().unwrap().to_owned()
}

fn status_line(head: &str) -> u16 {
    let line = head.lines().next().unwrap_or("");
    line.split_whitespace()
        .nth(1)
        .unwrap_or("000")
        .parse()
        .unwrap_or(0)
}

fn header_value(head: &str, name: &str) -> Option<String> {
    head.lines().skip(1).find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim()
            .eq_ignore_ascii_case(name)
            .then(|| value.trim().to_owned())
    })
}

fn content_length(head: &str) -> Option<usize> {
    head.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        if key.trim().eq_ignore_ascii_case("content-length") {
            value.trim().parse::<usize>().ok()
        } else {
            None
        }
    })
}

async fn connect(addr: SocketAddr) -> TcpStream {
    tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(addr))
        .await
        .expect("proxy connect timeout")
        .expect("proxy connect failed")
}

/// Read one complete HTTP response head from a plaintext socket.
async fn read_head(stream: &mut TcpStream) -> String {
    tokio::time::timeout(Duration::from_secs(4), async {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 2048];
        loop {
            let n = stream.read(&mut tmp).await.expect("proxy read failed");
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
            if buf.len() > 64 * 1024 {
                break;
            }
        }
        String::from_utf8_lossy(&buf).to_string()
    })
    .await
    .expect("proxy response timeout")
}

fn client_connector(root_der: &[u8]) -> TlsConnector {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(CertificateDer::from(root_der.to_vec())).unwrap();
    let mut config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    TlsConnector::from(Arc::new(config))
}

/// Open a CONNECT through the real listener and complete client-verifying TLS
/// inside it. `root` is the one anchor the client trusts for the inspected leaf.
async fn connect_tunnel(
    proxy: SocketAddr,
    port: u16,
    host: &str,
    auth: &str,
    evidence: Option<&str>,
    root: &[u8],
    sni: &str,
) -> Result<ClientTlsStream<TcpStream>, String> {
    let evidence_field = evidence
        .map(|raw| format!("{SESSION_EVIDENCE_HEADER}: {raw}\r\n"))
        .unwrap_or_default();
    let mut stream = connect(proxy).await;
    let request = format!(
        "CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\nProxy-Authorization: {auth}\r\n{evidence_field}\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let head = read_head(&mut stream).await;
    if status_line(&head) != 200 {
        return Err(head);
    }
    client_connector(root)
        .connect(
            ServerName::try_from(sni.to_owned()).expect("valid SNI"),
            stream,
        )
        .await
        .map_err(|error| format!("client TLS failed: {error}"))
}

fn inner_request(port: u16, path: &str, extra: &str) -> String {
    if extra.is_empty() {
        format!("GET {path} HTTP/1.1\r\nHost: origin.test:{port}\r\n\r\n")
    } else {
        format!("GET {path} HTTP/1.1\r\nHost: origin.test:{port}\r\n{extra}\r\n\r\n")
    }
}

/// Send one inner HTTP head over the established inspected TLS socket and read
/// its complete head plus the declared body, so a following request on the
/// SAME socket starts at a clean boundary.
async fn send_inner(tls: &mut ClientTlsStream<TcpStream>, request: &str) -> String {
    tls.write_all(request.as_bytes())
        .await
        .expect("inner write");
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 2048];
        let head_end = loop {
            if buf.len() > 64 * 1024 {
                break buf.len();
            }
            let n = tls.read(&mut tmp).await.expect("inner read");
            if n == 0 {
                break buf.len();
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
        let declared = content_length(&head).unwrap_or(0);
        let mut have = buf.len().saturating_sub(head_end + 4);
        while have < declared {
            let n = tls.read(&mut tmp).await.expect("inner body read");
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            have += n;
        }
        String::from_utf8_lossy(&buf).to_string()
    })
    .await
    .expect("inner response timeout")
}

// ---------------------------------------------------------------------------
// Hash-only authority fixtures. Only the digest of a locally issued secret is
// ever transported; the plaintext stays in this test process until the Basic
// header is built.
// ---------------------------------------------------------------------------

fn credential_value(
    id: Uuid,
    hid: Uuid,
    did: Uuid,
    generation: u64,
    secret_hash: String,
    scopes: &[&str],
    revoked_at: Option<DateTime<Utc>>,
) -> Value {
    json!({
        "id": id,
        "household_id": hid,
        "device_id": did,
        "secret_hash": secret_hash,
        "binding_generation": generation,
        "household_kind": "personal",
        "scopes": scopes,
        "issued_at": (now() - chrono::Duration::seconds(5)).to_rfc3339(),
        "expires_at": (now() + chrono::Duration::hours(1)).to_rfc3339(),
        "revoked_at": revoked_at.map(|at| at.to_rfc3339()),
    })
}

fn assignment_value(pid: Uuid, did: Uuid, active: bool) -> Value {
    json!({
        "id": Uuid::new_v4(),
        "person_id": pid,
        "device_id": did,
        "role": "member",
        "active": active,
    })
}

fn proof_value(
    credential_id: Uuid,
    session_id: Uuid,
    hid: Uuid,
    did: Uuid,
    attributed_person: Option<Uuid>,
    generation: u64,
    command: &str,
) -> Value {
    json!({
        "valid": true,
        "credential_id": credential_id,
        "session_id": session_id,
        "household_id": hid,
        "device_id": did,
        "person_id": attributed_person,
        "binding_generation": generation,
        "household_kind": "personal",
        "command": command,
        "issued_at": (now() - chrono::Duration::seconds(5)).to_rfc3339(),
        "expires_at": (now() + chrono::Duration::minutes(10)).to_rfc3339(),
    })
}

#[derive(Default)]
struct AuthorityState {
    sync_body: Mutex<Vec<u8>>,
    proofs: Mutex<HashMap<String, Value>>,
    consumed: Mutex<HashSet<String>>,
    sync_calls: AtomicUsize,
    introspect_calls: AtomicUsize,
    bearer: std::sync::Mutex<String>,
}

impl AuthorityState {
    fn new(bearer: &str) -> Self {
        Self {
            sync_body: Mutex::new(b"{}".to_vec()),
            proofs: Mutex::new(HashMap::new()),
            consumed: Mutex::new(HashSet::new()),
            sync_calls: AtomicUsize::new(0),
            introspect_calls: AtomicUsize::new(0),
            bearer: std::sync::Mutex::new(bearer.to_owned()),
        }
    }

    fn set_sync(&self, credentials: Vec<Value>, assignments: Vec<Value>) {
        let body = serde_json::to_vec(&json!({
            "credentials": credentials,
            "assignments": assignments,
        }))
        .unwrap();
        *self.sync_body.lock().unwrap() = body;
    }

    /// Register one receipt at the authority, keyed by the exact digest of its
    /// canonical bytes. Only the digest is retained; introspection is one-use.
    fn add_receipt(&self, raw: &[u8], proof: Value) {
        self.proofs.lock().unwrap().insert(sha256_hex(raw), proof);
    }

    fn sync_count(&self) -> usize {
        self.sync_calls.load(Ordering::SeqCst)
    }

    fn introspect_count(&self) -> usize {
        self.introspect_calls.load(Ordering::SeqCst)
    }
}

/// Read exactly one bounded HTTP/1 request (head plus declared body) from the
/// mock authority socket. No general protocol engine: chunked bodies are not
/// produced by the pinned Rama client, and every buffer has a hard cap.
async fn read_authority_request(tls: &mut ServerTlsStream<TcpStream>) -> Option<(String, String)> {
    let mut raw = Vec::new();
    let mut tmp = [0u8; 2048];
    let head_end = loop {
        if raw.len() > 16 * 1024 {
            return None;
        }
        let n = tls.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        raw.extend_from_slice(&tmp[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
    };
    let head = String::from_utf8_lossy(&raw[..head_end]).to_string();
    let declared = content_length(&head).unwrap_or(0);
    if declared > 64 * 1024 {
        return None;
    }
    let body_start = head_end + 4;
    while raw.len() < body_start + declared {
        let n = tls.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        raw.extend_from_slice(&tmp[..n]);
    }
    let body = String::from_utf8_lossy(&raw[body_start..body_start + declared]).to_string();
    Some((head, body))
}

async fn respond(tls: &mut ServerTlsStream<TcpStream>, status: &str, payload: &[u8]) -> bool {
    let head = format!(
        "{status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        payload.len()
    );
    tls.write_all(head.as_bytes()).await.is_ok() && tls.write_all(payload).await.is_ok()
}

/// A real HTTPS central authority: a test-CA leaf for `authority.test`, normal
/// chain and hostname verification on the worker side, scoped Bearer and worker
/// claims checked on every call, hash-only sync bodies and single-use proofs.
struct MockAuthority {
    base_url: String,
    state: Arc<AuthorityState>,
    task: tokio::task::JoinHandle<()>,
}

impl MockAuthority {
    async fn start(ca: &CaSigner, state: Arc<AuthorityState>) -> Self {
        let mut request = LeafRequest::new(vec!["authority.test".to_owned()], Vec::new());
        request.validity_secs = 3600;
        let leaf = ca.issue_server_leaf(request).unwrap();
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf.private_key_der.to_vec()));
        let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            leaf.chain_der
                .into_iter()
                .map(CertificateDer::from)
                .collect(),
            key,
        )
        .unwrap();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let acceptor = TlsAcceptor::from(Arc::new(config));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let base_url = format!("https://authority.test:{port}");
        let task_state = Arc::clone(&state);
        let task = tokio::spawn(async move {
            let state = task_state;
            let mut connections = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else { break };
                        let acceptor = acceptor.clone();
                        let state = Arc::clone(&state);
                        connections.spawn(async move {
                            let exchange = async move {
                                let Ok(mut tls) = acceptor.accept(stream).await else {
                                    return;
                                };
                                while let Some((head, body)) =
                                    read_authority_request(&mut tls).await
                                {
                                    let path = head
                                        .lines()
                                        .next()
                                        .and_then(|line| line.split_whitespace().nth(1))
                                        .unwrap_or("");
                                    let expected_bearer =
                                        state.bearer.lock().unwrap().clone();
                                    let scoped = header_value(&head, "authorization")
                                        .as_deref()
                                        == Some(expected_bearer.as_str())
                                        && serde_json::from_str::<Value>(&body)
                                            .ok()
                                            .is_some_and(|value| {
                                                value.get("household_id").and_then(Value::as_str) == Some(HOUSEHOLD)
                                                    && value.get("gateway_id").and_then(Value::as_str) == Some(GATEWAY)
                                                    && value.get("audience").and_then(Value::as_str)
                                                    == Some(WORKER_AUDIENCE)
                                                    && value.get("kind").and_then(Value::as_str)
                                                        == Some(WORKER_KIND_PROXY)
                                                    && value.get("command").and_then(Value::as_str)
                                                        == Some(COMMAND_INTROSPECT_PROXY)
                                            });
                                    if !scoped {
                                        let _ = respond(
                                            &mut tls,
                                            "HTTP/1.1 401 Unauthorized",
                                            b"{\"valid\":false}",
                                        )
                                        .await;
                                        continue;
                                    }
                                    match path {
                                        "/worker/network/proxy/credentials/sync" => {
                                            state.sync_calls.fetch_add(1, Ordering::SeqCst);
                                            let payload =
                                                state.sync_body.lock().unwrap().clone();
                                            if !respond(
                                                &mut tls,
                                                "HTTP/1.1 200 OK",
                                                &payload,
                                            )
                                            .await
                                            {
                                                return;
                                            }
                                        }
                                        "/worker/network/proxy/evidence/introspect" => {
                                            state.introspect_calls.fetch_add(1, Ordering::SeqCst);
                                            let evidence = serde_json::from_str::<Value>(&body)
                                                .ok()
                                                .and_then(|value| {
                                                    value
                                                        .get("evidence")
                                                        .and_then(Value::as_str)
                                                        .map(str::to_owned)
                                                })
                                                .unwrap_or_default();
                                            let digest = sha256_hex(evidence.as_bytes());
                                            let proof = {
                                                let mut consumed = state.consumed.lock().unwrap();
                                                if consumed.contains(&digest) {
                                                    None
                                                } else {
                                                    let proof = state
                                                        .proofs
                                                        .lock()
                                                        .unwrap()
                                                        .get(&digest)
                                                        .cloned();
                                                    if proof.is_some() {
                                                        consumed.insert(digest.clone());
                                                    }
                                                    proof
                                                }
                                            };
                                            let payload = match proof {
                                                Some(mut proof) => {
                                                    proof["valid"] = json!(true);
                                                    proof.to_string().into_bytes()
                                                }
                                                None => b"{\"valid\":false}".to_vec(),
                                            };
                                            if !respond(
                                                &mut tls,
                                                "HTTP/1.1 200 OK",
                                                &payload,
                                            )
                                            .await
                                            {
                                                return;
                                            }
                                        }
                                        _ => {
                                            let _ = respond(
                                                &mut tls,
                                                "HTTP/1.1 404 Not Found",
                                                b"{\"valid\":false}",
                                            )
                                            .await;
                                        }
                                    }
                                }
                            };
                            let _ = tokio::time::timeout(Duration::from_secs(8), exchange).await;
                        });
                    }
                    _ = connections.join_next(), if !connections.is_empty() => {}
                }
            }
        });
        Self {
            base_url,
            state,
            task,
        }
    }
}

impl Drop for MockAuthority {
    fn drop(&mut self) {
        // Aborting the accept task also drops its JoinSet and cancels every
        // owned TLS connection task.
        self.task.abort();
    }
}

// ---------------------------------------------------------------------------
// Verified TLS origin that keeps one socket alive for several HTTP heads.
// ---------------------------------------------------------------------------

struct TlsOrigin {
    addr: SocketAddr,
    accepts: Arc<AtomicUsize>,
    http: Arc<AtomicUsize>,
    seen: Arc<Mutex<Vec<String>>>,
    task: tokio::task::JoinHandle<()>,
}

impl TlsOrigin {
    async fn start(ca: &CaSigner, dns_name: &str) -> Self {
        let mut request = LeafRequest::new(vec![dns_name.to_owned()], Vec::new());
        request.validity_secs = 3600;
        let leaf = ca.issue_server_leaf(request).unwrap();
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf.private_key_der.to_vec()));
        let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            leaf.chain_der
                .into_iter()
                .map(CertificateDer::from)
                .collect(),
            key,
        )
        .unwrap();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let acceptor = TlsAcceptor::from(Arc::new(config));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let accepts = Arc::new(AtomicUsize::new(0));
        let http = Arc::new(AtomicUsize::new(0));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (accepted, requests, heads) = (accepts.clone(), http.clone(), seen.clone());
        let task = tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    accepted_socket = listener.accept() => {
                        let Ok((stream, _)) = accepted_socket else { break };
                        accepted.fetch_add(1, Ordering::SeqCst);
                        let acceptor = acceptor.clone();
                        let requests = Arc::clone(&requests);
                        let heads = Arc::clone(&heads);
                        connections.spawn(async move {
                            let exchange = async move {
                                let Ok(mut tls) = acceptor.accept(stream).await else {
                                    return;
                                };
                                let mut tmp = [0u8; 2048];
                                loop {
                                    // Read exactly one bounded request head on
                                    // this TLS socket, then answer and keep it
                                    // open for the next inner request.
                                    let mut buffer = Vec::new();
                                    let end = loop {
                                        if buffer.len() > 16 * 1024 {
                                            return;
                                        }
                                        let Ok(n) = tls.read(&mut tmp).await else {
                                            return;
                                        };
                                        if n == 0 {
                                            return;
                                        }
                                        buffer.extend_from_slice(&tmp[..n]);
                                        if let Some(pos) =
                                            buffer.windows(4).position(|w| w == b"\r\n\r\n")
                                        {
                                            break pos;
                                        }
                                    };
                                    requests.fetch_add(1, Ordering::SeqCst);
                                    heads.lock().unwrap().push(
                                        String::from_utf8_lossy(&buffer[..end]).to_string(),
                                    );
                                    if tls
                                        .write_all(
                                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok",
                                        )
                                        .await
                                        .is_err()
                                    {
                                        return;
                                    }
                                }
                            };
                            let _ = tokio::time::timeout(Duration::from_secs(8), exchange).await;
                        });
                    }
                    _ = connections.join_next(), if !connections.is_empty() => {}
                }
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

    fn port(&self) -> u16 {
        self.addr.port()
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

// ---------------------------------------------------------------------------
// Worker configuration and the fully wired fixture.
// ---------------------------------------------------------------------------

fn managed_config(origin: SocketAddr) -> Config {
    let value = json!({
        "household_id": HOUSEHOLD,
        "policy_revision": 1,
        "bind": { "address": "127.0.0.1", "port": 0 },
        "limits": {
            "max_connections": 32,
            "max_header_bytes": 16384,
            "max_body_bytes": 65536,
            "connect_timeout_ms": 1000,
            "request_timeout_secs": 10,
            "tunnel_idle_secs": 30
        },
        "profiles": { "managed": [
            { "effect": "allow", "match": { "type": "suffix", "value": "origin.test" } },
            { "effect": "deny", "match": { "type": "http_path_prefix", "host": "origin.test", "path": "/blocked" } },
            { "effect": "deny", "match": { "type": "suffix", "value": "blocked.test" } }
        ]},
        "default_device_profile": "managed",
        "devices": [
            { "id": DEVICE, "label": "managed-personal", "shared": false, "default_profile": "managed" },
            { "id": OTHER_DEVICE, "label": "other-personal", "shared": false, "default_profile": "managed" }
        ],
        "clients": [{
            "id": CLIENT_ID,
            "token": "vantyr-proxy-bootstrap-token-0001",
            "device_id": DEVICE
        }],
        "destinations": [
            { "host": "origin.test", "port": origin.port(), "pin": format!("127.0.0.1:{}", origin.port()) },
            { "host": "blocked.test", "port": origin.port(), "pin": format!("127.0.0.1:{}", origin.port()) }
        ],
        "inspection": {
            "enabled": true,
            "ca_dir": "/tmp/unused-managed-inspection-ca",
            "ca_name": "managed-inspection-ca",
            "secret_file_path": "/tmp/unused-managed-inspection-secret",
            "leaf_validity_secs": 60,
            "handshake_timeout_secs": 3,
            "enabled_client_ids": [],
            "enabled_device_ids": [DEVICE],
            "exceptions": []
        }
    });
    Config::parse(&serde_json::to_vec(&value).unwrap()).unwrap()
}

struct Fixture {
    authority: MockAuthority,
    remote: RemoteCredentialStore,
    origin: TlsOrigin,
    proxy: ProxyServer,
    credential_id: Uuid,
    secret: Secret,
    inspection_root: Vec<u8>,
}

impl Fixture {
    fn auth(&self) -> String {
        auth_header(self.credential_id, self.secret.expose())
    }

    async fn tunnel(&self, evidence: Option<&str>) -> Result<ClientTlsStream<TcpStream>, String> {
        connect_tunnel(
            self.proxy.bind_addr(),
            self.origin.port(),
            "origin.test",
            &self.auth(),
            evidence,
            &self.inspection_root,
            "origin.test",
        )
        .await
    }

    fn observations(&self) -> ObservationSnapshot {
        self.proxy.observations().snapshot(Utc::now())
    }
}

/// Bring up the whole chain over real loopback TLS and publish the first hash-
/// only generation. `credential_device` selects which configured device the
/// central credential is bound to (inspection itself is enabled only for
/// `DEVICE`).
async fn start_fixture(
    ttl_secs: u64,
    credential_device: Uuid,
    scopes: &[&str],
    assignments: Vec<Value>,
) -> Fixture {
    let origin_ca = ca();
    let inspection_ca = ca();
    let authority_ca = ca();
    let inspection_root = inspection_ca.public_cert_der().to_vec();
    let origin = TlsOrigin::start(&origin_ca, "origin.test").await;

    // A local issuance helper: only the digest is handed to the fake server.
    let issuer = CredentialStore::new();
    let (credential_id, secret) = issuer
        .issue(
            household(),
            credential_device,
            GENERATION,
            HouseholdKind::Personal,
            scopes,
            3600,
            now(),
        )
        .unwrap();
    let digest = sha256_hex(secret.expose().as_bytes());

    let state = Arc::new(AuthorityState::new(WORKER_BEARER));
    state.set_sync(
        vec![credential_value(
            credential_id,
            household(),
            credential_device,
            GENERATION,
            digest,
            scopes,
            None,
        )],
        assignments,
    );
    let authority = MockAuthority::start(&authority_ca, Arc::clone(&state)).await;

    let roots = vec![CertificateDer::from(
        authority_ca.public_cert_der().to_vec(),
    )];
    let remote = RemoteCredentialStore::new_test_tls(
        &authority.base_url,
        WORKER_BEARER.to_owned(),
        household(),
        Uuid::parse_str(GATEWAY).unwrap(),
        ttl_secs,
        roots.clone(),
    )
    .unwrap();
    let verifier = HttpEvidenceVerifier::new_test_tls(
        &authority.base_url,
        WORKER_BEARER.to_owned(),
        household(),
        Uuid::parse_str(GATEWAY).unwrap(),
        remote.fresh_gate(),
        roots,
    )
    .unwrap();

    let config = managed_config(origin.addr);
    let runtime = InspectionRuntime::from_signer_test_seam(inspection_ca, &config).unwrap();
    let upstream_trust = TlsClientConfig::new()
        .with_alpn_http_1()
        .try_with_server_trust_anchors([CertificateDer::from(origin_ca.public_cert_der().to_vec())])
        .unwrap();
    let proxy = ProxyServer::start_with_session_auth_test_tls(
        config,
        NoDnsResolver,
        runtime,
        upstream_trust,
        remote.snapshot_source(),
        Arc::new(verifier),
    )
    .await
    .expect("managed proxy start");
    remote.sync().await.expect("initial authoritative sync");

    Fixture {
        authority,
        remote,
        origin,
        proxy,
        credential_id,
        secret,
        inspection_root,
    }
}

fn evidence(nonce: &str, attributed_person: Option<Uuid>) -> SessionEvidence {
    SessionEvidence {
        schema: EVIDENCE_SCHEMA,
        session_id: Uuid::new_v4(),
        household_id: household(),
        device_id: device(),
        verified_person: attributed_person,
        binding_generation: GENERATION,
        household_kind: HouseholdKind::Personal,
        audience: SESSION_EVIDENCE_AUDIENCE.to_owned(),
        command: COMMAND_PROXY_CONNECT.to_owned(),
        issued_at: now() - chrono::Duration::seconds(5),
        expires_at: now() + chrono::Duration::minutes(10),
        nonce: nonce.to_owned(),
    }
}

// ---------------------------------------------------------------------------
// Integrated tests.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn central_device_only_connect_stays_personless_and_reaches_verified_origin() {
    let fixture = start_fixture(5, device(), &[COMMAND_PROXY_CONNECT], Vec::new()).await;
    assert_eq!(fixture.authority.state.sync_count(), 1);

    let mut tls = fixture
        .tunnel(None)
        .await
        .expect("a managed device credential is inspected and its leaf verifies");
    let response = send_inner(
        &mut tls,
        &inner_request(fixture.origin.port(), "/allowed", ""),
    )
    .await;
    assert_eq!(status_line(&response), 200, "{response}");
    assert!(response.ends_with("ok"));
    assert_eq!(
        fixture.origin.http_hits(),
        1,
        "one decrypted origin request"
    );
    assert_eq!(fixture.origin.accepts(), 1, "one pinned upstream dial");
    assert_eq!(
        fixture.authority.state.introspect_count(),
        0,
        "a device-only CONNECT never consults the evidence endpoint"
    );

    let snapshot = fixture.observations();
    assert_eq!(snapshot.events.len(), 1);
    let event = &snapshot.events[0];
    assert_eq!(event.visibility, HttpVisibility::InspectedHttps);
    assert_eq!(
        event.verified_person_id, None,
        "a binding alone is not a person"
    );
    assert!(event.allowed);
    assert_eq!(event.reason_code, "device_profile_allow");
    assert_eq!(event.response_status, Some(200));
    assert_eq!(event.path, map_rule_path("/allowed").unwrap());
    assert_eq!(
        event.origin,
        format!("https://origin.test:{}", fixture.origin.port())
    );
    assert!(!snapshot.history_complete);
    fixture.proxy.stop().await;
}

#[tokio::test]
async fn allowed_path_reaches_origin_and_denied_path_never_does_on_one_connect() {
    let fixture = start_fixture(5, device(), &[COMMAND_PROXY_CONNECT], Vec::new()).await;
    let mut tls = fixture.tunnel(None).await.unwrap();
    let marker = "managed-secret-query-7731";
    let allowed = send_inner(
        &mut tls,
        &inner_request(
            fixture.origin.port(),
            &format!("/allowed?token={marker}"),
            "X-Test-Secret: managed-header-9932",
        ),
    )
    .await;
    assert_eq!(status_line(&allowed), 200, "{allowed}");

    let denied = send_inner(
        &mut tls,
        &inner_request(fixture.origin.port(), "/blocked?token=never-send", ""),
    )
    .await;
    assert_eq!(status_line(&denied), 403, "{denied}");
    assert_eq!(
        fixture.origin.http_hits(),
        1,
        "the denied path caused no origin HTTP request"
    );
    assert_eq!(fixture.origin.accepts(), 1, "still one CONNECT dial");

    let snapshot = fixture.observations();
    assert_eq!(snapshot.events.len(), 2);
    let first = &snapshot.events[0];
    assert!(first.allowed);
    assert_eq!(first.response_status, Some(200));
    assert_eq!(first.path, map_rule_path("/allowed").unwrap());
    let second = &snapshot.events[1];
    assert!(!second.allowed);
    assert_eq!(second.reason_code, "device_profile_deny");
    assert_eq!(second.response_status, Some(403));
    assert_eq!(second.path, map_rule_path("/blocked").unwrap());
    let rendered = format!("{snapshot:?}");
    assert!(
        !rendered.contains(marker),
        "query values are never recorded"
    );
    assert!(
        !rendered.contains("managed-header-9932"),
        "headers are never recorded"
    );
    assert!(!rendered.contains("never-send"));
    fixture.proxy.stop().await;
}

#[tokio::test]
async fn unchanged_authority_refresh_on_same_connect_still_allows() {
    let fixture = start_fixture(5, device(), &[COMMAND_PROXY_CONNECT], Vec::new()).await;
    let mut tls = fixture.tunnel(None).await.unwrap();
    let first = send_inner(
        &mut tls,
        &inner_request(fixture.origin.port(), "/allowed", ""),
    )
    .await;
    assert_eq!(status_line(&first), 200);

    // The authority publishes a new generation with an identical hash-only
    // credential set while the CONNECT remains open.
    fixture.remote.sync().await.unwrap();
    assert_eq!(fixture.authority.state.sync_count(), 2);
    let second = send_inner(
        &mut tls,
        &inner_request(fixture.origin.port(), "/allowed", ""),
    )
    .await;
    assert_eq!(status_line(&second), 200, "{second}");
    assert_eq!(fixture.origin.http_hits(), 2);
    assert_eq!(fixture.origin.accepts(), 1);

    let snapshot = fixture.observations();
    assert_eq!(snapshot.events.len(), 2);
    assert!(snapshot
        .events
        .iter()
        .all(|event| event.allowed && event.response_status == Some(200)));
    fixture.proxy.stop().await;
}

#[tokio::test]
async fn removed_credential_in_new_snapshot_denies_next_inner_without_origin_http() {
    let fixture = start_fixture(5, device(), &[COMMAND_PROXY_CONNECT], Vec::new()).await;
    let mut tls = fixture.tunnel(None).await.unwrap();
    let first = send_inner(
        &mut tls,
        &inner_request(fixture.origin.port(), "/allowed", ""),
    )
    .await;
    assert_eq!(status_line(&first), 200);

    // A later sync removes the credential entirely. Removal is observed on the
    // NEXT decrypted request, after the sync, with no extra authority call.
    fixture.authority.state.set_sync(Vec::new(), Vec::new());
    fixture.remote.sync().await.unwrap();
    let introspects = fixture.authority.state.introspect_count();
    let denied = send_inner(
        &mut tls,
        &inner_request(fixture.origin.port(), "/allowed", ""),
    )
    .await;
    assert_eq!(status_line(&denied), 407, "{denied}");
    assert_eq!(fixture.authority.state.introspect_count(), introspects);
    assert_eq!(
        fixture.origin.http_hits(),
        1,
        "no new origin HTTP after removal"
    );
    assert_eq!(fixture.observations().events.len(), 1);
    fixture.proxy.stop().await;
}

#[tokio::test]
async fn removed_command_scope_in_new_snapshot_denies_next_inner_without_origin_http() {
    let fixture = start_fixture(5, device(), &[COMMAND_PROXY_CONNECT], Vec::new()).await;
    let mut tls = fixture.tunnel(None).await.unwrap();
    let first = send_inner(
        &mut tls,
        &inner_request(fixture.origin.port(), "/allowed", ""),
    )
    .await;
    assert_eq!(status_line(&first), 200);

    // Same id, generation and device, but the refreshed row no longer carries
    // the original proxy_connect command: the captured scope cannot widen.
    fixture.authority.state.set_sync(
        vec![credential_value(
            fixture.credential_id,
            household(),
            device(),
            GENERATION,
            sha256_hex(fixture.secret.expose().as_bytes()),
            &[COMMAND_PROXY_HTTP],
            None,
        )],
        Vec::new(),
    );
    fixture.remote.sync().await.unwrap();
    let denied = send_inner(
        &mut tls,
        &inner_request(fixture.origin.port(), "/allowed", ""),
    )
    .await;
    assert_eq!(status_line(&denied), 407, "{denied}");
    assert_eq!(fixture.origin.http_hits(), 1);
    assert_eq!(fixture.observations().events.len(), 1);
    fixture.proxy.stop().await;
}

#[tokio::test]
async fn stale_authority_snapshot_denies_next_inner_after_bounded_wait() {
    // One second is the minimum accepted TTL; the wait is bounded and proves
    // the fail-closed gate on the SAME CONNECT without another sync.
    let fixture = start_fixture(1, device(), &[COMMAND_PROXY_CONNECT], Vec::new()).await;
    let mut tls = fixture.tunnel(None).await.unwrap();
    let first = send_inner(
        &mut tls,
        &inner_request(fixture.origin.port(), "/allowed", ""),
    )
    .await;
    assert_eq!(status_line(&first), 200);

    tokio::time::sleep(Duration::from_millis(1200)).await;
    let denied = send_inner(
        &mut tls,
        &inner_request(fixture.origin.port(), "/allowed", ""),
    )
    .await;
    assert_eq!(status_line(&denied), 407, "{denied}");
    assert_eq!(fixture.origin.http_hits(), 1);
    assert_eq!(fixture.observations().events.len(), 1);
    fixture.proxy.stop().await;
}

#[tokio::test]
async fn out_of_scope_device_cannot_bypass_url_policy_via_opaque_connect() {
    let fixture = start_fixture(5, other_device(), &[COMMAND_PROXY_CONNECT], Vec::new()).await;

    // A configured but out-of-inspection-scope device cannot carry a URL-
    // restricted origin through an opaque tunnel. No inspection or egress is
    // attempted, and the worker reports the actual capability requirement.
    let mut stream = connect(fixture.proxy.bind_addr()).await;
    let request = format!(
        "CONNECT origin.test:{} HTTP/1.1\r\nHost: origin.test:{}\r\nProxy-Authorization: {}\r\n\r\n",
        fixture.origin.port(),
        fixture.origin.port(),
        fixture.auth()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let head = read_head(&mut stream).await;
    assert_eq!(status_line(&head), 403, "{head}");
    assert!(head.contains("inspection_required_by_url_policy"));
    assert_eq!(fixture.origin.http_hits(), 0);
    assert!(
        fixture.observations().events.is_empty(),
        "an out-of-scope device produces no inspected observation"
    );

    // Being outside inspection scope does not bypass destination policy.
    let mut blocked = connect(fixture.proxy.bind_addr()).await;
    let request = format!(
        "CONNECT blocked.test:{} HTTP/1.1\r\nHost: blocked.test:{}\r\nProxy-Authorization: {}\r\n\r\n",
        fixture.origin.port(),
        fixture.origin.port(),
        fixture.auth()
    );
    blocked.write_all(request.as_bytes()).await.unwrap();
    let denied = read_head(&mut blocked).await;
    assert_eq!(status_line(&denied), 403, "{denied}");
    assert_eq!(
        fixture.origin.accepts(),
        0,
        "no dial for either denied authority"
    );
    fixture.proxy.stop().await;
}

#[tokio::test]
async fn valid_original_evidence_preserves_person_context_across_inner_requests() {
    let assignment = assignment_value(person(), device(), true);
    let fixture = start_fixture(
        5,
        device(),
        &[COMMAND_PROXY_CONNECT],
        vec![assignment.clone()],
    )
    .await;
    let receipt = evidence("managed-person-nonce-1", Some(person()));
    let raw = String::from_utf8(receipt.to_canonical_bytes().unwrap()).unwrap();
    fixture.authority.state.add_receipt(
        raw.as_bytes(),
        proof_value(
            fixture.credential_id,
            receipt.session_id,
            household(),
            device(),
            Some(person()),
            GENERATION,
            COMMAND_PROXY_CONNECT,
        ),
    );

    let mut tls = fixture
        .tunnel(Some(&raw))
        .await
        .expect("valid original evidence authorizes the CONNECT");
    let first = send_inner(
        &mut tls,
        &inner_request(fixture.origin.port(), "/allowed", ""),
    )
    .await;
    let second = send_inner(
        &mut tls,
        &inner_request(fixture.origin.port(), "/allowed", ""),
    )
    .await;
    assert_eq!(status_line(&first), 200, "{first}");
    assert_eq!(status_line(&second), 200, "{second}");
    assert_eq!(
        fixture.authority.state.introspect_count(),
        1,
        "inner requests use the captured identity, never re-consume the receipt"
    );
    assert_eq!(fixture.origin.http_hits(), 2);
    let origin_requests = fixture.origin.requests();
    assert_eq!(origin_requests.len(), 2);
    assert!(origin_requests.iter().all(|request| {
        !request
            .to_ascii_lowercase()
            .contains(SESSION_EVIDENCE_HEADER)
    }));

    let snapshot = fixture.observations();
    assert_eq!(snapshot.events.len(), 2);
    assert!(snapshot
        .events
        .iter()
        .all(|event| event.visibility == HttpVisibility::InspectedHttps));
    assert!(snapshot
        .events
        .iter()
        .all(|event| event.verified_person_id == Some(person())));
    assert!(snapshot
        .events
        .iter()
        .all(|event| event.allowed && event.response_status == Some(200)));
    fixture.proxy.stop().await;
}

#[tokio::test]
async fn assignment_removal_denies_next_inner_without_person_downgrade() {
    let fixture = start_fixture(
        5,
        device(),
        &[COMMAND_PROXY_CONNECT],
        vec![assignment_value(person(), device(), true)],
    )
    .await;
    let receipt = evidence("managed-person-nonce-2", Some(person()));
    let raw = String::from_utf8(receipt.to_canonical_bytes().unwrap()).unwrap();
    fixture.authority.state.add_receipt(
        raw.as_bytes(),
        proof_value(
            fixture.credential_id,
            receipt.session_id,
            household(),
            device(),
            Some(person()),
            GENERATION,
            COMMAND_PROXY_CONNECT,
        ),
    );

    let mut tls = fixture.tunnel(Some(&raw)).await.unwrap();
    let first = send_inner(
        &mut tls,
        &inner_request(fixture.origin.port(), "/allowed", ""),
    )
    .await;
    assert_eq!(status_line(&first), 200);

    // The next generation keeps the credential but removes the assignment. The
    // captured person denies explicitly; it is never downgraded to a
    // person-less device-default allow.
    fixture.authority.state.set_sync(
        vec![credential_value(
            fixture.credential_id,
            household(),
            device(),
            GENERATION,
            sha256_hex(fixture.secret.expose().as_bytes()),
            &[COMMAND_PROXY_CONNECT],
            None,
        )],
        Vec::new(),
    );
    fixture.remote.sync().await.unwrap();
    let denied = send_inner(
        &mut tls,
        &inner_request(fixture.origin.port(), "/allowed", ""),
    )
    .await;
    assert_eq!(status_line(&denied), 403, "{denied}");
    assert!(
        denied.contains("evidence_no_assignment"),
        "a removed assignment denies by code, not by silent downgrade: {denied}"
    );
    assert_eq!(fixture.origin.http_hits(), 1);
    assert_eq!(
        fixture.observations().events.len(),
        1,
        "no new allowed observation after the assignment removal"
    );
    assert_eq!(
        fixture.observations().events[0].verified_person_id,
        Some(person())
    );
    fixture.proxy.stop().await;
}

#[tokio::test]
async fn consumed_receipt_is_not_replayed_on_a_reconnect() {
    let fixture = start_fixture(
        5,
        device(),
        &[COMMAND_PROXY_CONNECT],
        vec![assignment_value(person(), device(), true)],
    )
    .await;
    let receipt = evidence("managed-person-nonce-3", Some(person()));
    let raw = String::from_utf8(receipt.to_canonical_bytes().unwrap()).unwrap();
    fixture.authority.state.add_receipt(
        raw.as_bytes(),
        proof_value(
            fixture.credential_id,
            receipt.session_id,
            household(),
            device(),
            Some(person()),
            GENERATION,
            COMMAND_PROXY_CONNECT,
        ),
    );

    let mut tls = fixture.tunnel(Some(&raw)).await.unwrap();
    for _ in 0..2 {
        let response = send_inner(
            &mut tls,
            &inner_request(fixture.origin.port(), "/allowed", ""),
        )
        .await;
        assert_eq!(status_line(&response), 200);
    }
    assert_eq!(fixture.authority.state.introspect_count(), 1);
    drop(tls);

    // A reconnect is a new authorization and must present a fresh receipt.
    let replay = fixture.tunnel(Some(&raw)).await;
    assert!(
        replay.is_err(),
        "a consumed receipt cannot authorize a new CONNECT"
    );
    assert_eq!(
        fixture.authority.state.introspect_count(),
        2,
        "the replay attempt reached the introspection endpoint and was denied"
    );
    assert_eq!(
        fixture.origin.accepts(),
        1,
        "no new upstream dial for the rejected reconnect"
    );
    assert_eq!(fixture.observations().events.len(), 2);
    fixture.proxy.stop().await;
}

#[tokio::test]
async fn refreshed_revocation_generation_or_device_remap_denies_original_inner_context() {
    for change in ["revocation", "generation", "device_remap"] {
        let fixture = start_fixture(5, device(), &[COMMAND_PROXY_CONNECT], Vec::new()).await;
        let mut tls = fixture.tunnel(None).await.unwrap();
        assert_eq!(
            status_line(
                &send_inner(
                    &mut tls,
                    &inner_request(fixture.origin.port(), "/allowed", "")
                )
                .await
            ),
            200
        );
        let mut row = credential_value(
            fixture.credential_id,
            household(),
            device(),
            GENERATION,
            sha256_hex(fixture.secret.expose().as_bytes()),
            &[COMMAND_PROXY_CONNECT],
            None,
        );
        match change {
            "revocation" => row["revoked_at"] = json!(now().to_rfc3339()),
            "generation" => row["binding_generation"] = json!(GENERATION + 1),
            "device_remap" => row["device_id"] = json!(other_device()),
            _ => unreachable!(),
        }
        fixture.authority.state.set_sync(vec![row], Vec::new());
        fixture.remote.sync().await.unwrap();
        let denied = send_inner(
            &mut tls,
            &inner_request(fixture.origin.port(), "/allowed", ""),
        )
        .await;
        assert_eq!(status_line(&denied), 407, "{change}: {denied}");
        assert_eq!(fixture.origin.http_hits(), 1);
        assert_eq!(fixture.authority.state.introspect_count(), 0);
        fixture.proxy.stop().await;
    }
}

#[tokio::test]
async fn verified_context_expiry_requires_reconnect_without_receipt_reconsumption() {
    let fixture = start_fixture(
        5,
        device(),
        &[COMMAND_PROXY_CONNECT],
        vec![assignment_value(person(), device(), true)],
    )
    .await;
    let mut receipt = evidence("managed-short-context", Some(person()));
    receipt.expires_at = now() + chrono::Duration::seconds(1);
    let raw = String::from_utf8(receipt.to_canonical_bytes().unwrap()).unwrap();
    let mut proof = proof_value(
        fixture.credential_id,
        receipt.session_id,
        household(),
        device(),
        Some(person()),
        GENERATION,
        COMMAND_PROXY_CONNECT,
    );
    proof["expires_at"] = json!(receipt.expires_at.to_rfc3339());
    fixture.authority.state.add_receipt(raw.as_bytes(), proof);
    let mut tls = fixture.tunnel(Some(&raw)).await.unwrap();
    assert_eq!(
        status_line(
            &send_inner(
                &mut tls,
                &inner_request(fixture.origin.port(), "/allowed", "")
            )
            .await
        ),
        200
    );
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let denied = send_inner(
        &mut tls,
        &inner_request(fixture.origin.port(), "/allowed", ""),
    )
    .await;
    assert_eq!(status_line(&denied), 403, "{denied}");
    assert!(denied.contains("evidence_expired"));
    assert!(denied.to_ascii_lowercase().contains("connection: close"));
    assert_eq!(fixture.origin.http_hits(), 1);
    assert_eq!(fixture.authority.state.introspect_count(), 1);
    fixture.proxy.stop().await;
}

#[tokio::test]
async fn valid_personless_evidence_remains_personless_across_inner_requests_and_refresh() {
    let fixture = start_fixture(5, device(), &[COMMAND_PROXY_CONNECT], Vec::new()).await;
    let receipt = evidence("managed-personless-proof", None);
    let raw = String::from_utf8(receipt.to_canonical_bytes().unwrap()).unwrap();
    fixture.authority.state.add_receipt(
        raw.as_bytes(),
        proof_value(
            fixture.credential_id,
            receipt.session_id,
            household(),
            device(),
            None,
            GENERATION,
            COMMAND_PROXY_CONNECT,
        ),
    );
    let mut tls = fixture
        .tunnel(Some(&raw))
        .await
        .expect("personless proof must authorize CONNECT");
    let first = send_inner(
        &mut tls,
        &inner_request(fixture.origin.port(), "/allowed", ""),
    )
    .await;
    assert_eq!(status_line(&first), 200, "{first}");
    // A fresh assignment does not convert the original personless session to
    // that person, even when the authority now knows a device owner.
    fixture.authority.state.set_sync(
        vec![credential_value(
            fixture.credential_id,
            household(),
            device(),
            GENERATION,
            sha256_hex(fixture.secret.expose().as_bytes()),
            &[COMMAND_PROXY_CONNECT],
            None,
        )],
        vec![assignment_value(person(), device(), true)],
    );
    fixture.remote.sync().await.unwrap();
    let second = send_inner(
        &mut tls,
        &inner_request(fixture.origin.port(), "/allowed", ""),
    )
    .await;
    assert_eq!(status_line(&second), 200, "{second}");
    let denied = send_inner(
        &mut tls,
        &inner_request(fixture.origin.port(), "/blocked", ""),
    )
    .await;
    assert_eq!(status_line(&denied), 403, "{denied}");
    assert_eq!(fixture.origin.http_hits(), 2);
    assert_eq!(fixture.authority.state.introspect_count(), 1);
    let snapshot = fixture.observations();
    assert_eq!(snapshot.events.len(), 3);
    assert!(snapshot
        .events
        .iter()
        .all(|event| event.verified_person_id.is_none()));
    assert_eq!(snapshot.events[0].reason_code, "device_profile_allow");
    assert_eq!(snapshot.events[2].reason_code, "device_profile_deny");
    fixture.proxy.stop().await;
}
