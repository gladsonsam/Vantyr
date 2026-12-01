//! Per-inner-request policy context captured only after CONNECT authentication.
//!
//! It carries no raw credential or receipt. Each HTTP head rechecks current
//! authority and the originally proven identity before policy evaluation.

use std::fmt;
use std::sync::Arc;

use chrono::Utc;
use rama::extensions::Extension;
use rama::http::Request;
use uuid::Uuid;
use vantyr_network_policy::{evaluate, Action, Decision, Device, EvaluationContext, Policy};

use crate::auth::{
    AuthError, AuthState, AuthenticatedClient, InspectedAuthorization, InspectedIdentity,
};
use crate::config::map_rule_path;
use crate::generation::AdmissionGate;
use crate::observations::{HttpObservation, HttpVisibility, ProxyObservations};

#[derive(Clone)]
pub(crate) struct InspectPolicy {
    auth: Arc<AuthState>,
    authorization: InspectedAuthorization,
    identity: InspectedIdentity,
    policy: Arc<Policy>,
    filter: Option<Arc<vantyr_network_filter::FilterSnapshot>>,
    device: Device,
    credential_id: Uuid,
    observations: ProxyObservations,
    heartbeat_ttl_secs: u64,
    admission: AdmissionGate,
}

impl fmt::Debug for InspectPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InspectPolicy")
            .field("policy_revision", &self.policy.revision)
            .finish_non_exhaustive()
    }
}
impl Extension for InspectPolicy {}

pub(crate) enum InnerPolicyError {
    Auth(AuthError),
    InvalidPath,
}

/// Policy inputs captured from one accepted request snapshot.
pub(crate) struct InspectionPolicySnapshot {
    pub policy: Arc<Policy>,
    pub filter: Option<Arc<vantyr_network_filter::FilterSnapshot>>,
    pub device: Device,
}
impl InspectPolicy {
    pub(crate) fn new(
        auth: Arc<AuthState>,
        client: &AuthenticatedClient,
        snapshot: InspectionPolicySnapshot,
        observations: ProxyObservations,
        heartbeat_ttl_secs: u64,
        admission: AdmissionGate,
    ) -> Self {
        let InspectionPolicySnapshot {
            policy,
            filter,
            mut device,
        } = snapshot;
        let (authorization, identity) = client.capture_inspected();
        if let Some(profile) = authorization.profile() {
            device.default_profile = profile.to_owned();
        }
        Self {
            auth,
            authorization,
            identity,
            policy,
            filter,
            device,
            credential_id: client.id,
            observations,
            heartbeat_ttl_secs,
            admission,
        }
    }

    pub(crate) fn evaluate(
        &self,
        request: &Request,
        host: &str,
        authority: &str,
    ) -> Result<(Decision, HttpObservation), InnerPolicyError> {
        let now = Utc::now();
        if self.authorization.device_id() != self.device.id.to_string() {
            return Err(InnerPolicyError::Auth(AuthError::Invalid));
        }
        let identity = self
            .auth
            .revalidate_inspected(&self.authorization, &self.identity, now)
            .map_err(InnerPolicyError::Auth)?;
        // Inspect only a path extracted by the maintained URI parser. The
        // shared config adapter canonicalizes a copy and refuses ambiguous
        // delimiters/controls. Query/fragment bytes are never policy or event
        // input. The original forwarded request URI is left unchanged.
        let path = map_rule_path(request.uri().path_or_root().as_ref())
            .map_err(|_| InnerPolicyError::InvalidPath)?;
        let mut decision = evaluate(
            &self.policy,
            &EvaluationContext {
                now,
                device: &self.device,
                session: identity.as_ref().map(|v| &v.session),
                assignments: identity
                    .as_ref()
                    .map(|v| v.assignments.as_slice())
                    .unwrap_or(&[]),
                connections: &[],
                action: Action::HttpRequest {
                    host: host.to_owned(),
                    path: path.clone(),
                },
                heartbeat_ttl_secs: self.heartbeat_ttl_secs,
            },
        );
        let filter_source = crate::blocking::apply(self.filter.as_deref(), host, &mut decision);
        let method = match request.method().as_str() {
            "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE" | "OPTIONS" => {
                request.method().as_str()
            }
            _ => "OTHER",
        };
        let event = HttpObservation {
            event_id: uuid::Uuid::new_v4(),
            at: now,
            household_id: self.policy.household_id,
            device_id: self.device.id,
            credential_id: self.credential_id,
            verified_person_id: identity.as_ref().and_then(|v| v.person),
            visibility: HttpVisibility::InspectedHttps,
            method: method.into(),
            origin: format!("https://{authority}"),
            path,
            allowed: decision.allow,
            reason_code: decision.reason_code.clone(),
            filter_source,
            response_status: None,
            policy_revision: self.policy.revision,
        };
        Ok((decision, event))
    }

    pub(crate) fn forwarding_admitted(&self) -> bool {
        self.admission.admit()
    }

    pub(crate) fn stopping(&self) -> bool {
        self.admission.is_closed()
    }

    pub(crate) fn record(&self, mut event: HttpObservation, status: Option<u16>) {
        event.response_status = status;
        self.observations.record(event, Utc::now());
    }
}
