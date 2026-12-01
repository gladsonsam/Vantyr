//! Typed pre-send boundary around the maintained connection provider.
//!
//! Resolver-owned alias following does not revisit Catalog. Every actual send
//! must therefore enforce its pool's namespace before handing the request to
//! Hickory's existing exchange, including internally generated queries.

use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;

use hickory_resolver::config::ConnectionConfig;
use hickory_resolver::net::runtime::TokioRuntimeProvider;
use hickory_resolver::net::xfer::{DnsExchange, DnsHandle, DnsResponseStream, FirstAnswer};
use hickory_resolver::net::{DnsError, NetError};
use hickory_resolver::proto::op::{DnsRequest, ResponseCode};
use hickory_resolver::proto::rr::rdata::opt::{ClientSubnet, EdnsOption};
use hickory_resolver::proto::rr::Name;
use hickory_resolver::{ConnectionProvider, PoolContext};

#[derive(Clone, Debug, Default)]
pub(crate) enum QueryScope {
    #[default]
    Unrestricted,
    Public,
    Private(Arc<[Name]>),
    FixedSubnet(Box<QueryScope>, ClientSubnet),
}

impl QueryScope {
    /// One explicit subnet per resolver instance. Caches can never mix caller-selected contexts.
    pub(crate) fn with_subnet(self, raw: Option<&str>) -> anyhow::Result<Self> {
        let Some(raw) = raw else { return Ok(self) };
        let subnet = raw.parse::<ipnet::IpNet>()?.trunc();
        Ok(Self::FixedSubnet(
            Box::new(self),
            ClientSubnet::new(subnet.addr(), subnet.prefix_len(), 0),
        ))
    }
    fn subnet(&self) -> Option<ClientSubnet> {
        match self {
            Self::FixedSubnet(_, subnet) => Some(*subnet),
            _ => None,
        }
    }

    fn allows(&self, name: &Name) -> bool {
        match self {
            Self::FixedSubnet(scope, _) => scope.allows(name),
            Self::Unrestricted => true,
            Self::Public => !crate::private_reverse::contains_guarded_name(name),
            Self::Private(origins) => origins.iter().any(|origin| origin.zone_of(name)),
        }
    }
}

#[derive(Clone)]
pub(crate) struct ScopedProvider {
    runtime: TokioRuntimeProvider,
    scope: QueryScope,
}

impl std::fmt::Debug for ScopedProvider {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ScopedProvider")
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

impl ScopedProvider {
    pub(crate) fn new(scope: QueryScope) -> Self {
        Self {
            runtime: TokioRuntimeProvider::default(),
            scope,
        }
    }
}

#[derive(Clone)]
pub(crate) struct ScopedConnection {
    inner: DnsExchange<TokioRuntimeProvider>,
    scope: QueryScope,
}

impl ConnectionProvider for ScopedProvider {
    type Conn = ScopedConnection;
    type FutureConn = Pin<Box<dyn Future<Output = Result<Self::Conn, NetError>> + Send>>;
    type RuntimeProvider = TokioRuntimeProvider;

    fn new_connection(
        &self,
        ip: IpAddr,
        config: &ConnectionConfig,
        cx: &PoolContext,
    ) -> Result<Self::FutureConn, NetError> {
        let connection = self.runtime.new_connection(ip, config, cx)?;
        let scope = self.scope.clone();
        Ok(Box::pin(async move {
            Ok(ScopedConnection {
                inner: connection.await?,
                scope,
            })
        }))
    }

    fn runtime_provider(&self) -> &Self::RuntimeProvider {
        &self.runtime
    }
}

impl DnsHandle for ScopedConnection {
    type Response = DnsResponseStream;
    type Runtime = TokioRuntimeProvider;

    fn is_verifying_dnssec(&self) -> bool {
        self.inner.is_verifying_dnssec()
    }
    fn is_using_edns(&self) -> bool {
        self.inner.is_using_edns()
    }

    fn send(&self, mut request: DnsRequest) -> Self::Response {
        if request
            .queries
            .iter()
            .any(|query| !self.scope.allows(query.name()))
        {
            // A semantic refusal is terminal for one maintained pool attempt
            // and outside the explicit transport-only fallback allowlist.
            // RetryDnsHandle may repeat the local refusal within its existing
            // retry bound; each attempt is rejected before inner.send.
            return NetError::Dns(DnsError::ResponseCode(ResponseCode::Refused)).into();
        }
        if let Some(subnet) = self.scope.subnet() {
            request
                .edns
                .get_or_insert_with(Default::default)
                .options_mut()
                .insert(EdnsOption::Subnet(subnet));
        }
        let response = self.inner.send(request);
        DnsResponseStream::from(Box::pin(async move { response.first_answer().await }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_scope_checks_every_registry_origin_and_label_boundary() {
        for origin in crate::private_reverse::origins() {
            assert!(!QueryScope::Public.allows(&origin));
            assert!(!QueryScope::Public.allows(&Name::from_ascii(format!("1.{origin}")).unwrap()));
            assert!(QueryScope::Unrestricted.allows(&origin));
        }
        for public in ["8.8.8.8.in-addr.arpa.", "in-addr.arpa.", "example."] {
            assert!(QueryScope::Public.allows(&Name::from_ascii(public).unwrap()));
        }
    }

    #[test]
    fn private_scope_cannot_follow_an_alias_outside_its_selected_origins() {
        let origin = Name::from_ascii("168.192.in-addr.arpa.").unwrap();
        let scope = QueryScope::Private(vec![origin].into());
        assert!(scope.allows(&Name::from_ascii("1.1.168.192.in-addr.arpa.").unwrap()));
        assert!(!scope.allows(&Name::from_ascii("1.10.in-addr.arpa.").unwrap()));
        assert!(!scope.allows(&Name::from_ascii("public.example.").unwrap()));
    }
}
