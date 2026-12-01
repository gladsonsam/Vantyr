//! Worker-side mirror of the ONE current DNS-management wire contract.
//!
//! Field order mirrors the server DTOs exactly because the server-owned
//! `body_sha256` is a digest of canonical serde bytes. Unknown fields are
//! rejected; there is no version dispatch, legacy reader or fallback shape.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub const MAX_RESPONSE_BYTES: usize = 32 * 1024;
pub const MAX_CACHE_ENTRIES: u64 = 65_536;
pub const MAX_TTL_SECS: u32 = 86_400;
pub const MAX_IP_LEN: usize = 45;

fn default_true() -> bool {
    true
}
fn default_cache_entries() -> u64 {
    4096
}
fn default_sinkhole_ttl() -> u32 {
    60
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ListFormatDto {
    Hosts,
    Abp,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SourceMetadataDto {
    pub title: String,
    pub publisher: String,
    pub license: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SubscriptionSourceDto {
    pub id: String,
    pub url: String,
    pub format: ListFormatDto,
    pub enabled: bool,
    #[serde(default)]
    pub interval_secs: Option<u64>,
    #[serde(default)]
    pub max_stale_secs: Option<u64>,
    pub metadata: SourceMetadataDto,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ServiceDomainDto {
    Exact { value: String },
    Suffix { value: String },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceDto {
    pub id: String,
    pub label: String,
    pub version: String,
    pub domains: Vec<ServiceDomainDto>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub evidence: Option<String>,
    #[serde(default)]
    pub license: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceCatalogDto {
    pub version: String,
    #[serde(default)]
    pub services: Vec<ServiceDto>,
}

/// Bounded cache controls mirrored from the server DTO and mapped onto the
/// accepted local `CacheConfig` only for these fields.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CacheSettingsDto {
    #[serde(default, skip_serializing_if = "is_false")]
    pub dnssec: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_cache_entries")]
    pub max_entries: u64,
    #[serde(default)]
    pub positive_min_ttl_secs: Option<u32>,
    #[serde(default)]
    pub positive_max_ttl_secs: Option<u32>,
    #[serde(default)]
    pub negative_min_ttl_secs: Option<u32>,
    #[serde(default)]
    pub negative_max_ttl_secs: Option<u32>,
}

impl Default for CacheSettingsDto {
    fn default() -> Self {
        Self {
            dnssec: false,
            enabled: true,
            max_entries: 4096,
            positive_min_ttl_secs: None,
            positive_max_ttl_secs: None,
            negative_min_ttl_secs: None,
            negative_max_ttl_secs: None,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum DenySettingsDto {
    #[default]
    Nxdomain,
    Refused,
    Sinkhole {
        #[serde(default)]
        ipv4: Option<String>,
        #[serde(default)]
        ipv6: Option<String>,
        #[serde(default = "default_sinkhole_ttl")]
        ttl_secs: u32,
    },
}

/// YouTube Restricted Mode selection carried by the one current wire contract.
/// This is a closed three-state enum: no numeric or free-form mode is accepted.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SafeSearchYouTubeDto {
    #[default]
    Off,
    Moderate,
    Strict,
}

/// Provider switches for the managed global SafeSearch policy. `enabled` is
/// required; the provider switches and the YouTube mode default off. The shape
/// carries no provider address or domain: unknown fields (including any
/// attempted IP/domain override) are rejected, and targets are selected only
/// from the maintained local catalog.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SafeSearchSettingsDto {
    pub enabled: bool,
    #[serde(default)]
    pub google: bool,
    #[serde(default)]
    pub bing: bool,
    #[serde(default)]
    pub youtube: SafeSearchYouTubeDto,
}

impl SafeSearchSettingsDto {
    /// Map onto the existing operator `SafeSearchConfig`. Device overrides are
    /// never touched and no identity or provider address is inferred.
    pub fn to_local(&self) -> crate::config::SafeSearchConfig {
        crate::config::SafeSearchConfig {
            enabled: self.enabled,
            google: self.google,
            bing: self.bing,
            youtube: match self.youtube {
                SafeSearchYouTubeDto::Off => crate::config::YouTubeSafeSearch::Off,
                SafeSearchYouTubeDto::Moderate => crate::config::YouTubeSafeSearch::Moderate,
                SafeSearchYouTubeDto::Strict => crate::config::YouTubeSafeSearch::Strict,
            },
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum LocalRecordDto {
    A {
        name: String,
        ttl: u32,
        addr: String,
    },
    Aaaa {
        name: String,
        ttl: u32,
        addr: String,
    },
    Cname {
        name: String,
        ttl: u32,
        target: String,
    },
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSettingsDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer_settings: Option<vantyr_network_dns_settings::AnswerSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_rules: Option<String>,
    #[serde(default)]
    pub cache: CacheSettingsDto,
    #[serde(default)]
    pub deny: DenySettingsDto,
    /// Genuinely optional: an omitted field reserializes to the same bytes as
    /// before this field existed, so the server-owned canonical digest and all
    /// prior migration bytes/checksums stay unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safe_search: Option<SafeSearchSettingsDto>,
    /// Managed per-device SafeSearch overrides, keyed by the UUID of an
    /// EXISTING operator `DeviceConfig`. Empty means no device is managed;
    /// an entry replaces that device's whole provider policy, including its
    /// `enabled` switch. No device, identity, IP/range, profile or allow rule
    /// is created from this field. Malformed UUID keys are rejected at parse.
    /// Omission reserializes to the pinned fixture bytes unchanged.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub device_safe_search: BTreeMap<Uuid, SafeSearchSettingsDto>,
    /// Optional operator-supplied block-page snippet. The worker treats this
    /// strictly as stored content: every read/load/commit re-runs the shared
    /// canonical policy in memory and rejects anything raw, unsafe,
    /// noncanonical or over the cap without rewriting or repairing it. `None`
    /// means the fixed built-in neutral page. Omission reserializes to the
    /// pinned fixture bytes unchanged, so the server-owned digest stays put.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_page_html: Option<String>,
    /// None leaves operator records alone; Some replaces them until reset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_records: Option<Vec<LocalRecordDto>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_settings: Option<vantyr_network_dns_settings::UpstreamSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_settings: Option<vantyr_network_dns_settings::AccessSettings>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub device_dns: BTreeMap<Uuid, vantyr_network_dns_settings::DeviceDnsSettings>,
}

/// The ONLY desired config shape. `runtime` is required: an older body that
/// omits it fails strict parsing instead of being silently upgraded.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ManagementConfig {
    #[serde(default)]
    pub sources: Vec<SubscriptionSourceDto>,
    #[serde(default)]
    pub catalog: Option<ServiceCatalogDto>,
    #[serde(default)]
    pub selected_services: Vec<String>,
    pub runtime: RuntimeSettingsDto,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadState {
    NeverFetched,
    Fresh,
    Stale,
    Disabled,
    FailedWithLastGood,
    Unavailable,
    Quarantined,
}

impl DownloadState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NeverFetched => "never_fetched",
            Self::Fresh => "fresh",
            Self::Stale => "stale",
            Self::Disabled => "disabled",
            Self::FailedWithLastGood => "failed_with_last_good",
            Self::Unavailable => "unavailable",
            Self::Quarantined => "quarantined",
        }
    }
}

impl std::str::FromStr for DownloadState {
    type Err = ();
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "never_fetched" => Ok(Self::NeverFetched),
            "fresh" => Ok(Self::Fresh),
            "stale" => Ok(Self::Stale),
            "disabled" => Ok(Self::Disabled),
            "failed_with_last_good" => Ok(Self::FailedWithLastGood),
            "unavailable" => Ok(Self::Unavailable),
            "quarantined" => Ok(Self::Quarantined),
            _ => Err(()),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AppliedStatusDto {
    pub config_version: u64,
    pub generation: u64,
    pub filter_generation: u64,
    pub filter_identity: String,
    #[serde(default)]
    pub applied_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SourceStatusDto {
    pub id: String,
    pub download: DownloadState,
    #[serde(default)]
    pub checked_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub fetched_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub content_changed_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub next_due_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub stale: bool,
    #[serde(default)]
    pub failure_count: u64,
    #[serde(default)]
    pub cooldown_until: Option<DateTime<Utc>>,
    #[serde(default)]
    pub last_error: Option<String>,
    pub bytes: u64,
    #[serde(default)]
    pub rule_count: Option<u64>,
    #[serde(default)]
    pub downloaded_sha256: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RefreshAckDto {
    pub source_id: String,
    pub refresh_seq: u64,
    pub config_version: u64,
}

/// Truthful cache-clear ack: `cleared_at` is the worker clock at the actual
/// `clear_cache()` call. No entries count and no generation claim.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ClearAckDto {
    pub clear_seq: u64,
    pub config_version: u64,
    pub cleared_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerReadBody {
    pub audience: String,
    pub command: String,
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub kind: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PendingRefreshView {
    pub source_id: String,
    pub refresh_seq: u64,
    pub config_version: u64,
    /// Server-owned expiry; an expired or future-version token is ignored.
    pub expires_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PendingCacheClearView {
    pub clear_seq: u64,
    pub config_version: u64,
    pub expires_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerReadResponse {
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub kind: String,
    pub config_version: u64,
    pub body_sha256: Option<String>,
    pub config: Option<ManagementConfig>,
    #[serde(default)]
    pub pending_refreshes: Vec<PendingRefreshView>,
    /// Current cache-clear command.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_cache_clear: Vec<PendingCacheClearView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_probes: Vec<vantyr_network_dns_settings::DnsProbeRequest>,
    pub server_time: DateTime<Utc>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerStatusBody {
    pub audience: String,
    pub command: String,
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub kind: String,
    pub report_id: Uuid,
    pub config_version: u64,
    pub body_sha256: String,
    pub reported_at: DateTime<Utc>,
    /// `null` is truthful when desired config exists but nothing was applied.
    #[serde(default)]
    pub applied: Option<AppliedStatusDto>,
    pub sources: Vec<SourceStatusDto>,
    #[serde(default)]
    pub refresh_ack: Vec<RefreshAckDto>,
    /// Current cache-clear acknowledgements; omitted when none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clear_ack: Vec<ClearAckDto>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub probe_results: Vec<vantyr_network_dns_settings::DnsProbeResult>,
}

/// Canonical bytes and digest, matching the server's ordered struct layout.
pub fn canonical_bytes(config: &ManagementConfig) -> Result<Vec<u8>, serde_json::Error> {
    serde_json::to_vec(config)
}

pub fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn is_digest(raw: &str) -> bool {
    raw.len() == 64
        && raw
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl LocalRecordDto {
    pub fn to_local(&self) -> crate::config::RecordSpec {
        match self {
            Self::A { name, ttl, addr } => crate::config::RecordSpec::A {
                name: name.clone(),
                ttl: *ttl,
                addr: addr.clone(),
            },
            Self::Aaaa { name, ttl, addr } => crate::config::RecordSpec::Aaaa {
                name: name.clone(),
                ttl: *ttl,
                addr: addr.clone(),
            },
            Self::Cname { name, ttl, target } => crate::config::RecordSpec::Cname {
                name: name.clone(),
                ttl: *ttl,
                target: target.clone(),
            },
        }
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    const READ: &str = include_str!("../../../tests/network-contracts/dns-management/read.json");
    const REPORT: &str =
        include_str!("../../../tests/network-contracts/dns-management/report.json");

    #[test]
    fn shared_read_fixture_parses_verifies_digest_and_roundtrips() {
        let expected: Value = serde_json::from_str(READ).unwrap();
        let response: WorkerReadResponse = serde_json::from_value(expected.clone()).unwrap();
        assert_eq!(response.config_version, 1);
        assert!(response.config.as_ref().unwrap().runtime.cache.enabled);
        assert_eq!(response.pending_cache_clear.len(), 1);
        let config = response.config.as_ref().unwrap();
        assert_eq!(
            digest(&canonical_bytes(config).unwrap()),
            response.body_sha256.as_deref().unwrap()
        );
        assert_eq!(
            response.body_sha256.as_deref().unwrap(),
            "4652ce3244e14658db02de0c05520507d0d92619a434a6a455a8309f5dbb6d37"
        );
        assert_eq!(serde_json::to_value(response).unwrap(), expected);
    }

    #[test]
    fn shared_report_fixture_parses_and_roundtrips() {
        let expected: Value = serde_json::from_str(REPORT).unwrap();
        let report: WorkerStatusBody = serde_json::from_value(expected.clone()).unwrap();
        assert_eq!(report.clear_ack.len(), 1);
        assert_eq!(report.applied.as_ref().unwrap().generation, 5);
        assert_eq!(serde_json::to_value(report).unwrap(), expected);
    }

    #[test]
    fn strict_schema_rejects_missing_expiry_and_unknown_fields() {
        let mut value: Value = serde_json::from_str(READ).unwrap();
        value["pending_cache_clear"][0]
            .as_object_mut()
            .unwrap()
            .remove("expires_at");
        assert!(serde_json::from_value::<WorkerReadResponse>(value).is_err());

        let mut value: Value = serde_json::from_str(REPORT).unwrap();
        value["future_field"] = json!(1);
        assert!(serde_json::from_value::<WorkerStatusBody>(value).is_err());
    }

    #[test]
    fn unknown_old_shape_is_rejected_without_a_fallback() {
        let current: Value = serde_json::from_str(READ).unwrap();
        let mut old = current["config"].clone();
        old.as_object_mut().unwrap().remove("runtime");
        assert!(serde_json::from_value::<ManagementConfig>(old).is_err());

        let mut versioned = current.clone();
        versioned["schema_version"] = json!(1);
        assert!(serde_json::from_value::<WorkerReadResponse>(versioned).is_err());

        // An unsupported runtime hint is not silently ignored either.
        let mut unsupported = current["config"].clone();
        unsupported["runtime"]["cache"]["serve_expired"] = json!(true);
        assert!(serde_json::from_value::<ManagementConfig>(unsupported).is_err());
    }
}
