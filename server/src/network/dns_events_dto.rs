//! Strict, privacy-minimal shapes for durable DNS event ingestion and reads.
//!
//! Every struct rejects unknown fields. The worker may report only a bounded
//! DNS observation: a query name, DNS metadata and an allow/deny decision. It
//! cannot carry a person id, a verified/enforced flag, a URL, a path, a body,
//! a header or a secret. Server-owned fields (household, gateway, receipt,
//! received time) come from the authenticated credential and the server clock.

use std::collections::HashSet;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};

/// Maximum events in one accepted batch and the matching database CHECK.
pub const MAX_EVENTS_PER_BATCH: usize = 256;
/// Body cap applied as an axum layer before deserialization.
pub const MAX_REQUEST_BYTES: usize = 256 * 1024;
pub const MAX_NAME_LEN: usize = 253;
pub const MAX_REASON_LEN: usize = 64;
pub const MAX_TEXT_LEN: usize = 200;
pub const MAX_ID_LEN: usize = 64;
pub const MAX_QUERY_TYPE_LEN: usize = 8;
pub const MAX_PROTOCOL_LEN: usize = 12;
/// Worker-reported occurrence time window.
pub const MAX_FUTURE_SKEW: ChronoDuration = ChronoDuration::seconds(60);
pub const MAX_OBSERVATION_AGE: ChronoDuration = ChronoDuration::days(30);
/// Read bounds.
pub const MAX_PAGE_LIMIT: u32 = 200;
pub const MAX_OFFSET: u32 = 100_000;
pub const MAX_TOP_N: usize = 20;

/// Wire versions. v1 is byte-identical to the legacy wire and omits the key;
/// v2 is opt-in and carries the additive visibility facts.
pub const WIRE_VERSION_V1: u32 = 1;
pub const WIRE_VERSION_V2: u32 = 2;
const CLIENT_ADDR_MAX_LEN: usize = 45;
const RESPONSE_RCODE_MAX: u16 = 4095;
const RESPONSE_ERROR_MAX_LEN: usize = 64;

const QUERY_TYPES: &[&str] = &[
    "A", "AAAA", "CNAME", "SOA", "TXT", "MX", "SRV", "NS", "PTR", "CAA", "SVCB", "HTTPS", "DNAME",
    "DS", "DNSKEY", "ANY",
];
const PROTOCOLS: &[&str] = &[
    "udp", "tcp", "dot", "doh", "doq", "dnscrypt", "h3", "unknown",
];
const CACHE_STATES: &[&str] = &["hit", "miss", "stale", "bypass", "unknown"];
/// Actual response outcome from the maintained response/send seam. Distinct
/// from the policy decision recorded by `allow`.
const RESPONSE_OUTCOMES: &[&str] = &[
    "answered",
    "denied",
    "error",
    "send_failed",
    "encode_failed",
    "no_response",
    "not_processed",
];
/// Opaque static error codes only. No raw error text and no secrets.
const RESPONSE_ERRORS: &[&str] = &[
    "send_failed",
    "encode_failed",
    "no_response",
    "parse_failed",
];
/// Bounded reason tokens for pre-policy paths. The question is WITHHELD on
/// these paths (it may exist on the wire); it is not declared malformed.
const PRE_POLICY_REASONS: &[&str] = &[
    "malformed",
    "non_query",
    "badvers",
    "client_access_denied",
    "admission_limited",
    "admission_full",
    "admission_any_guard",
];
/// Outcomes where no maintained response was produced, so no RCODE exists.
const NO_RESPONSE_OUTCOMES: &[&str] = &["send_failed", "encode_failed", "no_response"];
const SECRET_MARKERS: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "token",
    "api_key",
    "apikey",
    "authorization",
    "bearer ",
    "cookie",
    "credential",
    "private_key",
    "session_id",
];

fn bad(message: &'static str) -> ApiError {
    ApiError::bad_request(message)
}

/// A domain-shaped, privacy-clean token. Never a URL, path, query string or
/// credential. This is the single gate for all free-text fields.
fn clean_token(value: &str, max: usize, allow_dot: bool) -> bool {
    if value.is_empty() || value.len() > max || value.chars().any(char::is_control) {
        return false;
    }
    let lower = value.to_ascii_lowercase();
    if lower.contains("://")
        || lower.contains('@')
        || lower.contains('?')
        || lower.contains('#')
        || lower.contains("..")
    {
        return false;
    }
    if SECRET_MARKERS.iter().any(|m| lower.contains(m)) {
        return false;
    }
    if allow_dot {
        // Query names use letters, digits, hyphen, underscore and dots. A
        // trailing root dot is accepted and normalised away by the caller.
        value
            .trim_end_matches('.')
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
    } else {
        true
    }
}

/// Normalise a query name and reject any URL/secret-shaped input.
pub fn normalize_domain(value: &str) -> ApiResult<String> {
    let trimmed = value.trim();
    if !clean_token(trimmed, MAX_NAME_LEN, true) {
        return Err(bad("invalid DNS query name"));
    }
    let normalized = trimmed.trim_end_matches('.').to_ascii_lowercase();
    if normalized.is_empty() {
        return Err(bad("invalid DNS query name"));
    }
    Ok(normalized)
}

/// Bounded opaque token (reason code, applied rule, upstream label, source id).
pub fn normalize_text(value: &str, max: usize, field: &'static str) -> ApiResult<String> {
    if !clean_token(value.trim(), max, false) {
        return Err(bad(field));
    }
    Ok(value.trim().to_string())
}

/// v1 batches omit `schema_version` entirely, keeping the legacy bytes.
fn is_wire_v1(version: &u32) -> bool {
    *version == WIRE_VERSION_V1
}

/// A canonical IP literal from an accepted socket peer. Hex/digit/dot/colon
/// only: no port, no hostname, no URL, no secret, no reverse-DNS text.
fn normalize_client_addr(value: &str) -> ApiResult<String> {
    let v = value.trim();
    if v.is_empty()
        || v.len() > CLIENT_ADDR_MAX_LEN
        || !v
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b == b'.' || b == b':')
    {
        return Err(bad("invalid client_addr"));
    }
    v.parse::<std::net::IpAddr>()
        .map(|address| address.to_string())
        .map_err(|_| bad("invalid client_addr"))
}

// ─── Worker batch ────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EventBatchBody {
    pub audience: String,
    pub command: String,
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub kind: String,
    /// Server-generated by the worker coordinator; dedup with the digest.
    pub batch_id: Uuid,
    pub events: Vec<DnsEventDto>,
    /// Wire version. v1 omits the key (byte-identical to the legacy wire);
    /// v2 is opt-in and carries the additive visibility facts. Only 1 and 2
    /// are accepted. `extended_visibility` is a capture-side option, never a
    /// wire key.
    #[serde(default = "wire_v1", skip_serializing_if = "is_wire_v1")]
    pub schema_version: u32,
}

fn wire_v1() -> u32 {
    WIRE_VERSION_V1
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DnsEventDto {
    pub event_id: Uuid,
    pub observed_at: DateTime<Utc>,
    /// Optional weak device association, validated against this household.
    #[serde(default)]
    pub device_id: Option<Uuid>,
    /// Withheld (null) on every pre-policy path: malformed, non-query,
    /// BADVERS and admission denial. v1 always sends a real question.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub query_type: Option<String>,
    pub protocol: String,
    /// Withheld (null) before policy actually ran. Never a fabricated ALLOW.
    #[serde(default)]
    pub allow: Option<bool>,
    pub reason_code: String,
    #[serde(default)]
    pub policy_revision: Option<u64>,
    #[serde(default)]
    pub applied_rule: Option<String>,
    #[serde(default)]
    pub upstream: Option<String>,
    /// `hit` | `miss` | `stale` | `bypass`.
    pub cache_state: String,
    #[serde(default)]
    pub flags: Option<FlagsDto>,
    #[serde(default)]
    pub filter_blocked: bool,
    #[serde(default)]
    pub filter_source_id: Option<String>,
    #[serde(default)]
    pub filter_source_kind: Option<String>,
    #[serde(default)]
    pub denied_alias_target: Option<String>,
    /// Weak correlation hint between observations. Never a person id or proof
    /// of a human actor; bounded and sanitised like every other text field.
    #[serde(default)]
    pub correlation_id: Option<String>,
    // ─── Additive v2 visibility facts (omitted when unknown) ───────────────
    // The four fields use default + skip_none, so a missing key and an
    // explicit null both deserialise to None. Readers must treat either as
    // unknown; no explicit-null key is promised.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_addr: Option<String>,
    /// Maintained numeric RCODE 0..4095 from the actual response. Extended
    /// codes are preserved, never collapsed into a closed name list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_rcode: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_error: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FlagsDto {
    #[serde(default)]
    pub rd: bool,
    #[serde(default)]
    pub cd: bool,
    #[serde(default)]
    pub ra: bool,
    #[serde(default)]
    pub ad: bool,
}

/// A fully validated event, ready for insertion. All values are server-owned
/// copies of the accepted body; no raw request text is retained.
#[derive(Clone, Debug)]
pub struct ValidEvent {
    pub event_id: Uuid,
    pub observed_at: DateTime<Utc>,
    pub device_id: Option<Uuid>,
    pub name: Option<String>,
    pub query_type: Option<String>,
    pub protocol: String,
    pub allow: Option<bool>,
    pub reason_code: String,
    pub policy_revision: Option<i64>,
    pub applied_rule: Option<String>,
    pub upstream: Option<String>,
    pub cache_state: String,
    pub flags: FlagsDto,
    pub filter_blocked: bool,
    pub filter_source_id: Option<String>,
    pub filter_source_kind: Option<String>,
    pub denied_alias_target: Option<String>,
    pub correlation_id: Option<String>,
    pub client_addr: Option<String>,
    /// Stored as i64 for direct SQL binding; the wire value is u16 in 0..4095.
    pub response_rcode: Option<i64>,
    pub response_outcome: Option<String>,
    pub response_error: Option<String>,
}

/// Validate the whole batch before any database work. `now` comes from the
/// handler's single clock read. `batch_digest` hashes the exact accepted bytes
/// (the body DTO is canonical serde, so equivalent JSON yields the same digest).
pub fn validate_batch(
    body: &EventBatchBody,
    now: DateTime<Utc>,
) -> ApiResult<(Vec<ValidEvent>, String)> {
    let digest = {
        let bytes = serde_json::to_vec(body).map_err(|_| bad("invalid batch encoding"))?;
        hex_lower(Sha256::digest(bytes))
    };
    if body.schema_version != WIRE_VERSION_V1 && body.schema_version != WIRE_VERSION_V2 {
        return Err(bad("unsupported schema_version"));
    }
    let v2 = body.schema_version == WIRE_VERSION_V2;
    if body.events.is_empty() || body.events.len() > MAX_EVENTS_PER_BATCH {
        return Err(bad("event batch is empty or exceeds the count cap"));
    }
    let mut seen = HashSet::with_capacity(body.events.len());
    let mut out = Vec::with_capacity(body.events.len());
    for raw in &body.events {
        if !seen.insert(raw.event_id) {
            return Err(bad("duplicate event_id in batch"));
        }
        if raw.observed_at > now + MAX_FUTURE_SKEW || raw.observed_at < now - MAX_OBSERVATION_AGE {
            return Err(bad("observed_at is outside the accepted window"));
        }
        // ─── Additive v2 visibility facts ──────────────────────────────────
        // A missing key and an explicit null both mean unknown. v1 batches
        // carry none of these; a v1 batch that smuggles them in is rejected.
        let client_addr = match raw.client_addr.as_deref() {
            Some(v) => Some(normalize_client_addr(v)?),
            None => None,
        };
        let response_outcome = match raw.response_outcome.as_deref() {
            Some(v) => {
                let v = v.trim().to_ascii_lowercase();
                if !RESPONSE_OUTCOMES.contains(&v.as_str()) {
                    return Err(bad("response_outcome is not in the allowlist"));
                }
                Some(v)
            }
            None => None,
        };
        let response_error = match raw.response_error.as_deref() {
            Some(v) => {
                let v = v.trim().to_ascii_lowercase();
                if v.is_empty()
                    || v.len() > RESPONSE_ERROR_MAX_LEN
                    || !RESPONSE_ERRORS.contains(&v.as_str())
                {
                    return Err(bad("response_error is not in the allowlist"));
                }
                Some(v)
            }
            None => None,
        };
        let response_rcode = match raw.response_rcode {
            Some(v) if v <= RESPONSE_RCODE_MAX => Some(v as i64),
            Some(_) => return Err(bad("response_rcode is out of range")),
            None => None,
        };

        // The question and the policy decision are withheld together on every
        // pre-policy path (malformed, non-query, BADVERS, admission) or both
        // present after policy actually ran. There is no half-withheld row and
        // no fabricated ALLOW.
        let withheld = raw.name.is_none() && raw.query_type.is_none() && raw.allow.is_none();
        let present = raw.name.is_some() && raw.query_type.is_some() && raw.allow.is_some();
        if !withheld && !present {
            return Err(bad(
                "name, query_type and allow must be all present or all withheld",
            ));
        }
        if withheld && !v2 {
            return Err(bad("a withheld question requires schema_version 2"));
        }
        if !v2
            && (client_addr.is_some()
                || response_rcode.is_some()
                || response_outcome.is_some()
                || response_error.is_some())
        {
            return Err(bad("v1 batches must not carry v2 visibility facts"));
        }
        let reason_code = normalize_text(&raw.reason_code, MAX_REASON_LEN, "invalid reason_code")?;
        // v2 pre-policy reasons are canonical lowercase tokens: a case-variant
        // is rejected here, before any database work. v1 legacy tokens keep
        // their exact accepted spelling.
        if withheld && v2 && !PRE_POLICY_REASONS.contains(&reason_code.as_str()) {
            return Err(bad(
                "pre-policy reason_code must be a canonical allowlist token",
            ));
        }
        // v2 is strictly validated against the agreed matrix. v1 keeps the
        // legacy shape and none of the new facts.
        if v2 {
            let outcome = response_outcome
                .as_deref()
                .ok_or_else(|| bad("response_outcome is required in v2"))?;
            let no_response = NO_RESPONSE_OUTCOMES.contains(&outcome);
            if withheld {
                if !(no_response || outcome == "not_processed" || outcome == "denied") {
                    return Err(bad("invalid response_outcome for a withheld question"));
                }
            } else if !matches!(
                outcome,
                "answered" | "denied" | "error" | "send_failed" | "encode_failed" | "no_response"
            ) {
                return Err(bad("invalid response_outcome for a known policy decision"));
            }
            if no_response {
                if response_rcode.is_some() {
                    return Err(bad(
                        "response_rcode must be null when no response was produced",
                    ));
                }
                if response_error.as_deref() != Some(outcome) {
                    return Err(bad("response_error must match the failure outcome"));
                }
            } else if present && matches!(outcome, "answered" | "denied" | "error") {
                if response_rcode.is_none() {
                    return Err(bad("response_rcode is required for a sent response"));
                }
                if response_error.is_some() {
                    return Err(bad("response_error is only allowed on failure outcomes"));
                }
            }
        }
        let (name, query_type) = if present {
            let qt = raw
                .query_type
                .as_deref()
                .unwrap_or("")
                .trim()
                .to_ascii_uppercase();
            if qt.len() > MAX_QUERY_TYPE_LEN || !QUERY_TYPES.contains(&qt.as_str()) {
                return Err(bad("query_type is not in the DNS allowlist"));
            }
            (
                Some(normalize_domain(raw.name.as_deref().unwrap_or(""))?),
                Some(qt),
            )
        } else {
            (None, None)
        };
        let protocol = raw.protocol.trim().to_ascii_lowercase();
        if protocol.len() > MAX_PROTOCOL_LEN || !PROTOCOLS.contains(&protocol.as_str()) {
            return Err(bad("protocol is not in the DNS allowlist"));
        }
        let cache_state = raw.cache_state.trim().to_ascii_lowercase();
        if !CACHE_STATES.contains(&cache_state.as_str()) {
            return Err(bad("cache_state is not in the allowlist"));
        }
        let revision = match raw.policy_revision {
            Some(v) if v <= i64::MAX as u64 => Some(v as i64),
            Some(_) => return Err(bad("policy_revision is out of range")),
            None => None,
        };
        let applied_rule = match raw.applied_rule.as_deref() {
            Some(v) => Some(normalize_text(
                v,
                MAX_TEXT_LEN,
                "applied_rule is unbounded",
            )?),
            None => None,
        };
        let upstream = match raw.upstream.as_deref() {
            Some(v) => Some(normalize_text(v, MAX_ID_LEN, "upstream is unbounded")?),
            None => None,
        };
        let filter_source_id = match raw.filter_source_id.as_deref() {
            Some(v) => Some(normalize_text(
                v,
                MAX_ID_LEN,
                "filter_source_id is unbounded",
            )?),
            None => None,
        };
        let filter_source_kind = match raw.filter_source_kind.as_deref() {
            Some(v) => {
                let v = v.trim().to_ascii_lowercase();
                if v != "list" && v != "service" {
                    return Err(bad("filter_source_kind must be list or service"));
                }
                Some(v)
            }
            None => None,
        };
        let denied_alias_target = match raw.denied_alias_target.as_deref() {
            Some(v) => Some(normalize_domain(v)?),
            None => None,
        };
        let correlation_id = match raw.correlation_id.as_deref() {
            Some(v) => Some(normalize_text(
                v,
                MAX_ID_LEN,
                "correlation_id is unbounded",
            )?),
            None => None,
        };
        out.push(ValidEvent {
            event_id: raw.event_id,
            observed_at: raw.observed_at,
            device_id: raw.device_id,
            name,
            query_type,
            protocol,
            allow: raw.allow,
            reason_code,
            policy_revision: revision,
            applied_rule,
            upstream,
            cache_state,
            flags: raw.flags.unwrap_or_default(),
            filter_blocked: raw.filter_blocked,
            filter_source_id,
            filter_source_kind,
            denied_alias_target,
            correlation_id,
            client_addr,
            response_rcode,
            response_outcome,
            response_error,
        });
    }
    Ok((out, digest))
}

fn hex_lower(bytes: impl AsRef<[u8]>) -> String {
    let mut s = String::with_capacity(bytes.as_ref().len() * 2);
    for b in bytes.as_ref() {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Stable accepted typed-event bytes BEFORE field normalization, not wire JSON.
pub(super) fn event_digest(event: &DnsEventDto) -> ApiResult<String> {
    let bytes = serde_json::to_vec(event).map_err(|_| bad("invalid event encoding"))?;
    Ok(hex_lower(Sha256::digest(bytes)))
}

// ─── Read query parameters ───────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StatsWindow {
    OneHour,
    Day,
    Week,
    ThirtyDays,
}

impl StatsWindow {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "1h" => Some(Self::OneHour),
            "24h" => Some(Self::Day),
            "7d" => Some(Self::Week),
            "30d" => Some(Self::ThirtyDays),
            _ => None,
        }
    }
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OneHour => "1h",
            Self::Day => "24h",
            Self::Week => "7d",
            Self::ThirtyDays => "30d",
        }
    }
    pub const fn seconds(self) -> i64 {
        match self {
            Self::OneHour => 3600,
            Self::Day => 86_400,
            Self::Week => 7 * 86_400,
            Self::ThirtyDays => 30 * 86_400,
        }
    }
    /// Fixed bucket width so the series is bounded to at most 30 points.
    pub const fn bucket_seconds(self) -> i64 {
        match self {
            Self::OneHour => 300,
            Self::Day => 3600,
            Self::Week => 86_400,
            Self::ThirtyDays => 86_400,
        }
    }
    pub const fn bucket_count(self) -> i64 {
        self.seconds() / self.bucket_seconds()
    }
}

/// Raw query parameters. Unknown fields are rejected by `deny_unknown_fields`;
/// values are parsed and bounded in the service before any SQL runs.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventQueryParams {
    /// Substring search on the DNS query name.
    pub domain: Option<String>,
    /// Alias for `domain`.
    #[serde(default)]
    pub q: Option<String>,
    pub device_id: Option<String>,
    pub reason: Option<String>,
    /// `allow=true|false`, mirrored by `decision=allow|deny`.
    pub allow: Option<String>,
    #[serde(default)]
    pub decision: Option<String>,
    /// Only `dns` is supported; proxy/agent are explicitly unsupported.
    #[serde(default)]
    pub source: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub limit: Option<String>,
    pub offset: Option<String>,
    /// Opaque keyset cursor. Mutually exclusive with `offset`.
    #[serde(default)]
    pub cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatsQueryParams {
    /// One of `1h`, `24h`, `7d`, `30d`. Defaults to `24h`.
    pub window: Option<String>,
    /// Optional device scope; must be assigned inside this household.
    pub device_id: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_validation_rejects_urls_paths_and_secrets() {
        assert_eq!(normalize_domain("Example.COM.").unwrap(), "example.com");
        for bad in [
            ".",
            " . ",
            "https://example.com",
            "example.com/path",
            "a@b.com",
            "a?b",
            "a#b",
            "a..b",
            "secret-token.example",
            &"x".repeat(MAX_NAME_LEN + 1),
        ] {
            assert!(normalize_domain(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn shared_report_fixture_admits_unknown_cache_state() {
        let raw: EventBatchBody = serde_json::from_str(include_str!(
            "../../../tests/network-contracts/dns-events/report.json"
        ))
        .unwrap();
        let now = DateTime::parse_from_rfc3339("2026-11-27T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let (events, digest) = validate_batch(&raw, now).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].cache_state, "unknown");
        assert_eq!(events[0].upstream, None);
        assert_eq!(digest.len(), 64);
        assert!(digest.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }

    #[test]
    fn v2_prepolicy_reason_is_canonical_and_v1_is_preserved() {
        use serde_json::{json, Value};
        let now = DateTime::parse_from_rfc3339("2026-11-27T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let mut value: Value = serde_json::from_str(include_str!(
            "../../../tests/network-contracts/dns-events/report.json"
        ))
        .unwrap();
        value["schema_version"] = json!(2);
        value["events"][0]["name"] = Value::Null;
        value["events"][0]["query_type"] = Value::Null;
        value["events"][0]["allow"] = Value::Null;
        value["events"][0]["response_outcome"] = json!("not_processed");
        value["events"][0]["response_rcode"] = json!(1);
        value["events"][0]["reason_code"] = json!("MALFORMED");
        let bad: EventBatchBody = serde_json::from_value(value.clone()).unwrap();
        assert!(validate_batch(&bad, now).is_err());
        value["events"][0]["reason_code"] = json!("malformed");
        let good: EventBatchBody = serde_json::from_value(value).unwrap();
        let (events, _) = validate_batch(&good, now).unwrap();
        assert_eq!(events[0].name, None);
        assert_eq!(events[0].allow, None);
        assert_eq!(events[0].reason_code, "malformed");
    }

    #[test]
    fn stats_windows_are_bounded() {
        for w in [
            StatsWindow::OneHour,
            StatsWindow::Day,
            StatsWindow::Week,
            StatsWindow::ThirtyDays,
        ] {
            assert!(w.bucket_count() <= 30);
            assert!(w.bucket_count() > 0);
            assert!(StatsWindow::parse(w.as_str()) == Some(w));
        }
        assert_eq!(StatsWindow::parse("30d"), Some(StatsWindow::ThirtyDays));
        assert_eq!(StatsWindow::parse("90d"), None);
    }
}
