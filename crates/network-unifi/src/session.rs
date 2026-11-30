//! Bounded username/password discovery for UniFi OS and standalone Network.
//! Reqwest owns TLS, cookies and HTTP. Only fixed UniFi paths are selected
//! here; no redirects, arbitrary method/URL helper or verification bypass.

use crate::{
    config::{validate_resource_id, validated_url},
    transport::verified_client_builder,
    Error, SiteOverview,
};
use secrecy::{ExposeSecret, SecretString};
use serde::Serialize;
use serde_json::Value;
use std::{net::IpAddr, time::Duration};
use tokio::sync::Mutex;
use url::Url;

const BODY_LIMIT: usize = 256 * 1024;
const ITEM_LIMIT: usize = 400;

pub struct SessionConfig {
    url: Url,
    username: SecretString,
    password: SecretString,
    sites: Vec<String>,
    ca: Option<String>,
    connect_ip: Option<IpAddr>,
}

impl std::fmt::Debug for SessionConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionConfig")
            .field("authority", &self.url.origin().ascii_serialization())
            .field("credentials", &"[REDACTED]")
            .finish()
    }
}

impl SessionConfig {
    pub fn new(
        base: &str,
        username: String,
        password: String,
        sites: Vec<String>,
        allow_hostname: bool,
    ) -> Result<Self, Error> {
        let mut url = validated_url(base, allow_hostname)?;
        if !matches!(url.path().trim_end_matches('/'), "" | "/proxy/network") {
            return Err(Error::InvalidConfig(
                "session controller URL must be the console root".into(),
            ));
        }
        if username.is_empty()
            || username.len() > 128
            || username.chars().any(char::is_control)
            || password.is_empty()
            || password.len() > 1024
            || password.chars().any(char::is_control)
        {
            return Err(Error::InvalidConfig(
                "controller login has invalid bounds".into(),
            ));
        }
        if sites.len() > 64 {
            return Err(Error::LimitExceeded("selected sites"));
        }
        for site in &sites {
            validate_resource_id(site)?;
        }
        url.set_path("/");
        Ok(Self {
            url,
            username: username.into(),
            password: password.into(),
            sites,
            ca: None,
            connect_ip: None,
        })
    }
    pub fn with_trusted_ca_pem(mut self, pem: String) -> Self {
        self.ca = Some(pem);
        self
    }
    pub fn with_connect_ip(mut self, ip: IpAddr) -> Result<Self, Error> {
        crate::config::validate_connect_ip(&self.url, ip)?;
        self.connect_ip = Some(ip);
        Ok(self)
    }
    pub fn base_url(&self) -> &str {
        self.url.as_str().trim_end_matches('/')
    }
    pub fn authority(&self) -> String {
        self.url.origin().ascii_serialization()
    }
}

#[derive(Clone)]
struct Login {
    os: bool,
    csrf: Option<reqwest::header::HeaderValue>,
}

pub struct SessionClient {
    config: SessionConfig,
    client: reqwest::Client,
    login: Mutex<Option<Login>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReadNamespace {
    Api,
    ApiV2,
    Application,
}

/// Full controller documents stay inside the adapter. Parent reads receive
/// bounded metadata; later guarded updates preserve unrelated fields exactly.
#[derive(Clone)]
pub struct SessionNetwork {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub purpose: String,
    pub(crate) raw: Value,
}

/// Read-only Wi-Fi association for phone setup. No password, PSK, raw
/// controller document, person identity or installed-protection claim.
#[derive(Clone, Serialize)]
pub struct PhoneNetwork {
    pub network_id: String,
    pub label: String,
    pub ipv4_subnet: String,
    pub wifi_ssids: Vec<String>,
}

fn phone_networks(
    networks: &[SessionNetwork],
    wlans: &[Value],
) -> Result<Vec<PhoneNetwork>, Error> {
    let mut names: std::collections::BTreeMap<&str, std::collections::BTreeSet<String>> =
        std::collections::BTreeMap::new();
    for wlan in wlans {
        if wlan.get("enabled") != Some(&Value::Bool(true)) {
            continue;
        }
        // Missing linkage is unknown, never the default network or a VLAN guess.
        let Some(id) = wlan.get("networkconf_id").and_then(Value::as_str) else {
            continue;
        };
        validate_resource_id(id)?;
        let name = wlan
            .get("name")
            .and_then(Value::as_str)
            .ok_or(Error::Malformed("phone Wi-Fi name"))?;
        if name.is_empty() || name.len() > 32 || name.chars().any(char::is_control) {
            return Err(Error::Malformed("phone Wi-Fi name"));
        }
        let set = names.entry(id).or_default();
        set.insert(name.to_owned());
        if set.len() > 32 {
            return Err(Error::LimitExceeded("phone Wi-Fi names"));
        }
    }
    let mut result = Vec::new();
    for network in networks {
        if !network.enabled
            || !matches!(network.purpose.as_str(), "corporate" | "guest")
            || network.raw.get("dhcpd_enabled") != Some(&Value::Bool(true))
        {
            continue;
        }
        let Some(ssids) = names.get(network.id.as_str()) else {
            continue;
        };
        let Some(subnet) = network.raw.get("ip_subnet").and_then(Value::as_str) else {
            continue;
        };
        if subnet.is_empty() || subnet.len() > 64 {
            return Err(Error::Malformed("phone network range"));
        }
        let range: ipnet::Ipv4Net = subnet
            .parse()
            .map_err(|_| Error::Malformed("phone network range"))?;
        if !range.network().is_private() || !range.broadcast().is_private() {
            continue;
        }
        result.push(PhoneNetwork {
            network_id: network.id.clone(),
            label: network.name.clone(),
            ipv4_subnet: range.trunc().to_string(),
            wifi_ssids: ssids.iter().cloned().collect(),
        });
        if result.len() > 32 {
            return Err(Error::LimitExceeded("phone networks"));
        }
    }
    Ok(result)
}

impl SessionNetwork {
    fn parse(raw: Value) -> Result<Self, Error> {
        let id = raw
            .get("_id")
            .and_then(Value::as_str)
            .ok_or(Error::Malformed("session network"))?
            .to_owned();
        validate_resource_id(&id)?;
        Ok(Self {
            id,
            name: raw
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Unnamed network")
                .chars()
                .take(128)
                .collect(),
            enabled: raw.get("enabled").and_then(Value::as_bool).unwrap_or(false),
            purpose: raw
                .get("purpose")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .chars()
                .take(32)
                .collect(),
            raw,
        })
    }
}

impl std::fmt::Debug for SessionClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionClient")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

fn csrf(
    headers: &reqwest::header::HeaderMap,
) -> Result<Option<reqwest::header::HeaderValue>, Error> {
    let Some(token) = headers
        .get("x-updated-csrf-token")
        .or_else(|| headers.get("x-csrf-token"))
    else {
        return Ok(None);
    };
    if token.len() > 1024 {
        return Err(Error::LimitExceeded("session CSRF token"));
    }
    let mut token = token.clone();
    token.set_sensitive(true);
    Ok(Some(token))
}

async fn body(mut response: reqwest::Response) -> Result<(u16, Value), Error> {
    let status = response.status().as_u16();
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| Error::Transport("session response"))?
    {
        if bytes.len().saturating_add(chunk.len()) > BODY_LIMIT {
            return Err(Error::LimitExceeded("session response"));
        }
        bytes.extend_from_slice(&chunk);
    }
    // A failed response may contain a useful error code. Keep its parsed body
    // private: creation maps only known constants, never arbitrary router text.
    if !(200..300).contains(&status) {
        return Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ));
    }
    let value = serde_json::from_slice(&bytes).map_err(|_| Error::Malformed("session response"))?;
    Ok((status, value))
}

fn check_status(status: u16) -> Result<(), Error> {
    match status {
        200..=299 => Ok(()),
        401 | 403 | 499 => Err(Error::AuthDenied),
        404 => Err(Error::Missing),
        405 | 501 => Err(Error::Unsupported("session API")),
        _ => Err(Error::Unavailable("session API")),
    }
}

fn creation_rejection(status: u16, value: &Value) -> Error {
    // Keep only the legacy API's namespaced machine code. A suffix after ':'
    // can echo submitted values, so it must never reach a log or caller.
    let diagnostic_code = ["/meta/msg", "/meta/errorCode", "/errorCode", "/error/code"]
        .iter()
        .filter_map(|path| value.pointer(path)?.as_str())
        .find_map(|message| {
            let code = message.split(':').next()?.trim();
            let name = code.strip_prefix("api.err.")?;
            (!name.is_empty()
                && name.len() <= 64
                && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))
            .then(|| code.to_owned())
        });
    let reason = match value.pointer("/meta/msg").and_then(Value::as_str) {
        Some("api.err.InvalidValue") => "invalid_value",
        Some("api.err.InvalidValue:dhcpd_leasetime") => "invalid_dhcp_lease_time",
        Some("api.err.InvalidPayload") => "invalid_payload",
        Some("api.err.VlanUsed") => "vlan_in_use",
        Some("api.err.NameExists") | Some("api.err.DuplicateName") => "name_in_use",
        Some("api.err.NoPermission") => "permission_denied",
        Some("api.err.SettingSubnetOverlapped") => "subnet_in_use",
        _ if value.is_null() => "non_json_error",
        _ => "unspecified",
    };
    Error::CreationRejected {
        status,
        reason,
        diagnostic_code,
    }
}

#[derive(Serialize)]
struct LoginBody<'a> {
    username: &'a str,
    password: &'a str,
    remember: bool,
}

impl SessionClient {
    pub fn new(config: SessionConfig) -> Result<Self, Error> {
        let client = verified_client_builder(
            &config.url,
            config.ca.as_deref(),
            config.connect_ip,
            Duration::from_secs(5),
        )?
        .cookie_store(true)
        .build()
        .map_err(|_| Error::InvalidConfig("verified session client could not be built".into()))?;
        Ok(Self {
            config,
            client,
            login: Mutex::new(None),
        })
    }
    pub fn base_url(&self) -> &str {
        self.config.base_url()
    }
    pub fn authority(&self) -> String {
        self.config.authority()
    }

    async fn ensure_login(&self) -> Result<Login, Error> {
        let mut guard = self.login.lock().await;
        if let Some(login) = guard.as_ref() {
            return Ok(login.clone());
        }
        for os in [true, false] {
            let path = if os { "/api/auth/login" } else { "/api/login" };
            let url = self
                .config
                .url
                .join(path)
                .map_err(|_| Error::InvalidConfig("session path is invalid".into()))?;
            let response = self
                .client
                .post(url)
                .header("origin", self.config.url.origin().ascii_serialization())
                .json(&LoginBody {
                    username: self.config.username.expose_secret(),
                    password: self.config.password.expose_secret(),
                    remember: false,
                })
                .send()
                .await
                .map_err(|_| Error::Transport("controller login"))?;
            let token = csrf(response.headers())?;
            let (status, value) = body(response).await?;
            // Only an absent endpoint selects the standalone protocol. An
            // authentication failure is never retried on a different path.
            if os && matches!(status, 404 | 405) {
                continue;
            }
            check_status(status)?;
            if value
                .get("meta")
                .and_then(|meta| meta.get("rc"))
                .and_then(Value::as_str)
                .is_some_and(|rc| rc != "ok")
            {
                return Err(Error::AuthDenied);
            }
            let login = Login { os, csrf: token };
            *guard = Some(login.clone());
            return Ok(login);
        }
        Err(Error::Unsupported("controller login"))
    }

    async fn read(&self, suffix: &str) -> Result<Value, Error> {
        self.read_session(suffix, ReadNamespace::Api).await
    }

    // Only fixed paths in this crate select the v2 session namespace. It is
    // distinct from the Integration API and uses the same verified login.
    async fn read_session(&self, suffix: &str, namespace: ReadNamespace) -> Result<Value, Error> {
        let login = self.ensure_login().await?;
        let prefix = match (login.os, namespace) {
            (true, ReadNamespace::Api) => "/proxy/network/api",
            (false, ReadNamespace::Api) => "/api",
            (true, ReadNamespace::ApiV2) => "/proxy/network/v2/api",
            (false, ReadNamespace::ApiV2) => "/v2/api",
            (true, ReadNamespace::Application) => "/proxy/network",
            (false, ReadNamespace::Application) => "",
        };
        let url = self
            .config
            .url
            .join(&format!("{prefix}/{suffix}"))
            .map_err(|_| Error::InvalidConfig("session path is invalid".into()))?;
        let mut request = self
            .client
            .get(url)
            .header("origin", self.config.url.origin().ascii_serialization());
        if let Some(token) = login.csrf {
            request = request.header("x-csrf-token", token);
        }
        let response = request
            .send()
            .await
            .map_err(|_| Error::Transport("session read"))?;
        let updated = csrf(response.headers())?;
        let (status, value) = body(response).await?;
        check_status(status)?;
        if let Some(token) = updated {
            if let Some(login) = self.login.lock().await.as_mut() {
                login.csrf = Some(token);
            }
        }
        if namespace != ReadNamespace::ApiV2
            && value
                .get("meta")
                .and_then(|meta| meta.get("rc"))
                .and_then(Value::as_str)
                != Some("ok")
        {
            return Err(Error::Malformed("session envelope"));
        }
        Ok(value)
    }

    pub(crate) async fn firewall_mutation(
        &self,
        site: &str,
        mutation: crate::session_firewall_execute::Mutation,
    ) -> Result<Value, Error> {
        self.selected(site)?;
        let (method, suffix, body_value) = mutation.method_suffix_body()?;
        let bytes = body_value
            .as_ref()
            .map(serde_json::to_vec)
            .transpose()
            .map_err(|_| Error::Malformed("firewall request"))?;
        if bytes.as_ref().is_some_and(|b| b.len() > 64 * 1024) {
            return Err(Error::LimitExceeded("firewall request"));
        }
        let login = self.ensure_login().await?;
        let prefix = if login.os {
            "/proxy/network/v2/api"
        } else {
            "/v2/api"
        };
        let url = self
            .config
            .url
            .join(&format!("{prefix}/site/{site}/{suffix}"))
            .map_err(|_| Error::InvalidConfig("firewall path is invalid".into()))?;
        let mut request = self
            .client
            .request(method, url)
            .header("origin", self.config.url.origin().ascii_serialization());
        if let Some(token) = login.csrf {
            request = request.header("x-csrf-token", token);
        }
        if let Some(bytes) = bytes {
            request = request
                .header("content-type", "application/json")
                .body(bytes);
        }
        // A timeout may follow a committed write. No mutation retries here.
        let response = request
            .send()
            .await
            .map_err(|_| Error::Transport("firewall mutation"))?;
        let updated = csrf(response.headers())?;
        let status = response.status().as_u16();
        let value = if status == 204 {
            Value::Null
        } else {
            let (_, value) = body(response).await?;
            value
        };
        check_status(status)?;
        if let Some(token) = updated {
            if let Some(login) = self.login.lock().await.as_mut() {
                login.csrf = Some(token);
            }
        }
        Ok(value)
    }

    pub(crate) async fn firewall_collection(
        &self,
        site: &str,
        kind: crate::session_firewall::Collection,
    ) -> Result<Vec<Value>, Error> {
        self.selected(site)?;
        let value = self
            .read_session(
                &format!("site/{site}/{}", kind.suffix()),
                ReadNamespace::ApiV2,
            )
            .await?;
        let rows = value
            .as_array()
            .ok_or(Error::Malformed("firewall collection"))?;
        if rows.len() > ITEM_LIMIT {
            return Err(Error::LimitExceeded("firewall collection"));
        }
        Ok(rows.clone())
    }

    pub(crate) async fn provisioning_ap_groups(&self, site: &str) -> Result<Vec<Value>, Error> {
        self.selected(site)?;
        let value = self
            .read_session(&format!("site/{site}/apgroups"), ReadNamespace::ApiV2)
            .await?;
        let rows = value
            .as_array()
            .ok_or(Error::Malformed("AP group collection"))?;
        if rows.len() > ITEM_LIMIT {
            return Err(Error::LimitExceeded("AP group collection"));
        }
        Ok(rows.clone())
    }

    pub(crate) async fn enterprise_mutation(
        &self,
        site: &str,
        mutation: crate::session_enterprise_execute::Mutation,
    ) -> Result<Value, Error> {
        self.selected(site)?;
        let (method, suffix, value) = mutation.request()?;
        let bytes = value
            .as_ref()
            .map(serde_json::to_vec)
            .transpose()
            .map_err(|_| Error::Malformed("personal Wi-Fi request"))?;
        if bytes.as_ref().is_some_and(|b| b.len() > BODY_LIMIT) {
            return Err(Error::LimitExceeded("personal Wi-Fi request"));
        }
        let login = self.ensure_login().await?;
        let prefix = if login.os {
            "/proxy/network/api"
        } else {
            "/api"
        };
        let url = self
            .config
            .url
            .join(&format!("{prefix}/s/{site}/{suffix}"))
            .map_err(|_| Error::InvalidConfig("personal Wi-Fi path is invalid".into()))?;
        let mut request = self
            .client
            .request(method, url)
            .header("origin", self.config.url.origin().ascii_serialization());
        if let Some(token) = login.csrf {
            request = request.header("x-csrf-token", token);
        }
        if let Some(bytes) = bytes {
            request = request
                .header("content-type", "application/json")
                .body(bytes);
        }
        // No retry: a failed response may follow a committed controller write.
        let response = request
            .send()
            .await
            .map_err(|_| Error::Transport("personal Wi-Fi update"))?;
        let updated = csrf(response.headers())?;
        let (status, value) = body(response).await?;
        if matches!(status, 400 | 409 | 422) {
            return Err(creation_rejection(status, &value));
        }
        check_status(status)?;
        if value
            .get("meta")
            .and_then(|m| m.get("rc"))
            .and_then(Value::as_str)
            != Some("ok")
        {
            return Err(creation_rejection(status, &value));
        }
        if let Some(token) = updated {
            if let Some(login) = self.login.lock().await.as_mut() {
                login.csrf = Some(token);
            }
        }
        Ok(value)
    }

    pub(crate) async fn create_resource(
        &self,
        site: &str,
        creation: &crate::session_provision_execute::CreationRequest,
    ) -> Result<Value, Error> {
        self.selected(site)?;
        let bytes = serde_json::to_vec(&creation.body)
            .map_err(|_| Error::Malformed("resource creation request"))?;
        if bytes.len() > 4096 {
            return Err(Error::LimitExceeded("resource creation request"));
        }
        let login = self.ensure_login().await?;
        let prefix = if login.os {
            "/proxy/network/api"
        } else {
            "/api"
        };
        // WLAN creation uses add/wlanconf, not the modern Integration schema
        // or an assumed REST POST. Network creation uses rest/networkconf.
        let suffix = if creation.wifi {
            "add/wlanconf"
        } else {
            "rest/networkconf"
        };
        let url = self
            .config
            .url
            .join(&format!("{prefix}/s/{site}/{suffix}"))
            .map_err(|_| Error::InvalidConfig("resource creation path is invalid".into()))?;
        let mut request = self
            .client
            .post(url)
            .header("origin", self.config.url.origin().ascii_serialization())
            .header("content-type", "application/json")
            .body(bytes);
        if let Some(token) = login.csrf {
            request = request.header("x-csrf-token", token);
        }
        // Exactly one attempt. Any error after this point leaves uncertain
        // durable intent; neither this client nor its caller may auto-retry.
        let response = request
            .send()
            .await
            .map_err(|_| Error::Transport("resource creation"))?;
        let updated = csrf(response.headers())?;
        let (status, value) = body(response).await?;
        if matches!(status, 400 | 409 | 422) {
            return Err(creation_rejection(status, &value));
        }
        check_status(status)?;
        if value
            .get("meta")
            .and_then(|m| m.get("rc"))
            .and_then(Value::as_str)
            != Some("ok")
        {
            return Err(creation_rejection(status, &value));
        }
        if let Some(token) = updated {
            if let Some(login) = self.login.lock().await.as_mut() {
                login.csrf = Some(token);
            }
        }
        Ok(value)
    }

    pub(crate) fn selected(&self, site: &str) -> Result<(), Error> {
        validate_resource_id(site)?;
        if !self.config.sites.iter().any(|selected| selected == site) {
            return Err(Error::SiteNotAllowed(site.into()));
        }
        Ok(())
    }
    pub(crate) async fn collection(&self, path: &str) -> Result<Vec<Value>, Error> {
        let value = self.read(path).await?;
        let rows = value
            .get("data")
            .and_then(Value::as_array)
            .ok_or(Error::Malformed("session collection"))?;
        if rows.len() > ITEM_LIMIT {
            return Err(Error::LimitExceeded("session collection"));
        }
        Ok(rows.clone())
    }
    pub async fn sites(&self) -> Result<Vec<SiteOverview>, Error> {
        self.collection("self/sites")
            .await?
            .into_iter()
            .map(|row| {
                let id = row
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or(Error::Malformed("session site"))?;
                validate_resource_id(id)?;
                Ok(SiteOverview {
                    id: id.into(),
                    name: row
                        .get("desc")
                        .and_then(Value::as_str)
                        .unwrap_or(id)
                        .chars()
                        .take(128)
                        .collect(),
                    internal_reference: row.get("_id").and_then(Value::as_str).unwrap_or(id).into(),
                })
            })
            .collect()
    }
    pub async fn networks(&self, site: &str) -> Result<Vec<SessionNetwork>, Error> {
        self.selected(site)?;
        self.collection(&format!("s/{site}/rest/networkconf"))
            .await?
            .into_iter()
            .map(SessionNetwork::parse)
            .collect()
    }
    /// Fixed, bounded read-only paths through the same verified session client.
    /// Kept separate from ordinary network discovery: Wi-Fi read permission is
    /// not a new prerequisite for DNS setup or wired networks.
    pub async fn phone_networks(&self, site: &str) -> Result<Vec<PhoneNetwork>, Error> {
        self.selected(site)?;
        let networks = self.networks(site).await?;
        let wlans = self.collection(&format!("s/{site}/rest/wlanconf")).await?;
        phone_networks(&networks, &wlans)
    }

    pub async fn network(&self, site: &str, id: &str) -> Result<SessionNetwork, Error> {
        validate_resource_id(id)?;
        self.networks(site)
            .await?
            .into_iter()
            .find(|network| network.id == id)
            .ok_or(Error::Missing)
    }

    /// Only the crate's guarded session executor can construct this request.
    /// It preserves the freshly read document and changes its owned DNS keys.
    pub(crate) async fn put_network(
        &self,
        site: &str,
        id: &str,
        value: &Value,
    ) -> Result<(), Error> {
        self.selected(site)?;
        validate_resource_id(id)?;
        if value.get("_id").and_then(Value::as_str) != Some(id) {
            return Err(Error::InvalidPlan("network identity changed".into()));
        }
        let bytes =
            serde_json::to_vec(value).map_err(|_| Error::Malformed("session network update"))?;
        if bytes.len() > BODY_LIMIT {
            return Err(Error::LimitExceeded("session network update"));
        }
        let login = self.ensure_login().await?;
        let prefix = if login.os {
            "/proxy/network/api"
        } else {
            "/api"
        };
        let url = self
            .config
            .url
            .join(&format!("{prefix}/s/{site}/rest/networkconf/{id}"))
            .map_err(|_| Error::InvalidConfig("session path is invalid".into()))?;
        let mut request = self
            .client
            .put(url)
            .header("content-type", "application/json")
            .header("origin", self.config.url.origin().ascii_serialization())
            .body(bytes);
        if let Some(token) = login.csrf {
            request = request.header("x-csrf-token", token);
        }
        let response = request
            .send()
            .await
            .map_err(|_| Error::Transport("session network update"))?;
        let updated = csrf(response.headers())?;
        let (status, value) = body(response).await?;
        check_status(status)?;
        if value
            .get("meta")
            .and_then(|meta| meta.get("rc"))
            .and_then(Value::as_str)
            != Some("ok")
        {
            return Err(Error::Unavailable("session network update"));
        }
        if let Some(token) = updated {
            if let Some(login) = self.login.lock().await.as_mut() {
                login.csrf = Some(token);
            }
        }
        Ok(())
    }
    pub(crate) async fn guest_command(
        &self,
        site: &str,
        command: &crate::session_guest::GuestCommand<'_>,
    ) -> Result<(), Error> {
        self.selected(site)?;
        let login = self.ensure_login().await?;
        let prefix = if login.os {
            "/proxy/network/api"
        } else {
            "/api"
        };
        let url = self
            .config
            .url
            .join(&format!("{prefix}/s/{site}/cmd/stamgr"))
            .map_err(|_| Error::InvalidConfig("guest command path is invalid".into()))?;
        let mut request = self
            .client
            .post(url)
            .header("origin", self.config.url.origin().ascii_serialization())
            .json(command);
        if let Some(token) = login.csrf {
            request = request.header("x-csrf-token", token);
        }
        let response = request
            .send()
            .await
            .map_err(|_| Error::Transport("guest command"))?;
        let updated = csrf(response.headers())?;
        let (status, value) = body(response).await?;
        check_status(status)?;
        if value
            .get("meta")
            .and_then(|m| m.get("rc"))
            .and_then(Value::as_str)
            != Some("ok")
        {
            return Err(Error::Unavailable("guest command"));
        }
        if let Some(token) = updated {
            if let Some(login) = self.login.lock().await.as_mut() {
                login.csrf = Some(token);
            }
        }
        Ok(())
    }
    pub(crate) async fn put_portal_patch(
        &self,
        site: &str,
        patch: &crate::session_portal::PortalPatch,
    ) -> Result<(), Error> {
        self.selected(site)?;
        let (suffix, values) = patch.path_and_body()?;
        let login = self.ensure_login().await?;
        let prefix = if login.os {
            "/proxy/network/api"
        } else {
            "/api"
        };
        let url = self
            .config
            .url
            .join(&format!("{prefix}/s/{site}/{suffix}"))
            .map_err(|_| Error::InvalidConfig("portal update path is invalid".into()))?;
        let mut request = self
            .client
            .put(url)
            .header("origin", self.config.url.origin().ascii_serialization())
            .json(&values);
        if let Some(token) = login.csrf {
            request = request.header("x-csrf-token", token);
        }
        let response = request
            .send()
            .await
            .map_err(|_| Error::Transport("portal update"))?;
        let updated = csrf(response.headers())?;
        let (status, value) = body(response).await?;
        check_status(status)?;
        if value
            .get("meta")
            .and_then(|m| m.get("rc"))
            .and_then(Value::as_str)
            != Some("ok")
        {
            return Err(Error::Unavailable("portal update"));
        }
        if let Some(token) = updated {
            if let Some(login) = self.login.lock().await.as_mut() {
                login.csrf = Some(token);
            }
        }
        Ok(())
    }
    pub async fn clients(&self, site: &str) -> Result<Vec<crate::ClientObservation>, Error> {
        self.selected(site)?;
        self.collection(&format!("s/{site}/stat/sta"))
            .await?
            .into_iter()
            .map(|row| {
                let id = row
                    .get("_id")
                    .and_then(Value::as_str)
                    .ok_or(Error::Malformed("session client"))?;
                Ok(crate::ClientObservation {
                    id: id.into(),
                    name: row
                        .get("name")
                        .or_else(|| row.get("hostname"))
                        .and_then(Value::as_str)
                        .unwrap_or("Unnamed device")
                        .chars()
                        .take(128)
                        .collect(),
                    client_type: "unknown".into(),
                    ip_address: row.get("ip").and_then(Value::as_str).map(str::to_owned),
                    mac_address: row.get("mac").and_then(Value::as_str).map(str::to_owned),
                    connected_at: None,
                })
            })
            .collect()
    }
    pub(crate) async fn visibility_traffic(
        &self,
        site: &str,
        start: i64,
        end: i64,
    ) -> Result<Value, Error> {
        self.selected(site)?;
        self.read_session(
            &format!("site/{site}/traffic?start={start}&end={end}&includeUnidentified=true"),
            ReadNamespace::ApiV2,
        )
        .await
    }
    pub async fn application_version(&self) -> Result<Option<String>, Error> {
        // Application status is /status, not /api/status. UniFi OS adds the
        // Network proxy prefix; newer versions may omit server_version here.
        let value = self
            .read_session("status", ReadNamespace::Application)
            .await?;
        Ok(value
            .get("meta")
            .and_then(|meta| meta.get("server_version"))
            .and_then(Value::as_str)
            .filter(|v| v.len() <= 128)
            .map(str::to_owned))
    }

    /// Guarded plans bind to the selected site's actual application version.
    /// This uses the maintained site-scoped sysinfo resource, without assuming
    /// that a valid site session can read a global administrator endpoint.
    pub async fn application_version_for_site(&self, site: &str) -> Result<Option<String>, Error> {
        self.selected(site)?;
        let rows = self.collection(&format!("s/{site}/stat/sysinfo")).await?;
        let row = match rows.as_slice() {
            [] => return Ok(None),
            [row] => row,
            _ => return Err(Error::Malformed("site application version")),
        };
        match row.get("version") {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(value))
                if !value.is_empty()
                    && value.len() <= 128
                    && value.trim() == value
                    && !value.chars().any(char::is_control) =>
            {
                Ok(Some(value.clone()))
            }
            _ => Err(Error::Malformed("site application version")),
        }
    }

    pub async fn logout(&self) -> Result<(), Error> {
        let Some(login) = self.login.lock().await.take() else {
            return Ok(());
        };
        let path = if login.os {
            "/api/auth/logout"
        } else {
            "/api/logout"
        };
        let mut request = self
            .client
            .post(
                self.config
                    .url
                    .join(path)
                    .map_err(|_| Error::InvalidConfig("session path is invalid".into()))?,
            )
            .header("origin", self.config.url.origin().ascii_serialization());
        if let Some(token) = login.csrf {
            request = request.header("x-csrf-token", token);
        }
        let (status, _) = body(
            request
                .send()
                .await
                .map_err(|_| Error::Transport("controller logout"))?,
        )
        .await?;
        check_status(status)
    }
}

#[cfg(test)]
mod phone_scope_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn creation_rejection_never_exports_arbitrary_controller_text() {
        let error = creation_rejection(400, &json!({"meta":{"msg":"private-controller-value"}}));
        assert_eq!(
            error,
            Error::CreationRejected {
                status: 400,
                reason: "unspecified",
                diagnostic_code: None
            }
        );
        assert!(!format!("{error:?}").contains("private-controller-value"));
        assert_eq!(
            creation_rejection(
                400,
                &json!({"meta":{"msg":"api.err.InvalidValue:dhcpd_leasetime"}})
            ),
            Error::CreationRejected {
                status: 400,
                reason: "invalid_dhcp_lease_time",
                diagnostic_code: Some("api.err.InvalidValue".into())
            }
        );
        let error = creation_rejection(
            400,
            &json!({"meta":{"msg":"api.err.InvalidObject: private-submitted-value"}}),
        );
        assert!(
            matches!(&error,Error::CreationRejected {diagnostic_code:Some(code),..} if code=="api.err.InvalidObject")
        );
        assert!(!format!("{error:?}").contains("private-submitted-value"));
    }
    fn network(id: &str, name: &str, subnet: &str) -> SessionNetwork {
        SessionNetwork::parse(json!({"_id":id,"name":name,"enabled":true,"purpose":"corporate","dhcpd_enabled":true,"ip_subnet":subnet})).unwrap()
    }
    #[test]
    fn phone_scope_uses_explicit_wifi_linkage_without_names_or_default_network_guesses() {
        let networks = [
            network("lan-a", "Children", "192.168.20.1/24"),
            network("lan-b", "Default", "192.168.1.1/24"),
        ];
        let wlans = [
            json!({"name":"IoT","enabled":true,"networkconf_id":"lan-b","x_passphrase":"must-not-export"}),
            json!({"name":"Family Wi-Fi","enabled":true,"networkconf_id":"lan-a"}),
            json!({"name":"Unlinked","enabled":true,"vlan_enabled":false}),
            json!({"name":"Disabled","enabled":false,"networkconf_id":"lan-a"}),
        ];
        let result = phone_networks(&networks, &wlans).unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].network_id, "lan-a");
        assert_eq!(result[0].ipv4_subnet, "192.168.20.0/24");
        assert_eq!(result[0].wifi_ssids, ["Family Wi-Fi"]);
        assert_eq!(result[1].wifi_ssids, ["IoT"]);
        let encoded = serde_json::to_string(&result).unwrap();
        assert!(!encoded.contains("passphrase"));
        assert!(!encoded.contains("must-not-export"));
        assert!(!encoded.contains("Unlinked"));
        assert!(!encoded.contains("Disabled"));
    }
    #[test]
    fn phone_scope_rejects_invalid_names_and_does_not_invent_missing_ranges() {
        let networks = [network("lan-a", "Home", "192.168.20.1/24")];
        for name in ["X".repeat(33), "bad\nname".into(), String::new()] {
            assert!(phone_networks(
                &networks,
                &[json!({"name":name,"enabled":true,"networkconf_id":"lan-a"})]
            )
            .is_err());
        }
        let mut missing = networks[0].clone();
        missing.raw.as_object_mut().unwrap().remove("ip_subnet");
        assert!(phone_networks(
            &[missing],
            &[json!({"name":"Home","enabled":true,"networkconf_id":"lan-a"})]
        )
        .unwrap()
        .is_empty());
    }
}
