//! One immutable runtime snapshot per published bundle.
//!
//! A query takes the read lock only long enough to clone an `Arc`; all
//! evaluation, catalog lookup and upstream I/O happen on that frozen snapshot.
//! A reload builds a whole new snapshot off the request path and swaps the
//! `Arc` under a brief write lock. Policy, config, catalog and denial mode are
//! therefore always from the same version.

use crate::upstream_scope::QueryScope;

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::str::FromStr;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::Result;
use chrono::{DateTime, Utc};
use hickory_resolver::config::{
    LookupIpStrategy, ResolveHosts, ResolverOpts, ServerOrderingStrategy,
};
use hickory_resolver::Hosts;
use hickory_server::net::runtime::TokioRuntimeProvider;
use hickory_server::proto::rr::rdata::{A as AData, AAAA as AaaaData, CNAME as CnameData, SOA};
use hickory_server::proto::rr::{Name, RData, Record, RecordSet, RecordType, RrKey};
use hickory_server::store::in_memory::InMemoryZoneHandler;
use hickory_server::zone_handler::{AxfrPolicy, Catalog, ZoneHandler, ZoneType};
use ipnet::IpNet;
use vantyr_network_filter::FilterSnapshot;
use vantyr_network_policy::Policy;

use crate::config::{
    forwards_to_self_or_denied, forwards_to_wildcard_local, is_wildcard_bind, normalize_ip,
    wildcard_local_addresses, CacheConfig, Config, DenyConfig, DohListenerConfig,
    DoqListenerConfig, DotListenerConfig, RecordSpec, RouteTarget, SinkholePageListenerConfig,
    UpstreamSelectionConfig, UpstreamStrategy,
};
use crate::filter::FilterMaterial;
use crate::management::ManagementState;
use crate::observe::ObservationLog;
use crate::policy::PolicyEvaluator;
use crate::upstream::{
    CacheControl, EncryptedZoneHandler, FallbackZoneHandler, PlaintextZoneHandler,
};

const FORWARD_TIMEOUT_SECS: u64 = 2;
const FORWARD_ATTEMPTS: usize = 1;
const MAX_ACTIVE_REQUESTS: usize = 256;
/// One fixed ceiling for a primary plus one explicit fallback. It is derived
/// from the two existing 2s resolver budgets; no new timeout, health knob or
/// queue is introduced, and per-resolver concurrency options are unchanged.
const FALLBACK_TOTAL_DEADLINE: Duration = Duration::from_secs(FORWARD_TIMEOUT_SECS * 2);

fn local_zone_handler(
    origin: &Name,
    records: &[RecordSpec],
) -> Result<InMemoryZoneHandler<TokioRuntimeProvider>> {
    let mut map: BTreeMap<RrKey, RecordSet> = BTreeMap::new();
    let soa = Record::from_rdata(
        origin.clone(),
        3600,
        RData::SOA(SOA::new(
            origin.clone(),
            Name::from_str("hostmaster.invalid.")?,
            1,
            3600,
            600,
            86_400,
            60,
        )),
    );
    map.insert(
        RrKey::new(origin.clone().into(), RecordType::SOA),
        soa.into(),
    );

    for record in records {
        let name = Name::from_str(record.name())?;
        let (record_type, rdata, ttl) = match record {
            RecordSpec::A { ttl, addr, .. } => (
                RecordType::A,
                RData::A(AData::from(addr.parse::<Ipv4Addr>()?)),
                *ttl,
            ),
            RecordSpec::Aaaa { ttl, addr, .. } => (
                RecordType::AAAA,
                RData::AAAA(AaaaData::from(addr.parse::<Ipv6Addr>()?)),
                *ttl,
            ),
            RecordSpec::Cname { ttl, target, .. } => (
                RecordType::CNAME,
                RData::CNAME(CnameData(Name::from_str(target)?)),
                *ttl,
            ),
        };
        let key = RrKey::new(name.clone().into(), record_type);
        let set = map
            .entry(key)
            .or_insert_with(|| RecordSet::with_ttl(name.clone(), record_type, ttl));
        // Accumulate every address at one owner instead of replacing the
        // previous record set with `map.insert`.
        set.insert(Record::from_rdata(name, ttl, rdata), 0);
        if set.ttl() > ttl {
            set.set_ttl(ttl);
        }
    }

    InMemoryZoneHandler::<TokioRuntimeProvider>::new(
        origin.clone(),
        map,
        ZoneType::Primary,
        AxfrPolicy::Deny,
    )
    .map_err(anyhow::Error::msg)
}

/// Map validated settings onto the maintained resolver options. Both
/// plaintext and encrypted forwarders receive this exact same value, and every
/// root/route primary and explicit fallback is built from a clone of it. The
/// timeout, attempt count, active-request limit, cache budget, hosts mode,
/// TTL bounds and TLS/fallback restrictions stay exactly as they were: only
/// the two bounded operator-selected knobs are applied here. No "fastest" mode
/// and no active health probe is claimed by any of these variants.
pub(crate) fn resolver_options(
    cache: &CacheConfig,
    selection: &UpstreamSelectionConfig,
) -> ResolverOpts {
    let mut options = ResolverOpts::default();
    options.timeout = Duration::from_secs(FORWARD_TIMEOUT_SECS);
    options.attempts = FORWARD_ATTEMPTS;
    options.cache_size = cache.cache_size();
    options.num_concurrent_reqs = selection.concurrency;
    // The local enum is closed, so every value has a maintained public mapping
    // and an unknown config value can never reach this point.
    options.server_ordering_strategy = match selection.strategy {
        UpstreamStrategy::QueryStatistics => ServerOrderingStrategy::QueryStatistics,
        UpstreamStrategy::UserProvidedOrder => ServerOrderingStrategy::UserProvidedOrder,
        UpstreamStrategy::RoundRobin => ServerOrderingStrategy::RoundRobin,
    };
    options.max_active_requests = MAX_ACTIVE_REQUESTS;
    options.use_hosts_file = if cache.use_hosts_file {
        ResolveHosts::Always
    } else {
        ResolveHosts::Never
    };
    // `ip_strategy` only affects `lookup_ip`; the zone handlers issue
    // record-type lookups. IPv6 answers are therefore shaped explicitly by the
    // handler, not assumed away by this strategy.
    options.ip_strategy = LookupIpStrategy::Ipv4AndIpv6;
    // Keep CNAME records visible so the handler can check every alias target
    // before releasing an answer.
    options.preserve_intermediates = true;
    options.positive_min_ttl = cache
        .positive_min_ttl_secs
        .map(|t| Duration::from_secs(t.into()));
    options.positive_max_ttl = cache
        .positive_max_ttl_secs
        .map(|t| Duration::from_secs(t.into()));
    options.negative_min_ttl = cache
        .negative_min_ttl_secs
        .map(|t| Duration::from_secs(t.into()));
    options.negative_max_ttl = cache
        .negative_max_ttl_secs
        .map(|t| Duration::from_secs(t.into()));
    options.validate = cache.dnssec;
    options
}

/// Deterministic partition of the ONE configured response-count budget.
/// Root is index 0, then explicit route groups in canonical suffix order;
/// `Default {}` aliases are not groups and are excluded from `count`. The
/// configured capacities sum to exactly `total` (or zero when disabled).
/// This is a configured admission budget, not a claim of an instantaneous hard
/// bound: the maintained Hickory cache evicts eventually, not synchronously.
pub(crate) fn partition_cache_budget(total: u64, index: usize, count: usize) -> u64 {
    if count == 0 || total == 0 {
        return 0;
    }
    let (n, i) = (count as u64, index as u64);
    total / n + if i < total % n { 1 } else { 0 }
}

/// Build one isolated forwarder and register its maintained resolver exactly
/// once. A `Default {}` marker has no resolver of its own: the caller clones
/// the root handler into the Catalog at that suffix instead.
pub(crate) fn build_forwarder(
    target: &RouteTarget,
    options: ResolverOpts,
    hosts: Option<Arc<Hosts>>,
    cache: &mut CacheControl,
    scope: QueryScope,
) -> Result<Arc<dyn ZoneHandler>> {
    match target {
        RouteTarget::Plain { upstreams } => {
            let addrs: Vec<SocketAddr> = upstreams
                .iter()
                .map(|raw| {
                    let addr = SocketAddr::from_str(raw).expect("upstream validated");
                    SocketAddr::new(normalize_ip(addr.ip()), addr.port())
                })
                .collect();
            let handler = Arc::new(PlaintextZoneHandler::with_scope(
                &addrs, options, hosts, scope,
            )?);
            cache.register(handler.resolver());
            Ok(handler)
        }
        RouteTarget::Encrypted { upstreams } => {
            let handler = Arc::new(EncryptedZoneHandler::with_scope(
                upstreams, options, hosts, scope,
            )?);
            cache.register(handler.resolver());
            Ok(handler)
        }
        RouteTarget::Default {} => {
            anyhow::bail!("default marker reuses the root handler and has no resolver")
        }
    }
}

/// Build the single Catalog handler for one selected group. An explicit
/// fallback is another isolated group built with its own budget slice and
/// registered once for clear. Both handlers are wrapped in ONE maintained
/// ZoneHandler so every suffix still has exactly one handler; no chain
/// registry, second resolver registry or health engine is introduced.
fn build_selected_forwarder(
    target: &RouteTarget,
    fallback: Option<&RouteTarget>,
    hosts: Option<Arc<Hosts>>,
    cache: &mut CacheControl,
    budget: &dyn Fn(usize) -> ResolverOpts,
    index: &mut usize,
    scope: QueryScope,
) -> Result<Arc<dyn ZoneHandler>> {
    let mut primary_options = budget(*index);
    if fallback.is_some() {
        // Hickory's attempts counts RETRIES after the first send. An explicit
        // secondary replaces that retry so each stage has one 2s pool budget.
        primary_options.attempts = 0;
    }
    let mut handler =
        build_forwarder(target, primary_options, hosts.clone(), cache, scope.clone())?;
    *index += 1;
    if let Some(fallback) = fallback {
        let mut fallback_options = budget(*index);
        fallback_options.attempts = 0;
        let backup = build_forwarder(fallback, fallback_options, hosts, cache, scope)?;
        *index += 1;
        handler = Arc::new(FallbackZoneHandler::new(
            handler,
            backup,
            FALLBACK_TOTAL_DEADLINE,
        ));
    }
    Ok(handler)
}

/// Build a complete catalog atomically. Construction always goes through a
/// validated config; a failure leaves any running snapshot untouched. Returns
/// the catalog together with the one clear handle shared by every forwarder.
/// `hosts` is a test seam using Hickory's maintained `Hosts` table.
pub(crate) fn build_catalog(
    config: &Config,
    hosts: Option<Arc<Hosts>>,
) -> Result<(Catalog, CacheControl)> {
    let mut catalog = Catalog::new();
    let mut cache = CacheControl::default();
    let public_scope = if config
        .private_reverse
        .as_ref()
        .is_none_or(|settings| settings.enabled)
    {
        QueryScope::Public
    } else {
        QueryScope::Unrestricted
    }
    .with_subnet(config.cache.edns_client_subnet.as_deref())?;
    // Authoritative local zones are registered first at their own origins, so
    // Catalog longest-suffix selection keeps every name in them off any
    // upstream. Config validation forbids a route at or below such a zone.
    for (origin, records) in &config.local_zones {
        let origin = Name::from_str(origin)?;
        let handler = local_zone_handler(&origin, records)?;
        catalog.upsert(origin.into(), vec![Arc::new(handler)]);
    }

    let private_reverse = crate::private_reverse_runtime::PrivateReversePlan::from_config(config);
    let base_options = resolver_options(&config.cache, &config.upstream_selection);
    let explicit: Vec<&crate::config::RouteSpec> = config
        .upstream_routes
        .iter()
        .filter(|route| !route.target.is_default())
        .collect();
    let has_root = !config.upstreams.is_empty() || !config.encrypted_upstreams.is_empty();
    let root_fallback = config.upstream_fallback.as_ref();
    // Every ACTUAL resolver gets one slice of the one configured budget. A
    // fallback group is a real resolver; a `Default` alias is not and is
    // excluded from this count exactly as before.
    let group_count = private_reverse.forwarder_count()
        + usize::from(has_root)
        + usize::from(has_root && root_fallback.is_some())
        + explicit
            .iter()
            .map(|route| 1 + usize::from(route.fallback.is_some()))
            .sum::<usize>();
    let budget = |index: usize| {
        let mut options = base_options.clone();
        options.cache_size = partition_cache_budget(config.cache.cache_size(), index, group_count);
        options
    };

    // Root pool first. Mixing plaintext and encrypted is already rejected by
    // validation, so at most one of these branches can run.
    let mut root_handler: Option<Arc<dyn ZoneHandler>> = None;
    let mut index = 0usize;
    let root_target = if !config.upstreams.is_empty() {
        Some(RouteTarget::Plain {
            upstreams: config.upstreams.clone(),
        })
    } else if !config.encrypted_upstreams.is_empty() {
        Some(RouteTarget::Encrypted {
            upstreams: config.encrypted_upstreams.clone(),
        })
    } else {
        None
    };
    if let Some(target) = root_target.as_ref() {
        let handler = build_selected_forwarder(
            target,
            root_fallback,
            hosts.clone(),
            &mut cache,
            &budget,
            &mut index,
            public_scope.clone(),
        )?;
        catalog.upsert(Name::root().into(), vec![handler.clone()]);
        root_handler = Some(handler);
    }

    // Explicit groups in canonical suffix order. Each owns an isolated pool.
    let mut ordered = explicit;
    ordered.sort_by(|a, b| {
        a.suffix
            .to_ascii_lowercase()
            .cmp(&b.suffix.to_ascii_lowercase())
    });
    for route in ordered {
        let handler = build_selected_forwarder(
            &route.target,
            route.fallback.as_ref(),
            hosts.clone(),
            &mut cache,
            &budget,
            &mut index,
            public_scope.clone(),
        )?;
        catalog.upsert(Name::from_str(&route.suffix)?.into(), vec![handler]);
    }

    // An explicit `Default {}` is an alias of the WHOLE root handler: same Arc,
    // same primary and fallback resolvers, same caches, no extra registration
    // and no extra capacity slice. It is never an implicit error fallback.
    for route in config
        .upstream_routes
        .iter()
        .filter(|route| route.target.is_default())
    {
        let handler = root_handler
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("default route requires a root upstream pool"))?;
        catalog.upsert(Name::from_str(&route.suffix)?.into(), vec![handler.clone()]);
    }
    private_reverse.install(&mut catalog, hosts, &mut cache, &budget, &mut index)?;
    debug_assert_eq!(index, group_count);
    Ok((catalog, cache))
}

/// Independent counters/status published with one immutable snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct BundleState {
    pub(crate) generation: u64,
    pub(crate) policy_highwater: u64,
    pub(crate) filter_generation: u64,
    /// SHA-256 identity of the applied material, empty when no filter is set.
    pub(crate) filter_identity: String,
}

/// Everything a query needs, built together and never mutated.
pub(crate) struct RuntimeSnapshot {
    pub(crate) admission: Arc<crate::admission::Admission>,
    pub(crate) client_access: vantyr_network_dns_settings::CompiledClientAccess,
    pub(crate) revision: u64,
    pub(crate) published_at: DateTime<Utc>,
    pub(crate) config: Config,
    /// The exact whole policy this snapshot enforces, kept beside the
    /// evaluator so a same-revision candidate can be compared byte-for-byte.
    pub(crate) policy: Policy,
    pub(crate) deny: DenyConfig,
    pub(crate) catalog: Arc<Catalog>,
    device_catalogs: BTreeMap<uuid::Uuid, Arc<Catalog>>,
    /// Immutable compiled bogus-answer ranges, built once from the one config
    /// via the fallible collector. The handler matches against these only; it
    /// never parses an operator string or re-derives a range per query.
    pub(crate) bogus_ranges: Vec<IpNet>,
    /// Clear handle for the resolver caches created with this snapshot. A
    /// replacement snapshot builds new resolvers and therefore starts empty.
    pub(crate) cache: CacheControl,
    pub(crate) evaluator: Arc<PolicyEvaluator>,
    /// Immutable compiled filter state. Blocking is applied only after the
    /// household evaluator has allowed the question; a list exception can
    /// never grant an allow against household policy.
    pub(crate) filter: Arc<FilterSnapshot>,
    /// The validated material behind `filter`, reused verbatim by a controller
    /// pull so it cannot restore a startup filter after a local filter change.
    pub(crate) filter_material: Option<FilterMaterial>,
    pub(crate) state: BundleState,
    pub(crate) management: Option<ManagementState>,
    /// One immutable block-page body, built OFF the request path from the
    /// applied management HTML (or the single built-in snippet). The listener
    /// clones this Arc once per request so Content-Length and body cannot
    /// disagree across a concurrent snapshot commit.
    pub(crate) block_page_body: Arc<[u8]>,
}

impl RuntimeSnapshot {
    pub(crate) fn catalog_for(&self, source: IpAddr) -> &Catalog {
        self.config
            .device_for(source)
            .0
            .and_then(|id| self.device_catalogs.get(&id))
            .unwrap_or(&self.catalog)
            .as_ref()
    }
    pub(crate) fn filter_for(&self, source: IpAddr) -> Option<&FilterSnapshot> {
        if self
            .config
            .dns_settings_for(source)
            .is_some_and(|settings| !settings.filtering_enabled)
        {
            None
        } else {
            Some(self.filter.as_ref())
        }
    }
}

/// Shared handle to the current snapshot. The lock is held only for an `Arc`
/// clone, never across I/O or an `.await`.
pub(crate) type SnapshotHandle = Arc<RwLock<Arc<RuntimeSnapshot>>>;

/// Build a full snapshot off the request path. No socket is touched here.
pub(crate) fn build_snapshot(
    config: Config,
    policy: Policy,
    observations: ObservationLog,
    filter: Arc<FilterSnapshot>,
    filter_material: Option<FilterMaterial>,
    state: BundleState,
    management: Option<ManagementState>,
) -> Result<Arc<RuntimeSnapshot>> {
    build_snapshot_with_hosts(
        config,
        policy,
        observations,
        filter,
        filter_material,
        state,
        management,
        None,
    )
}

/// Same as `build_snapshot`, with a maintained `Hosts` table injected for
/// tests. Production always passes `None`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_snapshot_with_hosts(
    config: Config,
    policy: Policy,
    observations: ObservationLog,
    filter: Arc<FilterSnapshot>,
    filter_material: Option<FilterMaterial>,
    state: BundleState,
    management: Option<ManagementState>,
    hosts: Option<Arc<Hosts>>,
) -> Result<Arc<RuntimeSnapshot>> {
    let revision = policy.revision;
    let published_at = policy.published_at;
    // Compile the operator ranges once, before publication. This constructor
    // already returns Result, so an invalid rule fails the whole snapshot
    // instead of being silently dropped or parsed on a query.
    let bogus_ranges = config.cache.bogus_ranges()?;
    let overrides: Vec<_> = config
        .device_dns
        .iter()
        .filter_map(|(id, settings)| {
            settings
                .upstream_settings
                .as_ref()
                .map(|upstreams| (*id, upstreams))
        })
        .collect();
    let count = 1 + overrides.len();
    let mut root_config = config.clone();
    root_config.cache.max_entries = partition_cache_budget(config.cache.max_entries, 0, count);
    let (catalog, mut cache) = build_catalog(&root_config, hosts.clone())?;
    let mut device_catalogs = BTreeMap::new();
    for (index, (id, upstreams)) in overrides.into_iter().enumerate() {
        let mut client_config = config.clone();
        crate::managed_upstreams::apply(&mut client_config, upstreams)?;
        client_config.cache.max_entries =
            partition_cache_budget(config.cache.max_entries, index + 1, count);
        let (client_catalog, client_cache) = build_catalog(&client_config, hosts.clone())?;
        cache.extend(client_cache);
        device_catalogs.insert(id, Arc::new(client_catalog));
    }
    let evaluator = Arc::new(PolicyEvaluator::with_policy(
        config.clone(),
        policy.clone(),
        observations,
    ));
    // Build the page body once, off the request path. A managed snippet is
    // validated with the SHARED canonical policy before it is ever wrapped in
    // the trusted shell; an invalid stored value fails the whole snapshot build
    // and leaves the active page untouched. `None` selects the built-in page.
    let block_page_body = match management
        .as_ref()
        .and_then(|state| state.config.runtime.block_page_html.as_deref())
    {
        Some(snippet) => {
            vantyr_network_block_page::validate_canonical(snippet).map_err(|error| {
                anyhow::anyhow!("applied block-page snippet is not canonical: {error}")
            })?;
            crate::sinkhole_page::render_block_page(Some(snippet))
        }
        None => crate::sinkhole_page::render_block_page(None),
    };
    let admission = Arc::new(crate::admission::Admission::new(&config.admission));
    let client_access = config.client_access.compile()?;
    Ok(Arc::new(RuntimeSnapshot {
        admission,
        client_access,
        revision,
        published_at,
        deny: config.deny.clone(),
        config,
        policy,
        catalog: Arc::new(catalog),
        device_catalogs,
        bogus_ranges,
        cache,
        evaluator,
        filter,
        filter_material,
        state,
        management,
        block_page_body,
    }))
}

/// Transport identity is fixed for the lifetime of a listener. A reload that
/// would move the socket must be rejected instead of silently rebinding.
pub(crate) fn same_transport(a: &Config, b: &Config) -> bool {
    a.bind.address == b.bind.address
        && a.bind.port == b.bind.port
        && a.bind.allow_non_loopback == b.bind.allow_non_loopback
        && a.bind.allow_wildcard == b.bind.allow_wildcard
        && same_dot_listener(a.dot_listener.as_ref(), b.dot_listener.as_ref())
        && same_doh_listener(a.doh_listener.as_ref(), b.doh_listener.as_ref())
        && same_doh_listener(a.h3_listener.as_ref(), b.h3_listener.as_ref())
        && same_doq_listener(a.doq_listener.as_ref(), b.doq_listener.as_ref())
        && same_sinkhole_page_listener(
            a.sinkhole_page_listener.as_ref(),
            b.sinkhole_page_listener.as_ref(),
        )
}

/// Admission settings are fixed with the listener: the bounded bucket state
/// lives in the handler, not in a reloadable snapshot. Changing them through a
/// reload would either reset buckets (a bypass) or require a second limiter
/// generation, so a candidate that differs is rejected until restart.
pub(crate) fn same_admission(a: &Config, b: &Config) -> bool {
    a.admission == b.admission
}

/// The DoT listener block is transport identity. Certificate rotation is not
/// supported, so any change to it (including enable/disable or cert/key paths)
/// is a transport change and must be rejected by reload/controller pull.
fn same_dot_listener(a: Option<&DotListenerConfig>, b: Option<&DotListenerConfig>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.enabled == b.enabled
                && a.bind == b.bind
                && a.cert_path == b.cert_path
                && a.key_path == b.key_path
        }
        _ => false,
    }
}

/// Same transport identity for the DoH listener. Its hostname, path and
/// certificate paths define the accepted wire identity; no field can change on
/// reload. Per-client path identities are not part of this contract.
fn same_doh_listener(a: Option<&DohListenerConfig>, b: Option<&DohListenerConfig>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.enabled == b.enabled
                && a.bind == b.bind
                && a.hostname == b.hostname
                && a.path == b.path
                && a.cert_path == b.cert_path
                && a.key_path == b.key_path
        }
        _ => false,
    }
}

/// Same transport identity for the DoQ listener. Its bind and certificate paths
/// define the accepted wire identity; no field can change on reload. There is
/// no certificate rotation and no per-client identity in this contract.
fn same_doq_listener(a: Option<&DoqListenerConfig>, b: Option<&DoqListenerConfig>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.enabled == b.enabled
                && a.bind == b.bind
                && a.cert_path == b.cert_path
                && a.key_path == b.key_path
        }
        _ => false,
    }
}

/// Same transport identity for the fixed block-page listener. Every field is
/// binding identity: a reload may not move, enable, disable or re-permission a
/// live page socket. Nothing here consults deny mode or sinkhole addresses.
fn same_sinkhole_page_listener(
    a: Option<&SinkholePageListenerConfig>,
    b: Option<&SinkholePageListenerConfig>,
) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.enabled == b.enabled
                && a.bind == b.bind
                && a.allow_privileged_port == b.allow_privileged_port
        }
        _ => false,
    }
}

fn encrypted_upstream_addr(spec: &crate::config::EncryptedUpstreamSpec) -> Result<SocketAddr> {
    let ip = std::net::IpAddr::from_str(spec.bootstrap())
        .map_err(|_| anyhow::anyhow!("encrypted bootstrap is not an IP literal"))?;
    Ok(SocketAddr::new(normalize_ip(ip), spec.port()))
}

fn reject_self_loop(
    candidate: &SocketAddr,
    bound: &SocketAddr,
    denied: &[SocketAddr],
    what: &str,
) -> Result<()> {
    if forwards_to_self_or_denied(candidate, bound, denied) {
        anyhow::bail!("{what} points back at the bound listener {bound}");
    }
    Ok(())
}

/// Same actual-address guard for any selected group, primary or fallback.
fn reject_target_self_loop(
    target: &RouteTarget,
    bound: SocketAddr,
    denied: &[SocketAddr],
    what: &str,
) -> Result<()> {
    match target {
        RouteTarget::Default {} => {}
        RouteTarget::Plain { upstreams } => {
            for raw in upstreams {
                let addr = SocketAddr::from_str(raw).expect("upstream validated");
                let candidate = SocketAddr::new(normalize_ip(addr.ip()), addr.port());
                reject_self_loop(&candidate, &bound, denied, what)?;
            }
        }
        RouteTarget::Encrypted { upstreams } => {
            for spec in upstreams {
                let candidate = encrypted_upstream_addr(spec)?;
                let label = format!("{} encrypted upstream in {what}", spec.scheme());
                reject_self_loop(&candidate, &bound, denied, &label)?;
            }
        }
    }
    Ok(())
}

/// Self-loop guard after the OS has assigned an ephemeral port. Every listener
/// calls this with its ACTUAL bound address (including DoH and the block-page
/// listener through the shared `bound_addrs` list), and every root, route and
/// explicit fallback upstream is checked. This is also called by reload's
/// `check_candidate`, so a live-address loop cannot be published by reload.
pub(crate) fn reject_upstream_self_loop(config: &Config, bound: SocketAddr) -> Result<()> {
    // Same validated list config-time validation used; no second parser and no
    // inferred address. Every destination below goes through the shared guard.
    let denied = config.self_loop_denylist();
    for upstream in config.upstreams() {
        reject_self_loop(&upstream, &bound, &denied, "upstream")?;
    }
    for spec in &config.encrypted_upstreams {
        let candidate = encrypted_upstream_addr(spec)?;
        let what = format!("{} encrypted upstream", spec.scheme());
        reject_self_loop(&candidate, &bound, &denied, &what)?;
    }
    if let Some(fallback) = config.upstream_fallback.as_ref() {
        reject_target_self_loop(fallback, bound, &denied, "root fallback")?;
    }
    for route in &config.upstream_routes {
        let what = format!("upstream route '{}'", route.suffix);
        reject_target_self_loop(&route.target, bound, &denied, &what)?;
        if let Some(fallback) = route.fallback.as_ref() {
            let fallback_what = format!("{what} fallback");
            reject_target_self_loop(fallback, bound, &denied, &fallback_what)?;
        }
    }
    if let Some(private) = &config.private_reverse {
        if let Some(target) = crate::private_reverse_runtime::forwarding_target(&private.target) {
            reject_target_self_loop(&target, bound, &denied, "private reverse target")?;
        }
        for (origin, target) in &private.zones {
            if let Some(target) = crate::private_reverse_runtime::forwarding_target(target) {
                reject_target_self_loop(
                    &target,
                    bound,
                    &denied,
                    &format!("private reverse zone '{origin}'"),
                )?;
            }
        }
    }
    for settings in config.device_dns.values() {
        if let Some(upstreams) = &settings.upstream_settings {
            let mut client = config.clone();
            client.device_dns.clear();
            crate::managed_upstreams::apply(&mut client, upstreams)?;
            reject_upstream_self_loop(&client, bound)?;
        }
    }
    // A wildcard bind has no concrete local address in `bound`, so the literal
    // checks above cannot see a self-forward aimed at one of this host's own
    // interfaces on the same ACTUAL port. Enumerate maintained local interfaces
    // here (post-bind, and again for every reload candidate). A discovery error
    // is fatal: startup/reload must never fall back to the literal-only check.
    if is_wildcard_bind(bound.ip()) {
        let locals = wildcard_local_addresses()?;
        for (label, destination) in config.forward_destinations()? {
            if forwards_to_wildcard_local(&destination, &bound, &locals) {
                anyhow::bail!(
                    "{label} {destination} points back at a local interface on the bound wildcard listener {bound}"
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filter::empty_filter;
    use chrono::TimeZone;

    #[test]
    fn snapshot_versions_stay_separate() {
        let now = Utc.timestamp_opt(1_700_000_000, 0).unwrap();
        let config = Config::parse(
            br#"{
                "household_id": "11111111-2222-3333-4444-555555555555",
                "policy_revision": 1,
                "profiles": {"restricted": [
                    {"effect": "deny", "match": {"type": "suffix", "value": "example"}}
                ]},
                "default_device_profile": "restricted"
            }"#,
        )
        .unwrap();
        let first = build_snapshot(
            config.clone(),
            config.policy_at(now),
            ObservationLog::default(),
            empty_filter(),
            None,
            BundleState {
                generation: 1,
                policy_highwater: 1,
                filter_generation: 0,
                filter_identity: String::new(),
            },
            None,
        )
        .unwrap();
        let second = build_snapshot(
            config.clone(),
            config.policy_at(now),
            ObservationLog::default(),
            empty_filter(),
            None,
            BundleState {
                generation: 1,
                policy_highwater: 1,
                filter_generation: 0,
                filter_identity: String::new(),
            },
            None,
        )
        .unwrap();
        assert_eq!(first.revision, second.revision);
        assert_eq!(first.published_at, now);
        assert!(!Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn snapshot_compiles_bogus_ranges_once_and_rejects_invalid_rules() {
        let config = Config::parse(
            br#"{
                "household_id": "11111111-2222-3333-4444-555555555555",
                "policy_revision": 1,
                "profiles": {"restricted": []},
                "default_device_profile": "restricted",
                "cache": {"bogus_nxdomain_ips": ["192.0.2.77/24", "2001:db8::1"]}
            }"#,
        )
        .unwrap();
        let now = Utc.timestamp_opt(1_700_000_000, 0).unwrap();
        let build = |candidate: Config| {
            build_snapshot(
                candidate.clone(),
                candidate.policy_at(now),
                ObservationLog::default(),
                empty_filter(),
                None,
                BundleState {
                    generation: 1,
                    policy_highwater: 1,
                    filter_generation: 0,
                    filter_identity: String::new(),
                },
                None,
            )
        };

        let snapshot = build(config.clone()).unwrap();
        assert_eq!(snapshot.bogus_ranges.len(), 2);
        assert!(
            snapshot.bogus_ranges[0].contains(&"192.0.2.3".parse::<std::net::IpAddr>().unwrap())
        );
        assert!(
            snapshot.bogus_ranges[1].contains(&"2001:db8::1".parse::<std::net::IpAddr>().unwrap())
        );

        // Even a programmatic candidate that bypasses Config::validate fails at
        // this one fallible constructor, before any snapshot can be published.
        let mut invalid = config;
        invalid
            .cache
            .bogus_nxdomain_ips
            .push("192.0.2.0/33".to_owned());
        let error = match build(invalid) {
            Ok(_) => panic!("invalid bogus rule was published in a snapshot"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("bogus_nxdomain_ips"), "{error}");
    }

    #[test]
    fn upstream_selection_maps_to_pinned_resolver_options_without_touching_limits() {
        use crate::config::{CacheConfig, UpstreamSelectionConfig, UpstreamStrategy};
        let cases = [
            (
                UpstreamStrategy::QueryStatistics,
                ServerOrderingStrategy::QueryStatistics,
            ),
            (
                UpstreamStrategy::UserProvidedOrder,
                ServerOrderingStrategy::UserProvidedOrder,
            ),
            (
                UpstreamStrategy::RoundRobin,
                ServerOrderingStrategy::RoundRobin,
            ),
        ];
        for (strategy, expected) in cases {
            for concurrency in [1usize, 2, 8] {
                let selection = UpstreamSelectionConfig {
                    strategy,
                    concurrency,
                };
                selection.validate().unwrap();
                let cache = CacheConfig {
                    enabled: false,
                    max_entries: 37,
                    ..CacheConfig::default()
                };
                let options = resolver_options(&cache, &selection);
                assert_eq!(options.server_ordering_strategy, expected);
                assert_eq!(options.num_concurrent_reqs, concurrency);
                // The preserved limits are asserted explicitly so a future
                // "mode" cannot quietly change timeout/retry/backpressure.
                assert_eq!(options.timeout, Duration::from_secs(FORWARD_TIMEOUT_SECS));
                assert_eq!(options.attempts, FORWARD_ATTEMPTS);
                assert_eq!(options.max_active_requests, MAX_ACTIVE_REQUESTS);
                assert_eq!(options.cache_size, 0);
            }
        }
    }

    #[test]
    fn default_selection_keeps_the_previously_fixed_resolver_options() {
        use crate::config::{CacheConfig, UpstreamSelectionConfig};
        let selection = UpstreamSelectionConfig::default();
        let cache = CacheConfig::default();
        let options = resolver_options(&cache, &selection);
        assert_eq!(
            options.server_ordering_strategy,
            ServerOrderingStrategy::QueryStatistics
        );
        assert_eq!(options.num_concurrent_reqs, 2);
        assert_eq!(options.cache_size, cache.cache_size());
        assert_eq!(options.timeout, Duration::from_secs(FORWARD_TIMEOUT_SECS));
        assert_eq!(options.attempts, FORWARD_ATTEMPTS);
    }

    #[test]
    fn non_default_selection_builds_root_fallback_and_route_pools() {
        let config = Config::parse(
            br#"{
                "household_id": "11111111-2222-3333-4444-555555555555",
                "policy_revision": 1,
                "bind": {"address": "127.0.0.1", "port": 0},
                "upstreams": ["127.0.0.1:5400"],
                "upstream_fallback": {"mode": "plain", "upstreams": ["127.0.0.1:5401"]},
                "upstream_routes": [
                    {"suffix": "priv.example.", "target": {"mode": "plain", "upstreams": ["127.0.0.1:5402"]},
                     "fallback": {"mode": "plain", "upstreams": ["127.0.0.1:5403"]}}
                ],
                "upstream_selection": {"strategy": "round_robin", "concurrency": 1},
                "profiles": {"restricted": []},
                "default_device_profile": "restricted"
            }"#,
        )
        .unwrap();
        let (_catalog, cache) = build_catalog(&config, None).unwrap();
        // Root, root fallback, route primary and route fallback all consume a
        // slot; each was built from the same base resolver options.
        assert_eq!(cache.len(), 4);
    }

    #[test]
    fn private_reverse_shares_global_pool_and_partitions_actual_resolvers_once() {
        let config = Config::parse(
            br#"{
            "household_id":"11111111-2222-3333-4444-555555555555",
            "policy_revision":1,
            "upstreams":["127.0.0.1:5400"],
            "cache":{"max_entries":17},
            "upstream_selection":{"strategy":"round_robin","concurrency":1},
            "private_reverse":{
                "target":{"mode":"plain","upstreams":["127.0.0.1:5401"]},
                "zones":{"10.in-addr.arpa.":{"mode":"plain","upstreams":["127.0.0.1:5402"]}}
            },
            "profiles":{"restricted":[]},"default_device_profile":"restricted"
        }"#,
        )
        .unwrap();
        let (_, cache) = build_catalog(&config, None).unwrap();
        assert_eq!(
            cache.len(),
            3,
            "root plus one shared private pool and one override"
        );
        assert_eq!(cache.configured_cache_entries(), 17);
        for options in cache.resolver_options() {
            assert_eq!(options.num_concurrent_reqs, 1);
            assert_eq!(
                options.server_ordering_strategy,
                ServerOrderingStrategy::RoundRobin
            );
        }
    }

    #[test]
    fn private_reverse_actual_bind_self_loop_rejects_every_configured_target() {
        let mut value = serde_json::json!({
            "household_id":"11111111-2222-3333-4444-555555555555",
            "policy_revision":1,
            "profiles":{"restricted":[]},"default_device_profile":"restricted"
        });
        let bound: SocketAddr = "127.0.0.1:5401".parse().unwrap();
        for private in [
            serde_json::json!({"target":{"mode":"plain","upstreams":["127.0.0.1:5401"]}}),
            serde_json::json!({"zones":{"10.in-addr.arpa.":{"mode":"plain","upstreams":["[::ffff:127.0.0.1]:5401"]}}}),
            serde_json::json!({"enabled":false,"target":{"mode":"plain","upstreams":["127.0.0.1:5401"]}}),
        ] {
            value["private_reverse"] = private;
            let config = Config::parse(&serde_json::to_vec(&value).unwrap()).unwrap();
            assert!(reject_upstream_self_loop(&config, bound).is_err());
        }
    }

    #[test]
    fn route_cache_budget_partitions_one_total_without_multiplying() {
        for (total, count) in [(0, 3), (2, 3), (3, 3), (10, 3), (17, 4), (1, 8)] {
            let sum: u64 = (0..count)
                .map(|index| partition_cache_budget(total, index, count))
                .sum();
            assert_eq!(sum, total, "budget {total} across {count} groups");
        }
        // Root first, then canonical suffix order: the remainder is handed out
        // deterministically, never grown by the number of routes.
        assert_eq!(partition_cache_budget(10, 0, 3), 4);
        assert_eq!(partition_cache_budget(10, 1, 3), 3);
        assert_eq!(partition_cache_budget(10, 2, 3), 3);
        assert_eq!(partition_cache_budget(0, 0, 3), 0);
        assert_eq!(partition_cache_budget(10, 0, 0), 0);
    }

    #[test]
    fn self_loop_guard_covers_every_route_pool_at_the_actual_bind() {
        let config = Config::parse(
            br#"{
                "household_id": "11111111-2222-3333-4444-555555555555",
                "policy_revision": 1,
                "bind": {"address": "127.0.0.1", "port": 0},
                "profiles": {"restricted": []},
                "default_device_profile": "restricted",
                "upstream_routes": [
                    {"suffix": "priv.example.", "target": {"mode": "plain", "upstreams": ["127.0.0.1:15353"]}},
                    {"suffix": "sec.example.", "target": {"mode": "encrypted", "upstreams": [
                        {"scheme": "dot", "bootstrap": "127.0.0.1", "port": 15353, "server_name": "dns.example.test"}
                    ]}}
                ]
            }"#,
        )
        .unwrap();
        let bound: SocketAddr = "127.0.0.1:15353".parse().unwrap();
        let error = reject_upstream_self_loop(&config, bound)
            .unwrap_err()
            .to_string();
        assert!(error.contains("priv.example."), "{error}");
        assert!(!error.contains("sec.example."), "{error}");

        let mut encrypted_only = config.clone();
        encrypted_only.upstream_routes.remove(0);
        let error = reject_upstream_self_loop(&encrypted_only, bound)
            .unwrap_err()
            .to_string();
        assert!(error.contains("sec.example."), "{error}");

        let safe: SocketAddr = "127.0.0.1:15354".parse().unwrap();
        assert!(reject_upstream_self_loop(&config, safe).is_ok());
    }

    #[test]
    fn fallback_resolvers_share_one_budget_and_cache_control() {
        let config = Config::parse(
            br#"{
                "household_id": "11111111-2222-3333-4444-555555555555",
                "policy_revision": 1,
                "bind": {"address": "127.0.0.1", "port": 0},
                "upstreams": ["127.0.0.1:5400"],
                "upstream_fallback": {"mode": "plain", "upstreams": ["127.0.0.1:5401"]},
                "upstream_routes": [
                    {"suffix": "priv.example.", "target": {"mode": "plain", "upstreams": ["127.0.0.1:5402"]},
                     "fallback": {"mode": "plain", "upstreams": ["127.0.0.1:5403"]}},
                    {"suffix": "alt.example.", "target": {"mode": "plain", "upstreams": ["127.0.0.1:5404"]}},
                    {"suffix": "def.example.", "target": {"mode": "default"}}
                ],
                "profiles": {"restricted": []},
                "default_device_profile": "restricted"
            }"#,
        )
        .unwrap();
        let (catalog, cache) = build_catalog(&config, None).unwrap();
        // Root, root fallback, priv primary, priv fallback, alt primary. The
        // Default route aliases the whole root handler and consumes no slot.
        assert_eq!(cache.len(), 5);

        let root_name: hickory_server::proto::rr::LowerName = Name::root().into();
        let root = catalog.find(&root_name).unwrap();
        let alias_name: hickory_server::proto::rr::LowerName =
            Name::from_str("def.example.").unwrap().into();
        let alias = catalog.find(&alias_name).unwrap();
        assert_eq!(root.len(), 1, "one Catalog handler per suffix");
        assert_eq!(alias.len(), 1);
        assert!(Arc::ptr_eq(&root[0], &alias[0]));

        let total = config.cache.cache_size();
        let sum: u64 = (0..cache.len())
            .map(|index| partition_cache_budget(total, index, cache.len()))
            .sum();
        assert_eq!(sum, total, "fallback groups must not multiply the budget");
        assert_eq!(cache.configured_cache_entries(), total);
    }

    #[test]
    fn self_loop_guard_covers_explicit_fallback_groups() {
        let config = Config::parse(
            br#"{
                "household_id": "11111111-2222-3333-4444-555555555555",
                "policy_revision": 1,
                "bind": {"address": "127.0.0.1", "port": 0},
                "upstreams": ["127.0.0.1:5400"],
                "upstream_fallback": {"mode": "plain", "upstreams": ["127.0.0.1:15353"]},
                "upstream_routes": [{
                    "suffix": "priv.example.",
                    "target": {"mode": "plain", "upstreams": ["127.0.0.1:5401"]},
                    "fallback": {"mode": "plain", "upstreams": ["127.0.0.1:15353"]}
                }],
                "profiles": {"restricted": []},
                "default_device_profile": "restricted"
            }"#,
        )
        .unwrap();
        let bound: SocketAddr = "127.0.0.1:15353".parse().unwrap();
        let error = reject_upstream_self_loop(&config, bound)
            .unwrap_err()
            .to_string();
        assert!(error.contains("root fallback"), "{error}");

        let mut route_only = config.clone();
        route_only.upstream_fallback = None;
        let error = reject_upstream_self_loop(&route_only, bound)
            .unwrap_err()
            .to_string();
        assert!(error.contains("fallback"), "{error}");
        assert!(error.contains("priv.example."), "{error}");

        let safe: SocketAddr = "127.0.0.1:15354".parse().unwrap();
        assert!(reject_upstream_self_loop(&route_only, safe).is_ok());
    }

    #[test]
    fn self_loop_guard_covers_operator_listed_endpoints_on_every_destination_path() {
        let base: serde_json::Value = serde_json::from_str(
            r#"{
                "household_id": "11111111-2222-3333-4444-555555555555",
                "policy_revision": 1,
                "bind": {"address": "127.0.0.1", "port": 0},
                "additional_self_endpoints": ["10.77.0.53:53", "[::1]:53"],
                "upstreams": ["127.0.0.1:5400"],
                "profiles": {"restricted": []},
                "default_device_profile": "restricted"
            }"#,
        )
        .unwrap();
        let bound: SocketAddr = "127.0.0.1:15353".parse().unwrap();
        let safe: Config = serde_json::from_slice(&serde_json::to_vec(&base).unwrap()).unwrap();
        assert!(reject_upstream_self_loop(&safe, bound).is_ok());

        // Every destination path, including both address families. The IPv4
        // entry stands for a Docker host publish with a different port; the
        // IPv6 entry is matched exactly in a private reverse zone override.
        let destinations = [
            serde_json::json!({"upstreams": ["10.77.0.53:53"]}),
            serde_json::json!({"upstreams": [], "encrypted_upstreams": [
                {"scheme": "dot", "bootstrap": "10.77.0.53", "port": 53, "server_name": "dns.example.test"}
            ]}),
            serde_json::json!({"upstream_fallback": {"mode": "plain", "upstreams": ["10.77.0.53:53"]}}),
            serde_json::json!({"upstream_routes": [{
                "suffix": "r.example.", "target": {"mode": "plain", "upstreams": ["10.77.0.53:53"]}
            }]}),
            serde_json::json!({"upstream_routes": [{
                "suffix": "r.example.",
                "target": {"mode": "plain", "upstreams": ["127.0.0.1:5401"]},
                "fallback": {"mode": "plain", "upstreams": ["10.77.0.53:53"]}
            }]}),
            serde_json::json!({"private_reverse": {
                "target": {"mode": "plain", "upstreams": ["10.77.0.53:53"]}
            }}),
            serde_json::json!({"private_reverse": {"zones": {
                "10.in-addr.arpa.": {"mode": "plain", "upstreams": ["[::1]:53"]}
            }}}),
        ];
        for extra in destinations {
            let mut value = base.clone();
            for (key, content) in extra.as_object().unwrap() {
                value[key.as_str()] = content.clone();
            }
            let config: Config =
                serde_json::from_slice(&serde_json::to_vec(&value).unwrap()).unwrap();
            assert!(reject_upstream_self_loop(&config, bound).is_err());
        }

        // Config-time validation shares the same list and predicate.
        let mut listed = base.clone();
        listed["upstreams"] = serde_json::json!(["10.77.0.53:53"]);
        assert!(Config::parse(&serde_json::to_vec(&listed).unwrap()).is_err());

        // No blanket same-port rejection for an address that was never listed.
        let mut unlisted = base.clone();
        unlisted["upstreams"] = serde_json::json!(["192.0.2.1:15353"]);
        let config: Config =
            serde_json::from_slice(&serde_json::to_vec(&unlisted).unwrap()).unwrap();
        assert!(reject_upstream_self_loop(&config, bound).is_ok());
    }
    #[tokio::test]
    async fn device_catalogs_share_the_global_cache_capacity_and_clear_registry() {
        let config=Config::parse(br#"{
            "household_id":"11111111-2222-3333-4444-555555555555","policy_revision":1,
            "bind":{"address":"127.0.0.1","port":0},"profiles":{"restricted":[]},"default_device_profile":"restricted",
            "upstreams":["127.0.0.1:5301"],"cache":{"max_entries":17},
            "device_dns":{"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee":{
                "client_addresses":["127.0.0.2"],"filtering_enabled":true,"log_queries":true,"safe_search":null,
                "upstream_settings":{"primary":{"mode":"plain","upstreams":["127.0.0.1:5302"]},"fallback":{"mode":"plain","upstreams":["127.0.0.1:5303"]},"routes":[{"suffix":"other.test","target":{"mode":"plain","upstreams":["127.0.0.1:5304"]}}],"strategy":"round_robin","concurrency":1}
            }}
        }"#).unwrap();
        let snapshot = build_snapshot(
            config.clone(),
            config.policy(Utc::now()),
            ObservationLog::default(),
            empty_filter(),
            None,
            BundleState {
                generation: 1,
                policy_highwater: 1,
                filter_generation: 0,
                filter_identity: String::new(),
            },
            None,
        )
        .unwrap();
        assert_eq!(snapshot.device_catalogs.len(), 1);
        assert_eq!(snapshot.cache.len(), 4);
        assert_eq!(snapshot.cache.configured_cache_entries(), 17);
        snapshot.cache.clear();
    }
}
