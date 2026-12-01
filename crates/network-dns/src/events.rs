//! Opt-in, privacy-minimal DNS event reporting from the worker to the controller.
//!
//! Default OFF. A worker emits nothing unless the operator supplies an
//! owner-private options file and a scoped bearer credential for the explicit
//! `report_dns_events` command. Reporting is a side channel: it never delays,
//! rewrites or blocks a DNS answer, and a controller outage leaves the resolver
//! completely unaffected.
//!
//! Transport is verified HTTPS (no proxy, no redirects, optional explicit local
//! CA, chain + hostname verification always on). Every batch, body, response,
//! retry and queue is bounded. The queue is volatile by design: no per-query
//! churn is written into the one durable policy bundle, and a restart declares
//! loss rather than claiming a guarantee that was never built.

use std::collections::VecDeque;
use std::fmt;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::service_credential::ServiceCredential;
use chrono::{DateTime, Utc};
use hickory_server::net::xfer::Protocol;
use reqwest::header::AUTHORIZATION;
use reqwest::redirect::Policy as RedirectPolicy;
use reqwest::{Certificate, Client, StatusCode};
use secrecy::ExposeSecret;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

use crate::controller::{read_private_file, CONTROLLER_AUDIENCE};

/// Explicit opt-in command. It never upgrades an existing credential.
pub const EVENT_COMMAND: &str = "report_dns_events";
pub const EVENT_KIND: &str = "dns";
pub const EVENT_PATH: &str = "/worker/network/dns/events";
/// Reporter-observation path on the SAME verified events-only route. It is not
/// a gateway heartbeat and never claims online, enforcement or coverage.
pub const EVENT_STATUS_PATH: &str = "/worker/network/dns/events/status";
/// v1 is byte-identical to the original wire. v2 is opt-in and adds only the
/// closed fields below; old `deny_unknown_fields` readers must never see it.
pub const EVENT_SCHEMA_VERSION: u32 = 2;
const DEFAULT_SCHEMA_VERSION: u32 = 1;
/// Reporter counters on the wire are u31, exactly as the server CHECK requires.
const MAX_REPORT_COUNTER: u64 = 2_147_483_647;
const MAX_CLIENT_ADDR_LEN: usize = 45;
const MAX_ERROR_CODE_LEN: usize = 64;
/// Closed, bounded outcome tokens. Never a free-text outcome.
const RESPONSE_OUTCOMES: &[&str] = &[
    "answered",
    "denied",
    "error",
    "send_failed",
    "encode_failed",
    "no_response",
    "not_processed",
];
/// Static failure codes only; never a raw transport error or a secret.
const RESPONSE_ERROR_CODES: &[&str] = &[
    "send_failed",
    "encode_failed",
    "no_response",
    "parse_failed",
];
/// Bounded reason tokens for pre-policy observations whose question is
/// deliberately withheld. `malformed`/`non_query` mean no usable question
/// existed; the others mean a question existed but was withheld because the
/// query was stopped before any policy evaluation.
const PRE_POLICY_REASONS: &[&str] = &[
    "malformed",
    "non_query",
    "badvers",
    "client_access_denied",
    "admission_limited",
    "admission_full",
    "admission_any_guard",
];

fn default_schema_version() -> u32 {
    DEFAULT_SCHEMA_VERSION
}
fn is_default_schema_version(version: &u32) -> bool {
    *version == DEFAULT_SCHEMA_VERSION
}

/// Mirrors the accepted server caps in `dns_events_dto.rs`.
pub const MAX_EVENTS_PER_BATCH: usize = 256;
pub const MAX_REQUEST_BYTES: usize = 256 * 1024;
pub const MAX_NAME_LEN: usize = 253;
pub const MAX_REASON_LEN: usize = 64;
pub const MAX_TEXT_LEN: usize = 200;
pub const MAX_ID_LEN: usize = 64;
/// Headroom for JSON escaping under the server's 256 KiB body cap.
const BATCH_BUDGET_BYTES: usize = MAX_REQUEST_BYTES - 16 * 1024;

const MAX_OPTIONS_BYTES: usize = 16 * 1024;
const MAX_QUEUE_CAPACITY: usize = 4096;
const MIN_FLUSH_SECS: u64 = 1;
const MAX_FLUSH_SECS: u64 = 3600;
const MIN_TIMEOUT_SECS: u64 = 1;
const MAX_TIMEOUT_SECS: u64 = 60;
const MIN_RESPONSE_BYTES: usize = 1024;
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const MAX_BACKOFF_SECS: u64 = 300;
/// One initial attempt plus exactly one bounded retry.
const MAX_ATTEMPTS: usize = 2;

const QUERY_TYPES: &[&str] = &[
    "A", "AAAA", "CNAME", "SOA", "TXT", "MX", "SRV", "NS", "PTR", "CAA", "SVCB", "HTTPS", "DNAME",
    "DS", "DNSKEY", "ANY",
];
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

// ─── Wire shapes (strict mirror of the server's `deny_unknown_fields` DTOs) ──

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EventBatchBody {
    pub audience: String,
    pub command: String,
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub kind: String,
    /// Absent on v1 batches (byte-identical to the original wire). Present and
    /// `2` only on opt-in v2 batches. Server readers add it with default 1.
    #[serde(
        default = "default_schema_version",
        skip_serializing_if = "is_default_schema_version"
    )]
    pub schema_version: u32,
    pub batch_id: Uuid,
    pub events: Vec<DnsEventDto>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DnsEventDto {
    pub event_id: Uuid,
    pub observed_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_id: Option<Uuid>,
    /// Some(normalized domain) on v1 and on policy-evaluated v2 events. Null
    /// when the question was never usable (malformed/non-query) or was stopped
    /// before policy (BADVERS/admission). Never a fabricated domain.
    pub name: Option<String>,
    /// Null together with `name` and `allow`; never an empty-string sentinel.
    pub query_type: Option<String>,
    pub protocol: String,
    /// Some(policy decision) after evaluation; null when policy never ran. The
    /// three nullable identity fields (name/query_type/allow) move together.
    pub allow: Option<bool>,
    pub reason_code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy_revision: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub applied_rule: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,
    pub cache_state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flags: Option<FlagsDto>,
    pub filter_blocked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filter_source_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filter_source_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub denied_alias_target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    /// Observed transport peer literal IP. Network observation, not a person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_addr: Option<String>,
    /// Actual maintained DNS RCODE as a numeric u16 (0..4095, extended codes
    /// preserved). Null whenever no response was actually sent/encoded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_rcode: Option<u16>,
    /// One of `RESPONSE_OUTCOMES`. Describes the actual response, never the
    /// chosen policy decision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_outcome: Option<String>,
    /// One of `RESPONSE_ERROR_CODES`. Static code only, no free text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_error: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FlagsDto {
    pub rd: bool,
    pub cd: bool,
    pub ra: bool,
    pub ad: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchAck {
    pub ok: bool,
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub batch_id: Uuid,
    pub event_count: usize,
    pub inserted: usize,
    pub duplicates: usize,
    pub replayed: bool,
}

/// Reporter's own bounded observation of its process-local counters. Sent on
/// the same verified events-only route with the same scoped credential. Every
/// value is a counter or an opaque time; there is no query content, address,
/// policy digest, config version or free text.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReporterStatusBody {
    pub audience: String,
    pub command: String,
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub kind: String,
    /// Fresh UUID per reporter start. Counts are cumulative for THIS boot only;
    /// a restart is a new boot and prior-run losses remain unknown.
    pub boot_id: Uuid,
    pub observed_at: DateTime<Utc>,
    /// Worker clock at the last accepted event batch, null until one exists.
    pub last_accepted_at: Option<DateTime<Utc>>,
    /// Seven counters, each explicitly bounded to 0..=2_147_483_647 (u31).
    /// Internal metrics stay u64; conversion clamps and is never a wrap or an
    /// implicit narrowing. `counters_saturated` is true if any value capped.
    pub emitted: u32,
    pub sent: u32,
    pub acked: u32,
    pub rejected: u32,
    pub dropped_retry: u32,
    pub lost_queue: u32,
    pub invalid: u32,
    pub counters_saturated: bool,
    pub prior_run_losses_unknown: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReporterStatusAck {
    pub ok: bool,
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub boot_id: Uuid,
}

// ─── One final, per-query decision ───────────────────────────────────────────

/// The single decision recorded for ONE query, built after alias inspection and
/// response shaping. `queue_event` validates it before it can enter a batch so
/// an unsupported RR or a root/edge name can never poison other observations.
#[derive(Clone, Debug)]
pub struct FinalDecision {
    pub event_id: Uuid,
    pub observed_at: DateTime<Utc>,
    pub device_id: Option<Uuid>,
    pub name: String,
    pub query_type: String,
    pub protocol: String,
    /// Some only after a real policy evaluation; None for pre-policy paths.
    pub allow: Option<bool>,
    pub reason_code: String,
    pub policy_revision: Option<u64>,
    pub applied_rule: Option<String>,
    pub filter_blocked: bool,
    pub filter_source_id: Option<String>,
    pub filter_source_kind: Option<String>,
    pub denied_alias_target: Option<String>,
    pub flags: FlagsDto,
    /// Observed socket peer, captured from the accepted transport.
    pub client_addr: Option<String>,
    /// Actual RCODE from the maintained response seam, numeric u16.
    pub response_rcode: Option<u16>,
    /// Actual response outcome, one of `RESPONSE_OUTCOMES`.
    pub response_outcome: Option<String>,
    /// Static failure code, one of `RESPONSE_ERROR_CODES`.
    pub response_error: Option<String>,
}

impl FinalDecision {
    /// A pre-policy decision whose question is deliberately withheld. The
    /// `name`, `query_type` and `allow` triple becomes null together on the
    /// wire; `reason_code` carries the one bounded coverage token that tells a
    /// reader why (no question, or stopped before policy evaluation).
    pub fn withheld(reason: &'static str, source: IpAddr) -> Self {
        Self {
            event_id: Uuid::new_v4(),
            observed_at: Utc::now(),
            device_id: None,
            name: String::new(),
            query_type: String::new(),
            protocol: "unknown".to_owned(),
            allow: None,
            reason_code: reason.to_owned(),
            policy_revision: None,
            applied_rule: None,
            filter_blocked: false,
            filter_source_id: None,
            filter_source_kind: None,
            denied_alias_target: None,
            flags: FlagsDto::default(),
            client_addr: Some(source.to_string()),
            response_rcode: None,
            response_outcome: None,
            response_error: None,
        }
    }

    /// Record the ACTUAL maintained response. Policy fields are never touched
    /// here: a chosen policy and an encoded/sent answer are different facts.
    pub fn record_response(&mut self, code: u16, outcome: &'static str) {
        self.response_rcode = Some(code);
        self.response_outcome = Some(outcome.to_owned());
    }

    /// Record an actual failure. No RCODE is claimed when nothing was sent or
    /// encoded; the bounded failure code is the only evidence.
    pub fn record_failure(&mut self, outcome: &'static str, error: &'static str) {
        self.response_rcode = None;
        self.response_outcome = Some(outcome.to_owned());
        self.response_error = Some(error.to_owned());
    }

    /// Whether this observation is a pre-policy one whose identity is withheld.
    pub fn is_withheld(&self) -> bool {
        self.allow.is_none() && PRE_POLICY_REASONS.contains(&self.reason_code.as_str())
    }
}

/// Why one observation was not admitted. Counted only as bounded diagnostics.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InvalidEvent {
    RootOrEmptyName,
    UnsupportedQueryType,
    UnsupportedProtocol,
    UnboundedToken,
    UnsafeToken,
}

impl FinalDecision {
    /// Convert to the strict wire DTO after local validation. `upstream` is
    /// always absent: the maintained resolver does not expose the answering
    /// upstream, so inventing one would be dishonest. `cache_state = "unknown"`
    /// states that this layer cannot observe whether the maintained resolver
    /// cache served the query; claiming `bypass` on a cached answer would be
    /// false. No hit/miss is inferred.
    pub fn into_event(self) -> Result<DnsEventDto, InvalidEvent> {
        // A pre-policy observation has NO exportable question and NO policy
        // decision. Drop all three identity fields together; keep only the
        // bounded coverage reason. Never fabricate a domain or an ALLOW.
        let withheld = self.is_withheld();
        let (name, query_type, allow) = if withheld {
            (None, None, None)
        } else {
            let name = self.name.trim().trim_end_matches('.').to_ascii_lowercase();
            if name.is_empty() || name.len() > MAX_NAME_LEN || !clean_name(&name) {
                return Err(InvalidEvent::RootOrEmptyName);
            }
            let query_type = self.query_type.trim().to_ascii_uppercase();
            if !QUERY_TYPES.contains(&query_type.as_str()) {
                return Err(InvalidEvent::UnsupportedQueryType);
            }
            let Some(allow) = self.allow else {
                return Err(InvalidEvent::RootOrEmptyName);
            };
            (Some(name), Some(query_type), Some(allow))
        };
        if ![
            "udp", "tcp", "dot", "doh", "doq", "dnscrypt", "h3", "unknown",
        ]
        .contains(&self.protocol.as_str())
        {
            return Err(InvalidEvent::UnsupportedProtocol);
        }
        let reason = self.reason_code.trim();
        if reason.is_empty() || reason.len() > MAX_REASON_LEN || !safe_token(reason) {
            return Err(InvalidEvent::UnboundedToken);
        }
        let applied_rule = match self.applied_rule.as_deref() {
            Some(v) if !v.is_empty() && v.len() <= MAX_TEXT_LEN && safe_token(v) => {
                Some(v.trim().to_owned())
            }
            Some(_) => return Err(InvalidEvent::UnsafeToken),
            None => None,
        };
        let denied_alias_target = match self.denied_alias_target.as_deref() {
            Some(v) => {
                let target = v.trim().trim_end_matches('.').to_ascii_lowercase();
                if target.is_empty() || target.len() > MAX_NAME_LEN || !clean_name(&target) {
                    return Err(InvalidEvent::UnsafeToken);
                }
                Some(target)
            }
            None => None,
        };
        let bounded_id = |v: Option<String>| match v {
            Some(value) if !value.is_empty() && value.len() <= MAX_ID_LEN && safe_token(&value) => {
                Some(value)
            }
            Some(_) => None,
            None => None,
        };
        let filter_source_kind = match self.filter_source_kind.as_deref() {
            Some("list") => Some("list".to_owned()),
            Some("service") => Some("service".to_owned()),
            _ => None,
        };
        // New v2 fields are validated independently. A bad value is dropped,
        // never invented: an unknown client address, RCODE, outcome or error
        // stays absent rather than becoming a fabricated claim.
        let client_addr = match self.client_addr.as_deref() {
            Some(value)
                if value.len() <= MAX_CLIENT_ADDR_LEN && value.parse::<IpAddr>().is_ok() =>
            {
                Some(value.parse::<IpAddr>().expect("just validated").to_string())
            }
            _ => None,
        };
        let response_outcome = match self.response_outcome.as_deref() {
            Some(value) if RESPONSE_OUTCOMES.contains(&value) => Some(value.to_owned()),
            _ => None,
        };
        let response_error = match self.response_error.as_deref() {
            Some(value)
                if !value.is_empty()
                    && value.len() <= MAX_ERROR_CODE_LEN
                    && RESPONSE_ERROR_CODES.contains(&value) =>
            {
                Some(value.to_owned())
            }
            _ => None,
        };
        Ok(DnsEventDto {
            event_id: self.event_id,
            observed_at: self.observed_at,
            device_id: self.device_id,
            name,
            query_type,
            protocol: self.protocol,
            allow,
            reason_code: reason.to_owned(),
            policy_revision: self.policy_revision,
            applied_rule,
            upstream: None,
            cache_state: "unknown".to_owned(),
            flags: Some(self.flags),
            filter_blocked: self.filter_blocked,
            filter_source_id: bounded_id(self.filter_source_id),
            filter_source_kind,
            denied_alias_target,
            correlation_id: None,
            client_addr,
            response_rcode: self.response_rcode.filter(|code| *code <= 4095),
            response_outcome,
            response_error,
        })
    }
}

/// A domain-shaped, privacy-clean query name. Never a URL, path, credential or
/// control marker; mirrors the server's free-text guard.
fn clean_name(value: &str) -> bool {
    if value.chars().any(char::is_control) {
        return false;
    }
    let lower = value.to_ascii_lowercase();
    if lower.contains("://")
        || lower.contains('@')
        || lower.contains('?')
        || lower.contains('#')
        || lower.contains("..")
        || SECRET_MARKERS.iter().any(|m| lower.contains(m))
    {
        return false;
    }
    value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

fn safe_token(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    !lower.contains("://")
        && !lower.contains('@')
        && !lower.contains('?')
        && !lower.contains('#')
        && !lower.contains("..")
        && !value.chars().any(char::is_control)
        && !SECRET_MARKERS.iter().any(|m| lower.contains(m))
}

/// Map hickory's ACTUAL request transport onto the server's existing protocol
/// allowlist. This is the faithful transport field; no separate `transport`
/// key is needed. H3 has no registered listener here, so it degrades to
/// `"unknown"` rather than a fabricated transport claim.
pub fn protocol_label(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::Udp => "udp",
        Protocol::Tcp => "tcp",
        Protocol::Tls => "dot",
        Protocol::Https => "doh",
        Protocol::Quic => "doq",
        Protocol::H3 => "h3",
        _ => "unknown",
    }
}

/// Map a DNS record type onto the server's allowlist. Anything unlisted is
/// reported as `None` so the caller can count and drop it individually.
pub fn query_type_label(qtype: hickory_server::proto::rr::RecordType) -> Option<&'static str> {
    use hickory_server::proto::rr::RecordType as R;
    Some(match qtype {
        R::A => "A",
        R::AAAA => "AAAA",
        R::CNAME => "CNAME",
        R::SOA => "SOA",
        R::TXT => "TXT",
        R::MX => "MX",
        R::SRV => "SRV",
        R::NS => "NS",
        R::PTR => "PTR",
        R::CAA => "CAA",
        R::SVCB => "SVCB",
        R::HTTPS => "HTTPS",
        R::DNAME => "DNAME",
        R::DS => "DS",
        R::DNSKEY => "DNSKEY",
        R::ANY => "ANY",
        _ => return None,
    })
}

// ─── Bounded concurrent queue ────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct EventMetrics {
    pub emitted: u64,
    pub queued: usize,
    pub lost_queue: u64,
    pub invalid: u64,
    pub sent: u64,
    pub acked: u64,
    pub rejected: u64,
    pub dropped_retry: u64,
    pub restored_on_shutdown: u64,
    /// Coverage diagnostics only, never PII and never a coverage guarantee.
    pub nonce_excluded: u64,
    pub malformed: u64,
    pub non_query: u64,
    pub badvers: u64,
    pub admission_denied: u64,
    pub response_failures: u64,
}

/// A bounded FIFO queue with a declared loss strategy. When full it drops the
/// NEWEST observation (the oldest, most useful signal is retained) and counts
/// the loss. Pushes never await, so the query path cannot be blocked by a
/// controller outage or a slow HTTP client.
pub struct EventQueue {
    entries: Mutex<VecDeque<DnsEventDto>>,
    capacity: usize,
    /// Capture-side opt-in only. Never written on the wire; it decides whether
    /// `into_event` keeps the v2 fields or strips them back to v1 shape.
    extended_visibility: bool,
    emitted: AtomicU64,
    lost: AtomicU64,
    invalid: AtomicU64,
    sent: AtomicU64,
    acked: AtomicU64,
    rejected: AtomicU64,
    dropped_retry: AtomicU64,
    restored: AtomicU64,
    nonce_excluded: AtomicU64,
    malformed: AtomicU64,
    non_query: AtomicU64,
    badvers: AtomicU64,
    admission_denied: AtomicU64,
    response_failures: AtomicU64,
}

/// Convert an internal u64 metric to the bounded u31 reporter counter. Values
/// above the cap are clamped and flagged; there is no wrap or implicit narrowing.
fn report_counter(value: u64, saturated: &mut bool) -> u32 {
    if value > MAX_REPORT_COUNTER {
        *saturated = true;
        MAX_REPORT_COUNTER as u32
    } else {
        value as u32
    }
}

/// Saturating add on a process-local counter. The counter stays truthful at
/// u64::MAX instead of wrapping to zero; no lock and no new framework.
fn saturating_add(counter: &AtomicU64, amount: u64) {
    let mut current = counter.load(Ordering::Relaxed);
    loop {
        let next = current.saturating_add(amount);
        if next == current {
            return;
        }
        match counter.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return,
            Err(observed) => current = observed,
        }
    }
}

impl EventQueue {
    /// Legacy v1 queue. Kept so every existing caller (and the shared E2E
    /// fixtures) keep the exact old wire without opting in.
    pub fn new(capacity: usize) -> Self {
        Self::with_visibility(capacity, false)
    }

    /// Opt-in constructor used by the binary from its events options file.
    pub fn with_options(options: &EventOptions) -> Self {
        Self::with_visibility(options.queue_capacity(), options.extended_visibility())
    }

    fn with_visibility(capacity: usize, extended_visibility: bool) -> Self {
        Self {
            entries: Mutex::new(VecDeque::new()),
            capacity: capacity.clamp(1, MAX_QUEUE_CAPACITY),
            extended_visibility,
            emitted: AtomicU64::new(0),
            lost: AtomicU64::new(0),
            invalid: AtomicU64::new(0),
            sent: AtomicU64::new(0),
            acked: AtomicU64::new(0),
            rejected: AtomicU64::new(0),
            dropped_retry: AtomicU64::new(0),
            restored: AtomicU64::new(0),
            nonce_excluded: AtomicU64::new(0),
            malformed: AtomicU64::new(0),
            non_query: AtomicU64::new(0),
            badvers: AtomicU64::new(0),
            admission_denied: AtomicU64::new(0),
            response_failures: AtomicU64::new(0),
        }
    }

    /// Capture-side flag; it is never serialised on the wire.
    pub fn extended_visibility(&self) -> bool {
        self.extended_visibility
    }

    /// Record one validated decision. Returns false only when the queue was
    /// full and the new observation was dropped (a counted, declared loss).
    pub fn push(&self, event: DnsEventDto) -> bool {
        saturating_add(&self.emitted, 1);
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if entries.len() == self.capacity {
            // Drop the newest (incoming) observation and count it. The oldest
            // retained events are preserved; no concurrent writer is blocked.
            saturating_add(&self.lost, 1);
            return false;
        }
        entries.push_back(event);
        true
    }

    pub fn note_invalid(&self) {
        saturating_add(&self.invalid, 1);
    }

    /// Remove up to `max` oldest events for one bounded batch.
    pub fn drain(&self, max: usize) -> Vec<DnsEventDto> {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let take = max.min(entries.len());
        entries.drain(..take).collect()
    }

    /// Put an unacknowledged batch back at the FRONT in its original order.
    /// Concurrent queries that arrived meanwhile stay behind it and are not
    /// lost; IDs are unchanged, so a retry is still deduplicated by the server.
    pub fn reinstate(&self, events: Vec<DnsEventDto>) {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for event in events.into_iter().rev() {
            if entries.len() == self.capacity {
                entries.pop_back();
                saturating_add(&self.lost, 1);
            }
            entries.push_front(event);
        }
        saturating_add(&self.restored, 1);
    }

    pub fn note_sent(&self, count: u64) {
        saturating_add(&self.sent, count);
        saturating_add(&self.acked, count);
    }

    pub fn note_rejected(&self) {
        saturating_add(&self.rejected, 1);
    }

    pub fn note_dropped(&self) {
        saturating_add(&self.dropped_retry, 1);
    }

    /// A private verification nonce was answered/refused locally and excluded
    /// from the event stream entirely. No name or proof reaches this counter.
    pub fn note_nonce_excluded(&self) {
        saturating_add(&self.nonce_excluded, 1);
    }

    pub fn note_malformed(&self) {
        saturating_add(&self.malformed, 1);
    }

    pub fn note_non_query(&self) {
        saturating_add(&self.non_query, 1);
    }

    pub fn note_badvers(&self) {
        saturating_add(&self.badvers, 1);
    }

    pub fn note_admission_denied(&self) {
        saturating_add(&self.admission_denied, 1);
    }

    pub fn note_response_failure(&self) {
        saturating_add(&self.response_failures, 1);
    }

    pub fn len(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn metrics(&self) -> EventMetrics {
        EventMetrics {
            emitted: self.emitted.load(Ordering::Relaxed),
            queued: self.len(),
            lost_queue: self.lost.load(Ordering::Relaxed),
            invalid: self.invalid.load(Ordering::Relaxed),
            sent: self.sent.load(Ordering::Relaxed),
            acked: self.acked.load(Ordering::Relaxed),
            rejected: self.rejected.load(Ordering::Relaxed),
            dropped_retry: self.dropped_retry.load(Ordering::Relaxed),
            restored_on_shutdown: self.restored.load(Ordering::Relaxed),
            nonce_excluded: self.nonce_excluded.load(Ordering::Relaxed),
            malformed: self.malformed.load(Ordering::Relaxed),
            non_query: self.non_query.load(Ordering::Relaxed),
            badvers: self.badvers.load(Ordering::Relaxed),
            admission_denied: self.admission_denied.load(Ordering::Relaxed),
            response_failures: self.response_failures.load(Ordering::Relaxed),
        }
    }
}

// ─── Static operator options ─────────────────────────────────────────────────

fn default_flush() -> u64 {
    5
}
fn default_timeout() -> u64 {
    10
}
fn default_response() -> usize {
    64 * 1024
}
fn default_batch() -> usize {
    256
}
fn default_queue() -> usize {
    1024
}
fn default_backoff() -> u64 {
    5
}
fn default_max_backoff() -> u64 {
    60
}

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
    /// Capture-side v2 opt-in. Default false keeps every existing options file
    /// and the v1 wire unchanged. Never sent on the wire.
    #[serde(default)]
    extended_visibility: bool,
    #[serde(default)]
    renew_credential: bool,
    #[serde(default = "default_flush")]
    flush_interval_secs: u64,
    #[serde(default = "default_batch")]
    max_batch: usize,
    #[serde(default = "default_timeout")]
    request_timeout_secs: u64,
    #[serde(default = "default_response")]
    max_response_bytes: usize,
    #[serde(default = "default_queue")]
    queue_capacity: usize,
    #[serde(default = "default_backoff")]
    backoff_secs: u64,
    #[serde(default = "default_max_backoff")]
    max_backoff_secs: u64,
}

/// Static startup options. Holds paths, never a secret. `Debug` is safe to log.
#[derive(Clone, Debug)]
pub struct EventOptions {
    origin: String,
    unix_socket_file: Option<PathBuf>,
    ca_pem_path: Option<PathBuf>,
    credential_path: PathBuf,
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    flush_interval: Duration,
    max_batch: usize,
    request_timeout: Duration,
    max_response_bytes: usize,
    queue_capacity: usize,
    backoff: Duration,
    max_backoff: Duration,
    extended_visibility: bool,
    renew_credential: bool,
}

impl EventOptions {
    /// Parse a bounded, owner-private options file. Plain HTTP, userinfo,
    /// queries, fragments and path-bearing origins fail before any listener is
    /// started by the caller.
    pub fn load(path: &Path) -> Result<Self, EventError> {
        let bytes = read_private_file(path, MAX_OPTIONS_BYTES)
            .map_err(|_| EventError::CredentialUnavailable)?;
        let raw: OptionsFile = serde_json::from_slice(&bytes)
            .map_err(|_| EventError::InvalidConfig("options are not valid JSON".into()))?;
        Self::from_file(raw)
    }

    fn from_file(raw: OptionsFile) -> Result<Self, EventError> {
        let url = Url::parse(&raw.origin)
            .map_err(|_| EventError::InvalidConfig("origin is not an absolute URL".into()))?;
        if !crate::service_transport::origin_allowed(&url, raw.unix_socket_file.as_deref())
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.path().trim_end_matches('/').is_empty()
            || url.host_str().is_none()
        {
            return Err(EventError::InvalidConfig(
                "origin must be a bare https origin without userinfo, query or fragment".into(),
            ));
        }
        let authority = match url.port() {
            Some(port) => format!("{}:{port}", url.host_str().unwrap()),
            None => url.host_str().unwrap().to_owned(),
        };
        let household_id = Uuid::parse_str(&raw.household_id)
            .map_err(|_| EventError::InvalidConfig("household_id is not a UUID".into()))?;
        let gateway_id = Uuid::parse_str(&raw.gateway_id)
            .map_err(|_| EventError::InvalidConfig("gateway_id is not a UUID".into()))?;
        let bounded_secs = |value: u64, lo: u64, hi: u64, what: &str| {
            if !(lo..=hi).contains(&value) {
                Err(EventError::InvalidConfig(format!(
                    "{what} must be {lo}..={hi} seconds"
                )))
            } else {
                Ok(Duration::from_secs(value))
            }
        };
        let flush_interval = bounded_secs(
            raw.flush_interval_secs,
            MIN_FLUSH_SECS,
            MAX_FLUSH_SECS,
            "flush_interval_secs",
        )?;
        let request_timeout = bounded_secs(
            raw.request_timeout_secs,
            MIN_TIMEOUT_SECS,
            MAX_TIMEOUT_SECS,
            "request_timeout_secs",
        )?;
        let backoff = bounded_secs(raw.backoff_secs, 1, MAX_BACKOFF_SECS, "backoff_secs")?;
        let max_backoff = bounded_secs(
            raw.max_backoff_secs,
            1,
            MAX_BACKOFF_SECS,
            "max_backoff_secs",
        )?;
        if backoff > max_backoff {
            return Err(EventError::InvalidConfig(
                "backoff_secs exceeds max_backoff_secs".into(),
            ));
        }
        if !(1..=MAX_EVENTS_PER_BATCH).contains(&raw.max_batch) {
            return Err(EventError::InvalidConfig(
                "max_batch must be 1..=256".into(),
            ));
        }
        if !(1..=MAX_QUEUE_CAPACITY).contains(&raw.queue_capacity) {
            return Err(EventError::InvalidConfig(
                "queue_capacity must be 1..=4096".into(),
            ));
        }
        if !(MIN_RESPONSE_BYTES..=MAX_RESPONSE_BYTES).contains(&raw.max_response_bytes) {
            return Err(EventError::InvalidConfig(
                "max_response_bytes out of range".into(),
            ));
        }
        if raw.unix_socket_file.is_some() && raw.ca_pem_path.is_some() {
            return Err(EventError::InvalidConfig(
                "local service mode does not use a TLS certificate".into(),
            ));
        }
        Ok(Self {
            origin: format!("{}://{authority}", url.scheme()),
            unix_socket_file: raw.unix_socket_file,
            ca_pem_path: raw.ca_pem_path.map(PathBuf::from),
            credential_path: PathBuf::from(raw.credential_file),
            household_id,
            gateway_id,
            flush_interval,
            max_batch: raw.max_batch,
            request_timeout,
            max_response_bytes: raw.max_response_bytes,
            queue_capacity: raw.queue_capacity,
            backoff,
            max_backoff,
            extended_visibility: raw.extended_visibility,
            renew_credential: raw.renew_credential,
        })
    }

    pub fn flush_interval(&self) -> Duration {
        self.flush_interval
    }
    pub fn max_batch(&self) -> usize {
        self.max_batch
    }
    pub fn queue_capacity(&self) -> usize {
        self.queue_capacity
    }
    pub fn backoff(&self) -> Duration {
        self.backoff
    }
    pub fn max_backoff(&self) -> Duration {
        self.max_backoff
    }
    /// Capture-side v2 opt-in; never part of the wire batch or the credential.
    pub fn extended_visibility(&self) -> bool {
        self.extended_visibility
    }
}

#[derive(Debug, Error)]
pub enum EventError {
    #[error("invalid event reporting options: {0}")]
    InvalidConfig(String),
    #[error("event reporting credential is unreadable or not owner-private")]
    CredentialUnavailable,
    #[error("controller denied the scoped report_dns_events credential")]
    AuthDenied,
    #[error("event reporting transport failed")]
    Transport,
    #[error("event reporting returned HTTP status {0}")]
    HttpStatus(u16),
    #[error("event reporting response exceeded its byte limit")]
    LimitExceeded,
    #[error("event reporting request body exceeded its byte limit")]
    BodyTooLarge,
    #[error("event reporting response was malformed")]
    Malformed,
    #[error("event reporting response failed verification: {0}")]
    Integrity(String),
}

pub struct EventClient {
    http: Client,
    url: Url,
    status_url: Url,
    credential: ServiceCredential,
    household_id: Uuid,
    gateway_id: Uuid,
    max_response_bytes: usize,
}

impl fmt::Debug for EventClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventClient")
            .field("url", &self.url.as_str())
            .field("credential", &self.credential)
            .field("household_id", &self.household_id)
            .field("gateway_id", &self.gateway_id)
            .finish()
    }
}

impl EventClient {
    pub fn new(options: &EventOptions) -> Result<Self, EventError> {
        let credential = ServiceCredential::load(&options.credential_path)
            .map_err(|_| EventError::CredentialUnavailable)?;
        let mut builder = Client::builder()
            .no_proxy()
            .redirect(RedirectPolicy::none())
            .connect_timeout(options.request_timeout)
            .timeout(options.request_timeout);
        builder = crate::service_transport::configure(
            builder,
            &Url::parse(&options.origin)
                .map_err(|_| EventError::InvalidConfig("origin invalid".into()))?,
            options.unix_socket_file.as_deref(),
            &options.credential_path,
        )
        .map_err(|reason| EventError::InvalidConfig(reason.into()))?;
        if let Some(path) = &options.ca_pem_path {
            let pem = read_private_file(path, MAX_OPTIONS_BYTES)
                .map_err(|_| EventError::InvalidConfig("CA PEM unreadable".into()))?;
            let cert = Certificate::from_pem(&pem)
                .map_err(|_| EventError::InvalidConfig("CA PEM invalid".into()))?;
            builder = builder.tls_certs_merge([cert]);
        }
        let http = builder
            .build()
            .map_err(|_| EventError::InvalidConfig("client build failed".into()))?;
        let url = Url::parse(&format!("{}{}", options.origin, EVENT_PATH))
            .map_err(|_| EventError::InvalidConfig("report URL invalid".into()))?;
        let status_url = Url::parse(&format!("{}{}", options.origin, EVENT_STATUS_PATH))
            .map_err(|_| EventError::InvalidConfig("status report URL invalid".into()))?;
        Ok(Self {
            http,
            url,
            status_url,
            credential,
            household_id: options.household_id,
            gateway_id: options.gateway_id,
            max_response_bytes: options.max_response_bytes,
        })
    }

    pub fn household_id(&self) -> Uuid {
        self.household_id
    }
    pub fn gateway_id(&self) -> Uuid {
        self.gateway_id
    }

    pub(crate) async fn renew_credential(&self) -> Result<(), crate::renewal::RenewalError> {
        let credential = self
            .credential
            .header()
            .map_err(|_| crate::renewal::RenewalError::CredentialUnavailable)?;
        crate::renewal::renew(
            &self.http,
            &self.url,
            credential.expose_secret(),
            self.household_id,
            self.gateway_id,
        )
        .await
    }

    /// One bounded POST. A non-2xx result never carries a body or credential.
    pub async fn send(&self, batch: &EventBatchBody) -> Result<BatchAck, EventError> {
        let bytes = serde_json::to_vec(batch).map_err(|_| EventError::Malformed)?;
        if bytes.len() > MAX_REQUEST_BYTES {
            return Err(EventError::BodyTooLarge);
        }
        let credential = self
            .credential
            .header()
            .map_err(|_| EventError::CredentialUnavailable)?;
        let mut response = self
            .http
            .post(self.url.clone())
            .header(AUTHORIZATION, credential.expose_secret())
            .header("content-type", "application/json")
            .body(bytes)
            .send()
            .await
            .map_err(|_| EventError::Transport)?;
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Err(EventError::AuthDenied);
        }
        if !status.is_success() {
            return Err(EventError::HttpStatus(status.as_u16()));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| EventError::Transport)? {
            if body.len().saturating_add(chunk.len()) > self.max_response_bytes {
                return Err(EventError::LimitExceeded);
            }
            body.extend_from_slice(&chunk);
        }
        let ack: BatchAck = serde_json::from_slice(&body).map_err(|_| EventError::Malformed)?;
        if !ack.ok
            || ack.household_id != self.household_id
            || ack.gateway_id != self.gateway_id
            || ack.batch_id != batch.batch_id
        {
            return Err(EventError::Integrity(
                "acknowledgement names another household, gateway or batch".into(),
            ));
        }
        if ack.event_count != batch.events.len()
            || ack.inserted > ack.event_count
            || ack.duplicates > ack.event_count
            || ack.inserted + ack.duplicates != batch.events.len()
            || (ack.replayed && ack.inserted != 0)
        {
            return Err(EventError::Integrity(
                "acknowledgement counts disagree with the batch".into(),
            ));
        }
        Ok(ack)
    }

    /// One bounded reporter-observation POST on the same verified events-only
    /// route. It carries only process-local counters; no query content, body,
    /// credential or response text is ever logged on failure.
    pub async fn send_status(
        &self,
        body: &ReporterStatusBody,
    ) -> Result<ReporterStatusAck, EventError> {
        let bytes = serde_json::to_vec(body).map_err(|_| EventError::Malformed)?;
        if bytes.len() > MAX_REQUEST_BYTES {
            return Err(EventError::BodyTooLarge);
        }
        let credential = self
            .credential
            .header()
            .map_err(|_| EventError::CredentialUnavailable)?;
        let mut response = self
            .http
            .post(self.status_url.clone())
            .header(AUTHORIZATION, credential.expose_secret())
            .header("content-type", "application/json")
            .body(bytes)
            .send()
            .await
            .map_err(|_| EventError::Transport)?;
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Err(EventError::AuthDenied);
        }
        if !status.is_success() {
            return Err(EventError::HttpStatus(status.as_u16()));
        }
        let mut body_bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| EventError::Transport)? {
            if body_bytes.len().saturating_add(chunk.len()) > self.max_response_bytes {
                return Err(EventError::LimitExceeded);
            }
            body_bytes.extend_from_slice(&chunk);
        }
        let ack: ReporterStatusAck =
            serde_json::from_slice(&body_bytes).map_err(|_| EventError::Malformed)?;
        if !ack.ok
            || ack.household_id != self.household_id
            || ack.gateway_id != self.gateway_id
            || ack.boot_id != body.boot_id
        {
            return Err(EventError::Integrity(
                "status acknowledgement names another household, gateway or boot".into(),
            ));
        }
        Ok(ack)
    }
}

/// Split drained events into batches bounded by both count and encoded bytes.
fn build_batches(events: Vec<DnsEventDto>, max_batch: usize) -> Vec<Vec<DnsEventDto>> {
    let mut batches = Vec::new();
    let mut current = Vec::new();
    let mut budget = BATCH_BUDGET_BYTES;
    for event in events {
        let cost = serde_json::to_vec(&event)
            .map(|bytes| bytes.len() + 1)
            .unwrap_or(MAX_REQUEST_BYTES);
        if !current.is_empty() && (current.len() >= max_batch || cost > budget) {
            batches.push(std::mem::take(&mut current));
            budget = BATCH_BUDGET_BYTES;
        }
        budget = budget.saturating_sub(cost);
        current.push(event);
    }
    if !current.is_empty() {
        batches.push(current);
    }
    batches
}

// ─── Cancellable reporting worker ────────────────────────────────────────────

/// One bounded, cancellable reporter. The queue and client are shared `Arc`s;
/// the task keeps `Weak` ownership only through the caller's server handle so
/// shutdown cannot leave a detached request in flight.
pub struct EventWorker {
    queue: Arc<EventQueue>,
    client: Arc<EventClient>,
    max_batch: usize,
    schema_version: u32,
    /// Per-boot identity for the reporter observation. Counts are cumulative
    /// for this process only; a restart starts a new boot and says so.
    boot_id: Uuid,
    /// Worker clock at the last accepted event batch. Never inferred from a
    /// server clock or a container health check.
    last_accepted_at: Mutex<Option<DateTime<Utc>>>,
    flush_interval: Duration,
    backoff: Duration,
    max_backoff: Duration,
    cancel: CancellationToken,
    task: Mutex<Option<JoinHandle<()>>>,
    renew_credential: bool,
    last_renewal: Mutex<Option<std::time::Instant>>,
}

impl EventWorker {
    pub fn new(options: &EventOptions, queue: Arc<EventQueue>, client: Arc<EventClient>) -> Self {
        Self {
            queue,
            client,
            max_batch: options.max_batch(),
            schema_version: if options.extended_visibility() {
                EVENT_SCHEMA_VERSION
            } else {
                DEFAULT_SCHEMA_VERSION
            },
            boot_id: Uuid::new_v4(),
            last_accepted_at: Mutex::new(None),
            flush_interval: options.flush_interval(),
            backoff: options.backoff(),
            max_backoff: options.max_backoff(),
            cancel: CancellationToken::new(),
            task: Mutex::new(None),
            renew_credential: options.renew_credential,
            last_renewal: Mutex::new(None),
        }
    }

    pub fn queue(&self) -> Arc<EventQueue> {
        Arc::clone(&self.queue)
    }

    /// Truthful operator-facing status. These are counters for THIS process
    /// only: the queue is volatile, so losses from a previous run are unknown
    /// and are never guessed or carried forward as a fake guarantee.
    pub fn metrics(&self) -> EventMetrics {
        self.queue.metrics()
    }

    pub fn start(self: &Arc<Self>) {
        if self.task.lock().unwrap().is_some() {
            return;
        }
        let cancel = self.cancel.clone();
        let worker = Arc::clone(self);
        tracing::info!(
            command = EVENT_COMMAND,
            "DNS event reporting enabled; queue is volatile, prior-run losses are unknown"
        );
        let task = tokio::spawn(async move {
            let mut timer = tokio::time::interval(worker.flush_interval);
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = timer.tick() => {
                        let m = worker.metrics();
                        tracing::info!(
                            emitted = m.emitted,
                            queued = m.queued,
                            lost_queue = m.lost_queue,
                            invalid = m.invalid,
                            sent = m.sent,
                            acked = m.acked,
                            rejected = m.rejected,
                            dropped_retry = m.dropped_retry,
                            restored_on_shutdown = m.restored_on_shutdown,
                            nonce_excluded = m.nonce_excluded,
                            malformed = m.malformed,
                            non_query = m.non_query,
                            badvers = m.badvers,
                            admission_denied = m.admission_denied,
                            response_failures = m.response_failures,
                            prior_run_losses_unknown = true,
                            "DNS event reporter status"
                        );
                        if worker.renew_credential {
                            let due = {
                                let mut last = worker.last_renewal.lock().unwrap();
                                if last.is_some_and(|last| last.elapsed() < Duration::from_secs(60)) { false }
                                else { *last = Some(std::time::Instant::now()); true }
                            };
                            if due {
                                if let Err(reason) = worker.client.renew_credential().await {
                                    tracing::warn!(%reason, "DNS reporter credential renewal failed");
                                }
                            }
                        }
                        worker.flush_once().await;
                        worker.report_status().await;
                    }
                }
            }
        });
        *self.task.lock().unwrap() = Some(task);
    }

    /// Cancel, restore unacknowledged work and join. No task or socket outlives
    /// this call; restored events are counted, not silently discarded.
    pub async fn shutdown(&self) {
        self.cancel.cancel();
        let task = self.task.lock().unwrap().take();
        if let Some(task) = task {
            let _ = task.await;
        }
        let m = self.metrics();
        tracing::info!(
            emitted = m.emitted,
            queued = m.queued,
            lost_queue = m.lost_queue,
            invalid = m.invalid,
            sent = m.sent,
            acked = m.acked,
            rejected = m.rejected,
            dropped_retry = m.dropped_retry,
            restored_on_shutdown = m.restored_on_shutdown,
            nonce_excluded = m.nonce_excluded,
            malformed = m.malformed,
            non_query = m.non_query,
            badvers = m.badvers,
            admission_denied = m.admission_denied,
            response_failures = m.response_failures,
            prior_run_losses_unknown = true,
            "DNS event reporter stopped; volatile queue discarded"
        );
    }

    /// One bounded reporter-observation POST per flush tick, on the same
    /// verified events-only route. It is an observation of this process's own
    /// counters, never a heartbeat, coverage or enforcement claim. Counters
    /// are clamped to u31 with an explicit saturation flag; no implicit
    /// narrowing and no wrap.
    async fn report_status(&self) {
        let metrics = self.metrics();
        let mut saturated = false;
        let emitted = report_counter(metrics.emitted, &mut saturated);
        let sent = report_counter(metrics.sent, &mut saturated);
        let acked = report_counter(metrics.acked, &mut saturated);
        let rejected = report_counter(metrics.rejected, &mut saturated);
        let dropped_retry = report_counter(metrics.dropped_retry, &mut saturated);
        let lost_queue = report_counter(metrics.lost_queue, &mut saturated);
        let invalid = report_counter(metrics.invalid, &mut saturated);
        let body = ReporterStatusBody {
            audience: CONTROLLER_AUDIENCE.to_owned(),
            command: EVENT_COMMAND.to_owned(),
            household_id: self.client.household_id(),
            gateway_id: self.client.gateway_id(),
            kind: EVENT_KIND.to_owned(),
            boot_id: self.boot_id,
            observed_at: Utc::now(),
            last_accepted_at: *self
                .last_accepted_at
                .lock()
                .unwrap_or_else(|p| p.into_inner()),
            emitted,
            sent,
            acked,
            rejected,
            dropped_retry,
            lost_queue,
            invalid,
            counters_saturated: saturated,
            prior_run_losses_unknown: true,
        };
        match self.client.send_status(&body).await {
            Ok(_) => {}
            Err(error) => {
                // Log only the bounded error category; never a body, credential
                // or response. A failed report changes no DNS answer or queue.
                tracing::warn!(%error, "reporter status observation failed");
            }
        }
    }

    /// One drain -> send -> acknowledge cycle. A full success removes exactly
    /// the drained batch; a permanent rejection or exhausted retry is counted
    /// and dropped. DNS queries are never touched by this path.
    async fn flush_once(&self) {
        let events = self.queue.drain(self.max_batch);
        if events.is_empty() {
            return;
        }
        let mut pending = build_batches(events, self.max_batch);
        while let Some(batch) = pending.first().cloned() {
            let batch_id = Uuid::new_v4();
            let body = EventBatchBody {
                audience: CONTROLLER_AUDIENCE.to_owned(),
                command: EVENT_COMMAND.to_owned(),
                household_id: self.client.household_id(),
                gateway_id: self.client.gateway_id(),
                kind: EVENT_KIND.to_owned(),
                schema_version: self.schema_version,
                batch_id,
                events: batch.clone(),
            };
            let mut delay = self.backoff;
            let mut outcome = None;
            for attempt in 0..MAX_ATTEMPTS {
                match self.client.send(&body).await {
                    Ok(_ack) => {
                        *self
                            .last_accepted_at
                            .lock()
                            .unwrap_or_else(|p| p.into_inner()) = Some(Utc::now());
                        outcome = Some(true);
                        break;
                    }
                    Err(EventError::AuthDenied) => {
                        outcome = Some(false);
                        break;
                    }
                    // 429 and 5xx (including 503) are transient and get the
                    // one bounded retry; all other 4xx are terminal.
                    Err(EventError::HttpStatus(code)) if code == 429 || code >= 500 => {
                        if attempt + 1 >= MAX_ATTEMPTS {
                            break;
                        }
                        tokio::select! {
                            _ = self.cancel.cancelled() => {
                                for rest in pending.drain(..).rev() {
                                    self.queue.reinstate(rest);
                                }
                                return;
                            }
                            _ = tokio::time::sleep(delay) => {}
                        }
                        delay = delay
                            .checked_mul(2)
                            .unwrap_or(self.max_backoff)
                            .min(self.max_backoff);
                    }
                    Err(EventError::HttpStatus(_)) => {
                        outcome = Some(false);
                        break;
                    }
                    Err(EventError::Integrity(_))
                    | Err(EventError::Malformed)
                    | Err(EventError::BodyTooLarge)
                    | Err(EventError::LimitExceeded) => {
                        outcome = Some(false);
                        break;
                    }
                    Err(_) if attempt + 1 < MAX_ATTEMPTS => {
                        tokio::select! {
                            _ = self.cancel.cancelled() => {
                                for rest in pending.drain(..).rev() {
                                    self.queue.reinstate(rest);
                                }
                                return;
                            }
                            _ = tokio::time::sleep(delay) => {}
                        }
                        delay = delay
                            .checked_mul(2)
                            .unwrap_or(self.max_backoff)
                            .min(self.max_backoff);
                    }
                    Err(_) => break,
                }
            }
            match outcome {
                Some(true) => self.queue.note_sent(batch.len() as u64),
                Some(false) => self.queue.note_rejected(),
                None => {
                    // One retry was spent; the batch is truly dropped and the
                    // counter says so. It is not left in the queue under a
                    // different label.
                    self.queue.note_dropped();
                }
            }
            pending.remove(0);
            if self.cancel.is_cancelled() {
                for rest in pending.drain(..).rev() {
                    self.queue.reinstate(rest);
                }
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn event(id: u32, name: &str) -> DnsEventDto {
        DnsEventDto {
            event_id: Uuid::from_u128(id as u128),
            observed_at: Utc.timestamp_opt(1_700_000_000, 0).unwrap(),
            device_id: None,
            name: Some(name.to_owned()),
            query_type: Some("A".to_owned()),
            protocol: "udp".to_owned(),
            allow: Some(true),
            reason_code: "policy".to_owned(),
            policy_revision: Some(1),
            applied_rule: None,
            upstream: None,
            cache_state: "unknown".to_owned(),
            flags: Some(FlagsDto {
                rd: true,
                cd: false,
                ra: false,
                ad: false,
            }),
            filter_blocked: false,
            filter_source_id: None,
            filter_source_kind: None,
            denied_alias_target: None,
            correlation_id: None,
            client_addr: None,
            response_rcode: None,
            response_outcome: None,
            response_error: None,
        }
    }

    // Private transport injection isolates retry/cancellation behavior. The
    // production constructor still requires verified HTTPS, tested elsewhere.
    async fn cancel_multibatch_after_failure(http_failure: bool) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let requested = Arc::new(tokio::sync::Notify::new());
        let notify = Arc::clone(&requested);
        let collector = tokio::spawn(async move {
            if http_failure {
                let app = axum::Router::new().route(
                    "/",
                    axum::routing::post(move |_: axum::body::Bytes| {
                        let notify = Arc::clone(&notify);
                        async move {
                            notify.notify_one();
                            axum::http::StatusCode::SERVICE_UNAVAILABLE
                        }
                    }),
                );
                axum::serve(listener, app).await.unwrap();
            } else {
                let (stream, _) = listener.accept().await.unwrap();
                notify.notify_one();
                drop(stream);
            }
        });
        let queue = Arc::new(EventQueue::new(256));
        let long_name = format!(
            "{}.{}.{}.{}",
            "a".repeat(63),
            "b".repeat(63),
            "c".repeat(63),
            "d".repeat(61)
        );
        for id in 1..=256 {
            let mut e = event(id, &long_name);
            e.applied_rule = Some("r".repeat(200));
            e.reason_code = "r".repeat(64);
            e.denied_alias_target = Some(long_name.clone());
            e.filter_source_id = Some("s".repeat(64));
            assert!(queue.push(e));
        }
        let expected = queue
            .entries
            .lock()
            .unwrap()
            .iter()
            .map(|e| e.event_id)
            .collect::<Vec<_>>();
        let batches = build_batches(queue.entries.lock().unwrap().iter().cloned().collect(), 256);
        assert!(batches.len() > 1, "must exercise byte-budget splitting");
        let client = Arc::new(EventClient {
            http: Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(2))
                .build()
                .unwrap(),
            url: Url::parse(&format!("http://{address}/")).unwrap(),
            credential: ServiceCredential::fixture("test-only"),
            household_id: Uuid::new_v4(),
            gateway_id: Uuid::new_v4(),
            max_response_bytes: 1024,
            status_url: Url::parse("http://localhost/events/status").unwrap(),
        });
        let worker = Arc::new(EventWorker {
            queue: Arc::clone(&queue),
            client,
            max_batch: 256,
            schema_version: DEFAULT_SCHEMA_VERSION,
            boot_id: Uuid::new_v4(),
            last_accepted_at: Mutex::new(None),
            flush_interval: Duration::from_secs(60),
            backoff: Duration::from_secs(30),
            max_backoff: Duration::from_secs(30),
            cancel: CancellationToken::new(),
            task: Mutex::new(None),
            renew_credential: false,
            last_renewal: Mutex::new(None),
        });
        worker.start();
        tokio::time::timeout(Duration::from_secs(5), requested.notified())
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), worker.shutdown())
            .await
            .unwrap();
        let restored = queue
            .drain(256)
            .iter()
            .map(|e| e.event_id)
            .collect::<Vec<_>>();
        assert_eq!(
            restored, expected,
            "all drained batches must return in FIFO order"
        );
        assert_eq!(worker.metrics().restored_on_shutdown, batches.len() as u64);
        assert_eq!(worker.metrics().lost_queue, 0);
        assert_eq!(worker.metrics().dropped_retry, 0);
        collector.abort();
        let _ = collector.await;
    }

    #[tokio::test]
    async fn cancellation_restores_every_batch_after_http_retry() {
        cancel_multibatch_after_failure(true).await;
    }

    #[tokio::test]
    async fn cancellation_restores_every_batch_after_transport_retry() {
        cancel_multibatch_after_failure(false).await;
    }

    #[test]
    fn queue_drops_newest_and_counts_loss() {
        let queue = EventQueue::new(2);
        assert!(queue.push(event(1, "a.test")));
        assert!(queue.push(event(2, "b.test")));
        assert!(!queue.push(event(3, "c.test")));
        let drained = queue.drain(2);
        assert_eq!(drained.len(), 2);
        assert_eq!(drained[0].name.as_deref(), Some("a.test"));
        assert_eq!(drained[1].name.as_deref(), Some("b.test"));
        assert_eq!(queue.metrics().lost_queue, 1);
        assert_eq!(queue.metrics().emitted, 3);
    }

    #[test]
    fn reinstate_preserves_id_order_and_does_not_lose_concurrent_push() {
        let queue = EventQueue::new(4);
        queue.push(event(1, "a.test"));
        queue.push(event(2, "b.test"));
        let batch = queue.drain(2);
        queue.push(event(3, "c.test"));
        queue.reinstate(batch);
        let all = queue.drain(4);
        assert_eq!(
            all.iter()
                .map(|e| e.name.as_deref().unwrap_or(""))
                .collect::<Vec<_>>(),
            vec!["a.test", "b.test", "c.test"]
        );
        assert_eq!(queue.metrics().restored_on_shutdown, 1);
    }

    #[test]
    fn final_decision_drops_bad_names_and_rr_without_fabrication() {
        let base = FinalDecision {
            event_id: Uuid::from_u128(9),
            observed_at: Utc.timestamp_opt(1_700_000_000, 0).unwrap(),
            device_id: None,
            name: "Example.COM.".to_owned(),
            query_type: "A".to_owned(),
            protocol: "udp".to_owned(),
            allow: Some(true),
            reason_code: "policy".to_owned(),
            policy_revision: Some(4),
            applied_rule: None,
            filter_blocked: false,
            filter_source_id: None,
            filter_source_kind: None,
            denied_alias_target: None,
            flags: FlagsDto::default(),
            client_addr: None,
            response_rcode: None,
            response_outcome: None,
            response_error: None,
        };
        let good = base.clone().into_event().unwrap();
        assert_eq!(good.name.as_deref(), Some("example.com"));
        assert_eq!(good.cache_state, "unknown");
        assert!(good.upstream.is_none());
        assert!(base.clone().into_event().is_ok());
        assert_eq!(
            FinalDecision {
                name: ".".to_owned(),
                ..base.clone()
            }
            .into_event()
            .unwrap_err(),
            InvalidEvent::RootOrEmptyName
        );
        assert_eq!(
            FinalDecision {
                name: "https://x".to_owned(),
                ..base.clone()
            }
            .into_event()
            .unwrap_err(),
            InvalidEvent::RootOrEmptyName
        );
        assert_eq!(
            FinalDecision {
                query_type: "SSHFP".to_owned(),
                ..base.clone()
            }
            .into_event()
            .unwrap_err(),
            InvalidEvent::UnsupportedQueryType
        );
    }

    #[test]
    fn shared_report_fixture_parses_with_unknown_cache_state() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/network-contracts/dns-events/report.json"
        ))
        .unwrap();
        let batch: EventBatchBody = serde_json::from_value(fixture.clone()).unwrap();
        assert_eq!(batch.events[0].cache_state, "unknown");
        assert_eq!(batch.events[0].upstream, None);
        // The worker omits None optionals; compare after dropping explicit
        // nulls from the shared fixture so the wire shapes stay bound.
        let mut expected = fixture;
        if let Some(events) = expected.get_mut("events").and_then(|v| v.as_array_mut()) {
            for event in events {
                if let Some(object) = event.as_object_mut() {
                    object.retain(|_, value| !value.is_null());
                }
            }
        }
        assert_eq!(serde_json::to_value(&batch).unwrap(), expected);
    }

    #[test]
    fn wire_dto_rejects_unknown_fields() {
        let raw = serde_json::json!({
            "event_id": Uuid::from_u128(1).to_string(),
            "observed_at": "2023-11-14T22:13:20Z",
            "device_id": null,
            "name": "a.test",
            "query_type": "A",
            "protocol": "udp",
            "allow": true,
            "reason_code": "policy",
            "cache_state": "unknown",
            "filter_blocked": false,
            "surprise": 1
        });
        assert!(serde_json::from_value::<DnsEventDto>(raw).is_err());
    }

    #[test]
    fn options_require_bare_https_and_bounded_scopes() {
        let base = |origin: &str| OptionsFile {
            origin: origin.into(),
            unix_socket_file: None,
            ca_pem_path: None,
            credential_file: "/tmp/cred".into(),
            household_id: "11111111-2222-3333-4444-555555555555".into(),
            gateway_id: "22222222-3333-4444-5555-666666666666".into(),
            extended_visibility: false,
            renew_credential: false,
            flush_interval_secs: 5,
            max_batch: 256,
            request_timeout_secs: 10,
            max_response_bytes: default_response(),
            queue_capacity: 1024,
            backoff_secs: 5,
            max_backoff_secs: 60,
        };
        assert!(EventOptions::from_file(base("http://127.0.0.1:8080")).is_err());
        assert!(EventOptions::from_file(base("https://127.0.0.1:8443/path")).is_err());
        assert!(EventOptions::from_file(base("https://user@127.0.0.1:8443")).is_err());
        assert!(EventOptions::from_file(base("https://127.0.0.1:8443?q=1")).is_err());
        let mut bad = base("https://localhost:8443");
        bad.max_batch = 257;
        assert!(EventOptions::from_file(bad).is_err());
        assert!(EventOptions::from_file(base("https://localhost:8443")).is_ok());
    }

    #[test]
    fn batches_respect_count_and_byte_bounds() {
        let events: Vec<_> = (0..600).map(|i| event(i, "a.test")).collect();
        let batches = build_batches(events, MAX_EVENTS_PER_BATCH);
        assert_eq!(batches.len(), 3);
        assert!(batches.iter().all(|b| b.len() <= MAX_EVENTS_PER_BATCH));
        for batch in &batches {
            let bytes = serde_json::to_vec(&EventBatchBody {
                audience: CONTROLLER_AUDIENCE.to_owned(),
                command: EVENT_COMMAND.to_owned(),
                household_id: Uuid::nil(),
                gateway_id: Uuid::nil(),
                kind: EVENT_KIND.to_owned(),
                schema_version: DEFAULT_SCHEMA_VERSION,
                batch_id: Uuid::nil(),
                events: batch.clone(),
            })
            .unwrap();
            assert!(bytes.len() <= MAX_REQUEST_BYTES);
        }
    }

    #[test]
    fn v1_wire_stays_byte_identical() {
        let batch = EventBatchBody {
            audience: CONTROLLER_AUDIENCE.to_owned(),
            command: EVENT_COMMAND.to_owned(),
            household_id: Uuid::nil(),
            gateway_id: Uuid::nil(),
            kind: EVENT_KIND.to_owned(),
            schema_version: DEFAULT_SCHEMA_VERSION,
            batch_id: Uuid::nil(),
            events: vec![event(1, "a.test")],
        };
        let value = serde_json::to_value(&batch).unwrap();
        assert!(!value.as_object().unwrap().contains_key("schema_version"));
        let event_value = &value["events"][0];
        for key in [
            "client_addr",
            "response_rcode",
            "response_outcome",
            "response_error",
        ] {
            assert!(!event_value.as_object().unwrap().contains_key(key), "{key}");
        }
        assert_eq!(event_value["name"], "a.test");
        assert_eq!(event_value["allow"], true);
    }

    #[test]
    fn v2_withheld_event_nulls_identity_without_losing_actual_facts() {
        let mut decision = FinalDecision::withheld("badvers", "2001:db8::9".parse().unwrap());
        decision.protocol = "udp".to_owned();
        decision.record_response(16, "denied");
        let event = decision.into_event().unwrap();
        assert_eq!(event.name, None);
        assert_eq!(event.query_type, None);
        assert_eq!(event.allow, None);
        assert_eq!(event.reason_code, "badvers");
        assert_eq!(event.client_addr.as_deref(), Some("2001:db8::9"));
        assert_eq!(event.response_rcode, Some(16));
        assert_eq!(event.response_outcome.as_deref(), Some("denied"));
        assert_eq!(event.response_error, None);

        let mut failed = FinalDecision::withheld("admission_full", "127.0.0.2".parse().unwrap());
        failed.record_failure("send_failed", "send_failed");
        let failed = failed.into_event().unwrap();
        assert_eq!(failed.allow, None);
        assert_eq!(failed.response_rcode, None);
        assert_eq!(failed.response_outcome.as_deref(), Some("send_failed"));
        assert_eq!(failed.response_error.as_deref(), Some("send_failed"));
    }

    #[test]
    fn protocol_label_reports_the_faithful_transport() {
        assert_eq!(protocol_label(Protocol::Udp), "udp");
        assert_eq!(protocol_label(Protocol::Tcp), "tcp");
        assert_eq!(protocol_label(Protocol::Tls), "dot");
        assert_eq!(protocol_label(Protocol::Https), "doh");
        assert_eq!(protocol_label(Protocol::Quic), "doq");
    }

    #[test]
    fn coverage_counters_count_without_pii() {
        let queue = EventQueue::new(4);
        queue.note_nonce_excluded();
        queue.note_malformed();
        queue.note_non_query();
        queue.note_badvers();
        queue.note_admission_denied();
        queue.note_response_failure();
        let metrics = queue.metrics();
        assert_eq!(metrics.nonce_excluded, 1);
        assert_eq!(metrics.malformed, 1);
        assert_eq!(metrics.non_query, 1);
        assert_eq!(metrics.badvers, 1);
        assert_eq!(metrics.admission_denied, 1);
        assert_eq!(metrics.response_failures, 1);
        assert!(!queue.extended_visibility());
    }

    #[test]
    fn reporter_counter_conversion_saturates_without_wrapping() {
        let mut saturated = false;
        assert_eq!(report_counter(7, &mut saturated), 7);
        assert!(!saturated);
        assert_eq!(
            report_counter(u64::MAX, &mut saturated),
            MAX_REPORT_COUNTER as u32
        );
        assert!(saturated);

        let counter = AtomicU64::new(u64::MAX - 1);
        saturating_add(&counter, 10);
        assert_eq!(counter.load(Ordering::Relaxed), u64::MAX);
    }
}
