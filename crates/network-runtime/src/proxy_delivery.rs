//! Strict wire delivery and explicit intent-mutation contracts for the proxy
//! runtime. Source preparation only: this module owns closed wire shapes and
//! pure budget/equality/canonical-byte checks. It starts no service, holds no
//! lock, allocates no generation, performs no CAS write, mints no lease and
//! applies no state transition.
//!
//! Trust boundary (see `/var/tmp/vantyr-runtime-precursor-implementation-contract.md`):
//! this is boundary-shape checking, not a second semantic policy validator or
//! evaluator, and not live authority. The server policy resolver still supplies
//! current authority; the worker `Config.validate` still supplies the supported
//! policy semantic boundary. No wire hash is trusted merely because two strings
//! agree: the caller supplies a freshly computed digest over identical
//! maintained `serde_json::to_vec(Policy)` bytes in
//! [`DeliveryValidationContext::canonical_policy_sha256`]. No crypto dependency
//! is introduced; use the maintained SHA-256 helper of the caller.
//!
//! The maintained shared `Policy` / `Rule` / `RuleMatcher` / `Schedule` /
//! `Exception` / `ExceptionScope` / `DeviceProfileAssignments` deserialize
//! tolerates unknown nested members. Placing `Policy` under a
//! `deny_unknown_fields` wrapper alone would therefore not make a delivery
//! strict. The private wire adapters below declare exact field sets, reject
//! every unknown member at every nesting level (including an unknown `method`
//! member on an HTTP matcher), and convert one-for-one into the maintained
//! model. No intermediate `serde_json::Value` collapses duplicate keys; all
//! dynamic typed maps use the shared `deserialize_unique_btree_map`, so
//! alternative UUID spellings of the same person/device key are rejected too.
//! Shared model deserialization and the server HTTP adapter are untouched.

use std::collections::BTreeMap;
use std::num::NonZeroU32;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use vantyr_network_policy::{
    deserialize_unique_btree_map, ActionKind, DeviceId, DeviceProfileAssignments, Effect,
    Exception, ExceptionScope, HouseholdId, PersonId, Policy, PolicyRevision, Rule, RuleMatcher,
    Schedule,
};

use crate::proxy_control::{self, ControlError, DesiredBody, PolicyRef, ReadRequest, RuntimeId};

/// Aggregate raw read-delivery cap. Enforced on the raw bytes BEFORE parsing.
pub const MAX_DELIVERY_BYTES: usize = 96 * 1024;
/// Canonical typed `Policy` cap. Enforced after typed parse on maintained
/// `serde_json::to_vec(&Policy)` bytes. Overflow rejects the whole candidate;
/// there is no truncation.
pub const MAX_POLICY_BYTES: usize = 64 * 1024;
/// Whole compact mutation-ack cap, enforced before parsing a receipt.
pub const MAX_MUTATION_ACK_BYTES: usize = 4 * 1024;

/// The only delivery schema version this module understands. A different value
/// is never interpreted as if it were understood.
const DELIVERY_SCHEMA_VERSION: u32 = 1;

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

// ---------------------------------------------------------------------------
// Private strict wire adapters for the maintained shared policy model.
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum WireMatcher {
    DomainSuffix(String),
    HostExact(String),
    Category(String),
    Any,
    HttpPathExact { host: String, path: String },
    HttpPathPrefix { host: String, path: String },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireSchedule {
    weekdays: Vec<u8>,
    start_minute: u32,
    end_minute: u32,
    timezone: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireRule {
    id: String,
    effect: Effect,
    matcher: WireMatcher,
    schedule: Option<WireSchedule>,
    reason: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum WireScope {
    Device(DeviceId),
    Person(PersonId),
    DeviceAction {
        device_id: DeviceId,
        action: ActionKind,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireException {
    id: String,
    approver: PersonId,
    approved_at: DateTime<Utc>,
    scope: WireScope,
    rules: Vec<WireRule>,
    expires_at: DateTime<Utc>,
    revoked_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireAssignments {
    #[serde(deserialize_with = "deserialize_unique_btree_map")]
    by_device: BTreeMap<DeviceId, String>,
    fallback_profile: String,
}

/// Exact mirror of every maintained `Policy` field, in declaration order, so
/// serialising it reproduces the maintained canonical bytes (including the
/// omitted `device_profile_assignments` when `None`).
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WirePolicy {
    household_id: HouseholdId,
    revision: PolicyRevision,
    #[serde(deserialize_with = "deserialize_wire_rules")]
    baseline: Vec<Rule>,
    #[serde(deserialize_with = "deserialize_wire_profiles")]
    device_profiles: BTreeMap<String, Vec<Rule>>,
    #[serde(deserialize_with = "deserialize_wire_person_rules")]
    person_rules: BTreeMap<PersonId, Vec<Rule>>,
    #[serde(deserialize_with = "deserialize_wire_exceptions")]
    exceptions: Vec<Exception>,
    default_effect: Effect,
    timezone: String,
    stale_after_secs: u64,
    event_retention_secs: u64,
    published_at: DateTime<Utc>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_wire_assignments"
    )]
    device_profile_assignments: Option<DeviceProfileAssignments>,
}

fn deserialize_wire_rules<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Rule>, D::Error> {
    Vec::<WireRule>::deserialize(d).map(|rules| rules.iter().map(Into::into).collect())
}

fn deserialize_wire_profiles<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<String, Vec<Rule>>, D::Error> {
    let profiles: BTreeMap<String, Vec<WireRule>> = deserialize_unique_btree_map(d)?;
    Ok(profiles
        .into_iter()
        .map(|(id, rules)| (id, rules.iter().map(Into::into).collect()))
        .collect())
}

fn deserialize_wire_person_rules<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<PersonId, Vec<Rule>>, D::Error> {
    let people: BTreeMap<PersonId, Vec<WireRule>> = deserialize_unique_btree_map(d)?;
    Ok(people
        .into_iter()
        .map(|(id, rules)| (id, rules.iter().map(Into::into).collect()))
        .collect())
}

fn deserialize_wire_exceptions<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Vec<Exception>, D::Error> {
    Vec::<WireException>::deserialize(d).map(|values| values.iter().map(Into::into).collect())
}

fn deserialize_wire_assignments<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<DeviceProfileAssignments>, D::Error> {
    Option::<WireAssignments>::deserialize(d).map(|value| value.as_ref().map(Into::into))
}

impl From<&WireMatcher> for RuleMatcher {
    fn from(value: &WireMatcher) -> Self {
        match value {
            WireMatcher::DomainSuffix(v) => Self::DomainSuffix(v.clone()),
            WireMatcher::HostExact(v) => Self::HostExact(v.clone()),
            WireMatcher::Category(v) => Self::Category(v.clone()),
            WireMatcher::Any => Self::Any,
            WireMatcher::HttpPathExact { host, path } => Self::HttpPathExact {
                host: host.clone(),
                path: path.clone(),
            },
            WireMatcher::HttpPathPrefix { host, path } => Self::HttpPathPrefix {
                host: host.clone(),
                path: path.clone(),
            },
        }
    }
}

impl From<&RuleMatcher> for WireMatcher {
    fn from(value: &RuleMatcher) -> Self {
        match value {
            RuleMatcher::DomainSuffix(v) => Self::DomainSuffix(v.clone()),
            RuleMatcher::HostExact(v) => Self::HostExact(v.clone()),
            RuleMatcher::Category(v) => Self::Category(v.clone()),
            RuleMatcher::Any => Self::Any,
            RuleMatcher::HttpPathExact { host, path } => Self::HttpPathExact {
                host: host.clone(),
                path: path.clone(),
            },
            RuleMatcher::HttpPathPrefix { host, path } => Self::HttpPathPrefix {
                host: host.clone(),
                path: path.clone(),
            },
        }
    }
}

impl From<&WireSchedule> for Schedule {
    fn from(value: &WireSchedule) -> Self {
        Self {
            weekdays: value.weekdays.clone(),
            start_minute: value.start_minute,
            end_minute: value.end_minute,
            timezone: value.timezone.clone(),
        }
    }
}

impl From<&Schedule> for WireSchedule {
    fn from(value: &Schedule) -> Self {
        Self {
            weekdays: value.weekdays.clone(),
            start_minute: value.start_minute,
            end_minute: value.end_minute,
            timezone: value.timezone.clone(),
        }
    }
}

impl From<&WireRule> for Rule {
    fn from(value: &WireRule) -> Self {
        Self {
            id: value.id.clone(),
            effect: value.effect,
            matcher: (&value.matcher).into(),
            schedule: value.schedule.as_ref().map(Into::into),
            reason: value.reason.clone(),
        }
    }
}

impl From<&Rule> for WireRule {
    fn from(value: &Rule) -> Self {
        Self {
            id: value.id.clone(),
            effect: value.effect,
            matcher: (&value.matcher).into(),
            schedule: value.schedule.as_ref().map(Into::into),
            reason: value.reason.clone(),
        }
    }
}

impl From<&WireScope> for ExceptionScope {
    fn from(value: &WireScope) -> Self {
        match value {
            WireScope::Device(id) => Self::Device(*id),
            WireScope::Person(id) => Self::Person(*id),
            WireScope::DeviceAction { device_id, action } => Self::DeviceAction {
                device_id: *device_id,
                action: *action,
            },
        }
    }
}

impl From<&ExceptionScope> for WireScope {
    fn from(value: &ExceptionScope) -> Self {
        match value {
            ExceptionScope::Device(id) => Self::Device(*id),
            ExceptionScope::Person(id) => Self::Person(*id),
            ExceptionScope::DeviceAction { device_id, action } => Self::DeviceAction {
                device_id: *device_id,
                action: *action,
            },
        }
    }
}

impl From<&WireException> for Exception {
    fn from(value: &WireException) -> Self {
        Self {
            id: value.id.clone(),
            approver: value.approver,
            approved_at: value.approved_at,
            scope: (&value.scope).into(),
            rules: value.rules.iter().map(Into::into).collect(),
            expires_at: value.expires_at,
            revoked_at: value.revoked_at,
        }
    }
}

impl From<&Exception> for WireException {
    fn from(value: &Exception) -> Self {
        Self {
            id: value.id.clone(),
            approver: value.approver,
            approved_at: value.approved_at,
            scope: (&value.scope).into(),
            rules: value.rules.iter().map(Into::into).collect(),
            expires_at: value.expires_at,
            revoked_at: value.revoked_at,
        }
    }
}

impl From<&WireAssignments> for DeviceProfileAssignments {
    fn from(value: &WireAssignments) -> Self {
        Self {
            by_device: value.by_device.clone(),
            fallback_profile: value.fallback_profile.clone(),
        }
    }
}

impl From<&DeviceProfileAssignments> for WireAssignments {
    fn from(value: &DeviceProfileAssignments) -> Self {
        Self {
            by_device: value.by_device.clone(),
            fallback_profile: value.fallback_profile.clone(),
        }
    }
}

impl WirePolicy {
    fn from_policy(policy: &Policy) -> Self {
        Self {
            household_id: policy.household_id,
            revision: policy.revision,
            baseline: policy.baseline.clone(),
            device_profiles: policy.device_profiles.clone(),
            person_rules: policy.person_rules.clone(),
            exceptions: policy.exceptions.clone(),
            default_effect: policy.default_effect,
            timezone: policy.timezone.clone(),
            stale_after_secs: policy.stale_after_secs,
            event_retention_secs: policy.event_retention_secs,
            published_at: policy.published_at,
            device_profile_assignments: policy.device_profile_assignments.clone(),
        }
    }
}

impl From<WirePolicy> for Policy {
    fn from(value: WirePolicy) -> Self {
        Self {
            household_id: value.household_id,
            revision: value.revision,
            baseline: value.baseline,
            device_profiles: value.device_profiles,
            person_rules: value.person_rules,
            exceptions: value.exceptions,
            default_effect: value.default_effect,
            timezone: value.timezone,
            stale_after_secs: value.stale_after_secs,
            event_retention_secs: value.event_retention_secs,
            published_at: value.published_at,
            device_profile_assignments: value.device_profile_assignments,
        }
    }
}

fn serialize_policy<S: Serializer>(policy: &Policy, serializer: S) -> Result<S::Ok, S::Error> {
    WirePolicy::from_policy(policy).serialize(serializer)
}

fn deserialize_policy<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Policy, D::Error> {
    WirePolicy::deserialize(deserializer).map(Into::into)
}

// ---------------------------------------------------------------------------
// Strict read-delivery wire shapes and validation.
// ---------------------------------------------------------------------------

/// The policy attachment delivered with a runtime read response. Unknown
/// members are rejected at this level and at every nested policy level.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimePolicyAttachment {
    pub schema_version: u32,
    #[serde(
        serialize_with = "serialize_policy",
        deserialize_with = "deserialize_policy"
    )]
    pub policy: Policy,
    /// Original immutable publication time. It must equal `Policy.published_at`;
    /// no delivery may rewrite the publication time.
    pub original_published_at: DateTime<Utc>,
    /// Content digest of the exact maintained canonical policy bytes. It is a
    /// string on the wire only; validation never trusts it without the
    /// caller-computed digest in the validation context.
    pub body_sha256: String,
    /// Hard authority horizon supplied by the server resolver. It must be
    /// strictly in the future and no later than every other live cap.
    pub authority_valid_until: DateTime<Utc>,
}

/// Closed read-delivery envelope. The `runtime` member reuses the maintained
/// strict `ReadResponse`; the optional `policy` member uses the strict adapter
/// above. Enabled desired state requires `Some`; disabled requires `None`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeReadDelivery {
    pub runtime: proxy_control::ReadResponse,
    #[serde(default)]
    pub policy: Option<RuntimePolicyAttachment>,
}

/// Server-supplied inputs for validating one delivery. This context is not a
/// deserialisable identity claim: callers still authenticate and hold authority.
/// The digest is computed by the caller over identical maintained typed bytes;
/// it is deliberately not a wire field and cannot be supplied by the worker.
pub struct DeliveryValidationContext<'a> {
    pub request: &'a ReadRequest,
    pub scope: proxy_control::AuthenticatedScope,
    pub now: DateTime<Utc>,
    pub canonical_policy_sha256: Option<&'a str>,
}

impl RuntimeReadDelivery {
    /// Check the maintained runtime envelope first, then attachment agreement.
    /// This does not authenticate an administrator, grant authority, or prove
    /// that any worker installed trust or provides network coverage.
    pub fn validate(&self, context: DeliveryValidationContext<'_>) -> Result<(), ControlError> {
        self.runtime
            .validate(context.request, context.scope, context.now)?;
        let desired = &self.runtime.desired;
        match (
            &self.policy,
            desired.desired.enabled,
            desired.desired.policy_ref.as_ref(),
        ) {
            (None, false, None) => Ok(()),
            (Some(attachment), true, Some(policy_ref)) => {
                self.validate_attachment(attachment, policy_ref, context)
            }
            // `DesiredBody::validate` (called by `ReadResponse::validate`)
            // already excludes every other enabled/policy_ref combination.
            _ => Err(ControlError::InvalidDesired),
        }
    }

    fn validate_attachment(
        &self,
        attachment: &RuntimePolicyAttachment,
        policy_ref: &PolicyRef,
        context: DeliveryValidationContext<'_>,
    ) -> Result<(), ControlError> {
        // Programmatic callers use the same canonical policy budget as decode.
        let canonical =
            serde_json::to_vec(&attachment.policy).map_err(|_| ControlError::InvalidBody)?;
        if canonical.len() > MAX_POLICY_BYTES {
            return Err(ControlError::BodyTooLarge);
        }
        if attachment.schema_version != DELIVERY_SCHEMA_VERSION {
            return Err(ControlError::InvalidBody);
        }
        let revision = attachment.policy.revision;
        if revision == 0 || revision > i64::MAX as u64 {
            return Err(ControlError::InvalidRevision);
        }
        if revision as i64 != policy_ref.revision {
            return Err(ControlError::InvalidRevision);
        }
        if attachment.policy.household_id != context.scope.household_id {
            return Err(ControlError::ScopeMismatch);
        }
        if attachment.original_published_at != attachment.policy.published_at {
            return Err(ControlError::InvalidTime);
        }
        proxy_control::validate_digest(&attachment.body_sha256)?;
        let computed = context
            .canonical_policy_sha256
            .ok_or(ControlError::InvalidDigest)?;
        proxy_control::validate_digest(computed)?;
        if computed != attachment.body_sha256 || computed != policy_ref.sha256 {
            return Err(ControlError::InvalidDigest);
        }
        let authority = attachment.authority_valid_until;
        if authority <= context.now {
            return Err(ControlError::InvalidTime);
        }
        if authority > self.runtime.desired.valid_until
            || authority > self.runtime.epoch.lease_expires_at
        {
            return Err(ControlError::InvalidTime);
        }
        // `stale_after_secs` is an absolute horizon from the immutable
        // publication time, independent of delivery renewal. Convert and add
        // with checked arithmetic so an oversized or overflowing value rejects
        // the whole candidate instead of wrapping into a permissive deadline.
        let stale_secs = i64::try_from(attachment.policy.stale_after_secs)
            .map_err(|_| ControlError::InvalidTime)?;
        let stale = Duration::try_seconds(stale_secs).ok_or(ControlError::InvalidTime)?;
        let horizon = attachment
            .policy
            .published_at
            .checked_add_signed(stale)
            .ok_or(ControlError::InvalidTime)?;
        if authority > horizon {
            return Err(ControlError::InvalidTime);
        }
        Ok(())
    }
}

/// Decode one read delivery. The aggregate raw cap is enforced before Serde
/// parsing; the canonical typed `Policy` cap is enforced afterwards on
/// maintained serialisation. No intermediate `Value` is used, so duplicate map
/// keys survive into the typed duplicate detector instead of being collapsed.
pub fn decode_delivery(bytes: &[u8]) -> Result<RuntimeReadDelivery, ControlError> {
    if bytes.len() > MAX_DELIVERY_BYTES {
        return Err(ControlError::BodyTooLarge);
    }
    let delivery: RuntimeReadDelivery =
        serde_json::from_slice(bytes).map_err(|_| ControlError::InvalidBody)?;
    if let Some(attachment) = &delivery.policy {
        let canonical =
            serde_json::to_vec(&attachment.policy).map_err(|_| ControlError::InvalidBody)?;
        if canonical.len() > MAX_POLICY_BYTES {
            return Err(ControlError::BodyTooLarge);
        }
    }
    Ok(delivery)
}

// ---------------------------------------------------------------------------
// Explicit expiring-intent mutation input. Recorded intent only.
// ---------------------------------------------------------------------------

/// Closed internally tagged mutation request. Both variants are strict.
///
/// Future service semantics (from the external contract, NOT implemented here):
/// SET with a changed canonical body is an authorised CAS allocation of the
/// next revision plus a new generation. SET against an unchanged live body is
/// a noop that preserves revision/generation/timestamps and records a compact
/// unchanged receipt; SET against an expired unchanged intent must not revive
/// it (409 desired expired, use RENEW). Changing to disabled is an authorised
/// reduction. RENEW is an explicit CAS on revision plus generation plus body
/// digest, carries no replacement body, always allocates a new revision and
/// generation, and revalidates the selected immutable policy and live
/// authority. A replay of an exact retained request returns the original
/// compact ack after current administrator authorisation; it mints no fresh
/// lease and carries no authority claim. No worker read, epoch renewal, report
/// or replay extends stored validity. This module implements none of those
/// transitions; it only checks input shape, bounds and static relationships.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum RuntimeDesiredMutation {
    Set {
        request_id: RuntimeId,
        expected_revision: i64,
        desired: DesiredBody,
    },
    Renew {
        request_id: RuntimeId,
        expected_revision: i64,
        expected_generation: RuntimeId,
        desired_sha256: String,
        requested_valid_for_secs: u32,
    },
}

/// Operator-supplied lease bounds. There is no `Default`: an absent or invalid
/// configuration leaves the service unavailable, and workers never choose a
/// duration. The runtime epoch/freshness ceilings are configured separately.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IntentLeaseBounds {
    pub max_intent_secs: NonZeroU32,
    pub set_intent_secs: NonZeroU32,
}

impl IntentLeaseBounds {
    pub fn validate(self) -> Result<(), ControlError> {
        if self.set_intent_secs > self.max_intent_secs {
            Err(ControlError::InvalidBounds)
        } else {
            Ok(())
        }
    }
}

impl RuntimeDesiredMutation {
    /// Check only input bounds, non-nil IDs, positive revisions, digest shape
    /// and desired-body shape. No epoch allocation, CAS comparison, database
    /// read/write or service transition is performed here.
    pub fn validate(&self, bounds: IntentLeaseBounds) -> Result<(), ControlError> {
        bounds.validate()?;
        match self {
            Self::Set {
                request_id,
                expected_revision,
                desired,
            } => {
                id(*request_id)?;
                positive(*expected_revision)?;
                desired.validate()
            }
            Self::Renew {
                request_id,
                expected_revision,
                expected_generation,
                desired_sha256,
                requested_valid_for_secs,
            } => {
                id(*request_id)?;
                id(*expected_generation)?;
                positive(*expected_revision)?;
                proxy_control::validate_digest(desired_sha256)?;
                if *requested_valid_for_secs == 0
                    || *requested_valid_for_secs > bounds.max_intent_secs.get()
                {
                    return Err(ControlError::InvalidBounds);
                }
                Ok(())
            }
        }
    }
}

/// Closed raw mutation decode against the maintained 16 KiB desired-request
/// cap. Domain validation stays explicit via [`RuntimeDesiredMutation::validate`]
/// and its required bounds, so decoding alone never admits an unbounded lease.
pub fn decode_mutation(bytes: &[u8]) -> Result<RuntimeDesiredMutation, ControlError> {
    if bytes.len() > proxy_control::MAX_DESIRED_BYTES {
        return Err(ControlError::BodyTooLarge);
    }
    serde_json::from_slice(bytes).map_err(|_| ControlError::InvalidBody)
}

// ---------------------------------------------------------------------------
// Compact recorded-intent acknowledgement.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MutationOperation {
    Set,
    Renew,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MutationOutcome {
    Changed,
    Unchanged,
    Renewed,
}

/// Compact whole-ack shape (<= 4 KiB). This is a RECORDED intent receipt, not
/// current validity, not applied state, and not a listener/trust/coverage
/// claim. A historical ack may already be expired; validation deliberately
/// takes no `now` and performs no freshness check, so a replay can never
/// freshen it. No fresh policy body is ever serialised into this receipt.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesiredMutationAck {
    pub request_id: RuntimeId,
    pub operation: MutationOperation,
    pub outcome: MutationOutcome,
    pub revision: i64,
    pub generation: RuntimeId,
    pub desired_sha256: String,
    pub updated_at: DateTime<Utc>,
    pub valid_until: DateTime<Utc>,
}

impl DesiredMutationAck {
    pub fn validate(&self) -> Result<(), ControlError> {
        id(self.request_id)?;
        id(self.generation)?;
        positive(self.revision)?;
        proxy_control::validate_digest(&self.desired_sha256)?;
        if self.valid_until <= self.updated_at {
            return Err(ControlError::InvalidTime);
        }
        match (self.operation, self.outcome) {
            (MutationOperation::Set, MutationOutcome::Changed)
            | (MutationOperation::Set, MutationOutcome::Unchanged)
            | (MutationOperation::Renew, MutationOutcome::Renewed) => Ok(()),
            _ => Err(ControlError::InvalidDesired),
        }
    }
}

/// Decode a compact mutation ack: enforce the whole 4 KiB cap before parsing,
/// then validate shape/outcome compatibility. Historical expiry is accepted.
pub fn decode_mutation_ack(bytes: &[u8]) -> Result<DesiredMutationAck, ControlError> {
    if bytes.len() > MAX_MUTATION_ACK_BYTES {
        return Err(ControlError::BodyTooLarge);
    }
    let ack: DesiredMutationAck =
        serde_json::from_slice(bytes).map_err(|_| ControlError::InvalidBody)?;
    ack.validate()?;
    Ok(ack)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy_control::DesiredInspection;

    fn ts() -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000, 0).unwrap()
    }
    fn uid(value: u128) -> RuntimeId {
        RuntimeId::from_u128(value)
    }
    fn policy_wire() -> serde_json::Value {
        serde_json::json!({
            "household_id": uid(1).to_string(),
            "revision": 1u64,
            "baseline": [],
            "device_profiles": {},
            "person_rules": {},
            "exceptions": [],
            "default_effect": "deny",
            "timezone": "UTC",
            "stale_after_secs": 3600u64,
            "event_retention_secs": 86400u64,
            "published_at": serde_json::to_value(ts()).unwrap(),
        })
    }

    #[test]
    fn wire_policy_is_strict_and_round_trips_maintained_json() {
        let wire = policy_wire();
        let parsed: WirePolicy = serde_json::from_value(wire.clone()).unwrap();
        let policy: Policy = parsed.into();
        let round = serde_json::to_value(WirePolicy::from_policy(&policy)).unwrap();
        assert_eq!(round, wire);

        let mut nested_unknown = wire.clone();
        nested_unknown["baseline"] = serde_json::json!([{
            "id": "r", "effect": "deny",
            "matcher": {"http_path_exact": {"host": "x.example", "path": "/", "method": "GET"}},
            "schedule": null, "reason": ""
        }]);
        assert!(serde_json::from_value::<WirePolicy>(nested_unknown).is_err());

        let mut top_unknown = wire;
        top_unknown["untrusted"] = serde_json::json!(true);
        assert!(serde_json::from_value::<WirePolicy>(top_unknown).is_err());
    }

    #[test]
    fn wire_policy_rejects_duplicate_typed_map_keys() {
        let mut wire = policy_wire();
        let id = uid(9);
        let mut people = serde_json::Map::new();
        people.insert(id.to_string(), serde_json::json!([]));
        people.insert(id.simple().to_string(), serde_json::json!([]));
        wire["person_rules"] = serde_json::Value::Object(people);
        let error = serde_json::from_value::<WirePolicy>(wire)
            .err()
            .expect("duplicate typed key must fail");
        assert!(error.to_string().contains("duplicate policy map key"));
    }

    #[test]
    fn mutation_bounds_and_nil_ids_are_checked_without_service_effects() {
        let bounds = IntentLeaseBounds {
            max_intent_secs: NonZeroU32::new(30).unwrap(),
            set_intent_secs: NonZeroU32::new(20).unwrap(),
        };
        assert!(bounds.validate().is_ok());
        let bad_bounds = IntentLeaseBounds {
            max_intent_secs: NonZeroU32::new(10).unwrap(),
            set_intent_secs: NonZeroU32::new(20).unwrap(),
        };
        assert_eq!(bad_bounds.validate(), Err(ControlError::InvalidBounds));
        let renew = RuntimeDesiredMutation::Renew {
            request_id: uid(1),
            expected_revision: 1,
            expected_generation: uid(2),
            desired_sha256: "a".repeat(64),
            requested_valid_for_secs: 20,
        };
        assert!(renew.validate(bounds).is_ok());
        let too_long = RuntimeDesiredMutation::Renew {
            request_id: uid(1),
            expected_revision: 1,
            expected_generation: uid(2),
            desired_sha256: "a".repeat(64),
            requested_valid_for_secs: 31,
        };
        assert_eq!(too_long.validate(bounds), Err(ControlError::InvalidBounds));
        let nil = RuntimeDesiredMutation::Set {
            request_id: RuntimeId::nil(),
            expected_revision: 1,
            desired: DesiredBody {
                enabled: false,
                policy_ref: None,
                inspection: DesiredInspection::Off {},
            },
        };
        assert_eq!(nil.validate(bounds), Err(ControlError::NilId));
    }

    #[test]
    fn ack_shape_and_outcome_compatibility_are_checked() {
        let ack = DesiredMutationAck {
            request_id: uid(1),
            operation: MutationOperation::Set,
            outcome: MutationOutcome::Unchanged,
            revision: 2,
            generation: uid(2),
            desired_sha256: "a".repeat(64),
            updated_at: ts(),
            valid_until: ts() + Duration::seconds(30),
        };
        assert!(ack.validate().is_ok());
        assert_eq!(
            decode_mutation_ack(&serde_json::to_vec(&ack).unwrap()),
            Ok(ack.clone())
        );
        let mut bad = ack;
        bad.outcome = MutationOutcome::Renewed;
        assert_eq!(bad.validate(), Err(ControlError::InvalidDesired));
    }

    #[test]
    fn delivery_raw_cap_is_checked_before_parse() {
        assert_eq!(
            decode_delivery(&vec![b' '; MAX_DELIVERY_BYTES + 1]),
            Err(ControlError::BodyTooLarge)
        );
    }
}
