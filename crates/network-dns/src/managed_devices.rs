//! Explicit inventory-device DNS overrides. Source addresses are weak associations,
//! never an inferred person/session or a grant to bypass household policy.
use crate::config::{Config, SafeSearchConfig};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;
use vantyr_network_dns_settings::{DeviceDnsSettings, UpstreamSettings};
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceSettings {
    pub client_addresses: Option<Vec<String>>,
    pub upstream_settings: Option<UpstreamSettings>,
    pub filtering_enabled: bool,
    pub log_queries: bool,
    pub safe_search: Option<SafeSearchConfig>,
}
impl DeviceSettings {
    pub fn from_shared(settings: &DeviceDnsSettings) -> anyhow::Result<Self> {
        settings.validate()?;
        let mut value: Self = serde_json::from_value(serde_json::to_value(settings)?)?;
        value.client_addresses = settings.canonical_addresses()?;
        Ok(value)
    }
    pub fn validate(&self) -> anyhow::Result<()> {
        let settings: DeviceDnsSettings = serde_json::from_value(serde_json::to_value(self)?)?;
        settings.validate()
    }
}
pub type DeviceBaselines = BTreeMap<Uuid, Option<DeviceSettings>>;
pub fn capture(
    local: &Config,
    desired: &BTreeMap<Uuid, DeviceDnsSettings>,
    previous: &DeviceBaselines,
) -> DeviceBaselines {
    desired
        .keys()
        .map(|id| {
            (
                *id,
                previous
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| local.device_dns.get(id).cloned()),
            )
        })
        .collect()
}
pub fn apply(
    config: &mut Config,
    desired: &BTreeMap<Uuid, DeviceDnsSettings>,
    previous: &DeviceBaselines,
) -> anyhow::Result<()> {
    for (id, original) in previous {
        if !desired.contains_key(id) {
            match original {
                Some(settings) => {
                    config.device_dns.insert(*id, settings.clone());
                }
                None => {
                    config.device_dns.remove(id);
                }
            }
        }
    }
    for (id, settings) in desired {
        let value = DeviceSettings::from_shared(settings)?;
        if value.client_addresses.is_none() && config.configured_device_index(id).is_none() {
            anyhow::bail!("Enter a client IP address or network for device {id}; the gateway has no existing mapping");
        }
        config.device_dns.insert(*id, value);
    }
    config.validate()?;
    Ok(())
}
