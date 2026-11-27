//! Pure proxy-control contracts. No I/O, policy evaluator, credential or listener.
//!
//! Callers must authenticate current explicit command scopes, hold the relevant
//! database locks, and supply a fresh database clock. These checks do not prove
//! that a worker stopped tasks, installed trust, or provides network coverage.

use std::collections::BTreeSet;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

/// The shared policy alias is the existing UUID type, not a new identity family.
/// Reusing it avoids adding a production dependency just for this pure module.
pub type RuntimeId = vantyr_network_policy::HouseholdId;

pub const AUDIENCE: &str = "vantyr-gateway-worker";
pub const KIND: &str = "proxy";
pub const READ_COMMAND: &str = "read_proxy_runtime";
pub const REPORT_COMMAND: &str = "report_proxy_runtime";
pub const MAX_DESIRED_BYTES: usize = 16 * 1024;
pub const MAX_READ_BYTES: usize = 4 * 1024;
pub const MAX_REPORT_BYTES: usize = 8 * 1024;
pub const MAX_INSPECTION_DEVICES: usize = 256;
pub const MAX_HISTORY_ROWS: usize = 100;
pub const MAX_RECEIPT_ROWS: usize = 100;
/// Proposed source ceilings, not measured operational defaults. No Default impl.
pub const MAX_LEASE_SECS: u32 = 30;
pub const MAX_FRESHNESS_SECS: u32 = 30;
pub const MAX_CLOCK_WINDOW_SECS: u32 = 60;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ControlError {
    InvalidBody,
    BodyTooLarge,
    NilId,
    InvalidRevision,
    InvalidSequence,
    InvalidDigest,
    InvalidBounds,
    InvalidDesired,
    InvalidInspectionScope,
    ScopeMismatch,
    InvalidEnvelope,
    DesiredExpired,
    EpochExpired,
    InvalidTime,
    ReportContention,
    StaleGeneration,
    StaleSequence,
    ReplayConflict,
    InconsistentReport,
}

impl ControlError {
    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidBody => "invalid_runtime_body",
            Self::BodyTooLarge => "runtime_body_too_large",
            Self::NilId => "invalid_runtime_id",
            Self::InvalidRevision => "invalid_runtime_revision",
            Self::InvalidSequence => "invalid_runtime_sequence",
            Self::InvalidDigest => "invalid_runtime_digest",
            Self::InvalidBounds => "invalid_runtime_bounds",
            Self::InvalidDesired => "invalid_runtime_desired",
            Self::InvalidInspectionScope => "invalid_inspection_scope",
            Self::ScopeMismatch => "runtime_scope_mismatch",
            Self::InvalidEnvelope => "invalid_runtime_envelope",
            Self::DesiredExpired => "runtime_desired_expired",
            Self::EpochExpired => "runtime_epoch_expired",
            Self::InvalidTime => "invalid_runtime_time",
            Self::ReportContention => "report_contention",
            Self::StaleGeneration => "stale_generation",
            Self::StaleSequence => "stale_sequence",
            Self::ReplayConflict => "runtime_replay_conflict",
            Self::InconsistentReport => "inconsistent_runtime_report",
        }
    }
}

fn id(value: RuntimeId) -> Result<(), ControlError> {
    if value.is_nil() {
        Err(ControlError::NilId)
    } else {
        Ok(())
    }
}

fn positive(value: i64) -> Result<(), ControlError> {
    if value > 0 {
        Ok(())
    } else {
        Err(ControlError::InvalidRevision)
    }
}

pub fn validate_digest(value: &str) -> Result<(), ControlError> {
    if value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        Ok(())
    } else {
        Err(ControlError::InvalidDigest)
    }
}

/// Server-derived current credential coordinates. Body fields never authenticate.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AuthenticatedScope {
    pub household_id: RuntimeId,
    pub gateway_id: RuntimeId,
    pub credential_id: RuntimeId,
}

impl AuthenticatedScope {
    pub fn validate(self) -> Result<(), ControlError> {
        id(self.household_id)?;
        id(self.gateway_id)?;
        id(self.credential_id)
    }

    fn matches(self, household: RuntimeId, gateway: RuntimeId) -> Result<(), ControlError> {
        self.validate()?;
        if self.household_id == household && self.gateway_id == gateway {
            Ok(())
        } else {
            Err(ControlError::ScopeMismatch)
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyRef {
    pub revision: i64,
    pub sha256: String,
}

impl PolicyRef {
    fn validate(&self) -> Result<(), ControlError> {
        positive(self.revision)?;
        validate_digest(&self.sha256)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum DesiredInspection {
    Off {},
    Managed {
        device_ids: Vec<RuntimeId>,
        expected_ca_sha256: String,
    },
}

impl DesiredInspection {
    fn validate(&self) -> Result<(), ControlError> {
        if let Self::Managed {
            device_ids,
            expected_ca_sha256,
        } = self
        {
            validate_digest(expected_ca_sha256)?;
            if device_ids.is_empty() || device_ids.len() > MAX_INSPECTION_DEVICES {
                return Err(ControlError::InvalidInspectionScope);
            }
            let mut seen = BTreeSet::new();
            for value in device_ids {
                id(*value)?;
                if !seen.insert(*value) {
                    return Err(ControlError::InvalidInspectionScope);
                }
            }
        }
        Ok(())
    }
}

/// The sole local slot is deployment-owned. It supplies no address or port.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListenerSlot {
    Primary,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesiredBody {
    pub enabled: bool,
    pub policy_ref: Option<PolicyRef>,
    pub inspection: DesiredInspection,
}

impl DesiredBody {
    pub fn validate(&self) -> Result<(), ControlError> {
        self.inspection.validate()?;
        match (&self.policy_ref, self.enabled, &self.inspection) {
            (Some(policy), true, _) => policy.validate(),
            (None, false, DesiredInspection::Off {}) => Ok(()),
            _ => Err(ControlError::InvalidDesired),
        }
    }
}

/// Initial unconfigured state must be materialized disabled at revision 1;
/// zero is not an implicit create/overwrite CAS token.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesiredRequest {
    pub expected_revision: i64,
    pub request_id: RuntimeId,
    pub desired: DesiredBody,
}

impl DesiredRequest {
    pub fn validate(&self) -> Result<(), ControlError> {
        positive(self.expected_revision)?;
        id(self.request_id)?;
        self.desired.validate()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredDesired {
    pub household_id: RuntimeId,
    pub gateway_id: RuntimeId,
    pub revision: i64,
    pub generation: RuntimeId,
    pub slot: ListenerSlot,
    pub desired: DesiredBody,
    pub desired_sha256: String,
    pub updated_at: DateTime<Utc>,
    pub valid_until: DateTime<Utc>,
}

impl StoredDesired {
    pub fn validate(
        &self,
        scope: AuthenticatedScope,
        now: DateTime<Utc>,
    ) -> Result<(), ControlError> {
        scope.matches(self.household_id, self.gateway_id)?;
        positive(self.revision)?;
        id(self.generation)?;
        validate_digest(&self.desired_sha256)?;
        self.desired.validate()?;
        if self.updated_at >= self.valid_until
            || self.updated_at > now + Duration::seconds(i64::from(MAX_CLOCK_WINDOW_SECS))
        {
            return Err(ControlError::InvalidTime);
        }
        if self.valid_until <= now {
            return Err(ControlError::DesiredExpired);
        }
        Ok(())
    }
}

/// Bounded server receipt, looked up by request ID after current admin/CSRF
/// authorization. Exact replay returns its recorded outcome, not current state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DesiredReceipt {
    pub request_id: RuntimeId,
    pub request_sha256: String,
    pub result_revision: i64,
    pub result_generation: RuntimeId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DesiredDecision {
    ExactReplay {
        revision: i64,
        generation: RuntimeId,
    },
    Unchanged,
    Replace {
        revision: i64,
    },
}

/// Classify only while holding the current desired row lock. Digests must be
/// server-computed from canonical typed request/body bytes. This function does
/// not authenticate an administrator, mint a generation or mutate a row.
pub fn decide_desired(
    request: &DesiredRequest,
    current: &StoredDesired,
    request_sha256: &str,
    body_sha256: &str,
    receipt: Option<&DesiredReceipt>,
) -> Result<DesiredDecision, ControlError> {
    request.validate()?;
    positive(current.revision)?;
    id(current.generation)?;
    validate_digest(&current.desired_sha256)?;
    validate_digest(request_sha256)?;
    validate_digest(body_sha256)?;
    if let Some(receipt) = receipt {
        id(receipt.request_id)?;
        id(receipt.result_generation)?;
        positive(receipt.result_revision)?;
        validate_digest(&receipt.request_sha256)?;
        if receipt.request_id != request.request_id || receipt.request_sha256 != request_sha256 {
            return Err(ControlError::ReplayConflict);
        }
        return Ok(DesiredDecision::ExactReplay {
            revision: receipt.result_revision,
            generation: receipt.result_generation,
        });
    }
    if request.expected_revision != current.revision {
        return Err(ControlError::InvalidRevision);
    }
    if body_sha256 == current.desired_sha256 {
        return Ok(DesiredDecision::Unchanged);
    }
    let revision = current
        .revision
        .checked_add(1)
        .ok_or(ControlError::InvalidRevision)?;
    Ok(DesiredDecision::Replace { revision })
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadRequest {
    pub audience: String,
    pub command: String,
    pub kind: String,
    pub household_id: RuntimeId,
    pub gateway_id: RuntimeId,
    pub worker_instance_id: RuntimeId,
}

fn envelope(audience: &str, command: &str, kind: &str, expected: &str) -> Result<(), ControlError> {
    if audience == AUDIENCE && command == expected && kind == KIND {
        Ok(())
    } else {
        Err(ControlError::InvalidEnvelope)
    }
}

impl ReadRequest {
    pub fn validate(&self, scope: AuthenticatedScope) -> Result<(), ControlError> {
        scope.matches(self.household_id, self.gateway_id)?;
        envelope(&self.audience, &self.command, &self.kind, READ_COMMAND)?;
        id(self.worker_instance_id)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReporterEpoch {
    pub household_id: RuntimeId,
    pub gateway_id: RuntimeId,
    pub credential_id: RuntimeId,
    pub worker_instance_id: RuntimeId,
    pub desired_generation: RuntimeId,
    pub report_epoch: RuntimeId,
    /// Start of the CURRENT lease grant, including a live renewal. It is not
    /// epoch birth or last-report receipt time. Renewal changes no report data.
    pub issued_at: DateTime<Utc>,
    pub lease_expires_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadResponse {
    pub desired: StoredDesired,
    pub epoch: ReporterEpoch,
}

impl ReadResponse {
    pub fn validate(
        &self,
        request: &ReadRequest,
        scope: AuthenticatedScope,
        now: DateTime<Utc>,
    ) -> Result<(), ControlError> {
        request.validate(scope)?;
        self.desired.validate(scope, now)?;
        self.epoch.shape()?;
        scope.matches(self.epoch.household_id, self.epoch.gateway_id)?;
        if self.epoch.credential_id != scope.credential_id
            || self.epoch.worker_instance_id != request.worker_instance_id
        {
            return Err(ControlError::ScopeMismatch);
        }
        if self.epoch.desired_generation != self.desired.generation {
            return Err(ControlError::StaleGeneration);
        }
        if self.epoch.issued_at > now
            || self.epoch.lease_expires_at <= now
            || self.epoch.lease_expires_at > self.desired.valid_until
        {
            return Err(ControlError::EpochExpired);
        }
        Ok(())
    }
}

impl ReporterEpoch {
    fn shape(&self) -> Result<(), ControlError> {
        for value in [
            self.household_id,
            self.gateway_id,
            self.credential_id,
            self.worker_instance_id,
            self.desired_generation,
            self.report_epoch,
        ] {
            id(value)?;
        }
        if self.lease_expires_at <= self.issued_at
            || self.lease_expires_at - self.issued_at > Duration::seconds(i64::from(MAX_LEASE_SECS))
        {
            return Err(ControlError::InvalidTime);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EpochDecision {
    RenewExisting,
    IssueNew,
}

/// Pure precondition only. The service must lock the one gateway epoch row and
/// authenticate current credentials before applying the decision atomically.
/// Renewal must not update last-report/received_at/freshness columns.
pub fn decide_epoch(
    request: &ReadRequest,
    scope: AuthenticatedScope,
    desired: &StoredDesired,
    current: Option<&ReporterEpoch>,
    now: DateTime<Utc>,
) -> Result<EpochDecision, ControlError> {
    request.validate(scope)?;
    desired.validate(scope, now)?;
    let Some(current) = current else {
        return Ok(EpochDecision::IssueNew);
    };
    current.shape()?;
    scope.matches(current.household_id, current.gateway_id)?;
    if current.issued_at > now {
        return Err(ControlError::InvalidTime);
    }
    if current.credential_id != scope.credential_id || current.lease_expires_at <= now {
        return Ok(EpochDecision::IssueNew);
    }
    if current.worker_instance_id != request.worker_instance_id {
        return Err(ControlError::ReportContention);
    }
    if current.desired_generation != desired.generation {
        return Ok(EpochDecision::IssueNew);
    }
    Ok(EpochDecision::RenewExisting)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportState {
    Disabled,
    Stopping,
    Starting,
    Active,
    Failed,
    ClosedStale,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportedListener {
    Stopped,
    Bound,
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReportedInspection {
    Off {},
    Active { ca_sha256: String },
    Unavailable {},
    Unknown {},
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasonCode {
    None,
    DesiredExpired,
    PolicyInvalid,
    AuthorityInvalid,
    CaMismatch,
    InspectionUnavailable,
    ListenerBindFailed,
    StopTimeout,
    StaleGeneration,
    LocalPersistenceFailed,
    ReportContention,
    InternalUnavailable,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerReport {
    pub report_id: RuntimeId,
    pub report_epoch: RuntimeId,
    pub worker_instance_id: RuntimeId,
    pub desired_generation: RuntimeId,
    pub desired_revision: i64,
    pub sequence: i64,
    pub desired_sha256: String,
    pub policy_sha256: Option<String>,
    pub state: ReportState,
    pub listener: ReportedListener,
    pub inspection: ReportedInspection,
    pub reason_code: ReasonCode,
    pub observed_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportRequest {
    pub audience: String,
    pub command: String,
    pub kind: String,
    pub household_id: RuntimeId,
    pub gateway_id: RuntimeId,
    pub report: WorkerReport,
}

/// All numbers are caller-configured reviewed limits, never implicit defaults.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TimingBounds {
    pub freshness_secs: u32,
    pub max_observation_age_secs: u32,
    pub future_skew_secs: u32,
}

impl TimingBounds {
    fn validate(self) -> Result<(), ControlError> {
        if self.freshness_secs == 0
            || self.freshness_secs > MAX_FRESHNESS_SECS
            || self.max_observation_age_secs == 0
            || self.max_observation_age_secs > MAX_CLOCK_WINDOW_SECS
            || self.future_skew_secs > MAX_CLOCK_WINDOW_SECS
        {
            Err(ControlError::InvalidBounds)
        } else {
            Ok(())
        }
    }
}

/// The caller computes this digest from the accepted typed report, not a body
/// field supplied as authority. Receipts are explicitly retention-bounded.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReportReceipt {
    pub report_id: RuntimeId,
    pub sequence: i64,
    pub payload_sha256: String,
    pub received_at: DateTime<Utc>,
    pub effective_expires_at: DateTime<Utc>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReportDecision {
    NewAssertion,
    ExactReplay,
}

/// Dates here are server receipt-time fences, not independent worker evidence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ValidatedAssertion {
    pub decision: ReportDecision,
    pub received_at: DateTime<Utc>,
    pub effective_expires_at: DateTime<Utc>,
}

/// Server-supplied inputs for validating one report. This context is not a
/// deserializable identity claim; callers still authenticate and lock authority.
pub struct ReportValidationContext<'a> {
    pub scope: AuthenticatedScope,
    pub desired: &'a StoredDesired,
    pub epoch: &'a ReporterEpoch,
    pub receipt: Option<&'a ReportReceipt>,
    pub highest_sequence: Option<i64>,
    pub payload_sha256: &'a str,
    pub authority_expires_at: DateTime<Utc>,
    pub now: DateTime<Utc>,
    pub bounds: TimingBounds,
}

pub fn validate_report(
    request: &ReportRequest,
    context: ReportValidationContext<'_>,
) -> Result<ValidatedAssertion, ControlError> {
    let ReportValidationContext {
        scope,
        desired,
        epoch,
        receipt,
        highest_sequence,
        payload_sha256,
        authority_expires_at,
        now,
        bounds,
    } = context;
    bounds.validate()?;
    scope.matches(request.household_id, request.gateway_id)?;
    envelope(
        &request.audience,
        &request.command,
        &request.kind,
        REPORT_COMMAND,
    )?;
    desired.validate(scope, now)?;
    epoch.shape()?;
    scope.matches(epoch.household_id, epoch.gateway_id)?;
    let report = &request.report;
    for value in [
        report.report_id,
        report.report_epoch,
        report.worker_instance_id,
        report.desired_generation,
    ] {
        id(value)?;
    }
    positive(report.desired_revision)?;
    if report.sequence <= 0 {
        return Err(ControlError::InvalidSequence);
    }
    validate_digest(payload_sha256)?;
    validate_digest(&report.desired_sha256)?;
    if let Some(policy) = &report.policy_sha256 {
        validate_digest(policy)?;
    }
    if let ReportedInspection::Active { ca_sha256 } = &report.inspection {
        validate_digest(ca_sha256)?;
    }
    if epoch.credential_id != scope.credential_id {
        return Err(ControlError::ScopeMismatch);
    }
    if report.report_epoch != epoch.report_epoch
        || report.worker_instance_id != epoch.worker_instance_id
        || report.desired_generation != epoch.desired_generation
        || report.desired_generation != desired.generation
        || report.desired_revision != desired.revision
        || report.desired_sha256 != desired.desired_sha256
    {
        return Err(ControlError::StaleGeneration);
    }
    if epoch.issued_at > now || epoch.lease_expires_at <= now || authority_expires_at <= now {
        return Err(ControlError::EpochExpired);
    }
    if let Some(receipt) = receipt {
        id(receipt.report_id)?;
        validate_digest(&receipt.payload_sha256)?;
        if receipt.sequence <= 0 {
            return Err(ControlError::InvalidSequence);
        }
        if receipt.report_id != report.report_id
            || receipt.sequence != report.sequence
            || receipt.payload_sha256 != payload_sha256
        {
            return Err(ControlError::ReplayConflict);
        }
        if receipt.received_at > now || receipt.effective_expires_at <= receipt.received_at {
            return Err(ControlError::InvalidTime);
        }
        // Replay returns the original receipt fences even if already stale.
        // Neither retry nor epoch renewal may freshen an old assertion.
        return Ok(ValidatedAssertion {
            decision: ReportDecision::ExactReplay,
            received_at: receipt.received_at,
            effective_expires_at: receipt.effective_expires_at,
        });
    }
    if report.observed_at > now + Duration::seconds(i64::from(bounds.future_skew_secs))
        || report.observed_at < now - Duration::seconds(i64::from(bounds.max_observation_age_secs))
    {
        return Err(ControlError::InvalidTime);
    }
    match report.state {
        ReportState::Active => {
            let policy_matches = desired
                .desired
                .policy_ref
                .as_ref()
                .is_some_and(|p| Some(&p.sha256) == report.policy_sha256.as_ref());
            let inspection_matches = match (&desired.desired.inspection, &report.inspection) {
                (DesiredInspection::Off {}, ReportedInspection::Off {}) => true,
                (
                    DesiredInspection::Managed {
                        expected_ca_sha256, ..
                    },
                    ReportedInspection::Active { ca_sha256 },
                ) => expected_ca_sha256 == ca_sha256,
                _ => false,
            };
            if !desired.desired.enabled
                || !policy_matches
                || !inspection_matches
                || report.listener != ReportedListener::Bound
                || report.reason_code != ReasonCode::None
            {
                return Err(ControlError::InconsistentReport);
            }
        }
        ReportState::Disabled => {
            if desired.desired.enabled
                || report.listener != ReportedListener::Stopped
                || !matches!(report.inspection, ReportedInspection::Off {})
                || report.policy_sha256.is_some()
                || report.reason_code != ReasonCode::None
            {
                return Err(ControlError::InconsistentReport);
            }
            // Consistency of a worker assertion is not proof of owned task joins.
        }
        ReportState::Starting if !desired.desired.enabled => {
            return Err(ControlError::InconsistentReport)
        }
        ReportState::Failed | ReportState::ClosedStale
            if report.reason_code == ReasonCode::None =>
        {
            return Err(ControlError::InconsistentReport)
        }
        _ => {}
    }
    if highest_sequence.is_some_and(|sequence| sequence <= 0) {
        return Err(ControlError::InvalidSequence);
    }
    if highest_sequence.is_some_and(|sequence| report.sequence <= sequence) {
        return Err(ControlError::StaleSequence);
    }
    let decision = ReportDecision::NewAssertion;
    let effective_expires_at = epoch
        .lease_expires_at
        .min(desired.valid_until)
        .min(authority_expires_at)
        .min(now + Duration::seconds(i64::from(bounds.freshness_secs)));
    Ok(ValidatedAssertion {
        decision,
        received_at: now,
        effective_expires_at,
    })
}

/// Call only on new receipt insertion. Exact replay must return its ORIGINAL
/// stored receipt time/expiry; never use a replay result to refresh status.
pub fn assertion_is_fresh(
    received_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> bool {
    received_at <= now && expires_at > received_at && expires_at > now
}

fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8], limit: usize) -> Result<T, ControlError> {
    if bytes.len() > limit {
        return Err(ControlError::BodyTooLarge);
    }
    serde_json::from_slice(bytes).map_err(|_| ControlError::InvalidBody)
}

pub fn decode_desired(bytes: &[u8]) -> Result<DesiredRequest, ControlError> {
    let request: DesiredRequest = decode(bytes, MAX_DESIRED_BYTES)?;
    request.validate()?;
    Ok(request)
}

pub fn decode_read(bytes: &[u8]) -> Result<ReadRequest, ControlError> {
    decode(bytes, MAX_READ_BYTES)
}
pub fn decode_report(bytes: &[u8]) -> Result<ReportRequest, ControlError> {
    decode(bytes, MAX_REPORT_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uid(value: u128) -> RuntimeId {
        RuntimeId::from_u128(value)
    }
    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000, 0).unwrap()
    }
    fn scope() -> AuthenticatedScope {
        AuthenticatedScope {
            household_id: uid(1),
            gateway_id: uid(2),
            credential_id: uid(3),
        }
    }
    fn desired() -> StoredDesired {
        StoredDesired {
            household_id: uid(1),
            gateway_id: uid(2),
            revision: 1,
            generation: uid(4),
            slot: ListenerSlot::Primary,
            desired: DesiredBody {
                enabled: true,
                policy_ref: Some(PolicyRef {
                    revision: 1,
                    sha256: "a".repeat(64),
                }),
                inspection: DesiredInspection::Off {},
            },
            desired_sha256: "b".repeat(64),
            updated_at: now() - Duration::seconds(1),
            valid_until: now() + Duration::seconds(30),
        }
    }
    fn read() -> ReadRequest {
        ReadRequest {
            audience: AUDIENCE.into(),
            command: READ_COMMAND.into(),
            kind: KIND.into(),
            household_id: uid(1),
            gateway_id: uid(2),
            worker_instance_id: uid(5),
        }
    }
    fn epoch() -> ReporterEpoch {
        ReporterEpoch {
            household_id: uid(1),
            gateway_id: uid(2),
            credential_id: uid(3),
            worker_instance_id: uid(5),
            desired_generation: uid(4),
            report_epoch: uid(6),
            issued_at: now(),
            lease_expires_at: now() + Duration::seconds(30),
        }
    }
    fn request() -> ReportRequest {
        ReportRequest {
            audience: AUDIENCE.into(),
            command: REPORT_COMMAND.into(),
            kind: KIND.into(),
            household_id: uid(1),
            gateway_id: uid(2),
            report: WorkerReport {
                report_id: uid(7),
                report_epoch: uid(6),
                worker_instance_id: uid(5),
                desired_generation: uid(4),
                desired_revision: 1,
                sequence: 1,
                desired_sha256: "b".repeat(64),
                policy_sha256: Some("a".repeat(64)),
                state: ReportState::Active,
                listener: ReportedListener::Bound,
                inspection: ReportedInspection::Off {},
                reason_code: ReasonCode::None,
                observed_at: now(),
            },
        }
    }
    fn bounds() -> TimingBounds {
        TimingBounds {
            freshness_secs: 10,
            max_observation_age_secs: 60,
            future_skew_secs: 60,
        }
    }
    fn check(r: &ReportRequest, d: &StoredDesired) -> Result<ValidatedAssertion, ControlError> {
        validate_report(
            r,
            ReportValidationContext {
                scope: scope(),
                desired: d,
                epoch: &epoch(),
                receipt: None,
                highest_sequence: None,
                payload_sha256: &"c".repeat(64),
                authority_expires_at: now() + Duration::seconds(20),
                now: now(),
                bounds: bounds(),
            },
        )
    }

    #[test]
    fn desired_rejects_unknown_authority_and_contradictions() {
        let request = DesiredRequest {
            expected_revision: 1,
            request_id: uid(8),
            desired: desired().desired,
        };
        let mut value = serde_json::to_value(&request).unwrap();
        value["listener_url"] = serde_json::json!("https://untrusted.test");
        assert_eq!(
            decode_desired(&serde_json::to_vec(&value).unwrap()),
            Err(ControlError::InvalidBody)
        );
        let mut disabled = request;
        disabled.desired.enabled = false;
        assert_eq!(disabled.validate(), Err(ControlError::InvalidDesired));
    }

    #[test]
    fn desired_cas_noop_and_revision_overflow_do_not_replace_generation() {
        let mut current = desired();
        let request = DesiredRequest {
            expected_revision: 1,
            request_id: uid(8),
            desired: current.desired.clone(),
        };
        assert_eq!(
            decide_desired(
                &request,
                &current,
                &"c".repeat(64),
                &current.desired_sha256,
                None
            ),
            Ok(DesiredDecision::Unchanged)
        );
        assert_eq!(
            decide_desired(&request, &current, &"c".repeat(64), &"d".repeat(64), None),
            Ok(DesiredDecision::Replace { revision: 2 })
        );
        current.revision = 2;
        assert_eq!(
            decide_desired(&request, &current, &"c".repeat(64), &"d".repeat(64), None),
            Err(ControlError::InvalidRevision)
        );
        current.revision = i64::MAX;
        let mut request = request;
        request.expected_revision = i64::MAX;
        assert_eq!(
            decide_desired(&request, &current, &"c".repeat(64), &"d".repeat(64), None),
            Err(ControlError::InvalidRevision)
        );
    }

    #[test]
    fn desired_replay_preserves_recorded_outcome_and_conflicting_digest_denies() {
        let current = desired();
        let request = DesiredRequest {
            expected_revision: 1,
            request_id: uid(8),
            desired: current.desired.clone(),
        };
        let receipt = DesiredReceipt {
            request_id: uid(8),
            request_sha256: "c".repeat(64),
            result_revision: 2,
            result_generation: uid(9),
        };
        assert_eq!(
            decide_desired(
                &request,
                &current,
                &"c".repeat(64),
                &"d".repeat(64),
                Some(&receipt)
            ),
            Ok(DesiredDecision::ExactReplay {
                revision: 2,
                generation: uid(9)
            })
        );
        assert_eq!(
            decide_desired(
                &request,
                &current,
                &"e".repeat(64),
                &"d".repeat(64),
                Some(&receipt)
            ),
            Err(ControlError::ReplayConflict)
        );
    }
    #[test]
    fn identifiers_revisions_digests_and_scope_are_closed() {
        let mut d = desired();
        d.revision = 0;
        assert_eq!(
            d.validate(scope(), now()),
            Err(ControlError::InvalidRevision)
        );
        d.revision = i64::MAX;
        assert!(d.validate(scope(), now()).is_ok());
        d.generation = RuntimeId::nil();
        assert_eq!(d.validate(scope(), now()), Err(ControlError::NilId));
        assert_eq!(
            validate_digest(&"A".repeat(64)),
            Err(ControlError::InvalidDigest)
        );
        let mut r = read();
        r.household_id = uid(99);
        assert_eq!(r.validate(scope()), Err(ControlError::ScopeMismatch));
    }
    #[test]
    fn inspection_scope_has_no_duplicate_or_nil_device_upgrade() {
        let mut body = desired().desired;
        body.inspection = DesiredInspection::Managed {
            device_ids: vec![uid(8), uid(8)],
            expected_ca_sha256: "a".repeat(64),
        };
        assert_eq!(body.validate(), Err(ControlError::InvalidInspectionScope));
        body.inspection = DesiredInspection::Managed {
            device_ids: vec![RuntimeId::nil()],
            expected_ca_sha256: "a".repeat(64),
        };
        assert_eq!(body.validate(), Err(ControlError::NilId));
    }
    #[test]
    fn live_instance_cannot_be_replaced_even_after_desired_generation_change() {
        let mut r = read();
        r.worker_instance_id = uid(99);
        assert_eq!(
            decide_epoch(&r, scope(), &desired(), Some(&epoch()), now()),
            Err(ControlError::ReportContention)
        );
        let mut d = desired();
        d.generation = uid(88);
        assert_eq!(
            decide_epoch(&r, scope(), &d, Some(&epoch()), now()),
            Err(ControlError::ReportContention)
        );
    }
    #[test]
    fn expired_same_instance_and_rotated_credential_require_new_epoch() {
        let mut e = epoch();
        e.issued_at = now() - Duration::seconds(30);
        e.lease_expires_at = now();
        assert_eq!(
            decide_epoch(&read(), scope(), &desired(), Some(&e), now()),
            Ok(EpochDecision::IssueNew)
        );
        e = epoch();
        e.credential_id = uid(99);
        assert_eq!(
            decide_epoch(&read(), scope(), &desired(), Some(&e), now()),
            Ok(EpochDecision::IssueNew)
        );
        assert_eq!(
            decide_epoch(&read(), scope(), &desired(), Some(&epoch()), now()),
            Ok(EpochDecision::RenewExisting)
        );
    }
    #[test]
    fn active_assertion_requires_exact_current_policy_listener_and_ca() {
        let mut r = request();
        assert!(check(&r, &desired()).is_ok());
        r.report.listener = ReportedListener::Unknown;
        assert_eq!(check(&r, &desired()), Err(ControlError::InconsistentReport));
        r = request();
        r.report.policy_sha256 = Some("d".repeat(64));
        assert_eq!(check(&r, &desired()), Err(ControlError::InconsistentReport));
        let mut d = desired();
        d.desired.inspection = DesiredInspection::Managed {
            device_ids: vec![uid(9)],
            expected_ca_sha256: "d".repeat(64),
        };
        r = request();
        r.report.inspection = ReportedInspection::Active {
            ca_sha256: "e".repeat(64),
        };
        assert_eq!(check(&r, &d), Err(ControlError::InconsistentReport));
    }
    #[test]
    fn disabled_is_only_a_consistent_worker_assertion() {
        let mut d = desired();
        d.desired = DesiredBody {
            enabled: false,
            policy_ref: None,
            inspection: DesiredInspection::Off {},
        };
        let mut r = request();
        r.report.state = ReportState::Disabled;
        r.report.listener = ReportedListener::Stopped;
        r.report.policy_sha256 = None;
        assert!(check(&r, &d).is_ok());
        r.report.listener = ReportedListener::Bound;
        assert_eq!(check(&r, &d), Err(ControlError::InconsistentReport));
    }
    #[test]
    fn stale_generation_sequence_and_epoch_are_rejected() {
        let mut r = request();
        r.report.desired_generation = uid(44);
        assert_eq!(check(&r, &desired()), Err(ControlError::StaleGeneration));
        r = request();
        r.report.sequence = 0;
        assert_eq!(check(&r, &desired()), Err(ControlError::InvalidSequence));
        let mut e = epoch();
        e.issued_at = now() - Duration::seconds(30);
        e.lease_expires_at = now();
        assert_eq!(
            validate_report(
                &request(),
                ReportValidationContext {
                    scope: scope(),
                    desired: &desired(),
                    epoch: &e,
                    receipt: None,
                    highest_sequence: None,
                    payload_sha256: &"c".repeat(64),
                    authority_expires_at: now() + Duration::seconds(20),
                    now: now(),
                    bounds: bounds()
                }
            ),
            Err(ControlError::EpochExpired)
        );
    }
    #[test]
    fn replay_is_exact_and_cannot_refresh_an_old_observation() {
        let r = request();
        let receipt = ReportReceipt {
            report_id: r.report.report_id,
            sequence: 1,
            payload_sha256: "c".repeat(64),
            received_at: now() - Duration::seconds(20),
            effective_expires_at: now() - Duration::seconds(1),
        };
        let replay = validate_report(
            &r,
            ReportValidationContext {
                scope: scope(),
                desired: &desired(),
                epoch: &epoch(),
                receipt: Some(&receipt),
                highest_sequence: Some(1),
                payload_sha256: &"c".repeat(64),
                authority_expires_at: now() + Duration::seconds(20),
                now: now(),
                bounds: bounds(),
            },
        )
        .unwrap();
        assert_eq!(replay.decision, ReportDecision::ExactReplay);
        assert_eq!(replay.received_at, receipt.received_at);
        assert_eq!(replay.effective_expires_at, receipt.effective_expires_at);
        assert!(!assertion_is_fresh(
            now() - Duration::seconds(20),
            now() - Duration::seconds(1),
            now()
        ));
        assert_eq!(
            validate_report(
                &r,
                ReportValidationContext {
                    scope: scope(),
                    desired: &desired(),
                    epoch: &epoch(),
                    receipt: Some(&receipt),
                    highest_sequence: Some(1),
                    payload_sha256: &"d".repeat(64),
                    authority_expires_at: now() + Duration::seconds(20),
                    now: now(),
                    bounds: bounds()
                }
            ),
            Err(ControlError::ReplayConflict)
        );
    }
    #[test]
    fn future_worker_clock_does_not_extend_server_freshness() {
        let mut r = request();
        r.report.observed_at = now() + Duration::seconds(60);
        let assertion = check(&r, &desired()).unwrap();
        assert_eq!(assertion.received_at, now());
        assert_eq!(
            assertion.effective_expires_at,
            now() + Duration::seconds(10)
        );
        r.report.observed_at = now() + Duration::seconds(61);
        assert_eq!(check(&r, &desired()), Err(ControlError::InvalidTime));
    }
    #[test]
    fn body_limits_and_closed_reason_vocabulary_are_enforced() {
        assert_eq!(
            decode_report(&vec![b' '; MAX_REPORT_BYTES + 1]),
            Err(ControlError::BodyTooLarge)
        );
        let mut value = serde_json::to_value(request()).unwrap();
        value["report"]["reason_code"] = serde_json::json!("arbitrary secret text");
        assert_eq!(
            decode_report(&serde_json::to_vec(&value).unwrap()),
            Err(ControlError::InvalidBody)
        );
    }

    #[test]
    fn fieldless_desired_inspection_rejects_unknown_members_without_wire_change() {
        let wire = serde_json::json!({"mode": "off"});
        let parsed: DesiredInspection = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(parsed, DesiredInspection::Off {});
        assert_eq!(serde_json::to_value(parsed).unwrap(), wire);
        assert!(serde_json::from_value::<DesiredInspection>(
            serde_json::json!({"mode": "off", "listener_url": "https://untrusted.test"})
        )
        .is_err());
    }

    #[test]
    fn every_fieldless_reported_inspection_rejects_unknown_members() {
        for mode in ["off", "unavailable", "unknown"] {
            let wire = serde_json::json!({"mode": mode});
            let parsed: ReportedInspection = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(serde_json::to_value(parsed).unwrap(), wire);
            assert!(serde_json::from_value::<ReportedInspection>(
                serde_json::json!({"mode": mode, "ca_sha256": "a".repeat(64)})
            )
            .is_err());
        }
    }

    #[test]
    fn aged_exact_replay_after_lease_renewal_keeps_original_freshness_and_auth_fences() {
        let r = request();
        let later = now() + Duration::seconds(80);
        let mut current = desired();
        current.valid_until = later + Duration::seconds(30);
        let mut renewed = epoch();
        renewed.issued_at = later;
        renewed.lease_expires_at = later + Duration::seconds(30);
        let receipt = ReportReceipt {
            report_id: r.report.report_id,
            sequence: r.report.sequence,
            payload_sha256: "c".repeat(64),
            received_at: now(),
            effective_expires_at: now() + Duration::seconds(10),
        };
        let validate = |report: &ReportRequest,
                        desired: &StoredDesired,
                        epoch: &ReporterEpoch,
                        receipt: Option<&ReportReceipt>,
                        digest: &str| {
            validate_report(
                report,
                ReportValidationContext {
                    scope: scope(),
                    desired,
                    epoch,
                    receipt,
                    highest_sequence: Some(1),
                    payload_sha256: digest,
                    authority_expires_at: later + Duration::seconds(20),
                    now: later,
                    bounds: bounds(),
                },
            )
        };
        let replay = validate(&r, &current, &renewed, Some(&receipt), &"c".repeat(64)).unwrap();
        assert_eq!(replay.decision, ReportDecision::ExactReplay);
        assert_eq!(replay.received_at, receipt.received_at);
        assert_eq!(replay.effective_expires_at, receipt.effective_expires_at);
        assert!(!assertion_is_fresh(
            replay.received_at,
            replay.effective_expires_at,
            later
        ));
        assert_eq!(
            validate(&r, &current, &renewed, None, &"c".repeat(64)),
            Err(ControlError::InvalidTime)
        );
        assert_eq!(
            validate(&r, &current, &renewed, Some(&receipt), &"d".repeat(64)),
            Err(ControlError::ReplayConflict)
        );
        let mut foreign = renewed.clone();
        foreign.credential_id = uid(99);
        assert_eq!(
            validate(&r, &current, &foreign, Some(&receipt), &"c".repeat(64)),
            Err(ControlError::ScopeMismatch)
        );
        foreign = renewed.clone();
        foreign.desired_generation = uid(99);
        assert_eq!(
            validate(&r, &current, &foreign, Some(&receipt), &"c".repeat(64)),
            Err(ControlError::StaleGeneration)
        );
        foreign = renewed.clone();
        foreign.issued_at = later - Duration::seconds(30);
        foreign.lease_expires_at = later;
        assert_eq!(
            validate(&r, &current, &foreign, Some(&receipt), &"c".repeat(64)),
            Err(ControlError::EpochExpired)
        );
        current.valid_until = later;
        assert_eq!(
            validate(&r, &current, &renewed, Some(&receipt), &"c".repeat(64)),
            Err(ControlError::DesiredExpired)
        );
    }
}
