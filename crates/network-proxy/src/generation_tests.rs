//! In-crate regression suite for generation stop/join ownership.
//!
//! STATUS: SOURCE ONLY. UNRUN, UNCOMPILED, UNWIRED BY THIS WORKER. The parent
//! owns `lib.rs` (the `#[cfg(test)] mod generation_tests;` declaration),
//! `generation.rs`, `server.rs`, `inspection` and `observations`; this file is
//! the ONLY file written here. Reporting ordinal21 is STOPPED: no reporting PG
//! case, runner, uploader composition, DB or real authority is imported,
//! retried or rephrased. The local "sidecar" is a plain `JoinHandle` owned by
//! this test and attached as `TaskLabel::Sidecar`; it is NOT the uploader.
//! No C2 DeviceOnly authority or real-server OIDC provenance is claimed: the
//! managed credential and evidence are issued locally and are personless.
//!
//! Intended parent-owned `lib.rs` line (NOT added by this worker):
//!     #[cfg(test)] mod generation_tests;
//!
//! ---------------------------------------------------------------------------
//! API CONTRACT ASSUMED (verified against the parent's server.rs where stated;
//! the generation module was subsequently read and aligned by the parent). Every item below is a documented assumption, not a claim
//! that an external/public API exists. No public seam widening is needed:
//! every call is reachable from an in-crate `#[cfg(test)]` module.
//!
//!   crate::generation::{Generation, StopOutcome, TaskLabel}
//!   Generation::reserve(SocketAddr) -> Result<Arc<Generation>, FIXED_ERROR>
//!   Generation::id(&self) -> Uuid                    (verified: server.rs:708)
//!   Generation::gate(&self) -> AdmissionGate         (verified: server.rs:492)
//!   Generation::record_bound(&self, SocketAddr) -> Result<(), FIXED_ERROR>
//!        (verified: server.rs:672)
//!   Generation::attach(&self, TaskLabel, JoinHandle<()>, bool) -> Result<(), FIXED_ERROR>
//!        (verified: server.rs:471/499/670/672)
//!   Generation::finish_startup(&self)                (verified: server.rs:458)
//!   Generation::begin_stop(&self)                    (verified: server.rs:325)
//!   Generation::wait_stopped(&self, Duration) -> StopOutcome
//!        (verified: server.rs:700)
//!   AdmissionGate: Clone; admit(&self) -> bool       (server.rs:129/173/935)
//!                  is_closed(&self) -> bool          (server.rs:717/808)
//!                  closed(&self) -> impl Future<Output=()> (server.rs:496/142)
//!   TaskLabel::{Startup, Listener, Pruner, ShutdownDriver, Sidecar}
//!   StopOutcome::{Stopped(StopProof),
//!                 Pending { generation_id, pending: Pending },
//!                 Failed  { generation_id, failure: FailureCode, pending: Pending }}
//!   StopProof::{generation_id(), startup_join(), listener_join(), pruner_join(),
//!               sidecar_join()}  -> Option<JoinOutcome>  (generation.rs:258-274)
//!   Pending::{generation_id(), unresolved()}          (generation.rs:284-291)
//!   ProxyServer::begin_stop(&mut self)               (pub(crate), server.rs:694)
//!   ProxyServer::stop_checked(&mut self, Duration) -> crate::generation::StopOutcome
//!        (pub(crate), server.rs:698; calls begin_stop then wait_stopped)
//!   ProxyServer::generation_id(&self) -> Uuid        (#[cfg(test)] pub(crate), 708)
//!   ProxyServer::generation(&self) -> &Arc<Generation> (#[cfg(test)] pub(crate), 711)
//!   ProxyServer::{start, start_with, start_with_session_auth_test_tls}
//!        signatures UNCHANGED (server.rs:338/346/402).
//!
//! Results are matched by variant; `generation_id` and the real cached join
//! accessors above are asserted where available. `matches!(outcome,
//! StopOutcome::Stopped(_))` plus those private join outcomes is the ONLY
//! success proof (no fabricated boolean report). A running ProxyServer has
//! already called `finish_startup`, so `attach` there fails closed (it would
//! create an orphan and force Failed). Every attach in this file therefore
//! happens on a `Generation` still in `Starting`; cases that need an injected
//! sidecar/pruner are explicitly labelled CORE MODEL, not a real proxy.
//!
//! ---------------------------------------------------------------------------
//! EXACT TEST INVENTORY (all source-only, all UNRUN)
//!   1  runtime_generation_ids_are_non_nil_and_distinct_from_binding_counter
//!   2  reservation_is_claimed_before_bind_and_denies_same_address_start
//!   3  requested_port_zero_reservations_are_independent
//!   4  ordinary_http_keepalive_stop_closes_socket_and_joins_owned_tasks
//!   5  opaque_connect_live_tunnel_stop_closes_socket_and_joins_owned_tasks
//!   6  managed_personless_inspected_tunnel_stop_closes_socket_and_joins
//!   7  stop_cancels_stalled_downstream_tls_handshake_and_allows_rebind
//!   8  stop_cancels_stalled_upstream_tls_handshake_with_long_timeout
//!   9  bounded_sidecar_timeout_yields_pending_retains_and_blocks_rebind  [CORE]
//!  10  dropped_unpolled_wait_keeps_generation_active_and_ownership [real proxy]
//!  11  caller_cancelled_wait_retains_ownership_and_resumes_on_retry [CORE]
//!  12  retained_pruner_join_survives_caller_cancellation          [CORE]
//!  13  borrowed_stop_wait_is_resumable_after_budget_elapses       [CORE]
//!  14  panicking_sidecar_yields_failed_and_retains_generation     [CORE]
//!  15  control_verifier_stays_live_after_a_pending_generation     [CORE]
//!  16  closed_admission_while_async_auth_awaits_prevents_any_egress
//!  17  inner_request_on_existing_tunnel_is_denied_after_gate_close
//!  18  stopped_generation_rebinds_exact_address_and_serves_new_traffic
//!  19  cancelled_startup_retains_reservation_until_driver_and_startup_join
//!  20  shutdown_driver_is_joined_outside_its_tracked_guard_domain
//!  21  real_pruner_abort_join_is_cached_across_cancelled_wait
//!  22  failed_bind_is_cleaned_by_process_owner_and_same_address_retries
//!  23  consuming_pending_stop_continues_process_cleanup_and_releases_slot
//!  24  expiry_runs_during_pending_cleanup_then_final_discard_seals_retained_clone
//!  25  dropped_public_facade_finalizes_observations_without_caller_wait
//!
//! ---------------------------------------------------------------------------
//! UNRESOLVED HOOKS (documented, NOT assumed to exist)
//!   * StopProof covers guarded quiescence plus the actual retained startup,
//!     listener, pruner and sidecar joins. It reports NO per-connection outcome,
//!     so real socket EOF/rebind facts in cases 4-8 are the downstream evidence.
//!     Its private construction is never forged in this file.
//!   * Direct guard-zero / driver-outside-executor introspection is private.
//!     Case 13 asserts the behavioural proxy (borrowed wait resumes without
//!     consuming joins); a real guard-domain assertion needs a parent seam.
//!   * Core fixtures attach actual retained Startup and no-overwrite Shutdown
//!     driver handles before requesting a proof; bare reservations alone cannot
//!     produce a guard-drain proof.
//!   * Case 14 deliberately leaves one Failed generation owned (per design:
//!     failure retains unresolved handles). The registry must tolerate that
//!     retained slot or expose a release seam; no release API is assumed.
//!   * The registry is global and process-wide. A module-local async mutex
//!     serialises THIS module, but other in-crate test modules share the same
//!     registry; parent must ensure enough slots or serialise the test binary.
//!   * Rama embedding-provider equivalence (handshake provider must match the
//!     pinned rustls provider) is a build-time check to run BEFORE any future
//!     execution; this file only selects the already-pinned aws-lc provider
//!     explicitly and never calls `CryptoProvider::install_default`.
//! ---------------------------------------------------------------------------

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use rama::dns::client::resolver::DnsAddressResolver;
use rama::error::BoxError;
use rama::futures::stream;
use rama::http::headers::{HeaderEncode, ProxyAuthorization};
use rama::net::user::Basic;
use rama::tls::client::TlsClientConfig;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use serde_json::json;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, watch, Mutex as AsyncMutex, Semaphore};
use tokio::task::JoinHandle;
use tokio_rustls::client::TlsStream as ClientTlsStream;
use tokio_rustls::{TlsAcceptor, TlsConnector};
use uuid::Uuid;
use vantyr_network_pki::{CaSigner, LeafRequest};

use crate::auth::{fixed_authority_source, AuthoritySnapshotSource};
use crate::credentials::{CredentialStore, HouseholdKind, Secret, COMMAND_PROXY_CONNECT};
use crate::generation::{FailureCode, Generation, JoinOutcome, StopOutcome, StopProof, TaskLabel};
use crate::session_evidence::{
    EvidenceExpectation, EvidenceFailure, LocalEvidenceVerifier, SessionEvidence,
    SessionEvidenceVerifier, VerifiedIdentity, EVIDENCE_SCHEMA, SESSION_EVIDENCE_AUDIENCE,
    SESSION_EVIDENCE_HEADER,
};
use crate::{Config, InspectionRuntime, ProxyServer};

// Serialise this module: the process registry is global and bounded, and the
// tests below force live/pending generations. Other test modules are outside
// this file's ownership (see UNRESOLVED HOOKS).
static TEST_LOCK: AsyncMutex<()> = AsyncMutex::const_new(());

const GOOD_AUTH: &str =
    "Basic MjIyMjIyMjItMzMzMy00NDQ0LTU1NTUtNjY2NjY2NjY2NjY2OnZhbnR5ci1wcm94eS1ib290c3RyYXAtdG9rZW4tMDAwMQ==";
const HOUSEHOLD: &str = "11111111-2222-3333-4444-555555555555";
const DEVICE: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
const CLIENT_ID: &str = "22222222-3333-4444-5555-666666666666";
/// The u64 credential binding counter. Deliberately NOT the runtime generation
/// UUID: case 1 asserts the two authorities cannot be confused.
const BINDINGS: u64 = 1;

fn household() -> Uuid {
    Uuid::parse_str(HOUSEHOLD).unwrap()
}
fn device() -> Uuid {
    Uuid::parse_str(DEVICE).unwrap()
}
fn client_id() -> Uuid {
    Uuid::parse_str(CLIENT_ID).unwrap()
}
fn ca() -> CaSigner {
    let at = time::OffsetDateTime::now_utc();
    CaSigner::generate(at, at + time::Duration::days(1)).unwrap()
}

/// The provider already pinned for Rama (`aws-lc`). Used explicitly at every
/// owned rustls builder; no process-wide default is installed or mutated.
fn tls_provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

fn free_addr() -> SocketAddr {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
}

// ---------------------------------------------------------------------------
// Bounded local helpers. No generic HTTP parser: only a fixed head terminator
// and a fixed declared body length are consumed.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct NoDnsResolver;

impl DnsAddressResolver for NoDnsResolver {
    type Error = BoxError;

    fn lookup_ipv4(
        &self,
        _domain: rama::net::address::Domain,
    ) -> impl stream::Stream<Item = Result<std::net::Ipv4Addr, Self::Error>> + Send + '_ {
        panic!("a pinned generation-test destination must not trigger DNS");
        #[allow(unreachable_code)]
        stream::empty()
    }

    fn lookup_ipv6(
        &self,
        _domain: rama::net::address::Domain,
    ) -> impl stream::Stream<Item = Result<std::net::Ipv6Addr, Self::Error>> + Send + '_ {
        panic!("a pinned generation-test destination must not trigger DNS");
        #[allow(unreachable_code)]
        stream::empty()
    }
}

async fn connect(addr: SocketAddr) -> TcpStream {
    tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(addr))
        .await
        .expect("connect timeout")
        .expect("connect failed")
}

async fn send(stream: &mut TcpStream, request: &str) {
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
}

fn status_line(head: &str) -> u16 {
    head.lines()
        .next()
        .unwrap_or("")
        .split_whitespace()
        .nth(1)
        .unwrap_or("000")
        .parse()
        .unwrap_or(0)
}

fn content_length(head: &str) -> Option<usize> {
    head.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim()
            .eq_ignore_ascii_case("content-length")
            .then(|| value.trim().parse::<usize>().ok())?
    })
}

/// Read one complete response head AND drain its declared body. Reading only
/// to `\r\n\r\n` would leave body bytes in the socket and produce a false
/// "still open" failure in the EOF assertions below.
async fn read_head(stream: &mut TcpStream) -> String {
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 2048];
        let head_end = loop {
            if buf.len() > 64 * 1024 {
                break buf.len();
            }
            let n = stream.read(&mut tmp).await.expect("proxy read failed");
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
            let n = stream.read(&mut tmp).await.expect("proxy body read failed");
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            have += n;
        }
        assert!(have >= declared, "declared response body was truncated");
        head
    })
    .await
    .expect("proxy response timeout")
}

/// Drain one inner response on an established inspected TLS tunnel.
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
        assert!(have >= declared, "declared response body was truncated");
        head
    })
    .await
    .expect("inner response timeout")
}

/// EOF (or reset) is the observable stop fact on a downstream socket.
async fn assert_closed<R: AsyncRead + Unpin>(stream: &mut R, what: &str) {
    let mut buf = [0u8; 8];
    let result = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buf))
        .await
        .unwrap_or_else(|_| panic!("{what} did not close within the bound"));
    assert!(
        matches!(result, Ok(0) | Err(_)),
        "{what} stayed open after stop"
    );
}

fn assert_stopped(outcome: StopOutcome, what: &str) {
    if !matches!(outcome, StopOutcome::Stopped(_)) {
        panic!("{what}: expected Stopped(StopProof), not a retained outcome");
    }
}

fn basic_auth(id: Uuid, secret: &str) -> String {
    let basic = Basic::try_from(format!("{id}:{secret}").as_str()).unwrap();
    let mut values: Vec<rama::http::HeaderValue> = Vec::new();
    HeaderEncode::encode(&ProxyAuthorization(basic), &mut values);
    values[0].to_str().unwrap().to_owned()
}

fn client_connector(root_der: &[u8]) -> TlsConnector {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(CertificateDer::from(root_der.to_vec())).unwrap();
    let config = rustls::ClientConfig::builder_with_provider(tls_provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    TlsConnector::from(Arc::new(config))
}

// ---------------------------------------------------------------------------
// RAII loopback fixtures. All per-socket tasks live in a JoinSet owned by the
// fixture task; Drop aborts that task and therefore its whole task tree.
// ---------------------------------------------------------------------------

/// Answers a fixed 200 with a known body and then holds the socket open:
/// an ordinary keepalive connection that stop must actually close.
struct KeepAliveOrigin {
    addr: SocketAddr,
    hits: Arc<AtomicUsize>,
    task: JoinHandle<()>,
}

impl KeepAliveOrigin {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        let task = tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let Ok((mut stream, _)) = accepted else { break };
                        h.fetch_add(1, Ordering::SeqCst);
                        connections.spawn(async move {
                            let mut buf = [0u8; 2048];
                            let _ = stream.read(&mut buf).await;
                            if stream.write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok",
                            ).await.is_err() { return; }
                            std::future::pending::<()>().await;
                        });
                    }
                    Some(_) = connections.join_next(), if !connections.is_empty() => {}
                }
            }
        });
        Self { addr, hits, task }
    }

    fn connections(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }

    fn port(&self) -> u16 {
        self.addr.port()
    }
}

impl Drop for KeepAliveOrigin {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Echoes raw tunnel bytes so a live opaque CONNECT is observable.
struct EchoOrigin {
    addr: SocketAddr,
    hits: Arc<AtomicUsize>,
    task: JoinHandle<()>,
}

impl EchoOrigin {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                h.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 1024];
                loop {
                    match stream.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if stream.write_all(&buf[..n]).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            }
        });
        Self { addr, hits, task }
    }

    fn connections(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }
}

impl Drop for EchoOrigin {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Accepts TCP and never sends a TLS ServerHello. A watch channel is the
/// deterministic barrier proving the upstream socket was dialled BEFORE stop.
struct StallTlsOrigin {
    addr: SocketAddr,
    accepts: Arc<AtomicUsize>,
    observed: watch::Receiver<usize>,
    task: JoinHandle<()>,
}

impl StallTlsOrigin {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let accepts = Arc::new(AtomicUsize::new(0));
        let (tx, observed) = watch::channel(0usize);
        let a = accepts.clone();
        let task = tokio::spawn(async move {
            let mut held = tokio::task::JoinSet::new();
            let mut count = 0usize;
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else { break };
                        count += 1;
                        a.fetch_add(1, Ordering::SeqCst);
                        let _ = tx.send(count);
                        held.spawn(async move {
                            let _held = stream;
                            std::future::pending::<()>().await;
                        });
                    }
                    Some(_) = held.join_next(), if !held.is_empty() => {}
                }
            }
        });
        Self {
            addr,
            accepts,
            observed,
            task,
        }
    }

    fn connections(&self) -> usize {
        self.accepts.load(Ordering::SeqCst)
    }

    async fn await_accept(&mut self) {
        tokio::time::timeout(Duration::from_secs(4), async {
            loop {
                if *self.observed.borrow() >= 1 {
                    return;
                }
                self.observed.changed().await.expect("stall watch open");
            }
        })
        .await
        .expect("upstream socket was dialled before stop");
    }
}

impl Drop for StallTlsOrigin {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Real rustls origin, explicit pinned provider, normal chain and hostname
/// verification on the proxy side. Keeps one TLS socket alive for several
/// inner heads and answers a fixed, fully-drained body.
struct TlsOrigin {
    addr: SocketAddr,
    accepts: Arc<AtomicUsize>,
    http: Arc<AtomicUsize>,
    task: JoinHandle<()>,
}

impl TlsOrigin {
    async fn start(ca: &CaSigner, dns_name: &str) -> Self {
        let mut request = LeafRequest::new(vec![dns_name.to_owned()], Vec::new());
        request.validity_secs = 3600;
        let leaf = ca.issue_server_leaf(request).unwrap();
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf.private_key_der.to_vec()));
        let mut config = rustls::ServerConfig::builder_with_provider(tls_provider())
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
        let (a, h) = (accepts.clone(), http.clone());
        let task = tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else { break };
                        a.fetch_add(1, Ordering::SeqCst);
                        let acceptor = acceptor.clone();
                        let h = h.clone();
                        connections.spawn(async move {
                            let exchange = async move {
                                let Ok(mut tls) = acceptor.accept(stream).await else {
                                    return;
                                };
                                let mut tmp = [0u8; 2048];
                                loop {
                                    let mut buf = Vec::new();
                                    let _end = loop {
                                        if buf.len() > 16 * 1024 { return; }
                                        let Ok(n) = tls.read(&mut tmp).await else { return };
                                        if n == 0 { return; }
                                        buf.extend_from_slice(&tmp[..n]);
                                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                            break pos;
                                        }
                                    };
                                    h.fetch_add(1, Ordering::SeqCst);
                                    if tls.write_all(
                                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok",
                                    ).await.is_err() { return; }
                                }
                            };
                            let _ = tokio::time::timeout(Duration::from_secs(8), exchange).await;
                        });
                    }
                    Some(_) = connections.join_next(), if !connections.is_empty() => {}
                }
            }
        });
        Self {
            addr,
            accepts,
            http,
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
}

impl Drop for TlsOrigin {
    fn drop(&mut self) {
        self.task.abort();
    }
}

// ---------------------------------------------------------------------------
// Configuration and local authority material.
// ---------------------------------------------------------------------------

fn bootstrap_config(
    origin: SocketAddr,
    echo: SocketAddr,
    bind_port: u16,
    max_connections: usize,
) -> Config {
    let value = json!({
        "household_id": HOUSEHOLD,
        "policy_revision": 1,
        "bind": { "address": "127.0.0.1", "port": bind_port },
        "limits": {
            "max_connections": max_connections,
            "max_header_bytes": 16384,
            "max_body_bytes": 65536,
            "connect_timeout_ms": 1000,
            "request_timeout_secs": 10,
            "tunnel_idle_secs": 30
        },
        "profiles": { "restricted": [
            { "effect": "allow", "match": { "type": "suffix", "value": "origin.test" } },
            { "effect": "allow", "match": { "type": "suffix", "value": "echo.test" } },
            { "effect": "deny",  "match": { "type": "suffix", "value": "blocked.test" } }
        ]},
        "default_device_profile": "restricted",
        "devices": [{ "id": DEVICE, "default_profile": "restricted" }],
        "clients": [{
            "id": CLIENT_ID,
            "token": "vantyr-proxy-bootstrap-token-0001",
            "device_id": DEVICE
        }],
        "destinations": [
            { "host": "origin.test", "port": origin.port(), "pin": format!("127.0.0.1:{}", origin.port()) },
            { "host": "echo.test",   "port": echo.port(),   "pin": format!("127.0.0.1:{}", echo.port()) },
            { "host": "blocked.test","port": origin.port(), "pin": format!("127.0.0.1:{}", origin.port()) }
        ]
    });
    Config::parse(&serde_json::to_vec(&value).unwrap()).unwrap()
}

/// Inspected configuration. `handshake_timeout_secs` is deliberately much
/// larger than every stop budget: a stalled handshake can only end by
/// cancellation, never by natural timeout (the draft's 1s/3s bug).
fn inspect_config(
    origin: SocketAddr,
    bind_port: u16,
    handshake_timeout_secs: u64,
    max_connections: usize,
) -> Config {
    let value = json!({
        "household_id": HOUSEHOLD,
        "policy_revision": 1,
        "bind": { "address": "127.0.0.1", "port": bind_port },
        "limits": {
            "max_connections": max_connections,
            "max_header_bytes": 16384,
            "max_body_bytes": 65536,
            "connect_timeout_ms": 1000,
            "request_timeout_secs": 10,
            "tunnel_idle_secs": 30
        },
        "profiles": { "managed": [
            { "effect": "allow", "match": { "type": "suffix", "value": "origin.test" } }
        ]},
        "default_device_profile": "managed",
        "devices": [{ "id": DEVICE, "shared": false, "default_profile": "managed" }],
        "clients": [{
            "id": CLIENT_ID,
            "token": "vantyr-proxy-bootstrap-token-0001",
            "device_id": DEVICE
        }],
        "destinations": [{
            "host": "origin.test", "port": origin.port(),
            "pin": format!("127.0.0.1:{}", origin.port())
        }],
        "inspection": {
            "enabled": true,
            "ca_dir": "/tmp/unused-generation-tests-ca",
            "ca_name": "generation-tests-ca",
            "secret_file_path": "/tmp/unused-generation-tests-secret",
            "leaf_validity_secs": 60,
            "handshake_timeout_secs": handshake_timeout_secs,
            "enabled_client_ids": [],
            "enabled_device_ids": [DEVICE],
            "exceptions": []
        }
    });
    Config::parse(&serde_json::to_vec(&value).unwrap()).unwrap()
}

/// Everything the session-auth seam needs, all issued locally. The authority
/// snapshot and the receipt are personless: no server OIDC provenance is
/// implied and no DeviceOnly authority mode is invented.
struct SessionMaterial {
    authority: AuthoritySnapshotSource,
    credential_id: Uuid,
    secret: Secret,
    evidence: LocalEvidenceVerifier,
}

fn session_material() -> SessionMaterial {
    let store = Arc::new(CredentialStore::new());
    let (credential_id, secret) = store
        .issue(
            household(),
            device(),
            BINDINGS,
            HouseholdKind::Personal,
            &[COMMAND_PROXY_CONNECT],
            3600,
            Utc::now(),
        )
        .unwrap();
    SessionMaterial {
        authority: fixed_authority_source(store, Vec::new()),
        credential_id,
        secret,
        evidence: LocalEvidenceVerifier::new(),
    }
}

struct InspectedFixture {
    origin_addr: SocketAddr,
    origin_root: Vec<u8>,
    inspection: InspectionRuntime,
    inspection_root: Vec<u8>,
    bind_port: u16,
    handshake_timeout_secs: u64,
    max_connections: usize,
    material: SessionMaterial,
}

impl InspectedFixture {
    fn new(
        origin_addr: SocketAddr,
        origin_root: Vec<u8>,
        bind_port: u16,
        handshake_timeout_secs: u64,
        max_connections: usize,
    ) -> Self {
        let inspection_ca = ca();
        let inspection_root = inspection_ca.public_cert_der().to_vec();
        let config = inspect_config(
            origin_addr,
            bind_port,
            handshake_timeout_secs,
            max_connections,
        );
        let inspection = InspectionRuntime::from_signer_test_seam(inspection_ca, &config).unwrap();
        Self {
            origin_addr,
            origin_root,
            inspection,
            inspection_root,
            bind_port,
            handshake_timeout_secs,
            max_connections,
            material: session_material(),
        }
    }

    fn config(&self, bind_port: u16) -> Config {
        inspect_config(
            self.origin_addr,
            bind_port,
            self.handshake_timeout_secs,
            self.max_connections,
        )
    }

    fn auth(&self) -> String {
        basic_auth(self.material.credential_id, self.material.secret.expose())
    }

    /// A fresh personless receipt, issued by the local verifier authority.
    fn evidence_raw(&self) -> String {
        let evidence = SessionEvidence {
            schema: EVIDENCE_SCHEMA,
            session_id: Uuid::new_v4(),
            household_id: household(),
            device_id: device(),
            verified_person: None,
            binding_generation: BINDINGS,
            household_kind: HouseholdKind::Personal,
            audience: SESSION_EVIDENCE_AUDIENCE.to_owned(),
            command: COMMAND_PROXY_CONNECT.to_owned(),
            issued_at: Utc::now() - chrono::Duration::seconds(5),
            expires_at: Utc::now() + chrono::Duration::minutes(10),
            nonce: format!("gen-shutdown-{}", Uuid::new_v4().simple()),
        };
        String::from_utf8(self.material.evidence.issue(&evidence).unwrap()).unwrap()
    }

    async fn start_with_verifier(&self, verifier: Arc<dyn SessionEvidenceVerifier>) -> ProxyServer {
        let runtime = self.inspection.clone();
        let trust = TlsClientConfig::new()
            .with_alpn_http_1()
            .try_with_server_trust_anchors([CertificateDer::from(self.origin_root.clone())])
            .unwrap();
        ProxyServer::start_with_session_auth_test_tls(
            self.config(self.bind_port),
            NoDnsResolver,
            runtime,
            trust,
            self.material.authority.clone(),
            verifier,
        )
        .await
        .expect("managed generation start")
    }

    async fn start(&self) -> ProxyServer {
        self.start_with_verifier(Arc::new(self.material.evidence.clone()))
            .await
    }

    async fn tunnel(
        &self,
        proxy: SocketAddr,
        evidence: Option<&str>,
    ) -> Result<ClientTlsStream<TcpStream>, String> {
        let evidence_field = evidence
            .map(|raw| format!("{SESSION_EVIDENCE_HEADER}: {raw}\r\n"))
            .unwrap_or_default();
        let mut stream = connect(proxy).await;
        let request = format!(
            "CONNECT origin.test:{} HTTP/1.1\r\nHost: origin.test:{}\r\nProxy-Authorization: {}\r\n{evidence_field}\r\n",
            self.origin_addr.port(),
            self.origin_addr.port(),
            self.auth()
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let head = read_head(&mut stream).await;
        if status_line(&head) != 200 {
            return Err(head);
        }
        client_connector(&self.inspection_root)
            .connect(
                ServerName::try_from("origin.test".to_owned()).unwrap(),
                stream,
            )
            .await
            .map_err(|error| format!("client TLS failed: {error}"))
    }
}

fn inner_request(port: u16, path: &str) -> String {
    format!("GET {path} HTTP/1.1\r\nHost: origin.test:{port}\r\n\r\n")
}

/// A local verifier that blocks in the REAL async auth path until released.
/// Not an authority, not an uploader: only a deterministic barrier around
/// `SessionEvidenceVerifier::verify`.
#[derive(Clone)]
struct DelayedVerifier {
    inner: LocalEvidenceVerifier,
    release: Arc<Semaphore>,
    entered: Arc<AtomicUsize>,
}

impl std::fmt::Debug for DelayedVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DelayedVerifier")
            .field("entered", &self.entered.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

impl DelayedVerifier {
    fn new(inner: LocalEvidenceVerifier) -> Self {
        Self {
            inner,
            release: Arc::new(Semaphore::new(0)),
            entered: Arc::new(AtomicUsize::new(0)),
        }
    }

    async fn await_entered(&self) {
        for _ in 0..200 {
            if self.entered.load(Ordering::SeqCst) >= 1 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("auth verifier was never awaited");
    }

    fn release(&self) {
        self.release.add_permits(1);
    }
}

impl SessionEvidenceVerifier for DelayedVerifier {
    fn verify<'a>(
        &'a self,
        raw: &'a [u8],
        now: DateTime<Utc>,
        expected: &'a EvidenceExpectation<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<VerifiedIdentity, EvidenceFailure>> + Send + 'a>> {
        let inner = &self.inner;
        let release = self.release.clone();
        let entered = self.entered.clone();
        Box::pin(async move {
            entered.fetch_add(1, Ordering::SeqCst);
            let permit = tokio::time::timeout(Duration::from_secs(5), release.acquire())
                .await
                .expect("delayed verifier must be released by the test")
                .expect("verifier semaphore available");
            let result = inner.verify(raw, now, expected).await;
            drop(permit);
            result
        })
    }
}

/// Local owned-task stand-in. It is a plain oneshot task attached as
/// `TaskLabel::Sidecar`; nothing is imported from reporting.
fn owned_sidecar() -> (oneshot::Sender<()>, JoinHandle<()>) {
    let (tx, rx) = oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        let _ = rx.await;
    });
    (tx, task)
}

/// CORE MODEL: a bare reserved generation with the two mandatory private
/// handles (Startup + no-overwrite ShutdownDriver) attached while `Starting`.
/// No listener, no facade, no production task is composed here. `abort_on_stop`
/// is false so a deliberately blocked local task is not aborted at stop.
fn core_generation(requested: SocketAddr) -> Arc<Generation> {
    let generation = match Generation::reserve(requested) {
        Ok(generation) => generation,
        Err(_) => panic!("core generation reservation failed"),
    };
    let startup = tokio::spawn(async {});
    if generation
        .attach(TaskLabel::Startup, startup, false)
        .is_err()
    {
        panic!("core startup handle was not retained");
    }
    let signal = generation.gate();
    let shutdown = rama::graceful::Shutdown::new(async move { signal.closed().await });
    let driver = tokio::spawn(async move {
        shutdown.shutdown().await;
    });
    if generation
        .attach(TaskLabel::ShutdownDriver, driver, false)
        .is_err()
    {
        panic!("core shutdown driver handle was not retained");
    }
    generation
}

/// CORE MODEL: attach one local task to a still-Starting generation, then
/// finish startup and request stop. `label` is the single injected task slot.
fn core_with_task(
    requested: SocketAddr,
    label: TaskLabel,
    task: JoinHandle<()>,
) -> Arc<Generation> {
    let generation = core_generation(requested);
    if generation.attach(label, task, false).is_err() {
        panic!("core sidecar handle was not retained");
    }
    generation.finish_startup();
    generation.begin_stop();
    generation
}

/// Drive a core generation to a real private proof so its registry slot is
/// released. A pure `finish_startup` on a bare reservation would yield Failed,
/// so every bare reservation in this file goes through a real proof.
async fn prove_core(generation: &Generation) -> StopProof {
    generation.finish_startup();
    generation.begin_stop();
    match generation.wait_stopped(Duration::from_secs(3)).await {
        StopOutcome::Stopped(proof) => proof,
        _ => panic!("core model must reach Stopped(StopProof)"),
    }
}

fn assert_pending(outcome: StopOutcome, id: Uuid, what: &str) {
    match outcome {
        StopOutcome::Pending {
            generation_id,
            pending,
        } => {
            assert_eq!(generation_id, id);
            assert_eq!(pending.generation_id(), id);
            assert!(pending.unresolved() >= 1, "{what}: no unresolved join");
        }
        _ => panic!("{what}: expected Pending with retained ownership"),
    }
}

// ===========================================================================
// Lifecycle regressions. Success is a private StopProof plus a real socket or
// rebind fact; Pending/Failed keep the generation owned (no forged boolean).
// ===========================================================================

#[tokio::test]
async fn runtime_generation_ids_are_non_nil_and_distinct_from_binding_counter() {
    let _guard = TEST_LOCK.lock().await;
    let origin = KeepAliveOrigin::start().await;
    let echo = EchoOrigin::start().await;
    let config = bootstrap_config(origin.addr, echo.addr, 0, 4);

    let mut first = ProxyServer::start_with(config.clone(), NoDnsResolver)
        .await
        .expect("first proxy start");
    let mut second = ProxyServer::start_with(config, NoDnsResolver)
        .await
        .expect("second proxy start");

    let a = first.generation_id();
    let b = second.generation_id();
    assert_ne!(a, Uuid::nil(), "runtime generation is a non-nil UUID");
    assert_ne!(b, Uuid::nil());
    assert_ne!(a, b, "each generation has its own UUID");
    // The u64 binding counter is a different authority entirely; this test
    // never treats it as a generation id.
    assert_eq!(BINDINGS, 1);

    assert_stopped(
        first.stop_checked(Duration::from_secs(3)).await,
        "first stop",
    );
    assert_stopped(
        second.stop_checked(Duration::from_secs(3)).await,
        "second stop",
    );
}

#[tokio::test]
async fn reservation_is_claimed_before_bind_and_denies_same_address_start() {
    let _guard = TEST_LOCK.lock().await;
    let addr = free_addr();
    // CORE MODEL: reserve first (before any constructor or bind), then attach
    // the mandatory core handles; the facade constructor below must be denied.
    let reserved = core_generation(addr);

    let origin = KeepAliveOrigin::start().await;
    let echo = EchoOrigin::start().await;
    let config = bootstrap_config(origin.addr, echo.addr, addr.port(), 4);
    assert!(
        ProxyServer::start_with(config, NoDnsResolver)
            .await
            .is_err(),
        "constructor must be denied on the reserved address before any bind"
    );

    // No listener exists on an address that is only reserved.
    match tokio::time::timeout(Duration::from_millis(200), TcpStream::connect(addr)).await {
        Err(_) => {}
        Ok(Ok(_stream)) => panic!("a socket was bound without owning the reservation"),
        Ok(Err(_)) => {}
    }

    let proof = prove_core(&reserved).await;
    assert_eq!(proof.generation_id(), reserved.id());
    drop(reserved);

    let mut proxy = ProxyServer::start_with(
        bootstrap_config(origin.addr, echo.addr, addr.port(), 4),
        NoDnsResolver,
    )
    .await
    .expect("rebind after the reservation is released");
    assert_eq!(proxy.bind_addr(), addr);
    assert_stopped(
        proxy.stop_checked(Duration::from_secs(3)).await,
        "rebound stop",
    );
}

#[tokio::test]
async fn requested_port_zero_reservations_are_independent() {
    let _guard = TEST_LOCK.lock().await;
    let zero: SocketAddr = "127.0.0.1:0".parse().unwrap();
    // CORE MODEL: requested port 0 is not a concrete slot; two independent
    // reservations must both succeed and stay independent.
    let a = core_generation(zero);
    let b = core_generation(zero);
    assert_ne!(a.id(), b.id());
    assert!(!a.gate().is_closed());
    assert!(!b.gate().is_closed());
    assert!(a.gate().admit(), "an open gate admits new work");
    assert!(b.gate().admit());

    let proof_a = prove_core(&a).await;
    let proof_b = prove_core(&b).await;
    assert_eq!(proof_a.generation_id(), a.id());
    assert_eq!(proof_b.generation_id(), b.id());
}

#[tokio::test]
async fn ordinary_http_keepalive_stop_closes_socket_and_joins_owned_tasks() {
    let _guard = TEST_LOCK.lock().await;
    let origin = KeepAliveOrigin::start().await;
    let echo = EchoOrigin::start().await;
    let mut proxy = ProxyServer::start_with(
        bootstrap_config(origin.addr, echo.addr, 0, 8),
        NoDnsResolver,
    )
    .await
    .expect("proxy start");

    let mut client = connect(proxy.bind_addr()).await;
    send(
        &mut client,
        &format!(
            "GET http://origin.test:{}/ HTTP/1.1\r\nHost: origin.test:{}\r\nProxy-Authorization: {GOOD_AUTH}\r\n\r\n",
            origin.port(),
            origin.port()
        ),
    )
    .await;
    assert_eq!(status_line(&read_head(&mut client).await), 200);
    assert_eq!(origin.connections(), 1, "one real HTTP forward");
    assert!(
        tokio::time::timeout(Duration::from_millis(120), client.read(&mut [0u8; 1]))
            .await
            .is_err(),
        "the keepalive socket must be open before stop"
    );

    assert_stopped(
        proxy.stop_checked(Duration::from_secs(3)).await,
        "keepalive stop",
    );
    assert!(proxy.generation().gate().is_closed());
    assert_closed(&mut client, "ongoing keepalive connection").await;
}

#[tokio::test]
async fn opaque_connect_live_tunnel_stop_closes_socket_and_joins_owned_tasks() {
    let _guard = TEST_LOCK.lock().await;
    let origin = KeepAliveOrigin::start().await;
    let echo = EchoOrigin::start().await;
    let mut proxy = ProxyServer::start_with(
        bootstrap_config(origin.addr, echo.addr, 0, 8),
        NoDnsResolver,
    )
    .await
    .expect("proxy start");

    let mut client = connect(proxy.bind_addr()).await;
    send(
        &mut client,
        &format!(
            "CONNECT echo.test:{} HTTP/1.1\r\nHost: echo.test:{}\r\nProxy-Authorization: {GOOD_AUTH}\r\n\r\n",
            echo.addr.port(),
            echo.addr.port()
        ),
    )
    .await;
    assert_eq!(status_line(&read_head(&mut client).await), 200);
    assert_eq!(echo.connections(), 1, "eager upstream dial before 200");
    client.write_all(b"live-tunnel").await.unwrap();
    let mut reply = [0u8; 11];
    tokio::time::timeout(Duration::from_secs(3), client.read_exact(&mut reply))
        .await
        .expect("live tunnel read")
        .expect("live tunnel echo");
    assert_eq!(&reply, b"live-tunnel");

    assert_stopped(
        proxy.stop_checked(Duration::from_secs(3)).await,
        "opaque tunnel stop",
    );
    assert!(proxy.generation().gate().is_closed());
    assert_closed(&mut client, "live opaque CONNECT tunnel").await;
}

#[tokio::test]
async fn managed_personless_inspected_tunnel_stop_closes_socket_and_joins() {
    let _guard = TEST_LOCK.lock().await;
    let origin_ca = ca();
    let origin = TlsOrigin::start(&origin_ca, "origin.test").await;
    let fixture =
        InspectedFixture::new(origin.addr, origin_ca.public_cert_der().to_vec(), 0, 30, 8);
    let mut proxy = fixture.start().await;
    let id = proxy.generation_id();

    let mut tls = fixture
        .tunnel(proxy.bind_addr(), None)
        .await
        .expect("inspected leaf verifies for the local personless credential");
    let response = send_inner(&mut tls, &inner_request(origin.port(), "/allowed")).await;
    assert_eq!(status_line(&response), 200, "{response}");
    assert_eq!(origin.http_hits(), 1, "one decrypted origin request");
    let snapshot = proxy.observations().snapshot(Utc::now());
    assert!(
        snapshot
            .events
            .iter()
            .all(|event| event.verified_person_id.is_none()),
        "no verified person is fabricated from a personless local receipt"
    );

    assert_stopped(
        proxy.stop_checked(Duration::from_secs(3)).await,
        "inspected tunnel stop",
    );
    assert!(proxy.generation().gate().is_closed());
    assert_closed(&mut tls, "inspected TLS tunnel").await;
    let _ = id;
}

#[tokio::test]
async fn stop_cancels_stalled_downstream_tls_handshake_and_allows_rebind() {
    let _guard = TEST_LOCK.lock().await;
    let origin_ca = ca();
    let origin = TlsOrigin::start(&origin_ca, "origin.test").await;
    let port = free_addr().port();
    // 30s handshake budget vs a 400ms stop budget: only cancellation can win.
    let fixture = InspectedFixture::new(
        origin.addr,
        origin_ca.public_cert_der().to_vec(),
        port,
        30,
        1,
    );
    let mut proxy = fixture.start().await;

    // CONNECT completes, then the client deliberately sends no ClientHello.
    let mut stalled = connect(proxy.bind_addr()).await;
    send(
        &mut stalled,
        &format!(
            "CONNECT origin.test:{} HTTP/1.1\r\nHost: origin.test:{}\r\nProxy-Authorization: {}\r\n\r\n",
            origin.port(),
            origin.port(),
            fixture.auth()
        ),
    )
    .await;
    assert_eq!(status_line(&read_head(&mut stalled).await), 200);
    assert_eq!(origin.accepts(), 1);

    proxy.begin_stop();
    assert!(proxy.generation().gate().is_closed());
    assert_stopped(
        proxy.stop_checked(Duration::from_millis(400)).await,
        "stalled downstream handshake stop",
    );
    assert_closed(&mut stalled, "stalled downstream handshake socket").await;

    // The surviving control path can bind a fresh generation on the SAME port.
    let bound = proxy.bind_addr();
    let mut next = fixture.start().await;
    assert_eq!(next.bind_addr(), bound);
    let mut tls = fixture
        .tunnel(next.bind_addr(), None)
        .await
        .expect("rebound generation serves a fresh inspected tunnel");
    assert_eq!(
        status_line(&send_inner(&mut tls, &inner_request(origin.port(), "/allowed")).await),
        200
    );
    assert_stopped(
        next.stop_checked(Duration::from_secs(3)).await,
        "rebound stop",
    );
}

#[tokio::test]
async fn stop_cancels_stalled_upstream_tls_handshake_with_long_timeout() {
    let _guard = TEST_LOCK.lock().await;
    let mut stall = StallTlsOrigin::start().await;
    let origin_ca = ca(); // trust anchor only; the origin never answers
                          // Concrete bind port so the post-stop rebind proves the exact address.
    let port = free_addr().port();
    let fixture = InspectedFixture::new(
        stall.addr,
        origin_ca.public_cert_der().to_vec(),
        port,
        30,
        1,
    );
    let mut proxy = fixture.start().await;

    let mut client = connect(proxy.bind_addr()).await;
    send(
        &mut client,
        &format!(
            "CONNECT origin.test:{} HTTP/1.1\r\nHost: origin.test:{}\r\nProxy-Authorization: {}\r\n\r\n",
            stall.addr.port(),
            stall.addr.port(),
            fixture.auth()
        ),
    )
    .await;
    // Deterministic barrier: the upstream socket really was dialled and no
    // ServerHello was ever written before stop begins.
    stall.await_accept().await;
    assert_eq!(stall.connections(), 1);

    assert_stopped(
        proxy.stop_checked(Duration::from_millis(400)).await,
        "stalled upstream handshake stop",
    );
    assert_closed(&mut client, "stalled upstream handshake socket").await;

    // No 200 was ever emitted; the handshake was cancelled, not expired.
    let bound = proxy.bind_addr();
    let mut next = fixture.start().await;
    assert_eq!(next.bind_addr(), bound);
    assert_stopped(
        next.stop_checked(Duration::from_secs(3)).await,
        "rebound stop after upstream stall",
    );
}

#[tokio::test]
async fn bounded_sidecar_timeout_yields_pending_retains_and_blocks_rebind() {
    let _guard = TEST_LOCK.lock().await;
    let addr = free_addr();
    // CORE MODEL (not a real proxy): a running facade has already finished
    // startup, so an injected sidecar is legal only on a reserved Starting core.
    // The registry reservation and the retained join are real; there is no
    // listener here, so there is no socket EOF assertion in this case.
    let (release, sidecar) = owned_sidecar();
    let generation = core_with_task(addr, TaskLabel::Sidecar, sidecar);
    let id = generation.id();
    assert!(generation.gate().is_closed());

    let outcome = generation.wait_stopped(Duration::from_millis(80)).await;
    assert_pending(outcome, id, "bounded sidecar timeout");
    assert!(
        Generation::reserve(addr).is_err(),
        "a pending generation keeps its bind reservation"
    );

    release.send(()).unwrap();
    match generation.wait_stopped(Duration::from_secs(3)).await {
        StopOutcome::Stopped(proof) => {
            assert_eq!(proof.generation_id(), id);
            assert_eq!(proof.startup_join(), Some(JoinOutcome::Ok));
            assert_eq!(proof.sidecar_join(), Some(JoinOutcome::Ok));
            assert_eq!(proof.listener_join(), None, "core model has no listener");
        }
        _ => panic!("retry after sidecar release must prove Stopped"),
    }

    // Once proved stopped the registry slot is free again.
    let freed = core_generation(addr);
    let _ = prove_core(&freed).await;
}

#[tokio::test]
async fn dropped_unpolled_wait_keeps_generation_active_and_ownership() {
    let _guard = TEST_LOCK.lock().await;
    let origin = KeepAliveOrigin::start().await;
    let echo = EchoOrigin::start().await;
    let addr = free_addr();
    let mut proxy = ProxyServer::start_with(
        bootstrap_config(origin.addr, echo.addr, addr.port(), 8),
        NoDnsResolver,
    )
    .await
    .expect("proxy start");
    let id = proxy.generation_id();

    let mut client = connect(proxy.bind_addr()).await;
    send(
        &mut client,
        &format!(
            "GET http://origin.test:{}/ HTTP/1.1\r\nHost: origin.test:{}\r\nProxy-Authorization: {GOOD_AUTH}\r\n\r\n",
            origin.port(),
            origin.port()
        ),
    )
    .await;
    assert_eq!(status_line(&read_head(&mut client).await), 200);

    // Never polled: begin_stop must not have run, so admission stays open and
    // no owned join can have been consumed by the dropped future.
    let unpolled = proxy.stop_checked(Duration::from_secs(3));
    drop(unpolled);
    assert!(!proxy.generation().gate().is_closed());
    assert!(
        Generation::reserve(addr).is_err(),
        "ownership survives a dropped, unpolled wait"
    );
    let mut still_live = connect(proxy.bind_addr()).await;
    send(
        &mut still_live,
        &format!(
            "GET http://origin.test:{}/ HTTP/1.1\r\nHost: origin.test:{}\r\nProxy-Authorization: {GOOD_AUTH}\r\n\r\n",
            origin.port(),
            origin.port()
        ),
    )
    .await;
    assert_eq!(status_line(&read_head(&mut still_live).await), 200);

    assert_stopped(
        proxy.stop_checked(Duration::from_secs(3)).await,
        "fresh stop after drop",
    );
    assert_closed(&mut client, "socket after a dropped wait").await;
    assert_closed(&mut still_live, "second socket after a dropped wait").await;
    let _ = id;
}

#[tokio::test]
async fn caller_cancelled_wait_retains_ownership_and_resumes_on_retry() {
    let _guard = TEST_LOCK.lock().await;
    let addr = free_addr();
    // CORE MODEL: the outer timeout cancels only the borrowed waiter.
    let (release, sidecar) = owned_sidecar();
    let generation = core_with_task(addr, TaskLabel::Sidecar, sidecar);
    let id = generation.id();

    let cancelled = tokio::time::timeout(
        Duration::from_millis(80),
        generation.wait_stopped(Duration::from_secs(3)),
    )
    .await;
    assert!(
        cancelled.is_err(),
        "outer caller timeout must cancel the wait"
    );
    assert!(generation.gate().is_closed());
    assert!(
        Generation::reserve(addr).is_err(),
        "caller cancellation must not disown a pending generation"
    );

    release.send(()).unwrap();
    match generation.wait_stopped(Duration::from_secs(3)).await {
        StopOutcome::Stopped(proof) => {
            assert_eq!(proof.generation_id(), id);
            assert_eq!(proof.sidecar_join(), Some(JoinOutcome::Ok));
        }
        _ => panic!("retry after caller cancellation must resume from cached joins"),
    }
}

#[tokio::test]
async fn retained_pruner_join_survives_caller_cancellation() {
    let _guard = TEST_LOCK.lock().await;
    // CORE MODEL: the blocked local task occupies the single Pruner slot. This
    // proves a retained pruner handle survives a cancelled waiter and is joined
    // exactly once on retry; no reporting pruner is composed or imported.
    let (release, pruner) = owned_sidecar();
    let generation = core_with_task(free_addr(), TaskLabel::Pruner, pruner);

    let cancelled = tokio::time::timeout(
        Duration::from_millis(80),
        generation.wait_stopped(Duration::from_secs(3)),
    )
    .await;
    assert!(
        cancelled.is_err(),
        "caller cancelled while the pruner was held"
    );

    release.send(()).unwrap();
    match generation.wait_stopped(Duration::from_secs(3)).await {
        StopOutcome::Stopped(proof) => {
            assert_eq!(
                proof.pruner_join(),
                Some(JoinOutcome::Ok),
                "the retained pruner join is in the private proof"
            );
            assert_eq!(proof.sidecar_join(), None);
        }
        _ => panic!("pruner join must resume after caller cancellation"),
    }
}

#[tokio::test]
async fn borrowed_stop_wait_is_resumable_after_budget_elapses() {
    let _guard = TEST_LOCK.lock().await;
    // CORE MODEL: the no-overwrite ShutdownDriver handle is retained from
    // reservation, and the waiter only borrows it. An elapsed budget cannot
    // consume the driver or the sidecar, so the same generation resumes.
    let (release, sidecar) = owned_sidecar();
    let generation = core_with_task(free_addr(), TaskLabel::Sidecar, sidecar);
    let id = generation.id();

    let outcome = generation.wait_stopped(Duration::from_millis(80)).await;
    assert_pending(outcome, id, "elapsed borrowed budget");
    assert!(generation.gate().is_closed());

    release.send(()).unwrap();
    match generation.wait_stopped(Duration::from_secs(3)).await {
        StopOutcome::Stopped(proof) => {
            assert_eq!(proof.generation_id(), id);
            assert_eq!(proof.sidecar_join(), Some(JoinOutcome::Ok));
            // A proof is impossible without the driver's normal join; this
            // assertion is the public-visible consequence of that private rule.
        }
        _ => panic!("borrowed wait must resume after the budget elapsed"),
    }
}

#[tokio::test]
async fn panicking_sidecar_yields_failed_and_retains_generation() {
    let _guard = TEST_LOCK.lock().await;
    let addr = free_addr();
    // CORE MODEL: the panicking task is a local stand-in, never the uploader.
    // abort_on_stop is false so the panic (not our abort) is the join outcome.
    let generation = core_generation(addr);
    let panicking = tokio::spawn(async { panic!("expected local sidecar panic") });
    if generation
        .attach(TaskLabel::Sidecar, panicking, false)
        .is_err()
    {
        panic!("panicking local task was not retained");
    }
    generation.finish_startup();
    generation.begin_stop();

    match generation.wait_stopped(Duration::from_secs(3)).await {
        StopOutcome::Failed {
            generation_id,
            failure,
            ..
        } => {
            assert_eq!(generation_id, generation.id());
            assert_eq!(failure, FailureCode::TaskFailed);
        }
        _ => panic!("a panicking owned sidecar must yield Failed, never Stopped"),
    }
    assert!(generation.gate().is_closed());
    assert!(
        Generation::reserve(addr).is_err(),
        "a Failed generation keeps its reservation and its unresolved handle"
    );
}

#[tokio::test]
async fn control_verifier_stays_live_after_a_pending_generation() {
    let _guard = TEST_LOCK.lock().await;
    let origin_ca = ca();
    let origin = TlsOrigin::start(&origin_ca, "origin.test").await;
    let fixture =
        InspectedFixture::new(origin.addr, origin_ca.public_cert_der().to_vec(), 0, 30, 8);

    // CORE MODEL: only the generation is pending; the authority/verifier are
    // fixture-owned and outside that cancellation domain by construction.
    let (release, sidecar) = owned_sidecar();
    let generation = core_with_task(free_addr(), TaskLabel::Sidecar, sidecar);
    let outcome = generation.wait_stopped(Duration::from_millis(80)).await;
    assert_pending(outcome, generation.id(), "control liveness pending");

    // The verifier and authority live OUTSIDE the generation cancellation
    // domain: they still answer after the generation is pending.
    let raw = fixture.evidence_raw().into_bytes();
    let verified = fixture
        .material
        .evidence
        .verify(
            &raw,
            Utc::now(),
            &EvidenceExpectation {
                household_id: household(),
                device_id: device(),
                credential_id: fixture.material.credential_id,
                generation: BINDINGS,
                household_kind: HouseholdKind::Personal,
                command: COMMAND_PROXY_CONNECT,
                assignments: &[],
            },
        )
        .await;
    assert!(
        verified.is_ok(),
        "control verifier survived a pending generation"
    );
    assert!(
        (fixture.material.authority)().is_some(),
        "control authority snapshot survived a pending generation"
    );

    release.send(()).unwrap();
    match generation.wait_stopped(Duration::from_secs(3)).await {
        StopOutcome::Stopped(proof) => {
            assert_eq!(proof.sidecar_join(), Some(JoinOutcome::Ok));
        }
        _ => panic!("stop after control-liveness check must prove Stopped"),
    }
}

#[tokio::test]
async fn closed_admission_while_async_auth_awaits_prevents_any_egress() {
    let _guard = TEST_LOCK.lock().await;
    let origin_ca = ca();
    let origin = TlsOrigin::start(&origin_ca, "origin.test").await;
    let fixture =
        InspectedFixture::new(origin.addr, origin_ca.public_cert_der().to_vec(), 0, 30, 8);
    let delayed = DelayedVerifier::new(fixture.material.evidence.clone());
    let mut proxy = fixture.start_with_verifier(Arc::new(delayed.clone())).await;

    // Evidence forces the real async auth await on this CONNECT. Stop is
    // requested while that verifier is genuinely blocked.
    let mut client = connect(proxy.bind_addr()).await;
    let raw = fixture.evidence_raw();
    send(
        &mut client,
        &format!(
            "CONNECT origin.test:{} HTTP/1.1\r\nHost: origin.test:{}\r\nProxy-Authorization: {}\r\n{SESSION_EVIDENCE_HEADER}: {raw}\r\n\r\n",
            origin.port(),
            origin.port(),
            fixture.auth()
        ),
    )
    .await;
    delayed.await_entered().await;
    assert_eq!(delayed.entered.load(Ordering::SeqCst), 1);

    proxy.begin_stop();
    assert!(proxy.generation().gate().is_closed());
    delayed.release();
    let mut response = Vec::new();
    let _ = tokio::time::timeout(
        Duration::from_secs(3),
        (&mut client).take(16 * 1024).read_to_end(&mut response),
    )
    .await
    .expect("stopped connection must finish");
    let head = String::from_utf8_lossy(&response);
    // Whole-connection cancellation may close before the post-auth 503 is
    // written. Neither response shape can admit this blocked request.
    assert!(
        head.is_empty() || status_line(&head) == 503,
        "stopped authentication must close or deny: {head}"
    );
    assert_eq!(
        origin.accepts(),
        0,
        "no upstream dial after admission closed"
    );
    assert_eq!(origin.http_hits(), 0);

    assert_stopped(
        proxy.stop_checked(Duration::from_secs(3)).await,
        "stop after post-auth denial",
    );
}

#[tokio::test]
async fn inner_request_on_existing_tunnel_is_denied_after_gate_close() {
    let _guard = TEST_LOCK.lock().await;
    let origin_ca = ca();
    let origin = TlsOrigin::start(&origin_ca, "origin.test").await;
    let fixture =
        InspectedFixture::new(origin.addr, origin_ca.public_cert_der().to_vec(), 0, 30, 8);
    let mut proxy = fixture.start().await;

    let mut tls = fixture
        .tunnel(proxy.bind_addr(), None)
        .await
        .expect("inspected tunnel");
    let first = send_inner(&mut tls, &inner_request(origin.port(), "/allowed")).await;
    assert_eq!(status_line(&first), 200, "{first}");
    assert_eq!(origin.http_hits(), 1);

    proxy.begin_stop();
    assert!(proxy.generation().gate().is_closed());
    // A second inner request on the SAME tunnel must recheck the gate: ignore
    // write errors because stop may close the socket before the write lands.
    let _ = tls
        .write_all(inner_request(origin.port(), "/allowed").as_bytes())
        .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        origin.http_hits(),
        1,
        "no new origin request after the generation gate closed"
    );

    assert_stopped(
        proxy.stop_checked(Duration::from_secs(3)).await,
        "stop with an existing inspected tunnel",
    );
}

#[tokio::test]
async fn stopped_generation_rebinds_exact_address_and_serves_new_traffic() {
    let _guard = TEST_LOCK.lock().await;
    let origin = KeepAliveOrigin::start().await;
    let echo = EchoOrigin::start().await;
    let addr = free_addr();
    let config = bootstrap_config(origin.addr, echo.addr, addr.port(), 8);
    let mut first = ProxyServer::start_with(config.clone(), NoDnsResolver)
        .await
        .expect("first proxy start");

    // A running facade is already Finished, so this real-proxy case injects
    // no sidecar (a late attach would fail closed and force Failed). The real
    // sidecar join is asserted in the CORE MODEL cases 9 and 13 instead.

    let mut client = connect(first.bind_addr()).await;
    send(
        &mut client,
        &format!(
            "GET http://origin.test:{}/ HTTP/1.1\r\nHost: origin.test:{}\r\nProxy-Authorization: {GOOD_AUTH}\r\n\r\n",
            origin.port(),
            origin.port()
        ),
    )
    .await;
    assert_eq!(status_line(&read_head(&mut client).await), 200);
    assert_eq!(origin.connections(), 1);

    assert_stopped(
        first.stop_checked(Duration::from_secs(3)).await,
        "first stop before rebind",
    );
    assert_closed(&mut client, "socket before listener rebind").await;
    let bound = first.bind_addr();

    let mut next = ProxyServer::start_with(config, NoDnsResolver)
        .await
        .expect("rebind the exact same listener address");
    assert_eq!(next.bind_addr(), bound);
    let mut client2 = connect(next.bind_addr()).await;
    send(
        &mut client2,
        &format!(
            "GET http://origin.test:{}/ HTTP/1.1\r\nHost: origin.test:{}\r\nProxy-Authorization: {GOOD_AUTH}\r\n\r\n",
            origin.port(),
            origin.port()
        ),
    )
    .await;
    assert_eq!(status_line(&read_head(&mut client2).await), 200);
    assert_eq!(
        origin.connections(),
        2,
        "rebound generation served real traffic"
    );

    assert_stopped(
        next.stop_checked(Duration::from_secs(3)).await,
        "rebound stop",
    );
    assert_closed(&mut client2, "socket after rebound stop").await;
}

/// Actual constructor cancellation after resources have persistent ownership.
#[tokio::test]
async fn cancelled_startup_retains_reservation_until_driver_and_startup_join() {
    let _guard = TEST_LOCK.lock().await;
    let origin = KeepAliveOrigin::start().await;
    let echo = EchoOrigin::start().await;
    let addr = free_addr();
    let config = bootstrap_config(origin.addr, echo.addr, addr.port(), 4);
    let (entered_tx, entered_rx) = oneshot::channel();
    let (proceed_tx, proceed_rx) = oneshot::channel();
    let caller = tokio::spawn(ProxyServer::start_with_startup_pause(
        config.clone(),
        NoDnsResolver,
        crate::server::StartupPause {
            entered: entered_tx,
            proceed: proceed_rx,
        },
    ));
    let generation = tokio::time::timeout(Duration::from_secs(3), entered_rx)
        .await
        .expect("startup barrier timeout")
        .expect("startup owner exists");
    assert!(Generation::reserve(addr).is_err());
    let mut cleanup = generation.cleanup_receiver();
    caller.abort();
    match caller.await {
        Err(error) => assert!(error.is_cancelled()),
        Ok(_) => panic!("constructor caller was not cancelled"),
    }
    assert!(generation.gate().is_closed());
    // The process cleanup owner may already have legitimately released it.
    drop(proceed_tx);
    drop(generation);
    let proof = observe_cleanup(&mut cleanup).await;
    assert_eq!(proof.startup_join(), Some(JoinOutcome::Ok));
    assert_eq!(proof.listener_join(), None, "barrier is before bind");
    let mut next = ProxyServer::start_with(config, NoDnsResolver)
        .await
        .unwrap();
    assert_eq!(next.bind_addr(), addr);
    assert_stopped(
        next.stop_checked(Duration::from_secs(3)).await,
        "recovery after cancelled startup",
    );
}

#[tokio::test]
async fn shutdown_driver_is_joined_outside_its_tracked_guard_domain() {
    let _guard = TEST_LOCK.lock().await;
    let generation = Generation::reserve("127.0.0.1:0".parse().unwrap()).unwrap();
    let signal = generation.gate();
    let shutdown = rama::graceful::Shutdown::new(async move { signal.closed().await });
    let tracked_guard = shutdown.guard();
    let driver = tokio::spawn(async move {
        shutdown.shutdown().await;
    });
    generation
        .attach(TaskLabel::Startup, tokio::spawn(async {}), false)
        .unwrap();
    generation
        .attach(TaskLabel::ShutdownDriver, driver, false)
        .unwrap();
    generation.finish_startup();
    generation.begin_stop();
    assert_pending(
        generation.wait_stopped(Duration::from_millis(80)).await,
        generation.id(),
        "guard remains tracked",
    );
    drop(tracked_guard);
    let proof = prove_core(&generation).await;
    assert_eq!(proof.startup_join(), Some(JoinOutcome::Ok));
    // If the driver retained a guard in its own domain this would remain pending.
}

#[tokio::test]
async fn real_pruner_abort_join_is_cached_across_cancelled_wait() {
    let _guard = TEST_LOCK.lock().await;
    let generation = core_generation("127.0.0.1:0".parse().unwrap());
    let observations = crate::observations::ProxyObservations::new(60);
    let pruner = observations.start_pruner().into_task();
    generation.attach(TaskLabel::Pruner, pruner, true).unwrap();
    let (release, sidecar) = owned_sidecar();
    generation
        .attach(TaskLabel::Sidecar, sidecar, false)
        .unwrap();
    generation.finish_startup();
    generation.begin_stop();
    assert!(tokio::time::timeout(
        Duration::from_millis(80),
        generation.wait_stopped(Duration::from_secs(3))
    )
    .await
    .is_err());
    assert!(generation.gate().is_closed());
    release.send(()).unwrap();
    match generation.wait_stopped(Duration::from_secs(3)).await {
        StopOutcome::Stopped(proof) => {
            assert_eq!(proof.pruner_join(), Some(JoinOutcome::Cancelled));
            assert_eq!(proof.sidecar_join(), Some(JoinOutcome::Ok));
        }
        other => panic!("retained real pruner join was not proved: {other:?}"),
    }
}

/// Observes process-owned cleanup; this receiver cannot poll task joins or
/// release a reservation itself and owns no generation/driver/executor.
async fn observe_cleanup(rx: &mut watch::Receiver<StopOutcome>) -> StopProof {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let outcome = rx.borrow().clone();
            match outcome {
                StopOutcome::Stopped(proof) => return proof,
                StopOutcome::Failed { failure, .. } => panic!("cleanup failed: {failure:?}"),
                StopOutcome::Pending { .. } => {}
            }
            rx.changed()
                .await
                .expect("process cleanup owner remains present");
        }
    })
    .await
    .expect("process cleanup timeout")
}

#[tokio::test]
async fn failed_bind_is_cleaned_by_process_owner_and_same_address_retries() {
    let _guard = TEST_LOCK.lock().await;
    let origin = KeepAliveOrigin::start().await;
    let echo = EchoOrigin::start().await;
    let blocker = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = blocker.local_addr().unwrap();
    let config = bootstrap_config(origin.addr, echo.addr, addr.port(), 4);
    let (entered_tx, entered_rx) = oneshot::channel();
    let (proceed_tx, proceed_rx) = oneshot::channel();
    let caller = tokio::spawn(ProxyServer::start_with_startup_pause(
        config.clone(),
        NoDnsResolver,
        crate::server::StartupPause {
            entered: entered_tx,
            proceed: proceed_rx,
        },
    ));
    let generation = entered_rx.await.unwrap();
    let mut cleanup = generation.cleanup_receiver();
    assert!(Generation::address_owned(addr));
    drop(generation);
    proceed_tx.send(()).unwrap();
    assert!(
        caller.await.unwrap().is_err(),
        "real occupied bind must fail"
    );
    let proof = observe_cleanup(&mut cleanup).await;
    assert_eq!(proof.startup_join(), Some(JoinOutcome::Ok));
    assert_eq!(proof.listener_join(), None);
    assert!(!Generation::address_owned(addr));
    drop(blocker);
    let mut next = ProxyServer::start_with(config, NoDnsResolver)
        .await
        .unwrap();
    assert_eq!(next.bind_addr(), addr);
    assert_stopped(
        next.stop_checked(Duration::from_secs(3)).await,
        "retry after failed bind",
    );
}

#[tokio::test]
async fn consuming_pending_stop_continues_process_cleanup_and_releases_slot() {
    let _guard = TEST_LOCK.lock().await;
    let origin = KeepAliveOrigin::start().await;
    let echo = EchoOrigin::start().await;
    let addr = free_addr();
    let config = bootstrap_config(origin.addr, echo.addr, addr.port(), 4);
    let (release, sidecar) = owned_sidecar();
    let proxy = ProxyServer::start_with_owned_sidecar(config.clone(), NoDnsResolver, sidecar)
        .await
        .unwrap();
    let mut cleanup = proxy.generation().cleanup_receiver();
    // The sidecar cannot finish until released, so consuming stop necessarily
    // reaches its public bounded Pending path; its facade is then gone.
    tokio::time::timeout(Duration::from_secs(4), proxy.stop())
        .await
        .unwrap();
    assert!(Generation::address_owned(addr));
    assert!(matches!(*cleanup.borrow(), StopOutcome::Pending { .. }));
    release.send(()).unwrap();
    let proof = observe_cleanup(&mut cleanup).await;
    assert_eq!(proof.sidecar_join(), Some(JoinOutcome::Ok));
    assert!(!Generation::address_owned(addr));
    let mut next = ProxyServer::start_with(config, NoDnsResolver)
        .await
        .unwrap();
    assert_stopped(
        next.stop_checked(Duration::from_secs(3)).await,
        "retry after consuming pending stop",
    );
}

fn retained_event(path: &str) -> crate::observations::HttpObservation {
    crate::observations::HttpObservation {
        event_id: Uuid::new_v4(),
        at: Utc::now(),
        household_id: household(),
        device_id: device(),
        credential_id: client_id(),
        verified_person_id: None,
        visibility: crate::observations::HttpVisibility::PlainHttp,
        method: "GET".into(),
        origin: "http://origin.test".into(),
        path: path.into(),
        allowed: true,
        reason_code: "rule_allow".into(),
        filter_source: None,
        response_status: Some(200),
        policy_revision: 1,
    }
}

#[tokio::test]
async fn expiry_runs_during_pending_cleanup_then_final_discard_seals_retained_clone() {
    let _guard = TEST_LOCK.lock().await;
    // CORE MODEL: a real expiry task/store and a barrier-held possible producer.
    let generation = core_generation(free_addr());
    let observations = crate::observations::ProxyObservations::new(1);
    generation.own_observations(observations.clone()).unwrap();
    generation
        .attach(
            TaskLabel::Pruner,
            observations.start_pruner().into_task(),
            true,
        )
        .unwrap();
    let (release, producer) = owned_sidecar();
    generation
        .attach(TaskLabel::Sidecar, producer, false)
        .unwrap();
    observations.record(retained_event("/expires"), Utc::now());
    assert_eq!(observations.retained_record_count(), 1);
    let mut cleanup = generation.cleanup_receiver();
    generation.finish_startup();
    generation.begin_stop();
    drop(generation);
    // Inspect raw retained state, without snapshot's lazy purge. The actual
    // process-owned pruner must remove the event while the producer stays held.
    tokio::time::timeout(Duration::from_secs(4), async {
        while observations.retained_record_count() != 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("idle expiry during pending cleanup");
    assert!(observations.snapshot(Utc::now()).expired_events >= 1);
    assert!(matches!(*cleanup.borrow(), StopOutcome::Pending { .. }));
    observations.record(retained_event("/final-discard"), Utc::now());
    assert_eq!(observations.retained_record_count(), 1);
    release.send(()).unwrap();
    let proof = observe_cleanup(&mut cleanup).await;
    assert_eq!(proof.pruner_join(), Some(JoinOutcome::Cancelled));
    assert_eq!(observations.retained_record_count(), 0);
    observations.record(retained_event("/late-producer"), Utc::now());
    assert_eq!(
        observations.retained_record_count(),
        0,
        "final store cannot be repopulated"
    );
}

#[tokio::test]
async fn dropped_public_facade_finalizes_observations_without_caller_wait() {
    let _guard = TEST_LOCK.lock().await;
    let origin = KeepAliveOrigin::start().await;
    let echo = EchoOrigin::start().await;
    let addr = free_addr();
    let proxy = ProxyServer::start_with(
        bootstrap_config(origin.addr, echo.addr, addr.port(), 4),
        NoDnsResolver,
    )
    .await
    .unwrap();
    let observations = proxy.observations();
    let mut cleanup = proxy.generation().cleanup_receiver();
    let mut client = connect(proxy.bind_addr()).await;
    send(&mut client, &format!("GET http://origin.test:{}/ HTTP/1.1\r\nHost: origin.test:{}\r\nProxy-Authorization: {GOOD_AUTH}\r\n\r\n", origin.port(), origin.port())).await;
    assert_eq!(status_line(&read_head(&mut client).await), 200);
    assert_eq!(observations.retained_record_count(), 1);
    drop(proxy);
    let proof = observe_cleanup(&mut cleanup).await;
    assert_eq!(proof.listener_join(), Some(JoinOutcome::Ok));
    assert_eq!(proof.pruner_join(), Some(JoinOutcome::Cancelled));
    assert_eq!(observations.retained_record_count(), 0);
    assert!(!Generation::address_owned(addr));
    assert_closed(&mut client, "abandoned facade socket").await;
}
