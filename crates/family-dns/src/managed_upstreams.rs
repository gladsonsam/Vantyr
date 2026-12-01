//! Translation between shared desired settings and the resolver's validated configuration.
use crate::config::{
    Config, EncryptedUpstreamSpec, RouteSpec, RouteTarget, UpstreamSelectionConfig,
};
use serde::{Deserialize, Serialize};
use vantyr_network_dns_settings::{UpstreamGroup, UpstreamSettings};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UpstreamBaseline {
    pub upstreams: Vec<String>,
    pub encrypted_upstreams: Vec<EncryptedUpstreamSpec>,
    pub upstream_routes: Vec<RouteSpec>,
    pub upstream_fallback: Option<RouteTarget>,
    pub selection: UpstreamSelectionConfig,
}
impl UpstreamBaseline {
    pub fn capture(config: &Config) -> Self {
        Self {
            upstreams: config.upstreams.clone(),
            encrypted_upstreams: config.encrypted_upstreams.clone(),
            upstream_routes: config.upstream_routes.clone(),
            upstream_fallback: config.upstream_fallback.clone(),
            selection: config.upstream_selection,
        }
    }
    pub fn restore(&self, config: &mut Config) {
        config.upstreams = self.upstreams.clone();
        config.encrypted_upstreams = self.encrypted_upstreams.clone();
        config.upstream_routes = self.upstream_routes.clone();
        config.upstream_fallback = self.upstream_fallback.clone();
        config.upstream_selection = self.selection;
    }
}
fn convert<T: serde::de::DeserializeOwned>(value: &impl Serialize) -> anyhow::Result<T> {
    Ok(serde_json::from_value(serde_json::to_value(value)?)?)
}
pub fn apply(config: &mut Config, settings: &UpstreamSettings) -> anyhow::Result<()> {
    settings.validate()?;
    match &settings.primary {
        UpstreamGroup::Plain { upstreams } => {
            config.upstreams = upstreams.clone();
            config.encrypted_upstreams.clear();
        }
        UpstreamGroup::Encrypted { upstreams } => {
            config.upstreams.clear();
            config.encrypted_upstreams = convert(upstreams)?;
        }
        UpstreamGroup::Default {} => anyhow::bail!("A primary upstream group is required"),
    }
    config.upstream_routes = settings
        .routes
        .iter()
        .map(|r| {
            Ok(RouteSpec {
                suffix: format!("{}.", r.suffix.trim_end_matches('.').to_ascii_lowercase()),
                target: convert(&r.target)?,
                fallback: None,
            })
        })
        .collect::<anyhow::Result<_>>()?;
    config.upstream_fallback = settings.fallback.as_ref().map(convert).transpose()?;
    config.upstream_selection.strategy = convert(&settings.strategy)?;
    config.upstream_selection.concurrency = settings.concurrency;
    config.validate()?;
    Ok(())
}
