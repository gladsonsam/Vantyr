//! Closed wire shapes for worker-reported DNS listeners and admin-saved
//! advertised intent.
//!
//! A reported endpoint is an authenticated observer's statement about a
//! listener it actually bound. The server never probes the address, never
//! resolves a target and never turns a wildcard/loopback bind into a routable
//! claim. Advertised intent is separate admin metadata and is never accepted
//! as a bind, a report or reachability proof. Every caller-supplied object
//! rejects unknown fields; no request may set server-owned coordinates.

use std::collections::BTreeSet;
use std::net::SocketAddr;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::gateway_auth;
use crate::error::{ApiError, ApiResult};

/// One actual listener per transport; the vector is capped at six and sorted
/// by this fixed order before it is hashed into report identity.
pub const MAX_ENDPOINTS: usize = 6;
pub const RECEIPT_TTL_SECS: i64 = 120;
/// A reported observation may be at most this old / this far in the future.
pub const MAX_OBSERVED_AGE: ChronoDuration = ChronoDuration::seconds(60);
pub const MAX_FUTURE_SKEW: ChronoDuration = ChronoDuration::seconds(5);
pub const MAX_HOST_LEN: usize = 253;
pub const MAX_PATH_LEN: usize = 512;
pub const MAX_TARGET_LEN: usize = 253;
pub const MAX_NOTE_LEN: usize = 256;

fn bad(message: &'static str) -> ApiError {
    ApiError::bad_request(message)
}

/// Closed transport set. The declaration order is the canonical report order.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    Udp,
    Tcp,
    Dot,
    Doh,
    Doq,
    H3,
}

impl Transport {
    pub const ALL: [Transport; 6] = [
        Transport::Udp,
        Transport::Tcp,
        Transport::Dot,
        Transport::Doh,
        Transport::Doq,
        Transport::H3,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Transport::Udp => "udp",
            Transport::Tcp => "tcp",
            Transport::Dot => "dot",
            Transport::Doh => "doh",
            Transport::Doq => "doq",
            Transport::H3 => "h3",
        }
    }

    /// Fixed order used for canonical endpoint sorting.
    pub const fn order(self) -> u8 {
        match self {
            Transport::Udp => 0,
            Transport::Tcp => 1,
            Transport::Dot => 2,
            Transport::Doh => 3,
            Transport::Doq => 4,
            Transport::H3 => 5,
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.as_str() == raw)
    }

    #[cfg(test)]
    pub const fn is_encrypted(self) -> bool {
        matches!(
            self,
            Transport::Dot | Transport::Doh | Transport::Doq | Transport::H3
        )
    }
}

/// One real listener as reported by the authenticated worker. All four fields
/// are explicit on the wire: an absent `server_name`/`path` is `null`, never an
/// invented address. Wildcard and loopback binds are reported honestly.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ActualEndpoint {
    pub transport: Transport,
    pub local_addr: SocketAddr,
    pub server_name: Option<String>,
    pub path: Option<String>,
}

/// `POST /worker/network/dns/endpoints/report`. Timestamps and the digest
/// mirror the worker's canonical typed full-policy bytes; no reduced policy is
/// reconstructed by the server.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EndpointReportBody {
    pub audience: String,
    pub command: String,
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub kind: String,
    pub boot_id: Uuid,
    pub observed_at: DateTime<Utc>,
    pub policy_revision: u64,
    pub policy_published_at: DateTime<Utc>,
    pub policy_sha256: String,
    pub endpoints: Vec<ActualEndpoint>,
}

/// Receipt freshness is never longer than 120s and never longer than the
/// authenticated credential expiry; there is no generation/applied badge.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EndpointReportReceipt {
    pub report_id: Uuid,
    pub received_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

/// Admin GET of the latest authenticated report (no reachability claim).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EndpointReportView {
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub report_id: Uuid,
    pub boot_id: Uuid,
    pub observed_at: DateTime<Utc>,
    pub received_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub policy_revision: u64,
    pub policy_published_at: DateTime<Utc>,
    pub policy_sha256: String,
    pub endpoints: Vec<ActualEndpoint>,
}

#[derive(Debug, Serialize)]
pub struct EndpointsView {
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub report: Option<EndpointReportView>,
}

/// Admin-saved advertised intent. It supplies a target only; it is never used
/// as a reachable listener or as a server-side probe destination.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AdvertisedIntent {
    pub transport: Transport,
    pub target: String,
    pub note: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutAdvertisedIntentBody {
    /// 0 creates the first intent; otherwise the exact current version.
    pub expected_version: u64,
    pub intent: AdvertisedIntent,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AdvertisedIntentView {
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub version: u64,
    pub transport: Transport,
    pub target: String,
    pub note: Option<String>,
    pub updated_at: DateTime<Utc>,
}

/// Truthful instantaneous evidence facets, never a universal readiness badge.
/// `controlled_query_live` refers only to `verified_transport` and the scoped
/// witness returned alongside it. Reported policy loading remains a worker
/// observation; actual filtering/application is not independently tested here.
#[derive(Debug, Serialize)]
pub struct ReadinessView {
    pub as_of: DateTime<Utc>,
    pub reported_live: bool,
    pub controlled_query_live: bool,
    pub verified_transport: Option<Transport>,
}

/// Combined admin status. The verification marker is a bounded, recent
/// controlled-query witness, not a filtering/enforcement/installation badge.
#[derive(Debug, Serialize)]
pub struct DnsEndpointStatusView {
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub report: Option<EndpointReportView>,
    pub intent: Option<AdvertisedIntentView>,
    pub verification: Option<super::dns_verification_dto::VerificationStatusView>,
    pub readiness: ReadinessView,
}

// ─── Validation ──────────────────────────────────────────────────────────────

pub fn is_digest(raw: &str) -> bool {
    raw.len() == 64
        && raw
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn digest(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Hostname syntax only. Nothing here resolves or connects; encrypted name
/// values come from the worker's already-validated encrypted listener config.
fn validate_host(raw: &str) -> ApiResult<()> {
    if raw.is_empty()
        || raw.len() > MAX_HOST_LEN
        || raw.starts_with('.')
        || raw.ends_with('.')
        || raw.contains('*')
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(bad("encrypted listener name is empty or malformed"));
    }
    for label in raw.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(bad("encrypted listener name has an invalid label"));
        }
    }
    Ok(())
}

fn validate_path(raw: &str) -> ApiResult<()> {
    if raw.is_empty()
        || raw.len() > MAX_PATH_LEN
        || !raw.starts_with('/')
        || raw
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '?' || c == '#')
    {
        return Err(bad("DoH path is empty or malformed"));
    }
    Ok(())
}

/// Validate one listener shape. UDP/TCP/DoT/DoQ carry neither metadata field:
/// current DoT/DoQ config declares no hostname, so they report `None` honestly.
/// Only DoH carries its validated config hostname and path.
pub fn validate_endpoint(endpoint: &ActualEndpoint) -> ApiResult<()> {
    if endpoint.local_addr.port() == 0 {
        return Err(bad("actual listener port must be assigned"));
    }
    match endpoint.transport {
        Transport::Udp | Transport::Tcp => {
            if endpoint.server_name.is_some() || endpoint.path.is_some() {
                return Err(bad(
                    "plain listeners must not carry a server name or a DoH path",
                ));
            }
        }
        Transport::Dot | Transport::Doq => {
            // Current DoT/DoQ listener config has no declared hostname.
            // Report None honestly; do not extract/invent a certificate name.
            if endpoint.server_name.is_some() {
                return Err(bad("DoT/DoQ reports carry no configured server name"));
            }
            if endpoint.path.is_some() {
                return Err(bad("only an HTTPS listener may carry a path"));
            }
        }
        Transport::Doh | Transport::H3 => {
            let Some(path) = endpoint.path.as_deref() else {
                return Err(bad("an HTTPS listener requires a path"));
            };
            validate_path(path)?;
            // The worker only binds DoH from a validated config with a single
            // hostname. Mirror that requirement exactly: a nameless DoH report
            // is not a coherent observation and must be refused.
            let Some(name) = endpoint.server_name.as_deref() else {
                return Err(bad("a DoH listener requires a configured server name"));
            };
            validate_host(name)?;
        }
    }
    Ok(())
}

/// Reject duplicate transports, enforce the cap and return the canonical
/// fixed-order vector. The caller's ordering never changes report identity.
pub fn canonicalize_endpoints(endpoints: &mut [ActualEndpoint]) -> ApiResult<()> {
    if endpoints.len() > MAX_ENDPOINTS {
        return Err(bad("too many reported endpoints"));
    }
    let mut seen = BTreeSet::new();
    for endpoint in endpoints.iter() {
        validate_endpoint(endpoint)?;
        if !seen.insert(endpoint.transport) {
            return Err(bad("duplicate reported transport"));
        }
    }
    endpoints.sort_by_key(|endpoint| endpoint.transport.order());
    Ok(())
}

/// Validate a report envelope before any database work.
pub fn validate_report_body(body: &EndpointReportBody, now: DateTime<Utc>) -> ApiResult<()> {
    if body.audience != gateway_auth::AUDIENCE
        || body.command != gateway_auth::COMMAND_REPORT_DNS_STATUS
        || body.kind != "dns"
    {
        return Err(bad("invalid worker endpoint report envelope"));
    }
    if body.household_id.is_nil()
        || body.gateway_id.is_nil()
        || body.boot_id.is_nil()
        || body.policy_revision == 0
        || body.policy_revision > i64::MAX as u64
    {
        return Err(bad("endpoint report coordinate is out of range"));
    }
    if !is_digest(&body.policy_sha256) {
        return Err(bad("policy_sha256 must be 64 lowercase hex chars"));
    }
    if body.observed_at < now - MAX_OBSERVED_AGE || body.observed_at > now + MAX_FUTURE_SKEW {
        return Err(bad("observed_at is outside the report window"));
    }
    if body.policy_published_at < DateTime::<Utc>::UNIX_EPOCH
        || body.policy_published_at > now + MAX_FUTURE_SKEW
    {
        return Err(bad("policy_published_at is outside the supported window"));
    }
    if body.endpoints.is_empty() || body.endpoints.len() > MAX_ENDPOINTS {
        return Err(bad("too many reported endpoints"));
    }
    let mut seen = BTreeSet::new();
    for endpoint in &body.endpoints {
        validate_endpoint(endpoint)?;
        if !seen.insert(endpoint.transport) {
            return Err(bad("duplicate reported transport"));
        }
    }
    Ok(())
}

/// Canonical identity: exact boot, policy revision/publish time/digest and the
/// fixed-order endpoint set. A match retains the report id; a change or an
/// expiry mints a fresh id and invalidates prior challenges.
pub fn report_identity_sha256(body: &EndpointReportBody) -> ApiResult<String> {
    let mut endpoints = body.endpoints.clone();
    canonicalize_endpoints(&mut endpoints)?;

    #[derive(Serialize)]
    struct Identity<'a> {
        boot_id: Uuid,
        household_id: Uuid,
        gateway_id: Uuid,
        policy_revision: i64,
        policy_published_at: i64,
        policy_sha256: &'a str,
        endpoints: &'a [ActualEndpoint],
    }

    let identity = Identity {
        boot_id: body.boot_id,
        household_id: body.household_id,
        gateway_id: body.gateway_id,
        policy_revision: body.policy_revision as i64,
        policy_published_at: body.policy_published_at.timestamp_micros(),
        policy_sha256: &body.policy_sha256,
        endpoints: &endpoints,
    };
    let bytes = serde_json::to_vec(&identity).map_err(|e| ApiError::Internal(e.into()))?;
    Ok(digest(&bytes))
}

/// Intent is bounded printable metadata. It is never resolved, probed or
/// promoted to a listener claim.
pub fn validate_intent(intent: &AdvertisedIntent) -> ApiResult<()> {
    if intent.target.is_empty()
        || intent.target.len() > MAX_TARGET_LEN
        || intent.target != intent.target.trim()
        || intent.target.chars().any(|c| c.is_control())
    {
        return Err(bad("advertised target is empty, unbounded or malformed"));
    }
    if let Some(note) = &intent.note {
        if note.is_empty() || note.len() > MAX_NOTE_LEN || note.chars().any(|c| c.is_control()) {
            return Err(bad("advertised note is empty, unbounded or malformed"));
        }
    }
    Ok(())
}
