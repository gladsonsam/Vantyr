//! Closed wire shapes for controlled-query verification.
//!
//! The server owns every authority, expiry, revision and proof field. The raw
//! proof exists only in the single worker delivery and in the caller's TXT
//! answer; only its digest is persisted. No secret, nonce or qname may appear
//! in a status view, log or `Debug` output.

use std::fmt;

use chrono::{DateTime, Utc};
use rand::Rng;
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use uuid::Uuid;

use super::dns_endpoint_dto::Transport;
use super::gateway_auth;
use crate::error::{ApiError, ApiResult};

pub const MAX_CHALLENGES: usize = 8;
pub const CHALLENGE_TTL_SECS: i64 = 60;
pub const VERIFICATION_TTL_SECS: i64 = 60;
pub const PROOF_HEX_LEN: usize = 64;
pub const QNAME_SUFFIX: &str = ".vantyr-check.invalid";
pub const SCOPE: &str = "controlled_query";

fn bad(message: &'static str) -> ApiError {
    ApiError::bad_request(message)
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// 32 random bytes rendered as two 32-lower-hex labels under the reserved
/// suffix. The qname is a nonce, never a secret, but is still redacted in
/// `Debug` and never written to status rows.
pub fn generate_qname() -> String {
    let mut raw = [0u8; 32];
    rand::rng().fill_bytes(&mut raw);
    let encoded = hex(&raw);
    format!("{}.{}{}", &encoded[..32], &encoded[32..], QNAME_SUFFIX)
}

/// The one-time 32-byte proof, generated only on first worker delivery.
pub fn generate_proof() -> String {
    let mut raw = [0u8; 32];
    rand::rng().fill_bytes(&mut raw);
    hex(&raw)
}

pub fn hash_proof(proof: &str) -> String {
    crate::auth::secrets::sha256_hex_bytes(proof.as_bytes())
}

/// Fixed-width constant-time comparison against the stored digest.
pub fn proof_matches(proof: &str, stored_hash: &str) -> bool {
    if stored_hash.len() != PROOF_HEX_LEN {
        return false;
    }
    hash_proof(proof)
        .as_bytes()
        .ct_eq(stored_hash.as_bytes())
        .into()
}

pub fn is_proof_hex(raw: &str) -> bool {
    raw.len() == PROOF_HEX_LEN
        && raw
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Strict qname shape check, used when validating a supplied answer name.
#[cfg(test)]
pub fn is_qname(raw: &str) -> bool {
    let parts: Vec<&str> = raw.split('.').collect();
    parts.len() == 4
        && parts[0].len() == 32
        && parts[1].len() == 32
        && parts[0]
            .bytes()
            .chain(parts[1].bytes())
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && parts[2] == "vantyr-check"
        && parts[3] == "invalid"
}

/// `POST /worker/network/dns/verification/read`.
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

/// One undelivered challenge. `proof` is present only in this worker pull.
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
            .field("qname", &"<redacted>")
            .field("proof", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

#[derive(Debug, Serialize)]
pub struct ChallengeReadResponse {
    pub server_time: DateTime<Utc>,
    pub challenges: Vec<WorkerChallenge>,
}

/// Admin issue body. The server owns expiry, origin, authority and proof.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssueChallengeBody {
    pub report_id: Uuid,
    pub origin_session_id: Uuid,
    pub transport: Transport,
}

/// Issue response: the nonce qname is returned, never the secret proof.
#[derive(Clone, Eq, PartialEq, Serialize)]
pub struct IssueChallengeResponse {
    pub challenge_id: Uuid,
    pub qname: String,
    pub transport: Transport,
    pub expires_at: DateTime<Utc>,
    pub scope: &'static str,
}

impl fmt::Debug for IssueChallengeResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IssueChallengeResponse")
            .field("challenge_id", &self.challenge_id)
            .field("qname", &"<redacted>")
            .field("transport", &self.transport)
            .field("expires_at", &self.expires_at)
            .field("scope", &self.scope)
            .finish()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompleteChallengeBody {
    pub proof: String,
}

impl fmt::Debug for CompleteChallengeBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompleteChallengeBody")
            .field("proof", &"<redacted>")
            .finish()
    }
}

#[derive(Debug, Serialize)]
pub struct CompleteChallengeResponse {
    pub challenge_id: Uuid,
    pub report_id: Uuid,
    pub transport: Transport,
    pub completed_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub scope: &'static str,
}

/// Bounded, authenticated status marker. It intentionally carries no qname,
/// nonce, proof, device/person reference or enforcement badge.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct VerificationStatusView {
    pub challenge_id: Uuid,
    pub report_id: Uuid,
    pub transport: Transport,
    pub completed_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub scope: &'static str,
}

impl VerificationStatusView {
    pub fn from_row(row: super::dns_verification_db::VerificationRow) -> ApiResult<Self> {
        Ok(Self {
            challenge_id: row.challenge_id,
            report_id: row.report_id,
            transport: Transport::parse(&row.transport)
                .ok_or_else(|| ApiError::conflict("stored verification transport is invalid"))?,
            completed_at: row.completed_at,
            expires_at: row.expires_at,
            scope: SCOPE,
        })
    }
}

// ─── Validation ──────────────────────────────────────────────────────────────

pub fn validate_read_body(body: &ChallengeReadBody) -> ApiResult<()> {
    if body.audience != gateway_auth::AUDIENCE
        || body.command != gateway_auth::COMMAND_READ_DNS_MANAGEMENT
        || body.kind != "dns"
    {
        return Err(bad("invalid worker verification read envelope"));
    }
    if body.household_id.is_nil()
        || body.gateway_id.is_nil()
        || body.boot_id.is_nil()
        || body.report_id.is_nil()
    {
        return Err(bad("verification read coordinate is nil"));
    }
    Ok(())
}

pub fn validate_issue_body(body: &IssueChallengeBody) -> ApiResult<()> {
    if body.report_id.is_nil() || body.origin_session_id.is_nil() {
        return Err(bad("issue challenge coordinate is nil"));
    }
    Ok(())
}

pub fn validate_complete_body(body: &CompleteChallengeBody) -> ApiResult<()> {
    if !is_proof_hex(&body.proof) {
        return Err(bad("proof must be 64 lowercase hex chars"));
    }
    Ok(())
}
