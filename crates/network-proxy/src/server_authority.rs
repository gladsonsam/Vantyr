//! Opt-in server-backed authority for centrally issued proxy credentials.
//!
//! Worker half of the proxy session credential authority contract.
//! Nothing here is constructed unless the operator explicitly opts in with
//! `--server-auth`; the ordinary bootstrap-only path is untouched.
//!
//! - [`RemoteCredentialStore`] pulls a hash-only authoritative credential set
//!   from the server over a scoped worker Bearer and publishes one immutable
//!   [`AuthoritySnapshot`] (credentials + assignments + sync clock together).
//!   Each authorization selects exactly one generation, so a concurrent sync
//!   cannot split the credential and assignment halves.
//! - [`HttpEvidenceVerifier`] implements the accepted [`SessionEvidenceVerifier`]
//!   trait asynchronously, calls the scoped server introspection endpoint for
//!   each receipt (single-use, consumed server-side), then applies the same
//!   local scope, credential and assignment checks as the in-memory verifier.
//!   It never trusts a central claim that is not bound to the presented
//!   evidence digest and the authenticated credential identifier.
//!
//! All authority IO uses Rama's maintained asynchronous HTTP client directly
//! on the caller's Tokio runtime. There is no helper thread, no blocking
//! `recv`, and no unbounded queue: concurrency is admitted by a semaphore,
//! response bytes are capped *while they are read*, and one total deadline
//! covers request, response headers and body. Production constructors require
//! an `https://` base URL; explicit test constructors permit only literal
//! loopback HTTP without changing host CA trust.

use std::fmt;
use std::future::Future;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use chrono::{DateTime, Utc};
use rama::error::extra::OpaqueError;
use rama::error::BoxError;
use rama::graceful::WeakScope;
use rama::http::body::util::{BodyExt as _, CollectOptions};
use rama::http::client::{EasyHttpConnectorBuilder, HttpPooledConnectorConfig};
use rama::http::{Request, Response};
use rama::layer::MapErr;
use rama::net::address::HostRef;
use rama::net::uri::Uri;
use rama::service::BoxService;
use rama::tls::client::TlsClientConfig;
use rama::Service;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::Semaphore;
use uuid::Uuid;
use vantyr_network_policy::Assignment;

use crate::auth::{AuthoritySnapshot, AuthoritySnapshotSource};
use crate::credentials::{AuthoritativeCredential, CredentialStore, HouseholdKind};
use crate::inspection::without_tls_resumption;
use crate::session_evidence::{
    EvidenceExpectation, EvidenceFailure, SessionEvidenceVerifier, VerifiedIdentity,
    MAX_EVIDENCE_BYTES, SESSION_EVIDENCE_AUDIENCE,
};

/// Audience of a gateway worker Bearer, mirrored from the server.
pub const WORKER_AUDIENCE: &str = "vantyr-gateway-worker";
/// Explicit opt-in worker command for proxy sync / evidence introspection.
pub const COMMAND_INTROSPECT_PROXY: &str = "introspect_proxy";
/// Worker kind this authority is valid for.
pub const WORKER_KIND_PROXY: &str = "proxy";
/// Bounds on the authoritative cache lifetime. A stale cache denies every
/// request, so a revocation reaches every new request within one TTL.
pub const MIN_SYNC_TTL_SECS: u64 = 1;
pub const MAX_SYNC_TTL_SECS: u64 = 60;
pub const DEFAULT_SYNC_TTL_SECS: u64 = 5;

/// Cap on *one* authority response body. Enforced by Rama's body combinator
/// during streaming, not by allocating first and checking the length after.
const MAX_RESPONSE_BYTES: usize = 256 * 1024;
/// Total budget for a single authority call: request, response head and body.
const AUTHORITY_DEADLINE: Duration = Duration::from_secs(3);
/// Maximum simultaneous calls per bridge. Sync and evidence use separate
/// bridges (32 combined); excess callers fail closed without a queue.
const MAX_AUTHORITY_CALLS: usize = 16;

/// Production authority endpoints always use verified HTTPS. Plain HTTP is
/// restricted to literal loopback addresses through the explicit test seam;
/// hostname resolution cannot turn that seam into a remote plaintext endpoint.
fn authority_base(base_url: &str, loopback_test: bool) -> Result<String> {
    let uri: Uri = base_url.parse()?;
    let authority = uri
        .authority()
        .ok_or_else(|| anyhow::anyhow!("authority URL needs a host"))?;
    if authority.userinfo().is_some()
        || uri.fragment().is_some()
        || uri.query().is_some()
        || uri.path_or_root() != "/"
    {
        anyhow::bail!("authority URL must contain only scheme, host and optional port");
    }
    let scheme = uri.scheme_str().unwrap_or("");
    if scheme != "https" {
        let loopback = matches!(authority.host(), HostRef::Address(ip) if ip.is_loopback());
        if !(loopback_test && scheme == "http" && loopback) {
            anyhow::bail!("proxy authority requires HTTPS");
        }
    }
    Ok(format!("{scheme}://{authority}"))
}

#[derive(Debug, Deserialize)]
struct SyncResponse {
    credentials: Vec<AuthoritativeCredential>,
    #[serde(default)]
    assignments: Vec<Assignment>,
}

#[derive(Debug, Deserialize)]
struct ProofResponse {
    valid: bool,
    credential_id: Uuid,
    session_id: Uuid,
    household_id: Uuid,
    device_id: Uuid,
    person_id: Option<vantyr_network_policy::PersonId>,
    binding_generation: u64,
    household_kind: HouseholdKind,
    command: String,
    issued_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
}

/// Fixed bounded failures for authority calls. No secret, Bearer or body value
/// is ever embedded in a message.
#[derive(Debug)]
enum AuthorityError {
    /// The bounded admission gate is full; the caller must fail closed.
    Busy,
    /// The total deadline (including headers and body) elapsed.
    Deadline,
    /// The streamed response exceeded the byte cap while being read.
    Bound,
    /// Transport or protocol failure.
    Transport(&'static str),
}

impl fmt::Display for AuthorityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => f.write_str("authority admission limit reached"),
            Self::Deadline => f.write_str("authority deadline exceeded"),
            Self::Bound => f.write_str("authority response exceeded its byte bound"),
            Self::Transport(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for AuthorityError {}

type AuthorityResponse = Result<(u16, Vec<u8>), AuthorityError>;
type AuthorityCall = Pin<Box<dyn Future<Output = AuthorityResponse> + Send + 'static>>;

/// A cloneable, runtime-independent bridge to the scoped HTTP authority.
/// The client is Rama's maintained pooled async client, built without proxy
/// support so a scoped Bearer can never be handed to an ambient proxy and a
/// loopback test endpoint is always dialled directly.
#[derive(Clone)]
struct HttpBridge {
    client: BoxService<Request, Response, BoxError>,
    permits: Arc<Semaphore>,
    deadline: Duration,
    #[cfg(test)]
    test_dns: Option<std::net::IpAddr>,
}

impl fmt::Debug for HttpBridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpBridge")
            .field("permits", &self.permits.available_permits())
            .field("deadline_ms", &self.deadline.as_millis())
            .finish_non_exhaustive()
    }
}

impl HttpBridge {
    fn new() -> Self {
        Self::with_bounds(AUTHORITY_DEADLINE, MAX_AUTHORITY_CALLS)
    }

    fn with_bounds(deadline: Duration, max_calls: usize) -> Self {
        // Normal certificate/name verification, without ambient TLS key logs.
        Self::build_client(
            deadline,
            max_calls,
            TlsClientConfig::new().with_alpn_http_auto(),
        )
    }

    #[cfg(test)]
    fn with_test_tls_roots(roots: Vec<rustls::pki_types::CertificateDer<'static>>) -> Self {
        let tls = TlsClientConfig::new()
            .with_alpn_http_auto()
            .try_with_server_trust_anchors(roots)
            .expect("explicit unit-test trust anchors");
        let mut bridge = Self::build_client(AUTHORITY_DEADLINE, MAX_AUTHORITY_CALLS, tls);
        bridge.test_dns = Some(std::net::Ipv4Addr::LOCALHOST.into());
        bridge
    }

    fn build_client(deadline: Duration, max_calls: usize, tls_config: TlsClientConfig) -> Self {
        // TCP to the configured origin only: Rama would otherwise add an
        // HTTP/3 route and follow HTTPS records or Alt-Svc to other hosts.
        let client = EasyHttpConnectorBuilder::new(WeakScope::detached())
            .with_default_tcp_connector()
            .with_default_dns_connector()
            .without_proxy_support()
            .with_tls_support_using_rustls(without_tls_resumption(tls_config))
            .with_default_http_connector::<rama::http::Body>()
            .with_connection_pool(HttpPooledConnectorConfig {
                max_connections_total: NonZeroUsize::new(50),
                max_streams_per_connection: NonZeroUsize::new(100),
                idle_timeout: Some(Duration::from_secs(300)),
                wait_for_pool_timeout: Some(Duration::from_secs(120)),
                http1_body_drain: None,
                ..Default::default()
            })
            .without_https_discovery()
            .without_alt_svc()
            .build_client::<rama::http::Body, _, _>();
        Self {
            client: BoxService::new(MapErr::new(client, OpaqueError::into_box_error)),
            permits: Arc::new(Semaphore::new(max_calls)),
            deadline,
            #[cfg(test)]
            test_dns: None,
        }
    }

    /// Send one scoped request. Admission is bounded (no queue), the whole
    /// exchange has one deadline, and body bytes are capped as they stream in.
    fn post(&self, url: &str, bearer: &str, body: String) -> AuthorityCall {
        // Own every transport input before constructing the boxed future. In
        // particular, do not retain HttpClientExt's borrowed request builder
        // across the evidence-verifier's Send trait-object boundary.
        let permit = self.permits.clone().try_acquire_owned();
        let request = Request::builder()
            .method(rama::http::Method::POST)
            .uri(url)
            .header("authorization", bearer)
            .header("content-type", "application/json")
            .body(rama::http::Body::from(body));
        #[cfg(test)]
        let request = request.inspect(|request| {
            use rama::extensions::ExtensionsRef as _;
            if let Some(ip) = self.test_dns {
                request
                    .extensions()
                    .insert(rama::dns::client::resolver::DnsAddresssResolverOverwrite::new(ip));
            }
        });
        let client = self.client.clone();
        let deadline = self.deadline;
        Box::pin(async move {
            let _permit = permit.map_err(|_| AuthorityError::Busy)?;
            let request =
                request.map_err(|_| AuthorityError::Transport("invalid authority request"))?;
            tokio::time::timeout(deadline, async move {
                let response = client
                    .serve(request)
                    .await
                    .map_err(|_| AuthorityError::Transport("introspection transport failed"))?;
                let status = response.status().as_u16();
                let collected = response
                    .into_body()
                    .collect_with(
                        CollectOptions::new()
                            .with_max_size(MAX_RESPONSE_BYTES)
                            .with_timeout(deadline),
                    )
                    .await
                    .map_err(|error| {
                        if error.is_cap_reached() {
                            AuthorityError::Bound
                        } else if error.is_timed_out() {
                            AuthorityError::Deadline
                        } else {
                            AuthorityError::Transport("introspection body failed")
                        }
                    })?;
                Ok::<_, AuthorityError>((status, collected.to_bytes().to_vec()))
            })
            .await
            .map_err(|_| AuthorityError::Deadline)?
        })
    }
}

/// A hash-only credential cache backed by a scoped server sync. The underlying
/// store is the accepted worker authority; the freshness gate is the only
/// addition and refuses to serve a stale set.
#[derive(Clone)]
pub struct RemoteCredentialStore {
    http: HttpBridge,
    sync_url: String,
    sync_body: String,
    bearer: String,
    ttl: Duration,
    /// The single atomic publication point for credentials, assignments and
    /// the sync clock. Requests clone one generation from here.
    current: Arc<Mutex<Option<AuthoritySnapshot>>>,
}

impl fmt::Debug for RemoteCredentialStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteCredentialStore")
            .field("ttl_secs", &self.ttl.as_secs())
            .field("bearer", &"<redacted>")
            .finish_non_exhaustive()
    }
}

impl RemoteCredentialStore {
    /// Compiled only for crate unit tests; production constructors always use
    /// the normal roots. Hostname verification remains enabled with a test CA.
    #[cfg(test)]
    pub(crate) fn new_test_tls(
        base_url: &str,
        bearer: String,
        household_id: Uuid,
        gateway_id: Uuid,
        ttl_secs: u64,
        roots: Vec<rustls::pki_types::CertificateDer<'static>>,
    ) -> Result<Self> {
        let mut store = Self::new(base_url, bearer, household_id, gateway_id, ttl_secs)?;
        store.http = HttpBridge::with_test_tls_roots(roots);
        Ok(store)
    }
    pub fn new(
        base_url: &str,
        bearer: String,
        household_id: Uuid,
        gateway_id: Uuid,
        ttl_secs: u64,
    ) -> Result<Self> {
        Self::new_with_transport(base_url, bearer, household_id, gateway_id, ttl_secs, false)
    }

    /// Explicit HTTP seam for loopback tests. The production binary never
    /// calls this constructor; DNS names and non-loopback literals reject.
    pub fn new_loopback_test_seam(
        base_url: &str,
        bearer: String,
        household_id: Uuid,
        gateway_id: Uuid,
        ttl_secs: u64,
    ) -> Result<Self> {
        Self::new_with_transport(base_url, bearer, household_id, gateway_id, ttl_secs, true)
    }

    fn new_with_transport(
        base_url: &str,
        bearer: String,
        household_id: Uuid,
        gateway_id: Uuid,
        ttl_secs: u64,
        loopback_test: bool,
    ) -> Result<Self> {
        let base_url = authority_base(base_url, loopback_test)?;
        let ttl_secs = ttl_secs.clamp(MIN_SYNC_TTL_SECS, MAX_SYNC_TTL_SECS);
        Ok(Self {
            http: HttpBridge::new(),
            sync_url: format!("{base_url}/worker/network/proxy/credentials/sync"),
            sync_body: json!({
                "audience": WORKER_AUDIENCE,
                "household_id": household_id,
                "gateway_id": gateway_id,
                "kind": WORKER_KIND_PROXY,
                "command": COMMAND_INTROSPECT_PROXY,
            })
            .to_string(),
            bearer,
            ttl: Duration::from_secs(ttl_secs),
            current: Arc::new(Mutex::new(None)),
        })
    }

    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    /// The atomic snapshot source consumed by `AuthState`. The closure is
    /// cheap (one mutex + an `Arc` clone) and never blocks on IO.
    pub fn snapshot_source(&self) -> AuthoritySnapshotSource {
        let current = Arc::clone(&self.current);
        Arc::new(move || {
            current
                .lock()
                .ok()
                .and_then(|generation| generation.clone())
        })
    }

    /// Same fail-closed predicate shared with the evidence verifier, so both
    /// halves deny together while the authoritative cache is stale.
    pub fn fresh_gate(&self) -> Arc<dyn Fn() -> bool + Send + Sync> {
        let current = Arc::clone(&self.current);
        Arc::new(move || {
            current
                .lock()
                .ok()
                .and_then(|generation| generation.as_ref().map(AuthoritySnapshot::fresh))
                .unwrap_or(false)
        })
    }

    /// Pull the authoritative hash-only set and publish a NEW generation.
    /// On failure the previous cache is left in place and its freshness expires
    /// naturally, so the gate denies new requests instead of trusting a
    /// partial set.
    pub async fn sync(&self) -> Result<usize> {
        let (status, bytes) = self
            .http
            .post(&self.sync_url, &self.bearer, self.sync_body.clone())
            .await?;
        if status != 200 {
            anyhow::bail!("proxy credential sync was denied ({status})");
        }
        // The byte cap was enforced during body collection by the bridge.
        let parsed: SyncResponse = serde_json::from_slice(&bytes)?;
        // Retain only rows needed for current admission. Historical revoked /
        // expired cohorts (however many) can never exhaust or permanently
        // fail the import; omitted retired rows simply disappear locally.
        // Live rows are NOT truncated: more than the server's 256-row invariant
        // fails the whole sync rather than silently widening admission.
        let now = Utc::now();
        let current: Vec<AuthoritativeCredential> = parsed
            .credentials
            .into_iter()
            .filter(|credential| credential.revoked_at.is_none() && credential.expires_at > now)
            .collect();
        let store = CredentialStore::new();
        let count = store.load_authoritative(current)?;
        let generation =
            AuthoritySnapshot::new(Arc::new(store), Arc::new(parsed.assignments), self.ttl);
        *self.current.lock().expect("authority generation lock") = Some(generation);
        Ok(count)
    }
}

/// Server-backed implementation of the accepted evidence verifier seam.
pub struct HttpEvidenceVerifier {
    http: HttpBridge,
    introspect_url: String,
    bearer: String,
    household_id: Uuid,
    gateway_id: Uuid,
    fresh: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl fmt::Debug for HttpEvidenceVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpEvidenceVerifier")
            .field("household_id", &self.household_id)
            .field("gateway_id", &self.gateway_id)
            .field("bearer", &"<redacted>")
            .finish_non_exhaustive()
    }
}

impl HttpEvidenceVerifier {
    #[cfg(test)]
    pub(crate) fn new_test_tls(
        base_url: &str,
        bearer: String,
        household_id: Uuid,
        gateway_id: Uuid,
        fresh: Arc<dyn Fn() -> bool + Send + Sync>,
        roots: Vec<rustls::pki_types::CertificateDer<'static>>,
    ) -> Result<Self> {
        let mut verifier = Self::new(base_url, bearer, household_id, gateway_id, fresh)?;
        verifier.http = HttpBridge::with_test_tls_roots(roots);
        Ok(verifier)
    }
    pub fn new(
        base_url: &str,
        bearer: String,
        household_id: Uuid,
        gateway_id: Uuid,
        fresh: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Self> {
        Self::new_with_transport(base_url, bearer, household_id, gateway_id, fresh, false)
    }

    /// Explicit HTTP seam for loopback tests, excluded from production startup.
    pub fn new_loopback_test_seam(
        base_url: &str,
        bearer: String,
        household_id: Uuid,
        gateway_id: Uuid,
        fresh: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Self> {
        Self::new_with_transport(base_url, bearer, household_id, gateway_id, fresh, true)
    }

    fn new_with_transport(
        base_url: &str,
        bearer: String,
        household_id: Uuid,
        gateway_id: Uuid,
        fresh: Arc<dyn Fn() -> bool + Send + Sync>,
        loopback_test: bool,
    ) -> Result<Self> {
        let base_url = authority_base(base_url, loopback_test)?;
        Ok(Self {
            http: HttpBridge::new(),
            introspect_url: format!("{base_url}/worker/network/proxy/evidence/introspect"),
            bearer,
            household_id,
            gateway_id,
            fresh,
        })
    }
}

impl SessionEvidenceVerifier for HttpEvidenceVerifier {
    fn verify<'a>(
        &'a self,
        raw: &'a [u8],
        _now: DateTime<Utc>,
        expected: &'a EvidenceExpectation<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<VerifiedIdentity, EvidenceFailure>> + Send + 'a>> {
        Box::pin(async move {
            if !(self.fresh)() {
                return Err(EvidenceFailure::Unsupported);
            }
            if raw.is_empty() || raw.len() > MAX_EVIDENCE_BYTES {
                return Err(EvidenceFailure::Malformed);
            }
            let evidence = std::str::from_utf8(raw).map_err(|_| EvidenceFailure::Malformed)?;
            // Local shape check: the server independently verifies the digest of
            // these exact bytes, so a forged audience cannot pass here either.
            let shape: Value =
                serde_json::from_str(evidence).map_err(|_| EvidenceFailure::Malformed)?;
            if shape.get("audience").and_then(Value::as_str) != Some(SESSION_EVIDENCE_AUDIENCE) {
                return Err(EvidenceFailure::AudienceMismatch);
            }
            let body = json!({
                "audience": WORKER_AUDIENCE,
                "household_id": self.household_id,
                "gateway_id": self.gateway_id,
                "kind": WORKER_KIND_PROXY,
                "command": COMMAND_INTROSPECT_PROXY,
                "evidence": evidence,
            })
            .to_string();
            let (status, bytes) = self
                .http
                .post(&self.introspect_url, &self.bearer, body)
                .await
                .map_err(|error| match error {
                    AuthorityError::Bound => EvidenceFailure::BoundExceeded,
                    _ => EvidenceFailure::Unsupported,
                })?;
            if status != 200 {
                return Err(EvidenceFailure::Unsupported);
            }
            // The byte cap was enforced during body collection by the bridge.
            let proof: ProofResponse =
                serde_json::from_slice(&bytes).map_err(|_| EvidenceFailure::Malformed)?;
            if !proof.valid {
                return Err(EvidenceFailure::Unsupported);
            }
            // A receipt from another credential with the same scope must not
            // select a person identity for this authenticated credential.
            if proof.credential_id != expected.credential_id {
                return Err(EvidenceFailure::CredentialMismatch);
            }
            // Every other claim is checked against the worker's own scope.
            if proof.household_id != expected.household_id {
                return Err(EvidenceFailure::HouseholdMismatch);
            }
            if proof.device_id != expected.device_id {
                return Err(EvidenceFailure::DeviceMismatch);
            }
            if proof.binding_generation != expected.generation {
                return Err(EvidenceFailure::GenerationMismatch);
            }
            if proof.household_kind != expected.household_kind {
                return Err(EvidenceFailure::KindMismatch);
            }
            if proof.command != expected.command {
                return Err(EvidenceFailure::CommandMismatch);
            }
            if proof.session_id == Uuid::nil() || proof.expires_at <= proof.issued_at {
                return Err(EvidenceFailure::Malformed);
            }
            if !(self.fresh)() {
                return Err(EvidenceFailure::Unsupported);
            }
            let current_time = Utc::now();
            if current_time < proof.issued_at || current_time >= proof.expires_at {
                return Err(EvidenceFailure::Expired);
            }
            let person = proof.person_id;
            if proof.household_kind == HouseholdKind::Shared && person.is_some() {
                return Err(EvidenceFailure::KindMismatch);
            }
            let assignments: Vec<Assignment> = match person {
                Some(person) => expected
                    .assignments
                    .iter()
                    .filter(|a| {
                        a.active && a.person_id == person && a.device_id == expected.device_id
                    })
                    .cloned()
                    .collect(),
                None => Vec::new(),
            };
            if person.is_some() && assignments.is_empty() {
                return Err(EvidenceFailure::NoAssignment);
            }
            Ok(VerifiedIdentity {
                session: vantyr_network_policy::Session {
                    id: proof.session_id,
                    device_id: proof.device_id,
                    verified_person: person,
                    source: vantyr_network_policy::SessionSource::ProxyCredential,
                    assurance: vantyr_network_policy::Assurance::Verified,
                    started_at: proof.issued_at,
                    expires_at: proof.expires_at,
                    revoked: false,
                },
                assignments,
                person,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credentials::{
        COMMAND_PROXY_CONNECT, COMMAND_PROXY_HTTP, DIGEST_CHARS, MAX_CREDENTIALS,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn record(command: &str) -> AuthoritativeCredential {
        AuthoritativeCredential {
            id: Uuid::new_v4(),
            household_id: Uuid::new_v4(),
            device_id: Uuid::new_v4(),
            secret_hash: "a".repeat(DIGEST_CHARS),
            binding_generation: 1,
            household_kind: HouseholdKind::Personal,
            scopes: vec![command.to_string()],
            issued_at: Utc::now(),
            expires_at: Utc::now() + Duration::from_secs(3600),
            revoked_at: None,
        }
    }

    #[test]
    fn production_authority_url_requires_https_without_embedded_credentials() {
        for input in [
            "http://127.0.0.1:8080",
            "http://authority.example",
            "https://user:secret@authority.example",
            "https://authority.example/path",
            "https://authority.example/?token=secret",
            "https://authority.example/#fragment",
            "/relative",
        ] {
            assert!(authority_base(input, false).is_err());
        }
        assert_eq!(
            authority_base("https://authority.example:8443/", false).unwrap(),
            "https://authority.example:8443"
        );
    }

    #[test]
    fn plaintext_test_seam_requires_a_literal_loopback_address() {
        for input in ["http://127.0.0.1:8080", "http://[::1]:8080/"] {
            assert!(authority_base(input, true).is_ok());
            assert!(authority_base(input, false).is_err());
        }
        for input in [
            "http://localhost:8080",
            "http://127.0.0.1.example:8080",
            "http://192.0.2.1:8080",
            "http://[::ffff:192.0.2.1]:8080",
            "http://127.0.0.1:8080/path",
        ] {
            assert!(authority_base(input, true).is_err());
        }
    }

    #[test]
    fn authoritative_load_is_hash_only_and_allowlisted() {
        let store = CredentialStore::new();
        assert_eq!(
            store
                .load_authoritative(vec![record(COMMAND_PROXY_CONNECT)])
                .unwrap(),
            1
        );
        assert!(store
            .load_authoritative(vec![record("admin_token")])
            .is_err());
        let mut bad = record(COMMAND_PROXY_CONNECT);
        bad.secret_hash = "not-a-digest".to_string();
        assert!(store.load_authoritative(vec![bad]).is_err());
        // More than the server's live-row invariant fails the whole sync; the
        // worker never truncates live credentials into a wider admission set.
        let many = (0..MAX_CREDENTIALS + 1)
            .map(|_| record(COMMAND_PROXY_CONNECT))
            .collect();
        assert!(store.load_authoritative(many).is_err());
    }

    #[test]
    fn snapshot_generation_fails_closed_when_stale() {
        let snapshot = AuthoritySnapshot::new(
            Arc::new(CredentialStore::new()),
            Arc::new(Vec::new()),
            Duration::from_secs(1),
        );
        assert!(snapshot.fresh());
        let stale = AuthoritySnapshot::with_synced_at(
            Arc::new(CredentialStore::new()),
            Arc::new(Vec::new()),
            std::time::Instant::now() - Duration::from_secs(2),
            Duration::from_secs(1),
        );
        assert!(!stale.fresh());

        // The fail-closed predicate reads the same publication point.
        let current: Arc<Mutex<Option<AuthoritySnapshot>>> = Arc::new(Mutex::new(None));
        let gate = {
            let current = Arc::clone(&current);
            Arc::new(move || {
                current
                    .lock()
                    .ok()
                    .and_then(|value| value.as_ref().map(AuthoritySnapshot::fresh))
                    .unwrap_or(false)
            }) as Arc<dyn Fn() -> bool + Send + Sync>
        };
        assert!(!gate(), "a worker that never synced must fail closed");
        *current.lock().unwrap() = Some(snapshot);
        assert!(gate());
        *current.lock().unwrap() = Some(stale);
        assert!(!gate());
    }

    /// A minimal loopback HTTP/1 responder whose JSON body can be swapped
    /// between calls, so refresh behaviour is exercised over the real bridge.
    async fn json_responder(body: Arc<Mutex<Vec<u8>>>) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let body = Arc::clone(&body);
                tokio::spawn(async move {
                    let mut request = [0u8; 4096];
                    let _ = stream.read(&mut request).await;
                    let payload = body.lock().expect("responder body lock").clone();
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(&payload).await;
                });
            }
        });
        (base, task)
    }

    fn credential_value(id: Uuid, hid: Uuid, did: Uuid) -> Value {
        json!({
            "id": id,
            "household_id": hid,
            "device_id": did,
            "secret_hash": "a".repeat(DIGEST_CHARS),
            "binding_generation": 1,
            "household_kind": "personal",
            "scopes": [COMMAND_PROXY_HTTP],
            "issued_at": Utc::now() - chrono::Duration::seconds(1),
            "expires_at": Utc::now() + chrono::Duration::hours(1),
            "revoked_at": null,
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

    #[tokio::test]
    async fn sync_publishes_a_new_generation_with_refreshed_assignments() {
        let hid = Uuid::new_v4();
        let did = Uuid::new_v4();
        let pid = Uuid::new_v4();
        let cid = Uuid::new_v4();
        let payload = Arc::new(Mutex::new(
            serde_json::to_vec(&json!({
                "credentials": [credential_value(cid, hid, did)],
                "assignments": [assignment_value(pid, did, true)],
            }))
            .unwrap(),
        ));
        let (base, responder) = json_responder(Arc::clone(&payload)).await;
        let authority = RemoteCredentialStore::new_loopback_test_seam(
            &base,
            "worker-bearer".to_string(),
            hid,
            Uuid::new_v4(),
            5,
        )
        .unwrap();
        let source = authority.snapshot_source();

        assert_eq!(authority.sync().await.unwrap(), 1);
        let first = source().expect("a successful sync publishes a generation");
        assert_eq!(first.assignments.len(), 1);

        // Removal is visible on the next generation, without a restart.
        *payload.lock().unwrap() = serde_json::to_vec(&json!({
            "credentials": [credential_value(cid, hid, did)],
            "assignments": [],
        }))
        .unwrap();
        authority.sync().await.unwrap();
        let second = source().unwrap();
        assert!(second.assignments.is_empty());

        // An added assignment is likewise visible immediately.
        *payload.lock().unwrap() = serde_json::to_vec(&json!({
            "credentials": [credential_value(cid, hid, did)],
            "assignments": [assignment_value(pid, did, true), assignment_value(Uuid::new_v4(), did, true)],
        }))
        .unwrap();
        authority.sync().await.unwrap();
        assert_eq!(source().unwrap().assignments.len(), 2);
        responder.abort();
    }

    fn proof_value(id: Uuid) -> Value {
        let now = Utc::now();
        json!({
            "valid": true,
            "credential_id": id,
            "session_id": Uuid::new_v4(),
            "household_id": Uuid::new_v4(),
            "device_id": Uuid::new_v4(),
            "person_id": null,
            "binding_generation": 1,
            "household_kind": "personal",
            "command": COMMAND_PROXY_HTTP,
            "issued_at": now - chrono::Duration::seconds(1),
            "expires_at": now + chrono::Duration::hours(1),
        })
    }

    #[tokio::test]
    async fn proof_must_belong_to_the_authenticated_credential() {
        let proof_id = Uuid::new_v4();
        let (hid, did) = (Uuid::new_v4(), Uuid::new_v4());
        let mut proof = proof_value(proof_id);
        proof["household_id"] = json!(hid);
        proof["device_id"] = json!(did);
        let payload = Arc::new(Mutex::new(serde_json::to_vec(&proof).unwrap()));
        let (base, responder) = json_responder(Arc::clone(&payload)).await;
        let always_fresh: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| true);
        let verifier = HttpEvidenceVerifier::new_loopback_test_seam(
            &base,
            "worker-bearer".to_string(),
            hid,
            did,
            always_fresh,
        )
        .unwrap();
        let raw = json!({"audience": SESSION_EVIDENCE_AUDIENCE}).to_string();
        let expectations = |credential_id: Uuid| EvidenceExpectation {
            household_id: hid,
            device_id: did,
            credential_id,
            generation: 1,
            household_kind: HouseholdKind::Personal,
            command: COMMAND_PROXY_HTTP,
            assignments: &[],
        };

        // Another credential's receipt with an otherwise identical scope is
        // rejected before any identity is returned.
        let wrong = expectations(Uuid::new_v4());
        assert_eq!(
            verifier
                .verify(raw.as_bytes(), Utc::now(), &wrong)
                .await
                .unwrap_err(),
            EvidenceFailure::CredentialMismatch
        );

        // The exact owning credential is accepted (no person, so no assignment
        // is required and the downstream person check stays independent).
        let expected = expectations(proof_id);
        assert!(verifier
            .verify(raw.as_bytes(), Utc::now(), &expected)
            .await
            .is_ok());
        responder.abort();
    }

    #[tokio::test]
    async fn stale_authority_denies_before_any_authority_call() {
        let (base, responder) = json_responder(Arc::new(Mutex::new(b"{}".to_vec()))).await;
        let never_fresh: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| false);
        let verifier = HttpEvidenceVerifier::new_loopback_test_seam(
            &base,
            "worker-bearer".to_string(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            never_fresh,
        )
        .unwrap();
        let raw = json!({"audience": SESSION_EVIDENCE_AUDIENCE}).to_string();
        let expected = EvidenceExpectation {
            household_id: Uuid::new_v4(),
            device_id: Uuid::new_v4(),
            credential_id: Uuid::new_v4(),
            generation: 1,
            household_kind: HouseholdKind::Personal,
            command: COMMAND_PROXY_HTTP,
            assignments: &[],
        };
        assert_eq!(
            verifier
                .verify(raw.as_bytes(), Utc::now(), &expected)
                .await
                .unwrap_err(),
            EvidenceFailure::Unsupported
        );
        responder.abort();
    }

    /// Accepts a TCP connection and never writes a response, modelling a
    /// stalled authority. Sockets are retained for the task's lifetime.
    async fn stalled_responder() -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                held.push(stream);
            }
        });
        (base, task)
    }

    #[tokio::test]
    async fn stalled_headers_are_bounded_by_the_total_deadline() {
        let (base, responder) = stalled_responder().await;
        let bridge = HttpBridge::with_bounds(Duration::from_millis(150), 2);
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            bridge.post(&format!("{base}/sync"), "bearer", "{}".to_string()),
        )
        .await
        .expect("a stalled head must not block the caller past the deadline");
        assert!(matches!(result, Err(AuthorityError::Deadline)));
        responder.abort();
    }

    /// Sends a response head with a declared length, then stalls the body.
    async fn stalled_body_responder() -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut request = [0u8; 1024];
                    let _ = stream.read(&mut request).await;
                    let _ = stream
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 4096\r\nConnection: close\r\n\r\npart",
                        )
                        .await;
                    tokio::time::sleep(Duration::from_secs(5)).await;
                });
            }
        });
        (base, task)
    }

    #[tokio::test]
    async fn stalled_body_is_bounded_by_the_total_deadline() {
        let (base, responder) = stalled_body_responder().await;
        let bridge = HttpBridge::with_bounds(Duration::from_millis(150), 2);
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            bridge.post(&format!("{base}/sync"), "bearer", "{}".to_string()),
        )
        .await
        .expect("a stalled body must not block the caller past the deadline");
        assert!(matches!(
            result,
            Err(AuthorityError::Deadline | AuthorityError::Transport(_))
        ));
        responder.abort();
    }

    /// Streams far more than the cap in several chunks after a valid head.
    async fn oversized_responder() -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut request = [0u8; 1024];
                    let _ = stream.read(&mut request).await;
                    let total = MAX_RESPONSE_BYTES + 64 * 1024;
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                    );
                    let _ = stream.write_all(head.as_bytes()).await;
                    let chunk = vec![b'x'; 8192];
                    for _ in 0..(total / 8192 + 1) {
                        if stream.write_all(&chunk).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });
        (base, task)
    }

    #[tokio::test]
    async fn oversized_response_is_rejected_while_reading() {
        let (base, responder) = oversized_responder().await;
        let bridge = HttpBridge::with_bounds(Duration::from_secs(2), 2);
        let result = tokio::time::timeout(
            Duration::from_secs(4),
            bridge.post(&format!("{base}/sync"), "bearer", "{}".to_string()),
        )
        .await
        .expect("an oversized body must not block the caller");
        assert!(
            matches!(result, Err(AuthorityError::Bound)),
            "the cap must stop collection during read, not after buffering: {result:?}"
        );
        responder.abort();
    }

    #[tokio::test]
    async fn concurrency_admission_is_bounded() {
        let (base, responder) = stalled_responder().await;
        let bridge = HttpBridge::with_bounds(Duration::from_millis(600), 1);
        let url = format!("{base}/sync");
        let first = {
            let bridge = bridge.clone();
            let url = url.clone();
            tokio::spawn(async move { bridge.post(&url, "bearer", "{}".to_string()).await })
        };
        // Let the first call take the only permit while the head stalls.
        tokio::task::yield_now().await;
        let second = bridge.post(&url, "bearer", "{}".to_string()).await;
        assert!(
            matches!(second, Err(AuthorityError::Busy)),
            "an exhausted admission gate must fail closed without queueing"
        );
        first.abort();
        responder.abort();
    }

    struct TlsAuthority {
        url: String,
        accepts: Arc<std::sync::atomic::AtomicUsize>,
        http: Arc<std::sync::atomic::AtomicUsize>,
        task: tokio::task::JoinHandle<()>,
    }

    impl TlsAuthority {
        async fn start(ca: &vantyr_network_pki::CaSigner, name: &str) -> Self {
            use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
            use std::sync::atomic::{AtomicUsize, Ordering};

            let mut request =
                vantyr_network_pki::LeafRequest::new(vec![name.to_string()], Vec::new());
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
            let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!(
                "https://authority.test:{}/proof",
                listener.local_addr().unwrap().port()
            );
            let accepts = Arc::new(AtomicUsize::new(0));
            let http = Arc::new(AtomicUsize::new(0));
            let (accepted, requests) = (Arc::clone(&accepts), Arc::clone(&http));
            let task = tokio::spawn(async move {
                let mut connections = tokio::task::JoinSet::new();
                loop {
                    tokio::select! {
                        stream = listener.accept() => {
                            let Ok((stream, _)) = stream else { break };
                            accepted.fetch_add(1, Ordering::SeqCst);
                            let acceptor = acceptor.clone();
                            let requests = Arc::clone(&requests);
                            connections.spawn(async move {
                                let exchange = async move {
                                    let Ok(mut tls) = acceptor.accept(stream).await else { return };
                                    let mut head = Vec::new();
                                    let mut chunk = [0u8; 2048];
                                    while head.len() <= 16 * 1024 {
                                        let Ok(n) = tls.read(&mut chunk).await else { return };
                                        if n == 0 { return; }
                                        head.extend_from_slice(&chunk[..n]);
                                        if head.windows(4).any(|part| part == b"\r\n\r\n") {
                                            requests.fetch_add(1, Ordering::SeqCst);
                                            let _ = tls.write_all(
                                                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                                            ).await;
                                            return;
                                        }
                                    }
                                };
                                let _ = tokio::time::timeout(Duration::from_secs(3), exchange).await;
                            });
                        }
                        _ = connections.join_next(), if !connections.is_empty() => {}
                    }
                }
            });
            Self {
                url,
                accepts,
                http,
                task,
            }
        }
    }

    impl Drop for TlsAuthority {
        fn drop(&mut self) {
            // Dropping the accept task also drops its JoinSet and cancels every
            // owned handshake/connection task, including failed TLS cases.
            self.task.abort();
        }
    }

    #[tokio::test]
    async fn authority_tls_verifies_chain_and_hostname_before_http_without_fallback() {
        use rustls::pki_types::CertificateDer;
        use std::sync::atomic::Ordering;
        use vantyr_network_pki::CaSigner;

        let now = time::OffsetDateTime::now_utc();
        let ca = CaSigner::generate(now, now + time::Duration::days(1)).unwrap();
        let other_ca = CaSigner::generate(now, now + time::Duration::days(1)).unwrap();
        let matching = TlsAuthority::start(&ca, "authority.test").await;

        // The actual production root configuration rejects this unique local
        // CA. Only DNS dial selection is pinned by a cfg(test) input extension;
        // the URI hostname remains authority.test for SNI/name verification.
        let mut production = HttpBridge::new();
        production.test_dns = Some(std::net::Ipv4Addr::LOCALHOST.into());
        assert!(production
            .post(&matching.url, "Bearer unit-test", "{}".to_string())
            .await
            .is_err());
        assert_eq!(matching.http.load(Ordering::SeqCst), 0);
        assert_eq!(matching.accepts.load(Ordering::SeqCst), 1);

        let wrong_ca = HttpBridge::with_test_tls_roots(vec![CertificateDer::from(
            other_ca.public_cert_der().to_vec(),
        )]);
        assert!(wrong_ca
            .post(&matching.url, "Bearer unit-test", "{}".to_string())
            .await
            .is_err());
        assert_eq!(matching.http.load(Ordering::SeqCst), 0);
        assert_eq!(
            matching.accepts.load(Ordering::SeqCst),
            2,
            "each failed TLS call must make one attempt, with no plaintext retry"
        );

        let trusted = HttpBridge::with_test_tls_roots(vec![CertificateDer::from(
            ca.public_cert_der().to_vec(),
        )]);
        let (status, bytes) = trusted
            .post(&matching.url, "Bearer unit-test", "{}".to_string())
            .await
            .unwrap();
        assert_eq!(status, 200);
        assert_eq!(bytes, b"ok");
        assert_eq!(matching.http.load(Ordering::SeqCst), 1);

        // This chain is trusted but its DNS SAN does not match the unchanged
        // URI/SNI hostname. No HTTP request or fallback connection may follow.
        let wrong_name = TlsAuthority::start(&ca, "different-authority.test").await;
        assert!(trusted
            .post(&wrong_name.url, "Bearer unit-test", "{}".to_string())
            .await
            .is_err());
        assert_eq!(wrong_name.http.load(Ordering::SeqCst), 0);
        assert_eq!(wrong_name.accepts.load(Ordering::SeqCst), 1);
    }
}
