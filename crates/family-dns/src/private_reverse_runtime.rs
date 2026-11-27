//! Build-time private reverse routing plan over the maintained Catalog.
//!
//! One global selected private pool is shared by all its guarded origins.
//! Explicit per-zone pools consume one cache slice each; empty zones consume
//! none. This plan is discarded after construction and is not a query registry.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use anyhow::Result;
use hickory_resolver::config::ResolverOpts;
use hickory_resolver::Hosts;
use hickory_server::proto::op::ResponseCode;
use hickory_server::proto::rr::{LowerName, Name, RecordType, TSigResponseContext};
use hickory_server::server::{Request, RequestInfo};
use hickory_server::zone_handler::{
    AuthLookup, AxfrPolicy, Catalog, LookupControlFlow, LookupError, LookupOptions, ZoneHandler,
    ZoneType,
};

use crate::config::{Config, PrivateReverseTarget, RouteTarget};
use crate::upstream::CacheControl;
use crate::upstream_scope::QueryScope;

pub(crate) fn forwarding_target(target: &PrivateReverseTarget) -> Option<RouteTarget> {
    match target {
        PrivateReverseTarget::Empty {} => None,
        PrivateReverseTarget::Plain { upstreams } => Some(RouteTarget::Plain {
            upstreams: upstreams.clone(),
        }),
        PrivateReverseTarget::Encrypted { upstreams } => Some(RouteTarget::Encrypted {
            upstreams: upstreams.clone(),
        }),
    }
}

enum Destination {
    Empty,
    Global,
    Override(RouteTarget),
}

pub(crate) struct PrivateReversePlan {
    global: Option<RouteTarget>,
    zones: Vec<(Name, Destination)>,
}

impl PrivateReversePlan {
    pub(crate) fn from_config(config: &Config) -> Self {
        let defaults = crate::config::PrivateReverseConfig::default();
        let settings = config.private_reverse.as_ref().unwrap_or(&defaults);
        if !settings.enabled {
            return Self {
                global: None,
                zones: Vec::new(),
            };
        }
        let local: BTreeSet<LowerName> = config
            .local_zones
            .keys()
            .map(|origin| origin.parse().expect("local origin validated"))
            .collect();
        let overrides: BTreeMap<LowerName, &PrivateReverseTarget> = settings
            .zones
            .iter()
            .map(|(origin, target)| (origin.parse().expect("private origin validated"), target))
            .collect();
        let selected_global = forwarding_target(&settings.target);
        let mut uses_global = false;
        let mut zones = Vec::new();
        for origin in crate::private_reverse::origins() {
            let lower = LowerName::from(&origin);
            // Never shadow explicit operator authority, including an ancestor
            // zone that already owns this reverse namespace. Descendant local
            // zones win through Catalog's own longest-suffix selection.
            if local.iter().any(|zone| zone.zone_of(&lower)) {
                continue;
            }
            let destination = if let Some(target) = overrides.get(&lower) {
                match forwarding_target(target) {
                    Some(target) => Destination::Override(target),
                    None => Destination::Empty,
                }
            } else if selected_global.is_some() {
                uses_global = true;
                Destination::Global
            } else {
                Destination::Empty
            };
            zones.push((origin, destination));
        }
        Self {
            global: if uses_global { selected_global } else { None },
            zones,
        }
    }

    pub(crate) fn forwarder_count(&self) -> usize {
        usize::from(self.global.is_some())
            + self
                .zones
                .iter()
                .filter(|(_, target)| matches!(target, Destination::Override(_)))
                .count()
    }

    pub(crate) fn install(
        self,
        catalog: &mut Catalog,
        hosts: Option<Arc<Hosts>>,
        cache: &mut CacheControl,
        budget: &dyn Fn(usize) -> ResolverOpts,
        index: &mut usize,
    ) -> Result<()> {
        let global_origins = self
            .zones
            .iter()
            .filter_map(|(origin, target)| {
                matches!(target, Destination::Global).then_some(origin.clone())
            })
            .collect::<Vec<_>>();
        let global = match self.global {
            Some(target) => {
                let handler = crate::runtime::build_forwarder(
                    &target,
                    budget(*index),
                    hosts.clone(),
                    cache,
                    QueryScope::Private(global_origins.into()),
                )?;
                *index += 1;
                Some(handler)
            }
            None => None,
        };
        for (origin, target) in self.zones {
            let handler: Arc<dyn ZoneHandler> = match target {
                Destination::Empty => Arc::new(crate::private_reverse::empty_zone(&origin)?),
                Destination::Global => Arc::new(IsolatedReverseForwarder {
                    origin: origin.clone().into(),
                    inner: global.as_ref().expect("global target planned").clone(),
                }),
                Destination::Override(target) => {
                    let inner = crate::runtime::build_forwarder(
                        &target,
                        budget(*index),
                        hosts.clone(),
                        cache,
                        QueryScope::Private(vec![origin.clone()].into()),
                    )?;
                    *index += 1;
                    Arc::new(IsolatedReverseForwarder {
                        origin: origin.clone().into(),
                        inner,
                    })
                }
            };
            catalog.upsert(origin.into(), vec![handler]);
        }
        Ok(())
    }
}

/// Terminal scope assertion around a selected maintained private forwarder.
/// Catalog remains the only longest-suffix selector. No Default/fallback form
/// exists here, and malformed reverse names cannot trigger upstream traffic.
struct IsolatedReverseForwarder {
    origin: LowerName,
    inner: Arc<dyn ZoneHandler>,
}

impl IsolatedReverseForwarder {
    fn accepts(&self, name: &LowerName) -> bool {
        self.origin.zone_of(name) && Name::from(name).parse_arpa_name().is_ok()
    }
}

#[async_trait::async_trait]
impl ZoneHandler for IsolatedReverseForwarder {
    fn zone_type(&self) -> ZoneType {
        self.inner.zone_type()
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
        request_info: Option<&RequestInfo<'_>>,
        lookup_options: LookupOptions,
    ) -> LookupControlFlow<AuthLookup> {
        if !self.accepts(name) {
            return LookupControlFlow::Break(Err(LookupError::from(ResponseCode::NXDomain)));
        }
        match self
            .inner
            .lookup(name, rtype, request_info, lookup_options)
            .await
        {
            LookupControlFlow::Continue(result) | LookupControlFlow::Break(result) => {
                LookupControlFlow::Break(result)
            }
            LookupControlFlow::Skip => {
                LookupControlFlow::Break(Err(LookupError::from(ResponseCode::ServFail)))
            }
        }
    }

    async fn search(
        &self,
        request: &Request,
        options: LookupOptions,
    ) -> (LookupControlFlow<AuthLookup>, Option<TSigResponseContext>) {
        let info = match request.request_info() {
            Ok(info) => info,
            Err(error) => return (LookupControlFlow::Break(Err(error)), None),
        };
        (
            self.lookup(
                info.query.name(),
                info.query.query_type(),
                Some(&info),
                options,
            )
            .await,
            None,
        )
    }

    async fn nsec_records(
        &self,
        name: &LowerName,
        options: LookupOptions,
    ) -> LookupControlFlow<AuthLookup> {
        if !self.accepts(name) {
            return LookupControlFlow::Break(Err(LookupError::from(ResponseCode::NXDomain)));
        }
        match self.inner.nsec_records(name, options).await {
            LookupControlFlow::Continue(result) | LookupControlFlow::Break(result) => {
                LookupControlFlow::Break(result)
            }
            LookupControlFlow::Skip => {
                LookupControlFlow::Break(Err(LookupError::from(ResponseCode::ServFail)))
            }
        }
    }

    fn metrics_label(&self) -> &'static str {
        "private_reverse_forwarder"
    }
}
