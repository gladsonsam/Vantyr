//! Strict, privacy-minimal shapes for durable proxy request event ingestion and reads.
//!
//! Every struct rejects unknown fields. A worker may report only a bounded
//! observation: an origin, a path, an HTTP method and an allow/deny decision.
//! It cannot carry a query string, fragment, body, header or secret, and the
//! person id it carries is a REPORTED assertion, never server-verified identity.
//! Server-owned fields (household, gateway, batch, receipt time) come from the
//! authenticated credential and the server clock.
//!
//! Privacy limit, stated exactly: the screens below reject a bounded set of
//! malformed, ambiguous and obviously credential-bearing path shapes plus a
//! bounded set of decision codes. They cannot prove that an arbitrary path is
//! secret-free. No query, fragment, body or header is ever accepted, and no
//! DNS/IP lookup is performed while validating an origin.

use std::collections::HashSet;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};

/// Body cap applied as an axum layer before deserialization.
pub const MAX_REQUEST_BYTES: usize = 64 * 1024;
/// Maximum events in one accepted batch and the matching database CHECK.
pub const MAX_EVENTS_PER_BATCH: usize = 16;
/// Read bound.
pub const MAX_PAGE_LIMIT: u32 = 200;
pub const MAX_ORIGIN_LEN: usize = 300;
pub const MAX_HOST_LEN: usize = 253;
pub const MAX_PATH_LEN: usize = 2048;
pub const MAX_REASON_LEN: usize = 64;
/// Worker-reported occurrence time window.
pub const MAX_FUTURE_SKEW: ChronoDuration = ChronoDuration::seconds(60);

/// Static reason identifiers actually emitted for HTTP request decisions by
/// `vantyr_network_policy::evaluate` (the policy engine on the proxy's decision path).
///
/// Person rule codes describe the worker's decision; they do not upgrade
/// `worker_session` assertions into independently validated server identity.
const REASON_CODES: &[&str] = &[
    "household_mismatch",
    "stale_policy_fail_closed",
    "safety_baseline_deny",
    "exception_allow",
    "exception_deny",
    "verified_person_allow",
    "verified_person_deny",
    "device_profile_allow",
    "device_profile_deny",
    "household_default_allow",
    "household_default_deny",
    "filter_list",
    "blocked_service",
    "invalid_host",
];

const IDENTITIES: &[&str] = &["worker_device", "worker_session"];
const VISIBILITIES: &[&str] = &["plain_http", "inspected_https", "connect"];
const METHODS: &[&str] = &["GET", "HEAD", "POST", "PUT", "DELETE", "PATCH", "OPTIONS"];
/// Best-effort screen for obvious credential-bearing path segments. This is
/// not a proof that an arbitrary path is secret-free; see the module docs.
const SECRET_MARKERS: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "token",
    "api_key",
    "apikey",
    "authorization",
    "bearer",
    "cookie",
    "credential",
    "private_key",
    "session_id",
];

fn bad(message: &'static str) -> ApiError {
    ApiError::bad_request(message)
}

fn max_observation_age() -> ChronoDuration {
    let secs = i64::try_from(vantyr_network_policy::store::MAX_NETWORK_EVENT_RETENTION_SECS)
        .unwrap_or(i64::MAX);
    ChronoDuration::seconds(secs)
}

fn required_id(value: Uuid, field: &'static str) -> ApiResult<Uuid> {
    if value.is_nil() {
        return Err(bad(field));
    }
    Ok(value)
}

fn optional_id(value: Option<Uuid>, field: &'static str) -> ApiResult<Option<Uuid>> {
    match value {
        Some(v) => Ok(Some(required_id(v, field)?)),
        None => Ok(None),
    }
}

// ─── Origin and path gates ──────────────────────────────────────────────────

/// Validate a worker-reported origin and return its canonical ASCII form.
/// Only scheme, host and port are admitted; there is no userinfo, query,
/// fragment or non-root path. `Url::parse` is pure string parsing: it never
/// resolves a name or opens a connection. An explicit nonzero port is
/// accepted and canonicalised (default ports are dropped).
pub fn normalize_origin(value: &str) -> ApiResult<String> {
    if value.is_empty()
        || value.len() > MAX_ORIGIN_LEN
        || value.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(bad("invalid origin"));
    }
    if value.contains('@') || value.contains('?') || value.contains('#') {
        return Err(bad("origin must not carry userinfo, query or fragment"));
    }
    let url = Url::parse(value).map_err(|_| bad("invalid origin"))?;
    if url.cannot_be_a_base() {
        return Err(bad("invalid origin"));
    }
    let scheme = url.scheme();
    if scheme != "http" && scheme != "https" {
        return Err(bad("origin scheme must be http or https"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(bad("origin must not carry userinfo"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(bad("origin must not carry query or fragment"));
    }
    if !matches!(url.path(), "" | "/") {
        return Err(bad("origin must not carry a path"));
    }
    if url.port() == Some(0) {
        return Err(bad("origin port must be nonzero"));
    }
    let Some(host) = url.host_str() else {
        return Err(bad("origin must have a host"));
    };
    if host.is_empty() || host.len() > MAX_HOST_LEN || host.ends_with('.') {
        return Err(bad("invalid origin host"));
    }
    if !host.bytes().any(|b| b.is_ascii_alphanumeric())
        || !host.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'[' | b']' | b':')
        })
    {
        return Err(bad("invalid origin host"));
    }
    Ok(url.origin().ascii_serialization())
}

/// An opaque CONNECT authority is not a visited HTTPS URL or an observed path.
pub fn normalize_connect_origin(value: &str) -> ApiResult<String> {
    if value.len() > MAX_ORIGIN_LEN {
        return Err(bad("CONNECT authority exceeds the bound"));
    }
    let suffix = value
        .strip_prefix("connect://")
        .ok_or_else(|| bad("invalid CONNECT scheme"))?;
    let url = Url::parse(value).map_err(|_| bad("invalid CONNECT authority"))?;
    let port = url
        .port()
        .filter(|port| *port != 0)
        .ok_or_else(|| bad("CONNECT requires a port"))?;
    let canonical = normalize_origin(&format!("https://{suffix}"))?;
    let canonical = Url::parse(&canonical).map_err(|_| bad("invalid CONNECT authority"))?;
    Ok(format!(
        "connect://{}:{port}",
        canonical
            .host_str()
            .ok_or_else(|| bad("invalid CONNECT host"))?
    ))
}

/// Validate a worker-reported request path and return the exact accepted
/// string. No canonicalisation of accepted input is applied here.
pub fn normalize_path(value: &str) -> ApiResult<String> {
    if value.is_empty()
        || value.len() > MAX_PATH_LEN
        || !value.starts_with('/')
        || value.starts_with("//")
    {
        return Err(bad("invalid request path"));
    }
    if value
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '\\' || c == '?' || c == '#')
    {
        return Err(bad("request path contains a forbidden character"));
    }

    // This is bounded escape-shape validation, not a URI parser or decoder.
    // The maintained decoder below owns decoding. Reject ambiguous delimiters
    // before either implementation can normalize them differently.
    let bytes = value.as_bytes();
    if !bytes.is_ascii()
        || bytes.iter().enumerate().any(|(i, byte)| {
            *byte == b'%'
                && (i + 2 >= bytes.len()
                    || !bytes[i + 1].is_ascii_hexdigit()
                    || !bytes[i + 2].is_ascii_hexdigit())
        })
    {
        return Err(bad("malformed escape in request path"));
    }
    let upper = value.to_ascii_uppercase();
    if ["%2F", "%5C", "%3F", "%23", "%25", "%2E", "%40"]
        .iter()
        .any(|v| upper.contains(v))
    {
        return Err(bad("ambiguous escape in request path"));
    }
    let decoded = urlencoding::decode(value).map_err(|_| bad("invalid request path"))?;
    if decoded.chars().any(|v| v.is_control() || v.is_whitespace()) {
        return Err(bad("encoded control in request path"));
    }

    let lowered = decoded.to_ascii_lowercase();
    if lowered.split('/').any(|segment| {
        segment.contains('@') || SECRET_MARKERS.iter().any(|marker| segment.contains(marker))
    }) {
        return Err(bad("request path segment looks credential-bearing"));
    }

    // Use the maintained parser for canonical dot-segment and unreserved
    // escape normalisation: a non-canonical path is refused, not rewritten.
    let probe = Url::parse(&format!("http://vantyr.invalid{value}"))
        .map_err(|_| bad("invalid request path"))?;
    if probe.path() != value || probe.query().is_some() || probe.fragment().is_some() {
        return Err(bad("request path is not canonical"));
    }
    Ok(value.to_string())
}

// ─── Worker batch ───────────────────────────────────────────────────────────

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EventBatchBody {
    pub audience: String,
    pub command: String,
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub kind: String,
    /// Worker-generated identifier, scoped and deduplicated by the server.
    pub batch_id: Uuid,
    pub worker_instance_id: Uuid,
    pub dropped_events: u64,
    pub events: Vec<ProxyEventDto>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProxyEventDto {
    pub event_id: Uuid,
    pub observed_at: DateTime<Utc>,
    pub device_id: Uuid,
    /// Worker assertion only. This field is intentionally not named
    /// `person_id` or `verified_person_id`: the server cannot prove identity.
    #[serde(default)]
    pub reported_person_id: Option<Uuid>,
    /// `worker_device` or `worker_session`; never server proof.
    pub identity_assurance: String,
    #[serde(default)]
    /// Worker-local correlation only, never a server session/enrollment id.
    /// It is not dereferenced or used as an authorization/identity proof.
    pub context_id: Option<Uuid>,
    /// `plain_http` or `inspected_https`, matched against the origin scheme.
    pub visibility: String,
    pub method: String,
    pub origin: String,
    pub path: String,
    pub allowed: bool,
    pub reason_code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter_source: Option<FilterSource>,
    #[serde(default)]
    pub response_status: Option<u16>,
    pub policy_revision: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FilterSource {
    pub source_id: String,
    pub source_kind: String,
    pub revision: u64,
}

/// A fully validated event, ready for insertion. Every value is a server-owned
/// copy of an accepted worker assertion; `reported_person_id` remains reported,
/// never verified.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ValidEvent {
    pub event_id: Uuid,
    pub observed_at: DateTime<Utc>,
    pub device_id: Uuid,
    pub reported_person_id: Option<Uuid>,
    pub identity_assurance: String,
    pub context_id: Option<Uuid>,
    pub visibility: String,
    pub method: String,
    pub origin: String,
    pub path: String,
    pub allowed: bool,
    pub reason_code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter_source: Option<FilterSource>,
    pub response_status: Option<u16>,
    pub policy_revision: i64,
}

pub(super) fn validate_event(raw: &ProxyEventDto, now: DateTime<Utc>) -> ApiResult<ValidEvent> {
    let event_id = required_id(raw.event_id, "event_id must not be nil")?;
    let device_id = required_id(raw.device_id, "device_id must not be nil")?;
    let reported_person_id =
        optional_id(raw.reported_person_id, "reported_person_id must not be nil")?;
    let context_id = optional_id(raw.context_id, "context_id must not be nil")?;

    match raw.identity_assurance.as_str() {
        "worker_device" if reported_person_id.is_none() && context_id.is_none() => {}
        "worker_session" if reported_person_id.is_some() && context_id.is_some() => {}
        "worker_device" => {
            return Err(bad(
                "worker_device must not carry a reported person or context",
            ));
        }
        "worker_session" => {
            return Err(bad("worker_session requires a reported person and context"));
        }
        _ => {
            return Err(bad(
                "identity_assurance must be worker_device or worker_session",
            ));
        }
    }
    if !IDENTITIES.contains(&raw.identity_assurance.as_str()) {
        return Err(bad("identity_assurance is not in the allowlist"));
    }

    if !VISIBILITIES.contains(&raw.visibility.as_str()) {
        return Err(bad("visibility must be plain_http or inspected_https"));
    }
    let connect = raw.visibility == "connect";
    let origin = if connect {
        normalize_connect_origin(&raw.origin)?
    } else {
        normalize_origin(&raw.origin)?
    };
    let scheme_matches = (raw.visibility == "plain_http" && origin.starts_with("http://"))
        || (raw.visibility == "inspected_https" && origin.starts_with("https://"))
        || (connect && raw.method == "CONNECT" && raw.path.is_empty());
    if !scheme_matches {
        return Err(bad("visibility does not match the origin scheme"));
    }

    if !connect && !METHODS.contains(&raw.method.as_str()) {
        return Err(bad("method is not in the HTTP allowlist"));
    }
    if raw.reason_code.is_empty()
        || raw.reason_code.len() > MAX_REASON_LEN
        || !REASON_CODES.contains(&raw.reason_code.as_str())
    {
        return Err(bad("unsupported decision identifier"));
    }
    let expected_kind = match raw.reason_code.as_str() {
        "filter_list" => Some("list"),
        "blocked_service" => Some("service"),
        _ => None,
    };
    match (&raw.filter_source, expected_kind) {
        (Some(source), Some(kind))
            if !raw.allowed
                && source.source_kind == kind
                && !source.source_id.is_empty()
                && source.source_id.len() <= 512
                && !source
                    .source_id
                    .chars()
                    .any(|c| c.is_control() || c.is_whitespace())
                && source.revision <= i64::MAX as u64 => {}
        (None, None) => {}
        _ => return Err(bad("filter provenance does not match the decision")),
    }
    if raw.reason_code == "invalid_host" && raw.allowed {
        return Err(bad("invalid host cannot be allowed"));
    }

    if raw.observed_at > now + MAX_FUTURE_SKEW || raw.observed_at < now - max_observation_age() {
        return Err(bad("observed_at is outside the accepted window"));
    }
    if raw.policy_revision > i64::MAX as u64 {
        return Err(bad("policy_revision is out of range"));
    }
    match raw.response_status {
        Some(0..=99) | Some(600..) => return Err(bad("response_status is out of range")),
        _ => {}
    }

    Ok(ValidEvent {
        event_id,
        observed_at: raw.observed_at,
        device_id,
        reported_person_id,
        identity_assurance: raw.identity_assurance.clone(),
        context_id,
        visibility: raw.visibility.clone(),
        method: raw.method.clone(),
        origin,
        path: if connect {
            String::new()
        } else {
            normalize_path(&raw.path)?
        },
        allowed: raw.allowed,
        reason_code: raw.reason_code.clone(),
        filter_source: raw.filter_source.clone(),
        response_status: raw.response_status,
        policy_revision: raw.policy_revision as i64,
    })
}

/// Validate the whole batch before any database work. `now` comes from the
/// handler's single clock read. The batch digest hashes the exact serialized
/// DTO bytes before any validation-time canonicalisation, so two payloads that
/// differ in an accepted field never collapse to the same digest.
pub fn validate_batch(
    body: &EventBatchBody,
    now: DateTime<Utc>,
) -> ApiResult<(Vec<ValidEvent>, String)> {
    let bytes = serde_json::to_vec(body).map_err(|_| bad("invalid batch encoding"))?;
    let digest = crate::auth::secrets::sha256_hex_bytes(&bytes);

    if body.events.is_empty() || body.events.len() > MAX_EVENTS_PER_BATCH {
        return Err(bad("event batch is empty or exceeds the count cap"));
    }
    required_id(body.household_id, "household_id must not be nil")?;
    required_id(body.gateway_id, "gateway_id must not be nil")?;
    required_id(body.batch_id, "batch_id must not be nil")?;
    required_id(
        body.worker_instance_id,
        "worker_instance_id must not be nil",
    )?;
    if body.dropped_events > i64::MAX as u64 {
        return Err(bad("dropped_events is out of range"));
    }
    // `audience`, `command` and `kind` are checked by the authenticated
    // handler; this DTO layer does not invent an allowlist for them.

    let mut seen = HashSet::with_capacity(body.events.len());
    let mut out = Vec::with_capacity(body.events.len());
    for raw in &body.events {
        if !seen.insert(raw.event_id) {
            return Err(bad("duplicate event_id in batch"));
        }
        out.push(validate_event(raw, now)?);
    }
    Ok((out, digest))
}

/// SHA-256 of the accepted raw typed event before origin normalization.
/// Distinct accepted payloads must conflict even if they share an origin.
pub fn event_digest(event: &ProxyEventDto) -> ApiResult<String> {
    let bytes = serde_json::to_vec(event).map_err(|_| bad("invalid event encoding"))?;
    Ok(crate::auth::secrets::sha256_hex_bytes(&bytes))
}

// ─── Read query parameters ──────────────────────────────────────────────────

/// Raw query parameters. Unknown keys are rejected; values are parsed and
/// bounded by the service before any SQL runs.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventQueryParams {
    pub device_id: Option<String>,
    pub person_id: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub limit: Option<String>,
    pub cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatsQueryParams {
    pub device_id: Option<String>,
    pub person_id: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-27T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    fn id(n: u8) -> Uuid {
        Uuid::from_bytes([n; 16])
    }

    fn event() -> ProxyEventDto {
        ProxyEventDto {
            event_id: id(5),
            observed_at: now(),
            device_id: id(6),
            reported_person_id: None,
            identity_assurance: "worker_device".into(),
            context_id: None,
            visibility: "plain_http".into(),
            method: "GET".into(),
            origin: "http://example.com".into(),
            path: "/products".into(),
            allowed: true,
            reason_code: "device_profile_allow".into(),
            filter_source: None,
            response_status: Some(200),
            policy_revision: 7,
        }
    }

    fn batch() -> EventBatchBody {
        EventBatchBody {
            audience: "vantyr-gateway-worker".into(),
            command: "report_proxy_events".into(),
            household_id: id(1),
            gateway_id: id(2),
            kind: "proxy".into(),
            batch_id: id(3),
            worker_instance_id: id(4),
            dropped_events: 0,
            events: vec![event()],
        }
    }

    #[test]
    fn valid_batch_yields_typed_events_and_hex_digests() {
        let (events, digest) = validate_batch(&batch(), now()).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_id, id(5));
        assert_eq!(events[0].origin, "http://example.com");
        assert_eq!(events[0].path, "/products");
        assert_eq!(events[0].policy_revision, 7_i64);
        assert_eq!(events[0].reported_person_id, None);
        assert_eq!(digest.len(), 64);
        assert!(digest.bytes().all(|b| b.is_ascii_hexdigit()));
        let event_hash = event_digest(&batch().events[0]).unwrap();
        assert_eq!(event_hash.len(), 64);
        assert_eq!(event_hash, event_digest(&batch().events[0]).unwrap());
    }

    #[test]
    fn identity_assurance_gates_optional_ids() {
        let mut raw = event();
        raw.identity_assurance = "worker_device".into();
        raw.reported_person_id = Some(id(7));
        assert!(validate_batch(
            &EventBatchBody {
                events: vec![raw],
                ..batch()
            },
            now()
        )
        .is_err());

        let mut raw = event();
        raw.identity_assurance = "worker_session".into();
        assert!(validate_batch(
            &EventBatchBody {
                events: vec![raw],
                ..batch()
            },
            now()
        )
        .is_err());

        let mut raw = event();
        raw.identity_assurance = "worker_session".into();
        raw.reported_person_id = Some(id(7));
        raw.context_id = Some(id(8));
        let (events, _) = validate_batch(
            &EventBatchBody {
                events: vec![raw],
                ..batch()
            },
            now(),
        )
        .unwrap();
        assert_eq!(events[0].identity_assurance, "worker_session");
        assert_eq!(events[0].reported_person_id, Some(id(7)));
        assert_eq!(events[0].context_id, Some(id(8)));

        let mut raw = event();
        raw.identity_assurance = "verified_session".into();
        assert!(validate_batch(
            &EventBatchBody {
                events: vec![raw],
                ..batch()
            },
            now()
        )
        .is_err());
    }

    #[test]
    fn visibility_must_match_origin_scheme() {
        let mut raw = event();
        raw.visibility = "inspected_https".into();
        assert!(validate_batch(
            &EventBatchBody {
                events: vec![raw],
                ..batch()
            },
            now()
        )
        .is_err());

        let mut raw = event();
        raw.visibility = "opaque_tunnel".into();
        assert!(validate_batch(
            &EventBatchBody {
                events: vec![raw],
                ..batch()
            },
            now()
        )
        .is_err());

        let mut raw = event();
        raw.visibility = "inspected_https".into();
        raw.origin = "https://example.com/".into();
        let (events, _) = validate_batch(
            &EventBatchBody {
                events: vec![raw],
                ..batch()
            },
            now(),
        )
        .unwrap();
        assert_eq!(events[0].origin, "https://example.com");
    }

    #[test]
    fn origin_admits_only_scheme_host_and_nonzero_port() {
        assert_eq!(
            normalize_origin("http://Example.com").unwrap(),
            "http://example.com"
        );
        assert_eq!(
            normalize_origin("http://example.com:80/").unwrap(),
            "http://example.com"
        );
        assert_eq!(
            normalize_origin("https://example.com:8443").unwrap(),
            "https://example.com:8443"
        );
        for bad_origin in [
            "",
            "example.com",
            "ftp://example.com",
            "http://user@example.com",
            "http://example.com?x=1",
            "http://example.com#f",
            "http://example.com/page",
            "http://example.com:0",
            "http://exa mple.com",
            "http://example.com.",
            "http://",
            &"http://example.com/".repeat(20),
        ] {
            assert!(normalize_origin(bad_origin).is_err(), "{bad_origin}");
        }
    }

    #[test]
    fn path_gate_rejects_delimiters_escapes_and_dot_segments() {
        assert_eq!(normalize_path("/a/b-c_d.1").unwrap(), "/a/b-c_d.1");
        for bad_path in [
            "",
            "relative/path",
            "//example.com/path",
            "/a?b=1",
            "/a#frag",
            "/a\\b",
            "/a b",
            "/a\tb",
            "/a\u{0000}b",
            "/a/../b",
            "/a/./b",
            "/a%2Fb",
            "/a%3Fb",
            "/a%23b",
            "/a%2Eb",
            "/a%00b",
            "/a%zzb",
            "/a%2",
            "/%70assword",
            "/reset/token",
            "/u@host",
        ] {
            assert!(normalize_path(bad_path).is_err(), "{bad_path}");
        }
    }

    #[test]
    fn method_and_reason_codes_use_real_static_identifiers() {
        for method in ["GET", "HEAD", "POST", "PUT", "DELETE", "PATCH", "OPTIONS"] {
            let mut raw = event();
            raw.method = method.into();
            let (events, _) = validate_batch(
                &EventBatchBody {
                    events: vec![raw],
                    ..batch()
                },
                now(),
            )
            .unwrap();
            assert_eq!(events[0].method, method);
        }
        for method in ["get", "CONNECT", "TRACE", "PROPFIND", ""] {
            let mut raw = event();
            raw.method = method.into();
            assert!(validate_batch(
                &EventBatchBody {
                    events: vec![raw],
                    ..batch()
                },
                now()
            )
            .is_err());
        }

        for reason in [
            "household_mismatch",
            "stale_policy_fail_closed",
            "safety_baseline_deny",
            "exception_allow",
            "exception_deny",
            "verified_person_allow",
            "verified_person_deny",
            "device_profile_allow",
            "device_profile_deny",
            "household_default_allow",
            "household_default_deny",
        ] {
            let mut raw = event();
            raw.reason_code = reason.into();
            assert!(validate_batch(
                &EventBatchBody {
                    events: vec![raw],
                    ..batch()
                },
                now()
            )
            .is_ok());
        }
        let too_long = "x".repeat(MAX_REASON_LEN + 1);
        let mut invented = vec![
            "baseline",
            "person_rule",
            "schedule_inactive",
            "inspection_required_by_url_policy",
            "device_profile_bypass",
        ];
        invented.push(&too_long);
        for code in invented {
            let mut raw = event();
            raw.reason_code = code.into();
            assert!(
                validate_batch(
                    &EventBatchBody {
                        events: vec![raw],
                        ..batch()
                    },
                    now()
                )
                .is_err(),
                "{code}"
            );
        }
    }

    #[test]
    fn timestamp_window_uses_shared_retention_constant() {
        let mut raw = event();
        raw.observed_at = now() + ChronoDuration::seconds(61);
        assert!(validate_batch(
            &EventBatchBody {
                events: vec![raw],
                ..batch()
            },
            now()
        )
        .is_err());

        let mut raw = event();
        raw.observed_at = now() + ChronoDuration::seconds(60);
        assert!(validate_batch(
            &EventBatchBody {
                events: vec![raw],
                ..batch()
            },
            now()
        )
        .is_ok());

        let mut raw = event();
        raw.observed_at = now() - max_observation_age() - ChronoDuration::seconds(1);
        assert!(validate_batch(
            &EventBatchBody {
                events: vec![raw],
                ..batch()
            },
            now()
        )
        .is_err());

        let mut raw = event();
        raw.observed_at = now() - max_observation_age();
        assert!(validate_batch(
            &EventBatchBody {
                events: vec![raw],
                ..batch()
            },
            now()
        )
        .is_ok());
    }

    #[test]
    fn batch_caps_ids_duplicates_and_counters() {
        let mut body = batch();
        body.events = vec![event(), event()];
        assert!(validate_batch(&body, now()).is_err());

        let mut body = batch();
        body.events = (1..=MAX_EVENTS_PER_BATCH + 1)
            .map(|n| {
                let mut raw = event();
                raw.event_id = id(n as u8 + 10);
                raw
            })
            .collect();
        assert!(validate_batch(&body, now()).is_err());

        let mut body = batch();
        body.events.clear();
        assert!(validate_batch(&body, now()).is_err());

        let mut body = batch();
        body.household_id = Uuid::nil();
        assert!(validate_batch(&body, now()).is_err());

        let mut body = batch();
        body.worker_instance_id = Uuid::nil();
        assert!(validate_batch(&body, now()).is_err());

        let mut body = batch();
        body.dropped_events = i64::MAX as u64 + 1;
        assert!(validate_batch(&body, now()).is_err());

        let mut raw = event();
        raw.policy_revision = i64::MAX as u64 + 1;
        assert!(validate_batch(
            &EventBatchBody {
                events: vec![raw],
                ..batch()
            },
            now()
        )
        .is_err());

        let mut raw = event();
        raw.device_id = Uuid::nil();
        assert!(validate_batch(
            &EventBatchBody {
                events: vec![raw],
                ..batch()
            },
            now()
        )
        .is_err());

        let mut raw = event();
        raw.response_status = Some(0);
        assert!(validate_batch(
            &EventBatchBody {
                events: vec![raw],
                ..batch()
            },
            now()
        )
        .is_err());
    }

    #[test]
    fn batch_digest_tracks_accepted_field_bytes() {
        let first = validate_batch(&batch(), now()).unwrap().1;
        let mut changed = batch();
        changed.audience = "dashboard".into();
        let second = validate_batch(&changed, now()).unwrap().1;
        assert_ne!(first, second);

        let mut event_changed = batch();
        event_changed.events[0].allowed = false;
        let third = validate_batch(&event_changed, now()).unwrap().1;
        assert_ne!(first, third);
        assert_eq!(third, validate_batch(&event_changed, now()).unwrap().1);
    }

    #[test]
    fn query_params_reject_unknown_keys() {
        assert!(serde_json::from_str::<EventQueryParams>(
            r#"{"device_id":"6","person_id":"7","from":"a","to":"b","limit":"50","cursor":"c"}"#
        )
        .is_ok());
        assert!(serde_json::from_str::<EventQueryParams>(r#"{"offset":"10"}"#).is_err());
        assert!(serde_json::from_str::<StatsQueryParams>(
            r#"{"device_id":"6","person_id":"7","from":"a","to":"b"}"#
        )
        .is_ok());
        assert!(serde_json::from_str::<StatsQueryParams>(r#"{"window":"24h"}"#).is_err());
    }
}

#[cfg(test)]
mod regression_tests {
    use super::*;
    #[test]
    fn event_hash_does_not_merge_default_port_payloads() {
        let original: ProxyEventDto = serde_json::from_value(serde_json::json!({
            "event_id":Uuid::new_v4(),"observed_at":Utc::now(),"device_id":Uuid::new_v4(),
            "identity_assurance":"worker_device","visibility":"plain_http","method":"GET",
            "origin":"http://example.com","path":"/feed","allowed":true,
            "reason_code":"device_profile_allow","policy_revision":1,"response_status":200
        }))
        .unwrap();
        let mut changed = original.clone();
        changed.origin = "http://example.com:80".into();
        assert_eq!(
            normalize_origin(&original.origin).unwrap(),
            normalize_origin(&changed.origin).unwrap()
        );
        assert_ne!(
            event_digest(&original).unwrap(),
            event_digest(&changed).unwrap()
        );
        let mut event = original;
        for code in [0, 1, 99, 100, 599, 600] {
            event.response_status = Some(code);
            assert_eq!(
                validate_event(&event, Utc::now()).is_ok(),
                (100..600).contains(&code)
            );
        }
    }
}
