//! Read-only discovery over the official versioned Network API. All reads are
//! bounded by configured page size, page count and response byte limits.

use std::collections::BTreeMap;

use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::{
    capabilities::{Capabilities, Operation, Support},
    config::ControllerConfig,
    error::Error,
    model::{
        ApplicationInfo, ClientObservation, NetworkObservation, NetworkOverview, Page, SiteOverview,
    },
    transport::{Endpoint, RawResponse, Transport},
};

fn interpret_status(status: u16, label: &'static str) -> Result<(), Error> {
    match status {
        200..=299 => Ok(()),
        401 | 403 => Err(Error::AuthDenied),
        404 => Err(Error::Missing),
        405 | 501 => Err(Error::Unsupported(label)),
        429 | 500..=599 => Err(Error::Unavailable(label)),
        _ => Err(Error::Unavailable(label)),
    }
}

fn support_from_error(error: &Error) -> Support {
    match error {
        Error::AuthDenied => Support::AuthDenied,
        Error::Unsupported(_) => Support::Unsupported,
        Error::Unavailable(_) | Error::Transport(_) | Error::LimitExceeded(_) => {
            Support::Unavailable
        }
        _ => Support::Unknown,
    }
}

#[derive(Clone, Copy)]
enum PagedTarget<'a> {
    Sites,
    Networks(&'a str),
    Clients(&'a str),
}

impl PagedTarget<'_> {
    fn label(&self) -> &'static str {
        match self {
            Self::Sites => "sites",
            Self::Networks(_) => "networks",
            Self::Clients(_) => "clients",
        }
    }

    fn endpoint<'b>(&'b self, offset: u64, limit: u32) -> Endpoint<'b> {
        match self {
            Self::Sites => Endpoint::Sites { offset, limit },
            Self::Networks(site) => Endpoint::Networks {
                site,
                offset,
                limit,
            },
            Self::Clients(site) => Endpoint::Clients {
                site,
                offset,
                limit,
            },
        }
    }
}

pub struct Discovery<'a> {
    config: &'a ControllerConfig,
    transport: &'a dyn Transport,
}

impl<'a> Discovery<'a> {
    pub fn new(config: &'a ControllerConfig, transport: &'a dyn Transport) -> Self {
        Self { config, transport }
    }

    async fn fetch_page<T: DeserializeOwned>(
        &self,
        endpoint: Endpoint<'_>,
    ) -> Result<Page<T>, Error> {
        let label = endpoint.label();
        let raw = self.transport.get(endpoint).await?;
        interpret_status(raw.status, label)?;
        if raw.body.len() > self.config.max_body_bytes() {
            return Err(Error::LimitExceeded(label));
        }
        serde_json::from_slice(&raw.body).map_err(|_| Error::Malformed(label))
    }

    async fn collect<T: DeserializeOwned>(&self, target: PagedTarget<'_>) -> Result<Vec<T>, Error> {
        let label = target.label();
        let page_size = self.config.max_page_size();
        let max_pages = self.config.max_pages();
        let mut offset: u64 = 0;
        let mut total: u64 = 0;
        let mut collected = Vec::new();

        for _ in 0..max_pages {
            let endpoint = target.endpoint(offset, page_size);
            let page: Page<T> = self.fetch_page(endpoint).await?;
            if page.count < 0
                || page.limit < 0
                || page.offset < 0
                || page.total_count < 0
                || page.offset as u64 != offset
            {
                return Err(Error::NonAdvancingPagination(label));
            }
            total = page.total_count as u64;
            if page.data.is_empty() {
                if total > offset {
                    return Err(Error::NonAdvancingPagination(label));
                }
                return Ok(collected);
            }
            let advanced = page.data.len() as u64;
            collected.extend(page.data);
            offset = offset.saturating_add(advanced);
            if offset >= total {
                return Ok(collected);
            }
        }
        if offset < total {
            return Err(Error::LimitExceeded(label));
        }
        Ok(collected)
    }

    pub async fn info(&self) -> Result<ApplicationInfo, Error> {
        let raw: RawResponse = self.transport.get(Endpoint::Info).await?;
        interpret_status(raw.status, "info")?;
        if raw.body.len() > self.config.max_body_bytes() {
            return Err(Error::LimitExceeded("info"));
        }
        serde_json::from_slice(&raw.body).map_err(|_| Error::Malformed("info"))
    }

    pub async fn list_sites(&self) -> Result<Vec<SiteOverview>, Error> {
        self.collect(PagedTarget::Sites).await
    }

    pub async fn list_networks(&self, site: &str) -> Result<Vec<NetworkOverview>, Error> {
        if !self.config.is_site_allowed(site) {
            return Err(Error::SiteNotAllowed(site.to_owned()));
        }
        self.collect(PagedTarget::Networks(site)).await
    }

    pub async fn list_clients(&self, site: &str) -> Result<Vec<ClientObservation>, Error> {
        if !self.config.is_site_allowed(site) {
            return Err(Error::SiteNotAllowed(site.to_owned()));
        }
        self.collect(PagedTarget::Clients(site)).await
    }

    /// The integration endpoint lists CONNECTED clients, not historical inventory.
    /// Timestamp membership at the successful observation; `connectedAt` is a
    /// connection-start time and must never be presented as last-seen.
    pub async fn network_visibility(
        &self,
        site: &str,
    ) -> Result<crate::session_visibility::Visibility, Error> {
        let observed = self.list_clients(site).await?;
        connected_visibility(observed, chrono::Utc::now().timestamp_millis())
    }

    pub async fn network_detail(
        &self,
        site: &str,
        network: &str,
    ) -> Result<NetworkObservation, Error> {
        if !self.config.is_site_allowed(site) {
            return Err(Error::SiteNotAllowed(site.to_owned()));
        }
        let raw = self
            .transport
            .get(Endpoint::Network { site, network })
            .await?;
        interpret_status(raw.status, "network")?;
        if raw.body.len() > self.config.max_body_bytes() {
            return Err(Error::LimitExceeded("network"));
        }
        let value: Value =
            serde_json::from_slice(&raw.body).map_err(|_| Error::Malformed("network"))?;
        Ok(NetworkObservation::from_raw(value))
    }

    /// Discover version, allowed sites and bounded observations. A failed
    /// per-site read is recorded as a capability status rather than inferred as
    /// success; only `info` is required to proceed.
    pub async fn discover(&self) -> Result<DiscoveryReport, Error> {
        let info = self.info().await?;
        let mut capabilities = Capabilities::from_info(info.application_version);
        let sites = self.list_sites().await?;
        let allowed: Vec<SiteOverview> = sites
            .into_iter()
            .filter(|site| self.config.is_site_allowed(&site.id))
            .collect();

        let mut networks = BTreeMap::new();
        let mut clients = BTreeMap::new();
        for site in &allowed {
            match self.list_networks(&site.id).await {
                Ok(found) => {
                    networks.insert(site.id.clone(), found);
                }
                Err(error) => capabilities.record(Operation::Networks, support_from_error(&error)),
            }
            match self.list_clients(&site.id).await {
                Ok(found) => {
                    clients.insert(site.id.clone(), found);
                }
                Err(error) => capabilities.record(Operation::Clients, support_from_error(&error)),
            }
        }
        Ok(DiscoveryReport {
            capabilities,
            sites: allowed,
            networks,
            clients,
        })
    }
}

#[derive(Clone, Debug)]
pub struct DiscoveryReport {
    pub capabilities: Capabilities,
    pub sites: Vec<SiteOverview>,
    pub networks: BTreeMap<String, Vec<NetworkOverview>>,
    pub clients: BTreeMap<String, Vec<ClientObservation>>,
}

fn connected_visibility(
    observed: Vec<ClientObservation>,
    observed_ms: i64,
) -> Result<crate::session_visibility::Visibility, Error> {
    use crate::session_visibility::{canonical, Client, Visibility};
    let mut seen = std::collections::BTreeSet::new();
    let mut clients = Vec::new();
    for client in observed {
        let Some(key) = client.mac_address.as_deref().and_then(canonical) else {
            continue;
        };
        crate::config::validate_resource_id(&client.id)?;
        if !seen.insert(key.clone()) {
            return Err(Error::Malformed("duplicate connected client"));
        }
        clients.push(Client {
            id: client.id,
            canonical_key: key,
            label: client
                .name
                .chars()
                .filter(|c| !c.is_control())
                .take(128)
                .collect(),
            address: client
                .ip_address
                .and_then(|s| s.parse::<std::net::IpAddr>().ok())
                .map(|a| a.to_string()),
            network_id: None,
            wired: match client.client_type.as_str() {
                "WIRED" => Some(true),
                "WIRELESS" => Some(false),
                _ => None,
            },
            last_seen: Some(observed_ms / 1000),
            applications: vec![],
        });
    }
    Ok(Visibility {
        clients,
        applications: vec![],
        traffic_status: "unavailable".into(),
        window_start: observed_ms,
        window_end: observed_ms,
    })
}

#[cfg(test)]
mod connected_visibility_tests {
    use super::*;
    fn client(mac: Option<&str>) -> ClientObservation {
        ClientObservation {
            id: "client-1".into(),
            name: "Desk".into(),
            client_type: "WIRED".into(),
            ip_address: Some("192.168.1.25".into()),
            connected_at: Some("2020-01-01T00:00:00Z".into()),
            mac_address: mac.map(str::to_owned),
        }
    }
    #[test]
    fn connected_membership_is_current_evidence_not_connection_start_or_traffic() {
        let result =
            connected_visibility(vec![client(Some("02:00:00:00:00:01"))], 1_800_000_000_000)
                .unwrap();
        assert_eq!(result.clients[0].last_seen, Some(1_800_000_000));
        assert_eq!(result.clients[0].canonical_key, "020000000001");
        assert_eq!(result.clients[0].wired, Some(true));
        assert_eq!(result.traffic_status, "unavailable");
        assert!(result.clients[0].applications.is_empty());
    }
    #[test]
    fn unidentifiable_vpn_clients_are_not_invented_as_devices() {
        let result = connected_visibility(
            vec![client(None), client(Some("ff:ff:ff:ff:ff:ff"))],
            1_800_000_000_000,
        )
        .unwrap();
        assert!(result.clients.is_empty());
    }
    #[test]
    fn conflicting_duplicate_macs_fail_the_snapshot() {
        assert!(connected_visibility(
            vec![
                client(Some("02:00:00:00:00:01")),
                client(Some("02:00:00:00:00:01"))
            ],
            1_800_000_000_000
        )
        .is_err());
    }
}
