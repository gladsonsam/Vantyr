//! Closed management intents. Metadata proving approval is always server-owned.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use vantyr_network_policy::{ExceptionScope, Rule};

use crate::error::{ApiError, ApiResult};

use super::policy_dto::valid_revision;

pub(super) const MAX_UNEXPIRED_APPROVALS: i64 = 256;
pub(super) const MAX_APPROVAL_DURATION_SECS: u64 = 24 * 60 * 60;
pub(super) const MAX_POLICY_APPROVALS: usize = 64;
pub(super) const MAX_APPROVAL_RULES: usize = 128;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ApproveExceptionBody {
    pub origin_session_id: Uuid,
    #[serde(deserialize_with = "super::policy_http_input::deserialize_scope")]
    pub scope: ExceptionScope,
    #[serde(deserialize_with = "super::policy_http_input::deserialize_rules")]
    pub rules: Vec<Rule>,
    pub duration_secs: u64,
    pub expected_revision: u64,
}

impl ApproveExceptionBody {
    /// Full rule validation and subject inventory checks also run before any
    /// ledger write. This only rejects malformed management intent early.
    pub(super) fn validate_intent(&self) -> ApiResult<()> {
        let subject = match &self.scope {
            ExceptionScope::Device(id) | ExceptionScope::Person(id) => *id,
            ExceptionScope::DeviceAction { device_id, .. } => *device_id,
        };
        if self.origin_session_id.is_nil() || subject.is_nil() {
            return Err(ApiError::bad_request(
                "approval origin and scope must be non-nil",
            ));
        }
        if !valid_revision(self.expected_revision)
            || !(1..=MAX_APPROVAL_DURATION_SECS).contains(&self.duration_secs)
            || self.rules.is_empty()
            || self.rules.len() > MAX_APPROVAL_RULES
        {
            return Err(ApiError::bad_request("approval intent exceeds its bounds"));
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RevokeApprovalBody {
    pub expected_revision: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DetachApprovalsBody {
    pub expected_revision: u64,
    pub approval_ids: Vec<Uuid>,
}

impl DetachApprovalsBody {
    pub(super) fn validate_intent(&self) -> ApiResult<()> {
        let unique: BTreeSet<Uuid> = self.approval_ids.iter().copied().collect();
        if !valid_revision(self.expected_revision)
            || self.approval_ids.is_empty()
            || self.approval_ids.len() > MAX_POLICY_APPROVALS
            || unique.len() != self.approval_ids.len()
            || unique.iter().any(Uuid::is_nil)
        {
            return Err(ApiError::bad_request("detach intent exceeds its bounds"));
        }
        Ok(())
    }
}

/// Explicit no-op reporting never pretends that a new revision was created.
#[derive(Debug, Serialize)]
pub(super) struct ApprovalChangeResponse {
    pub approval_id: Uuid,
    pub revision: u64,
    pub body_sha256: String,
    pub status: &'static str,
    pub policy_changed: bool,
    pub ledger_changed: bool,
}

#[derive(Debug, Serialize)]
pub(super) struct DetachApprovalsResponse {
    pub revision: u64,
    pub body_sha256: String,
    pub status: &'static str,
    pub detached_ids: Vec<Uuid>,
    pub policy_changed: bool,
}
