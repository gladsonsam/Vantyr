//! Guarded single-network execution through the documented network update API.
//!
//! Local calls require exclusive access to this executor. The controller has
//! no documented conditional-write contract: fresh reads and verification do
//! not make the intervening PUT atomic against external administrators. An
//! unacknowledged or mismatching write remains uncertain; it is never retried
//! or blindly compensated. Rollback reads current state and guards each owned
//! field before constructing one update from that current document. An unrelated
//! external edit between the final read and PUT can still be overwritten and
//! cannot be detected by subsequent verification of the resulting document.

use std::net::IpAddr;

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::config::{validate_resource_id, ControllerConfig, API_DOC_VERSION};
use crate::model::{
    get_field, remove_field, set_field, ApplicationInfo, BeforeValue, IPV4_DNS_PATH, IPV6_DNS_PATH,
};
use crate::planner::{
    identity_matches, plan_integrity_holds, ControllerIdentity, PlanDisposition, SetupPlan,
};
use crate::transport::{Endpoint, RawResponse, WriteTransport};
use crate::update::NetworkUpdate;
use crate::Error;

use crate::proxy_discovery::{validate_pac_url, WPAD_PATH};
const MAX_AUDIT_RECORDS: usize = 256;
const MAX_CHANGES: usize = 3;

/// Observed configuration outcome, never a traffic-coverage or client-trust claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteState {
    AppliedAndVerified,
    AlreadyApplied,
    RestoredAndVerified,
    AlreadyRestored,
    /// The request may have changed the controller. Re-read before any decision.
    Uncertain,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteResult {
    pub fingerprint: String,
    pub state: RemoteState,
    /// A fixed bounded code; response bodies and credentials never appear here.
    pub reason: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteAudit {
    pub fingerprint: String,
    pub network_id: String,
    pub action: &'static str,
    pub state: RemoteState,
    pub at: DateTime<Utc>,
}

/// Plan fingerprints detect accidental modification; they are not authorization.
/// The caller must authenticate the operator and retain the reviewed plan in
/// trusted server state rather than accept caller-reconstructed plans.
/// No persistent state or credentials are stored by this executor. Its caller
/// must retain the plan/result for restart recovery in an authorized store.
/// Only one selected network is supported per transaction; DNS and discovery
/// fields for that network are staged into one PUT, never separate writes.
pub struct RemoteExecutor<'a, T: WriteTransport + ?Sized> {
    config: &'a ControllerConfig,
    transport: &'a T,
    audit: std::collections::VecDeque<RemoteAudit>,
    dropped_audit_records: u64,
}

impl<'a, T: WriteTransport + ?Sized> RemoteExecutor<'a, T> {
    pub fn new(config: &'a ControllerConfig, transport: &'a T) -> Self {
        Self {
            config,
            transport,
            audit: Default::default(),
            dropped_audit_records: 0,
        }
    }

    pub fn audit(&self) -> &std::collections::VecDeque<RemoteAudit> {
        &self.audit
    }
    pub fn dropped_audit_records(&self) -> u64 {
        self.dropped_audit_records
    }

    /// Apply only a ready, unexpired, integrity-checked plan for the configured
    /// authority/site and installed application version. No controller request
    /// is made for invalid plan structure or out-of-scope resources.
    pub async fn apply(
        &mut self,
        plan: &SetupPlan,
        now: DateTime<Utc>,
    ) -> Result<RemoteResult, Error> {
        self.execute(plan, now, false).await
    }

    /// Compensate only owned fields whose current value is still proposed or
    /// already restored. Plan expiry does not prevent recovery; identity,
    /// integrity, field validation and current-state conflict guards still do.
    pub async fn rollback(
        &mut self,
        plan: &SetupPlan,
        now: DateTime<Utc>,
    ) -> Result<RemoteResult, Error> {
        self.execute(plan, now, true).await
    }

    /// Read-only recovery observation. No PUT is issued and an expired plan
    /// can still identify its owned fields. Scope, integrity and current
    /// controller identity must still agree. Mixed/drifted state is uncertain.
    pub async fn verify(
        &mut self,
        plan: &SetupPlan,
        now: DateTime<Utc>,
    ) -> Result<RemoteResult, Error> {
        let network = self.validate_plan(plan, now, true)?;
        self.verify_identity(plan).await?;
        let current = self.read_network(&plan.identity.site_id, network).await?;
        NetworkUpdate::from_observation(&current)?;
        let proposed = plan
            .changes
            .iter()
            .all(|change| get_field(&current, &change.field_path) == Some(&change.proposed));
        let restored = plan.changes.iter().all(|change| {
            let expected = match &change.before {
                BeforeValue::Absent => None,
                BeforeValue::Present(value) => Some(value),
            };
            get_field(&current, &change.field_path) == expected
        });
        self.verify_identity(plan).await?;
        let (state, reason) = if proposed {
            (RemoteState::AlreadyApplied, "current_fields_match")
        } else if restored {
            (RemoteState::AlreadyRestored, "current_fields_match")
        } else {
            (RemoteState::Uncertain, "verification_owned_fields_changed")
        };
        if self.audit.len() == MAX_AUDIT_RECORDS {
            self.audit.pop_front();
            self.dropped_audit_records = self.dropped_audit_records.saturating_add(1);
        }
        self.audit.push_back(RemoteAudit {
            fingerprint: plan.fingerprint.clone(),
            network_id: network.into(),
            action: "verify",
            state,
            at: now,
        });
        Ok(RemoteResult {
            fingerprint: plan.fingerprint.clone(),
            state,
            reason,
        })
    }

    async fn execute(
        &mut self,
        plan: &SetupPlan,
        now: DateTime<Utc>,
        restoring: bool,
    ) -> Result<RemoteResult, Error> {
        let network = self.validate_plan(plan, now, restoring)?;
        self.verify_identity(plan).await?;
        let current = self.read_network(&plan.identity.site_id, network).await?;
        let mut candidate = current.clone();
        for change in &plan.changes {
            let value = get_field(&current, &change.field_path);
            let before = match &change.before {
                BeforeValue::Absent => None,
                BeforeValue::Present(value) => Some(value),
            };
            // A prior uncertain/partial attempt is idempotent only while each
            // field remains one of the two values explicitly owned by the plan.
            if value != before && value != Some(&change.proposed) {
                return Err(Error::Conflict(change.field_path.clone()));
            }
            if restoring {
                match &change.before {
                    BeforeValue::Absent => remove_field(&mut candidate, &change.field_path)?,
                    BeforeValue::Present(value) => {
                        set_field(&mut candidate, &change.field_path, value.clone())?
                    }
                }
            } else {
                set_field(&mut candidate, &change.field_path, change.proposed.clone())?;
            }
        }
        // Validate both documents before writing. Never repair unsupported
        // controller shapes by silently filling defaults or deleting fields.
        let old_update = NetworkUpdate::from_observation(&current)?;
        let update = NetworkUpdate::from_observation(&candidate)?;
        if old_update.as_json() == update.as_json() {
            return Ok(self.record(
                plan,
                network,
                restoring,
                now,
                if restoring {
                    RemoteState::AlreadyRestored
                } else {
                    RemoteState::AlreadyApplied
                },
                "current_fields_match",
            ));
        }

        let response = self
            .transport
            .put_network(&plan.identity.site_id, network, &update)
            .await;
        // A failed exchange can occur after the server accepted the PUT. Do
        // not replay or claim rejection based on a timeout/status/body failure.
        let acknowledged = match response {
            Ok(response)
                if response.status == 200
                    && response.body.len() <= self.config.max_body_bytes() =>
            {
                serde_json::from_slice::<Value>(&response.body)
                    .ok()
                    .is_some_and(|body| body.get("id").and_then(Value::as_str) == Some(network))
            }
            _ => false,
        };
        if !acknowledged {
            return Ok(self.record(
                plan,
                network,
                restoring,
                now,
                RemoteState::Uncertain,
                "write_not_acknowledged",
            ));
        }
        let observed = match self.read_network(&plan.identity.site_id, network).await {
            Ok(value) => value,
            Err(_) => {
                return Ok(self.record(
                    plan,
                    network,
                    restoring,
                    now,
                    RemoteState::Uncertain,
                    "verification_unavailable",
                ));
            }
        };
        let observed_update = match NetworkUpdate::from_observation(&observed) {
            Ok(update) => update,
            Err(_) => {
                return Ok(self.record(
                    plan,
                    network,
                    restoring,
                    now,
                    RemoteState::Uncertain,
                    "verification_shape_changed",
                ));
            }
        };
        if observed_update.as_json() != update.as_json() {
            return Ok(self.record(
                plan,
                network,
                restoring,
                now,
                RemoteState::Uncertain,
                "verification_mismatch",
            ));
        }
        if self.verify_identity(plan).await.is_err() {
            return Ok(self.record(
                plan,
                network,
                restoring,
                now,
                RemoteState::Uncertain,
                "verification_identity_changed",
            ));
        }
        Ok(self.record(
            plan,
            network,
            restoring,
            now,
            if restoring {
                RemoteState::RestoredAndVerified
            } else {
                RemoteState::AppliedAndVerified
            },
            "controller_configuration_verified",
        ))
    }

    fn validate_plan<'p>(
        &self,
        plan: &'p SetupPlan,
        now: DateTime<Utc>,
        restoring: bool,
    ) -> Result<&'p str, Error> {
        if !plan_integrity_holds(plan) {
            return Err(Error::StalePlan);
        }
        if plan.disposition != PlanDisposition::Ready
            || plan.dependencies.iter().any(|d| !d.satisfied)
            || plan.selected_network_ids.len() != 1
            || plan.changes.is_empty()
            || plan.changes.len() > MAX_CHANGES
        {
            return Err(Error::InvalidPlan(
                "executor requires one ready selected network and bounded changes".into(),
            ));
        }
        if !restoring && now >= plan.expires_at {
            return Err(Error::PlanExpired);
        }
        if now < plan.created_at {
            return Err(Error::StalePlan);
        }
        if plan.identity.authority != self.config.authority()
            || plan.identity.api_doc_version != API_DOC_VERSION
            || plan.identity.application_version.is_none()
        {
            return Err(Error::InvalidPlan(
                "controller identity is not verified".into(),
            ));
        }
        validate_resource_id(&plan.identity.site_id)?;
        if !self.config.is_site_allowed(&plan.identity.site_id) {
            return Err(Error::SiteNotAllowed(plan.identity.site_id.clone()));
        }
        let network = plan.selected_network_ids[0].as_str();
        validate_resource_id(network)?;
        let mut fields = std::collections::BTreeSet::new();
        for change in &plan.changes {
            if change.network_id != network || !fields.insert(change.field_path.as_str()) {
                return Err(Error::InvalidPlan(
                    "change scope or field uniqueness is invalid".into(),
                ));
            }
            validate_field_value(&change.field_path, &change.proposed)?;
            if let BeforeValue::Present(value) = &change.before {
                validate_field_value(&change.field_path, value)?;
            }
        }
        Ok(network)
    }

    async fn verify_identity(&self, plan: &SetupPlan) -> Result<(), Error> {
        let response = self.transport.get(Endpoint::Info).await?;
        status(&response, "info")?;
        if response.body.len() > self.config.max_body_bytes() {
            return Err(Error::LimitExceeded("info"));
        }
        let info: ApplicationInfo =
            serde_json::from_slice(&response.body).map_err(|_| Error::Malformed("info"))?;
        let identity = ControllerIdentity {
            authority: self.config.authority().into(),
            site_id: plan.identity.site_id.clone(),
            application_version: Some(info.application_version),
            api_doc_version: API_DOC_VERSION.into(),
        };
        if !identity_matches(plan, &identity) {
            return Err(Error::StalePlan);
        }
        Ok(())
    }

    async fn read_network(&self, site: &str, network: &str) -> Result<Value, Error> {
        let response = self
            .transport
            .get(Endpoint::Network { site, network })
            .await?;
        status(&response, "network")?;
        if response.body.len() > self.config.max_body_bytes() {
            return Err(Error::LimitExceeded("network"));
        }
        let value: Value =
            serde_json::from_slice(&response.body).map_err(|_| Error::Malformed("network"))?;
        if value.get("id").and_then(Value::as_str) != Some(network) {
            return Err(Error::Malformed("network"));
        }
        Ok(value)
    }

    fn record(
        &mut self,
        plan: &SetupPlan,
        network: &str,
        restoring: bool,
        at: DateTime<Utc>,
        state: RemoteState,
        reason: &'static str,
    ) -> RemoteResult {
        if self.audit.len() == MAX_AUDIT_RECORDS {
            self.audit.pop_front();
            self.dropped_audit_records = self.dropped_audit_records.saturating_add(1);
        }
        self.audit.push_back(RemoteAudit {
            fingerprint: plan.fingerprint.clone(),
            network_id: network.into(),
            action: if restoring { "rollback" } else { "apply" },
            state,
            at,
        });
        RemoteResult {
            fingerprint: plan.fingerprint.clone(),
            state,
            reason,
        }
    }
}

fn status(response: &RawResponse, label: &'static str) -> Result<(), Error> {
    match response.status {
        200 => Ok(()),
        401 | 403 => Err(Error::AuthDenied),
        404 => Err(Error::Missing),
        405 | 501 => Err(Error::Unsupported(label)),
        _ => Err(Error::Unavailable(label)),
    }
}

fn validate_field_value(path: &str, value: &Value) -> Result<(), Error> {
    match path {
        IPV4_DNS_PATH | IPV6_DNS_PATH => {
            let values = value
                .as_array()
                .filter(|v| !v.is_empty() && v.len() <= 4)
                .ok_or_else(|| Error::InvalidPlan("DNS override has invalid bounds".into()))?;
            for item in values {
                let ip: IpAddr = item
                    .as_str()
                    .ok_or_else(|| Error::InvalidPlan("DNS override is not an IP list".into()))?
                    .parse()
                    .map_err(|_| Error::InvalidPlan("DNS override is not an IP list".into()))?;
                if ip.is_ipv4() != (path == IPV4_DNS_PATH)
                    || ip.is_unspecified()
                    || ip.is_multicast()
                {
                    return Err(Error::InvalidPlan(
                        "DNS override address family or destination is invalid".into(),
                    ));
                }
            }
        }
        WPAD_PATH => {
            let text = value
                .as_str()
                .filter(|v| !v.is_empty() && v.len() <= 2048)
                .ok_or_else(|| {
                    Error::InvalidPlan("proxy discovery URL has invalid bounds".into())
                })?;
            validate_pac_url(text)?;
        }
        _ => {
            return Err(Error::InvalidPlan(
                "field is not a supported DNS or discovery setting".into(),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod validation_tests {
    use super::*;
    #[test]
    fn discovery_plan_validation_reuses_the_pac_contract() {
        for bad in [
            "http://wpad.test:0/wpad.dat",
            "http://wpad.test/a\\b",
            "http://wpad.test/a\"b",
            "http://wpad.test/a\nb",
            "http://user:secret@wpad.test/x",
            "http://wpad.test/x?token=secret",
        ] {
            assert!(
                validate_field_value(WPAD_PATH, &Value::String(bad.into())).is_err(),
                "{bad:?}"
            );
        }
        assert!(validate_field_value(
            WPAD_PATH,
            &Value::String("https://wpad.test/wpad.dat".into())
        )
        .is_ok());
    }
}
