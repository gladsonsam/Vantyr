//! Creation inputs for the session API, separate from Integration API DTOs.
//!
//! This module reads inventory and validates a closed creation draft. It does
//! not mutate a controller. The parent operation journal must retain intent and
//! each returned resource ID before an executor or recovery can be connected.
//! Session path references: Art-of-WiFi/UniFi-API-client Client.php
//! list_usergroups/list_wlan_groups and the UniFi v2 AP-group read contract.
//! A matching name is never evidence that Vantyr owns an existing resource.
use crate::{config::validate_resource_id, session::SessionClient, Error};
use ipnet::Ipv4Net;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::Ipv4Addr,
};

/// Parent-visible values only; no controller documents or Wi-Fi passwords.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NetworkDraft {
    pub name: String,
    pub gateway_cidr: String,
    pub vlan_id: u16,
    pub dhcp_start: Ipv4Addr,
    pub dhcp_end: Ipv4Addr,
}

/// The Wi-Fi key is generated and encrypted by the app, separately from this
/// preview. Neither the family identity password nor the router login is a PSK.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WifiDraft {
    pub name: String,
    pub user_group_id: String,
    pub wlan_group_id: String,
    pub ap_group_ids: Vec<String>,
}

/// A new network has no controller ID until CREATE succeeds. Never use a
/// guessed placeholder ID, or adopt another network by matching its name.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum NetworkSelection {
    Existing { network_id: String },
    New { settings: NetworkDraft },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProvisioningDraft {
    pub network: NetworkSelection,
    pub wifi: WifiDraft,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct GroupChoice {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct NetworkChoice {
    pub id: String,
    pub name: String,
}

/// Only these projected fields may be shown to a parent. Raw WLAN records can
/// contain PSKs and deliberately have no public serialization path here.
pub struct ProvisioningInventory {
    network_names: BTreeSet<String>,
    wifi_names: BTreeSet<String>,
    vlans: BTreeSet<u16>,
    subnets: Vec<Ipv4Net>,
    unknown_lan_subnet: bool,
    reserved_subnets: Vec<Ipv4Net>,
    unknown_reserved_subnet: bool,
    network_fingerprints: BTreeMap<String, String>,
    network_dns: BTreeMap<String, Ipv4Addr>,
    pub networks: Vec<NetworkChoice>,
    pub user_groups: Vec<GroupChoice>,
    pub wlan_groups: Vec<GroupChoice>,
    pub ap_groups: Vec<GroupChoice>,
}

fn invalid() -> Error {
    Error::InvalidPlan("New network or Wi-Fi settings are invalid".into())
}
fn name(value: &str, max: usize) -> Result<(), Error> {
    if value.is_empty()
        || value.len() > max
        || value.trim() != value
        || value.chars().any(char::is_control)
    {
        return Err(invalid());
    }
    Ok(())
}
fn text<'a>(row: &'a Value, key: &str) -> Result<&'a str, Error> {
    row.get(key)
        .and_then(Value::as_str)
        .ok_or(Error::Malformed("provisioning inventory"))
}
fn groups(rows: Vec<Value>) -> Result<Vec<GroupChoice>, Error> {
    let mut seen = BTreeSet::new();
    let mut result = Vec::new();
    for row in rows {
        let id = text(&row, "_id")?;
        validate_resource_id(id)?;
        if !seen.insert(id.to_owned()) {
            return Err(Error::Malformed("duplicate provisioning group"));
        }
        let label = text(&row, "name")?;
        name(label, 128)?;
        result.push(GroupChoice {
            id: id.into(),
            name: label.into(),
        });
    }
    result.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(result)
}

impl SessionClient {
    /// Fixed, bounded, read-only paths under the selected site. Permission to
    /// discover these collections does not imply permission to create them.
    pub async fn provisioning_inventory(&self, site: &str) -> Result<ProvisioningInventory, Error> {
        self.selected(site)?;
        let networks = self
            .collection(&format!("s/{site}/rest/networkconf"))
            .await?;
        let wifi = self.collection(&format!("s/{site}/rest/wlanconf")).await?;
        let user_groups = self.collection(&format!("s/{site}/list/usergroup")).await?;
        let wlan_groups = self.collection(&format!("s/{site}/list/wlangroup")).await?;
        let ap_groups = self.provisioning_ap_groups(site).await?;
        let settings = self.collection(&format!("s/{site}/get/setting")).await?;
        let mut inventory =
            ProvisioningInventory::parse(networks, wifi, user_groups, wlan_groups, ap_groups)?;
        inventory.observe_reserved_settings(&settings);
        Ok(inventory)
    }
}

impl ProvisioningInventory {
    /// A reviewable suggestion, not a reserved allocation or route/trunk proof.
    /// Reuse the same inventory checks again immediately before CREATE.
    pub fn network_suggestion(&self) -> Option<NetworkDraft> {
        if self.unknown_lan_subnet || self.unknown_reserved_subnet {
            return None;
        }
        let name = (0..=400)
            .map(|i| {
                if i == 0 {
                    "Family".into()
                } else {
                    format!("Family {i}")
                }
            })
            .find(|name| !self.network_names.contains(name))?;
        let vlan_id = (2..=4094).find(|vlan| !self.vlans.contains(vlan))?;
        let prefixes = (2u8..=254).map(|subnet| [192, 168, subnet]).chain(
            (42u8..=45).flat_map(|block| (0u8..=255).map(move |subnet| [10, block, subnet])),
        );
        for [a, b, subnet] in prefixes {
            let draft = NetworkDraft {
                name: name.clone(),
                gateway_cidr: format!("{a}.{b}.{subnet}.1/24"),
                vlan_id,
                dhcp_start: Ipv4Addr::new(a, b, subnet, 20),
                dhcp_end: Ipv4Addr::new(a, b, subnet, 240),
            };
            if self.validate_network(&draft).is_ok() {
                return Some(draft);
            }
        }
        None
    }
    fn parse(
        networks: Vec<Value>,
        wifi: Vec<Value>,
        user_groups: Vec<Value>,
        wlan_groups: Vec<Value>,
        ap_groups: Vec<Value>,
    ) -> Result<Self, Error> {
        let mut result = Self {
            network_names: BTreeSet::new(),
            wifi_names: BTreeSet::new(),
            vlans: BTreeSet::new(),
            subnets: Vec::new(),
            unknown_lan_subnet: false,
            reserved_subnets: Vec::new(),
            unknown_reserved_subnet: false,
            network_fingerprints: BTreeMap::new(),
            network_dns: BTreeMap::new(),
            networks: Vec::new(),
            user_groups: groups(user_groups)?,
            wlan_groups: groups(wlan_groups)?,
            ap_groups: groups(ap_groups)?,
        };
        let mut ids = BTreeSet::new();
        for row in networks {
            let id = text(&row, "_id")?;
            validate_resource_id(id)?;
            if !ids.insert(id.to_owned()) {
                return Err(Error::Malformed("duplicate provisioning network"));
            }
            let label = text(&row, "name")?;
            name(label, 128)?;
            result.network_names.insert(label.into());
            let purpose = text(&row, "purpose")?;
            if let Some(subnet) = row.get("ip_subnet").filter(|v| !v.is_null()) {
                let parsed = subnet.as_str().and_then(|s| s.parse::<Ipv4Net>().ok());
                match parsed {
                    Some(net) => result.subnets.push(net),
                    None => result.unknown_lan_subnet = true,
                }
            } else if matches!(purpose, "corporate" | "guest") {
                result.unknown_lan_subnet = true;
            }
            // Disabled networks still reserve their subnet, name and VLAN.
            // Both numeric and decimal-string VLANs occur in the session API.
            match row.get("vlan_enabled").and_then(Value::as_bool) {
                Some(true) => {
                    let value = row.get("vlan").ok_or_else(invalid)?;
                    let vlan = value
                        .as_u64()
                        .and_then(|v| u16::try_from(v).ok())
                        .or_else(|| value.as_str().and_then(|s| s.parse::<u16>().ok()))
                        .filter(|v| (1..=4094).contains(v))
                        .ok_or_else(invalid)?;
                    result.vlans.insert(vlan);
                }
                Some(false) => {}
                None if matches!(purpose, "corporate" | "guest" | "vlan-only") => {
                    return Err(invalid())
                }
                None => {}
            }
            if row.get("enabled") == Some(&Value::Bool(true))
                && matches!(purpose, "corporate" | "guest")
                && row.get("dhcpd_enabled") == Some(&Value::Bool(true))
                && row.get("ipv6_interface_type").and_then(Value::as_str) == Some("none")
            {
                let bytes = serde_json::to_vec(&row).map_err(|_| invalid())?;
                let hash = Sha256::digest(bytes)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                result.network_fingerprints.insert(id.into(), hash);
                if row.get("dhcpd_dns_enabled") == Some(&Value::Bool(true))
                    && (2..=4).all(|i| {
                        row.get(format!("dhcpd_dns_{i}"))
                            .is_none_or(|v| v.is_null() || v.as_str() == Some(""))
                    })
                {
                    if let Some(ip) = row
                        .get("dhcpd_dns_1")
                        .and_then(Value::as_str)
                        .and_then(|s| s.parse::<Ipv4Addr>().ok())
                    {
                        result.network_dns.insert(id.into(), ip);
                    }
                }
                result.networks.push(NetworkChoice {
                    id: id.into(),
                    name: label.into(),
                });
            }
        }
        for row in wifi {
            let label = text(&row, "name")?;
            name(label, 32)?;
            // A disabled SSID is still an existing resource, never adopt it.
            result.wifi_names.insert(label.into());
        }
        result.networks.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(result)
    }

    pub fn network_uses_dns(&self, id: &str, address: Ipv4Addr) -> bool {
        self.network_dns.get(id) == Some(&address)
    }
    pub(crate) fn network_fingerprint(&self, id: &str) -> Option<&str> {
        self.network_fingerprints.get(id).map(String::as_str)
    }

    fn observe_reserved_settings(&mut self, rows: &[Value]) {
        // Allocation fields, not guest access restrictions such as
        // restricted_subnet_1. Keep only typed prefixes; settings can contain
        // credentials and must never be projected or logged wholesale.
        for row in rows {
            if !row
                .get("key")
                .and_then(Value::as_str)
                .is_some_and(|key| !key.is_empty())
            {
                self.unknown_reserved_subnet = true;
                continue;
            }
            for field in ["subnet_cidr", "ip_subnet", "vpn_subnet"] {
                match row.get(field) {
                    None | Some(Value::Null) => {}
                    Some(Value::String(value)) if value.is_empty() => {}
                    Some(Value::String(value)) => match value.parse::<ipnet::IpNet>() {
                        Ok(ipnet::IpNet::V4(prefix)) => self.reserved_subnets.push(prefix),
                        Ok(ipnet::IpNet::V6(_)) => {} // This creation flow is IPv4-only.
                        Err(_) => self.unknown_reserved_subnet = true,
                    },
                    Some(_) => self.unknown_reserved_subnet = true,
                }
            }
        }
    }

    /// Checks only site-network conflicts, not routes, switch trunk readiness,
    /// DNS reachability or write authority. Those remain APPLY prerequisites.
    /// Uses ipnet's network/broadcast semantics rather than a custom CIDR parser.
    pub fn validate_network(&self, draft: &NetworkDraft) -> Result<(), Error> {
        self.validate_network_resources(draft)?;
        if self.unknown_reserved_subnet {
            return Err(Error::Unavailable("router address reservations"));
        }
        let net = draft
            .gateway_cidr
            .parse::<Ipv4Net>()
            .map_err(|_| invalid())?;
        if self
            .reserved_subnets
            .iter()
            .any(|old| old.contains(&net.network()) || net.contains(&old.network()))
        {
            return Err(Error::Conflict("router service subnet".into()));
        }
        Ok(())
    }

    fn validate_network_resources(&self, draft: &NetworkDraft) -> Result<(), Error> {
        name(&draft.name, 32)?;
        if self.network_names.contains(&draft.name) || self.vlans.contains(&draft.vlan_id) {
            return Err(Error::Conflict("network name or VLAN".into()));
        }
        if !(2..=4094).contains(&draft.vlan_id) || self.unknown_lan_subnet {
            return Err(invalid());
        }
        let net = draft
            .gateway_cidr
            .parse::<Ipv4Net>()
            .map_err(|_| invalid())?;
        // New home networks stay wholly inside RFC1918; broad supernets that
        // merely have a private gateway must not capture public address space.
        let private = ["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16"]
            .iter()
            .any(|s| s.parse::<Ipv4Net>().is_ok_and(|p| p.contains(&net)));
        if !private || !(16..=28).contains(&net.prefix_len()) {
            return Err(invalid());
        }
        let gateway = net.addr();
        let usable =
            |ip: Ipv4Addr| net.contains(&ip) && ip != net.network() && ip != net.broadcast();
        if !usable(gateway)
            || !usable(draft.dhcp_start)
            || !usable(draft.dhcp_end)
            || draft.dhcp_start > draft.dhcp_end
            || (draft.dhcp_start..=draft.dhcp_end).contains(&gateway)
        {
            return Err(invalid());
        }
        if self
            .subnets
            .iter()
            .any(|old| old.contains(&net.network()) || net.contains(&old.network()))
        {
            return Err(Error::Conflict("network subnet".into()));
        }
        Ok(())
    }

    /// Select real group IDs from discovery, never assume the group's label
    /// means Default or that an empty AP selection means all access points.
    pub(crate) fn validate_wifi(&self, draft: &WifiDraft) -> Result<(), Error> {
        name(&draft.name, 32)?;
        if self.wifi_names.contains(&draft.name) {
            return Err(Error::Conflict("Wi-Fi name".into()));
        }
        let member = |id: &str, choices: &[GroupChoice]| choices.iter().any(|g| g.id == id);
        if !member(&draft.user_group_id, &self.user_groups)
            || !member(&draft.wlan_group_id, &self.wlan_groups)
            || draft.ap_group_ids.is_empty()
            || draft.ap_group_ids.len() > 16
            || draft.ap_group_ids.iter().collect::<BTreeSet<_>>().len() != draft.ap_group_ids.len()
            || draft
                .ap_group_ids
                .iter()
                .any(|id| !member(id, &self.ap_groups))
        {
            return Err(invalid());
        }
        Ok(())
    }

    pub fn validate(&self, draft: &ProvisioningDraft) -> Result<(), Error> {
        match &draft.network {
            NetworkSelection::Existing { network_id } => {
                validate_resource_id(network_id)?;
                if !self.networks.iter().any(|n| n.id == *network_id) {
                    return Err(Error::Missing);
                }
            }
            NetworkSelection::New { settings } => self.validate_network(settings)?,
        }
        self.validate_wifi(&draft.wifi)
    }

    pub(crate) fn validate_new_resources_absent(
        &self,
        draft: &ProvisioningDraft,
    ) -> Result<(), Error> {
        let NetworkSelection::New { settings } = &draft.network else {
            return Err(invalid());
        };
        // A pre-existing VPN reservation is not a newly created LAN resource.
        // It must block CREATE, but must not prevent read-only recovery of an
        // unsuccessful attempt with no resource ID.
        self.validate_network_resources(settings)?;
        self.validate_wifi(&draft.wifi)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn inventory() -> ProvisioningInventory {
        ProvisioningInventory::parse(
            vec![
                json!({"_id":"lan", "name":"Home", "purpose":"corporate", "enabled":true,
                "ip_subnet":"192.168.1.1/24", "vlan_enabled":true, "vlan":"10",
                "dhcpd_enabled":true, "ipv6_interface_type":"none"}),
            ],
            vec![json!({"name":"Home Wi-Fi", "enabled":false,"x_passphrase":"never-export-this"})],
            vec![json!({"_id":"users", "name":"Home"})],
            vec![json!({"_id":"wlans", "name":"Default"})],
            vec![json!({"_id":"aps", "name":"All"})],
        )
        .unwrap()
    }
    fn network() -> NetworkDraft {
        NetworkDraft {
            name: "Family".into(),
            gateway_cidr: "192.168.20.1/24".into(),
            vlan_id: 20,
            dhcp_start: "192.168.20.20".parse().unwrap(),
            dhcp_end: "192.168.20.240".parse().unwrap(),
        }
    }
    #[test]
    fn network_creation_refuses_conflicting_or_unusable_addressing() {
        let inv = inventory();
        let suggestion = inv.network_suggestion().unwrap();
        assert_eq!(suggestion.gateway_cidr, "192.168.2.1/24");
        assert!(inv.validate_network(&suggestion).is_ok());
        assert!(inv.validate_network(&network()).is_ok());
        for gateway in ["192.168.1.1/24", "192.168.0.1/23", "192.168.1.65/26"] {
            let mut draft = network();
            draft.gateway_cidr = gateway.into();
            let net = gateway.parse::<Ipv4Net>().unwrap();
            draft.dhcp_start = Ipv4Addr::from(u32::from(net.network()) + 5);
            draft.dhcp_end = Ipv4Addr::from(u32::from(net.network()) + 10);
            assert_eq!(
                inv.validate_network(&draft),
                Err(Error::Conflict("network subnet".into()))
            );
        }
        for gateway in [
            "192.168.20.0/24",
            "192.168.20.255/24",
            "192.168.20.1/15",
            "8.8.8.1/24",
        ] {
            let mut draft = network();
            draft.gateway_cidr = gateway.into();
            let net = gateway.parse::<Ipv4Net>().unwrap();
            draft.dhcp_start = Ipv4Addr::from(u32::from(net.network()) + 5);
            draft.dhcp_end = Ipv4Addr::from(u32::from(net.network()) + 10);
            assert!(
                matches!(inv.validate_network(&draft), Err(Error::InvalidPlan(_))),
                "accepted {gateway}"
            );
        }
        for vlan in [0, 1, 10, 4095] {
            let mut draft = network();
            draft.vlan_id = vlan;
            assert!(inv.validate_network(&draft).is_err());
        }
        let mut draft = network();
        draft.dhcp_start = "192.168.20.1".parse().unwrap();
        assert!(inv.validate_network(&draft).is_err());
        draft = network();
        draft.name = "Home".into();
        assert!(inv.validate_network(&draft).is_err());
        let mut unknown = inventory();
        unknown.unknown_lan_subnet = true;
        assert!(unknown.validate_network(&network()).is_err());
        assert!(unknown.network_suggestion().is_none());
        let mut reserved = inventory();
        reserved.observe_reserved_settings(&[
            json!({"key":"guest_access","restricted_subnet_1":"192.168.0.0/16"}),
            json!({"key":"vpn","ip_subnet":"fd00::/64"}),
        ]);
        assert!(
            reserved.validate_network(&network()).is_ok(),
            "access restrictions and IPv6 reservations are not IPv4 allocations"
        );
        reserved.observe_reserved_settings(&[
            json!({"key":"teleport","subnet_cidr":"192.168.20.0/24"}),
            json!({"key":"vpn","ip_subnet":"192.168.2.0/24"}),
        ]);
        assert_eq!(
            reserved.validate_network(&network()),
            Err(Error::Conflict("router service subnet".into()))
        );
        let suggestion = reserved.network_suggestion().unwrap();
        assert_eq!(suggestion.gateway_cidr, "192.168.3.1/24");
        assert!(reserved.validate_network(&suggestion).is_ok());
        reserved
            .observe_reserved_settings(&[json!({"key":"teleport","subnet_cidr":"not-a-prefix"})]);
        assert!(reserved.network_suggestion().is_none());
        assert!(matches!(
            reserved.validate_network(&network()),
            Err(Error::Unavailable("router address reservations"))
        ));
    }
    #[test]
    fn wifi_creation_requires_observed_network_and_groups_without_secret_projection() {
        let inv = inventory();
        let valid = WifiDraft {
            name: "Family".into(),
            user_group_id: "users".into(),
            wlan_group_id: "wlans".into(),
            ap_group_ids: vec!["aps".into()],
        };
        assert!(inv.validate_wifi(&valid).is_ok());
        let mut draft = valid.clone();
        draft.name = "Home Wi-Fi".into();
        assert!(inv.validate_wifi(&draft).is_err());
        draft = valid.clone();
        draft.ap_group_ids = vec!["aps".into(), "aps".into()];
        assert!(inv.validate_wifi(&draft).is_err());
        draft = valid.clone();
        draft.user_group_id = "Default".into();
        assert!(inv.validate_wifi(&draft).is_err());
        draft = valid.clone();
        draft.name = "é".repeat(17);
        assert!(inv.validate_wifi(&draft).is_err());
        for network in [
            NetworkSelection::Existing {
                network_id: "lan".into(),
            },
            NetworkSelection::New {
                settings: network(),
            },
        ] {
            assert!(inv
                .validate(&ProvisioningDraft {
                    network,
                    wifi: valid.clone()
                })
                .is_ok());
        }
        assert!(inv
            .validate(&ProvisioningDraft {
                network: NetworkSelection::Existing {
                    network_id: "foreign".into()
                },
                wifi: valid,
            })
            .is_err());
        let safe = serde_json::to_string(&inv.networks).unwrap();
        assert!(!safe.contains("passphrase") && !safe.contains("never-export-this"));
    }
}
