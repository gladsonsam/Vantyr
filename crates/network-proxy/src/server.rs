//! Bounded HTTP/1 forward + CONNECT listener for Vantyr Proxy.
//!
//! Rama owns the HTTP/1 parser, the eager CONNECT upgrade and the upstream
//! HTTP client. Authentication runs before any egress is attempted; policy is
//! evaluated from the accepted core for the authenticated device default.
//! Credentials are stripped by Rama's header layer before an ordinary request
//! reaches the origin. Explicitly enrolled inspection can terminate CONNECT
//! TLS and independently verify the upstream; other tunnels remain opaque.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::fmt;
use std::net::SocketAddr;
use std::str::FromStr;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use chrono::Utc;
use rama::dns::client::resolver::DnsAddressResolver;
use rama::error::BoxErrorExt as _;
use rama::extensions::{ExtensionsRef, Ingress};
use rama::graceful::Scope;
use rama::http::client::{HttpClientService, HttpConnectRequestAdapter, HttpConnector};
use rama::http::header;
use rama::http::headers::{Connection, DateNow, HeaderMapExt as _};
use rama::http::layer::remove_header::{RemoveRequestHeaderLayer, RemoveResponseHeaderLayer};
use rama::http::layer::upgrade::{
    EagerHttpProxyConnector, UpgradeLayer, UpgradeOutput, UpgradeService,
};
use rama::http::matcher::MethodMatcher;
use rama::http::server::HttpServer;
use rama::http::BodyLimitLayer;
use rama::http::{Body, HeaderValue, Request, Response, StatusCode, Version};
use rama::io::AbortableIo;
use rama::net::address::{HostWithOptPort, OptPort};
use rama::net::client::{
    ConnectRequest, ConnectionError, ConnectionErrorKind, ConnectorService,
    EstablishedClientConnection,
};
use rama::net::proxy::{FirstByteTimeoutStart, IoForwardService};
use rama::net::ConnectorTargetInputExt as _;
use rama::service::service_fn;
use rama::service::BoxService;
use rama::tcp::server::TcpListener as RamaTcpListener;
use rama::tls::client::TlsClientConfig;
use rama::tls::rustls::client::TlsConnector;
use rama::tls::rustls::dep::tokio_rustls::TlsAcceptor;
use rama::tls::rustls::server::TlsStream;
use rama::{Layer, Service};
use tokio::sync::{oneshot, Semaphore};
#[cfg(test)]
use uuid::Uuid;
use vantyr_network_policy::{
    evaluate, requires_http_inspection, Action, DeviceId, EvaluationContext, HouseholdId, Policy,
};

use crate::auth::{proxy_authentication_required, AuthError, AuthState, AuthoritySnapshotSource};
use crate::bound::{limit_head_time, BoundedIngress, ConnectionPermit, IngressTimeoutOff};
use crate::config::Config;
use crate::credentials::{COMMAND_PROXY_CONNECT, COMMAND_PROXY_HTTP};
use crate::egress::{EgressConnector, EgressPolicy};
use crate::generation::{engine_scope, AdmissionGate, Generation, StopOutcome, TaskLabel};
use crate::inspection::{
    without_tls_resumption, HandshakeTimeoutConnector, InspectPolicy, InspectRelay, InspectionMode,
    InspectionModeMarker, InspectionRuntime, PrepareInspection, RelayLimits,
};
use crate::observations::{HttpObservation, HttpVisibility, ProxyObservations};
use crate::session_evidence::{EvidenceFailure, SessionEvidenceVerifier, SESSION_EVIDENCE_HEADER};
use crate::timeout_body::deadline_body;

type Upgrade = UpgradeService<rama::service::BoxService<Request, Response, Infallible>, Response>;
type Forward = BoxService<Request, Response, ForwardError>;

/// Most header fields accepted from an origin. Rama's own client limit is 4096
/// and cannot be set through its connector.
pub(crate) const MAX_RESPONSE_HEADERS: usize = 100;

/// An upstream failure is either a deadline over the whole request/response
/// exchange or another connection/protocol failure.
#[derive(Debug)]
enum ForwardError {
    Deadline,
    Upstream(rama::error::BoxError),
}

impl fmt::Display for ForwardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Deadline => write!(f, "upstream request deadline exceeded"),
            Self::Upstream(error) => write!(f, "upstream request failed: {error}"),
        }
    }
}

impl std::error::Error for ForwardError {}

/// The request-level service. `Clone` so the HTTP server can serve many
/// connections from the same immutable state.
#[derive(Clone)]
struct ProxyService {
    auth: Arc<AuthState>,
    policy: Arc<Policy>,
    filter: Option<Arc<vantyr_network_filter::FilterSnapshot>>,
    devices: BTreeMap<String, vantyr_network_policy::Device>,
    upgrade: Upgrade,
    inspect_upgrade: Option<Upgrade>,
    inspection: InspectionRuntime,
    forward: Forward,
    heartbeat_ttl_secs: u64,
    max_body_bytes: usize,
    body_deadline: Duration,
    observations: ProxyObservations,
    admission: AdmissionGate,
}

/// A transport-level concurrency gate. A full proxy drops the connection
/// rather than queueing an unbounded number of pending accepted sockets. Each
/// admitted socket also gets bounded read/write progress timers.
#[derive(Clone)]
struct LimitedService<S> {
    inner: S,
    permits: Arc<Semaphore>,
    ingress_write_timeout: Duration,
    admission: AdmissionGate,
    tls: Option<TlsAcceptor>,
    handshake_timeout: Duration,
}

impl<S> Service<rama::tcp::TcpStream> for LimitedService<S>
where
    S: Service<BoundedIngress, Output = (), Error = rama::error::BoxError>
        + Service<TlsStream<BoundedIngress>, Output = (), Error = rama::error::BoxError>
        + Clone,
{
    type Output = ();
    type Error = rama::error::BoxError;

    async fn serve(&self, stream: rama::tcp::TcpStream) -> Result<Self::Output, Self::Error> {
        if !self.admission.admit() {
            return Ok(());
        }
        let Ok(permit) = self.permits.clone().try_acquire_owned() else {
            tracing::warn!("connection limit reached; dropping accepted connection");
            return Ok(());
        };
        let permit = ConnectionPermit::new(permit);
        // Something else may still hold the socket's extensions when serving
        // ends, so the slot is given back explicitly.
        let _release = ReleaseOnDrop(permit.clone());
        let (bounded, bypass) = BoundedIngress::wrap(stream, self.ingress_write_timeout);
        bounded
            .extensions()
            .insert(IngressTimeoutOff(bypass.clone()));
        bounded.extensions().insert(permit);
        let serve = async {
            if let Some(tls) = &self.tls {
                let stream = tokio::time::timeout(self.handshake_timeout, tls.accept(bounded))
                    .await
                    .map_err(|_| {
                        rama::error::BoxError::from_static_str("proxy TLS handshake timed out")
                    })??;
                self.inner.serve(TlsStream::new(stream)).await
            } else {
                self.inner.serve(bounded).await
            }
        };
        tokio::select! {
            biased;
            _ = self.admission.closed() => Ok(()),
            result = serve => result,
        }
    }
}

struct ReleaseOnDrop(ConnectionPermit);

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.release();
    }
}

// Rama's AbortableIo closes upstream HTTP driver I/O as well as the outer
// connection future. Rama owns those driver tasks; their individual JoinHandles
// are not exposed, so StopProof claims guarded quiescence, not their outcomes.
#[derive(Clone)]
struct GenerationConnector<C> {
    inner: C,
    admission: AdmissionGate,
}

impl<C, S> Service<ConnectRequest> for GenerationConnector<C>
where
    C: Service<
            ConnectRequest,
            Output = EstablishedClientConnection<S, ConnectRequest>,
            Error = ConnectionError,
        > + Clone,
    S: rama::io::Io + Unpin + ExtensionsRef + Send + 'static,
{
    type Output = EstablishedClientConnection<AbortableIo<S>, ConnectRequest>;
    type Error = ConnectionError;

    async fn serve(&self, input: ConnectRequest) -> Result<Self::Output, Self::Error> {
        // `transport`: Rama would answer a local rejection with 403, not 502.
        let stopped = || {
            ConnectionError::transport(
                rama::error::BoxError::from_static_str("proxy generation is stopping"),
                ConnectionErrorKind::Rejected,
            )
        };
        if !self.admission.admit() {
            return Err(stopped());
        }
        let established = tokio::select! {
            biased;
            _ = self.admission.closed() => return Err(stopped()),
            result = self.inner.serve(input) => result?,
        };
        let admission = self.admission.clone();
        let open = Scope::new().with_hard_signal(async move { admission.closed().await });
        Ok(EstablishedClientConnection {
            input: established.input,
            conn: AbortableIo::new(&open, established.conn),
        })
    }
}

/// Forward a single request over an established, policy-checked connection.
/// The deadline covers connect, response headers and the whole response body.
#[derive(Clone)]
struct ForwardClient<C> {
    connector: C,
    deadline: Duration,
}

impl<C> ForwardClient<C> {
    fn new(connector: C, deadline: Duration) -> Self {
        Self {
            connector,
            deadline,
        }
    }
}

impl<C, B> Service<Request<B>> for ForwardClient<C>
where
    C: ConnectorService<Request<B>, Connection = HttpClientService<B>>,
    B: rama::http::StreamingBody<Data: Send + 'static, Error: Into<rama::error::BoxError>>
        + Unpin
        + Send
        + 'static,
{
    type Output = Response;
    type Error = ForwardError;

    async fn serve(&self, mut request: Request<B>) -> Result<Response, Self::Error> {
        // This runs after hop-header removal. In absolute-form, the URI is
        // authoritative: replace a caller's Host (or restore a nominated Host)
        // from the same authority used by policy and the egress connector.
        if let Some(authority) = request.uri().authority() {
            let host = HeaderValue::from_str(&authority.to_string())
                .map_err(|error| ForwardError::Upstream(error.into()))?;
            request.headers_mut().insert(header::HOST, host);
        }
        match tokio::time::timeout(self.deadline, async {
            let EstablishedClientConnection { input, conn } = self
                .connector
                .connect(request)
                .await
                .map_err(|error| ForwardError::Upstream(error.into()))?;
            conn.serve(input).await.map_err(ForwardError::Upstream)
        })
        .await
        {
            Ok(result) => result,
            Err(_) => Err(ForwardError::Deadline),
        }
    }
}

/// Fail a response whose `Connection` field is present but cannot be decoded
/// as a comma list of tokens. Rama's hop-by-hop response scrubber relies on
/// typed decoding: on a malformed list the nominations would be silently
/// dropped while the named headers still escaped downstream. Mapping this to
/// an upstream error keeps the client boundary clean instead of leaking the
/// very fields the scrubber was meant to remove. A response with more fields
/// than `MAX_RESPONSE_HEADERS` fails too.
#[derive(Clone)]
struct ValidatedUpstreamResponse<C> {
    inner: C,
}

impl<C, B> Service<Request<B>> for ValidatedUpstreamResponse<C>
where
    C: Service<Request<B>, Output = Response, Error = ForwardError>,
    B: Send + 'static,
{
    type Output = Response;
    type Error = ForwardError;

    async fn serve(&self, request: Request<B>) -> Result<Self::Output, Self::Error> {
        let response = self.inner.serve(request).await?;
        if response.headers().typed_try_get::<Connection>().is_err() {
            return Err(ForwardError::Upstream(
                rama::error::BoxError::from_static_str("malformed upstream Connection header"),
            ));
        }
        if response.headers().len() > MAX_RESPONSE_HEADERS {
            return Err(ForwardError::Upstream(
                rama::error::BoxError::from_static_str("too many upstream response headers"),
            ));
        }
        Ok(response)
    }
}

/// Disarm the ingress socket timers and give back the connection slot once an
/// eager CONNECT has established its upstream socket. From then on the raw
/// tunnel's own idle budget applies.
#[derive(Clone)]
struct UpgradeBypassGuard<C> {
    inner: C,
}

impl<C> UpgradeBypassGuard<C> {
    fn new(inner: C) -> Self {
        Self { inner }
    }
}

impl<C> Service<Request> for UpgradeBypassGuard<C>
where
    C: Service<Request, Output = UpgradeOutput<Request, Response>, Error = Response> + Clone,
{
    type Output = C::Output;
    type Error = C::Error;

    async fn serve(&self, request: Request) -> Result<Self::Output, Self::Error> {
        let ingress = request
            .extensions()
            .get_ref::<Ingress<rama::extensions::Extensions>>();
        let bypass = ingress
            .and_then(|ingress| ingress.0.get_ref::<IngressTimeoutOff>())
            .map(|marker| marker.0.clone());
        let permit = ingress
            .and_then(|ingress| ingress.0.get_ref::<ConnectionPermit>())
            .cloned();
        let output = self.inner.serve(request).await?;
        if let Some(bypass) = bypass {
            bypass.store(true, Ordering::SeqCst);
        }
        if let Some(permit) = permit {
            permit.release();
        }
        Ok(output)
    }
}

/// A running proxy listener backed by persistent generation ownership.
/// `stop()` requests bounded cleanup; its unit return value is not proof of
/// successful cleanup. Unresolved cleanup keeps the address reservation.
pub struct ProxyServer {
    bind_addr: SocketAddr,
    generation: Arc<Generation>,
    observations: ProxyObservations,
}

#[derive(Default)]
struct StartOptions {
    ingress_tls: Option<TlsAcceptor>,
    filter: Option<Arc<vantyr_network_filter::FilterSnapshot>>,
    #[cfg(test)]
    pause: Option<StartupPause>,
    #[cfg(test)]
    sidecar: Option<tokio::task::JoinHandle<()>>,
}

/// Deterministic in-crate barrier after retained driver creation, before bind.
#[cfg(test)]
pub(crate) struct StartupPause {
    pub(crate) entered: oneshot::Sender<Arc<Generation>>,
    pub(crate) proceed: oneshot::Receiver<()>,
}

// The process registry, not this caller future, owns startup and every retained
// resource. Cancellation requests stop but never releases the reservation.
struct StartupWait {
    generation: Arc<Generation>,
    armed: bool,
}
impl Drop for StartupWait {
    fn drop(&mut self) {
        if self.armed {
            self.generation.begin_stop();
        }
    }
}

impl Drop for ProxyServer {
    fn drop(&mut self) {
        self.generation.begin_stop();
    }
}

impl ProxyServer {
    /// Start using Rama's maintained Hickory resolver and system config.
    pub async fn start(config: Config) -> Result<Self> {
        let resolver = config.build_resolver()?;
        Self::start_with(config, resolver).await
    }

    /// Start with an injected resolver (tests use this to prove that a
    /// rebinding or forged answer cannot change the dialled socket).
    pub async fn start_with<R>(config: Config, resolver: R) -> Result<Self>
    where
        R: DnsAddressResolver + Clone + Send + Sync + 'static,
    {
        let inspection = InspectionRuntime::from_config(&config)?;
        Self::start_with_upstream_tls(config, resolver, inspection, None, None).await
    }

    /// The owning application supplies the same accepted domain-list snapshot
    /// as DNS. A changed snapshot requires a new generation, including closure
    /// of older opaque tunnels; this constructor performs no fetch or refresh.
    pub async fn start_with_filter<R>(
        config: Config,
        resolver: R,
        filter: Arc<vantyr_network_filter::FilterSnapshot>,
    ) -> Result<Self>
    where
        R: DnsAddressResolver + Clone + Send + Sync + 'static,
    {
        let inspection = InspectionRuntime::from_config(&config)?;
        Self::start_owned(
            config,
            resolver,
            inspection,
            None,
            None,
            StartOptions {
                filter: Some(filter),
                ..StartOptions::default()
            },
        )
        .await
    }

    /// Opt-in seam for centrally issued proxy credentials and verified session
    /// evidence. Ordinary `start()`/`start_with()` never reach this: they keep
    /// bootstrap-only authentication and a default verifier that attributes no
    /// person. The server-side authority is supplied by the caller; this worker
    /// never contacts a controller here.
    ///
    /// The supplied authority/verifier are process-owned dependencies. The
    /// caller must retain their owner across generations. In particular the
    /// pooled evidence HttpBridge uses a process executor, outside this
    /// generation's drainage proof. Arbitrary injected resolvers/verifiers
    /// can spawn their own work; this API makes no detached-work guarantee for
    /// them. Stopping only cancels this generation's authentication awaits.
    pub async fn start_with_session_auth<R>(
        config: Config,
        resolver: R,
        authority: AuthoritySnapshotSource,
        evidence: Arc<dyn SessionEvidenceVerifier>,
    ) -> Result<Self>
    where
        R: DnsAddressResolver + Clone + Send + Sync + 'static,
    {
        Self::start_with_session_auth_and_filter(config, resolver, authority, evidence, None).await
    }

    pub async fn start_with_session_auth_and_filter<R>(
        config: Config,
        resolver: R,
        authority: AuthoritySnapshotSource,
        evidence: Arc<dyn SessionEvidenceVerifier>,
        filter: Option<Arc<vantyr_network_filter::FilterSnapshot>>,
    ) -> Result<Self>
    where
        R: DnsAddressResolver + Clone + Send + Sync + 'static,
    {
        let inspection = InspectionRuntime::from_config(&config)?;
        let auth = AuthState::with_session_auth(
            &config,
            crate::auth::AuthPolicy::default(),
            authority,
            evidence,
        );
        Self::start_owned(
            config,
            resolver,
            inspection,
            None,
            Some(auth),
            StartOptions {
                filter,
                ..StartOptions::default()
            },
        )
        .await
    }

    /// Convenience opt-in seam for the system resolver. Callers that do not
    /// need to inject a resolver avoid taking a direct dependency on Rama just
    /// to name its type; the ordinary `start()` path is unchanged.
    pub async fn start_with_session_auth_system(
        config: Config,
        authority: AuthoritySnapshotSource,
        evidence: Arc<dyn SessionEvidenceVerifier>,
    ) -> Result<Self> {
        let resolver = config.build_resolver()?;
        Self::start_with_session_auth(config, resolver, authority, evidence).await
    }

    /// App-owned generation using its existing private CA and accepted list
    /// snapshot. No second vault unlock or bootstrap authentication fallback.
    pub async fn start_with_session_auth_filter_and_signer(
        config: Config,
        authority: AuthoritySnapshotSource,
        evidence: Arc<dyn SessionEvidenceVerifier>,
        filter: Option<Arc<vantyr_network_filter::FilterSnapshot>>,
        signer: Arc<vantyr_network_pki::CaSigner>,
    ) -> Result<Self> {
        let inspection = InspectionRuntime::from_unlocked_signer(&config, signer)?;
        let resolver = config.build_resolver()?;
        let auth = AuthState::with_session_auth(
            &config,
            crate::auth::AuthPolicy::default(),
            authority,
            evidence,
        );
        Self::start_owned(
            config,
            resolver,
            inspection,
            None,
            Some(auth),
            StartOptions {
                filter,
                ..StartOptions::default()
            },
        )
        .await
    }

    /// Test-only injection seam: an in-memory inspection signer and explicit
    /// upstream trust anchors for real loopback TLS tests. The binary and the
    /// normal `start`/`start_with` paths never reach this; production always
    /// uses the normal roots and an on-disk encrypted vault.
    #[doc(hidden)]
    pub async fn start_with_test_tls<R>(
        config: Config,
        resolver: R,
        inspection: InspectionRuntime,
        upstream_trust: TlsClientConfig,
    ) -> Result<Self>
    where
        R: DnsAddressResolver + Clone + Send + Sync + 'static,
    {
        Self::start_with_upstream_tls(config, resolver, inspection, Some(upstream_trust), None)
            .await
    }

    #[cfg(test)]
    pub(crate) async fn start_with_session_auth_test_tls<R>(
        config: Config,
        resolver: R,
        inspection: InspectionRuntime,
        upstream_trust: TlsClientConfig,
        authority: AuthoritySnapshotSource,
        evidence: Arc<dyn SessionEvidenceVerifier>,
    ) -> Result<Self>
    where
        R: DnsAddressResolver + Clone + Send + Sync + 'static,
    {
        let auth = AuthState::with_session_auth(
            &config,
            crate::auth::AuthPolicy::default(),
            authority,
            evidence,
        );
        Self::start_with_upstream_tls(
            config,
            resolver,
            inspection,
            Some(upstream_trust),
            Some(auth),
        )
        .await
    }

    async fn start_with_upstream_tls<R>(
        config: Config,
        resolver: R,
        inspection: InspectionRuntime,
        upstream_tls: Option<TlsClientConfig>,
        auth_override: Option<AuthState>,
    ) -> Result<Self>
    where
        R: DnsAddressResolver + Clone + Send + Sync + 'static,
    {
        Self::start_owned(
            config,
            resolver,
            inspection,
            upstream_tls,
            auth_override,
            StartOptions::default(),
        )
        .await
    }

    #[cfg(test)]
    pub(crate) async fn start_with_startup_pause<R>(
        config: Config,
        resolver: R,
        pause: StartupPause,
    ) -> Result<Self>
    where
        R: DnsAddressResolver + Clone + Send + Sync + 'static,
    {
        let inspection = InspectionRuntime::from_config(&config)?;
        Self::start_owned(
            config,
            resolver,
            inspection,
            None,
            None,
            StartOptions {
                pause: Some(pause),
                ..StartOptions::default()
            },
        )
        .await
    }

    #[cfg(test)]
    pub(crate) async fn start_with_owned_sidecar<R>(
        config: Config,
        resolver: R,
        sidecar: tokio::task::JoinHandle<()>,
    ) -> Result<Self>
    where
        R: DnsAddressResolver + Clone + Send + Sync + 'static,
    {
        let inspection = InspectionRuntime::from_config(&config)?;
        Self::start_owned(
            config,
            resolver,
            inspection,
            None,
            None,
            StartOptions {
                sidecar: Some(sidecar),
                ..StartOptions::default()
            },
        )
        .await
    }

    async fn start_owned<R>(
        config: Config,
        resolver: R,
        inspection: InspectionRuntime,
        upstream_tls: Option<TlsClientConfig>,
        auth_override: Option<AuthState>,
        mut options: StartOptions,
    ) -> Result<Self>
    where
        R: DnsAddressResolver + Clone + Send + Sync + 'static,
    {
        config.validate()?;
        if config.client_auth == crate::config::ClientAuthentication::Central
            && !auth_override
                .as_ref()
                .is_some_and(AuthState::has_central_authority)
        {
            anyhow::bail!("central client authentication requires a live authority");
        }
        // The explicit runtime authority also covers older --server-auth
        // configurations whose client_auth field still defaults to bootstrap.
        if auth_override
            .as_ref()
            .is_some_and(AuthState::has_central_authority)
            && !crate::config::normalize_ip(config.bind_addr().ip()).is_loopback()
            && config.transport_tls.is_none()
        {
            anyhow::bail!("centrally managed clients require TLS on a non-loopback listener");
        }
        // Material is checked before generation reservation or socket bind.
        options.ingress_tls = config
            .transport_tls
            .as_ref()
            .map(|tls| tls.load())
            .transpose()?;
        let generation = Generation::reserve(config.bind_addr())
            .map_err(|_| anyhow::anyhow!("proxy generation reservation unavailable"))?;
        tracing::debug!(generation_id = %generation.id(), "proxy generation reserved");
        let mut wait = StartupWait {
            generation: generation.clone(),
            armed: true,
        };
        let (ready_tx, ready_rx) = oneshot::channel();
        let (go_tx, go_rx) = oneshot::channel();
        let owner = generation.clone();
        let startup = tokio::spawn(async move {
            // No startup resource can exist before its owning join is retained.
            if go_rx.await.is_err() {
                owner.begin_stop();
                owner.finish_startup();
                return;
            }
            let result = Self::build_generation(
                config,
                resolver,
                inspection,
                upstream_tls,
                auth_override,
                owner.clone(),
                options,
            )
            .await;
            if result.is_err() {
                owner.begin_stop();
            }
            owner.finish_startup();
            // A vanished caller drops the server facade and requests stop;
            // it does not discard the registry-owned resource handles.
            let _ = ready_tx.send(result);
        });
        generation
            .attach(TaskLabel::Startup, startup, false)
            .map_err(|_| anyhow::anyhow!("proxy startup ownership unavailable"))?;
        let _ = go_tx.send(());
        let result = ready_rx
            .await
            .map_err(|_| anyhow::anyhow!("proxy startup task failed"))?;
        wait.armed = false;
        result
    }

    async fn build_generation<R>(
        config: Config,
        resolver: R,
        inspection: InspectionRuntime,
        upstream_tls: Option<TlsClientConfig>,
        auth_override: Option<AuthState>,
        generation: Arc<Generation>,
        _options: StartOptions,
    ) -> Result<Self>
    where
        R: DnsAddressResolver + Clone + Send + Sync + 'static,
    {
        let limits = config.limits();
        let admission = generation.gate();
        // Never accept a scope from outside: only this one is tied to the gate.
        let (scope, driver) = engine_scope(admission.clone());
        generation
            .attach(TaskLabel::ShutdownDriver, tokio::spawn(driver), false)
            .map_err(|_| anyhow::anyhow!("proxy shutdown ownership unavailable"))?;

        #[cfg(test)]
        if let Some(sidecar) = _options.sidecar {
            generation
                .attach(TaskLabel::Sidecar, sidecar, false)
                .map_err(|_| anyhow::anyhow!("proxy sidecar ownership unavailable"))?;
        }
        #[cfg(test)]
        if let Some(pause) = _options.pause {
            let _ = pause.entered.send(generation.clone());
            tokio::select! {
                biased;
                _ = admission.closed() => return Err(anyhow::anyhow!("proxy startup cancelled")),
                _ = pause.proceed => {}
            }
        }

        let egress = GenerationConnector {
            inner: EgressConnector::new(
                EgressPolicy::from_config(&config),
                resolver,
                Duration::from_millis(limits.connect_timeout_ms),
            ),
            admission: admission.clone(),
        };

        // CONNECT: establish egress BEFORE the 200, then relay an opaque raw
        // tunnel with idle + first-byte budgets. No TLS is terminated here.
        let relay = IoForwardService::new(scope.clone())
            .with_idle_timeout(Duration::from_secs(limits.tunnel_idle_secs))
            .with_first_byte_timeout(Duration::from_secs(limits.request_timeout_secs))
            .with_first_byte_timeout_start(FirstByteTimeoutStart::ClientFirstByte);
        let connect = UpgradeBypassGuard::new(EagerHttpProxyConnector::new(egress.clone(), relay));
        let noop =
            service_fn(|_req: Request| async { Ok::<_, Infallible>(Response::new(Body::empty())) })
                .boxed();
        let upgrade: Upgrade = UpgradeLayer::new(scope.clone(), MethodMatcher::CONNECT, connect)
            .into_layer(noop.clone());

        // OPTIONAL inspection: same validated egress socket, wrapped in normal
        // upstream TLS with hostname verification before the 200, then a
        // downstream TLS acceptor over the issued short-lived leaf. There is
        // no separate dial and no fallback to the opaque upgrade on failure.
        let inspect_upgrade = match inspection.signer.as_ref() {
            Some(signer) => {
                let upstream_config = without_tls_resumption(
                    upstream_tls.unwrap_or_else(|| TlsClientConfig::new().with_alpn_http_1()),
                );
                let tls_egress = HandshakeTimeoutConnector::new(
                    TlsConnector::secure(egress.clone()).with_base_config(upstream_config),
                    inspection.handshake_timeout,
                );
                let session_secs = limits
                    .request_timeout_secs
                    .max(inspection.handshake_timeout.as_secs());
                let inspect_relay = InspectRelay::new(
                    scope.clone(),
                    admission.clone(),
                    RelayLimits {
                        header_timeout: Duration::from_secs(limits.request_timeout_secs),
                        body_deadline: Duration::from_secs(limits.request_timeout_secs),
                        max_body_bytes: limits.max_body_bytes,
                        session_timeout: Duration::from_secs(session_secs),
                    },
                );
                let eager = EagerHttpProxyConnector::new(tls_egress, inspect_relay);
                let prepared = UpgradeBypassGuard::new(PrepareInspection::new(
                    eager,
                    signer.clone(),
                    inspection.leaf_validity_secs,
                ));
                let inspected: Upgrade =
                    UpgradeLayer::new(scope.clone(), MethodMatcher::CONNECT, prepared)
                        .into_layer(noop);
                Some(inspected)
            }
            None => None,
        };

        // Ordinary HTTP: dial only through the same egress policy, strip
        // hop-by-hop credentials and forwarding metadata via Rama layers.
        let adapter = HttpConnectRequestAdapter::new(egress);
        let http_connector = HttpConnector::new(adapter, scope.clone());
        // Verified session evidence is worker-internal: strip it as explicitly
        // as the proxy credential so it never reaches an origin.
        //
        // Hop-by-hop scrubbing runs on BOTH hops. The request layers run before
        // the origin dial; the response layer runs after the origin reply and
        // before it reaches the downstream client. Without the response layer
        // an origin (or anything on that hop) could plant `Connection`-
        // nominated fields, `Proxy-Authenticate` or other hop-by-hop state
        // that would otherwise escape to the client. Locally generated
        // responses (407/403/413/502/504) never pass through this stack, so
        // their required `Proxy-Authenticate` challenge stays intact.
        //
        // The strict variants matter: Rama's plain `hop_by_hop` passes on
        // upgrades, trailers and the proxy credential.
        let forward: Forward = (
            RemoveResponseHeaderLayer::hop_by_hop_strict(),
            RemoveResponseHeaderLayer::proxy_auth(),
            RemoveRequestHeaderLayer::exact(header::HeaderName::from_static(
                SESSION_EVIDENCE_HEADER,
            )),
            RemoveRequestHeaderLayer::forwarding_metadata(),
            RemoveRequestHeaderLayer::hop_by_hop_strict(),
            RemoveRequestHeaderLayer::proxy_auth(),
        )
            .into_layer(ValidatedUpstreamResponse {
                inner: ForwardClient::new(
                    http_connector,
                    Duration::from_secs(limits.request_timeout_secs),
                ),
            })
            .boxed();

        let now = Utc::now();
        let policy = Arc::new(config.policy(now));
        // Every configured device is available to a centrally issued credential,
        // not only devices named by a static bootstrap client. The credential
        // itself must still carry a bound, configured device id and matching kind.
        let household_id =
            HouseholdId::from_str(&config.household_id).expect("household validated");
        let devices = config
            .devices
            .iter()
            .map(|device| {
                let built = vantyr_network_policy::Device {
                    id: DeviceId::from_str(&device.id).expect("device id validated"),
                    household_id,
                    label: device.label.clone().unwrap_or_else(|| device.id.clone()),
                    kind: device.kind.clone(),
                    shared: device.shared,
                    default_profile: device.default_profile.clone(),
                    capabilities: device.capabilities.clone(),
                };
                (device.id.clone(), built)
            })
            .collect();
        let observations = ProxyObservations::new(policy.event_retention_secs);
        generation
            .own_observations(observations.clone())
            .map_err(|_| anyhow::anyhow!("proxy observation ownership unavailable"))?;
        generation
            .attach(
                TaskLabel::Pruner,
                observations.start_pruner().into_task(),
                true,
            )
            .map_err(|_| anyhow::anyhow!("proxy pruner ownership unavailable"))?;
        let service = ProxyService {
            auth: Arc::new(auth_override.unwrap_or_else(|| AuthState::new(&config))),
            policy,
            filter: _options.filter,
            devices,
            upgrade,
            inspect_upgrade,
            inspection,
            forward,
            heartbeat_ttl_secs: Config::heartbeat_ttl_secs(),
            max_body_bytes: limits.max_body_bytes,
            body_deadline: Duration::from_secs(limits.request_timeout_secs),
            observations: observations.clone(),
            admission: admission.clone(),
        };

        let mut http_server = HttpServer::new_http1(scope.clone());
        http_server.http1_mut().set_max_headers(64);
        // A silent or partial request head must not hold the permit forever.
        limit_head_time(
            http_server.http1_mut(),
            Duration::from_secs(limits.request_timeout_secs),
        );
        http_server
            .http1_mut()
            .try_set_max_buf_size(limits.max_header_bytes)
            .map_err(|error| anyhow::anyhow!("invalid header limit: {error}"))?;
        let http_service = BodyLimitLayer::request_only(limits.max_body_bytes)
            .into_layer(http_server.service(service));
        let limited = LimitedService {
            inner: http_service,
            permits: Arc::new(Semaphore::new(limits.max_connections)),
            // A little longer than the upstream deadline so an honest 504 or
            // 502 can still be written before the client socket is failed.
            ingress_write_timeout: Duration::from_secs(limits.request_timeout_secs + 1),
            admission: admission.clone(),
            tls: _options.ingress_tls,
            handshake_timeout: Duration::from_secs(
                config
                    .transport_tls
                    .as_ref()
                    .map_or(10, |tls| tls.handshake_timeout_secs),
            ),
        };

        let tcp = tokio::select! {
            biased;
            _ = admission.closed() => return Err(anyhow::anyhow!("proxy startup cancelled")),
            result = RamaTcpListener::bind_address(config.bind_addr(), scope.clone()) =>
                result.map_err(|error| anyhow::anyhow!("bind failed: {error}"))?,
        };
        let bind_addr = tcp.local_addr()?;
        generation
            .record_bound(bind_addr)
            .map_err(|_| anyhow::anyhow!("proxy bound address reservation unavailable"))?;
        // `TcpListener::serve` holds the engine scope and stops accepting
        // when shutdown is triggered.
        let task = tokio::spawn(tcp.serve(limited));
        generation
            .attach(TaskLabel::Listener, task, false)
            .map_err(|_| anyhow::anyhow!("proxy listener ownership unavailable"))?;
        Ok(Self {
            bind_addr,
            generation,
            observations,
        })
    }

    pub fn bind_addr(&self) -> SocketAddr {
        self.bind_addr
    }

    /// In-memory worker evidence only. The owning application must authorize
    /// household/device access; this is not a public HTTP endpoint or proof
    /// that all traffic used the worker.
    pub fn observations(&self) -> ProxyObservations {
        self.observations.clone()
    }

    /// Begin shutdown and return true only after the retained engine joins
    /// produce an actual stop proof. On false, keep this facade and retry;
    /// neither pending nor failed cleanup permits a replacement takeover.
    pub async fn stop_and_confirm(&mut self, budget: Duration) -> bool {
        matches!(self.stop_checked(budget).await, StopOutcome::Stopped(_))
    }

    /// Compatibility facade: unresolved cleanup stays in the process registry.
    /// Returning from this consuming method is not a successful Disabled proof.
    pub async fn stop(mut self) {
        match self.stop_checked(Duration::from_secs(2)).await {
            StopOutcome::Stopped(proof) => tracing::debug!(
                generation_id = %proof.generation_id(),
                startup = ?proof.startup_join(),
                listener = ?proof.listener_join(),
                pruner = ?proof.pruner_join(),
                sidecar = ?proof.sidecar_join(),
                "proxy generation tracked work stopped"
            ),
            StopOutcome::Pending {
                generation_id,
                pending,
            } => tracing::warn!(
                %generation_id, pending_generation = %pending.generation_id(),
                unresolved = pending.unresolved(),
                "proxy generation cleanup pending; reservation retained"
            ),
            StopOutcome::Failed {
                generation_id,
                failure,
                pending,
            } => tracing::warn!(
                %generation_id, ?failure, pending_generation = %pending.generation_id(),
                unresolved = pending.unresolved(),
                "proxy generation cleanup failed; reservation retained"
            ),
        }
    }

    pub(crate) fn begin_stop(&mut self) {
        self.generation.begin_stop();
    }

    pub(crate) async fn stop_checked(&mut self, budget: Duration) -> StopOutcome {
        self.begin_stop();
        self.generation.wait_stopped(budget).await
    }

    #[cfg(test)]
    pub(crate) fn generation_id(&self) -> Uuid {
        self.generation.id()
    }

    #[cfg(test)]
    pub(crate) fn generation(&self) -> &Arc<Generation> {
        &self.generation
    }
}

impl ProxyService {
    async fn handle(&self, request: Request) -> Response {
        if self.admission.is_closed() {
            return status(
                StatusCode::SERVICE_UNAVAILABLE,
                "proxy generation is stopping",
            );
        }
        // Only HTTP/1 is served. h2/WebSocket are rejected explicitly rather
        // than silently falling through to an unchecked protocol branch.
        if request.version() == Version::HTTP_2 {
            return status(
                StatusCode::HTTP_VERSION_NOT_SUPPORTED,
                "HTTP/2 is not supported by Vantyr Proxy in this milestone",
            );
        }
        // A present `Connection` must decode as a comma list of tokens. Rama's
        // hop-by-hop scrubber uses typed decoding, so a malformed list would
        // silently lose the nominations while the named headers still escape.
        // Reject the request before any egress or auth rather than forward an
        // unchecked nomination.
        if request.headers().typed_try_get::<Connection>().is_err() {
            return status(StatusCode::BAD_REQUEST, "malformed Connection header");
        }
        if request.headers().contains_key(header::UPGRADE)
            || request
                .headers()
                .get_all(header::CONNECTION)
                .iter()
                .any(|value| {
                    value.to_str().is_ok_and(|v| {
                        v.split(',')
                            .any(|t| t.trim().eq_ignore_ascii_case("upgrade"))
                    })
                })
        {
            return status(
                StatusCode::METHOD_NOT_ALLOWED,
                "WebSocket and other HTTP upgrades are not supported in this milestone",
            );
        }

        let is_connect = request.method() == rama::http::Method::CONNECT;
        // The ordinary forwarding path terminates plaintext HTTP only: its
        // connector wraps the validated egress TCP socket directly, with no
        // upstream TLS mode. A non-CONNECT absolute URI with any other scheme
        // (https, ftp, ...) must be rejected here rather than emitted as
        // cleartext HTTP to an approved host/port. CONNECT is the sole TLS
        // route and keeps its own authority-form target.
        if !is_connect {
            if let Some(scheme) = request.uri().scheme_str() {
                if !scheme.eq_ignore_ascii_case("http") {
                    return status(
                        StatusCode::BAD_REQUEST,
                        "only http targets are supported here; use CONNECT for TLS",
                    );
                }
            }
        }
        let command = if is_connect {
            COMMAND_PROXY_CONNECT
        } else {
            COMMAND_PROXY_HTTP
        };
        // A supplied receipt must remain distinct from absence. Evidence is
        // one artifact: reject non-text and duplicate fields before any egress
        // rather than selecting one value or downgrading to device-only auth.
        let evidence_headers = request.headers().get_all(SESSION_EVIDENCE_HEADER);
        let mut evidence_values = evidence_headers.iter();
        let evidence = match evidence_values.next() {
            Some(value) => match value.to_str() {
                Ok(value) if evidence_values.next().is_none() => Some(value),
                _ => return status(StatusCode::FORBIDDEN, EvidenceFailure::Malformed.code()),
            },
            None => None,
        };
        let client = match self
            .auth
            .authenticate_with_session(&request, evidence, command, Utc::now())
            .await
        {
            Ok(client) => client,
            // A presented but unverifiable receipt denies the whole request;
            // it can never silently fall back to a person-bearing identity.
            Err(AuthError::Evidence(failure)) => {
                return status(StatusCode::FORBIDDEN, failure.code());
            }
            Err(_) => return proxy_authentication_required(),
        };
        if self.admission.is_closed() {
            return status(
                StatusCode::SERVICE_UNAVAILABLE,
                "proxy generation is stopping",
            );
        }
        let Some((host, path)) = target(&request) else {
            return status(StatusCode::BAD_REQUEST, "missing request authority");
        };
        let path = if is_connect {
            path
        } else {
            match crate::config::map_rule_path(&path) {
                Ok(path) => path,
                Err(_) => {
                    return status(
                        StatusCode::BAD_REQUEST,
                        "request path is ambiguous or out of bounds",
                    );
                }
            }
        };
        let Some(base_device) = self.devices.get(&client.device_id) else {
            return status(
                StatusCode::FORBIDDEN,
                "no device is linked to this credential",
            );
        };
        // A bootstrap client may carry an explicit static profile override.
        // Apply it exactly as `Config::device_for` did before the centrally
        // issued credential path was added; a centrally issued credential has
        // no override and keeps the device default.
        let device = match client.profile.as_deref() {
            Some(profile) => {
                let mut overridden = base_device.clone();
                overridden.default_profile = profile.to_owned();
                overridden
            }
            None => base_device.clone(),
        };
        let mut decision = evaluate(
            &self.policy,
            &EvaluationContext {
                now: Utc::now(),
                device: &device,
                session: client.verified.as_ref().map(|v| &v.session),
                assignments: client
                    .verified
                    .as_ref()
                    .map(|v| v.assignments.as_slice())
                    .unwrap_or(&[]),
                connections: &[],
                action: if is_connect {
                    Action::HttpConnect { host: host.clone() }
                } else {
                    Action::HttpRequest {
                        host: host.clone(),
                        path: path.clone(),
                    }
                },
                heartbeat_ttl_secs: self.heartbeat_ttl_secs,
            },
        );
        let filter_source = crate::blocking::apply(self.filter.as_deref(), &host, &mut decision);
        let observation = if !is_connect || filter_source.is_some() {
            let target =
                request.connector_authority_with_default_port(if is_connect { 443 } else { 80 });
            target.map(|target| HttpObservation {
                event_id: uuid::Uuid::new_v4(),
                at: Utc::now(),
                household_id: self.policy.household_id,
                device_id: device.id,
                credential_id: client.id,
                verified_person_id: client.verified.as_ref().and_then(|v| v.person),
                visibility: if is_connect {
                    HttpVisibility::Connect
                } else {
                    HttpVisibility::PlainHttp
                },
                method: if request.method().as_str().len() <= 16 {
                    request.method().as_str().into()
                } else {
                    "OTHER".into()
                },
                origin: format!("{}://{target}", if is_connect { "connect" } else { "http" }),
                path: if is_connect { String::new() } else { path },
                allowed: decision.allow,
                reason_code: decision.reason_code.clone(),
                filter_source,
                response_status: None,
                policy_revision: self.policy.revision,
            })
        } else {
            None
        };
        if !decision.allow {
            if let Some(mut observation) = observation {
                observation.response_status = Some(403);
                self.observations.record(observation, Utc::now());
            }
            // Reason codes are static policy identifiers, not secrets.
            return status(StatusCode::FORBIDDEN, &decision.reason_code);
        }

        // Enforce the configured body budget before dialling the upstream.
        // `Body::limited` additionally bounds streamed bodies with no declared
        // length, so either shape cannot exceed the limit.
        let declared = request
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<usize>().ok());
        if declared.is_some_and(|len| len > self.max_body_bytes) {
            if let Some(mut observation) = observation {
                observation.response_status = Some(413);
                self.observations.record(observation, Utc::now());
            }
            let mut response = status(StatusCode::PAYLOAD_TOO_LARGE, "request body exceeds limit");
            response
                .headers_mut()
                .insert(header::CONNECTION, HeaderValue::from_static("close"));
            return response;
        }

        // Linearized forwarding admission. Closing the gate prevents NEW
        // admissions; previously admitted/transmitted traffic may arrive later.
        if !self.admission.admit() {
            return status(
                StatusCode::SERVICE_UNAVAILABLE,
                "proxy generation is stopping",
            );
        }
        if request.method().eq(&rama::http::Method::CONNECT) {
            // Choose the path only after credential, policy, body and target
            // validation above. Both paths use the same egress connector, so
            // an exception can never widen the destination.
            let Some(target) = request.connector_authority_with_default_port(443) else {
                return status(StatusCode::BAD_REQUEST, "missing CONNECT authority");
            };
            let mode = self.inspection.mode_for_authenticated(
                &client.id,
                client
                    .credential
                    .as_ref()
                    .map(|credential| credential.device_id),
                &target.host.to_str(),
                target.port,
                Utc::now(),
            );
            if mode == InspectionMode::Opaque
                && requires_http_inspection(
                    &self.policy,
                    &EvaluationContext {
                        now: Utc::now(),
                        device: &device,
                        session: client.verified.as_ref().map(|v| &v.session),
                        assignments: client
                            .verified
                            .as_ref()
                            .map(|v| v.assignments.as_slice())
                            .unwrap_or(&[]),
                        connections: &[],
                        action: Action::HttpConnect { host: host.clone() },
                        heartbeat_ttl_secs: self.heartbeat_ttl_secs,
                    },
                )
            {
                return status(StatusCode::FORBIDDEN, "inspection_required_by_url_policy");
            }
            request.extensions().insert(InspectionModeMarker(mode));
            if mode == InspectionMode::Inspect {
                request.extensions().insert(InspectPolicy::new(
                    self.auth.clone(),
                    &client,
                    crate::inspection::InspectionPolicySnapshot {
                        policy: self.policy.clone(),
                        filter: self.filter.clone(),
                        device,
                    },
                    self.observations.clone(),
                    self.heartbeat_ttl_secs,
                    self.admission.clone(),
                ));
            }
            return match mode {
                InspectionMode::Opaque => match self.upgrade.serve(request).await {
                    Ok(response) => response,
                    Err(never) => match never {},
                },
                InspectionMode::Inspect => match self.inspect_upgrade.as_ref() {
                    Some(upgrade) => match upgrade.serve(request).await {
                        Ok(response) => response,
                        Err(never) => match never {},
                    },
                    None => status(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "inspection is not available",
                    ),
                },
            };
        }
        if matches!(
            request.method(),
            &rama::http::Method::GET
                | &rama::http::Method::HEAD
                | &rama::http::Method::POST
                | &rama::http::Method::PUT
                | &rama::http::Method::PATCH
                | &rama::http::Method::DELETE
                | &rama::http::Method::OPTIONS
        ) {
            let (parts, body) = request.into_parts();
            let body = deadline_body(body.limited(self.max_body_bytes), self.body_deadline);
            let request = Request::from_parts(parts, body);
            let response = match self.forward.serve(request).await {
                // The response body is streamed after `conn.serve` returned;
                // bound that stream too, or a stalled body escapes the
                // request deadline entirely.
                Ok(response) => response.map(|body| deadline_body(body, self.body_deadline)),
                Err(ForwardError::Deadline) => {
                    let mut response = status(
                        StatusCode::GATEWAY_TIMEOUT,
                        "upstream request deadline exceeded",
                    );
                    // Close the client connection so its semaphore permit is
                    // released and the next client can be served immediately.
                    response
                        .headers_mut()
                        .insert(header::CONNECTION, HeaderValue::from_static("close"));
                    response
                }
                Err(ForwardError::Upstream(_error)) => {
                    // Engine errors may contain request details. Keep default
                    // diagnostics free of raw URLs, headers and credentials.
                    tracing::warn!("upstream request failed");
                    let mut response = status(StatusCode::BAD_GATEWAY, "upstream request failed");
                    response
                        .headers_mut()
                        .insert(header::CONNECTION, HeaderValue::from_static("close"));
                    response
                }
            };
            if let Some(mut observation) = observation {
                observation.response_status = Some(response.status().as_u16());
                self.observations.record(observation, Utc::now());
            }
            return response;
        }
        if let Some(mut observation) = observation {
            observation.response_status = Some(405);
            self.observations.record(observation, Utc::now());
        }
        status(StatusCode::METHOD_NOT_ALLOWED, "unsupported proxy method")
    }
}

impl Service<Request> for ProxyService {
    type Output = Response;
    type Error = Infallible;

    async fn serve(&self, request: Request) -> Result<Response, Infallible> {
        let mut response = self.handle(request).await;
        add_missing_date(&mut response);
        Ok(response)
    }
}

/// Rama's HTTP server no longer adds `Date` itself.
pub(crate) fn add_missing_date(response: &mut Response) {
    if !response.headers().contains_key(header::DATE) {
        response.headers_mut().typed_insert(DateNow::new());
    }
}

fn target(request: &Request) -> Option<(String, String)> {
    if request.uri().fragment().is_some() {
        return None;
    }
    let host = match request.uri().authority() {
        Some(authority) => {
            if authority.userinfo().is_some() || matches!(authority.port(), OptPort::Empty) {
                return None;
            }
            authority.host().to_str().into_owned()
        }
        None => {
            let mut values = request.headers().get_all(header::HOST).iter();
            let value = values.next()?.to_str().ok()?;
            if values.next().is_some() {
                return None;
            }
            let authority = HostWithOptPort::try_from(value).ok()?;
            if matches!(authority.port, OptPort::Empty) {
                return None;
            }
            authority.host.to_str().into_owned()
        }
    };
    let path = request
        .uri()
        .path()
        .map(|path| path.to_string())
        .unwrap_or_else(|| "/".to_owned());
    Some((host, path))
}

fn status(code: StatusCode, message: &str) -> Response {
    let mut response = Response::new(Body::from(message.to_owned()));
    *response.status_mut() = code;
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_uses_authority_then_host_header() {
        let absolute = Request::builder()
            .uri("http://example.test/a/b?q=1")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            target(&absolute).unwrap(),
            ("example.test".to_owned(), "/a/b".to_owned())
        );
        let authority = Request::builder()
            .uri(rama::net::uri::Uri::parse_authority_form("example.test:443").unwrap())
            .body(Body::empty())
            .unwrap();
        assert_eq!(target(&authority).unwrap().0, "example.test");
        let origin = Request::builder()
            .uri("/x")
            .header(header::HOST, "example.test:8080")
            .body(Body::empty())
            .unwrap();
        assert_eq!(target(&origin).unwrap().0, "example.test");
    }
}
