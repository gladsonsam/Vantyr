//! Single-attempt creation primitives. The caller durably records intent
//! before each write and the returned ID before any subsequent controller I/O.
//! No name-based adoption, retry, automatic compensation or secret in a plan.
use crate::{
    config::validate_resource_id,
    session::SessionClient,
    session_provision::{NetworkSelection, ProvisioningDraft},
    ControllerIdentity, Error,
};
use chrono::{DateTime, Duration, Utc};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::net::Ipv4Addr;

pub const CONTRACT: &str = "session-network-wifi-create-v1";

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CreationPlan {
    pub identity: ControllerIdentity,
    pub draft: ProvisioningDraft,
    pub dns_address: Ipv4Addr,
    pub existing_network_fingerprint: Option<String>,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub fingerprint: String,
}

fn invalid() -> Error {
    Error::InvalidPlan("Network creation preview is invalid".into())
}
fn digest(value: &impl Serialize) -> Result<String, Error> {
    let bytes = serde_json::to_vec(value).map_err(|_| invalid())?;
    Ok(Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}
pub(crate) fn configuration_fingerprint(value: &Value) -> Result<String, Error> {
    digest(value)
}
impl CreationPlan {
    pub fn new(
        identity: ControllerIdentity,
        draft: ProvisioningDraft,
        dns_address: Ipv4Addr,
        inventory: &crate::session_provision::ProvisioningInventory,
        now: DateTime<Utc>,
    ) -> Result<Self, Error> {
        if identity.api_doc_version != CONTRACT || !dns_address.is_private() {
            return Err(invalid());
        }
        validate_resource_id(&identity.site_id)?;
        inventory.validate(&draft)?;
        if let NetworkSelection::Existing { network_id } = &draft.network {
            if !inventory.network_uses_dns(network_id, dns_address) {
                return Err(Error::InvalidPlan("home_dns_required".into()));
            }
        }
        let existing_network_fingerprint = match &draft.network {
            NetworkSelection::Existing { network_id } => Some(
                inventory
                    .network_fingerprint(network_id)
                    .ok_or_else(invalid)?
                    .to_owned(),
            ),
            NetworkSelection::New { .. } => None,
        };
        let mut result = Self {
            identity,
            draft,
            dns_address,
            existing_network_fingerprint,
            created_at: now,
            expires_at: now + Duration::minutes(5),
            fingerprint: String::new(),
        };
        result.fingerprint = result.calculate()?;
        Ok(result)
    }
    fn calculate(&self) -> Result<String, Error> {
        digest(&(
            &self.identity,
            &self.draft,
            self.dns_address,
            &self.existing_network_fingerprint,
            self.created_at,
            self.expires_at,
        ))
    }
    pub fn validate(
        &self,
        client: &SessionClient,
        now: DateTime<Utc>,
        recovery: bool,
    ) -> Result<(), Error> {
        if self.identity.api_doc_version != CONTRACT
            || self.identity.authority != client.authority()
            || self.fingerprint != self.calculate()?
            || !self.dns_address.is_private()
            || self.expires_at - self.created_at != Duration::minutes(5)
        {
            return Err(invalid());
        }
        client.selected(&self.identity.site_id)?;
        if !recovery && (now < self.created_at || now >= self.expires_at) {
            return Err(Error::PlanExpired);
        }
        Ok(())
    }
    pub(crate) fn network_body(&self) -> Result<Value, Error> {
        let NetworkSelection::New { settings: n } = &self.draft.network else {
            return Err(invalid());
        };
        Ok(
            json!({"name":n.name,"purpose":"corporate","networkgroup":"LAN","gateway_type":"default",
            "enabled":true,"vlan_enabled":true,"vlan":n.vlan_id,"ip_subnet":n.gateway_cidr,
            "dhcpd_enabled":true,"dhcpd_start":n.dhcp_start,"dhcpd_stop":n.dhcp_end,
            "dhcpd_leasetime":86400,
            "dhcpd_dns_enabled":true,"dhcpd_dns_1":self.dns_address,"dhcpd_dns_2":"",
            "dhcpd_dns_3":"","dhcpd_dns_4":"","dhcpd_gateway_enabled":false,
            "ipv6_interface_type":"none","dhcpdv6_enabled":false}),
        )
    }
    fn wifi_body(&self, network: &str, key: &SecretString) -> Result<Value, Error> {
        validate_resource_id(network)?;
        let secret = key.expose_secret();
        if !(16..=63).contains(&secret.len()) || !secret.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(invalid());
        }
        let w = &self.draft.wifi;
        Ok(
            json!({"name":w.name,"networkconf_id":network,"usergroup_id":w.user_group_id,
            "wlangroup_id":w.wlan_group_id,"ap_group_ids":w.ap_group_ids,"enabled":false,
            "hide_ssid":false,"is_guest":false,"security":"wpapsk","wpa_mode":"wpa2",
            "wpa_enc":"ccmp","x_passphrase":secret,"uapsd_enabled":false,
            "schedule_enabled":false,"schedule":[],"wlan_bands":["2g","5g"]}),
        )
    }
}

/// An acknowledgement is not read-back verification. Even when the ID is
/// known, save it durably before attempting read-back. None is uncertain,
/// never an instruction to CREATE again or search by a friendly name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreationAck {
    pub resource_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreationPresence {
    pub network: bool,
    pub wifi: bool,
}

/// Opaque evidence from the exact encrypted-key/ID receipts, never a browser
/// claim that an arbitrary disabled SSID belongs to this app. Portal changes
/// may alter only enabled/is_guest; all other original configuration is pinned.
pub struct PreparedWifi {
    pub(crate) authority: String,
    pub(crate) site: String,
    pub(crate) network: String,
    pub(crate) wifi: String,
    pub(crate) network_fingerprint: String,
    pub(crate) wifi_fingerprint: String,
    pub(crate) original_wifi_fingerprint: Option<String>,
    pub(crate) source_fingerprint: String,
    ssid: String,
    network_label: String,
    ipv4_subnet: String,
    enabled: bool,
}
impl PreparedWifi {
    pub fn site(&self) -> &str {
        &self.site
    }
    pub fn network_id(&self) -> &str {
        &self.network
    }
    pub fn wifi_id(&self) -> &str {
        &self.wifi
    }
    pub fn ssid(&self) -> &str {
        &self.ssid
    }
    pub fn enabled(&self) -> bool {
        self.enabled
    }
    pub fn network_fingerprint(&self) -> &str {
        &self.network_fingerprint
    }
    pub fn wifi_fingerprint(&self) -> &str {
        &self.wifi_fingerprint
    }
    pub fn phone_network(&self) -> crate::session::PhoneNetwork {
        crate::session::PhoneNetwork {
            network_id: self.network.clone(),
            label: self.network_label.clone(),
            ipv4_subnet: self.ipv4_subnet.clone(),
            wifi_ssids: vec![self.ssid.clone()],
        }
    }
}

pub(crate) fn prepared_wifi_fingerprint(raw: &Value) -> Result<String, Error> {
    match (
        raw.get("enabled").and_then(Value::as_bool),
        raw.get("is_guest").and_then(Value::as_bool),
    ) {
        (Some(false), Some(false)) | (Some(true), Some(true)) => {}
        _ => return Err(Error::StalePlan),
    }
    let mut original = raw.clone();
    original["enabled"] = json!(false);
    original["is_guest"] = json!(false);
    // The detail endpoint adds live AP broadcast telemetry; list replies omit
    // it, and enabling the SSID changes it. Pin configuration, not AP activity.
    // An empty array also preserves pins from disabled detail readbacks.
    original["broadcasting_aps"] = json!([]);
    digest(&original)
}

// Secret-bearing bodies have no Debug/Serialize implementation on this type.
pub(crate) struct CreationRequest {
    pub(crate) wifi: bool,
    pub(crate) body: Value,
}
/// Opaque preflight result. The app rechecks its current parent/session/lease
/// after preflight I/O, then consumes this value once immediately before POST.
pub struct PreparedCreation {
    authority: String,
    site: String,
    expires_at: DateTime<Utc>,
    request: CreationRequest,
}
impl PreparedCreation {
    /// The app's durable operation lease may expire before the preview does.
    /// A delayed task can shorten this deadline, never extend the reviewed one.
    pub fn expires_no_later_than(mut self, deadline: DateTime<Utc>) -> Self {
        self.expires_at = self.expires_at.min(deadline);
        self
    }
}
fn ack(value: Value) -> CreationAck {
    let id = value
        .get("data")
        .and_then(Value::as_array)
        .filter(|a| a.len() == 1)
        .and_then(|a| a[0].get("_id"))
        .and_then(Value::as_str)
        .filter(|id| validate_resource_id(id).is_ok())
        .map(str::to_owned);
    CreationAck { resource_id: id }
}
fn matches_body(raw: &Value, expected: &Value) -> bool {
    expected.as_object().is_some_and(|fields| {
        fields.iter().all(|(k, v)| {
            // AP-group based Wi-Fi omits the legacy default WLAN-group ID.
            // Keep non-default groups and the explicit AP selection strict.
            if k == "wlangroup_id"
                && v.as_str() == Some("000000000000000000000001")
                && raw.get(k).is_none()
                && expected
                    .get("ap_group_ids")
                    .and_then(Value::as_array)
                    .is_some_and(|groups| !groups.is_empty())
            {
                return true;
            }
            // UniFi omits this disabled IPv6 DHCP flag when IPv6 is off.
            // An explicit true/null or any other IPv6 mode must still fail.
            if k == "dhcpdv6_enabled"
                && *v == Value::Bool(false)
                && raw.get(k).is_none()
                && raw.get("ipv6_interface_type").and_then(Value::as_str) == Some("none")
            {
                return true;
            }
            if k == "vlan" {
                return raw
                    .get(k)
                    .and_then(|x| x.as_u64().or_else(|| x.as_str()?.parse().ok()))
                    == v.as_u64();
            }
            if k == "ap_group_ids" || k == "wlan_bands" {
                let sorted = |v: &Value| -> Option<std::collections::BTreeSet<String>> {
                    v.as_array()?
                        .iter()
                        .map(|v| v.as_str().map(str::to_owned))
                        .collect()
                };
                return raw.get(k).and_then(sorted) == sorted(v);
            }
            raw.get(k) == Some(v)
        })
    })
}

impl SessionClient {
    pub async fn prepared_wifi_ownership(
        &self,
        plan: &CreationPlan,
        network: &str,
        wifi: &str,
        key: &SecretString,
        created_network_fingerprint: Option<&str>,
        wifi_fingerprint: &str,
    ) -> Result<PreparedWifi, Error> {
        self.prepared_wifi_ownership_inner(
            plan,
            network,
            wifi,
            key,
            created_network_fingerprint,
            wifi_fingerprint,
            None,
        )
        .await
    }
    /// Compose the original creation receipt with a separately approved and
    /// currently verified account-sign-in transition. No router write occurs.
    pub async fn prepared_wifi_ownership_after_enterprise(
        &self,
        plan: &CreationPlan,
        network: &str,
        wifi: &str,
        key: &SecretString,
        created_network_fingerprint: Option<&str>,
        wifi_fingerprint: &str,
        enterprise: &crate::session_enterprise_execute::EnterprisePlan,
        journal: &crate::session_enterprise_execute::EnterpriseJournal,
    ) -> Result<PreparedWifi, Error> {
        self.prepared_wifi_ownership_inner(
            plan,
            network,
            wifi,
            key,
            created_network_fingerprint,
            wifi_fingerprint,
            Some((enterprise, journal)),
        )
        .await
    }
    async fn prepared_wifi_ownership_inner(
        &self,
        plan: &CreationPlan,
        network: &str,
        wifi: &str,
        key: &SecretString,
        created_network_fingerprint: Option<&str>,
        wifi_fingerprint: &str,
        transition: Option<(
            &crate::session_enterprise_execute::EnterprisePlan,
            &crate::session_enterprise_execute::EnterpriseJournal,
        )>,
    ) -> Result<PreparedWifi, Error> {
        plan.validate(self, Utc::now(), true)?;
        validate_resource_id(network)?;
        validate_resource_id(wifi)?;
        let expected_network = match &plan.draft.network {
            NetworkSelection::Existing { network_id }
                if network_id == network && created_network_fingerprint.is_none() =>
            {
                plan.existing_network_fingerprint
                    .as_deref()
                    .ok_or_else(invalid)?
            }
            NetworkSelection::New { .. } => created_network_fingerprint.ok_or_else(invalid)?,
            _ => return Err(invalid()),
        };
        let net = self.network(&plan.identity.site_id, network).await?;
        if digest(&net.raw)? != expected_network {
            return Err(Error::StalePlan);
        }
        if !net.enabled
            || !matches!(net.purpose.as_str(), "corporate" | "guest")
            || net.raw.get("dhcpd_enabled") != Some(&json!(true))
            || net.raw.get("ipv6_interface_type").and_then(Value::as_str) != Some("none")
        {
            return Err(Error::Unsupported("prepared Wi-Fi network"));
        }
        let range = net
            .raw
            .get("ip_subnet")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<ipnet::Ipv4Net>().ok())
            .ok_or_else(invalid)?;
        if !range.network().is_private() || !range.broadcast().is_private() {
            return Err(invalid());
        }
        let rows = self
            .collection(&format!("s/{}/rest/wlanconf/{wifi}", plan.identity.site_id))
            .await?;
        let raw = rows
            .first()
            .filter(|_| rows.len() == 1)
            .ok_or(Error::Missing)?;
        if raw.get("_id").and_then(Value::as_str) != Some(wifi) {
            return Err(Error::StalePlan);
        }
        let effective_fingerprint = prepared_wifi_fingerprint(raw)?;
        let reconstructed = if let Some((enterprise, journal)) = transition {
            if enterprise.review().identity.site_id != plan.identity.site_id
                || enterprise.review().network_id != network
                || enterprise.review().wifi_id != wifi
            {
                return Err(Error::StalePlan);
            }
            Some(
                enterprise
                    .original_created_wifi(self, journal, raw, key, wifi_fingerprint)
                    .await?,
            )
        } else {
            None
        };
        if reconstructed.is_none() && effective_fingerprint != wifi_fingerprint {
            return Err(Error::StalePlan);
        }
        let mut original = reconstructed.unwrap_or_else(|| raw.clone());
        original["enabled"] = json!(false);
        original["is_guest"] = json!(false);
        if !matches_body(&original, &plan.wifi_body(network, key)?) {
            return Err(Error::StalePlan);
        }
        Ok(PreparedWifi {
            authority: self.authority(),
            site: plan.identity.site_id.clone(),
            network: network.into(),
            wifi: wifi.into(),
            network_fingerprint: expected_network.into(),
            wifi_fingerprint: effective_fingerprint,
            original_wifi_fingerprint: transition.map(|_| wifi_fingerprint.into()),
            source_fingerprint: plan.fingerprint.clone(),
            ssid: plan.draft.wifi.name.clone(),
            network_label: net.name,
            ipv4_subnet: range.trunc().to_string(),
            enabled: raw["enabled"] == true,
        })
    }
    /// Read complete bounded collections by exact journaled IDs. A matching
    /// name never stands in for an absent ID. Unlike a detail endpoint's 404,
    /// a successful collection read can establish absence for manual recovery.
    pub async fn creation_resource_presence(
        &self,
        plan: &CreationPlan,
        network: Option<&str>,
        wifi: Option<&str>,
    ) -> Result<CreationPresence, Error> {
        plan.validate(self, Utc::now(), true)?;
        for id in [network, wifi].into_iter().flatten() {
            validate_resource_id(id)?;
        }
        let networks = self
            .collection(&format!("s/{}/rest/networkconf", plan.identity.site_id))
            .await?;
        let wlans = self
            .collection(&format!("s/{}/rest/wlanconf", plan.identity.site_id))
            .await?;
        let ids = |rows: &[Value]| -> Result<std::collections::BTreeSet<String>, Error> {
            let mut ids = std::collections::BTreeSet::new();
            for row in rows {
                let id = row
                    .get("_id")
                    .and_then(Value::as_str)
                    .ok_or(Error::Malformed("creation presence"))?;
                validate_resource_id(id)?;
                if !ids.insert(id.to_owned()) {
                    return Err(Error::Malformed("creation presence"));
                }
            }
            Ok(ids)
        };
        let networks = ids(&networks)?;
        let wlans = ids(&wlans)?;
        Ok(CreationPresence {
            network: network.is_some_and(|id| networks.contains(id)),
            wifi: wifi.is_some_and(|id| wlans.contains(id)),
        })
    }

    /// A lost reply without an ID cannot adopt anything by name. It can only
    /// be cleared after complete LAN/WLAN inventory proves the original name,
    /// VLAN, LAN subnet and SSID have no matching resource. Pre-existing router
    /// service reservations cannot be adopted as a created resource. Any LAN
    /// conflict or incomplete inventory remains uncertain; this never writes.
    pub async fn verify_unacknowledged_network_absent(
        &self,
        plan: &CreationPlan,
    ) -> Result<(), Error> {
        plan.validate(self, Utc::now(), true)?;
        if !matches!(plan.draft.network, NetworkSelection::New { .. }) {
            return Err(invalid());
        }
        if self
            .application_version_for_site(&plan.identity.site_id)
            .await?
            != plan.identity.application_version
        {
            return Err(Error::StalePlan);
        }
        self.provisioning_inventory(&plan.identity.site_id)
            .await?
            .validate_new_resources_absent(&plan.draft)
    }
    async fn creation_identity(
        &self,
        plan: &CreationPlan,
        now: DateTime<Utc>,
    ) -> Result<(), Error> {
        plan.validate(self, now, false)?;
        if self
            .application_version_for_site(&plan.identity.site_id)
            .await?
            != plan.identity.application_version
        {
            return Err(Error::StalePlan);
        }
        Ok(())
    }
    pub async fn prepare_network_creation(
        &self,
        plan: &CreationPlan,
        now: DateTime<Utc>,
    ) -> Result<PreparedCreation, Error> {
        self.creation_identity(plan, now).await?;
        self.provisioning_inventory(&plan.identity.site_id)
            .await?
            .validate(&plan.draft)?;
        let request = CreationRequest {
            wifi: false,
            body: plan.network_body()?,
        };
        plan.validate(self, Utc::now(), false)?;
        Ok(PreparedCreation {
            authority: self.authority(),
            site: plan.identity.site_id.clone(),
            expires_at: plan.expires_at,
            request,
        })
    }
    pub async fn verify_created_network(
        &self,
        plan: &CreationPlan,
        id: &str,
    ) -> Result<String, Error> {
        plan.validate(self, Utc::now(), true)?;
        let observed = self.network(&plan.identity.site_id, id).await?;
        if !matches_body(&observed.raw, &plan.network_body()?) {
            return Err(Error::StalePlan);
        }
        digest(&observed.raw)
    }
    pub async fn prepare_wifi_creation(
        &self,
        plan: &CreationPlan,
        network: &str,
        key: &SecretString,
        created_network_fingerprint: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<PreparedCreation, Error> {
        self.creation_identity(plan, now).await?;
        let expected_network = match &plan.draft.network {
            NetworkSelection::Existing { network_id }
                if network_id == network && created_network_fingerprint.is_none() =>
            {
                plan.existing_network_fingerprint
                    .as_deref()
                    .ok_or_else(invalid)?
            }
            NetworkSelection::New { .. } => created_network_fingerprint.ok_or_else(invalid)?,
            _ => return Err(invalid()),
        };
        let inventory = self.provisioning_inventory(&plan.identity.site_id).await?;
        inventory.validate_wifi(&plan.draft.wifi)?;
        if !inventory.networks.iter().any(|n| n.id == network) {
            return Err(Error::Missing);
        }
        if inventory.network_fingerprint(network) != Some(expected_network) {
            return Err(Error::StalePlan);
        }
        let request = CreationRequest {
            wifi: true,
            body: plan.wifi_body(network, key)?,
        };
        plan.validate(self, Utc::now(), false)?;
        Ok(PreparedCreation {
            authority: self.authority(),
            site: plan.identity.site_id.clone(),
            expires_at: plan.expires_at,
            request,
        })
    }
    pub async fn send_creation_once(
        &self,
        prepared: PreparedCreation,
    ) -> Result<CreationAck, Error> {
        if prepared.authority != self.authority() {
            return Err(invalid());
        }
        self.selected(&prepared.site)?;
        if Utc::now() >= prepared.expires_at {
            return Err(Error::PlanExpired);
        }
        let remaining = (prepared.expires_at - Utc::now())
            .to_std()
            .map_err(|_| Error::PlanExpired)?;
        let value = tokio::time::timeout(
            remaining,
            self.create_resource(&prepared.site, &prepared.request),
        )
        .await
        .map_err(|_| Error::Transport("resource creation deadline"))??;
        Ok(ack(value))
    }
    pub async fn verify_created_wifi(
        &self,
        plan: &CreationPlan,
        id: &str,
        network: &str,
        key: &SecretString,
    ) -> Result<String, Error> {
        plan.validate(self, Utc::now(), true)?;
        validate_resource_id(id)?;
        let rows = self
            .collection(&format!("s/{}/rest/wlanconf/{id}", plan.identity.site_id))
            .await?;
        let raw = rows
            .first()
            .filter(|_| rows.len() == 1)
            .ok_or(Error::Missing)?;
        if raw.get("_id").and_then(Value::as_str) != Some(id)
            || !matches_body(raw, &plan.wifi_body(network, key)?)
        {
            return Err(Error::StalePlan);
        }
        prepared_wifi_fingerprint(raw)
    }
}
