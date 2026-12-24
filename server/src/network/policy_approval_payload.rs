//! Integrity and immutable metadata checks for one approved exception payload.
//! This is structural validation, not proof of the approver's current authority.

use std::collections::BTreeSet;

use chrono::{DateTime, Duration, Utc};
use vantyr_network_policy::{Exception, ExceptionScope};

use super::{policy_approvals_db::ApprovalRow, policy_approvals_dto, policy_dto};

pub(super) fn decode(row: &ApprovalRow) -> Result<Exception, &'static str> {
    if row.payload.is_empty()
        || row.payload.len() > policy_dto::MAX_POLICY_BYTES
        || row.payload_sha256 != policy_dto::digest(&row.payload)
    {
        return Err("approval payload integrity mismatch");
    }
    let approved: Exception =
        serde_json::from_slice(&row.payload).map_err(|_| "approval payload is invalid")?;
    if serde_json::to_vec(&approved).map_err(|_| "approval payload is invalid")? != row.payload {
        return Err("approval payload is not canonical");
    }
    if [
        row.household_id,
        row.id,
        row.approver_person_id,
        row.actor_dashboard_user_id,
        row.origin_session_id,
        row.binding_id,
        row.device_enrollment_id,
        row.origin_device_id,
    ]
    .iter()
    .any(uuid::Uuid::is_nil)
        || row.binding_generation <= 0
        || row.dashboard_session_id <= 0
        || approved.id != row.id.to_string()
        || approved.approver != row.approver_person_id
        || approved.approved_at.timestamp_micros() != row.approved_at.timestamp_micros()
        || approved.expires_at.timestamp_micros() != row.hard_expires_at.timestamp_micros()
        || approved.approved_at >= approved.expires_at
        || approved.expires_at - approved.approved_at > Duration::hours(24)
        || approved.revoked_at.is_some()
        || row.revoked_at.is_some() != row.revoked_by.is_some()
        || row.revoked_by.is_some_and(|id| id.is_nil())
        || row.revoked_at.is_some_and(|at| at < row.approved_at)
    {
        return Err("approval payload metadata mismatch");
    }
    let subject = match &approved.scope {
        ExceptionScope::Device(id) | ExceptionScope::Person(id) => *id,
        ExceptionScope::DeviceAction { device_id, .. } => *device_id,
    };
    if subject.is_nil()
        || approved.rules.is_empty()
        || approved.rules.len() > policy_approvals_dto::MAX_APPROVAL_RULES
    {
        return Err("approval payload scope or rules are invalid");
    }
    let mut ids = BTreeSet::new();
    for rule in &approved.rules {
        policy_dto::validate_rule(rule, false, &mut ids)
            .map_err(|_| "approval payload rule is invalid")?;
    }
    Ok(approved)
}

/// A missing row is rejected by the caller before this function. Never treat
/// expiry, revocation or a corrupt row as an empty/unrestricted approval.
pub(super) fn usable_at(row: &ApprovalRow, now: DateTime<Utc>) -> Result<Exception, &'static str> {
    let approved = decode(row)?;
    if row.revoked_at.is_some() || approved.approved_at > now || now >= approved.expires_at {
        return Err("approval is expired, revoked or not yet valid");
    }
    Ok(approved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;
    use vantyr_network_policy::{Effect, Rule, RuleMatcher};

    fn fixture() -> ApprovalRow {
        let now = Utc::now();
        let id = Uuid::new_v4();
        let approver = Uuid::new_v4();
        let device = Uuid::new_v4();
        let approved = Exception {
            id: id.to_string(),
            approver,
            approved_at: now,
            scope: ExceptionScope::Device(device),
            rules: vec![Rule {
                id: "temporary-access".into(),
                effect: Effect::Allow,
                matcher: RuleMatcher::HostExact("allowed.example".into()),
                schedule: None,
                reason: "explicit temporary approval".into(),
            }],
            expires_at: now + Duration::minutes(10),
            revoked_at: None,
        };
        let payload = serde_json::to_vec(&approved).unwrap();
        ApprovalRow {
            household_id: Uuid::new_v4(),
            id,
            payload_sha256: policy_dto::digest(&payload),
            payload,
            approver_person_id: approver,
            actor_dashboard_user_id: Uuid::new_v4(),
            dashboard_session_id: 1,
            origin_session_id: Uuid::new_v4(),
            binding_id: Uuid::new_v4(),
            binding_generation: 1,
            device_enrollment_id: Uuid::new_v4(),
            origin_device_id: device,
            approved_at: approved.approved_at,
            hard_expires_at: approved.expires_at,
            revoked_at: None,
            revoked_by: None,
        }
    }

    #[test]
    fn payload_expiry_and_revocation_are_terminal_without_rewriting_payload() {
        let mut row = fixture();
        let original = row.payload.clone();
        assert!(usable_at(&row, row.approved_at).is_ok());
        assert!(usable_at(&row, row.approved_at - Duration::microseconds(1)).is_err());
        assert!(usable_at(&row, row.hard_expires_at).is_err());
        row.revoked_at = Some(row.approved_at + Duration::seconds(1));
        row.revoked_by = Some(Uuid::new_v4());
        assert!(decode(&row).is_ok());
        assert!(usable_at(&row, row.approved_at + Duration::seconds(2)).is_err());
        assert_eq!(row.payload, original);
    }

    #[test]
    fn altered_rows_are_refused() {
        assert!(decode(&fixture()).is_ok());

        let mut wrong_hash = fixture();
        wrong_hash.payload.push(b' ');
        let mut noncanonical = wrong_hash.clone();
        noncanonical.payload_sha256 = policy_dto::digest(&noncanonical.payload);
        let mut unknown_field = fixture();
        let mut value: serde_json::Value = serde_json::from_slice(&unknown_field.payload).unwrap();
        value["caller_authority"] = serde_json::json!(true);
        unknown_field.payload = serde_json::to_vec(&value).unwrap();
        unknown_field.payload_sha256 = policy_dto::digest(&unknown_field.payload);
        let mut other_approver = fixture();
        other_approver.approver_person_id = Uuid::new_v4();
        let mut no_session = fixture();
        no_session.dashboard_session_id = 0;

        for (case, row) in [
            ("wrong hash", wrong_hash),
            ("noncanonical payload", noncanonical),
            ("unknown field", unknown_field),
            ("other approver", other_approver),
            ("no session", no_session),
        ] {
            assert!(decode(&row).is_err(), "{case} was accepted");
        }
    }
}
