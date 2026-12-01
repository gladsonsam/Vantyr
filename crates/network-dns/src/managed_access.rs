use crate::config::{AdmissionConfig, Config};
use serde::{Deserialize, Serialize};
use vantyr_network_dns_settings::{AccessSettings, ClientAccess};
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AccessBaseline {
    pub clients: ClientAccess,
    pub admission: AdmissionConfig,
}
impl AccessBaseline {
    pub fn capture(config: &Config) -> Self {
        Self {
            clients: config.client_access.clone(),
            admission: config.admission.clone(),
        }
    }
    pub fn restore(&self, config: &mut Config) {
        config.client_access = self.clients.clone();
        config.admission = self.admission.clone();
    }
}
pub fn apply(config: &mut Config, settings: &AccessSettings) -> anyhow::Result<()> {
    settings.validate()?;
    config.client_access = settings.clients.clone();
    config.admission.enabled = settings.rate_limit.enabled;
    config.admission.prefix_v4 = 32;
    config.admission.prefix_v6 = 128;
    config.admission.queries_per_second = settings.rate_limit.queries_per_second;
    config.admission.burst = settings.rate_limit.burst;
    config.admission.whitelist = settings.canonical_exemptions()?;
    config.admission.any_guard = settings.refuse_any;
    config.validate()?;
    Ok(())
}
