//! Verified encrypted UPSTREAM transports (DoT / DoH / DoQ) and bounded
//! plaintext forwarding, built on the pinned Hickory resolver. This module owns
//! ONLY THE UPSTREAM/FORWARDING SIDE: the encrypted SERVER listeners (DoT/DoH/
//! DoQ) are prepared and registered elsewhere from the same protected
//! certificate custody. There is no *implicit* fallback to plaintext, system
//! resolvers, the root pool or another route; no opportunistic encryption and
//! no custom wire/TLS code: only NameServerConfig and a maintained rustls
//! client config, with a thin ZoneHandler that forwards through a Resolver
//! built with explicit options. An optional operator-declared fallback is
//! applied by one thin ZoneHandler wrapper, only on a typed unreachable error
//! from an explicitly plaintext primary.
//!
//! Every root or route forwarder uses the SAME `ResolverOpts` shape (partitioned
//! cache size, TTL bounds, hosts-file mode) and registers its resolver with one
//! `CacheControl` handle. That handle is the only cache-clear operation in this
//! crate; it is a runtime primitive, not a dashboard API. Canonical SafeSearch
//! targets are followed through the maintained `Catalog` and the selected
//! `ZoneHandler`, never through a second resolver or a resolver registry.

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Result};
use hickory_resolver::config::{NameServerConfig, ResolverConfig, ResolverOpts};
use hickory_resolver::net::NetError;
use hickory_resolver::{Hosts, Resolver};
use hickory_server::proto::rr::{LowerName, Name, Record, RecordType};
use hickory_server::server::Request;
use hickory_server::zone_handler::{
    AuthLookup, AxfrPolicy, Catalog, LookupControlFlow, LookupError, LookupOptions, ZoneHandler,
    ZoneType,
};
use rustls::pki_types::CertificateDer;
use rustls::{ClientConfig, RootCertStore};

use crate::config::EncryptedUpstreamSpec;
use crate::upstream_scope::{QueryScope, ScopedProvider};

/// Cloned resolver handles whose maintained response caches can be cleared as
/// one coherent operation on the currently applied snapshot.
#[derive(Clone, Debug, Default)]
pub(crate) struct CacheControl {
    resolvers: Vec<Resolver<ScopedProvider>>,
}

impl CacheControl {
    pub(crate) fn extend(&mut self, other: Self) {
        self.resolvers.extend(other.resolvers);
    }
    pub(crate) fn register(&mut self, resolver: &Resolver<ScopedProvider>) {
        self.resolvers.push(resolver.clone());
    }

    /// Number of actual resolvers registered in this snapshot. Every primary
    /// and every explicit fallback resolver consumes one slot; a `Default`
    /// marker consumes none because it aliases the root handler. Used by the
    /// cache-budget tests, not by any runtime selection.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.resolvers.len()
    }

    #[cfg(test)]
    pub(crate) fn configured_cache_entries(&self) -> u64 {
        self.resolvers
            .iter()
            .map(|resolver| resolver.options().cache_size)
            .sum()
    }

    #[cfg(test)]
    pub(crate) fn resolver_options(&self) -> Vec<&ResolverOpts> {
        self.resolvers
            .iter()
            .map(|resolver| resolver.options())
            .collect()
    }

    /// Clear every upstream cache in this snapshot. In-flight lookups that
    /// already captured one of these resolvers may repopulate an entry after
    /// this returns; this is a clear, not a flush barrier.
    pub(crate) fn clear(&self) {
        for resolver in &self.resolvers {
            resolver.clear_cache();
        }
    }
}

/// Follow an official SafeSearch canonical target through the SAME maintained
/// routing decision and SAME selected zone handler that ordinary forwarding
/// uses. `Catalog::find` is the one longest-DNS-label-suffix selector; calling
/// `lookup` on its handler also honours a local authoritative target without
/// any network egress. There is no resolver map, no second suffix walk, no
/// custom DNS resolver and no root fallback: a Skip, an error, no handler or a
/// chained (multiple) handler fails closed so the caller returns SERVFAIL.
pub(crate) async fn lookup_target_records(
    catalog: &Catalog,
    name: &Name,
    rtype: RecordType,
) -> Result<Vec<Record>> {
    let lower: LowerName = name.clone().into();
    let handlers = catalog
        .find(&lower)
        .ok_or_else(|| anyhow::anyhow!("no zone handler routes SafeSearch target {name}"))?;
    if handlers.len() != 1 {
        bail!(
            "SafeSearch target {name} resolves to {} zone handlers",
            handlers.len()
        );
    }
    let result = handlers[0]
        .lookup(&lower, rtype, None, LookupOptions::default())
        .await
        .map_result()
        .ok_or_else(|| anyhow::anyhow!("zone handler skipped SafeSearch target {name}"))?;
    let lookup =
        result.map_err(|error| anyhow::anyhow!("SafeSearch target lookup failed: {error}"))?;
    Ok(lookup.iter().cloned().collect())
}

/// Build a resolver from explicit name servers and options. `hosts` is an
/// injectable, maintained `Hosts` table used by tests; production leaves it
/// unset so Hickory applies `ResolverOpts::use_hosts_file` normally.
fn build_resolver(
    servers: Vec<NameServerConfig>,
    options: ResolverOpts,
    tls: Option<ClientConfig>,
    hosts: Option<Arc<Hosts>>,
    scope: QueryScope,
) -> Result<Resolver<ScopedProvider>> {
    let config = ResolverConfig::from_name_servers(servers);
    let builder = Resolver::builder_with_config(config, ScopedProvider::new(scope));
    let builder = match tls {
        Some(tls) => builder.with_tls_config(tls),
        None => builder,
    };
    let mut resolver = builder
        .with_options(options)
        .build()
        .map_err(|error| anyhow::anyhow!("resolver failed to build: {error}"))?;
    if let Some(hosts) = hosts {
        resolver.set_hosts(hosts);
    }
    Ok(resolver)
}

/// Shared lookup body for both forwarders. It uses only the maintained
/// `Resolver::lookup`, so the response cache and TTL bounds are applied by
/// Hickory rather than by any local cache code.
async fn forward_lookup(
    resolver: &Resolver<ScopedProvider>,
    name: &LowerName,
    rtype: RecordType,
) -> LookupControlFlow<AuthLookup> {
    let mut name: Name = name.clone().into();
    name.set_fqdn(false);
    match resolver.lookup(name, rtype).await {
        Ok(lookup) => LookupControlFlow::Continue(Ok(AuthLookup::from(lookup))),
        Err(error) => LookupControlFlow::Continue(Err(LookupError::from(error))),
    }
}

/// Typed, returned-error-only classification for an explicit fallback. No
/// error-string parsing and no broad `is_transport_error`: NXDOMAIN/NODATA,
/// REFUSED/SERVFAIL, integrity errors, backpressure, TLS/name failures and
/// unknown future variants are all terminal. A maintained resolver pool may
/// report one aggregate `Timeout` after trying several peers, so this cannot
/// claim visibility of every earlier peer response; that is why the allowlist
/// is deliberately narrow and only a plaintext primary may use it.
fn is_unreachable(flow: &LookupControlFlow<AuthLookup>) -> bool {
    let error = match flow {
        LookupControlFlow::Continue(Err(error)) => error,
        _ => return false,
    };
    match error {
        LookupError::NetError(NetError::Timeout) => true,
        LookupError::NetError(NetError::Io(error)) => matches!(
            error.kind(),
            io::ErrorKind::ConnectionRefused
                | io::ErrorKind::NetworkUnreachable
                | io::ErrorKind::HostUnreachable
                | io::ErrorKind::TimedOut
                | io::ErrorKind::NotConnected
        ),
        _ => false,
    }
}

/// One thin wrapper over an already-built primary handler and an
/// already-built explicit fallback handler. It owns no resolver, cache,
/// transport, registry or health engine: both handlers were built by
/// `build_forwarder` with the shared options and one `CacheControl`. It is
/// registered as the single handler at its suffix, so SafeSearch glue follows
/// exactly the same selected handler and fallback as an ordinary query.
pub(crate) struct FallbackZoneHandler {
    primary: Arc<dyn ZoneHandler>,
    fallback: Arc<dyn ZoneHandler>,
    origin: LowerName,
    deadline: Duration,
}

impl FallbackZoneHandler {
    pub(crate) fn new(
        primary: Arc<dyn ZoneHandler>,
        fallback: Arc<dyn ZoneHandler>,
        deadline: Duration,
    ) -> Self {
        let origin = primary.origin().clone();
        Self {
            primary,
            fallback,
            origin,
            deadline,
        }
    }

    // Bound the entire lookup, including any maintained CNAME-following work,
    // so the primary cannot consume the secondary's reserved half.
    async fn lookup_stage(
        &self,
        handler: &dyn ZoneHandler,
        name: &LowerName,
        rtype: RecordType,
        request_info: Option<&hickory_server::server::RequestInfo<'_>>,
        lookup_options: LookupOptions,
    ) -> LookupControlFlow<AuthLookup> {
        match tokio::time::timeout(
            self.deadline / 2,
            handler.lookup(name, rtype, request_info, lookup_options),
        )
        .await
        {
            Ok(result) => result,
            Err(_) => LookupControlFlow::Continue(Err(LookupError::NetError(NetError::Timeout))),
        }
    }
}

#[async_trait::async_trait]
impl ZoneHandler for FallbackZoneHandler {
    fn zone_type(&self) -> ZoneType {
        ZoneType::External
    }

    fn axfr_policy(&self) -> AxfrPolicy {
        AxfrPolicy::Deny
    }

    fn origin(&self) -> &LowerName {
        &self.origin
    }

    async fn lookup(
        &self,
        name: &LowerName,
        rtype: RecordType,
        request_info: Option<&hickory_server::server::RequestInfo<'_>>,
        lookup_options: LookupOptions,
    ) -> LookupControlFlow<AuthLookup> {
        // ONE fixed ceiling for the two sequential attempts, derived from the
        // two existing per-resolver budgets. No new knob or queue is added.
        let attempt = async {
            let first = self
                .lookup_stage(
                    self.primary.as_ref(),
                    name,
                    rtype,
                    request_info,
                    lookup_options,
                )
                .await;
            if is_unreachable(&first) {
                self.lookup_stage(
                    self.fallback.as_ref(),
                    name,
                    rtype,
                    request_info,
                    lookup_options,
                )
                .await
            } else {
                first
            }
        };
        match tokio::time::timeout(self.deadline, attempt).await {
            Ok(result) => result,
            Err(_) => LookupControlFlow::Break(Err(LookupError::from(io::Error::other(
                "explicit upstream fallback deadline elapsed",
            )))),
        }
    }

    async fn search(
        &self,
        request: &Request,
        lookup_options: LookupOptions,
    ) -> (
        LookupControlFlow<AuthLookup>,
        Option<hickory_server::proto::rr::TSigResponseContext>,
    ) {
        let info = match request.request_info() {
            Ok(info) => info,
            Err(error) => return (LookupControlFlow::Break(Err(error)), None),
        };
        (
            self.lookup(
                info.query.name(),
                info.query.query_type(),
                Some(&info),
                lookup_options,
            )
            .await,
            None,
        )
    }

    async fn nsec_records(
        &self,
        _name: &LowerName,
        _lookup_options: LookupOptions,
    ) -> LookupControlFlow<AuthLookup> {
        LookupControlFlow::Continue(Err(LookupError::from(io::Error::other(
            "NSEC records are unavailable for a fallback forwarder",
        ))))
    }

    fn metrics_label(&self) -> &'static str {
        "fallback_forwarder"
    }
}

/// A root-zone forwarder over literal plaintext UDP/TCP name servers. It owns
/// its resolver so the same cache controls apply as to the encrypted path.
/// Config validation forbids mixing it with encrypted upstreams; there is no
/// silent fallback from one to the other.
pub(crate) struct PlaintextZoneHandler {
    resolver: Resolver<ScopedProvider>,
    origin: LowerName,
}

impl PlaintextZoneHandler {
    /// Test seam: inject a maintained `Hosts` table without touching the host
    /// file. Production always uses `None` (system hosts mode from options).
    #[doc(hidden)]
    pub(crate) fn with_scope(
        upstreams: &[SocketAddr],
        options: ResolverOpts,
        hosts: Option<Arc<Hosts>>,
        scope: QueryScope,
    ) -> Result<Self> {
        if upstreams.is_empty() {
            bail!("no plaintext upstreams configured");
        }
        let mut servers = Vec::with_capacity(upstreams.len());
        for upstream in upstreams {
            let mut server = NameServerConfig::udp_and_tcp(upstream.ip());
            for connection in &mut server.connections {
                connection.port = upstream.port();
            }
            servers.push(server);
        }
        Ok(Self {
            resolver: build_resolver(servers, options, None, hosts, scope)?,
            origin: Name::root().into(),
        })
    }

    pub(crate) fn resolver(&self) -> &Resolver<ScopedProvider> {
        &self.resolver
    }
}

#[async_trait::async_trait]
impl ZoneHandler for PlaintextZoneHandler {
    fn zone_type(&self) -> ZoneType {
        ZoneType::External
    }

    fn axfr_policy(&self) -> AxfrPolicy {
        AxfrPolicy::Deny
    }

    fn origin(&self) -> &LowerName {
        &self.origin
    }

    async fn lookup(
        &self,
        name: &LowerName,
        rtype: RecordType,
        _request_info: Option<&hickory_server::server::RequestInfo<'_>>,
        _lookup_options: LookupOptions,
    ) -> LookupControlFlow<AuthLookup> {
        forward_lookup(&self.resolver, name, rtype).await
    }

    async fn search(
        &self,
        request: &Request,
        lookup_options: LookupOptions,
    ) -> (
        LookupControlFlow<AuthLookup>,
        Option<hickory_server::proto::rr::TSigResponseContext>,
    ) {
        let info = match request.request_info() {
            Ok(info) => info,
            Err(error) => return (LookupControlFlow::Break(Err(error)), None),
        };
        (
            self.lookup(
                info.query.name(),
                info.query.query_type(),
                Some(&info),
                lookup_options,
            )
            .await,
            None,
        )
    }

    async fn nsec_records(
        &self,
        _name: &LowerName,
        _lookup_options: LookupOptions,
    ) -> LookupControlFlow<AuthLookup> {
        LookupControlFlow::Continue(Err(LookupError::from(io::Error::other(
            "NSEC records are unavailable for a plaintext forwarder",
        ))))
    }

    fn metrics_label(&self) -> &'static str {
        "plaintext_forwarder"
    }
}

/// A root-zone forwarder over verified DoT/DoH/DoQ name servers only.
pub(crate) struct EncryptedZoneHandler {
    resolver: Resolver<ScopedProvider>,
    origin: LowerName,
}

impl EncryptedZoneHandler {
    /// Maintained hosts-table injection seam mirroring the plaintext path.
    /// Production uses a system hosts file only when explicitly enabled in
    /// the shared resolver options; the default is disabled for both paths.
    #[doc(hidden)]
    pub(crate) fn with_scope(
        specs: &[EncryptedUpstreamSpec],
        options: ResolverOpts,
        hosts: Option<Arc<Hosts>>,
        scope: QueryScope,
    ) -> Result<Self> {
        if specs.is_empty() {
            bail!("no encrypted upstreams configured");
        }
        let mut servers = Vec::with_capacity(specs.len());
        for spec in specs {
            let ip = IpAddr::from_str(spec.bootstrap())
                .map_err(|_| anyhow::anyhow!("encrypted bootstrap is not an IP literal"))?;
            let name: Arc<str> = Arc::from(spec.server_name());
            let mut server = match spec {
                EncryptedUpstreamSpec::Dot { .. } => NameServerConfig::tls(ip, name),
                EncryptedUpstreamSpec::Doh { path, .. } => {
                    NameServerConfig::https(ip, name, Some(Arc::from(path.as_str())))
                }
                // Thin maintained mapping only: Hickory's QUIC client uses the
                // shared rustls verifier and selects the `doq` ALPN itself.
                EncryptedUpstreamSpec::H3 { path, .. } => {
                    NameServerConfig::h3(ip, name, Some(Arc::from(path.as_str())))
                }
                EncryptedUpstreamSpec::Doq { .. } => NameServerConfig::quic(ip, name),
            };
            server.connections[0].port = spec.port();
            servers.push(server);
        }
        let tls = client_config(specs)?;
        Ok(Self {
            resolver: build_resolver(servers, options, Some(tls), hosts, scope)?,
            origin: Name::root().into(),
        })
    }

    pub(crate) fn resolver(&self) -> &Resolver<ScopedProvider> {
        &self.resolver
    }
}

/// WebPKI roots plus any operator-supplied CA, with normal rustls name and
/// chain verification. Empty/unparseable CA material fails closed here. The
/// same config feeds DoT/DoH/DoQ; the maintained transports select their own
/// ALPN (single `doq` for QUIC), QUIC negotiates TLS 1.3 in the library, and no
/// insecure verifier or early-data flag is set here.
fn client_config(specs: &[EncryptedUpstreamSpec]) -> Result<ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    for spec in specs {
        if let Some(pem) = spec.ca_pem() {
            let certs = pem::parse_many(pem)
                .map_err(|_| anyhow::anyhow!("encrypted upstream CA is not valid PEM"))?;
            if certs.is_empty() {
                bail!("encrypted upstream CA contains no certificate");
            }
            for cert in certs {
                roots
                    .add(CertificateDer::from(cert.contents().to_vec()))
                    .map_err(|_| anyhow::anyhow!("encrypted upstream CA certificate is invalid"))?;
            }
        }
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    Ok(ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth())
}

#[async_trait::async_trait]
impl ZoneHandler for EncryptedZoneHandler {
    fn zone_type(&self) -> ZoneType {
        ZoneType::External
    }

    fn axfr_policy(&self) -> AxfrPolicy {
        AxfrPolicy::Deny
    }

    fn origin(&self) -> &LowerName {
        &self.origin
    }

    async fn lookup(
        &self,
        name: &LowerName,
        rtype: RecordType,
        _request_info: Option<&hickory_server::server::RequestInfo<'_>>,
        _lookup_options: LookupOptions,
    ) -> LookupControlFlow<AuthLookup> {
        forward_lookup(&self.resolver, name, rtype).await
    }

    async fn search(
        &self,
        request: &Request,
        lookup_options: LookupOptions,
    ) -> (
        LookupControlFlow<AuthLookup>,
        Option<hickory_server::proto::rr::TSigResponseContext>,
    ) {
        let info = match request.request_info() {
            Ok(info) => info,
            Err(error) => return (LookupControlFlow::Break(Err(error)), None),
        };
        (
            self.lookup(
                info.query.name(),
                info.query.query_type(),
                Some(&info),
                lookup_options,
            )
            .await,
            None,
        )
    }

    async fn nsec_records(
        &self,
        _name: &LowerName,
        _lookup_options: LookupOptions,
    ) -> LookupControlFlow<AuthLookup> {
        LookupControlFlow::Continue(Err(LookupError::from(io::Error::other(
            "NSEC records are unavailable for an encrypted forwarder",
        ))))
    }

    fn metrics_label(&self) -> &'static str {
        "encrypted_forwarder"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hickory_server::proto::op::ResponseCode;

    fn flow(error: LookupError) -> LookupControlFlow<AuthLookup> {
        LookupControlFlow::Continue(Err(error))
    }

    #[test]
    fn fallback_only_on_narrow_unreachable_returned_errors() {
        for error in [
            NetError::Timeout,
            NetError::Io(Arc::new(io::Error::from(io::ErrorKind::ConnectionRefused))),
            NetError::Io(Arc::new(io::Error::from(io::ErrorKind::NetworkUnreachable))),
            NetError::Io(Arc::new(io::Error::from(io::ErrorKind::HostUnreachable))),
            NetError::Io(Arc::new(io::Error::from(io::ErrorKind::TimedOut))),
            NetError::Io(Arc::new(io::Error::from(io::ErrorKind::NotConnected))),
        ] {
            assert!(is_unreachable(&flow(LookupError::NetError(error))));
        }
        assert!(!is_unreachable(&LookupControlFlow::Break(Err(
            LookupError::NetError(NetError::Timeout)
        ))));

        // Aggregate pool errors without a guaranteed cause, backpressure,
        // other IO kinds, DNS rcodes and unknown variants stay terminal.
        for error in [
            NetError::NoConnections,
            NetError::ConnectionClosed,
            NetError::Busy,
            NetError::Io(Arc::new(io::Error::from(io::ErrorKind::ConnectionReset))),
            NetError::Io(Arc::new(io::Error::from(io::ErrorKind::PermissionDenied))),
        ] {
            assert!(!is_unreachable(&flow(LookupError::NetError(error))));
        }
        assert!(!is_unreachable(&flow(LookupError::ResponseCode(
            ResponseCode::Refused
        ))));
        assert!(!is_unreachable(&flow(LookupError::NameExists)));
        assert!(!is_unreachable(&LookupControlFlow::Skip));
    }
}

#[cfg(test)]
mod deadline_tests {
    use super::*;

    #[tokio::test]
    async fn primary_work_cannot_consume_the_secondary_stage_budget() {
        let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let blackhole = tokio::spawn(async move {
            let mut buffer = [0; 4096];
            while socket.recv_from(&mut buffer).await.is_ok() {}
        });
        // Model a lookup doing more than one transport operation, such as a
        // CNAME chain. The wrapper must cap the whole lookup, not each send.
        let mut slow = ResolverOpts::default();
        slow.timeout = Duration::from_millis(50);
        slow.attempts = 100;
        slow.use_hosts_file = hickory_resolver::config::ResolveHosts::Never;
        let primary = Arc::new(
            PlaintextZoneHandler::with_scope(&[addr], slow, None, QueryScope::Unrestricted)
                .unwrap(),
        );
        let mut hosts = Hosts::default();
        hosts
            .read_hosts_conf("192.0.2.77 deadline.test\n".as_bytes())
            .unwrap();
        let mut fast = ResolverOpts::default();
        fast.use_hosts_file = hickory_resolver::config::ResolveHosts::Always;
        let backup = Arc::new(
            PlaintextZoneHandler::with_scope(
                &[addr],
                fast,
                Some(Arc::new(hosts)),
                QueryScope::Unrestricted,
            )
            .unwrap(),
        );
        let handler = FallbackZoneHandler::new(primary, backup, Duration::from_millis(500));
        let name: LowerName = Name::from_str("deadline.test.").unwrap().into();
        let result = handler
            .lookup(&name, RecordType::A, None, LookupOptions::default())
            .await
            .map_result()
            .unwrap();
        blackhole.abort();
        let _ = blackhole.await;
        let answer = result.expect("the secondary must retain its own stage budget");
        assert!(answer.iter().any(|record| matches!(&record.data, hickory_server::proto::rr::RData::A(data) if data.0 == std::net::Ipv4Addr::new(192, 0, 2, 77))));
    }
}
