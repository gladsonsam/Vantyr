//! Transport boundary. The read trait exposes only typed, read-only endpoints;
//! a separate, narrow [`WriteTransport`] adds exactly one documented mutation:
//! `PUT /v1/sites/{siteId}/networks/{networkId}` with a validated
//! [`NetworkUpdate`] body. No caller-supplied URL or HTTP method is exposed.

use std::{
    fmt,
    net::{IpAddr, SocketAddr},
    time::Duration,
};

use async_trait::async_trait;
use reqwest::redirect::Policy;
use url::Url;

use crate::{
    auth::ApiKey,
    config::{validate_resource_id, ControllerConfig},
    error::Error,
    update::NetworkUpdate,
};

const WRITE_LABEL: &str = "network update";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Endpoint<'a> {
    Info,
    Sites {
        offset: u64,
        limit: u32,
    },
    Networks {
        site: &'a str,
        offset: u64,
        limit: u32,
    },
    Network {
        site: &'a str,
        network: &'a str,
    },
    Clients {
        site: &'a str,
        offset: u64,
        limit: u32,
    },
}

impl Endpoint<'_> {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Sites { .. } => "sites",
            Self::Networks { .. } => "networks",
            Self::Network { .. } => "network",
            Self::Clients { .. } => "clients",
        }
    }

    fn path(&self) -> String {
        match self {
            Self::Info => "/v1/info".to_owned(),
            Self::Sites { .. } => "/v1/sites".to_owned(),
            Self::Networks { site, .. } => format!("/v1/sites/{site}/networks"),
            Self::Network { site, network } => format!("/v1/sites/{site}/networks/{network}"),
            Self::Clients { site, .. } => format!("/v1/sites/{site}/clients"),
        }
    }

    fn paged(&self) -> Option<(u64, u32)> {
        match self {
            Self::Sites { offset, limit }
            | Self::Networks { offset, limit, .. }
            | Self::Clients { offset, limit, .. } => Some((*offset, *limit)),
            Self::Info | Self::Network { .. } => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

#[async_trait]
pub trait Transport: Send + Sync {
    async fn get(&self, endpoint: Endpoint<'_>) -> Result<RawResponse, Error>;
}

/// The only mutation seam. It takes a validated DTO and an explicit, bounded
/// site/network pair; there is no arbitrary URL, method or body parameter.
#[async_trait]
pub trait WriteTransport: Transport {
    async fn put_network(
        &self,
        site: &str,
        network: &str,
        update: &NetworkUpdate,
    ) -> Result<RawResponse, Error>;
}

pub struct HttpTransport {
    client: reqwest::Client,
    base_url: String,
    api_key: ApiKey,
    max_body_bytes: usize,
    request_timeout: Duration,
    site_allowlist: Vec<String>,
    max_page_size: u32,
}

impl fmt::Debug for HttpTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpTransport")
            .field("base_url", &self.base_url)
            .field("api_key", &"[REDACTED]")
            .field("max_body_bytes", &self.max_body_bytes)
            .field("request_timeout", &self.request_timeout)
            .finish()
    }
}

impl HttpTransport {
    pub fn new(config: &ControllerConfig) -> Result<Self, Error> {
        let url = Url::parse(config.base_url())
            .map_err(|_| Error::InvalidConfig("controller URL is invalid".into()))?;
        let client = verified_client_builder(
            &url,
            config.trusted_ca_pem(),
            config.connect_ip(),
            config.request_timeout(),
        )?
        .build()
        .map_err(|_| Error::InvalidConfig("HTTP client could not be built".into()))?;
        Ok(Self {
            client,
            base_url: config.base_url().to_owned(),
            api_key: config.api_key().clone(),
            max_body_bytes: config.max_body_bytes(),
            request_timeout: config.request_timeout(),
            site_allowlist: config.site_allowlist().to_vec(),
            max_page_size: config.max_page_size(),
        })
    }

    pub(crate) fn guest_controller(&self) -> &str {
        &self.base_url
    }

    fn guest_url(&self, site: &str, client: &str, action: bool) -> Result<Url, Error> {
        validate_resource_id(site)?;
        validate_resource_id(client)?;
        if !self.site_is_allowed(site) {
            return Err(Error::SiteNotAllowed(site.to_owned()));
        }
        Url::parse(&format!(
            "{}/v1/sites/{site}/clients/{client}{}",
            self.base_url,
            if action { "/actions" } else { "" }
        ))
        .map_err(|_| Error::InvalidConfig("guest request URL is invalid".into()))
    }

    async fn guest_response(&self, request: reqwest::RequestBuilder) -> Result<RawResponse, Error> {
        let mut response = request
            .header("x-api-key", self.api_key.expose())
            .timeout(self.request_timeout)
            .send()
            .await
            .map_err(|_| Error::Transport("guest access"))?;
        let status = response.status().as_u16();
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| Error::Transport("guest access"))?
        {
            if body.len().saturating_add(chunk.len()) > self.max_body_bytes {
                return Err(Error::LimitExceeded("guest access"));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(RawResponse { status, body })
    }

    pub(crate) async fn guest_read(&self, site: &str, client: &str) -> Result<RawResponse, Error> {
        let url = self.guest_url(site, client, false)?;
        self.guest_response(self.client.get(url)).await
    }

    pub(crate) async fn guest_action(
        &self,
        site: &str,
        client: &str,
        action: crate::guest::GuestChange,
    ) -> Result<RawResponse, Error> {
        let body = action.body()?;
        let url = self.guest_url(site, client, true)?;
        self.guest_response(self.client.post(url).json(&body)).await
    }

    fn url_for(&self, endpoint: &Endpoint<'_>) -> Result<Url, Error> {
        let mut url = Url::parse(&format!("{}{}", self.base_url, endpoint.path()))
            .map_err(|_| Error::InvalidConfig("request URL could not be built".into()))?;
        if let Some((offset, limit)) = endpoint.paged() {
            url.query_pairs_mut()
                .append_pair("offset", &offset.to_string())
                .append_pair("limit", &limit.to_string());
        }
        Ok(url)
    }

    fn site_is_allowed(&self, site: &str) -> bool {
        self.site_allowlist.iter().any(|allowed| allowed == site)
    }
}

/// Shared maintained TLS/HTTP setup. Session login adds its own private cookie
/// jar; it never shares cookies with an API-key client or follows redirects.
pub(crate) fn verified_client_builder(
    url: &Url,
    ca: Option<&str>,
    connect_ip: Option<IpAddr>,
    timeout: Duration,
) -> Result<reqwest::ClientBuilder, Error> {
    let mut builder = reqwest::Client::builder()
        .timeout(timeout)
        .redirect(Policy::none())
        .retry(reqwest::retry::never())
        .no_proxy();
    if let Some(pem) = ca {
        let certificates = reqwest::Certificate::from_pem_bundle(pem.as_bytes())
            .map_err(|_| Error::InvalidConfig("trusted CA PEM is invalid".into()))?;
        if certificates.is_empty() {
            return Err(Error::InvalidConfig("trusted CA PEM is empty".into()));
        }
        builder = builder.tls_certs_merge(certificates);
    }
    if let Some(ip) = connect_ip {
        crate::config::validate_connect_ip(url, ip)?;
        builder = builder.resolve(
            url.host_str()
                .ok_or_else(|| Error::InvalidConfig("controller host is missing".into()))?,
            SocketAddr::new(ip, url.port_or_known_default().unwrap_or(443)),
        );
    }
    Ok(builder)
}

fn interpret_write_status(status: u16) -> Result<(), Error> {
    match status {
        200..=299 => Ok(()),
        // Redirects are disabled in the client; seeing one means the controller
        // asked us to go somewhere we are not allowed to follow.
        300..=399 => Err(Error::Transport(WRITE_LABEL)),
        401 | 403 => Err(Error::AuthDenied),
        404 => Err(Error::Missing),
        405 | 501 => Err(Error::Unsupported(WRITE_LABEL)),
        429 | 500..=599 => Err(Error::Unavailable(WRITE_LABEL)),
        _ => Err(Error::Unavailable(WRITE_LABEL)),
    }
}

#[async_trait]
impl Transport for HttpTransport {
    async fn get(&self, endpoint: Endpoint<'_>) -> Result<RawResponse, Error> {
        let site = match &endpoint {
            Endpoint::Networks { site, .. }
            | Endpoint::Network { site, .. }
            | Endpoint::Clients { site, .. } => Some(*site),
            Endpoint::Info | Endpoint::Sites { .. } => None,
        };
        if let Some(site) = site {
            validate_resource_id(site)?;
            if !self.site_is_allowed(site) {
                return Err(Error::SiteNotAllowed(site.to_owned()));
            }
        }
        if endpoint
            .paged()
            .is_some_and(|(_, limit)| limit == 0 || limit > self.max_page_size)
        {
            return Err(Error::LimitExceeded(endpoint.label()));
        }
        match &endpoint {
            Endpoint::Networks { site, .. } | Endpoint::Clients { site, .. } => {
                validate_resource_id(site)?
            }
            Endpoint::Network { site, network } => {
                validate_resource_id(site)?;
                validate_resource_id(network)?;
            }
            _ => {}
        }
        let url = self.url_for(&endpoint)?;
        let label = endpoint.label();
        let mut response = self
            .client
            .get(url)
            .header("x-api-key", self.api_key.expose())
            .send()
            .await
            .map_err(|_| Error::Transport(label))?;
        let status = response.status().as_u16();
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| Error::Transport(label))?
        {
            if body.len().saturating_add(chunk.len()) > self.max_body_bytes {
                return Err(Error::LimitExceeded(label));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(RawResponse { status, body })
    }
}

#[async_trait]
impl WriteTransport for HttpTransport {
    async fn put_network(
        &self,
        site: &str,
        network: &str,
        update: &NetworkUpdate,
    ) -> Result<RawResponse, Error> {
        // All checks below are local and happen before any network I/O.
        validate_resource_id(site)?;
        validate_resource_id(network)?;
        if !self.site_is_allowed(site) {
            return Err(Error::SiteNotAllowed(site.to_owned()));
        }
        if network != update.source_network_id() {
            return Err(Error::InvalidConfig(
                "network id does not match the validated update".into(),
            ));
        }
        let body =
            serde_json::to_vec(update.as_json()).map_err(|_| Error::Malformed(WRITE_LABEL))?;
        if body.len() > self.max_body_bytes {
            return Err(Error::LimitExceeded(WRITE_LABEL));
        }
        let url = Url::parse(&format!(
            "{}/v1/sites/{site}/networks/{network}",
            self.base_url
        ))
        .map_err(|_| Error::InvalidConfig("request URL could not be built".into()))?;

        let mut response = self
            .client
            .put(url)
            .header("x-api-key", self.api_key.expose())
            .header("content-type", "application/json")
            .timeout(self.request_timeout)
            .body(body)
            .send()
            .await
            .map_err(|_| Error::Transport(WRITE_LABEL))?;
        let status = response.status().as_u16();
        interpret_write_status(status)?;
        let mut response_body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| Error::Transport(WRITE_LABEL))?
        {
            if response_body.len().saturating_add(chunk.len()) > self.max_body_bytes {
                return Err(Error::LimitExceeded(WRITE_LABEL));
            }
            response_body.extend_from_slice(&chunk);
        }
        Ok(RawResponse {
            status,
            body: response_body,
        })
    }
}
