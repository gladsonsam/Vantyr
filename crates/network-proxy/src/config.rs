//! Validated, bounded configuration for the Vantyr Proxy worker.
//!
//! Everything is parsed and fully validated before a socket is bound. There
//! is no host resolver at startup, no privileged bind by default and no way
//! to mutate a validated value from outside this module. The private configuration
//! selects bootstrap credentials or central authority. Devices are bound by
//! credentials, never inferred from a source address. Verified-person evidence
//! remains a separate input from a device credential.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::File;
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::str::FromStr;

use anyhow::{bail, Result};
use chrono::{DateTime, Utc};
use rama::net::uri::Uri;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use vantyr_network_policy::{
    http_policy::{validate_canonical_http_host, validate_canonical_http_path},
    Capability, Device, DeviceId, DeviceKind, DeviceProfileAssignments, Effect, Exception,
    ExceptionScope, HouseholdId, Policy, Rule, RuleMatcher, Schedule,
};

use crate::inspection::InspectionConfig;

/// Hard cap on a legacy (no published policy) configuration file, and on each
/// half of a configuration that carries a published policy (bytes).
pub const MAX_CONFIG_BYTES: usize = 64 * 1024;
/// Hard cap on the raw outer document, including the optional carried policy.
/// A published policy and an ordinary local config each get their own 64 KiB
/// budget, so the outer document may be up to 128 KiB (plus a one-byte read
/// peek). Both halves at their maximum need not fit together and are rejected.
pub const MAX_OUTER_CONFIG_BYTES: usize = 2 * MAX_CONFIG_BYTES;
pub const MAX_CLIENTS: usize = 64;
pub const MAX_DEVICES: usize = 256;
pub const MAX_PROFILES: usize = 64;
pub const MAX_RULES_PER_PROFILE: usize = 512;
pub const MAX_DESTINATIONS: usize = 64;
pub const MAX_LABEL_LEN: usize = 128;
pub const MAX_TOKEN_LEN: usize = 256;
pub const MAX_NAME_LEN: usize = 253;
/// Bound on both the configured HTTP rule path and its canonical form.
pub const MAX_PATH_LEN: usize = 2048;
pub const MAX_REASON_LEN: usize = 256;
pub const MAX_TIMEZONE_LEN: usize = 64;
/// Bounds applied only to a carried controller policy. They mirror the DNS
/// worker's validated bounds; the shared managed-map cap is used directly.
pub const MAX_ID_LEN: usize = 64;
pub const MAX_PERSON_RULES: usize = MAX_DEVICES;
pub const MAX_RULES_PER_PERSON: usize = MAX_RULES_PER_PROFILE;
pub const MAX_EXCEPTIONS: usize = 64;
pub const MAX_RULES_PER_EXCEPTION: usize = MAX_RULES_PER_PROFILE;
pub const MAX_CONNECTIONS: usize = 4096;
pub const MAX_HEADER_BYTES: usize = 1024 * 1024;
pub const MIN_HEADER_BYTES: usize = 8192;
pub const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_TIMEOUT_SECS: u64 = 300;
pub const MAX_TUNNEL_IDLE_SECS: u64 = 3600;

/// Unprivileged, high loopback port. No household deployment is implied.
pub const DEFAULT_BIND_ADDRESS: &str = "127.0.0.1";
pub const DEFAULT_BIND_PORT: u16 = 15_354;
const HEARTBEAT_TTL_SECS: u64 = 90;
const EVENT_RETENTION_SECS: u64 = 24 * 60 * 60;

/// Canonicalise IPv4-mapped IPv6 (`::ffff:a.b.c.d`) to IPv4. Native IPv6
/// loopback and deprecated compatible addresses stay IPv6.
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

fn default_bind_address() -> String {
    DEFAULT_BIND_ADDRESS.to_owned()
}
fn default_bind_port() -> u16 {
    DEFAULT_BIND_PORT
}
fn default_true() -> bool {
    true
}
fn default_personal_computer() -> DeviceKind {
    DeviceKind::PersonalComputer
}
fn default_timezone() -> String {
    "UTC".to_owned()
}
fn default_stale_secs() -> u64 {
    24 * 60 * 60
}
fn default_device_profile() -> String {
    "restricted".to_owned()
}
fn default_profiles() -> BTreeMap<String, Vec<RuleSpec>> {
    let mut profiles = BTreeMap::new();
    profiles.insert(
        "restricted".to_owned(),
        vec![RuleSpec {
            effect: Effect::Deny,
            matcher: MatchSpec::Suffix {
                value: "example".to_owned(),
            },
            reason: None,
        }],
    );
    profiles
}
fn default_capabilities() -> BTreeSet<Capability> {
    [Capability::DomainFiltering, Capability::UrlFiltering]
        .into_iter()
        .collect()
}

/// Explicit listener settings. The default is a high loopback port; a
/// non-loopback bind needs an explicit opt-in and is never public.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BindConfig {
    #[serde(default = "default_bind_address")]
    pub address: String,
    #[serde(default = "default_bind_port")]
    pub port: u16,
    #[serde(default)]
    pub allow_non_loopback: bool,
    /// Explicit container ingress only: central credentials, verified TLS and
    /// public-only web egress without destination overrides are mandatory.
    #[serde(default, skip_serializing_if = "is_false")]
    pub allow_wildcard: bool,
}

fn is_false(value: &bool) -> bool {
    !value
}

impl Default for BindConfig {
    fn default() -> Self {
        Self {
            address: default_bind_address(),
            port: default_bind_port(),
            allow_non_loopback: false,
            allow_wildcard: false,
        }
    }
}

impl BindConfig {
    pub fn configured_addr(&self) -> SocketAddr {
        // Validated by Config::validate before any bind.
        SocketAddr::new(
            IpAddr::from_str(&self.address).expect("validated bind address"),
            self.port,
        )
    }
}

/// A rule as written in worker config. Host/suffix variants keep the original
/// domain syntax. HTTP path variants are host-scoped and accepted only as bare
/// canonical paths; the adapter supplies the request path in the same byte
/// form at evaluation time. There is no external list parser or category feed.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuleSpec {
    pub effect: Effect,
    #[serde(rename = "match")]
    pub matcher: MatchSpec,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum MatchSpec {
    Any,
    Exact { value: String },
    Suffix { value: String },
    HttpPathExact { host: String, path: String },
    HttpPathPrefix { host: String, path: String },
}

/// A device is selected by the credential that authenticated. Source IPs are
/// deliberately not part of this record: an address is weak association and
/// never identifies a person or a current session.
#[derive(Clone, Debug, Deserialize, Serialize)]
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
    #[serde(default = "default_capabilities")]
    pub capabilities: BTreeSet<Capability>,
}

/// A static proxy client. `token` is bootstrap-only secret material; the
/// configuration file must be private. `profile`, when present, is an
/// explicit static profile mapping and never an inferred "adult" selector.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientConfig {
    pub id: String,
    #[serde(default)]
    pub label: Option<String>,
    pub token: String,
    pub device_id: String,
    #[serde(default)]
    pub profile: Option<String>,
}

impl fmt::Debug for ClientConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientConfig")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("token", &"<redacted>")
            .field("device_id", &self.device_id)
            .field("profile", &self.profile)
            .finish()
    }
}

/// One explicitly approved destination. A `pin` is a narrow loopback
/// exception for local tests or explicitly approved private services; it is
/// not a global "allow private". Without a pin, only a domain may be dialled
/// and every resolved address is checked.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DestinationConfig {
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub pin: Option<String>,
}

/// Bounded resource settings. Timeouts and the idle budget bound a tunnel
/// even where a hard byte cap would be awkward for an opaque TLS stream.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LimitsConfig {
    #[serde(default = "default_max_connections")]
    pub max_connections: usize,
    #[serde(default = "default_max_header_bytes")]
    pub max_header_bytes: usize,
    #[serde(default = "default_max_body_bytes")]
    pub max_body_bytes: usize,
    #[serde(default = "default_connect_timeout_ms")]
    pub connect_timeout_ms: u64,
    #[serde(default = "default_request_timeout_secs")]
    pub request_timeout_secs: u64,
    #[serde(default = "default_tunnel_idle_secs")]
    pub tunnel_idle_secs: u64,
}

fn default_max_connections() -> usize {
    128
}
fn default_max_header_bytes() -> usize {
    16 * 1024
}
fn default_max_body_bytes() -> usize {
    1024 * 1024
}
fn default_connect_timeout_ms() -> u64 {
    3000
}
fn default_request_timeout_secs() -> u64 {
    30
}
fn default_tunnel_idle_secs() -> u64 {
    60
}

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            max_connections: default_max_connections(),
            max_header_bytes: default_max_header_bytes(),
            max_body_bytes: default_max_body_bytes(),
            connect_timeout_ms: default_connect_timeout_ms(),
            request_timeout_secs: default_request_timeout_secs(),
            tunnel_idle_secs: default_tunnel_idle_secs(),
        }
    }
}

/// Central mode carries no bootstrap secrets and requires a live authority
/// dependency at startup. Omitted values preserve existing bootstrap configs.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ClientAuthentication {
    #[default]
    Bootstrap,
    Central,
}

/// Socket eligibility only: authentication and parental policy still run first.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EgressMode {
    #[default]
    Pinned,
    PublicWeb,
}

/// Complete, validated worker configuration.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub household_id: String,
    pub policy_revision: u64,
    #[serde(default = "default_timezone")]
    pub timezone: String,
    #[serde(default = "default_stale_secs")]
    pub stale_after_secs: u64,
    #[serde(default)]
    pub bind: BindConfig,
    #[serde(default)]
    pub limits: LimitsConfig,
    #[serde(default)]
    pub clients: Vec<ClientConfig>,
    #[serde(default)]
    pub client_auth: ClientAuthentication,
    /// Encryption of the client-to-proxy connection, separate from inspection.
    #[serde(default)]
    pub transport_tls: Option<crate::ingress_tls::ListenerTlsConfig>,
    #[serde(default)]
    pub egress_mode: EgressMode,
    /// Explicit home resolver. Omission preserves the system-resolver path.
    #[serde(default)]
    pub dns_server: Option<SocketAddr>,
    #[serde(default)]
    pub devices: Vec<DeviceConfig>,
    #[serde(default = "default_profiles")]
    pub profiles: BTreeMap<String, Vec<RuleSpec>>,
    #[serde(default = "default_device_profile")]
    pub default_device_profile: String,
    #[serde(default)]
    pub destinations: Vec<DestinationConfig>,
    /// OPTIONAL HTTPS inspection. Off by default; never widens a destination.
    #[serde(default)]
    pub inspection: InspectionConfig,
    /// OPTIONAL server-managed device-layer profile selection. `None` keeps the
    /// previous local device-default semantics and canonical policy bytes.
    /// `Some` is carried into the built policy losslessly; the shared engine,
    /// not this worker, applies the selector at the device rule layer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_profile_assignments: Option<DeviceProfileAssignments>,
    /// OPTIONAL controller-published typed policy. `None` preserves the exact
    /// previous local-only semantics, canonical bytes and 64 KiB config bound.
    /// `Some` is the single policy authority: `policy_at` returns it verbatim,
    /// including its original `published_at`, so a restart can never freshen a
    /// stale policy. There is no dynamic pull, delivery or applied claim here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_policy: Option<Policy>,
    /// Only a trusted embedding application can supply its already saved home
    /// settings. This is not a second file/wire policy authority.
    #[serde(skip)]
    saved_policy: Option<Policy>,
}

impl Config {
    /// Resolve through the selected home DNS without host-file or public
    /// fallback. The maintained connector still validates every returned IP.
    pub fn build_resolver(&self) -> Result<rama::dns::client::HickoryDnsResolver> {
        self.validate()?;
        let Some(endpoint) = self.dns_server else {
            return rama::dns::client::HickoryDnsResolver::try_new_system()
                .map_err(|_| anyhow::anyhow!("system resolver initialization failed"));
        };
        use rama::dns::client::hickory::{
            default_resolver_opts,
            resolver::config::{ConnectionConfig, NameServerConfig, ResolveHosts, ResolverConfig},
        };
        let mut udp = ConnectionConfig::udp();
        udp.port = endpoint.port();
        let mut tcp = ConnectionConfig::tcp();
        tcp.port = endpoint.port();
        let server = NameServerConfig::new(endpoint.ip(), true, vec![udp, tcp]);
        let mut options = default_resolver_opts();
        options.use_hosts_file = ResolveHosts::Never;
        rama::dns::client::HickoryDnsResolver::builder()
            .with_config(ResolverConfig::from_parts(None, Vec::new(), vec![server]))
            .with_options(options)
            .try_build()
            .map_err(|_| anyhow::anyhow!("home DNS resolver initialization failed"))
    }
    /// Carry complete saved home settings without inventing a publication or
    /// altering their lifetime. Existing published-policy input stays strict.
    pub fn with_saved_policy(mut self, policy: Policy) -> Result<Self> {
        if self.published_policy.is_some() {
            bail!("saved settings cannot replace a published policy");
        }
        self.saved_policy = Some(policy);
        self.validate()?;
        Ok(self)
    }

    fn carried_policy(&self) -> Option<&Policy> {
        self.saved_policy
            .as_ref()
            .or(self.published_policy.as_ref())
    }
    /// Read, size-bound and validate a private configuration file. On Unix a
    /// file carrying client tokens must not be group/world readable.
    pub fn load(path: &Path) -> Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(path)?.permissions().mode();
            if mode & 0o077 != 0 {
                bail!("configuration contains client credentials and must be mode 0600");
            }
        }
        let file = File::open(path)?;
        let mut bytes = Vec::new();
        let read = file
            .take(MAX_OUTER_CONFIG_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        if read > MAX_OUTER_CONFIG_BYTES {
            bail!("configuration exceeds {MAX_OUTER_CONFIG_BYTES} bytes");
        }
        Self::parse(&bytes)
    }

    /// Parse and validate an in-memory JSON document.
    ///
    /// The raw document may be up to `MAX_OUTER_CONFIG_BYTES`. A config without
    /// a published policy keeps the exact old 64 KiB bound. With a published
    /// policy, the canonical serialized policy and the local config with the
    /// policy removed are each bounded to 64 KiB separately; the raw outer
    /// document (including whitespace and key overhead) is still bounded to
    /// 128 KiB, so both halves at their maximum together are rejected.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > MAX_OUTER_CONFIG_BYTES {
            bail!(
                "configuration is {} bytes; limit is {MAX_OUTER_CONFIG_BYTES}",
                bytes.len()
            );
        }
        let config: Self = serde_json::from_slice(bytes)?;
        // One structural gate for both parsed and programmatic configs.
        config.validate()?;
        if config.published_policy.is_none() && bytes.len() > MAX_CONFIG_BYTES {
            bail!(
                "legacy configuration is {} bytes; limit is {MAX_CONFIG_BYTES}",
                bytes.len()
            );
        }
        Ok(config)
    }

    /// Re-check every bound. Safe to call again after programmatic mutation.
    pub fn validate(&self) -> Result<()> {
        let household = HouseholdId::from_str(&self.household_id)
            .map_err(|_| anyhow::anyhow!("household_id is not a UUID"))?;
        if self.policy_revision == 0 {
            bail!("policy_revision must be greater than zero");
        }
        if self.timezone.is_empty() || self.timezone.len() > MAX_TIMEZONE_LEN {
            bail!("timezone must be 1..={MAX_TIMEZONE_LEN} characters");
        }
        if self.stale_after_secs > 30 * 24 * 60 * 60
            || (self.stale_after_secs == 0 && self.published_policy.is_some())
        {
            bail!("published policies require a bounded lifetime; local configuration may persist");
        }

        // A carried policy is the single authority. It is validated as a whole
        // before any local rule is built, and the outer local fields may not
        // quietly describe a different policy (a second authority).
        if self.saved_policy.is_some() && self.published_policy.is_some() {
            bail!("only one saved or published policy authority is allowed");
        }
        if let Some(policy) = self.carried_policy() {
            validate_carried_policy(policy, self.saved_policy.is_some())?;
            if policy.household_id != household {
                bail!("published_policy household_id differs from the config");
            }
            if policy.revision != self.policy_revision {
                bail!("published_policy revision differs from the config");
            }
            if policy.timezone != self.timezone {
                bail!("published_policy timezone differs from the config");
            }
            if policy.stale_after_secs != self.stale_after_secs {
                bail!("published_policy stale_after_secs differs from the config");
            }
            // Retention and default effect belong to the carried authority;
            // never substitute the previous local builder's constants.
            // There is no local baseline field and no capability field on the
            // shared Policy, so those two comparisons are vacuous here. The
            // conservative boundary is that no local rule-bearing data remains:
            // every local profile must have an empty rule list.
            if self.profiles.values().any(|rules| !rules.is_empty()) {
                bail!("published_policy is the sole authority: local profiles must be empty");
            }
            // A duplicate explicit map is allowed only when it is byte-equal to
            // the carried one. There is no merge and no inferred identity.
            if let Some(local) = &self.device_profile_assignments {
                if policy.device_profile_assignments.as_ref() != Some(local) {
                    bail!("device_profile_assignments conflicts with the carried policy");
                }
            }
        }

        let bind_ip = normalize_ip(
            IpAddr::from_str(&self.bind.address)
                .map_err(|_| anyhow::anyhow!("bind address must be an IP literal"))?,
        );
        // Port zero is the OS-assigned port used by in-process tests; an
        // explicitly chosen privileged port is never accepted.
        if self.bind.port != 0 && self.bind.port < 1024 {
            bail!("bind port must be 1024 or higher; privileged ports are not used");
        }
        if !bind_ip.is_loopback() {
            if !self.bind.allow_non_loopback {
                bail!("non-loopback bind requires bind.allow_non_loopback = true");
            }
            if bind_ip.is_unspecified() {
                if !self.bind.allow_wildcard
                    || self.client_auth != ClientAuthentication::Central
                    || self.transport_tls.is_none()
                    || self.egress_mode != EgressMode::PublicWeb
                    || !self.destinations.is_empty()
                {
                    bail!("container wildcard ingress requires explicit opt-in, central TLS and public-only web egress");
                }
            } else if is_public_address(bind_ip) {
                bail!("a public bind address is never allowed");
            }
        }

        self.validate_limits()?;
        if self.dns_server.is_some_and(|endpoint| {
            endpoint.port() == 0 || endpoint.ip().is_unspecified() || endpoint.ip().is_multicast()
        }) {
            bail!("home DNS must be a concrete unicast IP and nonzero port");
        }
        if self.egress_mode == EgressMode::PublicWeb
            && self.client_auth != ClientAuthentication::Central
        {
            bail!("public web access requires centrally managed client authentication");
        }
        if let Some(tls) = &self.transport_tls {
            tls.validate()?;
        }
        if self.client_auth == ClientAuthentication::Central
            && !bind_ip.is_loopback()
            && self.transport_tls.is_none()
        {
            bail!("centrally managed clients require TLS on a non-loopback listener");
        }

        if self.profiles.is_empty() || self.profiles.len() > MAX_PROFILES {
            bail!("profiles must contain 1..={MAX_PROFILES} entries");
        }
        for (profile, rules) in &self.profiles {
            if profile.is_empty() || profile.len() > MAX_LABEL_LEN {
                bail!("profile name must be 1..={MAX_LABEL_LEN} characters");
            }
            if rules.len() > MAX_RULES_PER_PROFILE {
                bail!("profile {profile} exceeds {MAX_RULES_PER_PROFILE} rules");
            }
            for rule in rules {
                match &rule.matcher {
                    MatchSpec::Any => {}
                    MatchSpec::Exact { value } | MatchSpec::Suffix { value } => {
                        if value.is_empty() || value.len() > MAX_NAME_LEN {
                            bail!("rule value must be 1..={MAX_NAME_LEN} characters");
                        }
                    }
                    MatchSpec::HttpPathExact { host, path }
                    | MatchSpec::HttpPathPrefix { host, path } => {
                        map_rule_host(host)?;
                        map_rule_path(path)?;
                    }
                }
                if let Some(reason) = &rule.reason {
                    if reason.len() > MAX_REASON_LEN {
                        bail!("rule reason exceeds {MAX_REASON_LEN} characters");
                    }
                }
            }
        }
        if self.default_device_profile.is_empty()
            || self.default_device_profile.len() > MAX_LABEL_LEN
            || (self.effective_device_profile_assignments().is_none()
                && !self.known_profile(&self.default_device_profile))
        {
            bail!("default_device_profile is invalid or not defined");
        }

        if self.devices.is_empty() || self.devices.len() > MAX_DEVICES {
            bail!("devices must contain 1..={MAX_DEVICES} entries");
        }
        let mut device_ids = BTreeSet::new();
        for device in &self.devices {
            let id = DeviceId::from_str(&device.id)
                .map_err(|_| anyhow::anyhow!("device id '{}' is not a UUID", device.id))?;
            if !device_ids.insert(id) {
                bail!("duplicate device id {}", device.id);
            }
            if device.default_profile.is_empty()
                || device.default_profile.len() > MAX_LABEL_LEN
                || (self.effective_device_profile_assignments().is_none()
                    && !self.known_profile(&device.default_profile))
            {
                bail!("device {} uses an undefined profile", device.id);
            }
            if let Some(label) = &device.label {
                if label.len() > MAX_LABEL_LEN {
                    bail!("device label exceeds {MAX_LABEL_LEN} characters");
                }
            }
        }

        match self.client_auth {
            ClientAuthentication::Bootstrap
                if self.clients.is_empty() || self.clients.len() > MAX_CLIENTS =>
            {
                bail!("clients must contain 1..={MAX_CLIENTS} entries");
            }
            ClientAuthentication::Central if !self.clients.is_empty() => {
                bail!("central authentication must not carry bootstrap clients");
            }
            _ => {}
        }
        let mut client_ids = BTreeSet::new();
        let mut inspection_client_ids = BTreeSet::new();
        let mut tokens = BTreeSet::new();
        for client in &self.clients {
            let id = Uuid::parse_str(&client.id)
                .map_err(|_| anyhow::anyhow!("client id '{}' is not a UUID", client.id))?;
            if !client_ids.insert(id) {
                bail!("duplicate client id {}", client.id);
            }
            inspection_client_ids.insert(client.id.clone());
            // Static bootstrap tokens are high-entropy secrets. A 1-byte
            // token invites trial-and-error even behind a loopback listener.
            if client.token.len() < 32 || client.token.len() > MAX_TOKEN_LEN {
                bail!("client token must be 32..={MAX_TOKEN_LEN} characters");
            }
            if !tokens.insert(&client.token) {
                bail!("client tokens must be unique");
            }
            if let Some(label) = &client.label {
                if label.len() > MAX_LABEL_LEN {
                    bail!("client label exceeds {MAX_LABEL_LEN} characters");
                }
            }
            let device_id = DeviceId::from_str(&client.device_id)
                .map_err(|_| anyhow::anyhow!("client device id is not a UUID"))?;
            if !device_ids.contains(&device_id) {
                bail!("client {} refers to an undefined device", client.id);
            }
            if let Some(profile) = &client.profile {
                if profile.is_empty()
                    || profile.len() > MAX_LABEL_LEN
                    || (self.effective_device_profile_assignments().is_none()
                        && !self.known_profile(profile))
                {
                    bail!("client {} uses an invalid or undefined profile", client.id);
                }
            }
        }

        if self.destinations.len() > MAX_DESTINATIONS {
            bail!("at most {MAX_DESTINATIONS} destinations are allowed");
        }
        let mut seen = BTreeSet::new();
        let mut approved = Vec::new();
        for destination in &self.destinations {
            let host = canonical_host(&destination.host);
            if host.is_empty() || host.len() > MAX_NAME_LEN {
                bail!("destination host must be 1..={MAX_NAME_LEN} characters");
            }
            if destination.port == 0 {
                bail!("destination port must be nonzero");
            }
            if !seen.insert((host.clone(), destination.port)) {
                bail!("duplicate destination {host}:{}", destination.port);
            }
            approved.push((host.clone(), destination.port));
            match &destination.pin {
                Some(pin) => {
                    let addr = SocketAddr::from_str(pin)
                        .map_err(|_| anyhow::anyhow!("destination pin must be IP:port"))?;
                    if !normalize_ip(addr.ip()).is_loopback() {
                        bail!("a destination pin must be a loopback socket");
                    }
                    if addr.port() != destination.port || addr.port() == 0 {
                        bail!("destination pin port must equal the approved port");
                    }
                    // An IP literal is only ever dialled through an explicit
                    // narrow pin; there is no implicit literal allowlist.
                }
                None => {
                    if IpAddr::from_str(&host).is_ok() {
                        bail!("an IP literal destination requires an explicit loopback pin");
                    }
                }
            }
        }

        // Validate the complete household policy map, including bindings for
        // devices served by another worker. Server publication validates UUIDs
        // against household inventory; this worker never creates identities
        // from extra map entries. An unknown local source uses the declared
        // restrictive fallback through the shared selector.
        if self.effective_device_profile_assignments().is_some() {
            self.policy(DateTime::<Utc>::UNIX_EPOCH)
                .validate_device_profile_assignments()
                .map_err(|msg| anyhow::anyhow!("device_profile_assignments: {msg}"))?;
        }

        // Inspection exceptions may only opt an already approved destination
        // out of inspection; they can never introduce one.
        self.inspection
            .validate_with_devices(&inspection_client_ids, &device_ids, &approved)?;

        if let Some(policy) = self.carried_policy() {
            enforce_serialized_budget(policy, MAX_CONFIG_BYTES)?;
            enforce_serialized_budget(
                &ConfigBudget {
                    config: self,
                    include_policy: false,
                },
                MAX_CONFIG_BYTES,
            )?;
            enforce_serialized_budget(
                &ConfigBudget {
                    config: self,
                    include_policy: true,
                },
                MAX_OUTER_CONFIG_BYTES,
            )?;
        }
        Ok(())
    }

    /// A profile name is known in the local templates for a legacy config, or
    /// in the carried policy when one is present. A managed map bypasses only
    /// this membership check, never the bounded name syntax.
    fn effective_device_profile_assignments(&self) -> Option<&DeviceProfileAssignments> {
        self.carried_policy()
            .map_or(self.device_profile_assignments.as_ref(), |policy| {
                policy.device_profile_assignments.as_ref()
            })
    }

    fn known_profile(&self, name: &str) -> bool {
        match self.carried_policy() {
            Some(policy) => policy.device_profiles.contains_key(name),
            None => self.profiles.contains_key(name),
        }
    }

    fn validate_limits(&self) -> Result<()> {
        let l = self.limits;
        if l.max_connections == 0 || l.max_connections > MAX_CONNECTIONS {
            bail!("limits.max_connections is out of range");
        }
        if l.max_header_bytes < MIN_HEADER_BYTES || l.max_header_bytes > MAX_HEADER_BYTES {
            bail!("limits.max_header_bytes is out of range");
        }
        if l.max_body_bytes == 0 || l.max_body_bytes > MAX_BODY_BYTES {
            bail!("limits.max_body_bytes is out of range");
        }
        if l.connect_timeout_ms == 0 || l.connect_timeout_ms > MAX_TIMEOUT_SECS * 1000 {
            bail!("limits.connect_timeout_ms is out of range");
        }
        if l.request_timeout_secs == 0 || l.request_timeout_secs > MAX_TIMEOUT_SECS {
            bail!("limits.request_timeout_secs is out of range");
        }
        if l.tunnel_idle_secs == 0 || l.tunnel_idle_secs > MAX_TUNNEL_IDLE_SECS {
            bail!("limits.tunnel_idle_secs is out of range");
        }
        Ok(())
    }

    /// Build the fail-closed policy consumed by the evaluator. With no carried
    /// policy this is the previous local-only build; with one it delegates to
    /// `policy_at` and never freshens the carried publication time.
    pub fn policy(&self, now: DateTime<Utc>) -> Policy {
        self.policy_at(now)
    }

    /// Return the exact policy consumed by the shared evaluator. `None` builds
    /// the previous local policy with `now` as its publication time. `Some`
    /// returns the carried policy verbatim (a clone), including its original
    /// `published_at`, so a restart or reload can never make a stale policy look
    /// freshly published. There is no dynamic pull, delivery or applied claim.
    pub fn policy_at(&self, now: DateTime<Utc>) -> Policy {
        if let Some(policy) = self.carried_policy() {
            return policy.clone();
        }
        let device_profiles = self
            .profiles
            .iter()
            .map(|(profile, rules)| {
                let built = rules
                    .iter()
                    .enumerate()
                    .map(|(index, rule)| {
                        let matcher = match &rule.matcher {
                            MatchSpec::Any => RuleMatcher::Any,
                            MatchSpec::Exact { value } => {
                                RuleMatcher::HostExact(value.to_ascii_lowercase())
                            }
                            MatchSpec::Suffix { value } => {
                                RuleMatcher::DomainSuffix(value.to_ascii_lowercase())
                            }
                            MatchSpec::HttpPathExact { host, path } => RuleMatcher::HttpPathExact {
                                host: map_rule_host(host).expect("host validated"),
                                path: map_rule_path(path).expect("path validated"),
                            },
                            MatchSpec::HttpPathPrefix { host, path } => {
                                RuleMatcher::HttpPathPrefix {
                                    host: map_rule_host(host).expect("host validated"),
                                    path: map_rule_path(path).expect("path validated"),
                                }
                            }
                        };
                        Rule {
                            id: format!("{profile}-{index}"),
                            effect: rule.effect,
                            matcher,
                            schedule: None,
                            reason: rule
                                .reason
                                .clone()
                                .unwrap_or_else(|| format!("{profile} rule {index}")),
                        }
                    })
                    .collect();
                (profile.clone(), built)
            })
            .collect();
        Policy {
            household_id: HouseholdId::from_str(&self.household_id)
                .expect("household_id validated"),
            revision: self.policy_revision,
            baseline: Vec::new(),
            device_profiles,
            person_rules: BTreeMap::new(),
            exceptions: Vec::new(),
            default_effect: Effect::Deny,
            timezone: self.timezone.clone(),
            stale_after_secs: self.stale_after_secs,
            event_retention_secs: EVENT_RETENTION_SECS,
            published_at: now,
            // Lossless carry. The shared engine reads this same selector at the
            // device rule layer, so no parallel map is built here and the local
            // device defaults remain untouched as the pre-existing behaviour.
            device_profile_assignments: self.device_profile_assignments.clone(),
        }
    }

    /// Device selected for an authenticated client. An explicit static
    /// `profile` is the only override, and it is config-driven, not inferred.
    pub fn device_for(&self, client: &ClientConfig) -> Device {
        let configured = self
            .devices
            .iter()
            .find(|device| device.id == client.device_id)
            .expect("client device validated");
        let profile = client
            .profile
            .clone()
            .unwrap_or_else(|| configured.default_profile.clone());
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
            default_profile: profile,
            capabilities: configured.capabilities.clone(),
        }
    }

    pub fn bind_addr(&self) -> SocketAddr {
        self.bind.configured_addr()
    }

    pub fn limits(&self) -> LimitsConfig {
        self.limits
    }

    pub fn heartbeat_ttl_secs() -> u64 {
        HEARTBEAT_TTL_SECS
    }
}

/// Lowercase, dot-stripped form used for exact destination approvals.
pub fn canonical_host(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// Canonical host for an HTTP path rule. A host is required; scheme,
/// authority, delimiters, escapes and whitespace are refused rather than
/// guessed at. The result uses the same ASCII-case/trailing-dot form as the
/// policy host matchers.
pub fn map_rule_host(host: &str) -> Result<String> {
    let host = canonical_host(host);
    if host.is_empty() || host.len() > MAX_NAME_LEN {
        bail!("rule host must be 1..={MAX_NAME_LEN} bytes");
    }
    if host.bytes().any(|b| {
        b.is_ascii_control()
            || b.is_ascii_whitespace()
            || matches!(b, b'/' | b'\\' | b'?' | b'#' | b'@' | b':' | b'%')
    }) {
        bail!("rule host contains a forbidden byte");
    }
    if host.split('.').any(|label| {
        label.is_empty()
            || label.len() > 63
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || label.starts_with('-')
            || label.ends_with('-')
    }) {
        bail!("rule host is not a valid domain name");
    }
    Ok(host)
}

/// Canonicalise a configured HTTP rule path into the exact bytes the matcher
/// compares.
///
/// The value must be a bare absolute path: one leading `/`, no scheme,
/// authority, query, fragment, backslash, whitespace or control byte. It is
/// then run through the maintained URI canonicalizer on a synthetic origin,
/// so unreserved escapes are decoded, remaining escapes get uppercase hex,
/// and dot segments collapse. That is the same byte form the proxy adapter
/// supplies for a request path, so no hand-built decoder is involved.
///
/// Delimiter escapes that an origin could decode differently (`%2F` slash,
/// `%5C` backslash, `%3F` query, `%23` fragment, `%2E` encoded dot, `%25` percent for
/// double-decoding) are rejected. A conservative refusal is preferred to a
/// rule that could silently mean something else downstream.
pub fn map_rule_path(path: &str) -> Result<String> {
    if path.is_empty() || path.len() > MAX_PATH_LEN {
        bail!("rule path must be 1..={MAX_PATH_LEN} bytes");
    }
    if !path.starts_with('/') || path.starts_with("//") {
        bail!("rule path must be an absolute path with one leading slash");
    }
    if path.contains('?') || path.contains('#') {
        bail!("rule path must not contain a scheme, authority, query or fragment");
    }
    if path
        .bytes()
        .any(|b| b == b'\\' || b.is_ascii_control() || b.is_ascii_whitespace())
    {
        bail!("rule path contains a forbidden byte");
    }

    // Detect encoded dots before canonicalization decodes unreserved bytes.
    // An origin may treat encoded dot segments differently from RFC syntax
    // normalization, so do not authorize a different forwarded path that way.
    let encoded_upper = path.to_ascii_uppercase();
    if ["%2F", "%5C", "%3F", "%23", "%25", "%2E"]
        .iter()
        .any(|escape| encoded_upper.contains(escape))
    {
        bail!("rule path uses an ambiguous encoded delimiter or dot");
    }
    let synthetic = format!("http://vantyr.invalid{path}");
    let parsed = Uri::parse_strict(synthetic)
        .map_err(|err| anyhow::anyhow!("rule path is not a valid path: {err}"))?;
    let canonical = parsed
        .canonicalize()
        .path()
        .map(|p| p.as_encoded_str().into_owned())
        .ok_or_else(|| anyhow::anyhow!("rule path has no canonical path"))?;
    if canonical.is_empty() || canonical.len() > MAX_PATH_LEN || !canonical.starts_with('/') {
        bail!("canonical rule path is out of bounds");
    }
    if rama::net::uri::util::percent_encoding::percent_decode_str(&canonical)
        .any(|byte| byte.is_ascii_control())
    {
        bail!("rule path contains an encoded control byte");
    }
    let upper = canonical.to_ascii_uppercase();
    for escape in ["%2F", "%5C", "%3F", "%23", "%25"] {
        if upper.contains(escape) {
            bail!("rule path uses an ambiguous encoded delimiter ({escape})");
        }
    }
    Ok(canonical)
}

/// Conservative public-address check. Private, loopback, link-local,
/// unspecified and documentation ranges are the only private bind addresses
/// accepted in a lab container.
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
            let first = v6.segments()[0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                || (first & 0xfe00) == 0xfc00
                || (first & 0xffc0) == 0xfe80)
        }
    }
}

// Bounded JSON measurement uses the maintained serde serializer.
struct SizeBudget {
    remaining: usize,
}
impl std::io::Write for SizeBudget {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > self.remaining {
            return Err(std::io::Error::other("configuration byte budget exceeded"));
        }
        self.remaining -= bytes.len();
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
fn enforce_serialized_budget(value: &impl Serialize, limit: usize) -> Result<()> {
    serde_json::to_writer(SizeBudget { remaining: limit }, value)
        .map_err(|_| anyhow::anyhow!("configuration exceeds its canonical byte budget"))
}

// Private borrowed views write only into SizeBudget, which retains no bytes.
// Config/ClientConfig remain non-Serialize, preventing accidental credential
// responses/logging. Keep this inventory aligned with local Config fields.
struct ClientBudget<'a>(&'a ClientConfig);
impl Serialize for ClientBudget<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.0.id)?;
        map.serialize_entry("label", &self.0.label)?;
        map.serialize_entry("token", &self.0.token)?;
        map.serialize_entry("device_id", &self.0.device_id)?;
        map.serialize_entry("profile", &self.0.profile)?;
        map.end()
    }
}
struct ClientsBudget<'a>(&'a [ClientConfig]);
impl Serialize for ClientsBudget<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut sequence = serializer.serialize_seq(Some(self.0.len()))?;
        for client in self.0 {
            sequence.serialize_element(&ClientBudget(client))?;
        }
        sequence.end()
    }
}
struct ConfigBudget<'a> {
    config: &'a Config,
    include_policy: bool,
}
impl Serialize for ConfigBudget<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let c = self.config;
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("household_id", &c.household_id)?;
        map.serialize_entry("policy_revision", &c.policy_revision)?;
        map.serialize_entry("timezone", &c.timezone)?;
        map.serialize_entry("stale_after_secs", &c.stale_after_secs)?;
        map.serialize_entry("bind", &c.bind)?;
        map.serialize_entry("limits", &c.limits)?;
        map.serialize_entry("clients", &ClientsBudget(&c.clients))?;
        if c.client_auth != ClientAuthentication::Bootstrap {
            map.serialize_entry("client_auth", &c.client_auth)?;
        }
        if let Some(tls) = &c.transport_tls {
            map.serialize_entry("transport_tls", tls)?;
        }
        if c.egress_mode != EgressMode::Pinned {
            map.serialize_entry("egress_mode", &c.egress_mode)?;
        }
        if let Some(endpoint) = c.dns_server {
            map.serialize_entry("dns_server", &endpoint)?;
        }
        map.serialize_entry("devices", &c.devices)?;
        map.serialize_entry("profiles", &c.profiles)?;
        map.serialize_entry("default_device_profile", &c.default_device_profile)?;
        map.serialize_entry("destinations", &c.destinations)?;
        map.serialize_entry("inspection", &c.inspection)?;
        if let Some(assignments) = &c.device_profile_assignments {
            map.serialize_entry("device_profile_assignments", assignments)?;
        }
        if self.include_policy {
            if let Some(policy) = &c.published_policy {
                map.serialize_entry("published_policy", policy)?;
            }
            if let Some(policy) = &c.saved_policy {
                map.serialize_entry("saved_policy", policy)?;
            }
        }
        map.end()
    }
}

/// Validate a carried controller policy without rewriting any of its bytes.
/// Only shape, bounds and time ordering are checked: the mere presence of a
/// person rule, exception or approver is never an identity or authority claim.
/// The shared HTTP helpers are used directly, so canonical bytes are required
/// and export secret-marker restrictions are deliberately NOT applied here.
fn validate_carried_policy(policy: &Policy, saved_home: bool) -> Result<()> {
    if policy.household_id.is_nil() {
        bail!("published_policy household_id is the nil UUID");
    }
    if policy.revision == 0 {
        bail!("published_policy revision must be greater than zero");
    }
    if policy.published_at > Utc::now() + chrono::Duration::seconds(60) {
        bail!("published_policy published_at exceeds the permitted 60-second skew");
    }
    let max_retention = vantyr_network_policy::store::MAX_NETWORK_EVENT_RETENTION_SECS;
    if !(1..=max_retention).contains(&policy.event_retention_secs) {
        bail!("published_policy event_retention_secs is out of range");
    }
    if policy.timezone.is_empty()
        || policy.timezone.len() > MAX_TIMEZONE_LEN
        || !vantyr_network_policy::eval::is_valid_timezone(&policy.timezone)
    {
        bail!("published_policy timezone is out of bounds");
    }
    if (!saved_home && policy.stale_after_secs == 0) || policy.stale_after_secs > 30 * 24 * 60 * 60
    {
        bail!("published_policy stale_after_secs is out of range");
    }

    let mut seen_ids = BTreeSet::new();
    if policy.baseline.len() > MAX_RULES_PER_PROFILE {
        bail!("published_policy baseline exceeds {MAX_RULES_PER_PROFILE} rules");
    }
    for rule in &policy.baseline {
        validate_carried_rule(rule, "baseline", true, &mut seen_ids)?;
    }

    if policy.device_profiles.is_empty() || policy.device_profiles.len() > MAX_PROFILES {
        bail!("published_policy profiles must contain 1..={MAX_PROFILES} entries");
    }
    for (profile, rules) in &policy.device_profiles {
        if profile.is_empty() || profile.len() > MAX_LABEL_LEN {
            bail!("published_policy profile name is out of bounds");
        }
        if rules.len() > MAX_RULES_PER_PROFILE {
            bail!("published_policy profile {profile} exceeds {MAX_RULES_PER_PROFILE} rules");
        }
        for rule in rules {
            validate_carried_rule(rule, profile, false, &mut seen_ids)?;
        }
    }

    if policy.person_rules.len() > MAX_PERSON_RULES {
        bail!("published_policy has too many person rule sets");
    }
    let mut seen_people = BTreeSet::new();
    for (person, rules) in &policy.person_rules {
        if person.is_nil() || !seen_people.insert(*person) {
            bail!("published_policy person key is nil or duplicated");
        }
        if rules.len() > MAX_RULES_PER_PERSON {
            bail!("published_policy person rules exceed {MAX_RULES_PER_PERSON}");
        }
        for rule in rules {
            validate_carried_rule(rule, "person", false, &mut seen_ids)?;
        }
    }

    if policy.exceptions.len() > MAX_EXCEPTIONS {
        bail!("published_policy has too many exceptions");
    }
    let mut seen_exceptions = BTreeSet::new();
    for (index, exception) in policy.exceptions.iter().enumerate() {
        validate_carried_exception(exception, index, &mut seen_ids, &mut seen_exceptions)?;
    }

    // The shared validator owns the managed-map cap, name syntax, non-nil
    // device ids, fallback existence and deny-only fallback rule check.
    policy
        .validate_device_profile_assignments()
        .map_err(|msg| anyhow::anyhow!("published_policy device_profile_assignments: {msg}"))?;
    Ok(())
}

fn validate_carried_rule(
    rule: &Rule,
    place: &str,
    deny_only: bool,
    seen_ids: &mut BTreeSet<String>,
) -> Result<()> {
    if rule.id.is_empty()
        || rule.id.len() > MAX_ID_LEN
        || rule.id.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        bail!("rule id in published_policy {place} must be 1..={MAX_ID_LEN} non-blank bytes");
    }
    if !seen_ids.insert(rule.id.clone()) {
        bail!("published_policy rule ids must be unique");
    }
    if rule.reason.len() > MAX_REASON_LEN || rule.reason.chars().any(char::is_control) {
        bail!("rule reason in published_policy {place} is unbounded or has control bytes");
    }
    match &rule.matcher {
        RuleMatcher::HostExact(value) | RuleMatcher::DomainSuffix(value) => {
            if value.is_empty()
                || value.len() > MAX_NAME_LEN
                || value.chars().any(|c| c.is_control() || c.is_whitespace())
            {
                bail!("rule value in published_policy {place} is out of bounds");
            }
        }
        RuleMatcher::Category(value) => {
            if value.is_empty() || value.len() > MAX_NAME_LEN {
                bail!("rule category in published_policy {place} is out of bounds");
            }
        }
        RuleMatcher::HttpPathExact { host, path } | RuleMatcher::HttpPathPrefix { host, path } => {
            validate_canonical_http_host(host)
                .map_err(|msg| anyhow::anyhow!("published_policy HTTP host in {place}: {msg}"))?;
            validate_canonical_http_path(path)
                .map_err(|msg| anyhow::anyhow!("published_policy HTTP path in {place}: {msg}"))?;
        }
        RuleMatcher::Any => {}
    }
    if let Some(schedule) = &rule.schedule {
        validate_carried_schedule(schedule, place)?;
    }
    if deny_only && rule.effect == Effect::Allow {
        bail!("published_policy baseline may only contain deny rules");
    }
    Ok(())
}

fn validate_carried_schedule(schedule: &Schedule, place: &str) -> Result<()> {
    if schedule.weekdays.is_empty() || schedule.weekdays.len() > 7 {
        bail!("published_policy {place} schedule needs 1..=7 weekdays");
    }
    let mut days = BTreeSet::new();
    for day in &schedule.weekdays {
        if *day > 6 || !days.insert(*day) {
            bail!("published_policy {place} schedule weekdays must be unique 0..=6");
        }
    }
    if schedule.start_minute > 1440 || schedule.end_minute > 1440 {
        bail!("published_policy {place} schedule minutes must be 0..=1440");
    }
    if schedule.timezone.is_empty()
        || schedule.timezone.len() > MAX_TIMEZONE_LEN
        || !vantyr_network_policy::eval::is_valid_timezone(&schedule.timezone)
        || schedule
            .timezone
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        bail!("published_policy {place} schedule timezone is unbounded or malformed");
    }
    Ok(())
}

fn validate_carried_exception(
    exception: &Exception,
    index: usize,
    seen_rule_ids: &mut BTreeSet<String>,
    seen_exceptions: &mut BTreeSet<String>,
) -> Result<()> {
    let place = format!("published_policy exception {index}");
    if exception.id.is_empty()
        || exception.id.len() > MAX_ID_LEN
        || exception
            .id
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        bail!("{place} id must be 1..={MAX_ID_LEN} non-blank bytes");
    }
    if !seen_exceptions.insert(exception.id.clone()) {
        bail!("published_policy exception ids must be unique");
    }
    if exception.approver.is_nil() {
        bail!("{place} approver must not be the nil UUID");
    }
    // A valid scope UUID is not an authority claim. The shared evaluator still
    // needs a verified session for Person scopes; this worker has no inventory.
    let scoped_id = match &exception.scope {
        ExceptionScope::Device(id) | ExceptionScope::Person(id) => *id,
        ExceptionScope::DeviceAction { device_id, .. } => *device_id,
    };
    if scoped_id.is_nil() {
        bail!("{place} scope must not name the nil UUID");
    }
    if exception.rules.len() > MAX_RULES_PER_EXCEPTION {
        bail!("{place} exceeds {MAX_RULES_PER_EXCEPTION} rules");
    }
    for rule in &exception.rules {
        validate_carried_rule(rule, &place, false, seen_rule_ids)?;
    }
    if exception.approved_at >= exception.expires_at {
        bail!("{place} expiry must be strictly after approval");
    }
    if let Some(revoked) = exception.revoked_at {
        if revoked < exception.approved_at {
            bail!("{place} revocation must not precede approval");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_web_saved_local_rules_keep_working_without_publication_renewal() {
        let mut value: serde_json::Value = serde_json::from_str(VALID).unwrap();
        value["stale_after_secs"] = serde_json::json!(0);
        value["profiles"]["restricted"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "effect":"allow", "match":{"type":"exact", "value":"allowed.example"}
            }));
        let config = Config::parse(&serde_json::to_vec(&value).unwrap()).unwrap();
        let now = Utc::now();
        let policy = config.policy(now);
        let device = config.device_for(&config.clients[0]);
        let decision = vantyr_network_policy::evaluate(
            &policy,
            &vantyr_network_policy::EvaluationContext {
                now: now + chrono::Duration::days(60),
                device: &device,
                session: None,
                assignments: &[],
                connections: &[],
                action: vantyr_network_policy::Action::HttpRequest {
                    host: "allowed.example".into(),
                    path: "/".into(),
                },
                heartbeat_ttl_secs: HEARTBEAT_TTL_SECS,
            },
        );
        assert!(decision.allow);
    }

    const VALID: &str = r#"{
        "household_id": "11111111-2222-3333-4444-555555555555",
        "policy_revision": 4,
        "bind": { "address": "127.0.0.1", "port": 15354 },
        "profiles": { "restricted": [
            { "effect": "deny", "match": { "type": "suffix", "value": "blocked.example" }, "reason": "blocked" }
        ]},
        "default_device_profile": "restricted",
        "devices": [{
            "id": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
            "default_profile": "restricted"
        }],
        "clients": [{
            "id": "22222222-3333-4444-5555-666666666666",
            "token": "vantyr-proxy-bootstrap-token-0001",
            "device_id": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"
        }],
        "destinations": [{
            "host": "echo.test", "port": 18443, "pin": "127.0.0.1:18443"
        }]
    }"#;

    #[test]
    fn standard_remote_ports_do_not_require_a_privileged_local_listener() {
        for port in [80, 443] {
            let config =
                Config::parse(VALID.replace("18443", &port.to_string()).as_bytes()).unwrap();
            assert_eq!(config.bind_addr().port(), 15354);
        }
        assert!(Config::parse(VALID.replace("18443", "0").as_bytes()).is_err());
    }

    #[test]
    fn valid_config_builds_fail_closed_policy_and_device_mapping() {
        let config = Config::parse(VALID.as_bytes()).unwrap();
        assert_eq!(
            config.bind_addr(),
            SocketAddr::from_str("127.0.0.1:15354").unwrap()
        );
        let policy = config.policy(Utc::now());
        assert_eq!(policy.revision, 4);
        assert_eq!(policy.default_effect, Effect::Deny);
        assert!(policy.person_rules.is_empty());
        assert!(policy.exceptions.is_empty());
        let client = &config.clients[0];
        let device = config.device_for(client);
        assert_eq!(device.default_profile, "restricted");
        assert_eq!(
            device.id,
            DeviceId::from_str("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee").unwrap()
        );
    }

    #[test]
    fn explicit_profile_override_is_the_only_client_selector() {
        let mut value: serde_json::Value = serde_json::from_str(VALID).unwrap();
        value["profiles"]["open"] = serde_json::json!([
            { "effect": "allow", "match": { "type": "suffix", "value": "open.example" } }
        ]);
        value["clients"][0]["profile"] = serde_json::json!("open");
        let config = Config::parse(&serde_json::to_vec(&value).unwrap()).unwrap();
        assert_eq!(
            config.device_for(&config.clients[0]).default_profile,
            "open"
        );
        // No source IP path exists in the config at all.
        assert!(!VALID.contains("source_ip"));
    }

    #[test]
    fn rejects_oversize_unknown_and_bad_bounds() {
        let over = format!("{{\"household_id\": \"{}\"}}", "x".repeat(MAX_CONFIG_BYTES));
        assert!(Config::parse(over.as_bytes()).is_err());
        assert!(Config::parse(
            br#"{"household_id":"11111111-2222-3333-4444-555555555555","policy_revision":1,"bogus":true}"#
        )
        .is_err());
        let privileged = VALID.replace("\"port\": 15354", "\"port\": 53");
        assert!(Config::parse(privileged.as_bytes()).is_err());
        let unknown_field = VALID.replace(
            "\"policy_revision\": 4",
            "\"policy_revision\": 4, \"bogus\": true",
        );
        assert!(Config::parse(unknown_field.as_bytes()).is_err());
        let with_limits = VALID.replace(
            "\"clients\":",
            "\"limits\": { \"tunnel_idle_secs\": 0 }, \"clients\":",
        );
        assert!(Config::parse(with_limits.as_bytes()).is_err());
    }

    #[test]
    fn non_loopback_bind_requires_opt_in_and_stays_private() {
        let opted_out = VALID.replace("\"address\": \"127.0.0.1\"", "\"address\": \"10.0.0.5\"");
        assert!(Config::parse(opted_out.as_bytes()).is_err());
        let opted_in = opted_out.replace(
            "\"port\": 15354",
            "\"port\": 15354, \"allow_non_loopback\": true",
        );
        assert!(Config::parse(opted_in.as_bytes()).is_ok());
        let public = VALID
            .replace("\"address\": \"127.0.0.1\"", "\"address\": \"8.8.8.8\"")
            .replace(
                "\"port\": 15354",
                "\"port\": 15354, \"allow_non_loopback\": true",
            );
        assert!(Config::parse(public.as_bytes()).is_err());
    }

    #[test]
    fn home_container_bind_requires_central_tls_and_public_only_egress() {
        let mut value: serde_json::Value = serde_json::from_str(VALID).unwrap();
        value["bind"] = serde_json::json!({"address":"0.0.0.0","port":15354,
            "allow_non_loopback":true,"allow_wildcard":true});
        value["client_auth"] = serde_json::json!("central");
        value["clients"] = serde_json::json!([]);
        value["destinations"] = serde_json::json!([]);
        value["egress_mode"] = serde_json::json!("public_web");
        value["transport_tls"] = serde_json::json!({"certificate_file":"/private/leaf.pem","private_key_file":"/private/key.pem"});
        assert!(Config::parse(&serde_json::to_vec(&value).unwrap()).is_ok());
        for key in ["allow_non_loopback", "allow_wildcard"] {
            let mut invalid = value.clone();
            invalid["bind"][key] = serde_json::json!(false);
            assert!(Config::parse(&serde_json::to_vec(&invalid).unwrap()).is_err());
        }
        for (key, replacement) in [
            ("transport_tls", serde_json::Value::Null),
            ("client_auth", serde_json::json!("bootstrap")),
            ("egress_mode", serde_json::json!("pinned")),
            (
                "destinations",
                serde_json::from_str::<serde_json::Value>(VALID).unwrap()["destinations"].clone(),
            ),
        ] {
            let mut invalid = value.clone();
            invalid[key] = replacement;
            assert!(Config::parse(&serde_json::to_vec(&invalid).unwrap()).is_err());
        }
    }

    #[test]
    fn mapped_loopback_bind_is_loopback_and_private_pins_are_rejected() {
        let mapped = VALID.replace(
            "\"address\": \"127.0.0.1\"",
            "\"address\": \"::ffff:127.0.0.1\"",
        );
        assert!(Config::parse(mapped.as_bytes()).is_ok());
        let private_pin = VALID.replace("127.0.0.1:18443", "10.0.0.1:18443");
        assert!(Config::parse(private_pin.as_bytes()).is_err());
        let literal_no_pin = VALID.replace(
            "\"host\": \"echo.test\", \"port\": 18443, \"pin\": \"127.0.0.1:18443\"",
            "\"host\": \"169.254.169.254\", \"port\": 18443",
        );
        assert!(Config::parse(literal_no_pin.as_bytes()).is_err());
    }

    #[test]
    fn short_client_tokens_are_rejected() {
        let short = VALID.replace("vantyr-proxy-bootstrap-token-0001", "short");
        assert!(
            Config::parse(short.as_bytes()).is_err(),
            "a 1-byte bootstrap token must not be accepted"
        );
    }

    #[test]
    fn config_file_must_be_private() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = std::env::temp_dir().join(format!(
                "vantyr-proxy-perm-{}-{}.json",
                std::process::id(),
                Uuid::new_v4()
            ));
            std::fs::write(&path, VALID).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(Config::load(&path).is_err(), "0644 config must be rejected");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            assert!(Config::load(&path).is_ok(), "0600 config must load");
            std::fs::remove_file(&path).unwrap();
        }
    }

    use vantyr_network_policy::{evaluate, Action, DecisionSource, EvaluationContext};

    fn config_with_rules(rules: serde_json::Value) -> Result<Config> {
        let mut value: serde_json::Value = serde_json::from_str(VALID).unwrap();
        value["profiles"]["restricted"] = rules;
        Config::parse(&serde_json::to_vec(&value).unwrap())
    }

    fn path_rule(kind: &str, host: &str, path: &str) -> serde_json::Value {
        serde_json::json!([{
            "effect": "deny",
            "match": { "type": kind, "host": host, "path": path }
        }])
    }

    #[test]
    fn http_path_rules_map_through_maintained_canonicalization() {
        let config = config_with_rules(serde_json::json!([
            {
                "effect": "deny",
                "match": { "type": "http_path_exact", "host": "Social.Example.", "path": "/exa%6Dple" }
            },
            {
                "effect": "deny",
                "match": { "type": "http_path_prefix", "host": "social.example", "path": "/a/./b/../feed" }
            }
        ]))
        .unwrap();
        let policy = config.policy(Utc::now());
        let rules = &policy.device_profiles["restricted"];
        assert_eq!(rules.len(), 2);
        assert_eq!(
            rules[0].matcher,
            RuleMatcher::HttpPathExact {
                host: "social.example".into(),
                path: "/example".into(),
            }
        );
        assert_eq!(
            rules[1].matcher,
            RuleMatcher::HttpPathPrefix {
                host: "social.example".into(),
                path: "/a/feed".into(),
            }
        );
    }

    #[test]
    fn http_path_rules_reject_scheme_authority_query_and_fragment() {
        for bad in ["http://evil/x", "//evil/x", "/x?key=1", "/x#frag"] {
            assert!(
                config_with_rules(path_rule("http_path_exact", "social.example", bad)).is_err(),
                "accepted path {bad}"
            );
        }
    }

    #[test]
    fn http_path_rules_reject_control_backslash_and_ambiguous_escapes() {
        for bad in [
            "/a\\b",
            "/a\nb",
            "/a%2Fb",
            "/a%2fb",
            "/a%5Cb",
            "/a%3Fb",
            "/a%23b",
            "/a%25b",
            "/a%252Fb",
            "/a%ZZb",
            "/a b",
            "/a/%2e%2e/feed",
            "/a%00b",
        ] {
            assert!(
                config_with_rules(path_rule("http_path_prefix", "social.example", bad)).is_err(),
                "accepted path {bad}"
            );
        }
    }

    #[test]
    fn http_path_rules_reject_oversize_host_and_path() {
        let long_path = format!("/{}", "a".repeat(MAX_PATH_LEN));
        assert!(
            config_with_rules(path_rule("http_path_exact", "social.example", &long_path)).is_err()
        );
        let long_host = "a".repeat(MAX_NAME_LEN + 1);
        assert!(config_with_rules(path_rule("http_path_prefix", &long_host, "/feed")).is_err());
    }

    #[test]
    fn built_path_rules_are_http_only_and_end_to_end_matchable() {
        let config =
            config_with_rules(path_rule("http_path_exact", "social.example", "/feed")).unwrap();
        let policy = config.policy(Utc::now());
        let device = config.device_for(&config.clients[0]);
        let now = Utc::now();
        let mut ctx = EvaluationContext {
            now,
            device: &device,
            session: None,
            assignments: &[],
            connections: &[],
            action: Action::DnsResolve {
                name: "social.example".into(),
            },
            heartbeat_ttl_secs: Config::heartbeat_ttl_secs(),
        };
        let dns = evaluate(&policy, &ctx);
        assert!(!dns.allow);
        assert_eq!(dns.applied_rule, None, "a path rule must not fire on DNS");
        assert_eq!(dns.source, DecisionSource::HouseholdDefault);

        ctx.action = Action::HttpRequest {
            host: "social.example".into(),
            path: "/feed".into(),
        };
        let http = evaluate(&policy, &ctx);
        assert!(!http.allow);
        assert_eq!(http.applied_rule.as_deref(), Some("restricted-0"));
    }
}
