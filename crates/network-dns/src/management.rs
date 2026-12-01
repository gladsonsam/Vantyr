//! Optional, private DNS-management control-plane client.
//!
//! Default OFF. No listener is opened and no secret is accepted on the
//! command line. The operator supplies an owner-private options file plus a
//! scoped bearer credential with the two management commands. Endpoint reporting
//! and verification are a separate explicit opt-in with separate scopes. All
//! worker requests use verified HTTPS with no proxy and no redirects. Status reports
//! are observations, not applied/enforced/verified claims.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::service_credential::ServiceCredential;
use chrono::{DateTime, Utc};
use reqwest::header::AUTHORIZATION;
use reqwest::redirect::Policy as RedirectPolicy;
use reqwest::{Certificate, Client, StatusCode};
use secrecy::ExposeSecret;
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

use crate::controller::{read_private_file, CONTROLLER_AUDIENCE};
use crate::endpoint::{
    validate_endpoints, EndpointError, EndpointReportBody, EndpointReportReceipt, ENDPOINT_KIND,
    ENDPOINT_REPORT_COMMAND, ENDPOINT_REPORT_PATH, MAX_OBSERVATION_AGE, MAX_OBSERVATION_FUTURE,
};
use crate::management_dto::{
    canonical_bytes, digest, is_digest, RefreshAckDto, RuntimeSettingsDto, WorkerReadBody,
    WorkerReadResponse, WorkerStatusBody, MAX_CACHE_ENTRIES, MAX_IP_LEN, MAX_TTL_SECS,
};
use crate::verification::{
    validate_delivery_shape, ChallengeReadBody, ChallengeReadResponse, MAX_CHALLENGES,
    MAX_SERVER_TIME_AGE, MAX_SERVER_TIME_FUTURE, VERIFICATION_KIND, VERIFICATION_READ_COMMAND,
    VERIFICATION_READ_PATH,
};

/// Applied management state persisted in the ONE durable bundle. The desired
/// version/digest/config are independent of policy revision and both
/// generation counters. Only a successful full publish advances it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ManagementState {
    pub config_version: u64,
    pub digest: String,
    pub config: crate::management_dto::ManagementConfig,
    /// Identity of the material actually compiled from this config.
    pub filter_identity: String,
    /// Bounded per-gateway refresh receipts for the CURRENT config version.
    #[serde(default)]
    pub receipts: Vec<RefreshAckDto>,
    /// Server-owned expiry per `source:seq:version` token. Not sent on the
    /// wire; used to avoid reporting expired or stale acknowledgements.
    #[serde(default)]
    pub receipt_expiry: std::collections::BTreeMap<String, DateTime<Utc>>,
    #[serde(default)]
    pub applied_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub last_error: Option<String>,
    /// Operator rewrite list captured before management; restored on reset.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub captured_device_dns: crate::managed_devices::DeviceBaselines,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captured_answers: Option<vantyr_network_dns_settings::AnswerSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captured_access: Option<crate::managed_access::AccessBaseline>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captured_upstreams: Option<crate::managed_upstreams::UpstreamBaseline>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captured_local_records: Option<Vec<crate::config::RecordSpec>>,
    /// Local-state bookkeeping, NOT a desired/wire provider field. The actual
    /// operator-local global SafeSearch captured before the first managed
    /// overlay. It lets a later managed->unmanaged transition restore the real
    /// local value rather than the last applied (managed) value. Absent when
    /// no managed SafeSearch is active; persisted with this same bundle so a
    /// restart followed by reset still reveals the operator's local intent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captured_local_safe_search: Option<crate::config::SafeSearchConfig>,
    /// Per-device baseline bookkeeping, NOT a wire field. One entry per
    /// currently managed device UUID; `None` means that device had no local
    /// override and inherits the global default. Absent when no device is
    /// managed, so an old bundle with neither map stays byte-identical. The key
    /// set must equal `config.runtime.device_safe_search` exactly, checked on
    /// load and on every management commit; no repair or default is invented.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub captured_device_safe_search: BTreeMap<Uuid, Option<crate::config::SafeSearchConfig>>,
}

/// Server `MAX_SOURCES` also bounds refresh_ack in WorkerStatusBody.
pub const MAX_RECEIPTS: usize = 32;

pub fn receipt_key(id: &str, seq: u64, version: u64) -> String {
    format!("{id}:{seq}:{version}")
}

/// Structural checks on the ONLY runtime fields the server may manage. Local
/// trust, upstreams, listener, paths, device mapping and every unsupported
/// response hint are never part of this value.
fn validate_runtime(settings: &RuntimeSettingsDto) -> Result<(), ManagementError> {
    if let Some(answers) = &settings.answer_settings {
        answers
            .validate()
            .map_err(|e| ManagementError::Integrity(e.to_string()))?;
    }
    if let Some(rules) = &settings.custom_rules {
        vantyr_network_dns_settings::validate_custom_rules(rules)
            .map_err(|e| ManagementError::Integrity(e.to_string()))?;
    }
    if settings.device_dns.len() > 32 {
        return Err(ManagementError::Integrity(
            "Too many device DNS overrides".into(),
        ));
    }
    for (id, device) in &settings.device_dns {
        if id.is_nil() {
            return Err(ManagementError::Integrity("Nil device DNS UUID".into()));
        }
        device
            .validate()
            .map_err(|e| ManagementError::Integrity(e.to_string()))?;
    }
    if let Some(access) = &settings.access_settings {
        access
            .validate()
            .map_err(|e| ManagementError::Integrity(e.to_string()))?;
    }
    if let Some(upstreams) = &settings.upstream_settings {
        upstreams
            .validate()
            .map_err(|e| ManagementError::Integrity(e.to_string()))?;
    }
    let invalid = || ManagementError::Integrity("applied runtime settings are invalid".into());
    if settings.cache.max_entries > MAX_CACHE_ENTRIES {
        return Err(invalid());
    }
    if settings.device_safe_search.len() > crate::config::MAX_DEVICES {
        return Err(invalid());
    }
    for (min, max) in [
        (
            settings.cache.positive_min_ttl_secs,
            settings.cache.positive_max_ttl_secs,
        ),
        (
            settings.cache.negative_min_ttl_secs,
            settings.cache.negative_max_ttl_secs,
        ),
    ] {
        if min.is_some_and(|ttl| ttl == 0 || ttl > MAX_TTL_SECS)
            || max.is_some_and(|ttl| ttl == 0 || ttl > MAX_TTL_SECS)
            || matches!((min, max), (Some(a), Some(b)) if a > b)
        {
            return Err(invalid());
        }
    }
    if let crate::management_dto::DenySettingsDto::Sinkhole {
        ipv4,
        ipv6,
        ttl_secs,
    } = &settings.deny
    {
        if !(1..=MAX_TTL_SECS).contains(ttl_secs) || (ipv4.is_none() && ipv6.is_none()) {
            return Err(invalid());
        }
        for raw in [ipv4.as_deref(), ipv6.as_deref()].into_iter().flatten() {
            if raw.is_empty()
                || raw.len() > MAX_IP_LEN
                || raw.chars().any(|c| c.is_control())
                || raw.parse::<std::net::IpAddr>().is_err()
            {
                return Err(invalid());
            }
        }
    }
    // Managed block-page HTML is already-stored content on the worker side.
    // Re-run the SHARED policy in memory and require an exact canonical fixed
    // point. A raw, unsafe, over-cap or noncanonical value fails closed here;
    // it is never rewritten, sanitized, defaulted or repaired. No stored byte
    // or persistence history is touched by this check.
    if let Some(records) = &settings.local_records {
        if records.len() > 128 {
            return Err(invalid());
        }
        let records = records.iter().map(|r| r.to_local()).collect::<Vec<_>>();
        crate::config::validate_rewrite_records(&records).map_err(|_| invalid())?;
    }
    if let Some(snippet) = &settings.block_page_html {
        vantyr_network_block_page::validate_canonical(snippet).map_err(|_| invalid())?;
    }
    Ok(())
}

/// Structural checks used by bundle consistency on load and apply.
pub fn validate_state(state: &ManagementState) -> Result<(), ManagementError> {
    for settings in state.captured_device_dns.values().flatten() {
        settings
            .validate()
            .map_err(|e| ManagementError::Integrity(e.to_string()))?;
    }
    if state.config.runtime.answer_settings.is_some() != state.captured_answers.is_some() {
        return Err(ManagementError::Integrity(
            "Missing original answer settings".into(),
        ));
    }
    if let Some(answers) = &state.captured_answers {
        answers
            .validate()
            .map_err(|e| ManagementError::Integrity(e.to_string()))?;
    }
    if state
        .config
        .runtime
        .device_dns
        .keys()
        .collect::<std::collections::BTreeSet<_>>()
        != state
            .captured_device_dns
            .keys()
            .collect::<std::collections::BTreeSet<_>>()
    {
        return Err(ManagementError::Integrity(
            "Missing original per-device DNS settings".into(),
        ));
    }
    if let Some(original) = &state.captured_access {
        original
            .clients
            .validate()
            .map_err(|e| ManagementError::Integrity(e.to_string()))?;
        original
            .admission
            .validate()
            .map_err(|e| ManagementError::Integrity(e.to_string()))?;
    }
    if state.config.runtime.access_settings.is_some() != state.captured_access.is_some() {
        return Err(ManagementError::Integrity(
            "Missing original access settings".into(),
        ));
    }
    if state.config.runtime.upstream_settings.is_some() != state.captured_upstreams.is_some() {
        return Err(ManagementError::Integrity(
            "Missing original upstream settings".into(),
        ));
    }
    if state.config.runtime.local_records.is_some() != state.captured_local_records.is_some() {
        return Err(ManagementError::Integrity(
            "local record baseline is missing".into(),
        ));
    }
    if let Some(records) = &state.captured_local_records {
        crate::config::validate_rewrite_records(records)
            .map_err(|e| ManagementError::Integrity(e.to_string()))?;
    }
    if state.config_version == 0 || !is_digest(&state.digest) {
        return Err(ManagementError::Integrity(
            "applied management version or digest is invalid".into(),
        ));
    }
    validate_runtime(&state.config.runtime)?;
    // Invariant: a managed global SafeSearch value must have exactly one
    // captured local baseline, and an unmanaged value must have none. Old
    // current states (neither field) stay valid; a state carrying a managed
    // value without its baseline is rejected rather than repaired or given an
    // invented default. This is checked on load and on every management commit.
    if state.config.runtime.safe_search.is_some() != state.captured_local_safe_search.is_some() {
        return Err(ManagementError::Integrity(
            "managed SafeSearch state has no single captured local baseline".into(),
        ));
    }
    // Per-device management is independent of the global switch, but every
    // managed device must have exactly one captured baseline and nothing else.
    // A wider, narrower or otherwise mismatched key set is malformed state,
    // never something to repair or default on load.
    let managed: std::collections::BTreeSet<_> = state
        .config
        .runtime
        .device_safe_search
        .keys()
        .copied()
        .collect();
    let captured: std::collections::BTreeSet<_> =
        state.captured_device_safe_search.keys().copied().collect();
    if managed != captured {
        return Err(ManagementError::Integrity(
            "managed per-device SafeSearch keys do not match captured baselines".into(),
        ));
    }
    if state.filter_identity.len() > 64 || state.filter_identity.chars().any(|c| c.is_control()) {
        return Err(ManagementError::Integrity(
            "applied filter identity is malformed".into(),
        ));
    }
    if state.receipts.len() > MAX_RECEIPTS {
        return Err(ManagementError::Integrity(
            "management receipts exceed the bound".into(),
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for ack in &state.receipts {
        if ack.source_id.is_empty()
            || ack.refresh_seq == 0
            || ack.config_version == 0
            || ack.config_version > state.config_version
            || !seen.insert((ack.source_id.clone(), ack.refresh_seq, ack.config_version))
        {
            return Err(ManagementError::Integrity(
                "management receipt is invalid or duplicated".into(),
            ));
        }
    }
    Ok(())
}

pub const READ_PATH: &str = "/worker/network/dns-management/read";
pub const STATUS_PATH: &str = "/worker/network/dns/status";
pub const COMMAND_READ: &str = "read_dns_management";
pub const COMMAND_STATUS: &str = "report_dns_status";
const KIND: &str = "dns";
const MAX_OPTIONS_BYTES: usize = 16 * 1024;
const MIN_POLL_SECS: u64 = 5;
const MAX_POLL_SECS: u64 = 3600;
const MIN_RESPONSE_BYTES: usize = 1024;
const MAX_RESPONSE_BYTES: usize = 64 * 1024;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OptionsFile {
    origin: String,
    #[serde(default)]
    unix_socket_file: Option<PathBuf>,
    #[serde(default)]
    ca_pem_path: Option<String>,
    credential_file: String,
    household_id: String,
    gateway_id: String,
    #[serde(default = "default_poll")]
    poll_interval_secs: u64,
    #[serde(default = "default_timeout")]
    request_timeout_secs: u64,
    #[serde(default = "default_response")]
    max_response_bytes: usize,
    #[serde(default)]
    endpoint_verification: bool,
    #[serde(default)]
    renew_credential: bool,
}

fn default_poll() -> u64 {
    60
}
fn default_timeout() -> u64 {
    10
}
fn default_response() -> usize {
    32 * 1024
}

/// Static operator inputs. Never contains a secret itself.
#[derive(Clone, Debug)]
pub struct ManagementOptions {
    origin: String,
    unix_socket_file: Option<PathBuf>,
    ca_pem_path: Option<PathBuf>,
    credential_path: PathBuf,
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    poll: Duration,
    timeout: Duration,
    max_response_bytes: usize,
    endpoint_verification: bool,
    renew_credential: bool,
}

impl ManagementOptions {
    pub fn load(path: &Path) -> Result<Self, ManagementError> {
        let bytes =
            read_private_file(path, MAX_OPTIONS_BYTES).map_err(ManagementError::InvalidConfig)?;
        let raw: OptionsFile = serde_json::from_slice(&bytes)
            .map_err(|_| ManagementError::InvalidConfig("options are not valid JSON".into()))?;
        let url = Url::parse(&raw.origin)
            .map_err(|_| ManagementError::InvalidConfig("origin is not an absolute URL".into()))?;
        if !crate::service_transport::origin_allowed(&url, raw.unix_socket_file.as_deref())
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.path().trim_end_matches('/').is_empty()
            || url.host_str().is_none()
        {
            return Err(ManagementError::InvalidConfig(
                "origin must be a bare https origin without userinfo, query or fragment".into(),
            ));
        }
        let authority = match url.port() {
            Some(port) => format!("{}:{port}", url.host_str().unwrap()),
            None => url.host_str().unwrap().to_owned(),
        };
        let household_id = Uuid::parse_str(&raw.household_id)
            .map_err(|_| ManagementError::InvalidConfig("household_id is not a UUID".into()))?;
        let gateway_id = Uuid::parse_str(&raw.gateway_id)
            .map_err(|_| ManagementError::InvalidConfig("gateway_id is not a UUID".into()))?;
        if !(MIN_POLL_SECS..=MAX_POLL_SECS).contains(&raw.poll_interval_secs) {
            return Err(ManagementError::InvalidConfig(
                "poll_interval_secs out of range".into(),
            ));
        }
        if raw.request_timeout_secs == 0 || raw.request_timeout_secs > 60 {
            return Err(ManagementError::InvalidConfig(
                "request_timeout_secs out of range".into(),
            ));
        }
        if !(MIN_RESPONSE_BYTES..=MAX_RESPONSE_BYTES).contains(&raw.max_response_bytes) {
            return Err(ManagementError::InvalidConfig(
                "max_response_bytes out of range".into(),
            ));
        }
        if raw.unix_socket_file.is_some()
            && (raw.ca_pem_path.is_some() || raw.endpoint_verification)
        {
            return Err(ManagementError::InvalidConfig(
                "local service mode does not use TLS certificates or endpoint verification".into(),
            ));
        }
        Ok(Self {
            origin: format!("{}://{authority}", url.scheme()),
            unix_socket_file: raw.unix_socket_file,
            ca_pem_path: raw.ca_pem_path.map(PathBuf::from),
            credential_path: PathBuf::from(raw.credential_file),
            household_id,
            gateway_id,
            poll: Duration::from_secs(raw.poll_interval_secs),
            timeout: Duration::from_secs(raw.request_timeout_secs),
            max_response_bytes: raw.max_response_bytes,
            endpoint_verification: raw.endpoint_verification,
            renew_credential: raw.renew_credential,
        })
    }

    pub fn credential_renewal_enabled(&self) -> bool {
        self.renew_credential
    }

    pub fn endpoint_verification_enabled(&self) -> bool {
        self.endpoint_verification
    }

    pub fn poll(&self) -> Duration {
        self.poll
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    pub fn max_response_bytes(&self) -> usize {
        self.max_response_bytes
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ManagementError {
    InvalidConfig(String),
    CredentialUnavailable,
    AuthDenied,
    Transport,
    HttpStatus(u16),
    LimitExceeded,
    Malformed(&'static str),
    Integrity(String),
    StaleVersion { found: u64, highwater: u64 },
    Conflict(String),
}

impl fmt::Display for ManagementError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(detail) => write!(f, "invalid management options: {detail}"),
            Self::CredentialUnavailable => write!(f, "management credential unavailable"),
            Self::AuthDenied => write!(f, "management credential denied"),
            Self::Transport => write!(f, "management transport failed"),
            Self::HttpStatus(code) => write!(f, "management HTTP status {code}"),
            Self::LimitExceeded => write!(f, "management response exceeded its byte limit"),
            Self::Malformed(part) => write!(f, "management response malformed: {part}"),
            Self::Integrity(detail) => write!(f, "management integrity failure: {detail}"),
            Self::StaleVersion { found, highwater } => {
                write!(
                    f,
                    "management version {found} is not newer than {highwater}"
                )
            }
            Self::Conflict(detail) => write!(f, "management conflict: {detail}"),
        }
    }
}
impl std::error::Error for ManagementError {}

/// Bounded management client. One instance per worker.
pub struct ManagementClient {
    http: Client,
    read_url: Url,
    status_url: Url,
    endpoint_report_url: Url,
    verification_read_url: Url,
    credential: ServiceCredential,
    household_id: Uuid,
    gateway_id: Uuid,
    max_response_bytes: usize,
}

impl fmt::Debug for ManagementClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ManagementClient")
            .field("read_url", &self.read_url.as_str())
            .field("status_url", &self.status_url.as_str())
            .field("endpoint_report_url", &self.endpoint_report_url.as_str())
            .field(
                "verification_read_url",
                &self.verification_read_url.as_str(),
            )
            .field("credential", &self.credential)
            .field("household_id", &self.household_id)
            .field("gateway_id", &self.gateway_id)
            .finish()
    }
}

impl ManagementClient {
    pub fn new(options: &ManagementOptions) -> Result<Self, ManagementError> {
        let credential = ServiceCredential::load(&options.credential_path)
            .map_err(|_| ManagementError::CredentialUnavailable)?;
        let mut builder = Client::builder()
            .no_proxy()
            .redirect(RedirectPolicy::none())
            .connect_timeout(options.timeout)
            .timeout(options.timeout);
        builder = crate::service_transport::configure(
            builder,
            &Url::parse(&options.origin)
                .map_err(|_| ManagementError::InvalidConfig("origin invalid".into()))?,
            options.unix_socket_file.as_deref(),
            &options.credential_path,
        )
        .map_err(|reason| ManagementError::InvalidConfig(reason.into()))?;
        if let Some(path) = &options.ca_pem_path {
            let pem = read_private_file(path, MAX_OPTIONS_BYTES)
                .map_err(|_| ManagementError::InvalidConfig("CA PEM unreadable".into()))?;
            let cert = Certificate::from_pem(&pem)
                .map_err(|_| ManagementError::InvalidConfig("CA PEM invalid".into()))?;
            builder = builder.tls_certs_merge([cert]);
        }
        let http = builder
            .build()
            .map_err(|_| ManagementError::InvalidConfig("client build failed".into()))?;
        let read_url = Url::parse(&format!("{}{}", options.origin, READ_PATH))
            .map_err(|_| ManagementError::InvalidConfig("read URL invalid".into()))?;
        let status_url = Url::parse(&format!("{}{}", options.origin, STATUS_PATH))
            .map_err(|_| ManagementError::InvalidConfig("status URL invalid".into()))?;
        let endpoint_report_url =
            Url::parse(&format!("{}{}", options.origin, ENDPOINT_REPORT_PATH)).map_err(|_| {
                ManagementError::InvalidConfig("endpoint report URL invalid".into())
            })?;
        let verification_read_url =
            Url::parse(&format!("{}{}", options.origin, VERIFICATION_READ_PATH)).map_err(|_| {
                ManagementError::InvalidConfig("verification read URL invalid".into())
            })?;
        Ok(Self {
            http,
            read_url,
            status_url,
            endpoint_report_url,
            verification_read_url,
            credential,
            household_id: options.household_id,
            gateway_id: options.gateway_id,
            max_response_bytes: options.max_response_bytes,
        })
    }

    pub fn gateway_id(&self) -> Uuid {
        self.gateway_id
    }

    pub fn household_id(&self) -> Uuid {
        self.household_id
    }

    pub(crate) async fn renew_credential(&self) -> Result<(), crate::renewal::RenewalError> {
        let credential = self
            .credential
            .header()
            .map_err(|_| crate::renewal::RenewalError::CredentialUnavailable)?;
        crate::renewal::renew(
            &self.http,
            &self.read_url,
            credential.expose_secret(),
            self.household_id,
            self.gateway_id,
        )
        .await
    }

    async fn post<B: serde::Serialize>(
        &self,
        url: &Url,
        body: &B,
    ) -> Result<Vec<u8>, ManagementError> {
        let credential = self
            .credential
            .header()
            .map_err(|_| ManagementError::CredentialUnavailable)?;
        let response = self
            .http
            .post(url.clone())
            .header(AUTHORIZATION, credential.expose_secret())
            .json(body)
            .send()
            .await
            .map_err(|_| ManagementError::Transport)?;
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Err(ManagementError::AuthDenied);
        }
        if !status.is_success() {
            return Err(ManagementError::HttpStatus(status.as_u16()));
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|_| ManagementError::Transport)?;
        if bytes.len() > self.max_response_bytes {
            return Err(ManagementError::LimitExceeded);
        }
        Ok(bytes.to_vec())
    }

    /// One bounded read. The response envelope is fully verified here.
    pub async fn read(&self) -> Result<WorkerReadResponse, ManagementError> {
        let body = WorkerReadBody {
            audience: CONTROLLER_AUDIENCE.to_owned(),
            command: COMMAND_READ.to_owned(),
            household_id: self.household_id,
            gateway_id: self.gateway_id,
            kind: KIND.to_owned(),
        };
        let bytes = self.post(&self.read_url, &body).await?;
        let response: WorkerReadResponse =
            serde_json::from_slice(&bytes).map_err(|_| ManagementError::Malformed("read"))?;
        self.verify_read(&response)?;
        Ok(response)
    }

    fn verify_read(&self, response: &WorkerReadResponse) -> Result<(), ManagementError> {
        if response.household_id != self.household_id
            || response.gateway_id != self.gateway_id
            || response.kind != KIND
        {
            return Err(ManagementError::Integrity(
                "response names another household, gateway or kind".into(),
            ));
        }
        if response.pending_probes.len() > 2 {
            return Err(ManagementError::LimitExceeded);
        }
        let mut probes = std::collections::BTreeSet::new();
        for probe in &response.pending_probes {
            if probe.id.is_nil()
                || !probes.insert(probe.id)
                || vantyr_network_dns_settings::hostname(&probe.name).is_err()
                || probe.expires_at <= response.server_time
                || probe.expires_at - response.server_time > chrono::Duration::seconds(60)
            {
                return Err(ManagementError::Integrity(
                    "Invalid DNS diagnostic request".into(),
                ));
            }
        }
        if response.config_version == 0 {
            if response.body_sha256.is_some()
                || response.config.is_some()
                || !response.pending_cache_clear.is_empty()
                || !response.pending_probes.is_empty()
            {
                return Err(ManagementError::Integrity(
                    "versionless response carried config or command fields".into(),
                ));
            }
            return Ok(());
        }
        let (Some(digest_value), Some(config)) =
            (response.body_sha256.as_deref(), response.config.as_ref())
        else {
            return Err(ManagementError::Integrity(
                "desired config is incomplete".into(),
            ));
        };
        if !is_digest(digest_value) {
            return Err(ManagementError::Integrity("digest is malformed".into()));
        }
        // Strict current shape only. An unknown field or a missing `runtime`
        // already failed deserialization; no fallback or coercion exists.
        let canonical = canonical_bytes(config)
            .map_err(|_| ManagementError::Integrity("config is not serializable".into()))?;
        if digest(&canonical) != digest_value {
            return Err(ManagementError::Integrity(
                "management config digest does not match".into(),
            ));
        }
        // Strict read-side check: a desired config carrying noncanonical or
        // unsafe block-page HTML is refused before any apply or state commit.
        // This reuses the same shared policy as load and commit, never repairs.
        validate_runtime(&config.runtime)?;
        Ok(())
    }

    /// Report one bounded observation. No applied/enforced/verified claim.
    pub async fn report(&self, body: &WorkerStatusBody) -> Result<(), ManagementError> {
        if body.household_id != self.household_id
            || body.gateway_id != self.gateway_id
            || body.kind != KIND
        {
            return Err(ManagementError::InvalidConfig(
                "status body has wrong identity".into(),
            ));
        }
        let _: serde_json::Value =
            serde_json::from_slice(&self.post(&self.status_url, body).await?)
                .map_err(|_| ManagementError::Malformed("status"))?;
        Ok(())
    }

    /// Post one ACTUAL endpoint observation through this same verified,
    /// no-proxy, scoped-credential client. This is an observation only; it does
    /// not change OS/controller configuration or claim reachability.
    pub async fn report_endpoints(
        &self,
        body: &EndpointReportBody,
    ) -> Result<EndpointReportReceipt, ManagementError> {
        if body.household_id != self.household_id
            || body.gateway_id != self.gateway_id
            || body.kind != ENDPOINT_KIND
            || body.audience != CONTROLLER_AUDIENCE
            || body.command != ENDPOINT_REPORT_COMMAND
            || body.boot_id.is_nil()
        {
            return Err(ManagementError::InvalidConfig(
                "endpoint report has wrong identity".into(),
            ));
        }
        if body.policy_revision == 0 || !is_digest(&body.policy_sha256) {
            return Err(ManagementError::Integrity(
                "endpoint report policy digest is malformed".into(),
            ));
        }
        let now = Utc::now();
        if now - body.observed_at > chrono::TimeDelta::seconds(MAX_OBSERVATION_AGE.as_secs() as i64)
            || body.observed_at - now
                > chrono::TimeDelta::seconds(MAX_OBSERVATION_FUTURE.as_secs() as i64)
        {
            return Err(ManagementError::InvalidConfig(
                "endpoint report observation time is out of range".into(),
            ));
        }
        validate_endpoints(&body.endpoints)
            .map_err(|error| ManagementError::Integrity(error.to_string()))?;
        let bytes = self.post(&self.endpoint_report_url, body).await?;
        let receipt: EndpointReportReceipt = serde_json::from_slice(&bytes)
            .map_err(|_| ManagementError::Malformed("endpoint report"))?;
        receipt
            .check(Utc::now())
            .map_err(|error: EndpointError| ManagementError::Integrity(error.to_string()))?;
        Ok(receipt)
    }

    /// Authenticated read of at most eight exact-nonce challenges. The proof
    /// arrives once in the response; it is never logged and its `Debug` is
    /// redacted. Local report/policy/clock binding is rechecked by the caller
    /// before any proof is installed into the in-memory registry.
    pub async fn read_challenges(
        &self,
        body: &ChallengeReadBody,
    ) -> Result<ChallengeReadResponse, ManagementError> {
        if body.household_id != self.household_id
            || body.gateway_id != self.gateway_id
            || body.kind != VERIFICATION_KIND
            || body.audience != CONTROLLER_AUDIENCE
            || body.command != VERIFICATION_READ_COMMAND
            || body.boot_id.is_nil()
            || body.report_id.is_nil()
        {
            return Err(ManagementError::InvalidConfig(
                "challenge read has wrong identity".into(),
            ));
        }
        let bytes = self.post(&self.verification_read_url, body).await?;
        let response: ChallengeReadResponse = serde_json::from_slice(&bytes)
            .map_err(|_| ManagementError::Malformed("verification read"))?;
        if response.challenges.len() > MAX_CHALLENGES {
            return Err(ManagementError::LimitExceeded);
        }
        let now = Utc::now();
        if now - response.server_time
            > chrono::TimeDelta::seconds(MAX_SERVER_TIME_AGE.as_secs() as i64)
            || response.server_time - now
                > chrono::TimeDelta::seconds(MAX_SERVER_TIME_FUTURE.as_secs() as i64)
        {
            return Err(ManagementError::Integrity(
                "challenge read clock is stale".into(),
            ));
        }
        for challenge in &response.challenges {
            validate_delivery_shape(challenge)
                .map_err(|error| ManagementError::Integrity(error.to_string()))?;
            if challenge.boot_id != body.boot_id || challenge.report_id != body.report_id {
                return Err(ManagementError::Integrity(
                    "challenge names another boot or report".into(),
                ));
            }
        }
        Ok(response)
    }
}

/// Shared clock for report timestamps (injected in tests where needed).
pub fn now() -> DateTime<Utc> {
    Utc::now()
}

/// Arc alias used by the coordinator.
pub type SharedClient = Arc<ManagementClient>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::management_dto::{ManagementConfig, SafeSearchSettingsDto, SafeSearchYouTubeDto};

    fn state() -> ManagementState {
        ManagementState {
            config_version: 1,
            digest: "a".repeat(64),
            config: ManagementConfig {
                runtime: RuntimeSettingsDto::default(),
                ..Default::default()
            },
            filter_identity: String::new(),
            receipts: Vec::new(),
            receipt_expiry: BTreeMap::new(),
            applied_at: None,
            last_error: None,
            captured_device_dns: BTreeMap::new(),
            captured_answers: None,
            captured_access: None,
            captured_upstreams: None,
            captured_local_records: None,
            captured_local_safe_search: None,
            captured_device_safe_search: BTreeMap::new(),
        }
    }

    fn managed() -> SafeSearchSettingsDto {
        SafeSearchSettingsDto {
            enabled: true,
            google: true,
            bing: false,
            youtube: SafeSearchYouTubeDto::Off,
        }
    }

    #[test]
    fn device_baselines_must_match_the_managed_key_set_exactly() {
        let mut candidate = state();
        let first = Uuid::parse_str("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee").unwrap();
        let second = Uuid::parse_str("bbbbbbbb-cccc-dddd-eeee-ffffffffffff").unwrap();
        candidate
            .config
            .runtime
            .device_safe_search
            .insert(first, managed());
        // A managed key without a captured baseline is malformed, not defaulted.
        assert!(validate_state(&candidate).is_err());
        candidate.captured_device_safe_search.insert(first, None);
        assert!(validate_state(&candidate).is_ok());
        // An extra baseline is just as invalid as a missing one.
        candidate.captured_device_safe_search.insert(second, None);
        assert!(validate_state(&candidate).is_err());
    }

    #[test]
    fn managed_device_entries_are_bounded_by_max_devices() {
        let mut candidate = state();
        for n in 0..=crate::config::MAX_DEVICES {
            let id = Uuid::from_u128(n as u128);
            candidate
                .config
                .runtime
                .device_safe_search
                .insert(id, managed());
            candidate.captured_device_safe_search.insert(id, None);
        }
        assert!(validate_state(&candidate).is_err());
    }

    #[test]
    fn block_page_html_must_be_an_exact_canonical_fixed_point() {
        let mut candidate = state();
        // Omission is valid and needs no baseline bookkeeping.
        assert!(validate_state(&candidate).is_ok());

        let canonical = vantyr_network_block_page::canonicalize(
            "<h1>Notice</h1><p>Access is restricted by household policy.</p>",
        )
        .unwrap()
        .into_string();
        candidate.config.runtime.block_page_html = Some(canonical.clone());
        assert!(validate_state(&candidate).is_ok());

        // Raw/unsafe, noncanonical and over-cap values fail closed. The stored
        // string is never rewritten by this validation.
        for raw in [
            "<p onclick=alert(1)>unsafe</p>".to_owned(),
            "&#38; not a fixed point".to_owned(),
            "<p>unclosed".to_owned(),
            "a".repeat(vantyr_network_block_page::MAX_SNIPPET_BYTES + 1),
        ] {
            candidate.config.runtime.block_page_html = Some(raw.clone());
            assert!(validate_state(&candidate).is_err());
            assert_eq!(
                candidate.config.runtime.block_page_html.as_deref(),
                Some(raw.as_str())
            );
        }
    }
}
