//! Reviewable guest access through the existing session transport. Application
//! scope is opaque here: only the caller can validate its current family grant.
use crate::{
    guest::{GuestChange, GuestResult},
    planner::fingerprint_of,
    session::SessionClient,
    session_guest::SessionGuest,
    BeforeValue, ControllerIdentity, Error, PlanDisposition, PlannedChange, RemoteResult,
    RemoteState, SetupPlan,
};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const CONTRACT: &str = "session-family-guest-access-v1";
pub const MINUTES: u16 = 60;
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Access {
    mac: String,
    wifi_id: String,
    association_hash: String,
    application_scope: String,
    authorized: bool,
    minutes: u16,
}
fn invalid() -> Error {
    Error::Malformed("guest access plan")
}
/// Frozen review time and expiry supplied by the caller's clock.
pub struct GuestReviewWindow {
    pub now: DateTime<Utc>,
    pub not_after: DateTime<Utc>,
}
pub async fn preview(
    client: &SessionClient,
    guest: &SessionGuest,
    network: &str,
    wifi: &str,
    site: &str,
    application_scope: String,
    window: GuestReviewWindow,
) -> Result<SetupPlan, Error> {
    let GuestReviewWindow { now, not_after } = window;
    if not_after <= now
        || guest.authorized()
        || application_scope.is_empty()
        || application_scope.len() > 1024
        || application_scope.chars().any(char::is_control)
    {
        return Err(invalid());
    }
    // Re-read: a caller cannot attach an association from another controller,
    // site or Wi-Fi to this plan's visible scope.
    let current = client
        .guest_association(site, network, wifi, guest.mac_address())
        .await?;
    if current.association_fingerprint() != guest.association_fingerprint() || current.authorized()
    {
        return Err(Error::StalePlan);
    }
    let access = Access {
        mac: guest.mac_address().into(),
        wifi_id: wifi.into(),
        association_hash: guest.association_fingerprint(),
        application_scope,
        authorized: true,
        minutes: MINUTES,
    };
    let mut plan=SetupPlan{
        fingerprint:String::new(), identity:ControllerIdentity{authority:client.authority(),site_id:site.into(),
            api_doc_version:CONTRACT.into(),application_version:client.application_version_for_site(site).await?},
        created_at:now,expires_at:(now+Duration::minutes(5)).min(not_after),disposition:PlanDisposition::Ready,
        selected_network_ids:vec![network.into()],changes:vec![PlannedChange{network_id:network.into(),
            field_path:"guest.access".into(),before:BeforeValue::Present(json!({"authorized":false})),
            proposed:serde_json::to_value(access).map_err(|_|invalid())?,
            note:Some("Connect this parent-approved phone for 60 minutes. Certificate approval is separate.".into())}],
        dependencies:vec![],manual_steps:vec![],verification_steps:vec!["Check the current guest association and access state.".into()]};
    plan.fingerprint = fingerprint_of(&plan);
    Ok(plan)
}
pub fn application_scope(plan: &SetupPlan) -> Result<String, Error> {
    Ok(payload(plan)?.application_scope)
}
fn payload(plan: &SetupPlan) -> Result<Access, Error> {
    if !crate::plan_integrity_holds(plan)
        || plan.identity.api_doc_version != CONTRACT
        || plan.disposition != PlanDisposition::Ready
        || plan.selected_network_ids.len() != 1
        || plan.changes.len() != 1
        || !plan.dependencies.is_empty()
        || !plan.manual_steps.is_empty()
        || plan.expires_at <= plan.created_at
        || plan.expires_at > plan.created_at + Duration::minutes(5)
    {
        return Err(invalid());
    }
    let change = &plan.changes[0];
    if change.field_path != "guest.access"
        || change.network_id != plan.selected_network_ids[0]
        || !matches!(&change.before,BeforeValue::Present(v) if *v==json!({"authorized":false}))
    {
        return Err(invalid());
    }
    let access: Access = serde_json::from_value(change.proposed.clone()).map_err(|_| invalid())?;
    if !access.authorized
        || access.minutes != MINUTES
        || access.application_scope.is_empty()
        || access.application_scope.len() > 1024
        || access.application_scope.chars().any(char::is_control)
        || access.association_hash.len() != 64
        || !access
            .association_hash
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(invalid());
    }
    crate::config::validate_resource_id(&access.wifi_id)?;
    crate::config::validate_resource_id(&plan.selected_network_ids[0])?;
    crate::config::validate_resource_id(&plan.identity.site_id)?;
    Ok(access)
}
pub struct GuestAccessExecutor<'a> {
    client: &'a SessionClient,
}
impl<'a> GuestAccessExecutor<'a> {
    pub fn new(client: &'a SessionClient) -> Self {
        Self { client }
    }
    async fn observe(
        &self,
        plan: &SetupPlan,
        now: DateTime<Utc>,
        apply: bool,
    ) -> Result<SessionGuest, Error> {
        let access = payload(plan)?;
        if plan.identity.authority != self.client.authority()
            || (apply && (now >= plan.expires_at || now < plan.created_at - Duration::seconds(60)))
        {
            return Err(Error::StalePlan);
        }
        if self
            .client
            .application_version_for_site(&plan.identity.site_id)
            .await?
            != plan.identity.application_version
        {
            return Err(Error::StalePlan);
        }
        let guest = self
            .client
            .guest_association(
                &plan.identity.site_id,
                &plan.selected_network_ids[0],
                &access.wifi_id,
                &access.mac,
            )
            .await?;
        if guest.association_fingerprint() != access.association_hash {
            return Err(Error::StalePlan);
        }
        if apply && Utc::now() >= plan.expires_at {
            return Err(Error::StalePlan);
        }
        Ok(guest)
    }
    pub async fn verify(
        &self,
        plan: &SetupPlan,
        now: DateTime<Utc>,
    ) -> Result<RemoteResult, Error> {
        let guest = self.observe(plan, now, false).await?;
        Ok(result(
            plan,
            if guest.authorized() {
                RemoteState::AlreadyApplied
            } else {
                RemoteState::AlreadyRestored
            },
        ))
    }
    pub async fn apply(&self, plan: &SetupPlan, now: DateTime<Utc>) -> Result<RemoteResult, Error> {
        self.change(plan, now, false).await
    }
    pub async fn rollback(
        &self,
        plan: &SetupPlan,
        now: DateTime<Utc>,
    ) -> Result<RemoteResult, Error> {
        self.change(plan, now, true).await
    }
    async fn change(
        &self,
        plan: &SetupPlan,
        now: DateTime<Utc>,
        restore: bool,
    ) -> Result<RemoteResult, Error> {
        let guest = self.observe(plan, now, !restore).await?;
        if guest.authorized() != restore {
            return Ok(result(
                plan,
                if restore {
                    RemoteState::AlreadyRestored
                } else {
                    RemoteState::AlreadyApplied
                },
            ));
        }
        let action = if restore {
            GuestChange::Revoke
        } else {
            GuestChange::Authorize { minutes: MINUTES }
        };
        let outcome = if restore {
            self.client.change_session_guest(&guest, action).await?
        } else {
            self.client
                .change_session_guest_before(&guest, action, plan.expires_at)
                .await?
        };
        Ok(result(
            plan,
            match outcome {
                GuestResult::Uncertain => RemoteState::Uncertain,
                GuestResult::Verified if restore => RemoteState::RestoredAndVerified,
                GuestResult::Verified => RemoteState::AppliedAndVerified,
            },
        ))
    }
}
fn result(plan: &SetupPlan, state: RemoteState) -> RemoteResult {
    RemoteResult {
        fingerprint: plan.fingerprint.clone(),
        state,
        reason: "guest_current_association",
    }
}
