//! Validated, bounded configuration for the Vantyr DNS worker.
//!
//! The file is parsed and fully validated before any socket is bound. All
//! addresses are IP literals (no startup name resolution), all collections and
//! strings have hard caps, and a loopback bind is the default. Non-loopback
//! binds require explicit opt-in and are limited to non-public addresses for
//! private lab containers.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::str::FromStr;

use anyhow::{bail, Result};
use chrono::{DateTime, Utc};
use ipnet::{IpNet, Ipv4Net, Ipv6Net};
use serde::{Deserialize, Serialize};
use vantyr_network_policy::{
    ActionKind, Capability, Device, DeviceId, DeviceKind, DeviceProfileAssignments, Effect,
    Exception, ExceptionScope, HouseholdId, PersonId, Policy, Rule, RuleMatcher, Schedule,
};
use vantyr_network_runtime::check_policy_shape;
use vantyr_network_subscriptions::config::{
    Limits as SubscriptionLimits, QueryPolicy, SourceMetadata, SubscriptionConfig,
    SubscriptionSource,
};

/// Hard cap on a canonical configuration body (bytes). This is also the raw
/// file limit for a legacy config that carries no `published_policy`; neither
/// limit changes for those configs.
pub const MAX_CONFIG_BYTES: usize = 64 * 1024;
/// Outer raw-file cap for a config that carries `published_policy: Some`. Raw
/// bytes include whitespace and the enclosing JSON envelope, so this is a
/// deliberate, bounded widening of the reader only: the canonical policy and
/// the canonical local config are each still held to `MAX_CONFIG_BYTES`.
pub const MAX_CONFIG_RAW_BYTES: usize = 128 * 1024;
pub const MAX_UPSTREAMS: usize = 8;
/// Hard bound on zone-by-zone private reverse overrides. The reviewed IANA
/// snapshot contains exactly 97 origins, so a legitimate map can never exceed
/// the number of origins an operator could override.
pub const MAX_PRIVATE_REVERSE_ZONES: usize = 97;
/// Default per-query upstream concurrency. It matches the maintained resolver's
/// `num_concurrent_reqs` default and today's worker behaviour, so an omitted
/// block cannot silently change ordering or fan-out.
pub const DEFAULT_UPSTREAM_CONCURRENCY: usize = 2;
/// Hard bound on operator-declared per-suffix upstream routes. Routes are keyed
/// only by their DNS suffix; there is no id or indirection registry.
pub const MAX_UPSTREAM_ROUTES: usize = 16;
pub const MAX_ZONES: usize = 32;
pub const MAX_RECORDS_PER_ZONE: usize = 512;
/// Bound on operator-configured exact-domain answer overrides.
pub const MAX_REWRITES: usize = MAX_RECORDS_PER_ZONE;
pub const MAX_DEVICES: usize = 256;
pub const MAX_SOURCE_IPS_PER_DEVICE: usize = 16;
/// Bounded CIDR source ranges per device, and across the whole config. These
/// mirror the exact-IP caps so an operator cannot grow the match set without a
/// size-bound config edit.
pub const MAX_SOURCE_RANGES_PER_DEVICE: usize = 16;
pub const MAX_SOURCE_RANGES: usize = 256;
pub const MAX_PROFILES: usize = 64;
pub const MAX_RULES_PER_PROFILE: usize = 512;
pub const MAX_LABEL_LEN: usize = 128;
pub const MAX_NAME_LEN: usize = 255;
pub const MAX_REASON_LEN: usize = 256;
/// Rule ids are server-assigned in the shared policy; this mirrors its cap.
pub const MAX_ID_LEN: usize = 64;
pub const MAX_TIMEZONE_LEN: usize = 64;
/// Bounded canonical HTTP path carried inside an HTTP-only rule. The DNS worker
/// never evaluates these rules; it only carries the exact bytes for the shared
/// evaluator and the inspecting worker. This mirrors vantyr-network-proxy config
/// MAX_PATH_LEN (2048); the separate inspection-config 4096 constant bounds
/// filesystem paths for custody files, not HTTP request or rule paths.
pub const MAX_HTTP_PATH_LEN: usize = 2048;
/// Bounded typed carries for controller person rules and authorized exceptions.
/// DNS has no verified person at query time. Person rules and person-scoped
/// exceptions cannot be selected from a source IP; device-scoped exceptions
/// retain the existing shared scope/time precedence without inferring a person.
pub const MAX_PERSON_RULES: usize = MAX_DEVICES;
pub const MAX_RULES_PER_PERSON: usize = MAX_RULES_PER_PROFILE;
pub const MAX_EXCEPTIONS: usize = 64;
pub const MAX_RULES_PER_EXCEPTION: usize = MAX_RULES_PER_PROFILE;
/// Bounded PEM string carried inside the one durable bundle (not a path).
pub const MAX_CA_PEM_BYTES: usize = 16 * 1024;
pub const MAX_DOH_PATH_LEN: usize = 256;
/// Bounded operator-supplied DoH server hostname (a DNS name, not a URL). It is
/// both the certificate verification identity and the HTTP `:authority` the
/// listener accepts; no wildcard or per-client form is supported.
pub const MAX_DOH_HOSTNAME_LEN: usize = 253;
pub const MAX_TTL_SECS: u32 = 86_400;
pub const MAX_STALE_SECS: u64 = 30 * 24 * 60 * 60;
pub const DEFAULT_PORT: u16 = 15_353;
pub const HEARTBEAT_TTL_SECS: u64 = 90;
const EVENT_RETENTION_SECS: u64 = 24 * 60 * 60;

// Filter configuration is deliberately only *settings*: source ids/formats and
// bounded regular-file paths, plus an operator-provided service catalog and
// explicitly selected ids. The validated list bytes live in the durable bundle
// as typed material, never in this 64 KiB config. These bounds mirror the
// accepted `vantyr-network-filter` limits.
pub const MAX_FILTER_SOURCES: usize = 32;
pub const MAX_FILTER_PATH_LEN: usize = 512;
pub const MAX_FILTER_FIELD_LEN: usize = 200;
pub const MAX_SELECTED_SERVICES: usize = 64;
pub const MAX_SERVICE_DOMAINS: usize = 512;
pub const MAX_SUBSCRIPTION_SOURCES: usize = 32;
pub const MAX_CACHE_PATH_LEN: usize = 512;
/// Bounds on operator-supplied DoT server certificate/key path strings. The
/// files themselves are read with their own byte bound in `dot::load_server_config`.
pub const MAX_TLS_PATH_LEN: usize = 512;

// Bounded response-cache settings. The entry cap counts cached RESPONSES, not
// bytes: one response may be large, so this is a count bound only and is not a
// memory-size guarantee. The default preserves the previously fixed 4096-entry
// cache exactly; the maximum is deliberately modest (no unbounded admission).
pub const DEFAULT_CACHE_ENTRIES: u64 = 4096;
pub const MAX_CACHE_ENTRIES: u64 = 65_536;
/// Hard bound on operator-supplied bogus-NXDOMAIN answer IPs.
pub const MAX_BOGUS_NXDOMAIN_IPS: usize = 64;

// Operator-local source admission. All collections and numbers are bounded;
// the defaults are fully omitted again on serialisation so an older bundle
// round-trips byte-for-byte.
pub const MAX_ADMISSION_QPS: u32 = 10_000;
pub const MAX_ADMISSION_BURST: u32 = 10_000;
pub const MAX_ADMISSION_KEYS: usize = 4096;
pub const MAX_ADMISSION_IDLE_SECS: u64 = 86_400;

/// Canonicalise only IPv4-mapped IPv6 (`::ffff:a.b.c.d`) to IPv4. Native IPv6
/// loopback (`::1`) and deprecated IPv4-compatible addresses (`::a.b.c.d`)
/// stay IPv6 and are never silently reinterpreted as an IPv4 address.
pub fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => {
            let s = v6.segments();
            if s[..5].iter().all(|&part| part == 0) && s[5] == 0xffff {
                IpAddr::V4(Ipv4Addr::new(
                    (s[6] >> 8) as u8,
                    s[6] as u8,
                    (s[7] >> 8) as u8,
                    s[7] as u8,
                ))
            } else {
                IpAddr::V6(v6)
            }
        }
        v4 => v4,
    }
}

/// True for an unspecified/wildcard listener address after canonicalisation.
/// An IPv4-mapped IPv6 wildcard (`::ffff:0.0.0.0`) is the IPv4 wildcard and is
/// treated the same as `0.0.0.0`; native `::` stays the IPv6 wildcard. This is
/// only a bind-shape test: the opt-ins are enforced separately in `validate`.
pub(crate) fn is_wildcard_bind(ip: IpAddr) -> bool {
    normalize_ip(ip).is_unspecified()
}

/// Parse an IP literal and return its canonical form.
fn parsed_ip(raw: &str, field: &str) -> Result<IpAddr> {
    let ip = IpAddr::from_str(raw)
        .map_err(|_| anyhow::anyhow!("{field} '{raw}' must be an IP literal"))?;
    Ok(normalize_ip(ip))
}

/// Shape and TTL bounds for one exact-domain rewrite record. Names are
/// absolute so a rewrite can never depend on a resolver search suffix.
fn validate_rewrite_record(record: &RecordSpec) -> Result<()> {
    let name = record.name();
    if name.is_empty() || name.len() > MAX_NAME_LEN || !name.ends_with('.') {
        bail!("rewrite name must be a fully qualified name within {MAX_NAME_LEN} characters");
    }
    hickory_server::proto::rr::Name::from_str(name)
        .map_err(|_| anyhow::anyhow!("invalid rewrite name '{name}'"))?;
    if !(1..=MAX_TTL_SECS).contains(&record.ttl()) {
        bail!("rewrite TTL must be 1..={MAX_TTL_SECS}");
    }
    match record {
        RecordSpec::A { addr, .. } => {
            Ipv4Addr::from_str(addr)
                .map_err(|_| anyhow::anyhow!("invalid rewrite A address '{addr}'"))?;
        }
        RecordSpec::Aaaa { addr, .. } => {
            Ipv6Addr::from_str(addr)
                .map_err(|_| anyhow::anyhow!("invalid rewrite AAAA address '{addr}'"))?;
        }
        RecordSpec::Cname { target, .. } => {
            if target.is_empty() || target.len() > MAX_NAME_LEN || !target.ends_with('.') {
                bail!("rewrite CNAME target must be a fully qualified name within {MAX_NAME_LEN} characters");
            }
            hickory_server::proto::rr::Name::from_str(target)
                .map_err(|_| anyhow::anyhow!("invalid rewrite CNAME target '{target}'"))?;
        }
    }
    Ok(())
}

/// One bounded rule check shared by the safety baseline and device profiles.
fn validate_rule_spec(
    rule: &RuleSpec,
    baseline: bool,
    seen_ids: &mut BTreeSet<String>,
    place: &str,
) -> Result<()> {
    if let Some(id) = &rule.id {
        if id.is_empty()
            || id.len() > MAX_ID_LEN
            || id.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            bail!("rule id in {place} must be 1..={MAX_ID_LEN} non-blank chars");
        }
        if !seen_ids.insert(id.clone()) {
            bail!("rule ids must be unique within a policy");
        }
    }
    if let Some(reason) = &rule.reason {
        if reason.len() > MAX_REASON_LEN || reason.chars().any(char::is_control) {
            bail!("rule reason in {place} is unbounded or contains control chars");
        }
    }
    match &rule.matcher {
        MatchSpec::Exact { value } | MatchSpec::Suffix { value } => {
            if value.is_empty()
                || value.len() > MAX_NAME_LEN
                || value.chars().any(|c| c.is_control() || c.is_whitespace())
            {
                bail!("rule value in {place} must be 1..={MAX_NAME_LEN} characters");
            }
        }
        MatchSpec::HttpPathExact { host, path } | MatchSpec::HttpPathPrefix { host, path } => {
            validate_http_host(host)?;
            validate_http_path(path)?;
        }
        MatchSpec::Any => {}
    }
    if let Some(schedule) = &rule.schedule {
        schedule.validate(place)?;
    }
    if baseline && rule.effect == Effect::Allow {
        bail!("the safety baseline may only contain deny rules");
    }
    Ok(())
}

/// Convert a validated spec to the shared core `Rule`. Explicit ids, reasons
/// and schedules are carried across untouched; locally authored rules get
/// stable generated values. Whole-policy equality with a compiled controller
/// policy depends on preserving these fields exactly.
fn build_rule(spec: &RuleSpec, place: &str, index: usize) -> Rule {
    // Values are carried verbatim: the evaluator already compares names and
    // matchers case-insensitively, and a compiled controller policy must have
    // exactly the same bytes as the policy the controller published.
    let matcher = match &spec.matcher {
        MatchSpec::Exact { value } => RuleMatcher::HostExact(value.clone()),
        MatchSpec::Suffix { value } => RuleMatcher::DomainSuffix(value.clone()),
        MatchSpec::Any => RuleMatcher::Any,
        // Carried byte-for-byte: the shared matcher owns the HTTP-only action
        // guard and segment-boundary semantics. This worker neither evaluates
        // nor rewrites the path.
        MatchSpec::HttpPathExact { host, path } => RuleMatcher::HttpPathExact {
            host: host.clone(),
            path: path.clone(),
        },
        MatchSpec::HttpPathPrefix { host, path } => RuleMatcher::HttpPathPrefix {
            host: host.clone(),
            path: path.clone(),
        },
    };
    let schedule = spec.schedule.as_ref().map(|schedule| Schedule {
        weekdays: schedule.weekdays.clone(),
        start_minute: schedule.start_minute,
        end_minute: schedule.end_minute,
        timezone: schedule.timezone.clone(),
    });
    Rule {
        id: spec
            .id
            .clone()
            .unwrap_or_else(|| format!("{place}-{index}")),
        effect: spec.effect,
        matcher,
        schedule,
        reason: spec
            .reason
            .clone()
            .unwrap_or_else(|| format!("{place} rule {index}")),
    }
}

/// Profile names are weak labels: bounded and syntactically checked everywhere,
/// including under managed assignments where the old membership check is
/// bypassed. A managed reference is never allowed to smuggle an unbounded name.
fn validate_profile_name(name: &str, place: &str) -> Result<()> {
    if name.is_empty() || name.len() > MAX_LABEL_LEN {
        bail!("profile name in {place} must be 1..={MAX_LABEL_LEN} characters");
    }
    Ok(())
}

/// Validate one carried exception structurally. Approver authority is NOT
/// inferred from this worker's config: DNS has no person inventory. It fails
/// closed on id format, scope references, counts and time ordering only, and
/// leaves current-validity to the shared evaluator's `valid_at`.
fn validate_exception_spec(
    spec: &ExceptionSpec,
    index: usize,
    seen_rule_ids: &mut BTreeSet<String>,
    seen_exception_ids: &mut BTreeSet<String>,
) -> Result<()> {
    let place = format!("exception {index}");
    if spec.id.is_empty()
        || spec.id.len() > MAX_ID_LEN
        || spec.id.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        bail!("{place} id must be 1..={MAX_ID_LEN} non-blank characters");
    }
    if !seen_exception_ids.insert(spec.id.clone()) {
        bail!("exception ids must be unique within a policy");
    }
    let approver = PersonId::from_str(&spec.approver)
        .map_err(|_| anyhow::anyhow!("{place} approver is not a UUID"))?;
    if approver.is_nil() {
        bail!("{place} approver must not be the nil UUID");
    }
    // Format and scope-shape checks use the shared type directly. No person
    // inventory exists in DNS, so a valid UUID is not an authority claim.
    let scope = spec.scope.to_shared()?;
    let scoped_id = match scope {
        ExceptionScope::Device(id) | ExceptionScope::Person(id) => id,
        ExceptionScope::DeviceAction { device_id, .. } => device_id,
    };
    if scoped_id.is_nil() {
        bail!("exception scope must not name the nil UUID");
    }
    if spec.rules.len() > MAX_RULES_PER_EXCEPTION {
        bail!("{place} exceeds {MAX_RULES_PER_EXCEPTION} rules");
    }
    for rule in &spec.rules {
        validate_rule_spec(rule, false, seen_rule_ids, &place)?;
    }
    if spec.approved_at >= spec.expires_at {
        bail!("{place} expiry must be strictly after approval");
    }
    if let Some(revoked) = spec.revoked_at {
        if revoked < spec.approved_at {
            bail!("{place} revocation must not precede approval");
        }
    }
    Ok(())
}

/// Validate the entire household map without requiring every inventory device
/// to have a local source mapping. Extra map entries create no local devices.
fn validate_managed_assignments(config: &Config) -> Result<()> {
    // All rule/UUID fields have already been validated before this call.
    // A fixed construction timestamp is validation-only and never published.
    config
        .policy_at(DateTime::<Utc>::UNIX_EPOCH)
        .validate_device_profile_assignments()
        .map_err(anyhow::Error::msg)
}

fn default_loopback() -> String {
    "127.0.0.1".to_owned()
}
fn default_port() -> u16 {
    DEFAULT_PORT
}
fn default_bind() -> BindConfig {
    BindConfig {
        address: default_loopback(),
        port: default_port(),
        allow_non_loopback: false,
        allow_wildcard: false,
    }
}
fn default_true() -> bool {
    true
}
fn default_cache_entries() -> u64 {
    DEFAULT_CACHE_ENTRIES
}
fn default_upstream_concurrency() -> usize {
    DEFAULT_UPSTREAM_CONCURRENCY
}
fn default_personal_computer() -> DeviceKind {
    DeviceKind::PersonalComputer
}
fn default_sinkhole_ttl() -> u32 {
    60
}
fn default_stale_secs() -> u64 {
    24 * 60 * 60
}
fn default_timezone() -> String {
    "UTC".to_owned()
}
fn default_profiles() -> BTreeMap<String, Vec<RuleSpec>> {
    let mut profiles = BTreeMap::new();
    profiles.insert(
        "restricted".to_owned(),
        vec![RuleSpec {
            id: None,
            effect: Effect::Deny,
            matcher: MatchSpec::Suffix {
                value: "example".to_owned(),
            },
            reason: None,
            schedule: None,
        }],
    );
    profiles
}
fn default_device_profile() -> String {
    "restricted".to_owned()
}

/// Explicit listener settings. The default is a high loopback port shared by
/// UDP and TCP; privileged ports are always rejected.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BindConfig {
    #[serde(default = "default_loopback")]
    pub address: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default)]
    pub allow_non_loopback: bool,
    /// Defaults to false. An unspecified/wildcard bind (`0.0.0.0` or `::`)
    /// needs BOTH this opt-in and `allow_non_loopback = true`; it is a separate
    /// permission and never grants any client access or relaxes admission.
    #[serde(default)]
    pub allow_wildcard: bool,
}

/// Explicit operator opt-in for a DNS-over-TLS server listener. There is no
/// implicit enablement: a listener exists only when `enabled` is true AND both
/// bounded paths are supplied. The bind is separate from the plaintext UDP/TCP
/// bind (Hickory requires a different port); the same source-IP device mapping
/// and immutable policy apply to decrypted queries. The whole block is
/// transport identity: a reload that changes it is rejected. Only the key
/// material at the fixed `cert_path`/`key_path` can be rotated in place by the
/// explicit certificate operation; the paths and enablement cannot change.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DotListenerConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_bind")]
    pub bind: BindConfig,
    pub cert_path: String,
    pub key_path: String,
}

/// Explicit operator opt-in for a DNS-over-HTTPS (HTTP/2) server listener.
/// Like the DoT block it is inert unless `enabled` is true. It shares the
/// `FilteringHandler` and immutable policy, uses the same protected certificate
/// custody, and is registered on the Hickory server with the `h2` ALPN only.
///
/// `hostname` is the single certificate verification identity and expected
/// HTTP authority; `path` is the single accepted endpoint. The client source is
/// always the accepted socket address: `X-Forwarded-For` and other headers are
/// never consulted, so per-client path identities and trusted-proxy mapping
/// remain out of scope. Changing any field is a transport change rejected by
/// reload; only the key material at the fixed paths can be rotated in place.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DohListenerConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_bind")]
    pub bind: BindConfig,
    pub hostname: String,
    pub path: String,
    pub cert_path: String,
    pub key_path: String,
}

/// Explicit operator opt-in for a DNS-over-QUIC (DoQ) server listener. Like
/// the DoT block it is inert unless `enabled` is true AND both bounded paths
/// are supplied. It has no hostname or path: the wire identity is the single
/// `doq` ALPN and the certificate carried by the prepared rustls config, and the
/// client source is always the accepted QUIC connection address.
///
/// The bind is UDP on its own port. The same `FilteringHandler`, immutable
/// policy and source-IP device mapping apply to decrypted queries. The whole
/// block is transport identity and a reload that changes any field is rejected;
/// only the key material at the fixed paths can be rotated in place.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DoqListenerConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_bind")]
    pub bind: BindConfig,
    pub cert_path: String,
    pub key_path: String,
}

/// Explicit operator opt-in for a small, fixed HTTP block page. This listener
/// is deliberately independent of query policy: it does not read a snapshot,
/// inspect a Host/path/query, look up a device or reason, and it never changes
/// how a denied query is answered. A browser only reaches it when the operator
/// has separately configured sinkhole answers that point at an address this
/// listener actually serves, and the browser then makes a plain HTTP request
/// to port 80. Enabling the listener alone publishes no address and rewires no
/// traffic.
///
/// The bind uses the same explicit `BindConfig` shape as every other listener.
/// A privileged bind is refused unless `allow_privileged_port` is true, and
/// even then only exactly port 80 (the HTTP default port) is permitted. Port
/// zero remains available for bounded loopback tests. The whole block is
/// transport identity: a reload that changes any field is rejected, so a
/// running page cannot be silently moved or retargeted.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SinkholePageListenerConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_bind")]
    pub bind: BindConfig,
    /// Defaults to false. Opting in permits exactly one privileged port (80);
    /// no other port below 1024 is ever accepted.
    #[serde(default)]
    pub allow_privileged_port: bool,
}

impl Default for BindConfig {
    fn default() -> Self {
        default_bind()
    }
}

impl BindConfig {
    pub fn address(&self) -> IpAddr {
        // Validated in Config::validate before the worker starts.
        IpAddr::from_str(&self.address).expect("validated bind address")
    }

    pub fn configured_addr(&self) -> SocketAddr {
        SocketAddr::new(self.address(), self.port)
    }
}

/// How a denied query is answered. NXDOMAIN is the default: it is a stable,
/// cacheable denial that does not depend on a synthetic address.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum DenyConfig {
    #[default]
    Nxdomain,
    Refused,
    Sinkhole {
        ipv4: Option<String>,
        ipv6: Option<String>,
        #[serde(default = "default_sinkhole_ttl")]
        ttl: u32,
    },
}

impl DenyConfig {
    /// Parsed sinkhole addresses and TTL, after validation.
    pub fn sinkhole(&self) -> Option<(Option<Ipv4Addr>, Option<Ipv6Addr>, u32)> {
        match self {
            Self::Sinkhole { ipv4, ipv6, ttl } => Some((
                ipv4.as_ref()
                    .map(|s| s.parse().expect("validated sinkhole v4")),
                ipv6.as_ref()
                    .map(|s| s.parse().expect("validated sinkhole v6")),
                *ttl,
            )),
            _ => None,
        }
    }
}

/// One authoritative local record. Multiple A/AAAA records for one owner are
/// accumulated into one record set by the catalog builder.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum RecordSpec {
    A {
        name: String,
        ttl: u32,
        addr: String,
    },
    Aaaa {
        name: String,
        ttl: u32,
        addr: String,
    },
    Cname {
        name: String,
        ttl: u32,
        target: String,
    },
}

impl RecordSpec {
    pub fn name(&self) -> &str {
        match self {
            Self::A { name, .. } | Self::Aaaa { name, .. } | Self::Cname { name, .. } => name,
        }
    }
    fn ttl(&self) -> u32 {
        match self {
            Self::A { ttl, .. } | Self::Aaaa { ttl, .. } | Self::Cname { ttl, .. } => *ttl,
        }
    }
}

/// A domain rule. Exact, suffix and `any` matchers are the syntax DNS can
/// enforce today. `id`, `schedule` and an explicit (possibly empty) `reason`
/// let a controller-authored core `Rule` round-trip through this config without
/// being rewritten, so a compiled bundle still equals the whole source policy.
/// There is no external list parser and no category feed.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuleSpec {
    /// When absent, a stable per-profile id is generated for local configs.
    #[serde(default)]
    pub id: Option<String>,
    pub effect: Effect,
    #[serde(rename = "match")]
    pub matcher: MatchSpec,
    /// `None` generates a descriptive reason; `Some("")` is preserved verbatim.
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub schedule: Option<ScheduleSpec>,
}

/// The exact shape of the shared policy's `Schedule`. An invalid timezone is
/// not substituted with a host timezone by the evaluator; it simply makes the
/// window inactive.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleSpec {
    pub weekdays: Vec<u8>,
    pub start_minute: u32,
    pub end_minute: u32,
    pub timezone: String,
}

impl ScheduleSpec {
    fn validate(&self, where_: &str) -> Result<()> {
        if self.weekdays.is_empty() || self.weekdays.len() > 7 {
            bail!("{where_} schedule needs 1..=7 weekdays");
        }
        let mut seen = BTreeSet::new();
        for day in &self.weekdays {
            if *day > 6 || !seen.insert(*day) {
                bail!("{where_} schedule weekdays must be unique 0..=6");
            }
        }
        if self.start_minute > 1440 || self.end_minute > 1440 {
            bail!("{where_} schedule minutes must be 0..=1440");
        }
        if self.timezone.is_empty()
            || self.timezone.len() > MAX_TIMEZONE_LEN
            || self
                .timezone
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
        {
            bail!("{where_} schedule timezone is unbounded or malformed");
        }
        Ok(())
    }
}

/// Typed scope carry for one shared exception. IDs are strings in config so a
/// controller-authored UUID survives serialization exactly; `policy_at` parses
/// them once validation has proved their format. The shared identity semantics
/// are unchanged: a `Person` scope still needs a verified session to match,
/// which DNS never supplies.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExceptionScopeSpec {
    Device {
        device_id: String,
    },
    Person {
        person_id: String,
    },
    DeviceAction {
        device_id: String,
        action: ActionKind,
    },
}

impl ExceptionScopeSpec {
    fn to_shared(&self) -> Result<ExceptionScope> {
        match self {
            Self::Device { device_id } => Ok(ExceptionScope::Device(
                DeviceId::from_str(device_id)
                    .map_err(|_| anyhow::anyhow!("exception device scope is not a UUID"))?,
            )),
            Self::Person { person_id } => Ok(ExceptionScope::Person(
                PersonId::from_str(person_id)
                    .map_err(|_| anyhow::anyhow!("exception person scope is not a UUID"))?,
            )),
            Self::DeviceAction { device_id, action } => Ok(ExceptionScope::DeviceAction {
                device_id: DeviceId::from_str(device_id)
                    .map_err(|_| anyhow::anyhow!("exception device scope is not a UUID"))?,
                action: *action,
            }),
        }
    }
}

/// Bounded, lossless carry for one shared authorized exception. Approver and
/// scope are carried, never inferred from the local device inventory: this
/// worker has no person inventory and cannot establish approval authority, so
/// it only fails closed on format, scope references, counts and time ordering.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExceptionSpec {
    pub id: String,
    pub approver: String,
    pub approved_at: DateTime<Utc>,
    pub scope: ExceptionScopeSpec,
    pub rules: Vec<RuleSpec>,
    pub expires_at: DateTime<Utc>,
    #[serde(default)]
    pub revoked_at: Option<DateTime<Utc>>,
}

impl ExceptionSpec {
    fn to_shared(&self) -> Result<Exception> {
        let rules = self
            .rules
            .iter()
            .enumerate()
            .map(|(index, rule)| build_rule(rule, &format!("exception-{}", self.id), index))
            .collect();
        Ok(Exception {
            id: self.id.clone(),
            approver: PersonId::from_str(&self.approver)
                .map_err(|_| anyhow::anyhow!("exception approver is not a UUID"))?,
            approved_at: self.approved_at,
            scope: self.scope.to_shared()?,
            rules,
            expires_at: self.expires_at,
            revoked_at: self.revoked_at,
        })
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum MatchSpec {
    Exact {
        value: String,
    },
    Suffix {
        value: String,
    },
    /// Matches every name. Only useful with `Deny` under a deny-by-default
    /// policy; accepted so a core `Any` rule is never silently dropped.
    Any,
    /// HTTP-only. The host and canonical path bytes are carried unchanged into
    /// `RuleMatcher::HttpPathExact`; this worker never evaluates an HTTP action
    /// and never reinterprets a URL. Validation is shape and bounds only.
    HttpPathExact {
        host: String,
        path: String,
    },
    /// HTTP-only segment-boundary prefix. Carried unchanged into
    /// `RuleMatcher::HttpPathPrefix`; no decoding, case folding or path
    /// canonicalisation happens here.
    HttpPathPrefix {
        host: String,
        path: String,
    },
}

/// Validate an HTTP rule host without resolving or rewriting it. A single
/// trailing dot is tolerated because the shared matcher normalises one; every
/// label is otherwise a plain DNS label. No lookup, wildcard expansion or
/// percent decoding is performed in the DNS worker.
fn validate_http_host(host: &str) -> Result<()> {
    if host.is_empty()
        || host.len() > MAX_NAME_LEN
        || host
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '%' || c == '*')
    {
        bail!("HTTP rule host must be 1..={MAX_NAME_LEN} plain DNS-name characters");
    }
    let bare = host.strip_suffix('.').unwrap_or(host);
    if bare.is_empty() {
        bail!("HTTP rule host must have at least one label");
    }
    for label in bare.split('.') {
        if label.is_empty()
            || label.len() > 63
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || label.starts_with('-')
            || label.ends_with('-')
        {
            bail!("HTTP rule host has an invalid DNS label");
        }
    }
    Ok(())
}

/// Validate the shape of a canonical HTTP rule path. The bytes are carried
/// unchanged to the shared matcher: no canonicalisation, decoding or dot-segment
/// collapse is done here, because DNS never sees an HTTP request. Delimiter
/// escapes an origin could decode differently are refused conservatively.
fn validate_http_path(path: &str) -> Result<()> {
    if path.is_empty() || path.len() > MAX_HTTP_PATH_LEN {
        bail!("HTTP rule path must be 1..={MAX_HTTP_PATH_LEN} bytes");
    }
    if !path.starts_with('/') || path.starts_with("//") {
        bail!("HTTP rule path must be absolute with exactly one leading slash");
    }
    if path.contains('?') || path.contains('#') || path.contains('\\') {
        bail!("HTTP rule path must not contain a query, fragment or backslash");
    }
    if path
        .bytes()
        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        bail!("HTTP rule path contains a control or whitespace byte");
    }
    let upper = path.to_ascii_uppercase();
    if ["%2F", "%5C", "%3F", "%23", "%25", "%2E"]
        .iter()
        .any(|escape| upper.contains(escape))
    {
        bail!("HTTP rule path uses an ambiguous encoded delimiter or dot");
    }
    Ok(())
}

/// One verified encrypted upstream. The bootstrap address is a literal IP so
/// no second uncontrolled lookup can redirect the connection; `server_name`
/// is the certificate verification identity (on-wire SNI only for DoH; for
/// DoQ it is verified by rustls against the maintained quinn client config).
/// `ca_pem` is optional bounded PEM material for an explicit local CA.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "scheme", rename_all = "snake_case", deny_unknown_fields)]
pub enum EncryptedUpstreamSpec {
    Dot {
        bootstrap: String,
        #[serde(default)]
        port: Option<u16>,
        server_name: String,
        #[serde(default)]
        ca_pem: Option<String>,
    },
    Doh {
        bootstrap: String,
        #[serde(default)]
        port: Option<u16>,
        server_name: String,
        path: String,
        #[serde(default)]
        ca_pem: Option<String>,
    },
    H3 {
        bootstrap: String,
        #[serde(default)]
        port: Option<u16>,
        server_name: String,
        path: String,
        #[serde(default)]
        ca_pem: Option<String>,
    },
    /// DNS-over-QUIC upstream. It has no HTTP path: the maintained Hickory
    /// QUIC client selects the single `doq` ALPN from the shared rustls config,
    /// and `server_name` is the certificate verification identity. The bootstrap
    /// stays a literal IP so this independently supplied name is never resolved
    /// a second time.
    Doq {
        bootstrap: String,
        #[serde(default)]
        port: Option<u16>,
        server_name: String,
        #[serde(default)]
        ca_pem: Option<String>,
    },
}

impl EncryptedUpstreamSpec {
    pub fn bootstrap(&self) -> &str {
        match self {
            Self::Dot { bootstrap, .. }
            | Self::Doh { bootstrap, .. }
            | Self::H3 { bootstrap, .. }
            | Self::Doq { bootstrap, .. } => bootstrap,
        }
    }
    pub fn port(&self) -> u16 {
        match self {
            Self::Dot { port, .. } | Self::Doq { port, .. } => port.unwrap_or(853),
            Self::Doh { port, .. } | Self::H3 { port, .. } => port.unwrap_or(443),
        }
    }
    pub fn server_name(&self) -> &str {
        match self {
            Self::Dot { server_name, .. }
            | Self::Doh { server_name, .. }
            | Self::H3 { server_name, .. }
            | Self::Doq { server_name, .. } => server_name,
        }
    }
    pub fn ca_pem(&self) -> Option<&str> {
        match self {
            Self::Dot { ca_pem, .. }
            | Self::Doh { ca_pem, .. }
            | Self::H3 { ca_pem, .. }
            | Self::Doq { ca_pem, .. } => ca_pem.as_deref(),
        }
    }
    /// Scheme label used in diagnostics (never echoes the bootstrap value).
    pub fn scheme(&self) -> &'static str {
        match self {
            Self::Dot { .. } => "dot",
            Self::Doh { .. } => "doh",
            Self::H3 { .. } => "h3",
            Self::Doq { .. } => "doq",
        }
    }
}

/// The upstream group a suffix route uses. Closed, explicitly tagged, and
/// validated only from the operator config. `Default` is an exact marker for
/// the root pool, not an error fallback: it requires a configured root pool and
/// never silently retries another group. `Plain` and `Encrypted` are isolated
/// pools that never receive ordinary default traffic.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum RouteTarget {
    Default {},
    Plain {
        upstreams: Vec<String>,
    },
    Encrypted {
        upstreams: Vec<EncryptedUpstreamSpec>,
    },
}

impl RouteTarget {
    /// True only for the explicit return-to-root marker.
    pub fn is_default(&self) -> bool {
        matches!(self, Self::Default {})
    }

    /// True only for an explicit plaintext group. Fallback is supported only
    /// from a plaintext primary; an encrypted primary plus fallback is rejected.
    pub(crate) fn is_plain(&self) -> bool {
        matches!(self, Self::Plain { .. })
    }

    pub(crate) fn upstream_count(&self) -> usize {
        match self {
            Self::Default {} => 0,
            Self::Plain { upstreams } => upstreams.len(),
            Self::Encrypted { upstreams } => upstreams.len(),
        }
    }
}

/// Privacy-correct handling of the IANA locally-served reverse zones.
///
/// `None` (the omitted value) is deliberately the guarded default: every
/// checked-in reverse origin gets a local empty-zone guard. Serialising an
/// older bundle leaves the field absent, so its bytes and digest are unchanged,
/// but a cold start now activates the guard instead of forwarding those names
/// to a public pool. An explicit `enabled: false` is both the RFC 6303 disable
/// switch and the operator's deliberate privacy opt-out: it disables guard
/// registrations and restores ordinary routes (including default and fallback)
/// for these names. While the guard is active, an ordinary route at or below a
/// guarded origin is rejected in favour of this explicit block.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PrivateReverseConfig {
    /// `true` when the block is present but this field is absent. `false` is
    /// an explicit, deliberate operator opt-out that restores ordinary
    /// catalog routing (including default and fallback routes) for the
    /// locally-served names.
    #[serde(default = "default_true")]
    pub enabled: bool,

    /// Default is `Empty {}`. There is no return-to-root form and no fallback,
    /// so no guarded name can be returned to the public pool.
    #[serde(default)]
    pub target: PrivateReverseTarget,

    /// Bounded zone-by-zone overrides. Keys must be exact checked-in origins,
    /// never prefixes or ancestors; case-folded duplicates are rejected.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub zones: BTreeMap<String, PrivateReverseTarget>,
}

impl Default for PrivateReverseConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            target: PrivateReverseTarget::Empty {},
            zones: BTreeMap::new(),
        }
    }
}

/// Closed target set for guarded reverse names. Only the two isolated
/// forwarder forms of `RouteTarget` are representable; no return-to-root
/// marker and no fallback field exist, so no code path can return a guarded
/// name to the public root pool.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum PrivateReverseTarget {
    /// Maintained empty authoritative zone (SOA + NS only). Zero egress.
    Empty {},
    /// Operator-chosen plaintext local resolver, IP:port literals only.
    Plain { upstreams: Vec<String> },
    /// Operator-chosen verified encrypted local resolver (DoT/DoH/DoQ).
    Encrypted {
        upstreams: Vec<EncryptedUpstreamSpec>,
    },
}

impl Default for PrivateReverseTarget {
    fn default() -> Self {
        Self::Empty {}
    }
}

impl PrivateReverseTarget {
    /// True only for an explicit local forwarder group. `Empty` consumes no
    /// resolver slice, cache budget or clear-handle entry.
    pub(crate) fn is_forwarder(&self) -> bool {
        matches!(self, Self::Plain { .. } | Self::Encrypted { .. })
    }

    pub(crate) fn upstream_count(&self) -> usize {
        match self {
            Self::Empty {} => 0,
            Self::Plain { upstreams } => upstreams.len(),
            Self::Encrypted { upstreams } => upstreams.len(),
        }
    }

    /// Re-check one group with exactly the root/route helpers, including the
    /// shared self-loop guard. No parallel upstream policy exists.
    fn validate(&self, what: &str, bind: &BindConfig, denied: &[SocketAddr]) -> Result<()> {
        if self.is_forwarder() && !(1..=MAX_UPSTREAMS).contains(&self.upstream_count()) {
            bail!("{what} must contain 1..={MAX_UPSTREAMS} upstreams");
        }
        match self {
            Self::Empty {} => {}
            Self::Plain { upstreams } => {
                validate_plaintext_upstreams(upstreams, what, bind, denied)?;
            }
            Self::Encrypted { upstreams } => {
                validate_encrypted_upstreams(upstreams, what, bind, denied)?;
            }
        }
        Ok(())
    }
}

impl PrivateReverseConfig {
    /// Re-check every bound before any socket is bound or a reload candidate
    /// is published. Target groups are validated even when `enabled == false`:
    /// a disabled block is inert at runtime but must not hide a malformed or
    /// self-looping latent configuration.
    pub(crate) fn validate(&self, bind: &BindConfig, denied: &[SocketAddr]) -> Result<()> {
        self.target
            .validate("private reverse target", bind, denied)?;
        if self.zones.len() > MAX_PRIVATE_REVERSE_ZONES {
            bail!("private_reverse.zones has more than {MAX_PRIVATE_REVERSE_ZONES} entries");
        }
        let mut seen = BTreeSet::new();
        for (origin, target) in &self.zones {
            if origin.is_empty()
                || origin.len() > MAX_NAME_LEN
                || !origin.ends_with('.')
                || !origin.is_ascii()
                || origin.contains('*')
                || origin
                    .trim_end_matches('.')
                    .split('.')
                    .any(|label| label.is_empty() || label.len() > MAX_LABEL_LEN)
            {
                bail!("private_reverse zone key '{origin}' must be a wildcard-free, ASCII FQDN");
            }
            let name = hickory_server::proto::rr::Name::from_str(origin)
                .map_err(|_| anyhow::anyhow!("invalid private_reverse zone key '{origin}'"))?;
            if !crate::private_reverse::is_guarded_origin(&name) {
                bail!("private_reverse zone key '{origin}' is not a checked-in locally-served reverse origin");
            }
            // Exact registry spelling (apart from case), not alternate DNS
            // escape spellings that could collapse separate map keys later.
            if !name.to_string().eq_ignore_ascii_case(origin) {
                bail!("private_reverse zone key must use the literal registry origin spelling");
            }
            let folded = origin.to_ascii_lowercase();
            if !seen.insert(folded) {
                bail!("private_reverse zone key '{origin}' is duplicated after case folding");
            }
            target.validate(&format!("private reverse zone '{origin}'"), bind, denied)?;
        }
        Ok(())
    }
}

/// One operator-declared suffix route. The suffix is a fully qualified DNS
/// name; the maintained `Catalog` longest-label-suffix selection decides which
/// route answers a name. No id, ordinal or registry is introduced.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RouteSpec {
    pub suffix: String,
    pub target: RouteTarget,
    /// Optional explicit fallback group. Absent in older bundles and omitted
    /// again on serialisation. It is consulted only when this route's
    /// plaintext primary is unreachable, never on a DNS error and never as an
    /// implicit return to the root pool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<RouteTarget>,
}

/// Parse the operator-local additional self endpoints once, with the same
/// strict shape as a literal upstream: `IP:port`, non-zero port, canonicalised
/// and duplicate-free. These are explicitly declared endpoints, never values
/// inferred from Docker, NAT or the host interface list.
fn validate_self_loop_denylist(raw: &[String]) -> Result<Vec<SocketAddr>> {
    if raw.len() > MAX_UPSTREAMS {
        bail!("at most {MAX_UPSTREAMS} additional self endpoints are allowed");
    }
    let mut seen = BTreeSet::new();
    let mut canonical = Vec::with_capacity(raw.len());
    for entry in raw {
        let addr = SocketAddr::from_str(entry).map_err(|_| {
            anyhow::anyhow!("additional self endpoint '{entry}' must be an IP:port literal")
        })?;
        if addr.port() == 0 {
            bail!("additional self endpoint port must not be zero");
        }
        let normalized = SocketAddr::new(normalize_ip(addr.ip()), addr.port());
        if !seen.insert(normalized) {
            bail!("duplicate additional self endpoint {addr}");
        }
        canonical.push(normalized);
    }
    Ok(canonical)
}

/// Validate one literal plaintext group with exactly the root rules. `what`
/// is the diagnostic label ("upstream" for the root pool), so the shared
/// checks produce the same messages for root and for a route.
fn validate_plaintext_upstreams(
    upstreams: &[String],
    what: &str,
    bind: &BindConfig,
    denied: &[SocketAddr],
) -> Result<Vec<SocketAddr>> {
    let mut seen = BTreeSet::new();
    let mut canonical = Vec::with_capacity(upstreams.len());
    for raw in upstreams {
        let addr = SocketAddr::from_str(raw)
            .map_err(|_| anyhow::anyhow!("{what} '{raw}' must be an IP:port literal"))?;
        if addr.port() == 0 {
            bail!("{what} port must not be zero");
        }
        let normalized = SocketAddr::new(normalize_ip(addr.ip()), addr.port());
        if !seen.insert(normalized) {
            bail!("duplicate {what} {addr}");
        }
        // The shared guard rejects a same-port loop back to the configured
        // listener (including the IPv4-mapped/IPv4 direction in either order)
        // and a loop back to any operator-listed self endpoint, which may use a
        // different port (Docker host publish -> container listener). An
        // ephemeral bind port (0) is never equal to a validated upstream port,
        // so the configured-bind half stays inert there while the explicit
        // denylist still applies.
        if forwards_to_self_or_denied(&addr, &bind.configured_addr(), denied) {
            bail!("{what} {addr} points back at the listener");
        }
        canonical.push(normalized);
    }
    Ok(canonical)
}

/// Validate one verified encrypted group with exactly the root trust, name,
/// path and self-loop rules. `what` is the diagnostic label for root or route.
fn validate_encrypted_upstreams(
    specs: &[EncryptedUpstreamSpec],
    what: &str,
    bind: &BindConfig,
    denied: &[SocketAddr],
) -> Result<()> {
    for spec in specs {
        let bootstrap = spec.bootstrap();
        if bootstrap.contains("://")
            || bootstrap.contains('@')
            || bootstrap.contains('?')
            || bootstrap.contains('#')
        {
            bail!("{what} bootstrap must be an IP literal, not a URL");
        }
        let ip = IpAddr::from_str(bootstrap)
            .map_err(|_| anyhow::anyhow!("{what} bootstrap must be an IP literal"))?;
        let port = spec.port();
        if port == 0 {
            bail!("{what} port must not be zero");
        }
        if forwards_to_self_or_denied(
            &SocketAddr::new(normalize_ip(ip), port),
            &bind.configured_addr(),
            denied,
        ) {
            bail!("{what} points back at the listener");
        }
        let name = spec.server_name();
        if name.is_empty()
            || name.len() > MAX_NAME_LEN
            || name.chars().any(|c| c.is_control() || c.is_whitespace())
            || name.contains("://")
            || name.contains('@')
        {
            bail!("{what} server_name is invalid");
        }
        if let EncryptedUpstreamSpec::Doh { path, .. } | EncryptedUpstreamSpec::H3 { path, .. } =
            spec
        {
            if path.is_empty()
                || path.len() > MAX_DOH_PATH_LEN
                || !path.starts_with('/')
                || path.chars().any(|c| c.is_control() || c.is_whitespace())
                || path.contains('?')
                || path.contains('#')
                || path.contains('@')
            {
                bail!("{what} DoH path is invalid");
            }
        }
        if let Some(pem) = spec.ca_pem() {
            if pem.len() > MAX_CA_PEM_BYTES || pem.contains('\0') || pem.contains("PRIVATE KEY") {
                bail!("{what} CA material is invalid or oversized");
            }
        }
    }
    Ok(())
}

/// Validate an explicit fallback group with exactly the primary group rules.
/// `Default` is never a fallback: that would be an implicit return to the root
/// pool. A fallback may be plaintext or a verified encrypted upgrade, but an
/// encrypted primary never receives one in this first fallback step.
fn validate_fallback_group(
    target: &RouteTarget,
    what: &str,
    bind: &BindConfig,
    denied: &[SocketAddr],
) -> Result<()> {
    if target.upstream_count() > MAX_UPSTREAMS {
        bail!("{what} has more than {MAX_UPSTREAMS} upstreams");
    }
    match target {
        RouteTarget::Default {} => {
            bail!("{what} may not be a default marker: fallback never reuses the root pool")
        }
        RouteTarget::Plain { upstreams } => {
            if upstreams.is_empty() {
                bail!("{what} has an empty plaintext group");
            }
            validate_plaintext_upstreams(upstreams, what, bind, denied)?;
        }
        RouteTarget::Encrypted { upstreams } => {
            if upstreams.is_empty() {
                bail!("{what} has an empty encrypted group");
            }
            validate_encrypted_upstreams(upstreams, what, bind, denied)?;
        }
    }
    Ok(())
}

/// A device is selected by explicitly configured source IPs or CIDR source
/// ranges. Both are weak association only: they never identify a person or a
/// current session, and no owner or current-user inference is performed.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceConfig {
    pub id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default = "default_personal_computer")]
    pub kind: DeviceKind,
    #[serde(default = "default_true")]
    pub shared: bool,
    pub default_profile: String,
    #[serde(default)]
    pub source_ips: Vec<String>,
    /// Operator-configured CIDR ranges. Kept as validated strings in the one
    /// current config so a bundle round-trip reproduces them exactly.
    #[serde(default)]
    pub source_ranges: Vec<String>,
    /// Optional, explicit per-device SafeSearch policy. `None` inherits the
    /// global `Config::safe_search`; `Some` replaces the whole provider policy
    /// (including the `enabled` master switch and Google/Bing/YouTube modes)
    /// for this one configured device. This is operator-local config only: it
    /// never grants a person identity, an allow rule or any other privilege,
    /// and the household policy decision still gates every query.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safe_search: Option<SafeSearchConfig>,
}

/// Parse one operator CIDR into a canonical, family-checked range. IPv4-mapped
/// IPv6 networks are folded to IPv4 exactly like exact source IPs are, with a
/// 96-bit prefix shift so `::ffff:192.0.2.0/120` is the same range as
/// `192.0.2.0/24`. Native IPv6 and deprecated compatible addresses are never
/// reinterpreted as IPv4; a mapped network whose prefix is shorter than 96
/// spans outside the mapped block and is rejected as a family mismatch.
fn parsed_client_binding(raw: &str) -> Result<IpNet> {
    if let Ok(ip) = raw.parse::<IpAddr>() {
        Ok(IpNet::from(normalize_ip(ip)))
    } else {
        parsed_range(raw)
    }
}

pub(crate) fn parsed_range(raw: &str) -> Result<IpNet> {
    let (addr, prefix) = raw.split_once('/').ok_or_else(|| {
        anyhow::anyhow!("source range '{raw}' must be an IP CIDR with a prefix length")
    })?;
    let ip = IpAddr::from_str(addr)
        .map_err(|_| anyhow::anyhow!("source range '{raw}' has a non-IP network address"))?;
    let prefix = prefix
        .parse::<u8>()
        .map_err(|_| anyhow::anyhow!("source range '{raw}' has an invalid prefix length"))?;
    let range = match ip {
        IpAddr::V4(v4) => {
            if prefix > 32 {
                bail!("source range '{raw}' has an IPv4 prefix longer than 32");
            }
            IpNet::V4(
                Ipv4Net::new(v4, prefix)
                    .map_err(|_| anyhow::anyhow!("invalid source range '{raw}'"))?,
            )
        }
        IpAddr::V6(v6) => {
            if prefix > 128 {
                bail!("source range '{raw}' has an IPv6 prefix longer than 128");
            }
            if let IpAddr::V4(mapped) = normalize_ip(IpAddr::V6(v6)) {
                if prefix < 96 {
                    bail!("source range '{raw}' maps to IPv4 but its prefix is shorter than 96");
                }
                IpNet::V4(
                    Ipv4Net::new(mapped, prefix - 96)
                        .map_err(|_| anyhow::anyhow!("invalid source range '{raw}'"))?,
                )
            } else {
                IpNet::V6(
                    Ipv6Net::new(v6, prefix)
                        .map_err(|_| anyhow::anyhow!("invalid source range '{raw}'"))?,
                )
            }
        }
    };
    // `ipnet` keeps operator-supplied host bits in its address, so truncate to
    // the network before it is used as a duplicate/conflict key. Matching is
    // unaffected either way (`contains` masks), but the key must be canonical.
    Ok(match range {
        IpNet::V4(net) => IpNet::V4(net.trunc()),
        IpNet::V6(net) => IpNet::V6(net.trunc()),
    })
}

/// Which maintained parser owns an operator-supplied list. Not
/// interchangeable: hosts files carry bare/address-prefixed domains, ABP files
/// carry domain-anchored network rules.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ListFormatSpec {
    Hosts,
    Abp,
}

/// One bounded local list source. The path is read once at bootstrap/reload;
/// the validated bytes are then persisted in the bundle. `source_url` is
/// attribution metadata only — it is never dereferenced by this worker.
/// `enabled = false` (or removal from `sources`) explicitly drops the list.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FilterSourceSpec {
    pub id: String,
    pub format: ListFormatSpec,
    pub path: String,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// Exact host or suffix (host plus subdomains) in an operator-provided service.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ServiceDomainSpec {
    Exact { value: String },
    Suffix { value: String },
}

/// A typed service definition. It is a domain set, not an app identity, URL or
/// browser category. `source`/`evidence` are optional operator provenance
/// carried as metadata; no popular-service catalog is bundled or fetched.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceSpec {
    pub id: String,
    pub label: String,
    pub version: String,
    pub domains: Vec<ServiceDomainSpec>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub evidence: Option<String>,
}

/// Operator-provided catalog. Empty by default; only IDs in
/// `FilterConfig::selected_services` are compiled and can block.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceCatalogSpec {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub services: Vec<ServiceSpec>,
}

/// One operator-declared public HTTPS list. The URL is only fetched when the
/// worker opt-in enables the subscription runtime; it is never derived from a
/// local path and never guessed.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SubscriptionSourceSpec {
    pub id: String,
    pub url: String,
    pub format: ListFormatSpec,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub interval_secs: Option<u64>,
    #[serde(default)]
    pub max_stale_secs: Option<u64>,
    pub metadata: SourceMetadata,
}

/// Small subscription settings. Cached bytes stay under `cache_path`, never in
/// this config or in the 64 KiB config file.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SubscriptionSettings {
    pub cache_path: String,
    #[serde(default)]
    pub trusted_ca_pem: Option<String>,
    #[serde(default)]
    pub sources: Vec<SubscriptionSourceSpec>,
}

impl SubscriptionSettings {
    /// Validate the small settings with exactly the same bounds used when they
    /// are embedded in a DNS config. No socket is opened here.
    pub fn validate(&self) -> Result<()> {
        FilterConfig {
            subscriptions: Some(self.clone()),
            ..Default::default()
        }
        .validate("subscriptions")
    }
}

/// Explicit provenance of one compiled list, carried with durable material.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceOrigin {
    #[default]
    Local,
    Subscription,
    Inline,
}

/// Small, validated filter *settings*. No bytes and no fetcher live here.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FilterConfig {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub inline_rules: BTreeMap<String, String>,
    #[serde(default)]
    pub sources: Vec<FilterSourceSpec>,
    #[serde(default)]
    pub catalog: Option<ServiceCatalogSpec>,
    #[serde(default)]
    pub selected_services: Vec<String>,
    #[serde(default)]
    pub subscriptions: Option<SubscriptionSettings>,
}

impl FilterConfig {
    /// Canonical ids of sources that actually contribute. Disabled sources and
    /// removed sources are absent, so removal is explicit and unambiguous.
    pub fn enabled_source_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .sources
            .iter()
            .filter(|source| source.enabled)
            .map(|source| source.id.clone())
            .chain(
                self.subscriptions
                    .iter()
                    .flat_map(|settings| &settings.sources)
                    .filter(|source| source.enabled)
                    .map(|source| source.id.clone()),
            )
            .collect();
        ids.extend(self.inline_rules.keys().cloned());
        ids.sort();
        ids.dedup();
        ids
    }

    /// Maintained parser for one enabled source id.
    pub fn source_format(&self, id: &str) -> Option<ListFormatSpec> {
        if self.inline_rules.contains_key(id) {
            return Some(ListFormatSpec::Abp);
        }
        self.sources
            .iter()
            .find(|source| source.enabled && source.id == id)
            .map(|source| source.format)
            .or_else(|| {
                self.subscriptions
                    .iter()
                    .flat_map(|settings| &settings.sources)
                    .find(|source| source.enabled && source.id == id)
                    .map(|source| source.format)
            })
    }

    /// Explicit local-vs-subscription provenance for one source id.
    pub fn source_origin(&self, id: &str) -> Option<SourceOrigin> {
        if self.inline_rules.contains_key(id) {
            return Some(SourceOrigin::Inline);
        }
        if self
            .sources
            .iter()
            .any(|source| source.enabled && source.id == id)
        {
            return Some(SourceOrigin::Local);
        }
        self.subscriptions
            .iter()
            .flat_map(|settings| &settings.sources)
            .any(|source| source.enabled && source.id == id)
            .then_some(SourceOrigin::Subscription)
    }

    /// Canonical selected service ids (sorted, deduplicated).
    pub fn selected_service_ids(&self) -> Vec<String> {
        let mut ids = self.selected_services.clone();
        ids.sort();
        ids.dedup();
        ids
    }

    pub fn validate(&self, place: &str) -> Result<()> {
        if self.sources.len() > MAX_FILTER_SOURCES {
            bail!("{place} has more than {MAX_FILTER_SOURCES} sources");
        }
        let mut seen = BTreeSet::new();
        if self.inline_rules.len() > 32 {
            bail!("At most 32 inline rule sets are allowed");
        }
        for (id, rules) in &self.inline_rules {
            check_filter_field(id, "inline rule id", place)?;
            vantyr_network_dns_settings::validate_custom_rules(rules)?;
            seen.insert(id.clone());
        }
        for source in &self.sources {
            check_filter_field(&source.id, "filter source id", place)?;
            if !seen.insert(source.id.clone()) {
                bail!("{place} has a duplicate source id {}", source.id);
            }
            if source.path.is_empty()
                || source.path.len() > MAX_FILTER_PATH_LEN
                || source.path.chars().any(|c| c.is_control())
            {
                bail!(
                    "{place} source {} path is empty, unbounded or malformed",
                    source.id
                );
            }
            if let Some(url) = &source.source_url {
                check_filter_field(url, "filter source_url", place)?;
            }
        }
        if let Some(subscriptions) = &self.subscriptions {
            if subscriptions.cache_path.is_empty()
                || subscriptions.cache_path.len() > MAX_CACHE_PATH_LEN
                || subscriptions.cache_path.chars().any(char::is_control)
            {
                bail!("{place} subscription cache_path is empty, unbounded or malformed");
            }
            if subscriptions.sources.len() > MAX_SUBSCRIPTION_SOURCES {
                bail!("{place} has more than {MAX_SUBSCRIPTION_SOURCES} subscription sources");
            }
            for source in &subscriptions.sources {
                check_filter_field(&source.id, "subscription id", place)?;
                if !seen.insert(source.id.clone()) {
                    bail!(
                        "{place} source id {} is ambiguous across local and subscription sources",
                        source.id
                    );
                }
                if source.url.is_empty()
                    || source.url.len() > MAX_FILTER_PATH_LEN
                    || source.url.chars().any(char::is_control)
                {
                    bail!(
                        "{place} subscription {} url is unbounded or malformed",
                        source.id
                    );
                }
            }
            // Accepted library validation covers HTTPS-only URLs, no
            // userinfo/query/fragment, metadata and interval bounds. It never
            // opens a socket.
            let library_config = SubscriptionConfig {
                sources: subscriptions
                    .sources
                    .iter()
                    .map(|source| SubscriptionSource {
                        id: source.id.clone(),
                        url: source.url.clone(),
                        enabled: source.enabled,
                        interval_secs: source.interval_secs,
                        max_stale_secs: source.max_stale_secs,
                        metadata: source.metadata.clone(),
                    })
                    .collect(),
                limits: SubscriptionLimits::default(),
                query_policy: QueryPolicy::Reject,
            };
            library_config
                .validate()
                .map_err(|error| anyhow::anyhow!("{place}: {error}"))?;
        }
        if self.selected_services.len() > MAX_SELECTED_SERVICES {
            bail!("{place} selects more than {MAX_SELECTED_SERVICES} services");
        }
        let catalog = match &self.catalog {
            Some(catalog) => catalog,
            None if self.selected_services.is_empty() => return Ok(()),
            None => bail!("{place} selects services without a catalog"),
        };
        check_filter_field(&catalog.version, "catalog version", place)?;
        if catalog.services.len() > MAX_SELECTED_SERVICES {
            bail!("{place} catalog has more than {MAX_SELECTED_SERVICES} services");
        }
        let mut service_ids = BTreeSet::new();
        for service in &catalog.services {
            check_filter_field(&service.id, "service id", place)?;
            if !service_ids.insert(service.id.clone()) {
                bail!("{place} has a duplicate service id {}", service.id);
            }
            check_filter_field(&service.label, "service label", place)?;
            check_filter_field(&service.version, "service version", place)?;
            if let Some(value) = &service.source {
                check_filter_field(value, "service source", place)?;
            }
            if let Some(value) = &service.evidence {
                check_filter_field(value, "service evidence", place)?;
            }
            if service.domains.is_empty() || service.domains.len() > MAX_SERVICE_DOMAINS {
                bail!(
                    "{place} service {} has 0 or more than {MAX_SERVICE_DOMAINS} domains",
                    service.id
                );
            }
            for domain in &service.domains {
                let value = match domain {
                    ServiceDomainSpec::Exact { value } | ServiceDomainSpec::Suffix { value } => {
                        value
                    }
                };
                check_filter_field(value, "service domain", place)?;
                if value.contains('*') {
                    bail!("{place} service {} domain contains a wildcard", service.id);
                }
            }
        }
        for id in &self.selected_services {
            check_filter_field(id, "selected service id", place)?;
            if !service_ids.contains(id) {
                bail!("{place} selects unknown service {id}");
            }
        }
        Ok(())
    }
}

fn check_filter_field(value: &str, what: &str, place: &str) -> Result<()> {
    if value.is_empty() || value.len() > MAX_FILTER_FIELD_LEN || value.chars().any(char::is_control)
    {
        bail!("{place} {what} is empty, unbounded or malformed");
    }
    Ok(())
}

/// Bounded response-cache and answer-shaping settings. Absent in older
/// bundles/configs; the defaults reproduce the previously fixed behaviour.
/// This configures the maintained Hickory resolver cache only. It does NOT
/// configure a DNSSEC validator, EDNS Client Subnet, optimistic stale serving
/// or any local DNS response wire format.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CacheConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edns_client_subnet: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub dnssec: bool,
    /// Disable the response cache entirely. `max_entries = 0` has the same
    /// effect through the maintained resolver cache.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Cached RESPONSE count bound (not a byte bound). 0 disables the cache.
    #[serde(default = "default_cache_entries")]
    pub max_entries: u64,
    #[serde(default)]
    pub positive_min_ttl_secs: Option<u32>,
    #[serde(default)]
    pub positive_max_ttl_secs: Option<u32>,
    #[serde(default)]
    pub negative_min_ttl_secs: Option<u32>,
    #[serde(default)]
    pub negative_max_ttl_secs: Option<u32>,
    /// Operator-local opt-in to the system hosts file. OFF by default; the
    /// worker never writes a hosts file.
    #[serde(default)]
    pub use_hosts_file: bool,
    /// Strip AAAA data and SVCB/HTTPS IPv6 hints from every response section,
    /// including additional glue. Remove the hint's mandatory reference too.
    /// Bogus-IP checks run first; unrelated record data is preserved.
    #[serde(default)]
    pub disable_ipv6: bool,
    /// An answer containing an address in one of these ranges becomes
    /// NXDOMAIN. Each entry is a bare IPv4/IPv6 literal or an IPv4/IPv6 CIDR.
    /// Raw strings are preserved verbatim on serialisation; host bits are
    /// truncated only in the compiled matching view.
    #[serde(default)]
    pub bogus_nxdomain_ips: Vec<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            dnssec: false,
            edns_client_subnet: None,
            enabled: true,
            max_entries: DEFAULT_CACHE_ENTRIES,
            positive_min_ttl_secs: None,
            positive_max_ttl_secs: None,
            negative_min_ttl_secs: None,
            negative_max_ttl_secs: None,
            use_hosts_file: false,
            disable_ipv6: false,
            bogus_nxdomain_ips: Vec::new(),
        }
    }
}

/// Parse ONE operator bogus-answer rule into a compiled matching range.
///
/// A bare IPv4/IPv6 literal becomes the singleton `/32` or `/128` range. A CIDR
/// is parsed by the pinned `ipnet` parser, which requires end-of-input (so zone
/// ids, hostnames and trailing syntax are refused) and rejects prefixes beyond
/// 32/128. Host bits are truncated for canonical matching only; the raw operator
/// string is never rewritten in `Config`. Families stay distinct: unlike the
/// device-source `parsed_range`, this does NOT fold IPv4-mapped IPv6 into IPv4,
/// so a mapped IPv6 CIDR remains an IPv6 range.
fn parsed_bogus_range(raw: &str) -> Result<IpNet> {
    if let Ok(ip) = IpAddr::from_str(raw) {
        return Ok(IpNet::from(ip));
    }
    let range = IpNet::from_str(raw).map_err(|_| {
        anyhow::anyhow!("cache.bogus_nxdomain_ips contains an invalid IP literal or CIDR '{raw}'")
    })?;
    Ok(range.trunc())
}

impl CacheConfig {
    /// Effective resolver cache capacity; zero means no cache at all.
    pub fn cache_size(&self) -> u64 {
        if self.enabled {
            self.max_entries
        } else {
            0
        }
    }

    /// Exact-literal compatibility accessor. It deliberately keeps the old
    /// signature and returns only entries that are themselves IP literals; a
    /// CIDR entry is not expanded here. This is NOT the enforcement selector:
    /// the handler uses the compiled ranges from `bogus_ranges()`, never this
    /// accessor.
    pub fn bogus_ips(&self) -> Vec<IpAddr> {
        self.bogus_nxdomain_ips
            .iter()
            .filter_map(|raw| raw.parse::<IpAddr>().ok())
            .collect()
    }

    /// Fallible typed collector: the one compiled matching view for
    /// `bogus_nxdomain_ips`. `validate()` calls this same collector, so a
    /// candidate cannot pass validation and then fail (or silently drop a rule)
    /// when the snapshot is built. No entry is skipped on error; the whole
    /// candidate fails. Overlapping/duplicate entries stay bounded OR rules.
    pub(crate) fn bogus_ranges(&self) -> Result<Vec<IpNet>> {
        if self.bogus_nxdomain_ips.len() > MAX_BOGUS_NXDOMAIN_IPS {
            bail!("cache.bogus_nxdomain_ips exceeds {MAX_BOGUS_NXDOMAIN_IPS} entries");
        }
        let mut ranges = Vec::with_capacity(self.bogus_nxdomain_ips.len());
        for raw in &self.bogus_nxdomain_ips {
            if raw.len() > MAX_NAME_LEN {
                bail!("cache.bogus_nxdomain_ips contains an invalid IP literal or CIDR '{raw}'");
            }
            ranges.push(parsed_bogus_range(raw)?);
        }
        Ok(ranges)
    }

    pub fn validate(&self) -> Result<()> {
        if let Some(subnet) = &self.edns_client_subnet {
            subnet
                .parse::<IpNet>()
                .map_err(|_| anyhow::anyhow!("EDNS client subnet must be an IPv4 or IPv6 CIDR"))?;
        }
        if self.max_entries > MAX_CACHE_ENTRIES {
            bail!("cache.max_entries must be 0..={MAX_CACHE_ENTRIES} (response count, not bytes)");
        }
        for (name, min, max) in [
            (
                "positive TTL",
                self.positive_min_ttl_secs,
                self.positive_max_ttl_secs,
            ),
            (
                "negative TTL",
                self.negative_min_ttl_secs,
                self.negative_max_ttl_secs,
            ),
        ] {
            if min.is_some_and(|ttl| ttl == 0 || ttl > MAX_TTL_SECS)
                || max.is_some_and(|ttl| ttl == 0 || ttl > MAX_TTL_SECS)
            {
                bail!("cache {name} bounds must be 1..={MAX_TTL_SECS} seconds");
            }
            if let (Some(min), Some(max)) = (min, max) {
                if min > max {
                    bail!("cache {name} minimum exceeds its maximum");
                }
            }
        }
        // Bounds and parsing share the one fallible typed-range collector, so a
        // CIDR accepted here is compiled identically at snapshot construction.
        self.bogus_ranges()?;
        Ok(())
    }
}

/// Operator-selected upstream ordering. These three narrowly named values map
/// one-to-one onto the public `ServerOrderingStrategy` variants of the pinned
/// resolver. There is no "fastest" mode and no active health probe:
/// `query_statistics` is the maintained decayed-RTT ordering with failure
/// penalties, `user_provided_order` keeps the configured order, and
/// `round_robin` rotates that order. Unknown variants are rejected instead of
/// silently falling back to the default.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UpstreamStrategy {
    #[default]
    QueryStatistics,
    UserProvidedOrder,
    RoundRobin,
}

/// Bounded operator-local upstream ordering and per-query concurrency. It is
/// carried by the durable worker config only: there is no HTTP DTO, no frontend
/// control and no health/transport claim. A fully default block is omitted on
/// serialisation so older bundle bytes and controller derivation stay exact.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UpstreamSelectionConfig {
    #[serde(default)]
    pub strategy: UpstreamStrategy,
    #[serde(default = "default_upstream_concurrency")]
    pub concurrency: usize,
}

impl Default for UpstreamSelectionConfig {
    fn default() -> Self {
        Self {
            strategy: UpstreamStrategy::QueryStatistics,
            concurrency: DEFAULT_UPSTREAM_CONCURRENCY,
        }
    }
}

/// Serde hook: omit a fully default block so an old bundle round-trips exactly.
fn is_default_upstream_selection(value: &UpstreamSelectionConfig) -> bool {
    value == &UpstreamSelectionConfig::default()
}

impl UpstreamSelectionConfig {
    /// Re-check the one numeric bound. The cap mirrors `MAX_UPSTREAMS`;
    /// the maintained pool also limits the batch to its actual peer count.
    /// Called by `Config::validate` before a candidate is published, including
    /// for configs built programmatically rather than parsed from JSON.
    pub fn validate(&self) -> Result<()> {
        if !(1..=MAX_UPSTREAMS).contains(&self.concurrency) {
            bail!("upstream_selection.concurrency must be 1..={MAX_UPSTREAMS}");
        }
        Ok(())
    }
}

/// YouTube Restricted Mode selection for network-level SafeSearch rewrites.
///
/// Taken from "Control YouTube content available to users"
/// <https://support.google.com/a/answer/6214622>, verified 2026-11-27. This is
/// one current operator setting with three states; there is no schema version
/// or legacy reader. `Off` is the default, so a config that does not mention
/// YouTube keeps every YouTube query on the normal path.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum YouTubeSafeSearch {
    /// No YouTube rewrite. This is the default.
    #[default]
    Off,
    /// CNAME the five documented aliases to `restrictmoderate.youtube.com`.
    Moderate,
    /// CNAME the five documented aliases to `restrict.youtube.com`.
    Strict,
}

/// Operator policy for provider-backed SafeSearch DNS rewrites. The same shape
/// is used for the global default (`Config::safe_search`) and for an explicit
/// per-device override (`DeviceConfig::safe_search`); there is no schema
/// version and no legacy reader.
///
/// Nothing is rewritten unless `enabled` is true and the matching provider
/// switch is true. A device override replaces this policy wholesale, including
/// its `enabled` master switch, so it can enable one configured device while
/// the global default is off or explicitly disable another while the global
/// default is on. It never grants an identity or an allow privilege.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SafeSearchConfig {
    /// Master switch. The default (`false`) leaves every query on the normal
    /// catalog/upstream path.
    #[serde(default)]
    pub enabled: bool,
    /// Apply the documented Google Search mapping to
    /// `forcesafesearch.google.com`.
    #[serde(default)]
    pub google: bool,
    /// Apply the documented Bing mapping to `strict.bing.com`.
    #[serde(default)]
    pub bing: bool,
    /// Apply the documented YouTube Restricted Mode mapping to the five exact
    /// aliases. Requires the master switch and a non-`Off` mode; independent
    /// of the Google and Bing switches.
    #[serde(default)]
    pub youtube: YouTubeSafeSearch,
}

/// Operator-local source admission, fixed for the listener lifetime.
///
/// Both gates default off. QPS/burst is a maintained token bucket per derived
/// subnet; `any_guard` is an independent, explicit ANY-amplification refusal
/// that runs only after policy and synthetic rewrites/suppressions. A
/// whitelist CIDR bypasses admission only, never household policy. No identity
/// is inferred: the subnet key comes from the accepted socket IP alone and is
/// separate from the exact-IP/CIDR device mapping.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AdmissionConfig {
    /// Per-subnet QPS/burst admission. Default off: no query behaviour changes.
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_admission_qps")]
    pub queries_per_second: u32,
    #[serde(default = "default_admission_burst")]
    pub burst: u32,
    /// Prefix used only to group source IPs into admission buckets. It never
    /// feeds the policy/device source-IP mapping.
    #[serde(default = "default_admission_prefix_v4")]
    pub prefix_v4: u8,
    #[serde(default = "default_admission_prefix_v6")]
    pub prefix_v6: u8,
    /// Hard cap on retained subnet buckets. At the cap, new subnets fail closed.
    #[serde(default = "default_admission_max_keys")]
    pub max_keys: usize,
    /// Idle cell lifetime, automatically raised to at least one full quota
    /// refill plus a second before a bucket may be reclaimed.
    #[serde(default = "default_admission_idle_secs")]
    pub idle_secs: u64,
    /// Operator CIDRs exempt from admission (never from policy evaluation).
    #[serde(default)]
    pub whitelist: Vec<String>,
    /// Independent opt-in refusal of ANY queries that would reach the
    /// catalog/upstream after every local answer source has been tried.
    #[serde(default)]
    pub any_guard: bool,
}

fn default_admission_qps() -> u32 {
    50
}
fn default_admission_burst() -> u32 {
    100
}
fn default_admission_prefix_v4() -> u8 {
    24
}
fn default_admission_prefix_v6() -> u8 {
    64
}
fn default_admission_max_keys() -> usize {
    1024
}
fn default_admission_idle_secs() -> u64 {
    300
}

impl Default for AdmissionConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            queries_per_second: default_admission_qps(),
            burst: default_admission_burst(),
            prefix_v4: default_admission_prefix_v4(),
            prefix_v6: default_admission_prefix_v6(),
            max_keys: default_admission_max_keys(),
            idle_secs: default_admission_idle_secs(),
            whitelist: Vec::new(),
            any_guard: false,
        }
    }
}

/// Serde hook: a fully default block is omitted so old bundle bytes stay exact.
fn is_default_admission(value: &AdmissionConfig) -> bool {
    value == &AdmissionConfig::default()
}

impl AdmissionConfig {
    /// Re-check every bound. `whitelist` reuses the device-range parser so
    /// family folding, prefix checks and host-bit truncation cannot diverge.
    pub fn validate(&self) -> Result<()> {
        if !(1..=MAX_ADMISSION_QPS).contains(&self.queries_per_second) {
            bail!("admission queries_per_second must be 1..={MAX_ADMISSION_QPS}");
        }
        if !(1..=MAX_ADMISSION_BURST).contains(&self.burst) {
            bail!("admission burst must be 1..={MAX_ADMISSION_BURST}");
        }
        if !(1..=32).contains(&self.prefix_v4) {
            bail!("admission prefix_v4 must be 1..=32");
        }
        if !(1..=128).contains(&self.prefix_v6) {
            bail!("admission prefix_v6 must be 1..=128");
        }
        if !(1..=MAX_ADMISSION_KEYS).contains(&self.max_keys) {
            bail!("admission max_keys must be 1..={MAX_ADMISSION_KEYS}");
        }
        if !(1..=MAX_ADMISSION_IDLE_SECS).contains(&self.idle_secs) {
            bail!("admission idle_secs must be 1..={MAX_ADMISSION_IDLE_SECS}");
        }
        if self.whitelist.len() > MAX_SOURCE_RANGES {
            bail!("admission whitelist exceeds {MAX_SOURCE_RANGES} ranges");
        }
        let mut seen = BTreeSet::new();
        for raw in &self.whitelist {
            let range = parsed_range(raw)?;
            if !seen.insert(range.to_string()) {
                bail!("admission whitelist range {range} is duplicated");
            }
        }
        Ok(())
    }
}

/// Complete, validated worker configuration. Deserialized values are kept
/// private to the module's methods after validation so callers cannot bypass
/// validation by mutating a field.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub device_dns: BTreeMap<uuid::Uuid, crate::managed_devices::DeviceSettings>,
    #[serde(
        default,
        skip_serializing_if = "vantyr_network_dns_settings::ClientAccess::is_default"
    )]
    pub client_access: vantyr_network_dns_settings::ClientAccess,
    pub household_id: String,
    pub policy_revision: u64,
    /// Explicit publication time for a bootstrap/reload policy. When absent,
    /// the worker's clock at bootstrap/reload is used and the resulting value is
    /// persisted in the durable bundle. It is never refreshed on restart.
    #[serde(default)]
    pub policy_published_at: Option<DateTime<Utc>>,
    /// Optional complete shared policy carried as the sole source of household
    /// policy content. When `Some`, the legacy projection fields below must be
    /// empty and `policy_at` reproduces this value verbatim, including its
    /// original publication time, rule ids, schedules, reasons, person rules,
    /// exceptions and assignment map. `None` keeps the exact legacy projection
    /// behaviour and serialized bytes. Omitted and `null` both become `None`
    /// and the field is omitted again on serialisation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_policy: Option<Policy>,
    #[serde(default = "default_timezone")]
    pub timezone: String,
    /// Zero keeps operator-local configuration active until explicitly changed.
    /// Controller-authored published policies must retain a positive lifetime.
    #[serde(default = "default_stale_secs")]
    pub stale_after_secs: u64,
    /// Bounded event retention, carried verbatim from a controller policy when
    /// one is compiled in. Local configs may omit it for backward compatibility.
    #[serde(default)]
    pub event_retention_secs: Option<u64>,
    #[serde(default)]
    pub bind: BindConfig,
    /// Operator-local additional self endpoints that must never be used as a
    /// forward destination. Each entry is an explicit `IP:port` literal that the
    /// operator knows routes back to this worker (for example a Docker
    /// host-published address whose port is DNAT'd to the listener). These are
    /// checked by the same self-loop guard as the configured and actual bind,
    /// across every upstream, encrypted bootstrap, route, fallback and private
    /// reverse destination. Nothing is discovered or inferred: a wildcard or
    /// host address is only excluded when the operator lists it here. Omitted in
    /// older bundles and omitted again on serialisation so they round-trip.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_self_endpoints: Vec<String>,
    /// Optional, explicit DoT server listener. Omitted or `enabled = false`
    /// means no encrypted listener is created; nothing enables it implicitly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dot_listener: Option<DotListenerConfig>,
    /// Optional, explicit DoH (HTTP/2) server listener. Omitted or
    /// `enabled = false` means no HTTPS listener is created; nothing enables it
    /// implicitly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doh_listener: Option<DohListenerConfig>,
    /// HTTP/3 uses the same public hostname and protected certificate shape; its path is fixed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub h3_listener: Option<DohListenerConfig>,
    /// Optional, explicit DoQ server listener. Omitted or `enabled = false`
    /// means no QUIC listener is created; nothing enables it implicitly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doq_listener: Option<DoqListenerConfig>,
    /// Optional, explicit fixed block-page HTTP listener. Omitted or
    /// `enabled = false` means no page socket is bound. It is operator-local
    /// transport config, never derived from deny mode or sinkhole addresses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sinkhole_page_listener: Option<SinkholePageListenerConfig>,
    #[serde(default)]
    pub deny: DenyConfig,
    #[serde(default)]
    pub upstreams: Vec<String>,
    /// Verified encrypted upstreams, beside (never mixed with) the literal
    /// UDP/TCP `upstreams`.
    #[serde(default)]
    pub encrypted_upstreams: Vec<EncryptedUpstreamSpec>,
    /// Optional per-suffix upstream routes. Absent in older bundles; the empty
    /// value is omitted again on serialisation so an old config round-trips
    /// byte-for-byte. Each route owns an isolated pool; `Default {}` is the
    /// only return-to-root form and requires a configured root pool.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upstream_routes: Vec<RouteSpec>,
    /// Optional explicit fallback for the root plaintext upstream pool. Absent
    /// in older bundles and omitted again on serialisation. It is used only
    /// when the root primary is unreachable; it is never an implicit route to
    /// another group and never a retry on a DNS error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_fallback: Option<RouteTarget>,
    /// Privacy-correct handling of the IANA locally-served reverse zones. An
    /// omitted block is the guarded default; it is omitted again on
    /// serialisation so an old bundle round-trips byte-for-byte. A reload may
    /// change this routing setting, unlike the bind/transport identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_reverse: Option<PrivateReverseConfig>,
    #[serde(default)]
    pub local_zones: BTreeMap<String, Vec<RecordSpec>>,
    /// Exact-owner answer overrides. Unlike `local_zones`, an override does
    /// not make the worker authoritative for an origin: only the configured
    /// owner and query type are answered locally, while every other name keeps
    /// the normal catalog path. An override is applied only after the
    /// household decision has allowed the question.
    #[serde(default)]
    pub rewrites: Vec<RecordSpec>,
    /// Global default SafeSearch policy. Source-only operator setting; no
    /// HTTP, frontend or per-client delivery exists for it in this contract.
    /// Devices without an explicit override and unrecognized sources inherit
    /// this value; the restrictive unknown-device profile is unchanged.
    #[serde(default)]
    pub safe_search: SafeSearchConfig,
    /// Non-overridable deny-only safety rules. Empty for local-only configs.
    #[serde(default)]
    pub baseline: Vec<RuleSpec>,
    #[serde(default = "default_profiles")]
    pub profiles: BTreeMap<String, Vec<RuleSpec>>,
    #[serde(default = "default_device_profile")]
    pub default_device_profile: String,
    #[serde(default)]
    pub devices: Vec<DeviceConfig>,
    /// Optional controller-managed device-to-profile assignments. The matching
    /// optional field on the shared `Policy` is carried here losslessly. Omitted
    /// bytes deserialize to `None` and the field is omitted again on
    /// serialization, so an older bundle round-trips unchanged; a strict older
    /// reader rejects a config that carries `Some`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_profile_assignments: Option<DeviceProfileAssignments>,
    /// Verified-person rules keyed by UUID string. Bounded and omitted when
    /// empty. DNS never has a verified person, but the rules are carried for
    /// the one shared evaluator and for exact `policy_at` equality.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub person_rules: BTreeMap<String, Vec<RuleSpec>>,
    /// Authorized temporary exceptions. Bounded and omitted when empty; every
    /// field is validated locally even though DNS cannot establish approver
    /// authority from its own inventory.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exceptions: Vec<ExceptionSpec>,
    /// Bounded filter settings. Absent in older configs; an empty value keeps
    /// the worker exactly as it was before list filtering existed.
    #[serde(default)]
    pub filter: FilterConfig,
    /// Bounded response-cache/answer-shaping settings. Absent in older
    /// bundles; defaults preserve the previous fixed-cache behaviour.
    #[serde(default)]
    pub cache: CacheConfig,
    /// Bounded operator-local upstream ordering/concurrency. Absent in older
    /// bundles; a fully default block is omitted again so old bytes, digests
    /// and controller derivation material stay exact. A controller pull must
    /// preserve this operator-local value just like `cache` and `admission`.
    #[serde(default, skip_serializing_if = "is_default_upstream_selection")]
    pub upstream_selection: UpstreamSelectionConfig,
    /// Operator-local source admission. A fully default block is omitted so
    /// older bundles round-trip byte-for-byte; changing it requires a restart.
    #[serde(default, skip_serializing_if = "is_default_admission")]
    pub admission: AdmissionConfig,
}

impl Config {
    /// Read, size-bound, parse and validate a configuration file. Validation
    /// completes before the caller is allowed to bind any socket.
    pub fn load(path: &Path) -> Result<Self> {
        Self::parse(&read_config_bounded(path)?)
    }

    /// Parse and validate an in-memory JSON document (used by the binary and
    /// by tests through exactly the same path). The outer reader permits the
    /// wider bound only when the document actually carries `published_policy`;
    /// legacy documents keep their exact 64 KiB raw limit.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > MAX_CONFIG_RAW_BYTES {
            bail!(
                "configuration is {} bytes; exceeds limit of {MAX_CONFIG_RAW_BYTES}",
                bytes.len()
            );
        }
        let config: Self = match serde_json::from_slice(bytes) {
            Ok(config) => config,
            Err(error) if bytes.len() > MAX_CONFIG_BYTES => {
                bail!("configuration exceeds the legacy limit or has invalid carried content: {error}");
            }
            Err(error) => return Err(error.into()),
        };
        if config.published_policy.is_none() && bytes.len() > MAX_CONFIG_BYTES {
            bail!(
                "configuration is {} bytes; exceeds limit of {MAX_CONFIG_BYTES}",
                bytes.len()
            );
        }
        config.validate()?;
        Ok(config)
    }

    /// Re-check every bound. Safe to call again after programmatic mutation.
    pub fn validate(&self) -> Result<()> {
        if self.device_dns.len() > 32 {
            bail!("At most 32 device DNS overrides are allowed");
        }
        let mut bindings: BTreeMap<String, uuid::Uuid> = BTreeMap::new();
        for device in &self.devices {
            let id = uuid::Uuid::parse_str(&device.id)?;
            if self
                .device_dns
                .get(&id)
                .is_some_and(|settings| settings.client_addresses.is_some())
            {
                continue;
            }

            for address in &device.source_ips {
                bindings.insert(
                    ipnet::IpNet::from(parsed_ip(address, "source IP")?).to_string(),
                    id,
                );
            }
            for address in &device.source_ranges {
                bindings.insert(parsed_client_binding(address)?.to_string(), id);
            }
        }
        for (id, settings) in &self.device_dns {
            if id.is_nil() {
                bail!("Device DNS keys must be non-nil UUIDs");
            }
            settings.validate()?;
            if settings.client_addresses.is_none() && self.configured_device_index(id).is_none() {
                bail!("Device DNS settings need explicit addresses or an existing device mapping");
            }
            for address in settings.client_addresses.iter().flatten() {
                let range = parsed_client_binding(address)?.to_string();
                if bindings.get(&range).is_some_and(|owner| owner != id) {
                    bail!("Client address {range} is already mapped to another device");
                }
                bindings.insert(range, *id);
            }
        }

        self.client_access.validate()?;
        let household = HouseholdId::from_str(&self.household_id)
            .map_err(|_| anyhow::anyhow!("household_id is not a UUID"))?;
        let _ = household;
        if self.policy_revision == 0 {
            bail!("policy_revision must be greater than zero");
        }
        if self
            .policy_published_at
            .is_some_and(|published| published > Utc::now() + chrono::Duration::seconds(60))
        {
            bail!("policy_published_at exceeds the permitted 60-second clock skew");
        }
        // A carried policy is the sole policy source. Its shape, metadata,
        // references and canonical budget are checked once here, for both file
        // parse and programmatic validation, without recursing into validate.
        if let Some(policy) = &self.published_policy {
            self.validate_carried_policy(policy)?;
        }
        // Canonical budgets are independent of the raw reader (which permits a
        // wider envelope only for Some). The local body is measured with the
        // carried policy removed, so full rule projections are never double
        // counted against the 64 KiB local limit.
        if self.published_policy.is_some() {
            let mut local_canonical = serde_json::to_value(self)
                .map_err(|error| anyhow::anyhow!("cannot canonicalise local config: {error}"))?;
            if let Some(object) = local_canonical.as_object_mut() {
                object.remove("published_policy");
            }
            let local_bytes = serde_json::to_vec(&local_canonical)
                .map_err(|error| anyhow::anyhow!("cannot canonicalise local config: {error}"))?;
            if local_bytes.len() > MAX_CONFIG_BYTES {
                bail!("canonical local config exceeds {MAX_CONFIG_BYTES} bytes");
            }
            if serde_json::to_vec(self)?.len() > MAX_CONFIG_RAW_BYTES {
                bail!("canonical carried config exceeds {MAX_CONFIG_RAW_BYTES} bytes");
            }
        }
        if self.timezone.is_empty() || self.timezone.len() > MAX_TIMEZONE_LEN {
            bail!("timezone must be 1..={MAX_TIMEZONE_LEN} characters");
        }
        if self.stale_after_secs > MAX_STALE_SECS
            || (self.stale_after_secs == 0 && self.published_policy.is_some())
        {
            bail!("stale_after_secs must be 1..={MAX_STALE_SECS} for published policies, or 0 for local configuration");
        }
        self.filter.validate("filter")?;
        self.cache.validate()?;
        self.upstream_selection.validate()?;
        self.admission.validate()?;

        // Parse fallibly before any accessor that assumes validation.
        parsed_ip(&self.bind.address, "bind address")?;
        // Operator-local explicit self endpoints are checked by the one shared
        // guard below, before any socket is bound and again after binding.
        let self_loop_denylist = validate_self_loop_denylist(&self.additional_self_endpoints)?;
        // Classify the canonical address: `::ffff:127.0.0.1` is a loopback
        // bind just like `127.0.0.1`, while native `::1` stays IPv6.
        let bind_ip = normalize_ip(self.bind.address());
        // Port zero asks the OS for an ephemeral (unprivileged) port, which
        // is how the in-process tests bind. An explicitly chosen privileged
        // port is never accepted.
        if self.bind.port != 0 && self.bind.port < 1024 {
            bail!("bind port must be 1024 or higher; privileged ports are not used");
        }
        if !bind_ip.is_loopback() {
            if !self.bind.allow_non_loopback {
                bail!("non-loopback bind requires bind.allow_non_loopback = true");
            }
            if bind_ip.is_unspecified() && !self.bind.allow_wildcard {
                bail!("an unspecified bind address is never allowed without bind.allow_wildcard = true and bind.allow_non_loopback = true");
            }
            if is_public_address(bind_ip) {
                bail!("a public bind address is never allowed");
            }
        }
        self.validate_dot_listener(&self_loop_denylist)?;
        self.validate_doh_listener(&self_loop_denylist)?;
        self.validate_h3_listener(&self_loop_denylist)?;
        self.validate_doq_listener(&self_loop_denylist)?;
        self.validate_sinkhole_page_listener(&self_loop_denylist)?;

        if self.upstreams.len() + self.encrypted_upstreams.len() > MAX_UPSTREAMS {
            bail!("at most {MAX_UPSTREAMS} upstreams are allowed");
        }
        if !self.upstreams.is_empty() && !self.encrypted_upstreams.is_empty() {
            bail!("mixing plaintext and encrypted upstreams is not allowed");
        }
        validate_encrypted_upstreams(
            &self.encrypted_upstreams,
            "encrypted upstream",
            &self.bind,
            &self_loop_denylist,
        )?;
        validate_plaintext_upstreams(&self.upstreams, "upstream", &self.bind, &self_loop_denylist)?;

        // Private reverse groups reuse those exact upstream rules, including
        // the configured-bind self-loop guard. They are checked even when the
        // guard is disabled so an invalid latent block cannot be published on
        // reload.
        if let Some(private_reverse) = &self.private_reverse {
            private_reverse.validate(&self.bind, &self_loop_denylist)?;
        }

        // Root fallback is allowed only for a plaintext root primary. An
        // encrypted root (or no root at all) is rejected: the returned final
        // NetError cannot prove the provenance of an earlier peer failure, so
        // an encrypted primary must never be followed by any fallback.
        if let Some(fallback) = self.upstream_fallback.as_ref() {
            if self.upstreams.is_empty() {
                bail!("root fallback requires a plaintext root upstream pool");
            }
            validate_fallback_group(fallback, "root fallback", &self.bind, &self_loop_denylist)?;
        }

        // Per-suffix routes. Each is an isolated group; the explicit `Default`
        // marker is the only way back to the root pool and is never an error
        // fallback. Suffixes are keyed by folded name, with no id or registry.
        if self.upstream_routes.len() > MAX_UPSTREAM_ROUTES {
            bail!("at most {MAX_UPSTREAM_ROUTES} upstream routes are allowed");
        }
        let root_pool = !self.upstreams.is_empty() || !self.encrypted_upstreams.is_empty();
        let mut seen_route_suffixes = BTreeSet::new();
        for route in &self.upstream_routes {
            let suffix = &route.suffix;
            if suffix.len() > MAX_NAME_LEN
                || !suffix.ends_with('.')
                || suffix == "."
                || suffix.contains('*')
                || !suffix.is_ascii()
                || suffix
                    .trim_end_matches('.')
                    .split('.')
                    .any(|label| label.is_empty() || label.len() > MAX_LABEL_LEN)
                || hickory_server::proto::rr::Name::from_str(suffix).is_err()
            {
                bail!("upstream route suffix '{suffix}' must be a wildcard-free, non-root FQDN");
            }
            let folded = suffix.to_ascii_lowercase();
            if !seen_route_suffixes.insert(folded.clone()) {
                bail!("duplicate upstream route suffix '{suffix}'");
            }
            // A route at or below an authoritative local zone would let a
            // name in that zone egress. An ancestor of a local zone is fine:
            // the maintained Catalog still selects the more-specific zone.
            for origin in self.local_zones.keys() {
                let zone = origin.to_ascii_lowercase();
                if folded == zone || folded.ends_with(&format!(".{zone}")) {
                    bail!("upstream route suffix '{suffix}' is inside authoritative local zone {origin}");
                }
            }
            // An ordinary route at or below a locally-served reverse origin
            // would let a guarded name egress through a public pool. An
            // omitted block is guarded, so a legacy bundle carrying such a
            // route stays rejected until recovery is explicit. Only an
            // explicit `enabled: false` is the deliberate privacy opt-out
            // that restores ordinary routes here. An ancestor such as
            // `arpa.` is never at or below a guarded origin and stays
            // accepted because the more-specific guard wins selection.
            let guard_active = self
                .private_reverse
                .as_ref()
                .is_none_or(|block| block.enabled);
            if guard_active {
                let route_name = hickory_server::proto::rr::Name::from_str(suffix)
                    .map_err(|_| anyhow::anyhow!("invalid upstream route suffix '{suffix}'"))?;
                if crate::private_reverse::contains_guarded_name(&route_name) {
                    // Fixed, actionable text: no suffix, credential or URL is
                    // interpolated into the diagnostic.
                    bail!("upstream route conflicts with locally served reverse zones; use private_reverse targets or explicitly disable the guard; persisted bundles require stopped-writer recovery");
                }
            }
            if route.target.upstream_count() > MAX_UPSTREAMS {
                bail!("upstream route '{suffix}' has more than {MAX_UPSTREAMS} upstreams");
            }
            match &route.target {
                RouteTarget::Default {} => {
                    if !root_pool {
                        bail!("upstream route '{suffix}' uses default mode without a configured root upstream pool");
                    }
                }
                RouteTarget::Plain { upstreams } => {
                    if upstreams.is_empty() {
                        bail!("upstream route '{suffix}' has an empty plaintext group");
                    }
                    let what = format!("upstream route '{suffix}' upstream");
                    validate_plaintext_upstreams(
                        upstreams,
                        &what,
                        &self.bind,
                        &self_loop_denylist,
                    )?;
                }
                RouteTarget::Encrypted { upstreams } => {
                    if upstreams.is_empty() {
                        bail!("upstream route '{suffix}' has an empty encrypted group");
                    }
                    let what = format!("encrypted upstream in route '{suffix}'");
                    validate_encrypted_upstreams(
                        upstreams,
                        &what,
                        &self.bind,
                        &self_loop_denylist,
                    )?;
                }
            }
            if let Some(fallback) = route.fallback.as_ref() {
                // Default shares the root handler and an encrypted primary is
                // not supported: neither can be followed by a fallback.
                if !route.target.is_plain() {
                    bail!("upstream route '{suffix}' fallback requires a plaintext primary group");
                }
                let what = format!("upstream route '{suffix}' fallback");
                validate_fallback_group(fallback, &what, &self.bind, &self_loop_denylist)?;
            }
        }

        if self.local_zones.len() > MAX_ZONES {
            bail!("at most {MAX_ZONES} local zones are allowed");
        }
        for (origin, records) in &self.local_zones {
            if origin.len() > MAX_NAME_LEN || !origin.ends_with('.') {
                bail!("zone origin '{origin}' must be a fully qualified name within {MAX_NAME_LEN} characters");
            }
            hickory_server::proto::rr::Name::from_str(origin)
                .map_err(|_| anyhow::anyhow!("invalid zone origin '{origin}'"))?;
            if records.len() > MAX_RECORDS_PER_ZONE {
                bail!("zone {origin} exceeds {MAX_RECORDS_PER_ZONE} records");
            }
            for record in records {
                if record.name().len() > MAX_NAME_LEN {
                    bail!("record name exceeds {MAX_NAME_LEN} characters");
                }
                if !(1..=MAX_TTL_SECS).contains(&record.ttl()) {
                    bail!("record TTL must be 1..={MAX_TTL_SECS}");
                }
                let lower = origin.to_ascii_lowercase();
                let lower_name = record.name().to_ascii_lowercase();
                if lower_name != lower && !lower_name.ends_with(&format!(".{lower}")) {
                    bail!("record {} is outside zone {origin}", record.name());
                }
                hickory_server::proto::rr::Name::from_str(record.name())
                    .map_err(|_| anyhow::anyhow!("invalid record name '{}'", record.name()))?;
                match record {
                    RecordSpec::A { addr, .. } => {
                        Ipv4Addr::from_str(addr)
                            .map_err(|_| anyhow::anyhow!("invalid A address '{addr}'"))?;
                    }
                    RecordSpec::Aaaa { addr, .. } => {
                        Ipv6Addr::from_str(addr)
                            .map_err(|_| anyhow::anyhow!("invalid AAAA address '{addr}'"))?;
                    }
                    RecordSpec::Cname { target, .. } => {
                        if target.len() > MAX_NAME_LEN {
                            bail!("CNAME target exceeds {MAX_NAME_LEN} characters");
                        }
                        hickory_server::proto::rr::Name::from_str(target)
                            .map_err(|_| anyhow::anyhow!("invalid CNAME target '{target}'"))?;
                    }
                }
            }
        }

        validate_rewrite_records(&self.rewrites)?;

        if let Some(retention) = self.event_retention_secs {
            let max = vantyr_network_policy::store::MAX_NETWORK_EVENT_RETENTION_SECS;
            if !(1..=max).contains(&retention) {
                bail!("event_retention_secs must be 1..={max}");
            }
        }

        // Legacy rule projections are the policy source only when no shared
        // policy is carried. With Some, they must be empty and the carried
        // policy was already structurally validated above.
        let mut seen_ids = BTreeSet::new();
        if self.published_policy.is_none() {
            if self.baseline.len() > MAX_RULES_PER_PROFILE {
                bail!("safety baseline exceeds {MAX_RULES_PER_PROFILE} rules");
            }
            for rule in &self.baseline {
                validate_rule_spec(rule, true, &mut seen_ids, "baseline")?;
            }

            if self.profiles.is_empty() || self.profiles.len() > MAX_PROFILES {
                bail!("profiles must contain 1..={MAX_PROFILES} entries");
            }
            for (profile, rules) in &self.profiles {
                validate_profile_name(profile, "profiles")?;
                if rules.len() > MAX_RULES_PER_PROFILE {
                    bail!("profile {profile} exceeds {MAX_RULES_PER_PROFILE} rules");
                }
                for rule in rules {
                    validate_rule_spec(rule, false, &mut seen_ids, profile)?;
                }
            }
        }
        // Profile names stay syntactically bounded even under managed
        // assignments. Only the old membership requirement is bypassed there:
        // the assignment map, not the local template, selects the profile.
        // With a carried policy, membership is checked against the profiles in
        // that policy, never against the local projection templates.
        validate_profile_name(&self.default_device_profile, "default_device_profile")?;
        let profile_defined = |name: &str| -> bool {
            match &self.published_policy {
                Some(policy) => policy.device_profiles.contains_key(name),
                None => self.profiles.contains_key(name),
            }
        };
        let assignments_active = match &self.published_policy {
            Some(policy) => policy.device_profile_assignments.is_some(),
            None => self.device_profile_assignments.is_some(),
        };
        if !assignments_active && !profile_defined(&self.default_device_profile) {
            bail!(
                "default_device_profile '{}' is not defined",
                self.default_device_profile
            );
        }

        if self.devices.len() > MAX_DEVICES {
            bail!("at most {MAX_DEVICES} devices are allowed");
        }
        let mut device_ids = BTreeSet::new();
        let mut claimed_ips = BTreeSet::new();
        // Canonical range string -> owning device id. Equal-prefix overlaps are
        // necessarily the same canonical network, so rejecting a second owner
        // removes any ambiguous assignment before a query can select it.
        let mut claimed_ranges: BTreeMap<String, String> = BTreeMap::new();
        let mut total_ranges = 0usize;
        for device in &self.devices {
            let id = DeviceId::from_str(&device.id)
                .map_err(|_| anyhow::anyhow!("device id '{}' is not a UUID", device.id))?;
            if !device_ids.insert(id) {
                bail!("duplicate device id {}", device.id);
            }
            if device.source_ips.len() > MAX_SOURCE_IPS_PER_DEVICE {
                bail!(
                    "device {} exceeds {MAX_SOURCE_IPS_PER_DEVICE} source IPs",
                    device.id
                );
            }
            if device.source_ranges.len() > MAX_SOURCE_RANGES_PER_DEVICE {
                bail!(
                    "device {} exceeds {MAX_SOURCE_RANGES_PER_DEVICE} source ranges",
                    device.id
                );
            }
            total_ranges += device.source_ranges.len();
            for raw in &device.source_ranges {
                let range = parsed_range(raw)?;
                if let Some(owner) = claimed_ranges.get(&range.to_string()) {
                    if owner != &device.id {
                        bail!("source range {range} is assigned to more than one device");
                    }
                } else {
                    claimed_ranges.insert(range.to_string(), device.id.clone());
                }
            }
            if let Some(label) = &device.label {
                if label.len() > MAX_LABEL_LEN {
                    bail!("device label exceeds {MAX_LABEL_LEN} characters");
                }
            }
            validate_profile_name(&device.default_profile, "device profile")?;
            if !assignments_active && !profile_defined(&device.default_profile) {
                bail!(
                    "device {} uses undefined profile '{}'",
                    device.id,
                    device.default_profile
                );
            }
            for raw in &device.source_ips {
                let ip = parsed_ip(raw, "source IP")?;
                if !claimed_ips.insert(ip) {
                    bail!("source IP {ip} is assigned to more than one device");
                }
            }
        }
        if total_ranges > MAX_SOURCE_RANGES {
            bail!("at most {MAX_SOURCE_RANGES} source ranges are allowed");
        }

        // Person keys are UUIDs, carried for the shared evaluator only. DNS
        // has no verified person, so no key is inferred from a device or IP.
        // These legacy fields are the projection source only for None; a
        // carried policy's person rules and exceptions were validated with the
        // same helpers in validate_carried_policy.
        if self.published_policy.is_none() {
            if self.person_rules.len() > MAX_PERSON_RULES {
                bail!("at most {MAX_PERSON_RULES} person rule sets are allowed");
            }
            let mut seen_person_ids = BTreeSet::new();
            for (person, rules) in &self.person_rules {
                let id = PersonId::from_str(person)
                    .map_err(|_| anyhow::anyhow!("person rule key is not a UUID"))?;
                if id.is_nil() {
                    bail!("person rule key must not be the nil UUID");
                }
                if !seen_person_ids.insert(id) {
                    bail!("person rule UUIDs must be unique regardless of spelling");
                }
                if rules.len() > MAX_RULES_PER_PERSON {
                    bail!("person {person} exceeds {MAX_RULES_PER_PERSON} rules");
                }
                for rule in rules {
                    validate_rule_spec(rule, false, &mut seen_ids, person)?;
                }
            }

            if self.exceptions.len() > MAX_EXCEPTIONS {
                bail!("at most {MAX_EXCEPTIONS} exceptions are allowed");
            }
            let mut seen_exception_ids = BTreeSet::new();
            for (index, exception) in self.exceptions.iter().enumerate() {
                validate_exception_spec(exception, index, &mut seen_ids, &mut seen_exception_ids)?;
            }

            // Managed references are always checked, including when some rule
            // in the candidate would allow the name. There is no hardcoded
            // profile name and no local adult-profile fallthrough.
            if self.device_profile_assignments.is_some() {
                validate_managed_assignments(self)?;
            }
        }

        if let DenyConfig::Sinkhole { ipv4, ipv6, ttl } = &self.deny {
            if ipv4.is_none() && ipv6.is_none() {
                bail!("sinkhole denial needs at least one of ipv4/ipv6");
            }
            if let Some(ip) = ipv4 {
                ip.parse::<Ipv4Addr>()
                    .map_err(|_| anyhow::anyhow!("invalid sinkhole IPv4 '{ip}'"))?;
            }
            if let Some(ip) = ipv6 {
                ip.parse::<Ipv6Addr>()
                    .map_err(|_| anyhow::anyhow!("invalid sinkhole IPv6 '{ip}'"))?;
            }
            if !(1..=MAX_TTL_SECS).contains(ttl) {
                bail!("sinkhole TTL must be 1..={MAX_TTL_SECS}");
            }
        }

        // Wildcard listeners also reject a concrete local self-forward at the
        // listening port. Kept last so every pre-existing diagnostic, including
        // the locator/certificate priority fix, keeps its order.
        self.validate_wildcard_self_loops()?;
        Ok(())
    }

    /// Validate a complete shared policy carried verbatim in `published_policy`.
    ///
    /// The legacy projection fields must be empty so there is exactly one
    /// policy source. The existing DNS shape and collection/field bounds are
    /// re-checked here with the
    /// thin `RuleSpec`/`ExceptionSpec` conversions; nothing is persisted from
    /// those conversions. `check_policy_shape` supplies the shared revision,
    /// retention and managed-assignment reference checks. No recursive
    /// `Config::validate` call happens here.
    fn validate_carried_policy(&self, policy: &Policy) -> Result<()> {
        if !self.baseline.is_empty()
            || !self.profiles.is_empty()
            || !self.person_rules.is_empty()
            || !self.exceptions.is_empty()
            || self.device_profile_assignments.is_some()
        {
            bail!("published_policy conflicts with legacy policy projection fields");
        }
        let household = HouseholdId::from_str(&self.household_id)
            .map_err(|_| anyhow::anyhow!("household_id is not a UUID"))?;
        if household != policy.household_id {
            bail!("published_policy household_id disagrees with config");
        }
        if self.policy_revision != policy.revision {
            bail!("published_policy revision disagrees with config");
        }
        if self.timezone != policy.timezone
            || self.stale_after_secs != policy.stale_after_secs
            || self
                .event_retention_secs
                .is_some_and(|value| value != policy.event_retention_secs)
        {
            bail!("published_policy conflicts with legacy policy settings");
        }
        if policy.timezone.is_empty()
            || policy.timezone.len() > MAX_TIMEZONE_LEN
            || !vantyr_network_policy::eval::is_valid_timezone(&policy.timezone)
            || !(1..=MAX_STALE_SECS).contains(&policy.stale_after_secs)
        {
            bail!("published_policy time settings are invalid");
        }
        if let Some(published) = self.policy_published_at {
            if published != policy.published_at {
                bail!("published_policy publication time disagrees with config");
            }
        }
        if policy.published_at > Utc::now() + chrono::Duration::seconds(60) {
            bail!("published_policy publication time exceeds the permitted clock skew");
        }
        check_policy_shape(policy).map_err(|error| anyhow::anyhow!("published_policy: {error}"))?;
        if policy.default_effect != Effect::Deny {
            bail!("published_policy must keep deny-by-default");
        }

        let spec = |rule: &Rule| -> Result<RuleSpec> {
            crate::compile::rule_spec(rule).map_err(|error| anyhow::anyhow!("{error}"))
        };
        let mut seen_ids = BTreeSet::new();
        if policy.baseline.len() > MAX_RULES_PER_PROFILE {
            bail!("published baseline exceeds {MAX_RULES_PER_PROFILE} rules");
        }
        for rule in &policy.baseline {
            validate_rule_spec(&spec(rule)?, true, &mut seen_ids, "published baseline")?;
        }
        if policy.device_profiles.len() > MAX_PROFILES {
            bail!("published profiles exceed {MAX_PROFILES} entries");
        }
        for (profile, rules) in &policy.device_profiles {
            validate_profile_name(profile, "published profiles")?;
            if rules.len() > MAX_RULES_PER_PROFILE {
                bail!("published profile {profile} exceeds {MAX_RULES_PER_PROFILE} rules");
            }
            for rule in rules {
                validate_rule_spec(&spec(rule)?, false, &mut seen_ids, profile)?;
            }
        }
        if policy.person_rules.len() > MAX_PERSON_RULES {
            bail!("published policy has more than {MAX_PERSON_RULES} person rule sets");
        }
        let mut seen_person_ids = BTreeSet::new();
        for (person, rules) in &policy.person_rules {
            if person.is_nil() || !seen_person_ids.insert(*person) {
                bail!("published person rule key is nil or duplicated");
            }
            if rules.len() > MAX_RULES_PER_PERSON {
                bail!("published person exceeds {MAX_RULES_PER_PERSON} rules");
            }
            for rule in rules {
                validate_rule_spec(&spec(rule)?, false, &mut seen_ids, &person.to_string())?;
            }
        }
        if policy.exceptions.len() > MAX_EXCEPTIONS {
            bail!("published policy has more than {MAX_EXCEPTIONS} exceptions");
        }
        let mut seen_exception_ids = BTreeSet::new();
        for (index, exception) in policy.exceptions.iter().enumerate() {
            let converted = crate::compile::exception_spec(exception)
                .map_err(|error| anyhow::anyhow!("{error}"))?;
            validate_exception_spec(&converted, index, &mut seen_ids, &mut seen_exception_ids)?;
        }
        // Validate every carried schedule, even on currently unused profiles,
        // people or exceptions. Invalid deny schedules can otherwise vanish
        // while a lower-precedence rule still allows the request.
        for rule in policy
            .baseline
            .iter()
            .chain(policy.device_profiles.values().flatten())
            .chain(policy.person_rules.values().flatten())
            .chain(
                policy
                    .exceptions
                    .iter()
                    .flat_map(|exception| &exception.rules),
            )
        {
            if rule.schedule.as_ref().is_some_and(|schedule| {
                !vantyr_network_policy::eval::is_valid_timezone(&schedule.timezone)
            }) {
                bail!("published policy schedule timezone is not an IANA timezone");
            }
        }
        let canonical = serde_json::to_vec(policy)
            .map_err(|error| anyhow::anyhow!("cannot canonicalise published_policy: {error}"))?;
        if canonical.len() > MAX_CONFIG_BYTES {
            bail!(
                "canonical published_policy exceeds {MAX_CONFIG_BYTES} bytes ({} bytes)",
                canonical.len()
            );
        }
        Ok(())
    }

    /// Validate the optional DoT listener block without reading a file or
    /// opening a socket. Public bind, privileged port, path bounds,
    /// distinct-port and self-loop checks all run before any listener exists.
    fn validate_dot_listener(&self, denied: &[SocketAddr]) -> Result<()> {
        let Some(dot) = &self.dot_listener else {
            return Ok(());
        };
        for (value, label) in [
            (&dot.cert_path, "DoT cert_path"),
            (&dot.key_path, "DoT key_path"),
        ] {
            if value.is_empty()
                || value.len() > MAX_TLS_PATH_LEN
                || value.chars().any(char::is_control)
            {
                bail!("{label} is empty, unbounded or malformed");
            }
        }
        // A present but disabled block stays inert: no certificate is read and
        // no socket is bound. Enabling is an explicit operator decision.
        if !dot.enabled {
            return Ok(());
        }
        let ip = parsed_ip(&dot.bind.address, "DoT listener address")?;
        let canonical = normalize_ip(ip);
        if dot.bind.port != 0 && dot.bind.port < 1024 {
            bail!("DoT listener port must be 1024 or higher; privileged ports are not used");
        }
        if !canonical.is_loopback() {
            if !dot.bind.allow_non_loopback {
                bail!("non-loopback DoT listener requires dot_listener.bind.allow_non_loopback = true");
            }
            if canonical.is_unspecified() && !dot.bind.allow_wildcard {
                bail!("an unspecified DoT listener address is never allowed without bind.allow_wildcard = true and bind.allow_non_loopback = true");
            }
            if is_public_address(canonical) {
                bail!("a public DoT listener address is never allowed");
            }
        }
        let dot_addr = SocketAddr::new(canonical, dot.bind.port);
        let plain_addr = SocketAddr::new(normalize_ip(self.bind.address()), self.bind.port);
        if dot.bind.port != 0 && dot_addr == plain_addr {
            bail!("DoT listener must use a different port from the plaintext listener");
        }
        // Upstreams may not point back at the encrypted listener either. A
        // zero port defers this to the post-bind guard in `server::serve`.
        if dot.bind.port != 0 {
            for raw in &self.upstreams {
                let addr = SocketAddr::from_str(raw)
                    .map_err(|_| anyhow::anyhow!("upstream '{raw}' must be an IP:port literal"))?;
                if forwards_to_self_or_denied(&addr, &dot_addr, denied) {
                    bail!("upstream {addr} points back at the DoT listener");
                }
            }
            for spec in &self.encrypted_upstreams {
                let bootstrap = IpAddr::from_str(spec.bootstrap())
                    .map_err(|_| anyhow::anyhow!("encrypted bootstrap is not an IP literal"))?;
                let candidate = SocketAddr::new(normalize_ip(bootstrap), spec.port());
                if forwards_to_self_or_denied(&candidate, &dot_addr, denied) {
                    bail!(
                        "{} encrypted upstream points back at the DoT listener",
                        spec.scheme()
                    );
                }
            }
        }
        Ok(())
    }

    /// Validate the optional DoH (HTTP/2) listener block without reading a file
    /// or opening a socket. Bounded hostname/path/certificate paths, public
    /// bind, privileged port, distinct-port and self-loop checks all run before
    /// any listener exists. Port zero is allowed for loopback test binds; the
    /// ACTUAL bound address is checked for cross-listener collisions in
    /// `server::serve` after every socket is bound.
    fn validate_doh_listener(&self, denied: &[SocketAddr]) -> Result<()> {
        let Some(doh) = &self.doh_listener else {
            return Ok(());
        };
        for (value, label) in [
            (&doh.cert_path, "DoH cert_path"),
            (&doh.key_path, "DoH key_path"),
        ] {
            if value.is_empty()
                || value.len() > MAX_TLS_PATH_LEN
                || value.chars().any(char::is_control)
            {
                bail!("{label} is empty, unbounded or malformed");
            }
        }
        // One bounded hostname, not a URL: the server uses it both as the
        // certificate verification identity/SNI and as the expected HTTP
        // authority. No wildcard, scheme, userinfo, port or per-client form.
        let hostname = &doh.hostname;
        if hostname.is_empty()
            || hostname.len() > MAX_DOH_HOSTNAME_LEN
            || hostname
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
            || hostname.contains("://")
            || hostname.contains('/')
            || hostname.contains('@')
            || hostname.contains('?')
            || hostname.contains('#')
            || hostname.contains(':')
        {
            bail!("DoH hostname is empty, unbounded or malformed");
        }
        for label in hostname.split('.') {
            if label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            {
                bail!("DoH hostname has an invalid DNS label");
            }
        }
        let path = &doh.path;
        if path.is_empty()
            || path.len() > MAX_DOH_PATH_LEN
            || !path.starts_with('/')
            || path.chars().any(|c| c.is_control() || c.is_whitespace())
            || path.contains('?')
            || path.contains('#')
            || path.contains('@')
        {
            bail!("DoH path is empty, unbounded or malformed");
        }
        // A present but disabled block stays inert: no certificate is read and
        // no socket is bound. Enabling is an explicit operator decision.
        if !doh.enabled {
            return Ok(());
        }
        let ip = parsed_ip(&doh.bind.address, "DoH listener address")?;
        let canonical = normalize_ip(ip);
        if doh.bind.port != 0 && doh.bind.port < 1024 {
            bail!("DoH listener port must be 1024 or higher; privileged ports are not used");
        }
        if !canonical.is_loopback() {
            if !doh.bind.allow_non_loopback {
                bail!("non-loopback DoH listener requires doh_listener.bind.allow_non_loopback = true");
            }
            if canonical.is_unspecified() && !doh.bind.allow_wildcard {
                bail!("an unspecified DoH listener address is never allowed without bind.allow_wildcard = true and bind.allow_non_loopback = true");
            }
            if is_public_address(canonical) {
                bail!("a public DoH listener address is never allowed");
            }
        }
        let doh_addr = SocketAddr::new(canonical, doh.bind.port);
        let plain_addr = SocketAddr::new(normalize_ip(self.bind.address()), self.bind.port);
        if doh.bind.port != 0 && doh_addr == plain_addr {
            bail!("DoH listener must use a different port from the plaintext listener");
        }
        // The two encrypted listeners may not claim the same configured port on
        // the same address. A zero port is checked against the ACTUAL bound
        // socket after binding, together with every other listener.
        if let (Some(dot), true) = (&self.dot_listener, doh.bind.port != 0) {
            if dot.enabled && doh.bind.port == dot.bind.port {
                let dot_ip = normalize_ip(parsed_ip(&dot.bind.address, "DoT listener address")?);
                if dot_ip == canonical {
                    bail!("DoH listener must use a different port from the DoT listener");
                }
            }
        }
        // Upstreams may not point back at the DoH listener either. A zero port
        // defers this to the post-bind guard in `server::serve`.
        if doh.bind.port != 0 {
            for raw in &self.upstreams {
                let addr = SocketAddr::from_str(raw)
                    .map_err(|_| anyhow::anyhow!("upstream '{raw}' must be an IP:port literal"))?;
                if forwards_to_self_or_denied(&addr, &doh_addr, denied) {
                    bail!("upstream {addr} points back at the DoH listener");
                }
            }
            for spec in &self.encrypted_upstreams {
                let bootstrap = IpAddr::from_str(spec.bootstrap())
                    .map_err(|_| anyhow::anyhow!("encrypted bootstrap is not an IP literal"))?;
                let candidate = SocketAddr::new(normalize_ip(bootstrap), spec.port());
                if forwards_to_self_or_denied(&candidate, &doh_addr, denied) {
                    bail!(
                        "{} encrypted upstream points back at the DoH listener",
                        spec.scheme()
                    );
                }
            }
        }
        Ok(())
    }

    /// HTTP/3 reuses the protected HTTPS configuration shape and checks.
    fn validate_h3_listener(&self, denied: &[SocketAddr]) -> Result<()> {
        let Some(spec) = self.h3_listener.as_ref().filter(|spec| spec.enabled) else {
            return Ok(());
        };
        if spec.path != "/dns-query" {
            bail!("HTTP/3 listener requires the maintained /dns-query path");
        }
        // Reuse the accepted hostname, custody, port and self-forward checks.
        // DoH runs on TCP, so it may share an address with this UDP listener.
        let mut selected = self.clone();
        selected.h3_listener = None;
        selected.doh_listener = Some(spec.clone());
        selected.validate_doh_listener(denied)
    }

    /// Validate the optional DoQ (UDP/QUIC) listener block without reading a
    /// file or opening a socket. Bounded certificate paths, public bind,
    /// privileged port, distinct-port and self-loop checks all run before any
    /// listener exists. A zero port is allowed for loopback test binds; the
    /// ACTUAL bound address is checked for cross-listener collisions in
    /// `server::serve` after every socket is bound.
    fn validate_doq_listener(&self, denied: &[SocketAddr]) -> Result<()> {
        let Some(doq) = &self.doq_listener else {
            return Ok(());
        };
        for (value, label) in [
            (&doq.cert_path, "DoQ cert_path"),
            (&doq.key_path, "DoQ key_path"),
        ] {
            if value.is_empty()
                || value.len() > MAX_TLS_PATH_LEN
                || value.chars().any(char::is_control)
            {
                bail!("{label} is empty, unbounded or malformed");
            }
        }
        // A present but disabled block stays inert: no certificate is read and
        // no socket is bound. Enabling is an explicit operator decision.
        if !doq.enabled {
            return Ok(());
        }
        let ip = parsed_ip(&doq.bind.address, "DoQ listener address")?;
        let canonical = normalize_ip(ip);
        if doq.bind.port != 0 && doq.bind.port < 1024 {
            bail!("DoQ listener port must be 1024 or higher; privileged ports are not used");
        }
        if !canonical.is_loopback() {
            if !doq.bind.allow_non_loopback {
                bail!("non-loopback DoQ listener requires doq_listener.bind.allow_non_loopback = true");
            }
            if canonical.is_unspecified() && !doq.bind.allow_wildcard {
                bail!("an unspecified DoQ listener address is never allowed without bind.allow_wildcard = true and bind.allow_non_loopback = true");
            }
            if is_public_address(canonical) {
                bail!("a public DoQ listener address is never allowed");
            }
        }
        let doq_addr = SocketAddr::new(canonical, doq.bind.port);
        let plain_addr = SocketAddr::new(normalize_ip(self.bind.address()), self.bind.port);
        if doq.bind.port != 0 && doq_addr == plain_addr {
            bail!("DoQ listener must use a different port from the plaintext listener");
        }
        // All configured encrypted listeners must claim distinct ports on the
        // same address. A zero port is checked against the ACTUAL bound socket
        // after binding, together with every other listener.
        if doq.bind.port != 0 {
            if let Some(dot) = &self.dot_listener {
                if dot.enabled && dot.bind.port == doq.bind.port {
                    let dot_ip =
                        normalize_ip(parsed_ip(&dot.bind.address, "DoT listener address")?);
                    if dot_ip == canonical {
                        bail!("DoQ listener must use a different port from the DoT listener");
                    }
                }
            }
            if let Some(doh) = &self.doh_listener {
                if doh.enabled && doh.bind.port == doq.bind.port {
                    let doh_ip =
                        normalize_ip(parsed_ip(&doh.bind.address, "DoH listener address")?);
                    if doh_ip == canonical {
                        bail!("DoQ listener must use a different port from the DoH listener");
                    }
                }
            }
        }
        // Upstreams may not point back at the DoQ listener either. A zero port
        // defers this to the post-bind guard in `server::serve`.
        if doq.bind.port != 0 {
            for raw in &self.upstreams {
                let addr = SocketAddr::from_str(raw)
                    .map_err(|_| anyhow::anyhow!("upstream '{raw}' must be an IP:port literal"))?;
                if forwards_to_self_or_denied(&addr, &doq_addr, denied) {
                    bail!("upstream {addr} points back at the DoQ listener");
                }
            }
            for spec in &self.encrypted_upstreams {
                let bootstrap = IpAddr::from_str(spec.bootstrap())
                    .map_err(|_| anyhow::anyhow!("encrypted bootstrap is not an IP literal"))?;
                let candidate = SocketAddr::new(normalize_ip(bootstrap), spec.port());
                if forwards_to_self_or_denied(&candidate, &doq_addr, denied) {
                    bail!(
                        "{} encrypted upstream points back at the DoQ listener",
                        spec.scheme()
                    );
                }
            }
        }
        Ok(())
    }

    /// Validate the optional fixed block-page listener without reading a file
    /// or opening a socket. It is entirely separate from deny mode: no sinkhole
    /// address is published or rewritten here, and enabling it never forces a
    /// switch to sinkhole answering. A privileged port is accepted only when
    /// explicitly opted in AND exactly port 80; port zero is the bounded test
    /// seam. The ACTUAL bound address is checked for cross-listener collisions
    /// and upstream self-loops after every socket is bound in `server::serve`.
    fn validate_sinkhole_page_listener(&self, denied: &[SocketAddr]) -> Result<()> {
        let Some(page) = &self.sinkhole_page_listener else {
            return Ok(());
        };
        // A present but disabled block is inert: no socket is bound, so no
        // address or port rule needs to be enforced on it.
        if !page.enabled {
            return Ok(());
        }
        let ip = parsed_ip(&page.bind.address, "block page listener address")?;
        let canonical = normalize_ip(ip);
        if canonical.is_unspecified() && !page.bind.allow_wildcard {
            bail!("an unspecified block page listener address is never allowed without bind.allow_wildcard = true and bind.allow_non_loopback = true");
        }
        if canonical.is_multicast() {
            bail!("a multicast block page listener address is never allowed");
        }
        if matches!(canonical, IpAddr::V4(v4) if v4.is_broadcast()) {
            bail!("a broadcast block page listener address is never allowed");
        }
        if page.bind.port != 0
            && page.bind.port < 1024
            && (!page.allow_privileged_port || page.bind.port != 80)
        {
            bail!(
                "block page privileged port requires sinkhole_page_listener.allow_privileged_port = true and exactly port 80"
            );
        }
        if !canonical.is_loopback() {
            if !page.bind.allow_non_loopback {
                bail!(
                    "non-loopback block page listener requires sinkhole_page_listener.bind.allow_non_loopback = true"
                );
            }
            if is_public_address(canonical) {
                bail!("a public block page listener address is never allowed");
            }
        }
        let page_addr = SocketAddr::new(canonical, page.bind.port);
        let plain_addr = SocketAddr::new(normalize_ip(self.bind.address()), self.bind.port);
        if page.bind.port != 0 && page_addr == plain_addr {
            bail!("block page listener must use a different port from the plaintext listener");
        }
        // Known configured ports are checked here; an OS-assigned port zero is
        // checked against the ACTUAL bound sockets after binding.
        if page.bind.port != 0 {
            if let Some(dot) = self
                .dot_listener
                .as_ref()
                .filter(|v| v.enabled && v.bind.port == page.bind.port)
            {
                let dot_ip = normalize_ip(parsed_ip(&dot.bind.address, "DoT listener address")?);
                if dot_ip == canonical {
                    bail!("block page listener must use a different port from the DoT listener");
                }
            }
            if let Some(doh) = self
                .doh_listener
                .as_ref()
                .filter(|v| v.enabled && v.bind.port == page.bind.port)
            {
                let doh_ip = normalize_ip(parsed_ip(&doh.bind.address, "DoH listener address")?);
                if doh_ip == canonical {
                    bail!("block page listener must use a different port from the DoH listener");
                }
            }
            if let Some(doq) = self
                .doq_listener
                .as_ref()
                .filter(|v| v.enabled && v.bind.port == page.bind.port)
            {
                let doq_ip = normalize_ip(parsed_ip(&doq.bind.address, "DoQ listener address")?);
                if doq_ip == canonical {
                    bail!("block page listener must use a different port from the DoQ listener");
                }
            }
            for raw in &self.upstreams {
                let addr = SocketAddr::from_str(raw)
                    .map_err(|_| anyhow::anyhow!("upstream '{raw}' must be an IP:port literal"))?;
                if forwards_to_self_or_denied(&addr, &page_addr, denied) {
                    bail!("upstream {addr} points back at the block page listener");
                }
            }
            for spec in &self.encrypted_upstreams {
                let bootstrap = IpAddr::from_str(spec.bootstrap())
                    .map_err(|_| anyhow::anyhow!("encrypted bootstrap is not an IP literal"))?;
                let candidate = SocketAddr::new(normalize_ip(bootstrap), spec.port());
                if forwards_to_self_or_denied(&candidate, &page_addr, denied) {
                    bail!(
                        "{} encrypted upstream points back at the block page listener",
                        spec.scheme()
                    );
                }
            }
        }
        Ok(())
    }

    /// Build the accepted policy value consumed by the one shared evaluator.
    /// DNS has no verified session, so person rules and person-scoped
    /// exceptions can never be selected here, but every carried field is
    /// reproduced exactly for bundle equality and for the inspecting worker.
    pub fn policy(&self, now: DateTime<Utc>) -> Policy {
        self.policy_at(now)
    }

    /// Build the policy with an explicit publication time. Durable bundles call
    /// this with the persisted original timestamp so a restart cannot make an
    /// old policy look freshly published. A carried shared policy is the sole
    /// policy source: it is returned verbatim, including its own original
    /// publication time, so no caller-supplied time can refresh it or rewrite
    /// any carried field.
    pub fn policy_at(&self, published_at: DateTime<Utc>) -> Policy {
        if let Some(policy) = &self.published_policy {
            return policy.clone();
        }
        let baseline = self
            .baseline
            .iter()
            .enumerate()
            .map(|(index, rule)| build_rule(rule, "baseline", index))
            .collect();
        let mut device_profiles = BTreeMap::new();
        for (profile, rules) in &self.profiles {
            let built = rules
                .iter()
                .enumerate()
                .map(|(index, rule)| build_rule(rule, profile, index))
                .collect();
            device_profiles.insert(profile.clone(), built);
        }
        let person_rules = self
            .person_rules
            .iter()
            .map(|(person, rules)| {
                let built = rules
                    .iter()
                    .enumerate()
                    .map(|(index, rule)| build_rule(rule, person, index))
                    .collect();
                (
                    PersonId::from_str(person).expect("person key validated"),
                    built,
                )
            })
            .collect();
        let exceptions = self
            .exceptions
            .iter()
            .map(|exception| exception.to_shared().expect("exception validated"))
            .collect();
        Policy {
            household_id: HouseholdId::from_str(&self.household_id)
                .expect("household_id validated"),
            revision: self.policy_revision,
            baseline,
            device_profiles,
            person_rules,
            exceptions,
            device_profile_assignments: self.device_profile_assignments.clone(),
            // Defaults fail closed; only explicit device/profile allow rules
            // can open a name up.
            default_effect: Effect::Deny,
            timezone: self.timezone.clone(),
            stale_after_secs: self.stale_after_secs,
            event_retention_secs: self.event_retention_secs.unwrap_or(EVENT_RETENTION_SECS),
            published_at,
        }
    }

    /// Build the device value for one validated device entry. Both the exact
    /// and the range path use the same construction, so `shared`, kind and
    /// profile behave identically however the source was matched.
    fn device_value(&self, configured: &DeviceConfig) -> Device {
        Device {
            id: DeviceId::from_str(&configured.id).expect("device id validated"),
            household_id: HouseholdId::from_str(&self.household_id)
                .expect("household id validated"),
            label: configured
                .label
                .clone()
                .unwrap_or_else(|| configured.id.clone()),
            kind: configured.kind.clone(),
            shared: configured.shared,
            default_profile: configured.default_profile.clone(),
            capabilities: [Capability::DomainFiltering].into_iter().collect(),
        }
    }

    /// Resolve an existing configured device UUID without inferring source or
    /// person identity. Config validation rejects duplicate UUIDs, including
    /// differently formatted spellings of the same UUID.
    pub(crate) fn configured_device_index(&self, id: &uuid::Uuid) -> Option<usize> {
        self.devices
            .iter()
            .position(|device| uuid::Uuid::parse_str(&device.id).ok() == Some(*id))
    }

    /// The single source-selection rule shared by the device value and the
    /// effective SafeSearch policy. Exact IPs are checked first; otherwise the
    /// most specific matching CIDR wins. `None` means an unrecognized source.
    /// Both callers consume the same `&DeviceConfig`, so exact priority,
    /// equal-prefix conflict handling and IPv4-mapped canonicalization can
    /// never diverge between the two derived values.
    fn matched_device(&self, source: IpAddr) -> Option<&DeviceConfig> {
        let source = normalize_ip(source);
        // Exact mapping is authoritative even when a narrower range would
        // select another device.
        for configured in &self.devices {
            let id = uuid::Uuid::parse_str(&configured.id).expect("device id validated");
            if self
                .device_dns
                .get(&id)
                .is_some_and(|settings| settings.client_addresses.is_some())
            {
                continue;
            }

            for raw in &configured.source_ips {
                if parsed_ip(raw, "source IP").ok() == Some(source) {
                    return Some(configured);
                }
            }
        }
        // Longest-prefix CIDR match. Validation rejects equal-prefix ranges
        // owned by different devices, so a tie can only repeat the same device.
        let mut best: Option<(&DeviceConfig, u8)> = None;
        for configured in &self.devices {
            let id = uuid::Uuid::parse_str(&configured.id).expect("device id validated");
            if self
                .device_dns
                .get(&id)
                .is_some_and(|settings| settings.client_addresses.is_some())
            {
                continue;
            }

            for raw in &configured.source_ranges {
                let Some(range) = parsed_range(raw).ok() else {
                    continue;
                };
                if !range.contains(&source) {
                    continue;
                }
                let prefix = range.prefix_len();
                if best.is_none_or(|(_, best_prefix)| prefix > best_prefix) {
                    best = Some((configured, prefix));
                }
            }
        }
        best.map(|(configured, _)| configured)
    }

    /// Resolve a source IP to a configured device. Exact IPs are checked
    /// first; otherwise the most specific matching CIDR wins. Unknown sources
    /// get an explicitly restrictive default device; no owner or current-user
    /// inference is performed anywhere in this path.
    fn original_device_for(&self, source: IpAddr) -> (Option<DeviceId>, Device) {
        match self.matched_device(source) {
            Some(configured) => {
                let device = self.device_value(configured);
                (Some(device.id), device)
            }
            None => (
                None,
                Device {
                    id: DeviceId::nil(),
                    household_id: HouseholdId::from_str(&self.household_id)
                        .expect("household id validated"),
                    label: "Unrecognized client".to_owned(),
                    kind: DeviceKind::Iot,
                    // An unrecognized source is not known to be a shared device;
                    // claiming `SharedDevice` would overstate what we observed.
                    shared: false,
                    default_profile: self.default_device_profile.clone(),
                    capabilities: [Capability::DomainFiltering].into_iter().collect(),
                },
            ),
        }
    }

    pub fn device_for(&self, source: IpAddr) -> (Option<DeviceId>, Device) {
        let source = normalize_ip(source);
        let original = self.matched_device(source);
        let mut winner = original.map(|device| {
            (
                uuid::Uuid::parse_str(&device.id).expect("device id validated"),
                if device
                    .source_ips
                    .iter()
                    .any(|a| parsed_ip(a, "source IP").ok() == Some(source))
                {
                    if source.is_ipv4() {
                        32
                    } else {
                        128
                    }
                } else {
                    device
                        .source_ranges
                        .iter()
                        .filter_map(|r| parsed_range(r).ok())
                        .filter(|r| r.contains(&source))
                        .map(|r| r.prefix_len())
                        .max()
                        .unwrap_or(0)
                },
            )
        });
        for (id, settings) in &self.device_dns {
            for raw in settings.client_addresses.iter().flatten() {
                if let Ok(range) = parsed_client_binding(raw) {
                    if range.contains(&source)
                        && winner.is_none_or(|(_, prefix)| range.prefix_len() > prefix)
                    {
                        winner = Some((*id, range.prefix_len()));
                    }
                }
            }
        }
        match winner {
            Some((id, _)) => {
                let device = match self.configured_device_index(&id) {
                    Some(index) => self.device_value(&self.devices[index]),
                    None => Device {
                        id,
                        household_id: HouseholdId::from_str(&self.household_id)
                            .expect("household validated"),
                        label: "Configured DNS client".into(),
                        kind: DeviceKind::Iot,
                        shared: false,
                        default_profile: self.default_device_profile.clone(),
                        capabilities: [Capability::DomainFiltering].into_iter().collect(),
                    },
                };
                (Some(id), device)
            }
            None => self.original_device_for(source),
        }
    }
    pub(crate) fn dns_settings_for(
        &self,
        source: IpAddr,
    ) -> Option<&crate::managed_devices::DeviceSettings> {
        self.device_for(source)
            .0
            .and_then(|id| self.device_dns.get(&id))
    }

    /// Effective SafeSearch policy for one source. A configured device with an
    /// explicit override replaces the global policy wholesale; devices without
    /// an override and unrecognized sources inherit the global default. This
    /// value only selects a provider rewrite target: the household policy
    /// decision (baseline, question and canonical-target denies) is unchanged
    /// and remains authoritative.
    pub fn effective_safe_search(&self, source: IpAddr) -> &SafeSearchConfig {
        let id = self.device_for(source).0;
        id.and_then(|id| self.device_dns.get(&id))
            .and_then(|settings| settings.safe_search.as_ref())
            .or_else(|| {
                id.and_then(|id| self.configured_device_index(&id))
                    .and_then(|index| self.devices[index].safe_search.as_ref())
            })
            .unwrap_or(&self.safe_search)
    }

    pub fn upstreams(&self) -> Vec<SocketAddr> {
        self.upstreams
            .iter()
            .map(|raw| {
                let addr = SocketAddr::from_str(raw).expect("upstream validated");
                SocketAddr::new(normalize_ip(addr.ip()), addr.port())
            })
            .collect()
    }

    /// Canonicalised operator-local self endpoints. Validated in `validate`
    /// before any accessor is used, so the post-bind guard can reuse the exact
    /// same values as config-time validation.
    pub(crate) fn self_loop_denylist(&self) -> Vec<SocketAddr> {
        self.additional_self_endpoints
            .iter()
            .map(|raw| {
                let addr = SocketAddr::from_str(raw).expect("self endpoint validated");
                SocketAddr::new(normalize_ip(addr.ip()), addr.port())
            })
            .collect()
    }

    /// Every forward destination this config can use, canonicalised and paired
    /// with a short diagnostic label. Pure: no interface discovery, no I/O and
    /// no inference. Every literal here was validated before this is called.
    pub(crate) fn forward_destinations(&self) -> Result<Vec<(String, SocketAddr)>> {
        let mut out = Vec::new();
        for raw in &self.upstreams {
            let addr = SocketAddr::from_str(raw)
                .map_err(|_| anyhow::anyhow!("upstream '{raw}' must be an IP:port literal"))?;
            out.push((
                "upstream".to_owned(),
                SocketAddr::new(normalize_ip(addr.ip()), addr.port()),
            ));
        }
        for spec in &self.encrypted_upstreams {
            let ip = IpAddr::from_str(spec.bootstrap())
                .map_err(|_| anyhow::anyhow!("encrypted bootstrap is not an IP literal"))?;
            out.push((
                format!("{} encrypted upstream", spec.scheme()),
                SocketAddr::new(normalize_ip(ip), spec.port()),
            ));
        }
        if let Some(fallback) = &self.upstream_fallback {
            push_route_destinations(&mut out, fallback, "root fallback")?;
        }
        for route in &self.upstream_routes {
            let label = format!("upstream route '{}'", route.suffix);
            push_route_destinations(&mut out, &route.target, &label)?;
            if let Some(fallback) = &route.fallback {
                push_route_destinations(&mut out, fallback, &format!("{label} fallback"))?;
            }
        }
        if let Some(private) = &self.private_reverse {
            if let Some(target) = crate::private_reverse_runtime::forwarding_target(&private.target)
            {
                push_route_destinations(&mut out, &target, "private reverse target")?;
            }
            for (origin, target) in &private.zones {
                if let Some(target) = crate::private_reverse_runtime::forwarding_target(target) {
                    push_route_destinations(
                        &mut out,
                        &target,
                        &format!("private reverse zone '{origin}'"),
                    )?;
                }
            }
        }
        Ok(out)
    }

    /// Canonical configured addresses of wildcard listeners that will actually
    /// be bound. Port zero is excluded (no concrete port until the OS assigns
    /// one; the post-bind guard covers it), as are disabled listeners.
    fn wildcard_listener_addrs(&self) -> Vec<SocketAddr> {
        let mut addrs = Vec::new();
        push_wildcard_addr(&mut addrs, &self.bind);
        for bind in [
            self.dot_listener
                .as_ref()
                .filter(|l| l.enabled)
                .map(|l| &l.bind),
            self.doh_listener
                .as_ref()
                .filter(|l| l.enabled)
                .map(|l| &l.bind),
            self.doq_listener
                .as_ref()
                .filter(|l| l.enabled)
                .map(|l| &l.bind),
            self.h3_listener
                .as_ref()
                .filter(|l| l.enabled)
                .map(|l| &l.bind),
            self.sinkhole_page_listener
                .as_ref()
                .filter(|l| l.enabled)
                .map(|l| &l.bind),
        ]
        .into_iter()
        .flatten()
        {
            push_wildcard_addr(&mut addrs, bind);
        }
        addrs.sort();
        addrs.dedup();
        addrs
    }

    /// Before-bind wildcard guard. An unspecified bind is otherwise compared
    /// only with its literal address, so a self-forward to a concrete local
    /// interface on the same port would slip through. Discover local addresses
    /// once and reject every destination that matches one at the wildcard
    /// port. Discovery failure is fatal; no literal-only fallback is allowed.
    fn validate_wildcard_self_loops(&self) -> Result<()> {
        let bounds = self.wildcard_listener_addrs();
        if bounds.is_empty() {
            return Ok(());
        }
        let locals = wildcard_local_addresses()?;
        let denied = self.self_loop_denylist();
        for (label, destination) in self.forward_destinations()? {
            for bound in &bounds {
                if forwards_to_self_or_denied(&destination, bound, &denied)
                    || forwards_to_wildcard_local(&destination, bound, &locals)
                {
                    bail!("{label} {destination} points back at the wildcard listener {bound}");
                }
            }
        }
        Ok(())
    }
}

/// Read only a DNS configuration envelope. Every caller must then use
/// `Config::parse` to select the typed None/Some raw limit and content budgets.
pub fn read_config_bounded(path: &Path) -> Result<Vec<u8>> {
    read_bounded_with_limit(path, MAX_CONFIG_RAW_BYTES)
}

/// Existing non-config bounded readers retain their 64 KiB allocation cap.
pub fn read_bounded(path: &Path) -> Result<Vec<u8>> {
    read_bounded_with_limit(path, MAX_CONFIG_BYTES)
}

fn read_bounded_with_limit(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let file = File::open(path)?;
    let mut bytes = Vec::new();
    let read = file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if read > limit {
        bail!("configuration exceeds {limit} bytes");
    }
    Ok(bytes)
}

/// Conservative public-address check that does not depend on unstable
/// standard-library IP helpers: private, loopback, link-local and unspecified
/// ranges are the only addresses a private lab container may bind.
fn is_public_address(ip: IpAddr) -> bool {
    match normalize_ip(ip) {
        IpAddr::V4(v4) => {
            let [a, b, _, _] = v4.octets();
            !(a == 127
                || a == 10
                || a == 0
                || (a == 172 && (16..=31).contains(&b))
                || (a == 192 && b == 168)
                || (a == 169 && b == 254)
                || (a == 100 && (64..=127).contains(&b)))
        }
        IpAddr::V6(v6) => {
            // No implicit `to_ipv4()` here: only explicitly mapped addresses
            // were canonicalised above. Deprecated compatible addresses are
            // treated as ordinary IPv6 and are not allowed as private binds.
            let first = v6.segments()[0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                || (first & 0xfe00) == 0xfc00 // unique local fc00::/7
                || (first & 0xffc0) == 0xfe80) // link-local fe80::/10
        }
    }
}

/// One comparison implementation shared by every self-loop check. Canonicalises
/// IPv4-mapped addresses: IPv4 loopback aliases share one namespace, while
/// native IPv6 addresses (including `::1`) are compared exactly and never
/// conflated with IPv4.
fn same_self_endpoint(candidate: &SocketAddr, self_endpoint: &SocketAddr) -> bool {
    if candidate.port() != self_endpoint.port() {
        return false;
    }
    match (
        normalize_ip(candidate.ip()),
        normalize_ip(self_endpoint.ip()),
    ) {
        (IpAddr::V4(up), IpAddr::V4(local)) => {
            up == local || (up.is_loopback() && local.is_loopback())
        }
        (IpAddr::V6(up), IpAddr::V6(local)) => up == local,
        _ => false,
    }
}

/// Self-loop guard against the configured or actual bind address.
pub fn forwards_to_self(upstream: &SocketAddr, bound: &SocketAddr) -> bool {
    same_self_endpoint(upstream, bound)
}

/// Shared guard used by every destination path at both validation and runtime:
/// a candidate is a self-loop when it matches the listener OR any operator-listed
/// additional self endpoint. The explicit list may use a different port (for
/// example a Docker host publish DNAT'd to the listener), so each endpoint is
/// matched whole rather than only by the listener's port. No address is ever
/// discovered or inferred here.
pub(crate) fn forwards_to_self_or_denied(
    upstream: &SocketAddr,
    bound: &SocketAddr,
    denied: &[SocketAddr],
) -> bool {
    same_self_endpoint(upstream, bound)
        || denied
            .iter()
            .any(|endpoint| same_self_endpoint(upstream, endpoint))
}

/// Discover the concrete local interface addresses used by the wildcard
/// listener guard. Callers MUST propagate a discovery error: the literal-only
/// configured-bind check is never accepted as a fallback for a wildcard bind.
/// Only maintained local-interface enumeration is used; no custom scanner,
/// probe, hostname lookup or query-path work is introduced.
pub(crate) fn wildcard_local_addresses() -> Result<Vec<IpAddr>> {
    let interfaces = if_addrs::get_if_addrs().map_err(|error| {
        anyhow::anyhow!(
            "cannot enumerate local interfaces for the wildcard self-forward guard: {error}"
        )
    })?;
    Ok(interfaces
        .into_iter()
        .map(|interface| normalize_ip(interface.ip()))
        .collect())
}

/// Wildcard-listener extension of the shared guard. Only an unspecified
/// `bound` opts in; a concrete bind keeps exactly its previous behaviour. Each
/// discovered local interface is treated as a self endpoint at the listener's
/// own (configured or OS-assigned) port. `same_self_endpoint` enforces family
/// equality and IPv4-mapped canonicalisation, so a remote address on the same
/// port never matches and no blanket equal-port rejection is introduced.
pub(crate) fn forwards_to_wildcard_local(
    upstream: &SocketAddr,
    bound: &SocketAddr,
    locals: &[IpAddr],
) -> bool {
    if !is_wildcard_bind(bound.ip()) {
        return false;
    }
    locals
        .iter()
        .any(|local| same_self_endpoint(upstream, &SocketAddr::new(*local, bound.port())))
}

/// Append one explicit forward group to the destination list. Reuses the same
/// parse shape as the existing validation helpers; no value is inferred.
fn push_route_destinations(
    out: &mut Vec<(String, SocketAddr)>,
    target: &RouteTarget,
    label: &str,
) -> Result<()> {
    match target {
        RouteTarget::Default {} => {}
        RouteTarget::Plain { upstreams } => {
            for raw in upstreams {
                let addr = SocketAddr::from_str(raw)
                    .map_err(|_| anyhow::anyhow!("{label} '{raw}' must be an IP:port literal"))?;
                out.push((
                    label.to_owned(),
                    SocketAddr::new(normalize_ip(addr.ip()), addr.port()),
                ));
            }
        }
        RouteTarget::Encrypted { upstreams } => {
            for spec in upstreams {
                let ip = IpAddr::from_str(spec.bootstrap())
                    .map_err(|_| anyhow::anyhow!("{label} bootstrap is not an IP literal"))?;
                out.push((
                    format!("{label} {} encrypted upstream", spec.scheme()),
                    SocketAddr::new(normalize_ip(ip), spec.port()),
                ));
            }
        }
    }
    Ok(())
}

/// Collect one configured wildcard bind address. Port zero is deferred to the
/// post-bind guard because no concrete port exists yet; disabled listeners
/// create no socket and are skipped by the caller.
fn push_wildcard_addr(addrs: &mut Vec<SocketAddr>, bind: &BindConfig) {
    if bind.port == 0 {
        return;
    }
    let ip = bind.address();
    if is_wildcard_bind(ip) {
        addrs.push(SocketAddr::new(normalize_ip(ip), bind.port));
    }
}

pub(crate) fn validate_rewrite_records(records: &[RecordSpec]) -> Result<()> {
    if records.len() > MAX_REWRITES {
        bail!("at most {MAX_REWRITES} exact rewrites are allowed");
    }
    // One owner is either canonical (CNAME) or carries address data, never
    // both. Duplicate values are rejected so the answer set is deterministic.
    let mut seen_rewrites = BTreeSet::new();
    let mut cname_owners = BTreeSet::new();
    let mut address_owners = BTreeSet::new();
    for record in records {
        validate_rewrite_record(record)?;
        let owner = record.name().to_ascii_lowercase();
        let (kind, value) = match record {
            RecordSpec::A { addr, .. } => ("a", addr.clone()),
            RecordSpec::Aaaa { addr, .. } => ("aaaa", addr.clone()),
            RecordSpec::Cname { target, .. } => ("cname", target.to_ascii_lowercase()),
        };
        if !seen_rewrites.insert((owner.clone(), kind, value)) {
            bail!("duplicate exact rewrite for {owner}");
        }
        if matches!(record, RecordSpec::Cname { .. }) {
            if address_owners.contains(&owner) {
                bail!("rewrite owner {owner} has both a canonical name and address data");
            }
            cname_owners.insert(owner);
        } else {
            if cname_owners.contains(&owner) {
                bail!("rewrite owner {owner} has both a canonical name and address data");
            }
            address_owners.insert(owner);
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"{
        "household_id": "11111111-2222-3333-4444-555555555555",
        "policy_revision": 4,
        "bind": { "address": "127.0.0.1", "port": 15353 },
        "upstreams": ["127.0.0.1:5353"],
        "local_zones": { "lab.example.": [
            { "type": "a", "name": "www.lab.example.", "ttl": 60, "addr": "192.0.2.10" }
        ]},
        "profiles": { "restricted": [
            { "effect": "deny", "match": { "type": "suffix", "value": "blocked.example" }, "reason": "blocked" }
        ]},
        "default_device_profile": "restricted",
        "devices": [{
            "id": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
            "default_profile": "restricted",
            "source_ips": ["127.0.0.2"]
        }]
    }"#;

    #[test]
    fn omitted_block_page_keeps_the_existing_serialized_bundle_shape() {
        let config = Config::parse(VALID.as_bytes()).unwrap();
        assert!(config.sinkhole_page_listener.is_none());
        let encoded = serde_json::to_vec(&config).unwrap();
        assert!(
            !String::from_utf8_lossy(&encoded).contains("sinkhole_page_listener"),
            "an omitted optional listener must not change old bundle bytes"
        );
    }

    #[test]
    fn omitted_admission_keeps_old_bundle_bytes_exact() {
        let config = Config::parse(VALID.as_bytes()).unwrap();
        assert_eq!(config.admission, AdmissionConfig::default());
        let encoded = serde_json::to_vec(&config).unwrap();
        assert!(
            !String::from_utf8_lossy(&encoded).contains("admission"),
            "a fully default admission block must not change old bundle bytes"
        );
        // A fresh parse of the old JSON produces the same bytes again.
        let reparsed = Config::parse(VALID.as_bytes()).unwrap();
        assert_eq!(serde_json::to_vec(&reparsed).unwrap(), encoded);

        let mut enabled = config.clone();
        enabled.admission.enabled = true;
        assert!(
            String::from_utf8_lossy(&serde_json::to_vec(&enabled).unwrap()).contains("admission")
        );
    }

    #[test]
    fn admission_bounds_and_whitelist_are_strict() {
        let mut value: serde_json::Value = serde_json::from_str(VALID).unwrap();
        value["admission"] = serde_json::json!({
            "enabled": true,
            "queries_per_second": 1,
            "burst": 2,
            "whitelist": ["127.0.0.9/32", "::ffff:127.0.0.8/120"]
        });
        assert!(Config::parse(serde_json::to_string(&value).unwrap().as_bytes()).is_ok());

        for bad in [
            serde_json::json!({"queries_per_second": 0}),
            serde_json::json!({"burst": 0}),
            serde_json::json!({"queries_per_second": (MAX_ADMISSION_QPS + 1)}),
            serde_json::json!({"burst": (MAX_ADMISSION_BURST + 1)}),
            serde_json::json!({"prefix_v4": 0}),
            serde_json::json!({"prefix_v4": 33}),
            serde_json::json!({"prefix_v6": 0}),
            serde_json::json!({"prefix_v6": 129}),
            serde_json::json!({"max_keys": 0}),
            serde_json::json!({"max_keys": (MAX_ADMISSION_KEYS + 1)}),
            serde_json::json!({"idle_secs": 0}),
            serde_json::json!({"idle_secs": (MAX_ADMISSION_IDLE_SECS + 1)}),
            serde_json::json!({"whitelist": ["not-an-ip/24"]}),
            serde_json::json!({"whitelist": ["127.0.0.1/24", "127.0.0.0/24"]}),
            serde_json::json!({"unknown": true}),
        ] {
            let mut candidate = value.clone();
            let object = candidate["admission"].as_object_mut().unwrap();
            for (key, entry) in bad.as_object().unwrap() {
                object.insert(key.clone(), entry.clone());
            }
            assert!(
                Config::parse(serde_json::to_string(&candidate).unwrap().as_bytes()).is_err(),
                "invalid admission accepted: {bad}"
            );
        }
    }

    #[test]
    fn http_path_rules_are_validated_and_mapped_without_rewriting() {
        let mut value: serde_json::Value = serde_json::from_str(VALID).unwrap();
        value["profiles"]["restricted"] = serde_json::json!([{
            "id": "http-1",
            "effect": "deny",
            "match": { "type": "http_path_exact", "host": "social.example", "path": "/feed/recent" },
            "reason": "http only"
        }]);
        let config = Config::parse(&serde_json::to_vec(&value).unwrap()).unwrap();
        let policy = config.policy_at(Utc::now());
        assert_eq!(
            policy.device_profiles["restricted"][0].matcher,
            RuleMatcher::HttpPathExact {
                host: "social.example".into(),
                path: "/feed/recent".into()
            }
        );

        for bad in [
            serde_json::json!({ "type": "http_path_exact", "host": "bad host", "path": "/feed" }),
            serde_json::json!({ "type": "http_path_prefix", "host": "social.example", "path": "/feed?x=1" }),
            serde_json::json!({ "type": "http_path_prefix", "host": "social.example", "path": "/feed%2Fx" }),
        ] {
            let mut value: serde_json::Value = serde_json::from_str(VALID).unwrap();
            value["profiles"]["restricted"] = serde_json::json!([{
                "id": "http-1", "effect": "deny", "match": bad, "reason": "http"
            }]);
            assert!(Config::parse(&serde_json::to_vec(&value).unwrap()).is_err());
        }
    }

    #[test]
    fn carried_person_and_exception_fields_fail_closed_on_structure() {
        let mut value: serde_json::Value = serde_json::from_str(VALID).unwrap();
        value["person_rules"] = serde_json::json!({
            "bbbbbbbb-cccc-dddd-eeee-ffffffffffff": [{
                "id": "person-1", "effect": "allow",
                "match": { "type": "suffix", "value": "example" }, "reason": "verified"
            }]
        });
        value["exceptions"] = serde_json::json!([{
            "id": "e1",
            "approver": "cccccccc-dddd-eeee-ffff-000000000000",
            "approved_at": "2026-01-01T00:00:00Z",
            "scope": { "type": "device_action", "device_id": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee", "action": "dns" },
            "rules": [],
            "expires_at": "2026-01-02T00:00:00Z"
        }]);
        let config = Config::parse(&serde_json::to_vec(&value).unwrap()).unwrap();
        let policy = config.policy_at(Utc::now());
        assert_eq!(policy.person_rules.len(), 1);
        assert_eq!(policy.exceptions.len(), 1);
        assert_eq!(policy.exceptions[0].rules.len(), 0);

        let mut duplicate_person = value.clone();
        duplicate_person["person_rules"]["BBBBBBBB-CCCC-DDDD-EEEE-FFFFFFFFFFFF"] =
            serde_json::json!([]);
        assert!(Config::parse(&serde_json::to_vec(&duplicate_person).unwrap()).is_err());
        let mut bad = value.clone();
        bad["exceptions"][0]["approver"] = serde_json::json!("not-a-uuid");
        assert!(Config::parse(&serde_json::to_vec(&bad).unwrap()).is_err());
        let mut bad = value.clone();
        bad["exceptions"][0]["scope"]["device_id"] =
            serde_json::json!("00000000-0000-0000-0000-000000000000");
        assert!(Config::parse(&serde_json::to_vec(&bad).unwrap()).is_err());
        let mut bad = value.clone();
        bad["exceptions"][0]["expires_at"] = serde_json::json!("2025-12-31T00:00:00Z");
        assert!(Config::parse(&serde_json::to_vec(&bad).unwrap()).is_err());
    }

    #[test]
    fn valid_config_parses_and_builds_a_fail_closed_policy() {
        let config = Config::parse(VALID.as_bytes()).unwrap();
        assert_eq!(config.policy_revision, 4);
        let policy = config.policy(Utc::now());
        assert_eq!(policy.revision, 4);
        assert_eq!(policy.default_effect, Effect::Deny);
        assert!(policy.person_rules.is_empty());
        assert!(policy.exceptions.is_empty());
        let (id, device) = config.device_for("127.0.0.2".parse().unwrap());
        assert_eq!(
            id.unwrap().to_string(),
            "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"
        );
        assert_eq!(device.default_profile, "restricted");
        let (unknown_id, unknown) = config.device_for("10.9.8.7".parse().unwrap());
        assert!(unknown_id.is_none());
        assert_eq!(unknown.default_profile, "restricted");
        assert!(
            !unknown.shared,
            "unrecognized sources are not claimed as shared"
        );
    }

    #[test]
    fn nonexpiring_local_choices_do_not_disable_controller_expiry() {
        let mut config = Config::parse(VALID.as_bytes()).unwrap();
        config.stale_after_secs = 0;
        config.validate().unwrap();
        let local_policy = config.policy(Utc::now());
        assert_eq!(local_policy.stale_after_secs, 0);
        assert!(
            crate::compile::compile(&config, &local_policy).is_err(),
            "a controller cannot publish a non-expiring policy"
        );
    }

    #[test]
    fn rejects_oversize_unknown_and_self_looping_config() {
        let over = format!("{{\"household_id\": \"{}\"}}", "x".repeat(MAX_CONFIG_BYTES));
        assert!(Config::parse(over.as_bytes()).is_err());
        assert!(Config::parse(
            br#"{"household_id":"11111111-2222-3333-4444-555555555555","policy_revision":1,"bogus":true}"#
        )
        .is_err());
        let invalid_bind =
            VALID.replace("\"address\": \"127.0.0.1\"", "\"address\": \"not-an-ip\"");
        assert!(Config::parse(invalid_bind.as_bytes()).is_err());
        let self_loop = VALID.replace("127.0.0.1:5353", "127.0.0.1:15353");
        assert!(Config::parse(self_loop.as_bytes()).is_err());
        let alias_loop = VALID.replace("127.0.0.1:5353", "127.0.0.2:15353");
        assert!(Config::parse(alias_loop.as_bytes()).is_err());
    }

    #[test]
    fn additional_self_endpoints_reject_only_the_listed_destinations() {
        let base: serde_json::Value = serde_json::from_str(VALID).unwrap();
        let mut value = base.clone();
        value["additional_self_endpoints"] = serde_json::json!(["10.77.0.53:53", "[::1]:53"]);

        // A Docker host publish uses a different port from the listener but is
        // still a self-loop once the operator lists that endpoint.
        value["upstreams"] = serde_json::json!(["10.77.0.53:53"]);
        assert!(Config::parse(&serde_json::to_vec(&value).unwrap()).is_err());

        // Native IPv6 listed endpoints are matched exactly, not conflated with
        // IPv4 and not inferred from the bind address.
        value["upstreams"] = serde_json::json!(["[::1]:53"]);
        assert!(Config::parse(&serde_json::to_vec(&value).unwrap()).is_err());

        // No blanket same-port rejection: an unlisted address on the listener's
        // own port is still accepted.
        value["upstreams"] = serde_json::json!(["192.0.2.53:15353"]);
        assert!(Config::parse(&serde_json::to_vec(&value).unwrap()).is_ok());
    }

    #[test]
    fn additional_self_endpoints_are_validated_and_default_to_empty() {
        let base: serde_json::Value = serde_json::from_str(VALID).unwrap();
        for (entry, marker) in [
            (serde_json::json!(["not-an-ip:53"]), "IP:port literal"),
            (serde_json::json!(["127.0.0.1:0"]), "port must not be zero"),
            (
                serde_json::json!(["127.0.0.1:53", "[::ffff:127.0.0.1]:53"]),
                "duplicate",
            ),
        ] {
            let mut value = base.clone();
            value["additional_self_endpoints"] = entry;
            let error = Config::parse(&serde_json::to_vec(&value).unwrap())
                .unwrap_err()
                .to_string();
            assert!(error.contains(marker), "{error}");
        }

        // Older configs omit the field and omit it again on serialisation.
        let config = Config::parse(VALID.as_bytes()).unwrap();
        assert!(config.additional_self_endpoints.is_empty());
        let value: serde_json::Value =
            serde_json::from_slice(&serde_json::to_vec(&config).unwrap()).unwrap();
        assert!(value.get("additional_self_endpoints").is_none());
    }

    #[test]
    fn non_loopback_bind_requires_explicit_opt_in_and_stays_private() {
        let with_loopback =
            VALID.replace("\"address\": \"127.0.0.1\"", "\"address\": \"10.0.0.5\"");
        assert!(Config::parse(with_loopback.as_bytes()).is_err());
        let opted_in = with_loopback.replace(
            "\"port\": 15353",
            "\"port\": 15353, \"allow_non_loopback\": true",
        );
        assert!(Config::parse(opted_in.as_bytes()).is_ok());
        let public = VALID
            .replace("\"address\": \"127.0.0.1\"", "\"address\": \"8.8.8.8\"")
            .replace(
                "\"port\": 15353",
                "\"port\": 15353, \"allow_non_loopback\": true",
            );
        assert!(Config::parse(public.as_bytes()).is_err());
        let privileged = VALID.replace("\"port\": 15353", "\"port\": 53");
        assert!(Config::parse(privileged.as_bytes()).is_err());
    }

    #[test]
    fn wildcard_bind_requires_both_distinct_opt_ins() {
        let wildcard = VALID.replace("\"address\": \"127.0.0.1\"", "\"address\": \"0.0.0.0\"");
        assert!(Config::parse(wildcard.as_bytes()).is_err());
        let non_loopback_only = wildcard.replace(
            "\"port\": 15353",
            "\"port\": 15353, \"allow_non_loopback\": true",
        );
        assert!(Config::parse(non_loopback_only.as_bytes()).is_err());
        let both = non_loopback_only.replace(
            "\"allow_non_loopback\": true",
            "\"allow_non_loopback\": true, \"allow_wildcard\": true",
        );
        assert!(Config::parse(both.as_bytes()).is_ok());
        // The wildcard is a bind permission only. It never grants a client
        // access, relaxes admission or permits a public bind.
        let public = VALID
            .replace("\"address\": \"127.0.0.1\"", "\"address\": \"8.8.8.8\"")
            .replace(
                "\"port\": 15353",
                "\"port\": 15353, \"allow_non_loopback\": true, \"allow_wildcard\": true",
            );
        assert!(Config::parse(public.as_bytes()).is_err());
    }

    #[test]
    fn wildcard_local_guard_matches_only_concrete_local_same_port() {
        // Family is compared pairwise between the upstream and a concrete local
        // interface by the shared guard; it is never inferred from the wildcard
        // label. IPv4-mapped forms fold to IPv4 exactly as elsewhere.
        let v4_wildcard = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 15353);
        let locals = [
            IpAddr::V4(Ipv4Addr::new(10, 77, 0, 53)),
            IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1)),
        ];
        let matches = |raw: &str, bound: &SocketAddr| {
            forwards_to_wildcard_local(&SocketAddr::from_str(raw).unwrap(), bound, &locals)
        };
        assert!(matches("10.77.0.53:15353", &v4_wildcard));
        assert!(
            !matches("10.77.0.53:5353", &v4_wildcard),
            "a different port is not a loop"
        );
        assert!(
            !matches("8.8.8.8:15353", &v4_wildcard),
            "a remote same-port address is allowed"
        );
        assert!(
            matches("[::ffff:10.77.0.53]:15353", &v4_wildcard),
            "mapped folds to IPv4"
        );

        let v6_wildcard = SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 15353);
        assert!(
            matches("[2001:db8::1]:15353", &v6_wildcard),
            "native IPv6 local at the port"
        );
        assert!(
            matches("10.77.0.53:15353", &v6_wildcard),
            "the concrete local endpoint decides the family, not the wildcard label"
        );

        let concrete = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 15353);
        assert!(
            !matches("10.77.0.53:15353", &concrete),
            "a concrete bind keeps its previous literal-only behaviour"
        );
    }

    #[test]
    fn mapped_ipv4_selfloop_is_rejected_in_both_directions() {
        let mapped_bind = VALID
            .replace(
                "\"address\": \"127.0.0.1\"",
                "\"address\": \"::ffff:127.0.0.1\"",
            )
            .replace("127.0.0.1:5353", "127.0.0.1:15353");
        assert!(
            Config::parse(mapped_bind.as_bytes()).is_err(),
            "mapped bind + IPv4 upstream on the same port is a self-loop"
        );
        let mapped_upstream = VALID.replace("127.0.0.1:5353", "[::ffff:127.0.0.1]:15353");
        assert!(
            Config::parse(mapped_upstream.as_bytes()).is_err(),
            "IPv4 bind + mapped upstream on the same port is a self-loop"
        );
        // A mapped loopback bind needs no non-loopback opt-in.
        let mapped_ok = VALID.replace(
            "\"address\": \"127.0.0.1\"",
            "\"address\": \"::ffff:127.0.0.1\"",
        );
        assert!(Config::parse(mapped_ok.as_bytes()).is_ok());
    }

    #[test]
    fn mapped_source_selects_the_configured_ipv4_device() {
        let config = Config::parse(VALID.as_bytes()).unwrap();
        let (id, device) = config.device_for("::ffff:127.0.0.2".parse().unwrap());
        assert_eq!(
            id.unwrap().to_string(),
            "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"
        );
        assert_eq!(device.default_profile, "restricted");
        // The two spellings are one address for duplicate-detection too.
        let duplicate = VALID.replace(
            "\"source_ips\": [\"127.0.0.2\"]",
            "\"source_ips\": [\"127.0.0.2\", \"::ffff:127.0.0.2\"]",
        );
        assert!(Config::parse(duplicate.as_bytes()).is_err());
        assert!(matches!(
            normalize_ip("::1".parse().unwrap()),
            IpAddr::V6(_)
        ));
        assert!(matches!(
            normalize_ip("::127.0.0.1".parse().unwrap()),
            IpAddr::V6(_)
        ));
    }

    fn range_config(devices: &str) -> String {
        format!(
            r#"{{
            "household_id": "11111111-2222-3333-4444-555555555555",
            "policy_revision": 4,
            "bind": {{ "address": "127.0.0.1", "port": 15353 }},
            "upstreams": ["127.0.0.1:5353"],
            "profiles": {{ "restricted": [], "adult": [] }},
            "default_device_profile": "restricted",
            "devices": {devices}
        }}"#
        )
    }

    const RANGE_DEVICES: &str = r#"[
        {"id":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee","default_profile":"adult","shared":false,"source_ips":["127.0.0.20"],"source_ranges":["127.0.0.0/24"]},
        {"id":"bbbbbbbb-cccc-dddd-eeee-ffffffffffff","default_profile":"restricted","source_ranges":["127.0.0.16/28"]}
    ]"#;

    #[test]
    fn source_ranges_use_exact_priority_then_longest_prefix() {
        let config = Config::parse(range_config(RANGE_DEVICES).as_bytes()).unwrap();

        // The /28 is more specific than the /24, but the exact IP on the
        // broader device wins outright.
        let (exact_id, exact) = config.device_for("127.0.0.20".parse().unwrap());
        assert_eq!(
            exact_id.unwrap().to_string(),
            "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"
        );
        assert_eq!(exact.default_profile, "adult");
        assert!(!exact.shared, "shared must survive the exact path");

        let (specific_id, specific) = config.device_for("127.0.0.21".parse().unwrap());
        assert_eq!(
            specific_id.unwrap().to_string(),
            "bbbbbbbb-cccc-dddd-eeee-ffffffffffff"
        );
        assert_eq!(specific.default_profile, "restricted");

        let (broad_id, broad) = config.device_for("127.0.0.40".parse().unwrap());
        assert_eq!(
            broad_id.unwrap().to_string(),
            "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"
        );
        assert_eq!(broad.default_profile, "adult");
        assert!(!broad.shared, "shared must survive the range path");

        // Mapped sources are canonicalised exactly as exact IPs already are.
        let (mapped_id, mapped) = config.device_for("::ffff:127.0.0.21".parse().unwrap());
        assert_eq!(
            mapped_id.unwrap().to_string(),
            "bbbbbbbb-cccc-dddd-eeee-ffffffffffff"
        );
        assert_eq!(mapped.default_profile, "restricted");

        // Outside every range: the restrictive unknown default, never a
        // person inference and never a claim that an unknown client is shared.
        let (unknown_id, unknown) = config.device_for("127.0.1.21".parse().unwrap());
        assert!(unknown_id.is_none());
        assert_eq!(unknown.default_profile, "restricted");
        assert!(!unknown.shared);
    }

    #[test]
    fn mapped_range_is_the_same_range_as_its_ipv4_form() {
        let devices = RANGE_DEVICES.replace("\"127.0.0.0/24\"", "\"::ffff:127.0.0.0/120\"");
        let config = Config::parse(range_config(&devices).as_bytes()).unwrap();
        let (id, _) = config.device_for("127.0.0.40".parse().unwrap());
        assert_eq!(
            id.unwrap().to_string(),
            "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"
        );
    }

    #[test]
    fn native_ipv6_ranges_are_not_folded_to_ipv4() {
        let devices = r#"[{"id":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee","default_profile":"adult","source_ranges":["2001:db8::/32"]}]"#;
        let config = Config::parse(range_config(devices).as_bytes()).unwrap();
        let (id, _) = config.device_for("2001:db8::5".parse().unwrap());
        assert_eq!(
            id.unwrap().to_string(),
            "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"
        );
        // Deprecated compatible addresses stay native IPv6, as with exact IPs.
        let (unknown_id, _) = config.device_for("::127.0.0.5".parse().unwrap());
        assert!(unknown_id.is_none());
        let (ipv4_id, _) = config.device_for("127.0.0.5".parse().unwrap());
        assert!(ipv4_id.is_none());
    }

    #[test]
    fn invalid_and_conflicting_source_ranges_are_rejected() {
        for bad in [
            "\"127.0.0.0\"",
            "\"127.0.0.0/33\"",
            "\"2001:db8::/129\"",
            "\"::ffff:192.0.2.0/64\"",
            "\"not-a-network/24\"",
        ] {
            let devices = RANGE_DEVICES.replace("\"127.0.0.0/24\"", bad);
            assert!(
                Config::parse(range_config(&devices).as_bytes()).is_err(),
                "expected rejection for {bad}"
            );
        }

        // Two devices claiming the same canonical range, whether spelled as
        // IPv4 or as IPv4-mapped IPv6, is an ambiguous equal-prefix conflict.
        let equal = RANGE_DEVICES.replace(
            "\"source_ranges\":[\"127.0.0.16/28\"]",
            "\"source_ranges\":[\"127.0.0.16/28\",\"127.0.0.0/24\"]",
        );
        assert!(Config::parse(range_config(&equal).as_bytes()).is_err());
        let mapped_equal = RANGE_DEVICES.replace(
            "\"source_ranges\":[\"127.0.0.16/28\"]",
            "\"source_ranges\":[\"::ffff:127.0.0.0/120\"]",
        );
        assert!(Config::parse(range_config(&mapped_equal).as_bytes()).is_err());
        // Host bits are truncated before the key is compared, so a sloppy
        // spelling cannot slip past the same canonical range.
        let host_bits = RANGE_DEVICES.replace(
            "\"source_ranges\":[\"127.0.0.16/28\"]",
            "\"source_ranges\":[\"127.0.0.5/24\"]",
        );
        assert!(Config::parse(range_config(&host_bits).as_bytes()).is_err());

        let too_many: Vec<String> = (0..MAX_SOURCE_RANGES_PER_DEVICE + 1)
            .map(|i| format!("\"10.0.{i}.0/24\""))
            .collect();
        let per_device = format!(
            r#"[{{"id":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee","default_profile":"adult","source_ranges":[{}]}}]"#,
            too_many.join(",")
        );
        assert!(Config::parse(range_config(&per_device).as_bytes()).is_err());

        // The whole-config cap is independent of the per-device cap.
        let mut many_devices = String::from("[");
        for device in 0..(MAX_SOURCE_RANGES / MAX_SOURCE_RANGES_PER_DEVICE + 1) {
            if device > 0 {
                many_devices.push(',');
            }
            let ranges: Vec<String> = (0..MAX_SOURCE_RANGES_PER_DEVICE)
                .map(|range| format!("\"10.{device}.{range}.0/24\""))
                .collect();
            many_devices.push_str(&format!(
                r#"{{"id":"{device:08x}-0000-4000-8000-000000000000","default_profile":"restricted","source_ranges":[{}]}}"#,
                ranges.join(",")
            ));
        }
        many_devices.push(']');
        assert!(Config::parse(range_config(&many_devices).as_bytes()).is_err());
    }

    #[test]
    fn source_ranges_survive_a_config_round_trip_and_revalidation() {
        let config = Config::parse(range_config(RANGE_DEVICES).as_bytes()).unwrap();
        let bytes = serde_json::to_vec(&config).unwrap();
        let reloaded = Config::parse(&bytes).unwrap();
        assert_eq!(reloaded.devices, config.devices);
        let (id, device) = reloaded.device_for("::ffff:127.0.0.21".parse().unwrap());
        assert_eq!(
            id.unwrap().to_string(),
            "bbbbbbbb-cccc-dddd-eeee-ffffffffffff"
        );
        assert_eq!(device.default_profile, "restricted");
    }

    #[test]
    fn native_ipv6_loopback_is_not_conflated_with_ipv4() {
        let v6_bind = VALID
            .replace("\"address\": \"127.0.0.1\"", "\"address\": \"::1\"")
            .replace("127.0.0.1:5353", "127.0.0.1:15353");
        assert!(
            Config::parse(v6_bind.as_bytes()).is_ok(),
            "native ::1 and 127.0.0.1 are distinct sockets at the same port"
        );
        let v6_self_loop = v6_bind.replace("127.0.0.1:15353", "[::1]:15353");
        assert!(Config::parse(v6_self_loop.as_bytes()).is_err());
    }

    #[test]
    fn oversized_file_is_rejected_before_parsing_or_binding() {
        let path =
            std::env::temp_dir().join(format!("vantyr-dns-oversize-{}.json", std::process::id()));
        std::fs::write(&path, vec![b'x'; MAX_CONFIG_BYTES + 1]).unwrap();
        assert!(Config::load(&path).is_err());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn filter_settings_are_bounded_and_selected_ids_must_exist() {
        let base = VALID.to_owned();
        let with_filter = base.replace(
            "\"household_id\":",
            r#""filter": {
              "sources": [{"id":"hosts","format":"hosts","path":"/tmp/hosts.txt"}],
              "catalog": {"version":"v1","services":[{"id":"video","label":"Video","version":"1","domains":[{"type":"exact","value":"video.example"}]}]},
              "selected_services": ["video"]
            },
            "household_id":"#,
        );
        let config = Config::parse(with_filter.as_bytes()).unwrap();
        assert_eq!(config.filter.enabled_source_ids(), vec!["hosts".to_owned()]);
        assert_eq!(
            config.filter.selected_service_ids(),
            vec!["video".to_owned()]
        );

        let unknown = with_filter.replace(
            "\"selected_services\": [\"video\"]",
            "\"selected_services\": [\"absent\"]",
        );
        assert!(Config::parse(unknown.as_bytes()).is_err());
        let duplicate = with_filter.replace(
            "\"sources\": [{\"id\":\"hosts\",\"format\":\"hosts\",\"path\":\"/tmp/hosts.txt\"}]",
            "\"sources\": [{\"id\":\"hosts\",\"format\":\"hosts\",\"path\":\"/tmp/hosts.txt\"},{\"id\":\"hosts\",\"format\":\"abp\",\"path\":\"/tmp/ads.txt\"}]",
        );
        assert!(Config::parse(duplicate.as_bytes()).is_err());
        let unbounded = with_filter.replace(
            "\"id\":\"hosts\"",
            &format!("\"id\":\"{}\"", "x".repeat(MAX_FILTER_FIELD_LEN + 1)),
        );
        assert!(Config::parse(unbounded.as_bytes()).is_err());
    }

    #[test]
    fn disabled_sources_are_not_effective() {
        let with_filter = VALID.replace(
            "\"household_id\":",
            r#""filter": {"sources":[{"id":"off","format":"hosts","path":"/tmp/hosts.txt","enabled":false}]},
            "household_id":"#,
        );
        let config = Config::parse(with_filter.as_bytes()).unwrap();
        assert!(config.filter.enabled_source_ids().is_empty());
    }

    fn with_rewrites(rewrites: &str) -> String {
        VALID.replace(
            "\"household_id\":",
            &format!("\"rewrites\": {rewrites},\n        \"household_id\":"),
        )
    }

    #[test]
    fn exact_rewrites_default_empty_and_survive_a_config_round_trip() {
        let plain = Config::parse(VALID.as_bytes()).unwrap();
        assert!(plain.rewrites.is_empty());

        let json = with_rewrites(
            r#"[
            {"type":"a","name":"one.example.","ttl":45,"addr":"192.0.2.40"},
            {"type":"a","name":"one.example.","ttl":45,"addr":"192.0.2.41"},
            {"type":"aaaa","name":"one.example.","ttl":45,"addr":"2001:db8::40"},
            {"type":"cname","name":"alias.example.","ttl":30,"target":"one.example."}
        ]"#,
        );
        let config = Config::parse(json.as_bytes()).unwrap();
        assert_eq!(config.rewrites.len(), 4);
        let bytes = serde_json::to_vec(&config).unwrap();
        let again = Config::parse(&bytes).unwrap();
        assert_eq!(again.rewrites, config.rewrites);
        assert_eq!(serde_json::to_vec(&again).unwrap(), bytes);
    }

    #[test]
    fn exact_rewrites_validate_ttl_names_values_and_canonical_shape() {
        let good = r#"[{"type":"a","name":"one.example.","ttl":1,"addr":"192.0.2.40"}]"#;
        assert!(Config::parse(with_rewrites(good).as_bytes()).is_ok());
        let good_max = good.replace("\"ttl\":1", &format!("\"ttl\":{MAX_TTL_SECS}"));
        assert!(Config::parse(with_rewrites(&good_max).as_bytes()).is_ok());

        let bads: &[&str] = &[
            r#"[{"type":"a","name":"one.example.","ttl":0,"addr":"192.0.2.40"}]"#,
            &format!(
                r#"[{{"type":"a","name":"one.example.","ttl":{},"addr":"192.0.2.40"}}]"#,
                MAX_TTL_SECS + 1
            ),
            r#"[{"type":"a","name":"one.example","ttl":60,"addr":"192.0.2.40"}]"#,
            r#"[{"type":"a","name":"one.example.","ttl":60,"addr":"not-an-ip"}]"#,
            r#"[{"type":"aaaa","name":"one.example.","ttl":60,"addr":"192.0.2.40"}]"#,
            r#"[{"type":"cname","name":"alias.example.","ttl":60,"target":"relative"}]"#,
            r#"[{"type":"cname","name":"alias.example.","ttl":60,"target":"one.example"}]"#,
            r#"[{"type":"cname","name":"alias.example.","ttl":60,"target":"one.example."},{"type":"a","name":"alias.example.","ttl":60,"addr":"192.0.2.40"}]"#,
            r#"[{"type":"a","name":"one.example.","ttl":60,"addr":"192.0.2.40"},{"type":"a","name":"ONE.EXAMPLE.","ttl":60,"addr":"192.0.2.40"}]"#,
        ];
        for bad in bads {
            assert!(
                Config::parse(with_rewrites(bad).as_bytes()).is_err(),
                "invalid rewrite accepted: {bad}"
            );
        }

        let many = format!(
            "[{}]",
            (0..=MAX_REWRITES)
                .map(|i| format!(
                    r#"{{"type":"a","name":"n{i}.example.","ttl":60,"addr":"192.0.2.40"}}"#
                ))
                .collect::<Vec<_>>()
                .join(",")
        );
        assert!(Config::parse(with_rewrites(&many).as_bytes()).is_err());
    }

    fn with_safe_search(value: &str) -> String {
        VALID.replace(
            "\"household_id\":",
            &format!("\"safe_search\": {value},\n        \"household_id\":"),
        )
    }

    #[test]
    fn safe_search_defaults_off_and_survives_a_config_round_trip() {
        let plain = Config::parse(VALID.as_bytes()).unwrap();
        assert_eq!(
            plain.safe_search,
            SafeSearchConfig {
                enabled: false,
                google: false,
                bing: false,
                youtube: YouTubeSafeSearch::Off,
            }
        );

        let json =
            with_safe_search(r#"{"enabled":true,"google":true,"bing":false,"youtube":"strict"}"#);
        let config = Config::parse(json.as_bytes()).unwrap();
        assert!(config.safe_search.enabled);
        assert!(config.safe_search.google);
        assert!(!config.safe_search.bing);
        assert_eq!(config.safe_search.youtube, YouTubeSafeSearch::Strict);
        let bytes = serde_json::to_vec(&config).unwrap();
        let again = Config::parse(&bytes).unwrap();
        assert_eq!(again.safe_search, config.safe_search);
        assert_eq!(serde_json::to_vec(&again).unwrap(), bytes);
    }

    #[test]
    fn safe_search_rejects_unknown_fields_and_non_boolean_switches() {
        for bad in [
            r#"{"enabled":true,"nope":true}"#,
            r#"{"enabled":"yes"}"#,
            r#"{"google":1}"#,
            r#"{"youtube":"bogus"}"#,
            r#"{"youtube":true}"#,
            r#"{"youtube":"strict","nope":1}"#,
        ] {
            assert!(
                Config::parse(with_safe_search(bad).as_bytes()).is_err(),
                "invalid safe_search accepted: {bad}"
            );
        }
    }

    fn safe_search_devices_config(global: &str, devices: &str) -> String {
        format!(
            r#"{{
            "household_id": "11111111-2222-3333-4444-555555555555",
            "policy_revision": 4,
            "bind": {{ "address": "127.0.0.1", "port": 15353 }},
            "upstreams": ["127.0.0.1:5353"],
            "safe_search": {global},
            "profiles": {{ "restricted": [] }},
            "default_device_profile": "restricted",
            "devices": {devices}
        }}"#
        )
    }

    #[test]
    fn safe_search_override_replaces_the_whole_policy_or_inherits_the_default() {
        let devices = r#"[
            {"id":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee","default_profile":"restricted","source_ips":["127.0.0.2"],"safe_search":{"enabled":false,"google":true}},
            {"id":"bbbbbbbb-cccc-dddd-eeee-ffffffffffff","default_profile":"restricted","source_ips":["127.0.0.3"],"safe_search":{"enabled":true,"google":false,"bing":true,"youtube":"moderate"}},
            {"id":"cccccccc-dddd-eeee-ffff-000000000000","default_profile":"restricted","source_ips":["127.0.0.4"]}
        ]"#;
        let config = Config::parse(
            safe_search_devices_config(r#"{"enabled":true,"google":true}"#, devices).as_bytes(),
        )
        .unwrap();

        // An explicit override replaces `enabled` and every provider switch.
        let disabled = config.effective_safe_search("127.0.0.2".parse().unwrap());
        assert!(
            !disabled.enabled,
            "explicit disable must beat enabled global"
        );
        assert!(disabled.google);

        let replaced = config.effective_safe_search("127.0.0.3".parse().unwrap());
        assert!(replaced.enabled);
        assert!(!replaced.google, "global google switch must not leak in");
        assert!(replaced.bing);
        assert_eq!(replaced.youtube, YouTubeSafeSearch::Moderate);

        // A device without an override and an unknown source both inherit the
        // global default, and selection still reports the restrictive unknown
        // device independently of the SafeSearch policy.
        assert!(
            config
                .effective_safe_search("127.0.0.4".parse().unwrap())
                .enabled
        );
        assert!(
            config
                .effective_safe_search("10.9.8.7".parse().unwrap())
                .enabled
        );
        let (id, device) = config.device_for("10.9.8.7".parse().unwrap());
        assert!(id.is_none());
        assert_eq!(device.default_profile, "restricted");
        assert!(!device.shared);
    }

    #[test]
    fn safe_search_override_uses_the_shared_exact_then_longest_cidr_selection() {
        let devices = r#"[
            {"id":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee","default_profile":"restricted","source_ips":["127.0.0.2"],"safe_search":{"enabled":true,"google":true}},
            {"id":"bbbbbbbb-cccc-dddd-eeee-ffffffffffff","default_profile":"restricted","source_ranges":["127.0.0.0/24"],"safe_search":{"enabled":true,"bing":true}},
            {"id":"cccccccc-dddd-eeee-ffff-000000000000","default_profile":"restricted","source_ranges":["127.0.0.16/28"],"safe_search":{"enabled":true,"youtube":"strict"}}
        ]"#;
        let config =
            Config::parse(safe_search_devices_config(r#"{"enabled":false}"#, devices).as_bytes())
                .unwrap();

        // The exact IP wins over every CIDR, including the /28.
        let exact = config.effective_safe_search("127.0.0.2".parse().unwrap());
        assert!(exact.enabled && exact.google);
        let (exact_id, _) = config.device_for("127.0.0.2".parse().unwrap());
        assert_eq!(
            exact_id.unwrap().to_string(),
            "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"
        );

        // Longest prefix wins among ranges; the same device is selected for the
        // policy value and the device value.
        let specific = config.effective_safe_search("127.0.0.17".parse().unwrap());
        assert_eq!(specific.youtube, YouTubeSafeSearch::Strict);
        let (specific_id, _) = config.device_for("127.0.0.17".parse().unwrap());
        assert_eq!(
            specific_id.unwrap().to_string(),
            "cccccccc-dddd-eeee-ffff-000000000000"
        );

        let broad = config.effective_safe_search("127.0.0.40".parse().unwrap());
        assert!(broad.enabled && broad.bing && !broad.google);
        assert!(
            !config
                .effective_safe_search("127.0.1.2".parse().unwrap())
                .enabled
        );
    }

    #[test]
    fn safe_search_override_round_trips_and_rejects_malformed_values() {
        let devices = r#"[{"id":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee","default_profile":"restricted","source_ips":["127.0.0.2"],"safe_search":{"enabled":true,"google":true,"youtube":"strict"}}]"#;
        let config =
            Config::parse(safe_search_devices_config(r#"{"enabled":false}"#, devices).as_bytes())
                .unwrap();
        let bytes = serde_json::to_vec(&config).unwrap();
        let again = Config::parse(&bytes).unwrap();
        assert_eq!(again.devices, config.devices);
        assert_eq!(
            again.effective_safe_search("127.0.0.2".parse().unwrap()),
            config.effective_safe_search("127.0.0.2".parse().unwrap())
        );
        assert_eq!(serde_json::to_vec(&again).unwrap(), bytes);

        for bad in [
            r#"[{"id":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee","default_profile":"restricted","source_ips":["127.0.0.2"],"safe_search":{"enabled":true,"nope":1}}]"#,
            r#"[{"id":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee","default_profile":"restricted","source_ips":["127.0.0.2"],"safe_search":{"google":"yes"}}]"#,
            r#"[{"id":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee","default_profile":"restricted","source_ips":["127.0.0.2"],"safe_search":{"youtube":"bogus"}}]"#,
        ] {
            assert!(
                Config::parse(safe_search_devices_config(r#"{"enabled":false}"#, bad).as_bytes())
                    .is_err(),
                "malformed device safe_search accepted: {bad}"
            );
        }
    }

    fn with_routes(zones: Option<serde_json::Value>, routes: serde_json::Value) -> String {
        let mut value: serde_json::Value = serde_json::from_str(VALID).unwrap();
        value["upstream_routes"] = routes;
        if let Some(zones) = zones {
            value["local_zones"] = zones;
        }
        serde_json::to_string(&value).unwrap()
    }

    #[test]
    fn route_and_private_pool_count_boundaries_are_enforced() {
        for count in [MAX_UPSTREAM_ROUTES, MAX_UPSTREAM_ROUTES + 1] {
            let routes: Vec<_> = (0..count)
                .map(|i| {
                    serde_json::json!({
                        "suffix": format!("r{i}.example."),
                        "target": {"mode": "default"}
                    })
                })
                .collect();
            assert_eq!(
                Config::parse(with_routes(None, serde_json::json!(routes)).as_bytes()).is_ok(),
                count == MAX_UPSTREAM_ROUTES
            );
        }
        for count in [MAX_UPSTREAMS, MAX_UPSTREAMS + 1] {
            let plain: Vec<_> = (0..count)
                .map(|i| format!("127.0.0.1:{}", 5401 + i))
                .collect();
            let encrypted: Vec<_> = (0..count)
                .map(|i| {
                    serde_json::json!({
                        "scheme": "dot", "bootstrap": "127.0.0.1", "port": 5401 + i,
                        "server_name": "dns.example.test"
                    })
                })
                .collect();
            for target in [
                serde_json::json!({"mode": "plain", "upstreams": plain}),
                serde_json::json!({"mode": "encrypted", "upstreams": encrypted}),
            ] {
                let routes = serde_json::json!([{"suffix": "priv.example.", "target": target}]);
                assert_eq!(
                    Config::parse(with_routes(None, routes).as_bytes()).is_ok(),
                    count == MAX_UPSTREAMS
                );
            }
        }
    }

    #[test]
    fn omitted_upstream_routes_keep_old_bundle_bytes_stable() {
        let config = Config::parse(VALID.as_bytes()).unwrap();
        assert!(config.upstream_routes.is_empty());
        let bytes = serde_json::to_vec(&config).unwrap();
        assert!(
            !String::from_utf8(bytes.clone())
                .unwrap()
                .contains("upstream_routes"),
            "an omitted route set must not appear in re-serialised bytes"
        );
        assert_eq!(
            serde_json::to_vec(&Config::parse(&bytes).unwrap()).unwrap(),
            bytes
        );
    }

    #[test]
    fn explicit_route_groups_are_parsed_and_default_marker_is_closed() {
        let config = Config::parse(
            with_routes(
                None,
                serde_json::json!([
                    {"suffix": "priv.example.", "target": {"mode": "plain", "upstreams": ["127.0.0.1:5401"]}},
                    {"suffix": "SECURE.EXAMPLE.", "target": {"mode": "encrypted", "upstreams": [
                        {"scheme": "dot", "bootstrap": "127.0.0.1", "port": 853, "server_name": "dns.example.test"}
                    ]}},
                    {"suffix": "fallback.example.", "target": {"mode": "default"}}
                ]),
            )
            .as_bytes(),
        )
        .unwrap();
        assert_eq!(config.upstream_routes.len(), 3);
        assert!(!config.upstream_routes[0].target.is_default());
        assert!(config.upstream_routes[2].target.is_default());
        assert_eq!(config.upstream_routes[0].target.upstream_count(), 1);

        for bad in [
            serde_json::json!([{"suffix": "x.example.", "target": {"mode": "plain", "upstreams": [], "nope": 1}}]),
            serde_json::json!([{"suffix": "x.example.", "target": {"mode": "bogus"}}]),
            serde_json::json!([{"suffix": "x.example.", "target": {"mode": "default", "upstreams": []}}]),
            serde_json::json!([{"suffix": "x.example.", "target": {"mode": "plain", "upstreams": ["127.0.0.1:5401"]}, "extra": 1}]),
        ] {
            assert!(
                Config::parse(with_routes(None, bad.clone()).as_bytes()).is_err(),
                "invalid route group accepted: {bad}"
            );
        }
    }

    #[test]
    fn route_suffix_is_folded_and_may_not_own_an_authoritative_zone() {
        // Case-folded duplicate suffixes are rejected.
        let duplicate = serde_json::json!([
            {"suffix": "Priv.Example.", "target": {"mode": "plain", "upstreams": ["127.0.0.1:5401"]}},
            {"suffix": "priv.example.", "target": {"mode": "plain", "upstreams": ["127.0.0.1:5402"]}}
        ]);
        assert!(Config::parse(with_routes(None, duplicate).as_bytes()).is_err());

        let zones = serde_json::json!({"lab.example.": []});
        for suffix in ["lab.example.", "host.lab.example."] {
            let inside = serde_json::json!([{
                "suffix": suffix,
                "target": {"mode": "plain", "upstreams": ["127.0.0.1:5401"]}
            }]);
            assert!(
                Config::parse(with_routes(Some(zones.clone()), inside).as_bytes()).is_err(),
                "route inside authoritative zone accepted: {suffix}"
            );
        }
        // An ancestor of a local zone keeps the local handler selected by the
        // maintained Catalog, so it is accepted.
        let ancestor = serde_json::json!([{
            "suffix": "example.",
            "target": {"mode": "plain", "upstreams": ["127.0.0.1:5401"]}
        }]);
        assert!(Config::parse(with_routes(Some(zones), ancestor).as_bytes()).is_ok());

        for suffix in [".", "*.example.", "not-a-fqdn"] {
            let bad = serde_json::json!([{
                "suffix": suffix,
                "target": {"mode": "plain", "upstreams": ["127.0.0.1:5401"]}
            }]);
            assert!(
                Config::parse(with_routes(None, bad).as_bytes()).is_err(),
                "invalid route suffix accepted: {suffix}"
            );
        }
    }

    #[test]
    fn route_upstreams_share_root_limits_and_default_requires_root_pool() {
        // The shared helper rejects the same malformed upstreams a route gets.
        for upstreams in [
            serde_json::json!(["not-an-address"]),
            serde_json::json!(["127.0.0.1:0"]),
            serde_json::json!(["127.0.0.1:5401", "127.0.0.1:5401"]),
            // Configured bind port is 15353 in VALID.
            serde_json::json!(["127.0.0.1:15353"]),
        ] {
            let routes = serde_json::json!([{
                "suffix": "priv.example.",
                "target": {"mode": "plain", "upstreams": upstreams}
            }]);
            assert!(
                Config::parse(with_routes(None, routes).as_bytes()).is_err(),
                "invalid route upstream accepted: {upstreams}"
            );
        }
        let encrypted = serde_json::json!([{
            "suffix": "priv.example.",
            "target": {"mode": "encrypted", "upstreams": [
                {"scheme": "doh", "bootstrap": "not-an-ip", "port": 443, "server_name": "dns.example.test", "path": "/dns-query"}
            ]}
        }]);
        assert!(Config::parse(with_routes(None, encrypted).as_bytes()).is_err());

        // An explicit Default with no root pool is rejected; it is not an
        // implicit fallback to some other route.
        let mut value: serde_json::Value = serde_json::from_str(VALID).unwrap();
        value.as_object_mut().unwrap().remove("upstreams");
        value["upstream_routes"] = serde_json::json!([{
            "suffix": "fallback.example.",
            "target": {"mode": "default"}
        }]);
        assert!(Config::parse(serde_json::to_string(&value).unwrap().as_bytes()).is_err());
    }

    #[test]
    fn fallback_groups_are_explicit_and_plaintext_primary_only() {
        // Root fallback needs a plaintext root and is never a default marker.
        let mut root: serde_json::Value = serde_json::from_str(VALID).unwrap();
        root["upstream_fallback"] = serde_json::json!({"mode": "default"});
        assert!(Config::parse(serde_json::to_string(&root).unwrap().as_bytes()).is_err());
        root["upstream_fallback"] =
            serde_json::json!({"mode": "plain", "upstreams": ["127.0.0.1:5401"]});
        assert!(Config::parse(serde_json::to_string(&root).unwrap().as_bytes()).is_ok());

        let mut encrypted_root: serde_json::Value = serde_json::from_str(VALID).unwrap();
        encrypted_root.as_object_mut().unwrap().remove("upstreams");
        encrypted_root["encrypted_upstreams"] = serde_json::json!([{
            "scheme": "dot", "bootstrap": "127.0.0.1", "port": 853,
            "server_name": "dns.example.test"
        }]);
        encrypted_root["upstream_fallback"] =
            serde_json::json!({"mode": "plain", "upstreams": ["127.0.0.1:5401"]});
        assert!(
            Config::parse(serde_json::to_string(&encrypted_root).unwrap().as_bytes()).is_err(),
            "encrypted root primary with fallback must be rejected"
        );

        // Default routes and encrypted route primaries cannot have fallback.
        for primary in [
            serde_json::json!({"mode": "default"}),
            serde_json::json!({"mode": "encrypted", "upstreams": [{
                "scheme": "dot", "bootstrap": "127.0.0.1", "port": 853,
                "server_name": "dns.example.test"
            }]}),
        ] {
            let route = serde_json::json!([{
                "suffix": "priv.example.",
                "target": primary.clone(),
                "fallback": {"mode": "plain", "upstreams": ["127.0.0.1:5401"]}
            }]);
            assert!(
                Config::parse(with_routes(None, route).as_bytes()).is_err(),
                "non-plaintext primary with fallback accepted: {primary}"
            );
        }

        // A Default fallback is an implicit root reuse and is closed.
        let default_fallback = serde_json::json!([{
            "suffix": "priv.example.",
            "target": {"mode": "plain", "upstreams": ["127.0.0.1:5401"]},
            "fallback": {"mode": "default"}
        }]);
        assert!(Config::parse(with_routes(None, default_fallback).as_bytes()).is_err());

        // Plain -> plain and plain -> verified encrypted upgrade are accepted.
        for fallback in [
            serde_json::json!({"mode": "plain", "upstreams": ["127.0.0.1:5402"]}),
            serde_json::json!({"mode": "encrypted", "upstreams": [{
                "scheme": "dot", "bootstrap": "127.0.0.1", "port": 853,
                "server_name": "dns.example.test"
            }]}),
        ] {
            let route = serde_json::json!([{
                "suffix": "priv.example.",
                "target": {"mode": "plain", "upstreams": ["127.0.0.1:5401"]},
                "fallback": fallback.clone()
            }]);
            assert!(
                Config::parse(with_routes(None, route).as_bytes()).is_ok(),
                "valid fallback rejected: {fallback}"
            );
        }
    }

    #[test]
    fn omitted_fallback_keys_keep_old_bundle_bytes_stable() {
        let config = Config::parse(VALID.as_bytes()).unwrap();
        assert!(config.upstream_fallback.is_none());
        let bytes = serde_json::to_vec(&config).unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(!text.contains("upstream_fallback"));
        assert_eq!(
            serde_json::to_vec(&Config::parse(&bytes).unwrap()).unwrap(),
            bytes
        );

        let routes = serde_json::json!([{
            "suffix": "priv.example.",
            "target": {"mode": "plain", "upstreams": ["127.0.0.1:5401"]}
        }]);
        let with_route = Config::parse(with_routes(None, routes).as_bytes()).unwrap();
        assert!(with_route.upstream_routes[0].fallback.is_none());
        let route_bytes = String::from_utf8(serde_json::to_vec(&with_route).unwrap()).unwrap();
        assert!(
            !route_bytes.contains("\"fallback\""),
            "old route bytes changed: {route_bytes}"
        );
    }

    #[test]
    fn omitted_upstream_selection_keeps_old_bundle_bytes_and_defaults() {
        let config = Config::parse(VALID.as_bytes()).unwrap();
        assert_eq!(
            config.upstream_selection,
            UpstreamSelectionConfig::default()
        );
        assert_eq!(
            config.upstream_selection.strategy,
            UpstreamStrategy::QueryStatistics
        );
        assert_eq!(
            config.upstream_selection.concurrency,
            DEFAULT_UPSTREAM_CONCURRENCY
        );
        let bytes = serde_json::to_vec(&config).unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(
            !text.contains("upstream_selection"),
            "an omitted default block changed old bundle bytes: {text}"
        );
        // A fresh parse of the same old JSON reproduces the same bytes, so a
        // durable bundle digest over an unchanged config stays stable.
        assert_eq!(
            serde_json::to_vec(&Config::parse(&bytes).unwrap()).unwrap(),
            bytes
        );
    }

    #[test]
    fn upstream_selection_accepts_only_narrow_strategies_and_bounded_concurrency() {
        for strategy in ["query_statistics", "user_provided_order", "round_robin"] {
            for concurrency in [1, DEFAULT_UPSTREAM_CONCURRENCY, MAX_UPSTREAMS] {
                let mut value: serde_json::Value = serde_json::from_str(VALID).unwrap();
                value["upstream_selection"] =
                    serde_json::json!({"strategy": strategy, "concurrency": concurrency});
                let config =
                    Config::parse(serde_json::to_string(&value).unwrap().as_bytes()).unwrap();
                let bytes = serde_json::to_vec(&config).unwrap();
                let text = String::from_utf8(bytes.clone()).unwrap();
                let is_default =
                    strategy == "query_statistics" && concurrency == DEFAULT_UPSTREAM_CONCURRENCY;
                assert_eq!(
                    text.contains("\"upstream_selection\""),
                    !is_default,
                    "only a non-default block may be serialised"
                );
                assert_eq!(
                    serde_json::to_vec(&Config::parse(&bytes).unwrap()).unwrap(),
                    bytes,
                    "selection must round-trip exactly"
                );
            }
        }

        let mut value: serde_json::Value = serde_json::from_str(VALID).unwrap();
        value["upstream_selection"] =
            serde_json::json!({"strategy": "user_provided_order", "concurrency": 2});
        for bad in [
            serde_json::json!({"strategy": "fastest"}),
            serde_json::json!({"strategy": "QUERY_STATISTICS"}),
            serde_json::json!({"concurrency": 0}),
            serde_json::json!({"concurrency": MAX_UPSTREAMS + 1}),
            serde_json::json!({"concurrency": -1}),
            serde_json::json!({"unknown": true}),
        ] {
            let mut candidate = value.clone();
            let object = candidate["upstream_selection"].as_object_mut().unwrap();
            for (key, entry) in bad.as_object().unwrap() {
                object.insert(key.clone(), entry.clone());
            }
            assert!(
                Config::parse(serde_json::to_string(&candidate).unwrap().as_bytes()).is_err(),
                "invalid upstream_selection accepted: {bad}"
            );
        }

        // Both keys may be omitted: the defaults reproduce today's behaviour
        // and are omitted again on serialisation.
        value["upstream_selection"] = serde_json::json!({});
        let defaults = Config::parse(serde_json::to_string(&value).unwrap().as_bytes()).unwrap();
        assert_eq!(
            defaults.upstream_selection,
            UpstreamSelectionConfig::default()
        );
        let bytes = serde_json::to_vec(&defaults).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("upstream_selection"));
    }

    #[test]
    fn programmatic_out_of_range_concurrency_is_rejected_before_publication() {
        let mut config = Config::parse(VALID.as_bytes()).unwrap();
        for bad in [0usize, MAX_UPSTREAMS + 1] {
            config.upstream_selection.concurrency = bad;
            let error = config.validate().unwrap_err().to_string();
            assert!(error.contains("upstream_selection.concurrency"), "{error}");
        }
    }

    fn with_private_reverse(value: serde_json::Value) -> String {
        let mut config: serde_json::Value = serde_json::from_str(VALID).unwrap();
        config["private_reverse"] = value;
        serde_json::to_string(&config).unwrap()
    }

    #[test]
    fn omitted_private_reverse_preserves_old_bundle_bytes_and_defaults() {
        let config = Config::parse(VALID.as_bytes()).unwrap();
        assert!(config.private_reverse.is_none());
        // The runtime default is the privacy guard, not "no block, no plan".
        assert!(PrivateReverseConfig::default().enabled);
        assert_eq!(
            PrivateReverseConfig::default().target,
            PrivateReverseTarget::Empty {}
        );
        assert!(PrivateReverseConfig::default().zones.is_empty());
        let bytes = serde_json::to_vec(&config).unwrap();
        assert!(
            !String::from_utf8_lossy(&bytes).contains("private_reverse"),
            "an omitted block must not change old bundle bytes"
        );
        assert_eq!(
            serde_json::to_vec(&Config::parse(&bytes).unwrap()).unwrap(),
            bytes
        );
    }

    #[test]
    fn explicit_private_reverse_block_round_trips_exactly() {
        let json = with_private_reverse(serde_json::json!({
            "enabled": true,
            "target": {"mode": "plain", "upstreams": ["127.0.0.1:5401"]},
            "zones": {"10.in-addr.arpa.": {"mode": "empty"}}
        }));
        let config = Config::parse(json.as_bytes()).unwrap();
        let block = config.private_reverse.as_ref().unwrap();
        assert!(block.enabled);
        assert!(block.target.is_forwarder());
        assert_eq!(block.target.upstream_count(), 1);
        assert_eq!(block.zones.len(), 1);
        let bytes = serde_json::to_vec(&config).unwrap();
        assert_eq!(
            serde_json::to_vec(&Config::parse(&bytes).unwrap()).unwrap(),
            bytes
        );
    }

    #[test]
    fn private_reverse_target_has_no_default_or_fallback_form() {
        for bad in [
            serde_json::json!({"target": {"mode": "default"}}),
            serde_json::json!({"target": {"mode": "empty", "fallback": {"mode": "plain", "upstreams": ["127.0.0.1:5401"]}}}),
            serde_json::json!({"target": {"mode": "plain", "upstreams": ["127.0.0.1:5401"], "fallback": {"mode": "plain", "upstreams": ["127.0.0.1:5402"]}}}),
            serde_json::json!({"target": {"mode": "plain", "upstreams": ["127.0.0.1:5401"], "nope": true}}),
            serde_json::json!({"unknown": true}),
            serde_json::json!({"enabled": "false"}),
        ] {
            assert!(
                Config::parse(with_private_reverse(bad.clone()).as_bytes()).is_err(),
                "invalid private reverse block accepted: {bad}"
            );
        }
        let ok = Config::parse(
            with_private_reverse(serde_json::json!({
                "target": {"mode": "empty"},
                "zones": {"10.in-addr.arpa.": {"mode": "empty"}}
            }))
            .as_bytes(),
        )
        .unwrap();
        assert_eq!(
            ok.private_reverse.unwrap().target,
            PrivateReverseTarget::Empty {}
        );
    }

    #[test]
    fn private_reverse_rejects_unknown_origins_and_duplicate_overrides() {
        for zones in [
            serde_json::json!({"example.": {"mode": "empty"}}),
            serde_json::json!({"in-addr.arpa.": {"mode": "empty"}}),
            serde_json::json!({"1.10.in-addr.arpa.": {"mode": "empty"}}),
            serde_json::json!({"10.in-addr.arpa": {"mode": "empty"}}),
            serde_json::json!({"*.10.in-addr.arpa.": {"mode": "empty"}}),
            serde_json::json!({"10.IN-ADDR.ARPA.": {"mode": "empty"}, "10.in-addr.arpa.": {"mode": "empty"}}),
            serde_json::json!({"\\0490.in-addr.arpa.": {"mode": "empty"}}),
        ] {
            assert!(
                Config::parse(with_private_reverse(serde_json::json!({"zones": zones})).as_bytes())
                    .is_err(),
                "invalid private reverse zone key accepted: {zones}"
            );
        }
        // Case-insensitive exact origins are accepted, but keys are preserved
        // verbatim so the durable bundle round-trips byte-for-byte.
        let config = Config::parse(
            with_private_reverse(serde_json::json!({
                "zones": {"10.IN-ADDR.ARPA.": {"mode": "empty"}}
            }))
            .as_bytes(),
        )
        .unwrap();
        let zones = config.private_reverse.unwrap().zones;
        assert!(zones.contains_key("10.IN-ADDR.ARPA."));
        assert_eq!(zones.len(), 1);
    }

    #[test]
    fn all_checked_in_origins_are_accepted_as_zone_keys() {
        let zones: serde_json::Map<String, serde_json::Value> = crate::private_reverse::origins()
            .iter()
            .map(|name| (name.to_string(), serde_json::json!({"mode": "empty"})))
            .collect();
        assert_eq!(zones.len(), MAX_PRIVATE_REVERSE_ZONES);
        let config =
            Config::parse(with_private_reverse(serde_json::json!({"zones": zones})).as_bytes())
                .unwrap();
        assert_eq!(
            config.private_reverse.unwrap().zones.len(),
            MAX_PRIVATE_REVERSE_ZONES
        );
    }

    #[test]
    fn private_reverse_upstream_groups_reuse_literal_and_tls_validation() {
        let good = with_private_reverse(serde_json::json!({
            "target": {"mode": "plain", "upstreams": ["127.0.0.1:5401"]},
            "zones": {"10.in-addr.arpa.": {"mode": "encrypted", "upstreams": [
                {"scheme": "dot", "bootstrap": "127.0.0.1", "port": 853, "server_name": "dns.example.test"}
            ]}}
        }));
        assert!(Config::parse(good.as_bytes()).is_ok());

        for bad in [
            serde_json::json!({"target": {"mode": "plain", "upstreams": []}}),
            serde_json::json!({"target": {"mode": "encrypted", "upstreams": []}}),
            serde_json::json!({"target": {"mode": "plain", "upstreams": ["not-an-address"]}}),
            serde_json::json!({"target": {"mode": "plain", "upstreams": ["127.0.0.1:0"]}}),
            // VALID binds on port 15353, so this is a configured-bind self-loop.
            serde_json::json!({"target": {"mode": "plain", "upstreams": ["127.0.0.1:15353"]}}),
            serde_json::json!({"target": {"mode": "encrypted", "upstreams": [
                {"scheme": "doh", "bootstrap": "not-an-ip", "port": 443, "server_name": "dns.example.test", "path": "/dns-query"}
            ]}}),
            serde_json::json!({"zones": {"10.in-addr.arpa.": {"mode": "plain", "upstreams": ["127.0.0.1:15353"]}}}),
        ] {
            assert!(
                Config::parse(with_private_reverse(bad.clone()).as_bytes()).is_err(),
                "invalid private reverse upstream accepted: {bad}"
            );
        }

        let too_many: Vec<String> = (0..MAX_UPSTREAMS + 1)
            .map(|i| format!("127.0.0.1:{}", 5401 + i))
            .collect();
        assert!(Config::parse(
            with_private_reverse(serde_json::json!({
                "target": {"mode": "plain", "upstreams": too_many}
            }))
            .as_bytes()
        )
        .is_err());
    }

    #[test]
    fn disabled_private_reverse_still_validates_latent_target_groups() {
        // `enabled: false` is the deliberate opt-out: it drops guard
        // registrations and opens ordinary routes, but it never relaxes the
        // validation of the configuration that would apply if re-enabled.
        assert!(Config::parse(
            with_private_reverse(serde_json::json!({
                "enabled": false,
                "target": {"mode": "plain", "upstreams": ["127.0.0.1:15353"]}
            }))
            .as_bytes()
        )
        .is_err());
        assert!(Config::parse(
            with_private_reverse(serde_json::json!({
                "enabled": false,
                "zones": {"not-a-guard.": {"mode": "empty"}}
            }))
            .as_bytes()
        )
        .is_err());
        let ok = Config::parse(
            with_private_reverse(serde_json::json!({
                "enabled": false,
                "target": {"mode": "plain", "upstreams": ["127.0.0.1:5401"]}
            }))
            .as_bytes(),
        );
        assert!(ok.is_ok());
    }

    #[test]
    fn legacy_route_is_rejected_while_guarded_and_accepted_after_explicit_opt_out() {
        for suffix in [
            "10.in-addr.arpa.",
            "1.0.10.in-addr.arpa.",
            "8.b.d.0.1.0.0.2.ip6.arpa.",
        ] {
            let plain = serde_json::json!([{
                "suffix": suffix,
                "target": {"mode": "plain", "upstreams": ["127.0.0.1:5401"]}
            }]);
            // Old bundle: the field is absent, so the guard is active and the
            // legacy route must be rejected until recovery is explicit.
            let omitted = with_routes(None, plain.clone());
            assert!(Config::parse(omitted.as_bytes()).is_err());
            let mut guard_on: serde_json::Value = serde_json::from_str(&omitted).unwrap();
            guard_on["private_reverse"] = serde_json::json!({"enabled": true});
            assert!(Config::parse(serde_json::to_string(&guard_on).unwrap().as_bytes()).is_err());

            // The deliberate, explicit opt-out restores ordinary routing for
            // the very same route, including default and fallback forms.
            let mut opted_out: serde_json::Value = serde_json::from_str(&omitted).unwrap();
            opted_out["private_reverse"] = serde_json::json!({"enabled": false});
            assert!(
                Config::parse(serde_json::to_string(&opted_out).unwrap().as_bytes()).is_ok(),
                "explicit opt-out must restore the legacy route: {suffix}"
            );

            let default_route = serde_json::json!([{
                "suffix": suffix,
                "target": {"mode": "default"}
            }]);
            let mut with_default: serde_json::Value =
                serde_json::from_str(&with_routes(None, default_route)).unwrap();
            with_default["private_reverse"] = serde_json::json!({"enabled": false});
            assert!(
                Config::parse(serde_json::to_string(&with_default).unwrap().as_bytes()).is_ok(),
                "opt-out must restore default routes too: {suffix}"
            );

            let fallback_route = serde_json::json!([{
                "suffix": suffix,
                "target": {"mode": "plain", "upstreams": ["127.0.0.1:5401"]},
                "fallback": {"mode": "plain", "upstreams": ["127.0.0.1:5402"]}
            }]);
            let mut with_fallback: serde_json::Value =
                serde_json::from_str(&with_routes(None, fallback_route)).unwrap();
            with_fallback["private_reverse"] = serde_json::json!({"enabled": false});
            assert!(
                Config::parse(serde_json::to_string(&with_fallback).unwrap().as_bytes()).is_ok(),
                "opt-out must restore fallback routes too: {suffix}"
            );
        }
        // Ancestors stay ordinary routes: the more-specific guard wins
        // longest-suffix selection, and operator local zones are unaffected.
        for ancestor in ["arpa.", "in-addr.arpa.", "ip6.arpa."] {
            let routes = serde_json::json!([{
                "suffix": ancestor,
                "target": {"mode": "plain", "upstreams": ["127.0.0.1:5401"]}
            }]);
            assert!(
                Config::parse(with_routes(None, routes).as_bytes()).is_ok(),
                "ancestor route must remain accepted: {ancestor}"
            );
        }
        let zones = serde_json::json!({"lab.example.": []});
        let ancestor_of_local = serde_json::json!([{
            "suffix": "example.",
            "target": {"mode": "plain", "upstreams": ["127.0.0.1:5401"]}
        }]);
        assert!(Config::parse(with_routes(Some(zones), ancestor_of_local).as_bytes()).is_ok());
    }

    #[test]
    fn route_conflict_error_is_fixed_and_actionable() {
        let routes = serde_json::json!([{
            "suffix": "10.in-addr.arpa.",
            "target": {"mode": "plain", "upstreams": ["127.0.0.1:5401"]}
        }]);
        let error = Config::parse(with_routes(None, routes).as_bytes())
            .unwrap_err()
            .to_string();
        assert_eq!(
            error,
            "upstream route conflicts with locally served reverse zones; use private_reverse targets or explicitly disable the guard; persisted bundles require stopped-writer recovery"
        );
    }

    #[test]
    fn bogus_ranges_cover_exact_legacy_cidr_boundaries_and_truncation() {
        let cache = CacheConfig {
            bogus_nxdomain_ips: vec![
                "192.0.2.30".to_owned(),
                "2001:db8::30".to_owned(),
                "0.0.0.0/0".to_owned(),
                "::/0".to_owned(),
                "192.0.2.77/24".to_owned(),
                "192.0.2.4/30".to_owned(),
                "2001:db8:9::77/48".to_owned(),
                // Duplicate CIDRs and old exact literals remain bounded OR rules.
                "192.0.2.77/24".to_owned(),
                "192.0.2.30".to_owned(),
            ],
            ..CacheConfig::default()
        };
        cache.validate().unwrap();
        let ranges = cache.bogus_ranges().unwrap();
        assert_eq!(ranges.len(), 9);

        // A bare literal is a singleton in its own family only.
        assert_eq!(ranges[0].prefix_len(), 32);
        assert_eq!(
            ranges[0].network(),
            IpAddr::V4(Ipv4Addr::new(192, 0, 2, 30))
        );
        assert!(ranges[0].contains(&"192.0.2.30".parse::<IpAddr>().unwrap()));
        assert!(!ranges[0].contains(&"192.0.2.31".parse::<IpAddr>().unwrap()));
        assert_eq!(ranges[1].prefix_len(), 128);
        assert!(ranges[1].contains(&"2001:db8::30".parse::<IpAddr>().unwrap()));
        assert!(!ranges[1].contains(&"2001:db8::31".parse::<IpAddr>().unwrap()));

        // /0 covers its own family, never the other one.
        assert!(ranges[2].contains(&"198.51.100.9".parse::<IpAddr>().unwrap()));
        assert!(!ranges[2].contains(&"2001:db8::9".parse::<IpAddr>().unwrap()));
        assert!(ranges[3].contains(&"2001:db8::9".parse::<IpAddr>().unwrap()));
        assert!(!ranges[3].contains(&"198.51.100.9".parse::<IpAddr>().unwrap()));

        // Host bits are truncated for matching; inside/network/end/outside hold.
        assert_eq!(ranges[4].network(), IpAddr::V4(Ipv4Addr::new(192, 0, 2, 0)));
        assert_eq!(ranges[4].prefix_len(), 24);
        assert!(ranges[4].contains(&"192.0.2.0".parse::<IpAddr>().unwrap()));
        assert!(ranges[4].contains(&"192.0.2.255".parse::<IpAddr>().unwrap()));
        assert!(!ranges[4].contains(&"192.0.3.0".parse::<IpAddr>().unwrap()));
        assert!(ranges[5].contains(&"192.0.2.7".parse::<IpAddr>().unwrap()));
        assert!(!ranges[5].contains(&"192.0.2.8".parse::<IpAddr>().unwrap()));
        assert_eq!(
            ranges[6].network(),
            IpAddr::V6(Ipv6Addr::from_str("2001:db8:9::").unwrap())
        );
        assert!(ranges[6].contains(&"2001:db8:9:ffff::1".parse::<IpAddr>().unwrap()));
        assert!(!ranges[6].contains(&"2001:db8:a::1".parse::<IpAddr>().unwrap()));
        assert_eq!(ranges[7], ranges[4]);
        assert_eq!(ranges[8], ranges[0]);
    }

    #[test]
    fn bogus_ranges_keep_families_distinct_without_device_source_folding() {
        let cache = CacheConfig {
            bogus_nxdomain_ips: vec![
                "198.51.100.0/24".to_owned(),
                "::ffff:198.51.100.0/120".to_owned(),
                "::198.51.100.9".to_owned(),
            ],
            ..CacheConfig::default()
        };
        cache.validate().unwrap();
        let ranges = cache.bogus_ranges().unwrap();
        let v4 = ranges[0];
        let mapped = ranges[1];
        let compatible = ranges[2];

        // The device-source parser folds mapped CIDRs to IPv4; the bogus-answer
        // parser deliberately does not. This is a different selection contract.
        assert!(matches!(
            parsed_range("::ffff:198.51.100.0/120").unwrap(),
            IpNet::V4(_)
        ));
        assert!(matches!(mapped, IpNet::V6(_)));
        assert!(matches!(compatible, IpNet::V6(_)));

        let mapped_addr = IpAddr::V6(Ipv6Addr::from_str("::ffff:198.51.100.9").unwrap());
        assert!(
            !v4.contains(&mapped_addr),
            "IPv4 CIDR matched mapped AAAA data"
        );
        assert!(
            mapped.contains(&mapped_addr),
            "mapped IPv6 CIDR is an IPv6 range"
        );

        let native_v4 = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 9));
        assert!(v4.contains(&native_v4));
        assert!(
            !mapped.contains(&native_v4),
            "IPv6 CIDR matched native IPv4"
        );

        let compatible_addr = IpAddr::V6(Ipv6Addr::from_str("::198.51.100.9").unwrap());
        assert!(!v4.contains(&compatible_addr));
        assert!(compatible.contains(&compatible_addr));
    }

    #[test]
    fn bogus_config_rejects_bad_candidates_and_preserves_raw_strings() {
        for bad in [
            "192.0.2.0/33",
            "2001:db8::/129",
            "example.com",
            "192.0.2.1-192.0.2.9",
            "fe80::1%eth0",
            "192.0.2.0/24junk",
            "not-an-ip",
        ] {
            let mut config = Config::parse(VALID.as_bytes()).unwrap();
            config.cache.bogus_nxdomain_ips = vec![bad.to_owned()];
            assert!(
                config.validate().is_err(),
                "invalid bogus rule accepted: {bad}"
            );
        }
        let mut overlong = Config::parse(VALID.as_bytes()).unwrap();
        overlong.cache.bogus_nxdomain_ips = vec!["1".repeat(MAX_NAME_LEN + 1)];
        assert!(overlong.validate().is_err());
        let mut too_many = Config::parse(VALID.as_bytes()).unwrap();
        too_many.cache.bogus_nxdomain_ips =
            vec!["192.0.2.1".to_owned(); MAX_BOGUS_NXDOMAIN_IPS + 1];
        assert!(too_many.validate().is_err());

        // Defaults keep the old serialized shape and round-trip byte for byte.
        let default_config = Config::parse(VALID.as_bytes()).unwrap();
        assert!(default_config.cache.bogus_ips().is_empty());
        let default_bytes = serde_json::to_vec(&default_config).unwrap();
        assert!(String::from_utf8_lossy(&default_bytes).contains("\"bogus_nxdomain_ips\":[]"));
        assert_eq!(
            serde_json::to_vec(&Config::parse(&default_bytes).unwrap()).unwrap(),
            default_bytes
        );

        let at_limit = CacheConfig {
            bogus_nxdomain_ips: vec!["192.0.2.1".to_owned(); MAX_BOGUS_NXDOMAIN_IPS],
            ..CacheConfig::default()
        };
        assert_eq!(
            at_limit.bogus_ranges().unwrap().len(),
            MAX_BOGUS_NXDOMAIN_IPS
        );

        // A CIDR is carried verbatim through parse, serialization and reparse;
        // the compatibility accessor stays literal-only, not the selector.
        let raws = vec![
            "192.0.2.77/24".to_owned(),
            "2001:db8::1".to_owned(),
            "198.51.100.9".to_owned(),
        ];
        let mut value: serde_json::Value = serde_json::from_str(VALID).unwrap();
        value["cache"] = serde_json::json!({"bogus_nxdomain_ips": raws.clone()});
        let config = Config::parse(serde_json::to_string(&value).unwrap().as_bytes()).unwrap();
        assert_eq!(config.cache.bogus_nxdomain_ips, raws);
        assert_eq!(
            config.cache.bogus_ips(),
            vec![
                "2001:db8::1".parse::<IpAddr>().unwrap(),
                "198.51.100.9".parse::<IpAddr>().unwrap()
            ]
        );
        let bytes = serde_json::to_vec(&config).unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        for raw in &raws {
            assert!(
                text.contains(raw),
                "raw operator string was rewritten: {text}"
            );
        }
        let reparsed = Config::parse(&bytes).unwrap();
        assert_eq!(reparsed.cache.bogus_nxdomain_ips, raws);
        assert_eq!(serde_json::to_vec(&reparsed).unwrap(), bytes);
    }
}
