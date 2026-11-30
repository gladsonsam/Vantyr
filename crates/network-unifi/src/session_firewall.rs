//! Selected-network firewall assessment. Configuration is evidence about router
//! policy, not proof that a phone can reach DNS or finish enrollment. Unknown
//! selectors stay unknown; discovery never grants permission to change rules.
use crate::{config::validate_resource_id, session::SessionClient, Error};
use ipnet::Ipv4Net;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    net::{IpAddr, Ipv4Addr},
};

pub(crate) const LIMIT: usize = 400;
const FLOWS: usize = 32;

pub(crate) enum Collection {
    Policies,
    Zones,
}
impl Collection {
    pub(crate) fn suffix(&self) -> &'static str {
        match self {
            Self::Policies => "firewall-policies",
            Self::Zones => "firewall/zone",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    Tcp,
    Udp,
}
impl Protocol {
    pub(crate) fn wire(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
        }
    }
}

/// Addresses are resolved and validated by the application, never supplied by
/// an unauthenticated guest. Each transport/port is assessed separately.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceFlow {
    pub address: IpAddr,
    pub protocol: Protocol,
    pub port: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    SameSubnet,
    AllowedByPolicy,
    BlockedByPolicy,
    Unknown,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FlowAssessment {
    pub flow: ServiceFlow,
    pub access: Access,
    pub rule_id: Option<String>,
    pub reason: &'static str,
}

/// Only an exact selected-network -> service endpoint exception. It contains
/// no ordering mutation or authorization; the parent must review it first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExceptionDraft {
    pub network_id: String,
    pub source_zone_id: String,
    pub destination_zone_id: String,
    pub flow: ServiceFlow,
    pub before_rule_id: String,
}

#[derive(Clone)]
struct Network {
    id: String,
    subnet: Ipv4Net,
}
/// No Debug/Serialize: raw controller policy documents must stay inside the
/// adapter. Only bounded assessments and exact proposed exceptions leave it.
#[derive(Clone)]
pub struct FirewallInventory {
    networks: Vec<Network>,
    zones: Vec<Value>,
    policies: Vec<Value>,
    groups: Vec<Value>,
    legacy: Vec<Value>,
    modern: bool,
}
fn invalid() -> Error {
    Error::Malformed("firewall inventory")
}
fn rows(value: &[Value]) -> Result<(), Error> {
    if value.len() > LIMIT || serde_json::to_vec(value).map_err(|_| invalid())?.len() > 256 * 1024 {
        return Err(Error::LimitExceeded("firewall inventory"));
    }
    let mut ids = BTreeSet::new();
    for row in value {
        let id = row.get("_id").and_then(Value::as_str).ok_or_else(invalid)?;
        validate_resource_id(id)?;
        if !ids.insert(id) {
            return Err(invalid());
        }
    }
    Ok(())
}
fn text<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k)?.as_str()
}
fn flag(v: &Value, k: &str) -> Option<bool> {
    match v.get(k) {
        None => Some(false),
        Some(v) => v.as_bool(),
    }
}
fn strings(v: &Value) -> Option<Vec<&str>> {
    v.as_array()?.iter().map(Value::as_str).collect()
}

impl FirewallInventory {
    pub fn parse(
        networks: Vec<Value>,
        zones: Option<Vec<Value>>,
        policies: Option<Vec<Value>>,
        groups: Vec<Value>,
        legacy: Vec<Value>,
    ) -> Result<Self, Error> {
        rows(&networks)?;
        rows(&groups)?;
        rows(&legacy)?;
        if let Some(v) = &zones {
            rows(v)?;
        }
        if let Some(v) = &policies {
            rows(v)?;
            for p in v {
                match p.get("enabled").and_then(Value::as_bool) {
                    Some(false) => continue,
                    Some(true) => {}
                    None => return Err(invalid()),
                }
                for selector in ["source", "destination"] {
                    validate_resource_id(text(&p[selector], "zone_id").ok_or_else(invalid)?)?;
                }
                if p.get("index").and_then(Value::as_i64).is_none_or(|i| i < 0) {
                    return Err(invalid());
                }
            }
        }
        let mut parsed = Vec::new();
        for n in networks {
            if n.get("enabled") == Some(&Value::Bool(false)) {
                continue;
            }
            if !matches!(text(&n, "purpose"), Some("corporate" | "guest")) {
                continue;
            }
            let subnet = text(&n, "ip_subnet")
                .ok_or_else(invalid)?
                .parse::<Ipv4Net>()
                .map_err(|_| invalid())?;
            parsed.push(Network {
                id: text(&n, "_id").ok_or_else(invalid)?.into(),
                subnet,
            });
        }
        let modern = zones.as_ref().is_some_and(|z| !z.is_empty())
            && policies.is_some()
            && legacy.is_empty();
        Ok(Self {
            networks: parsed,
            zones: zones.unwrap_or_default(),
            policies: policies.unwrap_or_default(),
            groups,
            legacy,
            modern,
        })
    }
    pub fn fingerprint(&self) -> Result<String, Error> {
        let mut policies = self.policies.clone();
        policies.sort_by(|a, b| {
            (
                text(&a["source"], "zone_id"),
                text(&a["destination"], "zone_id"),
                a["index"].as_i64(),
                text(a, "_id"),
            )
                .cmp(&(
                    text(&b["source"], "zone_id"),
                    text(&b["destination"], "zone_id"),
                    b["index"].as_i64(),
                    text(b, "_id"),
                ))
        });
        // Controllers renumber existing indices when inserting/deleting owned
        // policies. Pin relative evaluation order, including the system-rule
        // boundary, instead of mistaking a harmless index shift for a conflict.
        let ordered = policies.clone();
        let mut previous_pair = None;
        let mut ordinal = 0u32;
        for (i, p) in policies.iter_mut().enumerate() {
            let pair = (
                text(&ordered[i]["source"], "zone_id"),
                text(&ordered[i]["destination"], "zone_id"),
            );
            if previous_pair != Some(pair) {
                ordinal = 0;
                previous_pair = Some(pair);
            }
            let tied = ordered.iter().any(|other| {
                text(other, "_id") != text(&ordered[i], "_id")
                    && other["source"]["zone_id"] == ordered[i]["source"]["zone_id"]
                    && other["destination"]["zone_id"] == ordered[i]["destination"]["zone_id"]
                    && other["index"] == ordered[i]["index"]
            });
            if let Some(m) = p.as_object_mut() {
                m.remove("hits");
                m.remove("last_hit");
                m.insert("index".into(), json!(ordinal));
                m.insert("order_ambiguous".into(), json!(tied));
            }
            ordinal += 1;
        }
        let mut zones = self.zones.clone();
        let mut groups = self.groups.clone();
        let mut legacy = self.legacy.clone();
        for list in [&mut policies, &mut zones, &mut groups, &mut legacy] {
            list.sort_by(|a, b| text(a, "_id").cmp(&text(b, "_id")));
        }
        // Network metadata only: never hash/project VPN or Wi-Fi credentials.
        let mut networks: Vec<_> = self
            .networks
            .iter()
            .map(|n| json!({"id":n.id,"subnet":n.subnet.to_string()}))
            .collect();
        networks.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        let bytes = serde_json::to_vec(&json!({"networks":networks,"zones":zones,
            "policies":policies,"groups":groups,"legacy":legacy,"modern":self.modern}))
        .map_err(|_| invalid())?;
        Ok(format!("{:x}", Sha256::digest(bytes)))
    }
    pub(crate) fn policies(&self) -> &[Value] {
        &self.policies
    }
    pub(crate) fn without_owned(&self, ids: &BTreeSet<String>) -> Self {
        let mut result = self.clone();
        result
            .policies
            .retain(|p| text(p, "_id").is_none_or(|id| !ids.contains(id)));
        result
    }
    fn zone(&self, network: &str) -> Option<&str> {
        let matches: Vec<_> = self
            .zones
            .iter()
            .filter(|z| {
                z.get("network_ids")
                    .and_then(strings)
                    .is_some_and(|v| v.contains(&network))
            })
            .collect();
        if matches.len() != 1 {
            return None;
        }
        text(matches[0], "_id")
    }
    fn destination(&self, address: Ipv4Addr) -> Option<(Option<&str>, &str)> {
        let mut found: Vec<_> = self
            .networks
            .iter()
            .filter(|n| n.subnet.contains(&address))
            .collect();
        found.sort_by_key(|n| std::cmp::Reverse(n.subnet.prefix_len()));
        if let Some(n) = found.first() {
            if found
                .get(1)
                .is_some_and(|other| other.subnet.prefix_len() == n.subnet.prefix_len())
            {
                return None;
            }
            return Some((Some(n.id.as_str()), self.zone(&n.id)?));
        }
        if address.is_private() || address.is_loopback() || address.is_link_local() {
            return None;
        }
        let zones: Vec<_> = self
            .zones
            .iter()
            .filter(|z| text(z, "zone_key") == Some("external"))
            .collect();
        (zones.len() == 1)
            .then(|| (None, text(zones[0], "_id")))
            .and_then(|(n, z)| Some((n, z?)))
    }
    /// A rule-level result cannot stand in for a UDP/TCP or phone verification.
    pub fn assess(
        &self,
        network: &str,
        flows: &[ServiceFlow],
    ) -> Result<Vec<FlowAssessment>, Error> {
        validate_resource_id(network)?;
        if flows.is_empty() || flows.len() > FLOWS {
            return Err(Error::LimitExceeded("required service flows"));
        }
        let source = self
            .networks
            .iter()
            .find(|n| n.id == network)
            .ok_or(Error::Missing)?;
        flows
            .iter()
            .map(|flow| {
                if flow.port == 0
                    || flow.address.is_unspecified()
                    || flow.address.is_multicast()
                    || flow.address.is_loopback()
                    || matches!(flow.address,IpAddr::V4(ip) if ip.is_broadcast() || ip.is_link_local())
                {
                    return Err(Error::InvalidConfig("invalid service endpoint".into()));
                }
                let (access, id, reason) = self.assess_one(source, flow);
                Ok(FlowAssessment {
                    flow: flow.clone(),
                    access,
                    rule_id: id,
                    reason,
                })
            })
            .collect()
    }
    fn assess_one(
        &self,
        source: &Network,
        flow: &ServiceFlow,
    ) -> (Access, Option<String>, &'static str) {
        let IpAddr::V4(address) = flow.address else {
            return (Access::Unknown, None, "ipv6_requires_separate_assessment");
        };
        if source.subnet.contains(&address) {
            return (
                Access::SameSubnet,
                None,
                "same_subnet_requires_client_check",
            );
        }
        if !self.modern {
            return (Access::Unknown, None, "firewall_engine_not_established");
        }
        let Some(zone) = self.zone(&source.id) else {
            return (Access::Unknown, None, "source_zone_unknown");
        };
        let Some((destination_network, destination_zone)) = self.destination(address) else {
            return (Access::Unknown, None, "destination_zone_unknown");
        };
        let mut rules: Vec<_> = self
            .policies
            .iter()
            .filter(|p| {
                text(&p["source"], "zone_id") == Some(zone)
                    && text(&p["destination"], "zone_id") == Some(destination_zone)
            })
            .collect();
        if rules
            .iter()
            .any(|p| p.get("index").and_then(Value::as_i64).is_none())
        {
            return (Access::Unknown, None, "policy_order_unknown");
        }
        rules.sort_by_key(|p| p["index"].as_i64());
        if rules.windows(2).any(|r| r[0]["index"] == r[1]["index"]) {
            return (Access::Unknown, None, "policy_order_ambiguous");
        }
        let mut prior_unknown_allow = false;
        for rule in rules {
            let id = text(rule, "_id").map(str::to_owned);
            match self.matches(rule, source, destination_network, flow) {
                Match::No => continue,
                Match::Unknown if text(rule, "action") == Some("ALLOW") => {
                    // A conditional earlier allow cannot invalidate a later
                    // definite allow. It can, however, cover only some clients
                    // before a deny, so never call that a definite block.
                    prior_unknown_allow = true;
                    continue;
                }
                Match::Unknown => return (Access::Unknown, id, "unsupported_policy_match"),
                Match::Yes => {
                    return match text(rule, "action") {
                        Some("ALLOW") => (Access::AllowedByPolicy, id, "matching_allow"),
                        Some("BLOCK" | "REJECT") if prior_unknown_allow => {
                            (Access::Unknown, id, "conditional_allow_before_deny")
                        }
                        Some("BLOCK" | "REJECT") => (Access::BlockedByPolicy, id, "matching_deny"),
                        _ => (Access::Unknown, id, "unsupported_policy_action"),
                    }
                }
            }
        }
        (Access::Unknown, None, "no_default_policy_evidence")
    }
    fn matches(
        &self,
        r: &Value,
        source: &Network,
        destination_network: Option<&str>,
        flow: &ServiceFlow,
    ) -> Match {
        if r.get("enabled") == Some(&Value::Bool(false)) {
            return Match::No;
        }
        if r.get("enabled") != Some(&Value::Bool(true)) {
            return Match::Unknown;
        }
        if matches!(text(r, "ip_version"), Some("IPV6")) {
            return Match::No;
        }
        let protocol = match (text(r, "protocol"), flag(r, "match_opposite_protocol")) {
            (Some("all"), Some(false)) => Match::Yes,
            (Some("tcp_udp"), Some(opposite)) => {
                if opposite {
                    Match::No
                } else {
                    Match::Yes
                }
            }
            (Some("tcp" | "udp"), Some(opposite)) => {
                Match::from((text(r, "protocol") == Some(flow.protocol.wire())) != opposite)
            }
            (Some("icmp" | "icmpv6"), Some(false)) => Match::No,
            _ => Match::Unknown,
        };
        let state = match text(r, "connection_state_type") {
            Some("ALL") => Match::Yes,
            Some("RESPOND_ONLY") => Match::No,
            Some("CUSTOM") => r
                .get("connection_states")
                .and_then(strings)
                .map(|s| Match::from(s.contains(&"NEW")))
                .unwrap_or(Match::Unknown),
            _ => Match::Unknown,
        };
        let source_match = self.selector(&r["source"], Some(&source.id), source.subnet, None, None);
        let destination_match = self.selector(
            &r["destination"],
            destination_network,
            source.subnet,
            Some(flow.address),
            Some(flow.port),
        );
        let known = [
            "_id",
            "name",
            "description",
            "enabled",
            "action",
            "index",
            "predefined",
            "source",
            "destination",
            "protocol",
            "ip_version",
            "connection_state_type",
            "connection_states",
            "create_allow_respond",
            "logging",
            "match_ip_sec",
            // Controllers retain the IPsec match type even when matching is
            // explicitly off. The false flag below still gates this path.
            "match_ip_sec_type",
            "match_opposite_protocol",
            "icmp_typename",
            "icmp_v6_typename",
            "schedule",
            "hits",
            "last_hit",
            "report_flow",
            "report_flow_supported",
        ];
        let shape = if r
            .as_object()
            .is_none_or(|m| m.keys().any(|k| !known.contains(&k.as_str())))
            || !matches!(text(r, "ip_version"), Some("IPV4" | "BOTH"))
            || flag(r, "match_ip_sec") != Some(false)
            || r.get("schedule")
                .is_some_and(|s| text(s, "mode") != Some("ALWAYS"))
        {
            Match::Unknown
        } else {
            Match::Yes
        };
        [protocol, state, source_match, destination_match, shape]
            .into_iter()
            .fold(Match::Yes, Match::and)
    }
    fn selector(
        &self,
        s: &Value,
        network: Option<&str>,
        source: Ipv4Net,
        point: Option<IpAddr>,
        port: Option<u16>,
    ) -> Match {
        let known = [
            "zone_id",
            "matching_target",
            "matching_target_type",
            "network_ids",
            "ips",
            "ip_group_id",
            "client_macs",
            "match_mac",
            "match_opposite_ips",
            "match_opposite_networks",
            "match_opposite_ports",
            "matching_target_type",
            "port_matching_type",
            "port",
            "port_group_id",
        ];
        if s.as_object()
            .is_none_or(|m| m.keys().any(|k| !known.contains(&k.as_str())))
            || flag(s, "match_mac") != Some(false)
        {
            return Match::Unknown;
        }
        let addresses = match text(s, "matching_target") {
            Some("ANY") => Match::Yes,
            Some("NETWORK") => {
                let found = s
                    .get("network_ids")
                    .and_then(strings)
                    .map(|ns| Match::from(network.is_some_and(|n| ns.contains(&n))))
                    .unwrap_or(Match::Unknown);
                found.invert(flag(s, "match_opposite_networks"))
            }
            Some("IP") => {
                let values = match text(s, "matching_target_type") {
                    Some("SPECIFIC") => s.get("ips").and_then(strings),
                    Some("OBJECT") => self.group(text(s, "ip_group_id"), "address-group"),
                    _ => None,
                };
                self.addresses(values, source, point)
                    .invert(flag(s, "match_opposite_ips"))
            }
            _ => Match::Unknown,
        };
        let ports = match text(s, "port_matching_type") {
            Some("ANY") => Match::Yes,
            Some("SPECIFIC") => port
                .map(|p| port_matches(text(s, "port"), p))
                .unwrap_or(Match::Unknown)
                .invert(flag(s, "match_opposite_ports")),
            Some("OBJECT") => {
                let group = self.group(text(s, "port_group_id"), "port-group");
                match (group, port) {
                    (Some(v), Some(p)) => v
                        .iter()
                        .fold(Match::No, |a, v| a.or(port_matches(Some(v), p))),
                    _ => Match::Unknown,
                }
                .invert(flag(s, "match_opposite_ports"))
            }
            _ => Match::Unknown,
        };
        addresses.and(ports)
    }
    fn group(&self, id: Option<&str>, kind: &str) -> Option<Vec<&str>> {
        let g = self.groups.iter().find(|g| text(g, "_id") == id)?;
        if text(g, "group_type") != Some(kind) {
            return None;
        }
        g.get("group_members").and_then(strings)
    }
    fn addresses(
        &self,
        values: Option<Vec<&str>>,
        source: Ipv4Net,
        point: Option<IpAddr>,
    ) -> Match {
        let Some(values) = values else {
            return Match::Unknown;
        };
        let mut ranges = Vec::new();
        for v in values {
            let net = if let Ok(net) = v.parse::<ipnet::IpNet>() {
                net
            } else if let Ok(ip) = v.parse::<IpAddr>() {
                ipnet::IpNet::from(ip)
            } else {
                return Match::Unknown;
            };
            if let ipnet::IpNet::V4(net) = net {
                ranges.push(net);
            }
        }
        if let Some(IpAddr::V4(point)) = point {
            return Match::from(ranges.iter().any(|n| n.contains(&point)));
        }
        if point.is_some() {
            return Match::Unknown;
        }
        let ranges = Ipv4Net::aggregate(&ranges);
        if ranges.iter().any(|n| n.contains(&source)) {
            return Match::Yes;
        }
        if ranges.iter().any(|n| source.contains(&n.network())) {
            return Match::Unknown;
        }
        Match::No
    }
    pub fn exceptions(
        &self,
        network: &str,
        flows: &[ServiceFlow],
    ) -> Result<Vec<ExceptionDraft>, Error> {
        let mut drafts = Vec::new();
        for a in self.assess(network, flows)? {
            if a.access != Access::BlockedByPolicy {
                continue;
            }
            let IpAddr::V4(ip) = a.flow.address else {
                continue;
            };
            let (_, destination_zone) = self.destination(ip).ok_or_else(invalid)?;
            drafts.push(ExceptionDraft {
                network_id: network.into(),
                source_zone_id: self.zone(network).ok_or_else(invalid)?.into(),
                destination_zone_id: destination_zone.into(),
                flow: a.flow,
                before_rule_id: a.rule_id.ok_or_else(invalid)?,
            });
        }
        Ok(drafts)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Match {
    Yes,
    No,
    Unknown,
}
impl From<bool> for Match {
    fn from(v: bool) -> Self {
        if v {
            Self::Yes
        } else {
            Self::No
        }
    }
}
impl Match {
    fn and(self, other: Self) -> Self {
        if self == Self::No || other == Self::No {
            Self::No
        } else if self == Self::Yes && other == Self::Yes {
            Self::Yes
        } else {
            Self::Unknown
        }
    }
    fn or(self, other: Self) -> Self {
        if self == Self::Yes || other == Self::Yes {
            Self::Yes
        } else if self == Self::No && other == Self::No {
            Self::No
        } else {
            Self::Unknown
        }
    }
    fn invert(self, opposite: Option<bool>) -> Self {
        match opposite {
            Some(false) => self,
            Some(true) => match self {
                Self::Yes => Self::No,
                Self::No => Self::Yes,
                Self::Unknown => Self::Unknown,
            },
            None => Self::Unknown,
        }
    }
}
fn port_matches(values: Option<&str>, port: u16) -> Match {
    let Some(values) = values else {
        return Match::Unknown;
    };
    if values.len() > 512 {
        return Match::Unknown;
    }
    let mut result = false;
    for v in values.split(',') {
        let Some((a, b)) = v
            .split_once('-')
            .map(|(a, b)| Some((a.trim().parse::<u16>().ok()?, b.trim().parse::<u16>().ok()?)))
            .unwrap_or_else(|| v.trim().parse::<u16>().ok().map(|p| (p, p)))
        else {
            return Match::Unknown;
        };
        if a == 0 || a > b {
            return Match::Unknown;
        }
        result |= (a..=b).contains(&port);
    }
    Match::from(result)
}

impl SessionClient {
    /// Query BOTH namespaces. An empty legacy collection does not establish an
    /// empty modern firewall; authorization/transport failures never downgrade.
    pub async fn firewall_inventory(&self, site: &str) -> Result<FirewallInventory, Error> {
        self.selected(site)?;
        let networks = self
            .collection(&format!("s/{site}/rest/networkconf"))
            .await?;
        let groups = self
            .collection(&format!("s/{site}/rest/firewallgroup"))
            .await?;
        let legacy = self
            .collection(&format!("s/{site}/rest/firewallrule"))
            .await?;
        let policies = match self.firewall_collection(site, Collection::Policies).await {
            Ok(v) => Some(v),
            Err(Error::Missing | Error::Unsupported(_)) => None,
            Err(e) => return Err(e),
        };
        let zones = match self.firewall_collection(site, Collection::Zones).await {
            Ok(v) => Some(v),
            Err(Error::Missing | Error::Unsupported(_)) => None,
            Err(e) => return Err(e),
        };
        FirewallInventory::parse(networks, zones, policies, groups, legacy)
    }
}
