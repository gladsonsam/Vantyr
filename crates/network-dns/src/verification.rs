//! Bounded, exact-nonce TXT challenge registry and its worker-side wire DTOs.
//!
//! The registry starts EMPTY, is filled only by an authenticated pull through
//! the verified `ManagementClient`, holds at most eight entries and never
//! persists a challenge in the DNS bundle. Only an exact, active TXT question
//! on the transport named at issue time is answered; every other name falls
//! through to normal policy and upstream handling. Nothing here proves an OS
//! path, a person, a device installation or universal traffic coverage: a
//! separate authenticated caller performs the controlled query and submits the
//! proof over admin HTTPS. A compromised worker or caller can forge it.
//!
//! Secrets are one-delivery. The raw proof is redacted from every `Debug` impl
//! and is never written to a status, log or durable row.

use std::fmt;
use std::net::SocketAddr;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use hickory_resolver::config::{ConnectionConfig, NameServerConfig, ResolverOpts};
use hickory_resolver::net::runtime::TokioRuntimeProvider;
use hickory_resolver::net::xfer::{DnsHandle, FirstAnswer};
use hickory_resolver::proto::op::{DnsRequestOptions, Query};
use hickory_resolver::proto::rr::{DNSClass, Name, RData, RecordType};
use hickory_resolver::{NameServerPool, PoolContext, TlsConfig};
use serde::{Deserialize, Serialize};
use tokio::time::Instant as MonotonicInstant;
use uuid::Uuid;

use crate::endpoint::Transport;
use crate::management::COMMAND_READ;
use crate::management_dto::is_digest;

pub const VERIFICATION_READ_PATH: &str = "/worker/network/dns/verification/read";
pub const VERIFICATION_READ_COMMAND: &str = COMMAND_READ;
pub const VERIFICATION_KIND: &str = "dns";
/// Hard ceiling on concurrently installed challenges per household/gateway.
pub const MAX_CHALLENGES: usize = 8;
/// UTC expiry and the monotonic fallback are both capped at 60s; the monotonic
/// bound prevents a wall-clock rollback from extending a challenge.
pub const MAX_CHALLENGE_LIFETIME: Duration = Duration::from_secs(60);
pub const MAX_SERVER_TIME_AGE: Duration = Duration::from_secs(60);
pub const MAX_SERVER_TIME_FUTURE: Duration = Duration::from_secs(5);
pub const PROOF_HEX_LEN: usize = 64;
pub const NONCE_LABEL_HEX_LEN: usize = 32;
pub const CHECK_ZONE: &str = "vantyr-check.invalid";

/// The worker's authenticated pull body. No secret, nonce or proof is sent on
/// the request; the same live credential identity as the endpoint receipt is
/// the only delivery channel for the proof.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChallengeReadBody {
    pub audience: String,
    pub command: String,
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub kind: String,
    pub boot_id: Uuid,
    pub report_id: Uuid,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChallengeReadResponse {
    pub server_time: DateTime<Utc>,
    pub challenges: Vec<WorkerChallenge>,
}

/// Delivery DTO. `Debug` is custom so neither the secret proof nor the private
/// nonce name can reach a log, a status line or an error message.
#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerChallenge {
    pub challenge_id: Uuid,
    pub boot_id: Uuid,
    pub report_id: Uuid,
    pub transport: Transport,
    pub policy_revision: u64,
    pub policy_published_at: DateTime<Utc>,
    pub policy_sha256: String,
    pub qname: String,
    pub proof: String,
    pub expires_at: DateTime<Utc>,
}

impl fmt::Debug for WorkerChallenge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkerChallenge")
            .field("challenge_id", &self.challenge_id)
            .field("boot_id", &self.boot_id)
            .field("report_id", &self.report_id)
            .field("transport", &self.transport)
            .field("policy_revision", &self.policy_revision)
            .field("policy_published_at", &self.policy_published_at)
            .field("policy_sha256", &self.policy_sha256)
            .field("qname", &"[REDACTED]")
            .field("proof", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VerificationError {
    Malformed(&'static str),
    Integrity(String),
    Transport,
    Expired,
    Limit,
    NoReceipt,
    Conflict(String),
    /// A verified management transport failure is carried as text so no
    /// credential or secret is ever embedded in an error value.
    Management(String),
}

impl fmt::Display for VerificationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(part) => write!(f, "challenge field {part} is malformed"),
            Self::Integrity(detail) => write!(f, "challenge binding failure: {detail}"),
            Self::Transport => write!(f, "challenge management transport failed"),
            Self::Expired => write!(f, "challenge or report receipt is expired"),
            Self::Limit => write!(f, "challenge registry is full"),
            Self::NoReceipt => write!(f, "no live endpoint report receipt is available"),
            Self::Conflict(detail) => write!(f, "challenge conflict: {detail}"),
            Self::Management(detail) => write!(f, "challenge management failure: {detail}"),
        }
    }
}

impl std::error::Error for VerificationError {}

impl From<crate::endpoint::EndpointError> for VerificationError {
    fn from(error: crate::endpoint::EndpointError) -> Self {
        Self::Integrity(error.to_string())
    }
}

/// Exact identity a delivered challenge must match. Derived only from this
/// worker's own report and current full snapshot, never from caller input.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PolicyBinding {
    pub boot_id: Uuid,
    pub report_id: Uuid,
    pub policy_revision: u64,
    pub policy_published_at: DateTime<Utc>,
    pub policy_sha256: String,
    pub receipt_expires_at: DateTime<Utc>,
}

/// The live policy coordinates rechecked before every answer. A snapshot swap
/// changes these, so a challenge installed against an older snapshot stops
/// answering without any explicit revoke step.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LiveIdentity {
    pub policy_revision: u64,
    pub policy_published_at: DateTime<Utc>,
    pub policy_sha256: String,
}

/// An owned, lock-free copy handed to the query path. `Debug` is redacted.
#[derive(Clone)]
pub struct ChallengeCandidate {
    pub challenge_id: Uuid,
    pub qname: String,
    pub proof: String,
    pub transport: Transport,
    pub policy_revision: u64,
    pub policy_published_at: DateTime<Utc>,
    pub policy_sha256: String,
    pub receipt_expires_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    deadline: MonotonicInstant,
}

impl fmt::Debug for ChallengeCandidate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChallengeCandidate")
            .field("challenge_id", &self.challenge_id)
            .field("transport", &self.transport)
            .field("policy_revision", &self.policy_revision)
            .field("expired", &(MonotonicInstant::now() >= self.deadline))
            .finish()
    }
}

impl ChallengeCandidate {
    /// Current snapshot identity AND both clocks must still agree. The
    /// monotonic deadline is authoritative for "still live" so a UTC rollback
    /// cannot extend a challenge.
    pub fn matches(&self, live: &LiveIdentity, now: DateTime<Utc>) -> bool {
        MonotonicInstant::now() < self.deadline
            && now < self.expires_at
            && now < self.receipt_expires_at
            && self.policy_revision == live.policy_revision
            && self.policy_published_at == live.policy_published_at
            && self.policy_sha256 == live.policy_sha256
    }

    fn from_validated(
        challenge: &WorkerChallenge,
        binding: &PolicyBinding,
        deadline: MonotonicInstant,
    ) -> Self {
        Self {
            challenge_id: challenge.challenge_id,
            qname: normalize_qname(&challenge.qname),
            proof: challenge.proof.clone(),
            transport: challenge.transport,
            policy_revision: challenge.policy_revision,
            policy_published_at: challenge.policy_published_at,
            policy_sha256: challenge.policy_sha256.clone(),
            receipt_expires_at: binding.receipt_expires_at,
            expires_at: challenge.expires_at,
            deadline,
        }
    }
}

fn is_lower_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Accept both a fully qualified and a non-final-dot spelling, but nothing
/// else. The two nonce labels are exactly 32 lowercase hex digits each, under
/// the fixed invalid TLD. This is a private canary name, not a real zone.
fn normalize_qname(raw: &str) -> String {
    let trimmed = raw.strip_suffix('.').unwrap_or(raw);
    let mut parts = trimmed.split('.');
    let first = parts.next().unwrap_or("");
    let second = parts.next().unwrap_or("");
    let third = parts.next().unwrap_or("");
    let fourth = parts.next().unwrap_or("");
    let shape = parts.next().is_none()
        && fourth == "invalid"
        && third == "vantyr-check"
        && CHECK_ZONE == "vantyr-check.invalid"
        && is_lower_hex(first, NONCE_LABEL_HEX_LEN)
        && is_lower_hex(second, NONCE_LABEL_HEX_LEN);
    if shape {
        format!("{first}.{second}.{CHECK_ZONE}.")
    } else {
        String::new()
    }
}

/// Recognize only the private two-label nonce namespace. Even an unknown or
/// expired nonce is kept out of ordinary policy/debug/event/upstream paths.
pub(crate) fn is_controlled_qname(raw: &str) -> bool {
    !normalize_qname(raw).is_empty()
}

/// Shape-only checks usable before a binding exists (at authenticated read).
/// Never logs or persists the redacted fields.
pub fn validate_delivery_shape(challenge: &WorkerChallenge) -> Result<(), VerificationError> {
    if challenge.challenge_id.is_nil()
        || challenge.boot_id.is_nil()
        || challenge.report_id.is_nil()
        || challenge.policy_revision == 0
        || !is_digest(&challenge.policy_sha256)
        || normalize_qname(&challenge.qname).is_empty()
        || !is_lower_hex(&challenge.proof, PROOF_HEX_LEN)
    {
        return Err(VerificationError::Malformed("challenge delivery"));
    }
    Ok(())
}

/// Full structural, binding and time validation of one delivered challenge.
/// No raw proof is accepted without an exact boot/report/policy match.
pub fn validate_worker_challenge(
    challenge: &WorkerChallenge,
    binding: &PolicyBinding,
    now: DateTime<Utc>,
    server_time: DateTime<Utc>,
) -> Result<MonotonicInstant, VerificationError> {
    validate_delivery_shape(challenge)?;
    if binding.boot_id.is_nil() || binding.report_id.is_nil() {
        return Err(VerificationError::NoReceipt);
    }
    if challenge.boot_id != binding.boot_id || challenge.report_id != binding.report_id {
        return Err(VerificationError::Integrity(
            "challenge names another boot or report".into(),
        ));
    }
    if challenge.policy_revision != binding.policy_revision
        || challenge.policy_published_at != binding.policy_published_at
        || challenge.policy_sha256 != binding.policy_sha256
    {
        return Err(VerificationError::Integrity(
            "challenge policy coordinates differ from the current full policy".into(),
        ));
    }
    if now - server_time > chrono::Duration::seconds(MAX_SERVER_TIME_AGE.as_secs() as i64)
        || server_time - now > chrono::Duration::seconds(MAX_SERVER_TIME_FUTURE.as_secs() as i64)
    {
        return Err(VerificationError::Expired);
    }
    if challenge.expires_at <= now
        || challenge.expires_at <= server_time
        || challenge.expires_at - now
            > chrono::Duration::seconds(MAX_CHALLENGE_LIFETIME.as_secs() as i64)
        || challenge.expires_at - server_time
            > chrono::Duration::seconds(MAX_CHALLENGE_LIFETIME.as_secs() as i64)
        || challenge.expires_at > binding.receipt_expires_at
    {
        return Err(VerificationError::Expired);
    }
    let remaining = (challenge.expires_at - now)
        .to_std()
        .map_err(|_| VerificationError::Expired)?
        .min(MAX_CHALLENGE_LIFETIME);
    Ok(MonotonicInstant::now() + remaining)
}

/// In-memory, bounded challenge registry. Empty by default; installation is a
/// fully validated low-level operation, and the only production caller is the
/// authenticated management pull.
#[derive(Clone, Default)]
pub struct ChallengeRegistry {
    binding: Option<PolicyBinding>,
    entries: Vec<ChallengeCandidate>,
}

impl ChallengeRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Explicit low-level validated installation. The caller supplies the
    /// binding it obtained from its own report; the challenge is still checked
    /// against it in full (shape, policy, boot/report, clocks) here. The raw
    /// proof is copied into memory only, never persisted.
    pub fn install(
        &mut self,
        binding: &PolicyBinding,
        challenge: &WorkerChallenge,
        now: DateTime<Utc>,
        server_time: DateTime<Utc>,
    ) -> Result<(), VerificationError> {
        if binding.receipt_expires_at <= now {
            return Err(VerificationError::Expired);
        }
        let deadline = validate_worker_challenge(challenge, binding, now, server_time)?;
        // A changed report identity invalidates every challenge installed under
        // the previous one; an identical identity may keep them.
        if self.binding.as_ref().is_some_and(|current| {
            current.boot_id != binding.boot_id
                || current.report_id != binding.report_id
                || current.policy_revision != binding.policy_revision
                || current.policy_published_at != binding.policy_published_at
                || current.policy_sha256 != binding.policy_sha256
        }) {
            self.entries.clear();
        }
        self.binding = Some(binding.clone());
        self.entries
            .retain(|entry| MonotonicInstant::now() < entry.deadline && now < entry.expires_at);
        if self
            .entries
            .iter()
            .any(|entry| entry.challenge_id == challenge.challenge_id)
        {
            return Err(VerificationError::Conflict("challenge replay".into()));
        }
        if self.entries.len() >= MAX_CHALLENGES {
            return Err(VerificationError::Limit);
        }
        self.entries.push(ChallengeCandidate::from_validated(
            challenge, binding, deadline,
        ));
        Ok(())
    }

    /// Return an owned candidate only for an exact registered name on the
    /// selected real transport. A name registered on another transport, an
    /// unknown name or an expired entry yields no candidate; the query handler
    /// still recognizes the private nonce namespace and refuses it locally
    /// rather than exporting it to policy, events or an upstream.
    pub fn candidate(
        &self,
        qname: &str,
        transport: Transport,
        now: DateTime<Utc>,
    ) -> Option<ChallengeCandidate> {
        let needle = normalize_qname(qname);
        if needle.is_empty() {
            return None;
        }
        self.entries.iter().find_map(|entry| {
            (entry.qname == needle
                && entry.transport == transport
                && MonotonicInstant::now() < entry.deadline
                && now < entry.expires_at
                && now < entry.receipt_expires_at)
                .then(|| entry.clone())
        })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn binding(&self) -> Option<&PolicyBinding> {
        self.binding.as_ref()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.binding = None;
    }
}

/// Optional controlled verifier for UDP/TCP only. It builds a maintained
/// Hickory resolver pointed at an EXPLICIT target socket, with no hosts file,
/// no system configuration, one attempt and a bounded timeout. There is no raw
/// wire code, no new dependency and no encrypted-transport verifier: DoT/DoH/
/// DoQ verification by an independent client remains unavailable here.
pub async fn controlled_txt_query(
    target: SocketAddr,
    transport: Transport,
    qname: &str,
    timeout: Duration,
) -> Result<Option<String>, VerificationError> {
    let needle = normalize_qname(qname);
    if needle.is_empty() {
        return Err(VerificationError::Malformed("qname"));
    }
    let name = Name::from_str(&needle).map_err(|_| VerificationError::Malformed("qname"))?;
    if target.port() == 0
        || target.ip().is_unspecified()
        || target.ip().is_multicast()
        || timeout.is_zero()
        || timeout > Duration::from_secs(10)
    {
        return Err(VerificationError::Malformed("target or timeout"));
    }
    let mut server = match transport {
        Transport::Udp => NameServerConfig::udp(target.ip()),
        Transport::Tcp => NameServerConfig::tcp(target.ip()),
        _ => return Err(VerificationError::Transport),
    };
    let mut connection = match transport {
        Transport::Udp => ConnectionConfig::udp(),
        Transport::Tcp => ConnectionConfig::tcp(),
        _ => return Err(VerificationError::Transport),
    };
    connection.port = target.port();
    server.connections = vec![connection];
    let mut options = ResolverOpts::default();
    options.timeout = timeout;
    options.attempts = 1;
    options.cache_size = 0;
    options.edns0 = false;
    // The full resolver deliberately short-circuits .invalid names locally.
    // This exact-nonce self-test must reach the selected worker, so use the
    // maintained transport pool directly, with no search, hosts or cache layer.
    let tls = TlsConfig::new().map_err(|_| VerificationError::Transport)?;
    let pool = NameServerPool::from_config(
        [server],
        Arc::new(PoolContext::new(options, tls)),
        TokioRuntimeProvider::default(),
    );
    let mut request = DnsRequestOptions::default();
    request.use_edns = false;
    let lookup = tokio::time::timeout(
        timeout,
        pool.lookup(Query::query(name.clone(), RecordType::TXT), request)
            .first_answer(),
    )
    .await
    .map_err(|_| VerificationError::Transport)?
    .map_err(|_| VerificationError::Transport)?;
    // Accept only the exact, single, TTL-zero controlled answer. Maintained
    // resolver framing/query checks remain authoritative; no guessed codec.
    if lookup.answers.len() != 1 || !lookup.authorities.is_empty() || !lookup.additionals.is_empty()
    {
        return Err(VerificationError::Malformed("controlled answer shape"));
    }
    let record = &lookup.answers[0];
    // Hickory 0.26 `Record` exposes these as fields; `name()`/`dns_class()` are
    // methods on `RecordRef` and do not exist on the owned answer record.
    if record.name != name || record.dns_class != DNSClass::IN || record.ttl != 0 {
        return Err(VerificationError::Malformed(
            "controlled answer owner or TTL",
        ));
    }
    if let RData::TXT(text) = &record.data {
        if text.txt_data.len() == 1 {
            if let Ok(value) = std::str::from_utf8(&text.txt_data[0]) {
                if is_lower_hex(value, PROOF_HEX_LEN) {
                    return Ok(Some(value.to_owned()));
                }
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.timestamp_opt(1_700_000_000, 0).unwrap()
    }

    fn digest() -> String {
        // Keep the public policy digest distinct from the synthetic secret nonce.
        "d1".repeat(32)
    }

    fn binding() -> PolicyBinding {
        PolicyBinding {
            boot_id: Uuid::from_u128(1),
            report_id: Uuid::from_u128(2),
            policy_revision: 7,
            policy_published_at: now(),
            policy_sha256: digest(),
            receipt_expires_at: now() + Duration::from_secs(120),
        }
    }

    fn challenge() -> WorkerChallenge {
        WorkerChallenge {
            challenge_id: Uuid::from_u128(3),
            boot_id: Uuid::from_u128(1),
            report_id: Uuid::from_u128(2),
            transport: Transport::Udp,
            policy_revision: 7,
            policy_published_at: now(),
            policy_sha256: digest(),
            qname: format!("{}.{}.{}", "a".repeat(32), "b".repeat(32), CHECK_ZONE),
            proof: "c".repeat(64),
            expires_at: now() + Duration::from_secs(30),
        }
    }

    #[test]
    fn debug_never_reveals_proof_or_nonce() {
        let rendered = format!("{:?}", challenge());
        assert!(!rendered.contains(&"c".repeat(64)));
        assert!(!rendered.contains(&"a".repeat(32)));
        assert!(rendered.contains("[REDACTED]"));
    }

    #[test]
    fn install_is_bounded_and_rejects_wrong_binding_and_replay() {
        let mut registry = ChallengeRegistry::new();
        assert!(registry.is_empty());
        let binding = binding();
        let item = challenge();
        registry.install(&binding, &item, now(), now()).unwrap();
        assert_eq!(registry.len(), 1);
        assert!(registry.install(&binding, &item, now(), now()).is_err());

        let mut wrong = binding.clone();
        wrong.policy_revision += 1;
        let item = challenge();
        assert!(registry.install(&wrong, &item, now(), now()).is_err());

        // A fresh report identity invalidates old entries.
        let mut fresh = binding.clone();
        fresh.report_id = Uuid::from_u128(9);
        let mut item = challenge();
        item.report_id = fresh.report_id;
        item.challenge_id = Uuid::from_u128(10);
        registry.install(&fresh, &item, now(), now()).unwrap();
        assert_eq!(registry.len(), 1);
    }

    #[test]
    fn expired_and_wrong_transport_candidates_do_not_match() {
        let binding = binding();
        let mut registry = ChallengeRegistry::new();
        let item = challenge();
        registry.install(&binding, &item, now(), now()).unwrap();
        let later = now() + Duration::from_secs(31);
        let needle = item.qname.clone();
        assert!(registry.candidate(&needle, Transport::Udp, now()).is_some());
        assert!(registry.candidate(&needle, Transport::Tcp, now()).is_none());
        assert!(registry.candidate(&needle, Transport::Udp, later).is_none());
    }
}
