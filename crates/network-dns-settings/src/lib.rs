//! Shared bounded DNS settings. Pure validation: no resolution, files or network I/O.
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::net::{IpAddr, SocketAddr};

pub const MAX_UPSTREAMS: usize = 8;
pub const MAX_ROUTES: usize = 16;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "scheme", rename_all = "snake_case", deny_unknown_fields)]
pub enum EncryptedUpstream {
    Dot {
        bootstrap: String,
        port: Option<u16>,
        server_name: String,
        ca_pem: Option<String>,
    },
    Doh {
        bootstrap: String,
        port: Option<u16>,
        server_name: String,
        path: String,
        ca_pem: Option<String>,
    },
    H3 {
        bootstrap: String,
        port: Option<u16>,
        server_name: String,
        path: String,
        ca_pem: Option<String>,
    },
    Doq {
        bootstrap: String,
        port: Option<u16>,
        server_name: String,
        ca_pem: Option<String>,
    },
}
impl EncryptedUpstream {
    pub fn validate(&self) -> Result<()> {
        let (bootstrap, port, name, ca) = match self {
            Self::Dot {
                bootstrap,
                port,
                server_name,
                ca_pem,
            }
            | Self::Doq {
                bootstrap,
                port,
                server_name,
                ca_pem,
            } => (bootstrap, port, server_name, ca_pem),
            Self::Doh {
                bootstrap,
                port,
                server_name,
                path,
                ca_pem,
            }
            | Self::H3 {
                bootstrap,
                port,
                server_name,
                path,
                ca_pem,
            } => {
                if !path.starts_with('/')
                    || path.len() > 512
                    || path.chars().any(|c| c.is_control() || c.is_whitespace())
                    || path.contains(['?', '#'])
                {
                    bail!("DoH path must be an absolute path without a query or fragment");
                }
                (bootstrap, port, server_name, ca_pem)
            }
        };
        let ip: IpAddr = bootstrap
            .parse()
            .map_err(|_| anyhow::anyhow!("Bootstrap address must be an IP address"))?;
        if ip.is_unspecified() || ip.is_multicast() {
            bail!("Bootstrap address must be a usable unicast address");
        }
        if *port == Some(0) {
            bail!("DNS server port must be 1–65535");
        }
        hostname(name)?;
        if ca
            .as_ref()
            .is_some_and(|s| s.len() > 8192 || !s.contains("-----BEGIN CERTIFICATE-----"))
        {
            bail!("Custom CA must be a PEM certificate up to 8192 bytes");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum UpstreamGroup {
    Default {},
    Plain { upstreams: Vec<String> },
    Encrypted { upstreams: Vec<EncryptedUpstream> },
}
impl UpstreamGroup {
    pub fn validate(&self, allow_default: bool) -> Result<()> {
        match self {
            Self::Default {} => {
                if !allow_default {
                    bail!("Choose at least one DNS server");
                }
            }
            Self::Plain { upstreams } => {
                if upstreams.is_empty() || upstreams.len() > MAX_UPSTREAMS {
                    bail!("Choose 1–8 DNS servers");
                }
                let mut seen = BTreeSet::new();
                for address in upstreams {
                    let address: SocketAddr = address.parse().map_err(|_| {
                        anyhow::anyhow!("DNS servers must use an IP address and port")
                    })?;
                    if address.port() == 0
                        || address.ip().is_unspecified()
                        || address.ip().is_multicast()
                    {
                        bail!("DNS server address is not usable");
                    }
                    if !seen.insert(address) {
                        bail!("Duplicate DNS server");
                    }
                }
            }
            Self::Encrypted { upstreams } => {
                if upstreams.is_empty() || upstreams.len() > MAX_UPSTREAMS {
                    bail!("Choose 1–8 encrypted DNS servers");
                }
                let mut seen = BTreeSet::new();
                for server in upstreams {
                    server.validate()?;
                    if !seen.insert(serde_json::to_string(server)?) {
                        bail!("Duplicate encrypted DNS server");
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UpstreamRoute {
    pub suffix: String,
    pub target: UpstreamGroup,
}
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UpstreamStrategy {
    #[default]
    QueryStatistics,
    UserProvidedOrder,
    RoundRobin,
}
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UpstreamSettings {
    pub primary: UpstreamGroup,
    #[serde(default)]
    pub fallback: Option<UpstreamGroup>,
    #[serde(default)]
    pub routes: Vec<UpstreamRoute>,
    #[serde(default)]
    pub strategy: UpstreamStrategy,
    #[serde(default = "default_concurrency")]
    pub concurrency: usize,
}
fn default_concurrency() -> usize {
    2
}
impl UpstreamSettings {
    pub fn validate(&self) -> Result<()> {
        self.primary.validate(false)?;
        if let Some(fallback) = &self.fallback {
            if !matches!(self.primary, UpstreamGroup::Plain { .. }) {
                bail!("Fallback servers currently require a plain DNS primary");
            }
            fallback.validate(false)?;
        }
        if !(1..=8).contains(&self.concurrency) {
            bail!("Concurrent DNS requests must be 1–8");
        }
        if self.routes.len() > MAX_ROUTES {
            bail!("At most 16 domain routes are allowed");
        }
        let mut seen = BTreeSet::new();
        for route in &self.routes {
            hostname(route.suffix.trim_end_matches('.'))?;
            if !seen.insert(route.suffix.trim_end_matches('.').to_ascii_lowercase()) {
                bail!("Duplicate domain route");
            }
            route.target.validate(true)?;
        }
        Ok(())
    }
}

pub fn hostname(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 253
        || name.ends_with('.')
        || name.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
    {
        bail!("Enter a valid DNS hostname");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn upstream_settings_are_bounded_and_do_not_accept_arbitrary_targets() {
        let mut settings = UpstreamSettings {
            primary: UpstreamGroup::Plain {
                upstreams: vec!["9.9.9.9:53".into()],
            },
            fallback: None,
            routes: vec![],
            strategy: UpstreamStrategy::default(),
            concurrency: 2,
        };
        settings.validate().unwrap();
        settings.primary = UpstreamGroup::Plain {
            upstreams: vec!["example.com:53".into()],
        };
        assert!(settings.validate().is_err());
        settings.primary = UpstreamGroup::Encrypted {
            upstreams: vec![EncryptedUpstream::Doh {
                bootstrap: "9.9.9.9".into(),
                port: Some(443),
                server_name: "dns.quad9.net".into(),
                path: "/dns-query".into(),
                ca_pem: None,
            }],
        };
        settings.validate().unwrap();
        settings.concurrency = 0;
        assert!(settings.validate().is_err());
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ClientAccess {
    #[serde(default)]
    pub allowed_clients: Vec<String>,
    #[serde(default)]
    pub blocked_clients: Vec<String>,
}
impl ClientAccess {
    pub fn validate(&self) -> Result<()> {
        for ranges in [&self.allowed_clients, &self.blocked_clients] {
            if ranges.len() > 128 {
                bail!("At most 128 client addresses or networks are allowed");
            }
            let mut seen = BTreeSet::new();
            for raw in ranges {
                let range = client_range(raw)?;
                if !seen.insert(range.to_string()) {
                    bail!("Duplicate client address or network");
                }
            }
        }
        Ok(())
    }
    pub fn permits(&self, source: IpAddr) -> bool {
        let source = normalize_ip(source);
        let contains = |ranges: &[String]| {
            ranges
                .iter()
                .filter_map(|raw| client_range(raw).ok())
                .any(|range| range.contains(&source))
        };
        if contains(&self.blocked_clients) {
            return false;
        }
        self.allowed_clients.is_empty() || contains(&self.allowed_clients)
    }
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
}
fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(ip) => ip
            .to_ipv4_mapped()
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(ip)),
        other => other,
    }
}
fn client_range(raw: &str) -> Result<ipnet::IpNet> {
    if let Ok(ip) = raw.parse::<IpAddr>() {
        return Ok(ipnet::IpNet::from(normalize_ip(ip)));
    }
    let range: ipnet::IpNet = raw
        .parse()
        .map_err(|_| anyhow::anyhow!("Enter a valid IP address or CIDR network"))?;
    match range {
        ipnet::IpNet::V6(v6) if v6.addr().to_ipv4_mapped().is_some() => {
            if v6.prefix_len() < 96 {
                bail!("Mapped IPv4 networks must have a prefix of at least 96");
            }
            Ok(ipnet::IpNet::new(
                IpAddr::V4(v6.addr().to_ipv4_mapped().unwrap()),
                v6.prefix_len() - 96,
            )?
            .trunc())
        }
        other => Ok(other.trunc()),
    }
}
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RateLimitSettings {
    pub enabled: bool,
    pub queries_per_second: u32,
    pub burst: u32,
}
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AccessSettings {
    pub clients: ClientAccess,
    pub rate_limit: RateLimitSettings,
    #[serde(default)]
    pub limit_exemptions: Vec<String>,
    #[serde(default)]
    pub refuse_any: bool,
}
impl AccessSettings {
    pub fn validate(&self) -> Result<()> {
        self.clients.validate()?;
        if !(1..=10000).contains(&self.rate_limit.queries_per_second)
            || !(1..=10000).contains(&self.rate_limit.burst)
        {
            bail!("Rate and burst must be 1–10000");
        }
        if self.limit_exemptions.len() > 128 {
            bail!("At most 128 rate-limit exemptions are allowed");
        }
        for raw in &self.limit_exemptions {
            client_range(raw)?;
        }
        Ok(())
    }
}

pub struct CompiledClientAccess {
    allowed: Vec<ipnet::IpNet>,
    blocked: Vec<ipnet::IpNet>,
}
impl ClientAccess {
    pub fn compile(&self) -> Result<CompiledClientAccess> {
        self.validate()?;
        Ok(CompiledClientAccess {
            allowed: self
                .allowed_clients
                .iter()
                .map(|r| client_range(r))
                .collect::<Result<_>>()?,
            blocked: self
                .blocked_clients
                .iter()
                .map(|r| client_range(r))
                .collect::<Result<_>>()?,
        })
    }
}
impl CompiledClientAccess {
    pub fn permits(&self, source: IpAddr) -> bool {
        let source = normalize_ip(source);
        !self.blocked.iter().any(|r| r.contains(&source))
            && (self.allowed.is_empty() || self.allowed.iter().any(|r| r.contains(&source)))
    }
}
impl AccessSettings {
    pub fn canonical_exemptions(&self) -> Result<Vec<String>> {
        self.limit_exemptions
            .iter()
            .map(|s| client_range(s).map(|r| r.to_string()))
            .collect()
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum ProbeRecordType {
    A,
    Aaaa,
    Cname,
    Txt,
    Mx,
    Ns,
    Https,
}
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeTarget {
    #[default]
    Gateway,
    Upstream,
}
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DnsProbeRequest {
    #[serde(default)]
    pub target: ProbeTarget,
    pub id: uuid::Uuid,
    pub name: String,
    pub record_type: ProbeRecordType,
    pub expires_at: chrono::DateTime<chrono::Utc>,
}
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeOutcome {
    Answered,
    TimedOut,
    Failed,
}
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DnsProbeResult {
    pub id: uuid::Uuid,
    pub outcome: ProbeOutcome,
    pub response_code: Option<String>,
    pub answers: Vec<String>,
    pub elapsed_ms: u64,
    pub bundle_generation: Option<u64>,
    pub truncated: bool,
}
impl DnsProbeResult {
    pub fn validate(&self) -> Result<()> {
        if self.answers.len() > 16
            || self
                .answers
                .iter()
                .any(|a| a.len() > 512 || a.chars().any(|c| c.is_control()))
            || self.elapsed_ms > 10000
            || self
                .response_code
                .as_ref()
                .is_some_and(|s| s.len() > 32 || !s.bytes().all(|c| c.is_ascii_alphanumeric()))
        {
            bail!("Invalid DNS diagnostic result");
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SafeSearchYouTube {
    #[default]
    Off,
    Moderate,
    Strict,
}
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SafeSearchSettings {
    pub enabled: bool,
    #[serde(default)]
    pub google: bool,
    #[serde(default)]
    pub bing: bool,
    #[serde(default)]
    pub youtube: SafeSearchYouTube,
}
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceDnsSettings {
    #[serde(default)]
    pub client_addresses: Option<Vec<String>>,
    #[serde(default)]
    pub upstream_settings: Option<UpstreamSettings>,
    #[serde(default = "default_enabled")]
    pub filtering_enabled: bool,
    #[serde(default = "default_enabled")]
    pub log_queries: bool,
    #[serde(default)]
    pub safe_search: Option<SafeSearchSettings>,
}
fn default_enabled() -> bool {
    true
}
impl DeviceDnsSettings {
    pub fn validate(&self) -> Result<()> {
        if let Some(addresses) = &self.client_addresses {
            if addresses.is_empty() || addresses.len() > 16 {
                bail!("Use 1–16 client addresses or networks, or inherit the gateway mapping");
            }
            let mut seen = BTreeSet::new();
            for address in addresses {
                if !seen.insert(client_range(address)?.to_string()) {
                    bail!("Duplicate client address or network");
                }
            }
        }
        if let Some(upstreams) = &self.upstream_settings {
            upstreams.validate()?;
        }
        Ok(())
    }
    pub fn canonical_addresses(&self) -> Result<Option<Vec<String>>> {
        self.client_addresses
            .as_ref()
            .map(|addresses| {
                addresses
                    .iter()
                    .map(|a| client_range(a).map(|n| n.to_string()))
                    .collect()
            })
            .transpose()
    }
}

/// Small operator-authored rules, validated by the filter compiler before publication.
pub fn validate_custom_rules(rules: &str) -> Result<()> {
    if rules.len() > 8192
        || rules.lines().count() > 256
        || rules
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        bail!("Custom rules are limited to 8192 bytes and 256 lines without control characters");
    }
    Ok(())
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AnswerSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edns_client_subnet: Option<String>,
    pub disable_ipv6: bool,
    pub use_hosts_file: bool,
    pub bogus_nxdomain_ips: Vec<String>,
}
impl AnswerSettings {
    pub fn validate(&self) -> Result<()> {
        if let Some(subnet) = &self.edns_client_subnet {
            subnet
                .parse::<ipnet::IpNet>()
                .map_err(|_| anyhow::anyhow!("EDNS client subnet must be an IPv4 or IPv6 CIDR"))?;
        }
        if self.bogus_nxdomain_ips.len() > 64 {
            bail!("At most 64 bogus-answer addresses or networks are allowed");
        }
        for raw in &self.bogus_nxdomain_ips {
            if raw.parse::<IpAddr>().is_err() && raw.parse::<ipnet::IpNet>().is_err() {
                bail!("Bogus-answer entries must be IP addresses or CIDR networks");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod settings_tests {
    use super::*;
    #[test]
    fn blocked_clients_win_and_mapped_addresses_are_canonical() {
        let settings = ClientAccess {
            allowed_clients: vec!["192.168.0.0/16".into()],
            blocked_clients: vec!["192.168.1.25".into()],
        };
        let compiled = settings.compile().unwrap();
        assert!(compiled.permits("::ffff:192.168.1.26".parse().unwrap()));
        assert!(!compiled.permits("::ffff:192.168.1.25".parse().unwrap()));
        assert!(!compiled.permits("10.0.0.1".parse().unwrap()));
    }
    #[test]
    fn answer_and_custom_rule_bounds_fail_before_publication() {
        assert!(AnswerSettings {
            edns_client_subnet: Some("not-an-ip/24".into()),
            ..Default::default()
        }
        .validate()
        .is_err());
        assert!(AnswerSettings {
            bogus_nxdomain_ips: vec!["host.example".into()],
            ..Default::default()
        }
        .validate()
        .is_err());
        assert!(AnswerSettings {
            edns_client_subnet: Some("2001:db8::/48".into()),
            bogus_nxdomain_ips: vec!["192.0.2.0/24".into()],
            ..Default::default()
        }
        .validate()
        .is_ok());
        assert!(validate_custom_rules(&"a".repeat(8193)).is_err());
        assert!(validate_custom_rules("||ads.test^\0").is_err());
        assert!(validate_custom_rules("||ads.test^\n@@||allowed.test^").is_ok());
    }
}
