//! Closed network-alert contract. No persistence, authorization or delivery is
//! performed here. Handlers must authorize the household independently.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use vantyr_network_policy::http_policy::{
    validate_canonical_http_host, validate_canonical_http_path,
};

pub const MAX_RULES_PER_HOUSEHOLD: usize = 64;
pub const MAX_CHECKS_PER_EVENT: usize = 64;
pub const MAX_PATTERN_BYTES: usize = 256;
pub const MAX_NAME_BYTES: usize = 80;
pub const MAX_HOST_BYTES: usize = 253;
pub const MAX_PATH_BYTES: usize = 2048;
pub const MAX_ORIGIN_BYTES: usize = 300;
pub const MAX_RULE_BODY_BYTES: usize = 64 * 1024;
pub const MAX_RECIPIENT_BINDINGS: usize = 64;
pub const MAX_COOLDOWN_SECS: u32 = 86_400;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AlertFamily {
    Network,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum NetworkScope {
    // Empty struct variant is intentional: serde's internally tagged unit
    // variants ignore extra fields even with enum-level deny_unknown_fields.
    Household {},
    Device { device_id: Uuid },
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum KeywordTarget {
    Host,
    ObservablePath,
}

/// Regex is deliberately not a variant: an explicit `regex` is rejected.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LiteralMode {
    Substring,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DomainMode {
    Exact,
    Suffix,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PathMode {
    Exact,
    SegmentPrefix,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum NetworkCondition {
    Keyword {
        target: KeywordTarget,
        pattern: String,
        match_mode: LiteralMode,
        case_insensitive: bool,
    },
    Domain {
        host: String,
        mode: DomainMode,
    },
    Path {
        host: String,
        path: String,
        mode: PathMode,
    },
    Url {
        origin: String,
        path: String,
        mode: PathMode,
    },
    BlockedCategory {
        category_key: String,
    },
}

const fn default_cooldown() -> u32 {
    300
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkRuleWrite {
    pub family: AlertFamily,
    pub name: String,
    pub enabled: bool,
    pub scope: NetworkScope,
    pub condition: NetworkCondition,
    #[serde(default = "default_cooldown")]
    pub cooldown_secs: u32,
    /// Server-owned approved household bindings, never arbitrary URLs/secrets.
    pub recipient_binding_ids: Vec<Uuid>,
}

/// Validation is required even for programmatically constructed rules. The
/// private field prevents the pure matcher from accepting unchecked settings.
#[derive(Clone, Debug)]
pub struct ValidatedNetworkRule(NetworkRuleWrite);

impl ValidatedNetworkRule {
    pub fn settings(&self) -> &NetworkRuleWrite {
        &self.0
    }
}

pub fn parse_rule(bytes: &[u8]) -> Result<ValidatedNetworkRule, &'static str> {
    if bytes.len() > MAX_RULE_BODY_BYTES {
        return Err("rule body exceeds 64 KiB");
    }
    let rule = serde_json::from_slice(bytes).map_err(|_| "invalid closed network rule")?;
    validate_rule(rule)
}

pub fn validate_rule(rule: NetworkRuleWrite) -> Result<ValidatedNetworkRule, &'static str> {
    if rule.name.trim().is_empty()
        || rule.name.len() > MAX_NAME_BYTES
        || rule.name.chars().any(char::is_control)
    {
        return Err("invalid rule name");
    }
    if rule.cooldown_secs > MAX_COOLDOWN_SECS {
        return Err("invalid cooldown");
    }
    if matches!(rule.scope, NetworkScope::Device { device_id } if device_id.is_nil()) {
        return Err("device id must not be nil");
    }
    if rule.recipient_binding_ids.len() > MAX_RECIPIENT_BINDINGS {
        return Err("too many recipient bindings");
    }
    let mut seen = std::collections::HashSet::new();
    for id in &rule.recipient_binding_ids {
        if id.is_nil() || !seen.insert(*id) {
            return Err("invalid recipient binding");
        }
    }
    match &rule.condition {
        NetworkCondition::Keyword { pattern, .. } => {
            if pattern.trim().is_empty() || pattern.len() > MAX_PATTERN_BYTES {
                return Err("invalid keyword length");
            }
            // Literal text only: do not admit complete URLs, query, fragment,
            // userinfo, obvious credential markers or hidden control bytes.
            let screened = super::dns_events_dto::normalize_text(
                pattern,
                MAX_PATTERN_BYTES,
                "invalid keyword",
            )
            .map_err(|_| "keyword is not privacy screened")?;
            if screened != *pattern {
                return Err("keyword must not require trimming");
            }
            if pattern.contains('#') || pattern.contains('@') {
                return Err("keyword contains URL metadata");
            }
        }
        NetworkCondition::Domain { host, .. } => validate_host(host)?,
        NetworkCondition::Path { host, path, .. } => {
            validate_host(host)?;
            validate_path(path)?;
        }
        NetworkCondition::Url { origin, path, .. } => {
            validate_origin(origin)?;
            validate_path(path)?;
        }
        NetworkCondition::BlockedCategory { category_key } => validate_catalog_key(category_key)?,
    }
    Ok(ValidatedNetworkRule(rule))
}

pub(super) fn validate_host(host: &str) -> Result<(), &'static str> {
    validate_canonical_http_host(host)?;
    if super::dns_events_dto::normalize_domain(host).map_err(|_| "host is not privacy screened")?
        != host
    {
        return Err("host must already be canonical");
    }
    Ok(())
}

pub(super) fn validate_path(path: &str) -> Result<(), &'static str> {
    validate_canonical_http_path(path)?;
    super::proxy_events_dto::normalize_path(path).map_err(|_| "path is not privacy screened")?;
    Ok(())
}

/// Reuses maintained origin parsing and HTTP host validation, never DNS I/O.
pub(super) fn validate_origin(origin: &str) -> Result<String, &'static str> {
    if origin.len() > MAX_ORIGIN_BYTES {
        return Err("origin exceeds byte limit");
    }
    let canonical =
        super::proxy_events_dto::normalize_origin(origin).map_err(|_| "invalid origin")?;
    if canonical != origin {
        return Err("origin must already be canonical");
    }
    let parsed = url::Url::parse(origin).map_err(|_| "invalid origin")?;
    let host = parsed.host_str().ok_or("origin has no host")?;
    validate_host(host)?;
    Ok(host.to_string())
}

pub(super) fn validate_catalog_key(key: &str) -> Result<(), &'static str> {
    if key.is_empty()
        || key.len() > MAX_PATTERN_BYTES
        || !key.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.')
        })
    {
        return Err("invalid category key");
    }
    Ok(())
}

/// Source identities intentionally mirror the different existing DB keys.
#[derive(Clone, Debug, Serialize, PartialEq, Eq, Hash)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum NetworkSourceKey {
    Dns {
        household_id: Uuid,
        event_id: Uuid,
    },
    Proxy {
        household_id: Uuid,
        gateway_id: Uuid,
        event_id: Uuid,
    },
}

impl NetworkSourceKey {
    pub fn household_id(&self) -> Uuid {
        match self {
            Self::Dns { household_id, .. } | Self::Proxy { household_id, .. } => *household_id,
        }
    }
    pub(super) fn validate(&self) -> Result<(), &'static str> {
        let (household, event, gateway) = match self {
            Self::Dns {
                household_id,
                event_id,
            } => (household_id, event_id, None),
            Self::Proxy {
                household_id,
                gateway_id,
                event_id,
            } => (household_id, event_id, Some(gateway_id)),
        };
        if household.is_nil() || event.is_nil() || gateway.is_some_and(|id| id.is_nil()) {
            return Err("invalid source identity");
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ObservedDecision {
    Allowed,
    Blocked,
    Unknown,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CategoryBasis {
    Domain,
    SafeUrlPrefix,
}

/// Not Deserialize: worker strings/list titles cannot construct this evidence.
/// Only the future server-owned classifier adapter may call the constructor.
#[derive(Clone, Debug, Serialize)]
pub struct ServerCategoryEvidence {
    key: String,
    classifier_id: String,
    classifier_revision: u64,
    entry_id: String,
    basis: CategoryBasis,
}

impl ServerCategoryEvidence {
    pub(super) fn from_server_classifier(
        key: String,
        classifier_id: String,
        classifier_revision: u64,
        entry_id: String,
        basis: CategoryBasis,
    ) -> Result<Self, &'static str> {
        validate_catalog_key(&key)?;
        for value in [&classifier_id, &entry_id] {
            if value.is_empty()
                || value.len() > 80
                || !value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'))
            {
                return Err("invalid classifier provenance");
            }
        }
        if classifier_revision == 0 {
            return Err("classifier revision must be positive");
        }
        Ok(Self {
            key,
            classifier_id,
            classifier_revision,
            entry_id,
            basis,
        })
    }
    pub fn key(&self) -> &str {
        &self.key
    }
    pub fn basis(&self) -> CategoryBasis {
        self.basis
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CategoryEvidence {
    Unknown,
    Known { provenance: ServerCategoryEvidence },
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HttpVisibility {
    PlainHttp,
    InspectedHttps,
    /// A connection authority only. No visited page or URL path was observed.
    Connect,
}

/// Available means the EXACT retained, screened/redacted representation. The
/// screening is best effort, not a guarantee that arbitrary paths lack secrets.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "state", content = "value", rename_all = "snake_case")]
pub enum RetainedPath {
    Available(String),
    Redacted,
    Unavailable,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RetainedObservation {
    Dns {
        host: String,
    },
    Http {
        visibility: HttpVisibility,
        host: String,
        origin: String,
        path: RetainedPath,
    },
}

/// Read contract only; authorization, retention and durable delivery are future
/// DB/service work. No inferred person, agent id, keys or screenshot fields.
#[derive(Clone, Debug, Serialize)]
pub struct NetworkAlertHistory {
    pub family: AlertFamily,
    pub id: Uuid,
    pub household_id: Uuid,
    pub rule_id: Option<Uuid>,
    pub rule_revision: u64,
    pub rule_name: String,
    pub source_key: NetworkSourceKey,
    pub device_id: Option<Uuid>,
    pub observation: RetainedObservation,
    pub decision: ObservedDecision,
    pub category: CategoryEvidence,
    pub matched: HistoryMatch,
    pub observed_at: DateTime<Utc>,
    pub received_at: DateTime<Utc>,
    pub matched_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub delivery: DeliverySummary,
}

/// Describes what the retained observation matched, never page contents or a
/// claim that a classification caused the worker's blocking decision.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HistoryMatch {
    Keyword {
        target: KeywordTarget,
        pattern: String,
    },
    Domain,
    Path,
    Url,
    BlockedCategory {
        category_key: String,
    },
}

#[derive(Clone, Debug, Serialize)]
pub struct DeliverySummary {
    pub pending: u32,
    pub delivered: u32,
    pub retryable: u32,
    pub terminal: u32,
    pub cancelled: u32,
    pub expired: u32,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportingAvailability {
    Unknown,
    Unavailable,
    ReceivingObservations,
}

/// Empty retained history never means no browsing or complete monitoring.
#[derive(Clone, Debug, Serialize)]
pub struct NetworkHistoryCoverage {
    pub availability: ReportingAvailability,
    pub last_received_at: Option<DateTime<Utc>>,
    pub retained_from: Option<DateTime<Utc>>,
    pub truncated: bool,
    pub completeness: ObservationCompleteness,
    pub capabilities: NetworkMatchCapabilities,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationCompleteness {
    IncompleteObservationsOnly,
}

#[derive(Clone, Debug, Serialize)]
pub struct NetworkMatchCapabilities {
    pub observable_path_available: bool,
    pub server_category_provenance_available: bool,
    pub keyword_target_limits: KeywordLimits,
}

#[derive(Clone, Debug, Serialize)]
pub struct KeywordLimits {
    pub pattern_bytes: usize,
    pub host_bytes: usize,
    pub observable_path_bytes: usize,
    pub max_checks_per_event: usize,
}

impl Default for KeywordLimits {
    fn default() -> Self {
        Self {
            pattern_bytes: MAX_PATTERN_BYTES,
            host_bytes: MAX_HOST_BYTES,
            observable_path_bytes: MAX_PATH_BYTES,
            max_checks_per_event: MAX_CHECKS_PER_EVENT,
        }
    }
}
