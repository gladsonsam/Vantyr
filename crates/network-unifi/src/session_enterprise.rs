//! Read-only enterprise Wi-Fi preparation. Controller records stay private:
//! RADIUS secrets, PSKs, SSH credentials and certificate keys are not projections.
//! Field references: ubiquiti-community/go-unifi's generated RADIUSProfile/WLAN
//! models; this adapter uses the existing maintained verified session transport.
use crate::{config::validate_resource_id, session::SessionClient, Error};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
};

const LIMIT: usize = 400;
fn invalid_address(ip: IpAddr) -> bool {
    ip.is_unspecified()
        || ip.is_multicast()
        || ip.is_loopback()
        || matches!(ip, IpAddr::V4(v4) if v4.is_broadcast())
}
fn malformed() -> Error {
    Error::Malformed("enterprise Wi-Fi inventory")
}
fn text<'a>(row: &'a Value, key: &str) -> Result<&'a str, Error> {
    row.get(key).and_then(Value::as_str).ok_or_else(malformed)
}
fn id(row: &Value) -> Result<String, Error> {
    let id = text(row, "_id")?;
    validate_resource_id(id)?;
    Ok(id.into())
}
fn label(row: &Value, max: usize) -> Result<String, Error> {
    let name = text(row, "name")?;
    if name.is_empty() || name.len() > max || name.chars().any(char::is_control) {
        return Err(malformed());
    }
    Ok(name.into())
}
fn mac(value: &str) -> Result<String, Error> {
    let parts: Vec<_> = value.split(':').collect();
    if parts.len() != 6
        || parts
            .iter()
            .any(|p| p.len() != 2 || !p.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(malformed());
    }
    Ok(value.to_ascii_lowercase())
}
fn boolean(row: &Value, key: &str) -> Result<Option<bool>, Error> {
    match row.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(v)) => Ok(Some(*v)),
        _ => Err(malformed()),
    }
}
fn endpoint(row: &Value) -> Result<RadiusEndpoint, Error> {
    let address = match row.get("ip") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(Value::String(s)) => Some(s.parse().map_err(|_| malformed())?),
        _ => return Err(malformed()),
    };
    let port = match row.get("port") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(Value::String(s)) => Some(s.parse::<u16>().map_err(|_| malformed())?),
        Some(v) => Some(
            v.as_u64()
                .and_then(|p| u16::try_from(p).ok())
                .ok_or_else(malformed)?,
        ),
    };
    if port == Some(0) || address.is_some_and(|ip: IpAddr| invalid_address(ip)) {
        return Err(malformed());
    }
    Ok(RadiusEndpoint { address, port })
}
fn endpoints(row: &Value, key: &str) -> Result<Vec<RadiusEndpoint>, Error> {
    let Some(value) = row.get(key) else {
        return Ok(vec![]);
    };
    let rows = value.as_array().ok_or_else(malformed)?;
    if rows.len() > 8 {
        return Err(Error::LimitExceeded("RADIUS endpoints"));
    }
    rows.iter().map(endpoint).collect()
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct RadiusEndpoint {
    pub address: Option<IpAddr>,
    pub port: Option<u16>,
}
#[derive(Clone, Debug, Serialize)]
pub struct RadiusProfileView {
    pub id: String,
    pub label: String,
    pub authentication_servers: Vec<RadiusEndpoint>,
    pub accounting_servers: Vec<RadiusEndpoint>,
    pub router_authentication: Option<bool>,
    pub accounting_enabled: Option<bool>,
    pub tls_enabled: Option<bool>,
    pub dynamic_vlan: Option<bool>,
}
#[derive(Clone, Debug, Serialize)]
pub struct NasView {
    pub id: String,
    pub label: String,
    pub address: Option<IpAddr>,
    pub connected: Option<bool>,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PreparationIssue {
    UnsupportedSecurity,
    UnknownSecurityOptions,
    WifiLocked,
    MacAuthentication,
    DynamicVlan,
    ExistingRadiusTls,
    MissingRadiusProfile,
    UnknownApScope,
    MissingSelectedAp,
    NoAccessPoints,
    OfflineAccessPoint,
    UnknownNasAddress,
    DuplicateNasAddress,
    PriorSharedKeyUnavailable,
}
#[derive(Clone, Debug, Serialize)]
pub struct EnterpriseCandidate {
    pub wifi_id: String,
    pub label: String,
    pub network_id: String,
    pub enabled: bool,
    pub current_security: String,
    pub current_profile: Option<RadiusProfileView>,
    pub access_points: Vec<NasView>,
    pub issues: Vec<PreparationIssue>,
}
/// No Serialize/Debug: raw Wi-Fi records include private material needed by a
/// later guarded update. This discovery object alone never authorizes a write.
pub struct EnterpriseInventory {
    wifi: BTreeMap<String, Value>,
    profiles: BTreeMap<String, RadiusProfileView>,
    raw_profiles: BTreeMap<String, Value>,
    devices: BTreeMap<String, (String, NasView)>,
    groups: BTreeMap<String, Option<BTreeSet<String>>>,
}
impl EnterpriseInventory {
    /// Bounded diagnostics for unsupported/unset security switches. No shared
    /// passwords or raw controller documents leave the adapter.
    pub fn security_options(
        &self,
        wifi: &str,
    ) -> Result<BTreeMap<&'static str, Option<bool>>, Error> {
        validate_resource_id(wifi)?;
        let row = self.wifi_row(wifi)?;
        [
            "radius_mac_auth_enabled",
            "hotspot2conf_enabled",
            "private_preshared_keys_enabled",
        ]
        .into_iter()
        .map(|key| Ok((key, boolean(row, key)?)))
        .collect()
    }
    pub(crate) fn wifi_row(&self, id: &str) -> Result<&Value, Error> {
        self.wifi.get(id).ok_or(Error::Missing)
    }
    pub(crate) fn profile_row(&self, id: &str) -> Result<&Value, Error> {
        self.raw_profiles.get(id).ok_or(Error::Missing)
    }
    pub(crate) fn profile_row_optional(&self, id: &str) -> Option<&Value> {
        self.raw_profiles.get(id)
    }
    pub(crate) fn has_profile(&self, id: &str) -> bool {
        self.raw_profiles.contains_key(id)
    }
    pub(crate) fn only_builtin_radius_profiles(&self) -> bool {
        self.raw_profiles.values().all(|row| {
            row.get("attr_no_delete").and_then(Value::as_bool) == Some(true)
                && row
                    .get("attr_hidden_id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| id.eq_ignore_ascii_case("default"))
        })
    }
    pub(crate) fn profile_is_referenced(&self, id: &str) -> bool {
        self.wifi
            .values()
            .any(|w| w.get("radiusprofile_id").and_then(Value::as_str) == Some(id))
    }
    pub fn parse(
        wifi: Vec<Value>,
        profiles: Vec<Value>,
        devices: Vec<Value>,
        groups: Vec<Value>,
    ) -> Result<Self, Error> {
        for rows in [&wifi, &profiles, &devices, &groups] {
            if rows.len() > LIMIT
                || serde_json::to_vec(rows).map_err(|_| malformed())?.len() > 256 * 1024
            {
                return Err(Error::LimitExceeded("enterprise inventory"));
            }
        }
        let mut out = Self {
            wifi: BTreeMap::new(),
            profiles: BTreeMap::new(),
            raw_profiles: BTreeMap::new(),
            devices: BTreeMap::new(),
            groups: BTreeMap::new(),
        };
        for row in wifi {
            let key = id(&row)?;
            if out.wifi.insert(key, row).is_some() {
                return Err(malformed());
            }
        }
        for row in profiles {
            let key = id(&row)?;
            let value = RadiusProfileView {
                id: key.clone(),
                label: label(&row, 128)?,
                authentication_servers: endpoints(&row, "auth_servers")?,
                accounting_servers: endpoints(&row, "acct_servers")?,
                router_authentication: boolean(&row, "use_usg_auth_server")?,
                accounting_enabled: boolean(&row, "accounting_enabled")?,
                tls_enabled: boolean(&row, "tls_enabled")?,
                dynamic_vlan: boolean(&row, "vlan_enabled")?,
            };
            out.raw_profiles.insert(key.clone(), row);
            if out.profiles.insert(key, value).is_some() {
                return Err(malformed());
            }
        }
        for row in devices {
            if row.get("type").and_then(Value::as_str) != Some("uap")
                || boolean(&row, "adopted")? != Some(true)
            {
                continue;
            }
            let key = id(&row)?;
            let hardware = mac(text(&row, "mac")?)?;
            let address = match row.get("ip") {
                None | Some(Value::Null) => None,
                Some(Value::String(v)) => {
                    let ip: IpAddr = v.parse().map_err(|_| malformed())?;
                    if invalid_address(ip) {
                        None
                    } else {
                        Some(ip)
                    }
                }
                _ => return Err(malformed()),
            };
            let connected = match row.get("state") {
                None | Some(Value::Null) => None,
                Some(v) => Some(v.as_i64().ok_or_else(malformed)? == 1),
            };
            let view = NasView {
                id: key.clone(),
                label: row
                    .get("name")
                    .map(|_| label(&row, 128))
                    .transpose()?
                    .unwrap_or_else(|| "Access point".into()),
                address,
                connected,
            };
            if out.devices.values().any(|(known, _)| known == &hardware)
                || out.devices.insert(key, (hardware, view)).is_some()
            {
                return Err(malformed());
            }
        }
        for row in groups {
            let key = id(&row)?;
            let set = match row.get("device_macs") {
                None | Some(Value::Null) => None,
                Some(value) => {
                    let members = value.as_array().ok_or_else(malformed)?;
                    if members.len() > 128 {
                        return Err(Error::LimitExceeded("AP group members"));
                    }
                    let mut set = BTreeSet::new();
                    for m in members {
                        if !set.insert(mac(m.as_str().ok_or_else(malformed)?)?) {
                            return Err(malformed());
                        }
                    }
                    Some(set)
                }
            };
            if out.groups.insert(key, set).is_some() {
                return Err(malformed());
            }
        }
        Ok(out)
    }
    pub fn radius_profiles(&self) -> Vec<RadiusProfileView> {
        self.profiles.values().cloned().collect()
    }
    pub fn candidates(&self, network: &str) -> Result<Vec<EnterpriseCandidate>, Error> {
        validate_resource_id(network)?;
        let ids: Vec<_> = self
            .wifi
            .iter()
            .filter(|(_, row)| row.get("networkconf_id").and_then(Value::as_str) == Some(network))
            .map(|(id, _)| id)
            .collect();
        if ids.len() > 32 {
            return Err(Error::LimitExceeded("selected enterprise Wi-Fi"));
        }
        ids.into_iter()
            .map(|id| self.candidate(network, id))
            .collect()
    }
    pub fn candidate(&self, network: &str, wifi: &str) -> Result<EnterpriseCandidate, Error> {
        validate_resource_id(network)?;
        validate_resource_id(wifi)?;
        let row = self.wifi.get(wifi).ok_or(Error::Missing)?;
        if text(row, "networkconf_id")? != network {
            return Err(Error::Missing);
        }
        let security = text(row, "security")?;
        let mut issues = vec![];
        if !matches!(security, "wpapsk" | "wpaeap" | "open") {
            issues.push(PreparationIssue::UnsupportedSecurity);
        }
        if boolean(row, "attr_no_edit")? == Some(true) {
            issues.push(PreparationIssue::WifiLocked);
        }
        match boolean(row, "radius_mac_auth_enabled")? {
            Some(true) => issues.push(PreparationIssue::MacAuthentication),
            None => issues.push(PreparationIssue::UnknownSecurityOptions),
            Some(false) => {}
        }
        let private_keys_present = match row.get("private_preshared_keys") {
            None | Some(Value::Null) => false,
            Some(Value::Array(keys)) if keys.len() <= 128 => !keys.is_empty(),
            Some(Value::Array(_)) => return Err(Error::LimitExceeded("private Wi-Fi keys")),
            _ => return Err(malformed()),
        };
        let private_keys_enabled = boolean(row, "private_preshared_keys_enabled")?;
        if boolean(row, "hotspot2conf_enabled")? != Some(false)
            || private_keys_present
            || private_keys_enabled == Some(true)
        {
            issues.push(PreparationIssue::UnknownSecurityOptions);
        }
        if security == "wpapsk"
            && row
                .get("x_passphrase")
                .and_then(Value::as_str)
                .is_none_or(|p| p.len() < 8 || p.bytes().all(|b| b == b'*'))
        {
            issues.push(PreparationIssue::PriorSharedKeyUnavailable);
        }
        let profile = match row
            .get("radiusprofile_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        {
            Some(id) => {
                validate_resource_id(id)?;
                self.profiles.get(id).cloned()
            }
            None => None,
        };
        if security == "wpaeap" {
            if let Some(p) = &profile {
                if p.dynamic_vlan != Some(false) {
                    issues.push(PreparationIssue::DynamicVlan);
                }
                if p.tls_enabled != Some(false) {
                    issues.push(PreparationIssue::ExistingRadiusTls);
                }
            } else {
                issues.push(PreparationIssue::MissingRadiusProfile);
            }
        }
        let selected = match row.get("ap_group_mode").and_then(Value::as_str) {
            Some("all") => Some(
                self.devices
                    .values()
                    .map(|(m, _)| m.clone())
                    .collect::<BTreeSet<_>>(),
            ),
            Some("groups") => {
                let ids = row
                    .get("ap_group_ids")
                    .and_then(Value::as_array)
                    .ok_or_else(malformed)?;
                if ids.is_empty() || ids.len() > 16 {
                    return Err(malformed());
                }
                let mut selected = BTreeSet::new();
                let mut seen = BTreeSet::new();
                let mut complete = true;
                for group in ids {
                    let id = group.as_str().ok_or_else(malformed)?;
                    validate_resource_id(id)?;
                    if !seen.insert(id) {
                        return Err(malformed());
                    }
                    if let Some(Some(members)) = self.groups.get(id) {
                        selected.extend(members.iter().cloned());
                    } else {
                        complete = false;
                    }
                }
                if complete {
                    Some(selected)
                } else {
                    None
                }
            }
            _ => None,
        };
        let mut aps = vec![];
        if let Some(selected) = selected {
            if selected.len() > 128 {
                return Err(Error::LimitExceeded("selected access points"));
            }
            for hardware in selected {
                if let Some((_, ap)) = self.devices.values().find(|(m, _)| m == &hardware) {
                    aps.push(ap.clone());
                } else {
                    issues.push(PreparationIssue::MissingSelectedAp);
                }
            }
        } else {
            issues.push(PreparationIssue::UnknownApScope);
        }
        aps.sort_by(|a, b| a.id.cmp(&b.id));
        if aps.is_empty() {
            issues.push(PreparationIssue::NoAccessPoints);
        }
        if aps.iter().any(|a| a.connected != Some(true)) {
            issues.push(PreparationIssue::OfflineAccessPoint);
        }
        if aps.iter().any(|a| a.address.is_none()) {
            issues.push(PreparationIssue::UnknownNasAddress);
        }
        let addresses: Vec<_> = aps.iter().filter_map(|a| a.address).collect();
        if addresses.iter().collect::<BTreeSet<_>>().len() != addresses.len() {
            issues.push(PreparationIssue::DuplicateNasAddress);
        }
        let mut unique = vec![];
        for issue in issues {
            if !unique.contains(&issue) {
                unique.push(issue);
            }
        }
        let issues = unique;
        Ok(EnterpriseCandidate {
            wifi_id: wifi.into(),
            label: label(row, 32)?,
            network_id: network.into(),
            enabled: boolean(row, "enabled")?.ok_or_else(malformed)?,
            current_security: security.into(),
            current_profile: profile,
            access_points: aps,
            issues,
        })
    }
}
impl SessionClient {
    pub async fn enterprise_inventory(&self, site: &str) -> Result<EnterpriseInventory, Error> {
        self.selected(site)?;
        let wifi = self.collection(&format!("s/{site}/rest/wlanconf")).await?;
        let profiles = self
            .collection(&format!("s/{site}/rest/radiusprofile"))
            .await?;
        let devices = self.collection(&format!("s/{site}/stat/device")).await?;
        let groups = self.provisioning_ap_groups(site).await?;
        EnterpriseInventory::parse(wifi, profiles, devices, groups)
    }
}
