//! One reviewed SSID switch, using the existing verified controller session.
//! Secret-bearing recovery material must be encrypted by the application before
//! any write. Checkpoints run under its current parent authority and lease.
use crate::{
    config::validate_resource_id, session::SessionClient, session_enterprise::EnterpriseInventory,
    ControllerIdentity, Error,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::net::Ipv4Addr;

pub const CONTRACT: &str = "session-personal-wifi-v1";
const OWNED: &[&str] = &[
    "security",
    "wpa_mode",
    "radiusprofile_id",
    "x_passphrase",
    "radius_mac_auth_enabled",
    "hotspot2conf_enabled",
];
fn invalid() -> Error {
    Error::InvalidPlan("Personal Wi-Fi review is invalid".into())
}
fn digest(v: &impl Serialize) -> Result<String, Error> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(v).map_err(|_| invalid())?)
    ))
}
fn owned(row: &Value) -> Value {
    Value::Object(
        OWNED
            .iter()
            .filter_map(|k| row.get(*k).map(|v| ((*k).into(), v.clone())))
            .collect(),
    )
}
fn unrelated(row: &Value) -> Result<Value, Error> {
    let mut row = row.as_object().ok_or_else(invalid)?.clone();
    for k in OWNED {
        row.remove(*k);
    }
    Ok(Value::Object(row))
}
fn patched(row: &Value, fields: &Value) -> Result<Value, Error> {
    let mut row = row.as_object().ok_or_else(invalid)?.clone();
    for k in OWNED {
        row.remove(*k);
    }
    for (k, v) in fields.as_object().ok_or_else(invalid)? {
        row.insert(k.clone(), v.clone());
    }
    Ok(Value::Object(row))
}
fn endpoint_valid(ip: Ipv4Addr) -> bool {
    ip.is_private() && !ip.is_loopback() && !ip.is_unspecified() && !ip.is_broadcast()
}

/// Safe review fields only. No password, RADIUS secret or raw controller row.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EnterpriseReview {
    pub identity: ControllerIdentity,
    pub network_id: String,
    pub wifi_id: String,
    pub wifi_label: String,
    pub normalizes_options: bool,
    pub radius_address: Ipv4Addr,
    pub radius_port: u16,
    pub nas_addresses: Vec<std::net::IpAddr>,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub fingerprint: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PrivatePlan {
    review: EnterpriseReview,
    before: Value,
    unrelated: Value,
    secret: String,
}
/// Deliberately no Debug/Serialize/Clone. Only the encrypted custody boundary
/// may persist `private_backup`; public API responses use `review()`.
pub struct EnterprisePlan(PrivatePlan);
impl EnterprisePlan {
    pub fn new(
        identity: ControllerIdentity,
        network: &str,
        wifi: &str,
        inventory: &EnterpriseInventory,
        radius_address: Ipv4Addr,
        radius_port: u16,
        secret: SecretString,
        now: DateTime<Utc>,
    ) -> Result<Self, Error> {
        if identity.api_doc_version != CONTRACT
            || !endpoint_valid(radius_address)
            || radius_port == 0
        {
            return Err(invalid());
        }
        validate_resource_id(&identity.site_id)?;
        let candidate = inventory.candidate(network, wifi)?;
        let row = inventory.wifi_row(wifi)?;
        let options = inventory.security_options(wifi)?;
        let private_keys = match row.get("private_preshared_keys") {
            None | Some(Value::Null) => false,
            Some(Value::Array(keys)) => !keys.is_empty(),
            _ => true,
        };
        if candidate
            .issues
            .iter()
            .any(|i| i != &crate::session_enterprise::PreparationIssue::UnknownSecurityOptions)
            || options.values().any(|v| *v == Some(true))
            || private_keys
            || !matches!(candidate.current_security.as_str(), "wpapsk" | "open")
        {
            // Replacing an existing enterprise provider needs its own reviewed
            // authority and renewal contract, not name-based adoption.
            return Err(Error::Unsupported("personal Wi-Fi preparation"));
        }
        if !matches!(secret.expose_secret().len(), 48 | 64)
            || !secret
                .expose_secret()
                .bytes()
                .all(|b| b.is_ascii_hexdigit())
        {
            return Err(invalid());
        }
        let row = inventory.wifi_row(wifi)?;
        if row
            .get("wpa_mode")
            .and_then(Value::as_str)
            .is_some_and(|v| v != "wpa2")
            || ["wpa3_support", "wpa3_transition"]
                .iter()
                .any(|key| row.get(*key).is_some_and(|v| v != &Value::Bool(false)))
        {
            return Err(Error::Unsupported("personal Wi-Fi security mode"));
        }
        let mut nas_addresses: Vec<_> = candidate
            .access_points
            .iter()
            .filter_map(|a| a.address)
            .collect();
        nas_addresses.sort();
        nas_addresses.dedup();
        let review = EnterpriseReview {
            identity,
            network_id: network.into(),
            wifi_id: wifi.into(),
            wifi_label: candidate.label,
            normalizes_options: ["radius_mac_auth_enabled", "hotspot2conf_enabled"]
                .iter()
                .any(|k| row.get(*k) != Some(&Value::Bool(false))),
            radius_address,
            radius_port,
            nas_addresses,
            created_at: now,
            expires_at: now + Duration::minutes(5),
            fingerprint: String::new(),
        };
        let mut plan = Self(PrivatePlan {
            review,
            before: owned(row),
            unrelated: unrelated(row)?,
            secret: secret.expose_secret().into(),
        });
        plan.0.review.fingerprint = plan.calculate()?;
        Ok(plan)
    }
    fn calculate(&self) -> Result<String, Error> {
        // Fingerprint is a consistency check, not proof of parent authority.
        let mut review = self.0.review.clone();
        review.fingerprint.clear();
        digest(&(&review, &self.0.before, &self.0.unrelated, &self.0.secret))
    }
    pub fn review(&self) -> &EnterpriseReview {
        &self.0.review
    }
    pub(crate) async fn original_created_wifi(
        &self,
        client: &SessionClient,
        journal: &EnterpriseJournal,
        raw: &Value,
        creation_key: &SecretString,
        original_fingerprint: &str,
    ) -> Result<Value, Error> {
        self.validate(client, Utc::now(), true)?;
        journal.validate(self)?;
        if !journal.applied || journal.recovered || journal.restore_started {
            return Err(Error::StalePlan);
        }
        let profile = journal.profile_id.as_deref().ok_or(Error::StalePlan)?;
        let inventory = client
            .enterprise_inventory(&self.review().identity.site_id)
            .await?;
        self.matches_after(inventory.wifi_row(&self.review().wifi_id)?, profile)?;
        let profile_row = inventory.profile_row(profile)?;
        profile_matches(self, profile_row)?;
        if journal.profile_fingerprint.as_ref() != Some(&profile_hash(profile_row)?) {
            return Err(Error::StalePlan);
        }
        for (key, value) in self.after(profile).as_object().ok_or_else(invalid)? {
            if raw.get(key) != Some(value) {
                return Err(Error::StalePlan);
            }
        }
        reconstruct_created_wifi(raw, creation_key, original_fingerprint)
    }

    pub fn private_backup(&self) -> Result<SecretString, Error> {
        let s = serde_json::to_string(&self.0).map_err(|_| invalid())?;
        if s.len() > 256 * 1024 {
            return Err(Error::LimitExceeded("personal Wi-Fi backup"));
        }
        Ok(s.into())
    }
    /// Input must come from authenticated, purpose-scoped application custody,
    /// never a browser's JSON or an untrusted journal.
    pub fn from_private_backup(secret: &SecretString) -> Result<Self, Error> {
        if secret.expose_secret().len() > 256 * 1024 {
            return Err(invalid());
        }
        let plan = Self(serde_json::from_str(secret.expose_secret()).map_err(|_| invalid())?);
        if plan.calculate()? != plan.0.review.fingerprint {
            return Err(invalid());
        }
        Ok(plan)
    }
    pub fn validate(
        &self,
        client: &SessionClient,
        now: DateTime<Utc>,
        recovery: bool,
    ) -> Result<(), Error> {
        let r = self.review();
        if r.identity.api_doc_version != CONTRACT
            || r.identity.authority != client.authority()
            || r.expires_at - r.created_at != Duration::minutes(5)
            || r.created_at > now + Duration::seconds(60)
            || self.calculate()? != r.fingerprint
            || !endpoint_valid(r.radius_address)
            || r.radius_port == 0
        {
            return Err(invalid());
        }
        validate_resource_id(&r.network_id)?;
        validate_resource_id(&r.wifi_id)?;
        client.selected(&r.identity.site_id)?;
        if !recovery && now >= r.expires_at {
            return Err(Error::PlanExpired);
        }
        Ok(())
    }
    fn profile(&self) -> Value {
        let r = self.review();
        json!({"name":format!("Vantyr {}",&r.fingerprint[..16]),"use_usg_auth_server":false,
            "use_usg_acct_server":false,"accounting_enabled":false,"interim_update_enabled":false,
            "interim_update_interval":3600,"x_ca_crts":[],
            "tls_enabled":false,"vlan_enabled":false,"vlan_wlan_mode":"disabled",
            "auth_servers":[{"ip":r.radius_address.to_string(),"port":r.radius_port,"x_secret":self.0.secret}],"acct_servers":[]})
    }
    fn prepared(&self) -> Value {
        let mut before = self.0.before.clone();
        before["radius_mac_auth_enabled"] = json!(false);
        before["hotspot2conf_enabled"] = json!(false);
        before
    }
    fn matches_prepared(&self, row: &Value) -> Result<(), Error> {
        if unrelated(row)? != self.0.unrelated || owned(row) != self.prepared() {
            return Err(Error::StalePlan);
        }
        Ok(())
    }
    fn after(&self, id: &str) -> Value {
        json!({"security":"wpaeap","wpa_mode":"wpa2","radiusprofile_id":id,"radius_mac_auth_enabled":false,"hotspot2conf_enabled":false})
    }
    fn matches_before(&self, row: &Value) -> Result<(), Error> {
        if unrelated(row)? != self.0.unrelated || owned(row) != self.0.before {
            return Err(Error::StalePlan);
        }
        Ok(())
    }
    fn matches_restored(&self, row: &Value) -> Result<(), Error> {
        let mut expected = self.0.before.clone();
        // Some controllers retain explicit disabled defaults after preparation.
        // Only these two false flags may differ; credentials, authentication
        // mode and every unrelated field still have to match the backup.
        for key in ["radius_mac_auth_enabled", "hotspot2conf_enabled"] {
            if expected.get(key).is_none() && row.get(key) == Some(&Value::Bool(false)) {
                expected[key] = Value::Bool(false);
            }
        }
        if unrelated(row)? != self.0.unrelated || owned(row) != expected {
            return Err(Error::StalePlan);
        }
        Ok(())
    }
    fn matches_after(&self, row: &Value, id: &str) -> Result<(), Error> {
        // Do not send an invalid empty PSK when enabling EAP. Controllers may
        // clear the inactive field or retain the exact previous value. A
        // different secret still indicates drift and must stop recovery.
        let mut fields = owned(row);
        fields
            .as_object_mut()
            .ok_or_else(invalid)?
            .remove("x_passphrase");
        let mut expected = self.after(id);
        expected.as_object_mut().unwrap().remove("x_passphrase");
        if unrelated(row)? != self.0.unrelated
            || fields != expected
            || row.get("x_passphrase").is_some_and(|v| {
                !v.is_null()
                    && v.as_str() != Some("")
                    && self.0.before.get("x_passphrase") != Some(v)
            })
        {
            return Err(Error::StalePlan);
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EnterpriseJournal {
    pub plan_fingerprint: String,
    pub security_write_started: bool,
    pub security_prepared: bool,
    pub profile_create_started: bool,
    #[serde(default)]
    pub profile_absence_confirmed: bool,
    pub profile_id: Option<String>,
    pub profile_fingerprint: Option<String>,
    pub wifi_write_started: bool,
    pub applied: bool,
    pub restore_started: bool,
    pub restored: bool,
    pub profile_delete_started: bool,
    pub recovered: bool,
}
impl EnterpriseJournal {
    pub fn new(plan: &EnterprisePlan) -> Self {
        Self {
            plan_fingerprint: plan.review().fingerprint.clone(),
            security_write_started: false,
            security_prepared: false,
            profile_create_started: false,
            profile_absence_confirmed: false,
            profile_id: None,
            profile_fingerprint: None,
            wifi_write_started: false,
            applied: false,
            restore_started: false,
            restored: false,
            profile_delete_started: false,
            recovered: false,
        }
    }
    fn validate(&self, plan: &EnterprisePlan) -> Result<(), Error> {
        if self.plan_fingerprint != plan.review().fingerprint
            || self.profile_id.is_some() && !self.profile_create_started
            || self.profile_create_started && !self.security_prepared
            || self.security_prepared
                && plan.review().normalizes_options
                && !self.security_write_started
            || self.profile_fingerprint.is_some() && self.profile_id.is_none()
            || self.wifi_write_started && self.profile_fingerprint.is_none()
            || self.applied && !self.wifi_write_started
            || self.restore_started && !(self.wifi_write_started || self.security_write_started)
            || self.restored && !self.restore_started
            || self.profile_delete_started
                && (self.wifi_write_started || self.security_write_started)
                && !self.restored
            || self.profile_delete_started && self.profile_id.is_none()
            || self.security_write_started && !plan.review().normalizes_options
            || self.recovered && self.profile_id.is_some() && !self.profile_delete_started
            || self.profile_absence_confirmed
                && (self.profile_id.is_some() || self.wifi_write_started)
            || self.recovered
                && self.profile_create_started
                && self.profile_id.is_none()
                && !self.profile_absence_confirmed
            || self.recovered
                && (self.wifi_write_started || self.security_write_started)
                && !self.restored
        {
            return Err(invalid());
        }
        if let Some(id) = &self.profile_id {
            validate_resource_id(id)?;
        }
        Ok(())
    }
}
#[async_trait]
pub trait EnterpriseCheckpoint: Send + Sync {
    /// Persist the journal before returning a fresh authority/lease clock.
    /// The encrypted plan backup must already exist before the first call.
    async fn save(&self, journal: &EnterpriseJournal) -> Result<DateTime<Utc>, Error>;
}
pub struct EnterpriseExecutor<'a> {
    client: &'a SessionClient,
}
impl<'a> EnterpriseExecutor<'a> {
    pub fn new(client: &'a SessionClient) -> Self {
        Self { client }
    }
    async fn inventory(&self, plan: &EnterprisePlan) -> Result<EnterpriseInventory, Error> {
        let r = plan.review();
        if self
            .client
            .application_version_for_site(&r.identity.site_id)
            .await?
            != r.identity.application_version
        {
            return Err(Error::StalePlan);
        }
        self.client.enterprise_inventory(&r.identity.site_id).await
    }
    async fn checkpoint(
        &self,
        p: &EnterprisePlan,
        j: &EnterpriseJournal,
        h: &impl EnterpriseCheckpoint,
        recovery: bool,
    ) -> Result<(), Error> {
        j.validate(p)?;
        p.validate(self.client, h.save(j).await?, recovery)
    }
    pub async fn apply(
        &self,
        p: &EnterprisePlan,
        j: &mut EnterpriseJournal,
        h: &impl EnterpriseCheckpoint,
        now: DateTime<Utc>,
    ) -> Result<(), Error> {
        p.validate(self.client, now, false)?;
        j.validate(p)?;
        if j.restore_started
            || j.profile_delete_started
            || j.recovered
            || j.profile_absence_confirmed
        {
            return Err(invalid());
        }
        let r = p.review();
        let inv = self.inventory(p).await?;
        if !j.wifi_write_started {
            if j.security_write_started || j.security_prepared {
                p.matches_prepared(inv.wifi_row(&r.wifi_id)?)?;
            } else {
                p.matches_before(inv.wifi_row(&r.wifi_id)?)?;
            }
            if inv
                .candidate(&r.network_id, &r.wifi_id)?
                .access_points
                .iter()
                .filter_map(|a| a.address)
                .collect::<std::collections::BTreeSet<_>>()
                != r.nas_addresses.iter().copied().collect()
            {
                return Err(Error::StalePlan);
            }
        }
        if !j.security_prepared {
            if r.normalizes_options && !j.security_write_started {
                let row = inv.wifi_row(&r.wifi_id)?;
                p.matches_before(row)?;
                j.security_write_started = true;
                self.checkpoint(p, j, h, false).await?;
                self.client
                    .enterprise_mutation(
                        &r.identity.site_id,
                        Mutation::UpdateWifi(r.wifi_id.clone(), patched(row, &p.prepared())?),
                    )
                    .await?;
            }
            let fresh = self.inventory(p).await?;
            // Prove the explicit options while the original sign-in still works.
            p.matches_prepared(fresh.wifi_row(&r.wifi_id)?)?;
            j.security_prepared = true;
            self.checkpoint(p, j, h, false).await?;
        }
        let inv = self.inventory(p).await?;
        if !j.profile_create_started {
            if inv.radius_profiles().len() >= 400 {
                return Err(Error::LimitExceeded("RADIUS profiles"));
            }
            j.profile_create_started = true;
            self.checkpoint(p, j, h, false).await?;
            let result = self
                .client
                .enterprise_mutation(&r.identity.site_id, Mutation::CreateProfile(p.profile()))
                .await?;
            let id = result
                .get("data")
                .and_then(Value::as_array)
                .filter(|v| v.len() == 1)
                .and_then(|v| v[0].get("_id"))
                .and_then(Value::as_str)
                .ok_or(Error::Malformed("RADIUS creation acknowledgement"))?;
            validate_resource_id(id)?;
            if inv.has_profile(id) {
                return Err(Error::Conflict(
                    "RADIUS creation returned a prior resource".into(),
                ));
            }
            j.profile_id = Some(id.into());
            self.checkpoint(p, j, h, false).await?;
        }
        let id = j
            .profile_id
            .as_deref()
            .ok_or(Error::Conflict(
                "RADIUS creation acknowledgement is unknown".into(),
            ))?
            .to_owned();
        let inv = self.inventory(p).await?;
        let profile = inv.profile_row(&id)?;
        profile_matches(p, profile)?;
        let hash = profile_hash(profile)?;
        if j.profile_fingerprint.as_ref().is_some_and(|h| h != &hash) {
            return Err(Error::StalePlan);
        }
        if j.profile_fingerprint.is_none() {
            j.profile_fingerprint = Some(hash);
            self.checkpoint(p, j, h, false).await?;
        }
        let row = inv.wifi_row(&r.wifi_id)?;
        if j.wifi_write_started {
            // Lost acknowledgement is reconciled by read only; never replay PUT.
            p.matches_after(row, &id)?;
        } else {
            p.matches_prepared(row)?;
            j.wifi_write_started = true;
            self.checkpoint(p, j, h, false).await?;
            self.client
                .enterprise_mutation(
                    &r.identity.site_id,
                    Mutation::UpdateWifi(r.wifi_id.clone(), patched(row, &p.after(&id))?),
                )
                .await?;
            let fresh = self.inventory(p).await?;
            p.matches_after(fresh.wifi_row(&r.wifi_id)?, &id)?;
        }
        j.applied = true;
        self.checkpoint(p, j, h, false).await
    }
    /// Explicit operator reconciliation only: never adopts a profile by name
    /// and never replays creation. No non-builtin profile and an untouched
    /// authentication method are required before ordinary guarded restoration.
    pub async fn rollback_confirming_absent_profile(
        &self,
        p: &EnterprisePlan,
        j: &mut EnterpriseJournal,
        h: &impl EnterpriseCheckpoint,
        now: DateTime<Utc>,
    ) -> Result<(), Error> {
        p.validate(self.client, now, true)?;
        j.validate(p)?;
        if !j.profile_create_started || j.profile_id.is_some() || j.wifi_write_started {
            return Err(Error::StalePlan);
        }
        let inventory = self.inventory(p).await?;
        if !inventory.only_builtin_radius_profiles() {
            return Err(Error::Conflict(
                "RADIUS creation needs manual resource review".into(),
            ));
        }
        let row = inventory.wifi_row(&p.review().wifi_id)?;
        if p.matches_before(row).is_err() {
            p.matches_prepared(row)?;
        }
        j.profile_absence_confirmed = true;
        self.checkpoint(p, j, h, true).await?;
        self.rollback(p, j, h, now).await
    }

    pub async fn rollback(
        &self,
        p: &EnterprisePlan,
        j: &mut EnterpriseJournal,
        h: &impl EnterpriseCheckpoint,
        now: DateTime<Utc>,
    ) -> Result<(), Error> {
        p.validate(self.client, now, true)?;
        j.validate(p)?;
        let r = p.review();
        let inv = self.inventory(p).await?;
        if j.recovered {
            if j.profile_id.as_ref().is_some_and(|id| inv.has_profile(id)) {
                return Err(Error::StalePlan);
            }
            p.matches_restored(inv.wifi_row(&r.wifi_id)?)?;
            return Ok(());
        }
        if let Some(id) = &j.profile_id {
            if let Some(profile) = inv.profile_row_optional(id) {
                profile_matches(p, profile)?;
                if j.profile_fingerprint
                    .as_ref()
                    .is_some_and(|h| profile_hash(profile).as_ref() != Ok(h))
                {
                    return Err(Error::StalePlan);
                }
            } else if !j.profile_delete_started {
                return Err(Error::StalePlan);
            }
        }
        let row = inv.wifi_row(&r.wifi_id)?;
        if (j.wifi_write_started || j.security_write_started) && !j.restored {
            if p.matches_restored(row).is_err() {
                if p.matches_prepared(row).is_err() {
                    if j.wifi_write_started {
                        p.matches_after(row, j.profile_id.as_deref().ok_or_else(invalid)?)?;
                    } else {
                        return Err(Error::StalePlan);
                    }
                }
                if j.restore_started {
                    return Err(Error::Conflict(
                        "Wi-Fi restoration acknowledgement is unknown".into(),
                    ));
                }
                j.restore_started = true;
                self.checkpoint(p, j, h, true).await?;
                self.client
                    .enterprise_mutation(
                        &r.identity.site_id,
                        Mutation::UpdateWifi(r.wifi_id.clone(), patched(row, &p.0.before)?),
                    )
                    .await?;
                let fresh = self.inventory(p).await?;
                p.matches_restored(fresh.wifi_row(&r.wifi_id)?)?;
            } else {
                j.restore_started = true;
            }
            j.restored = true;
            self.checkpoint(p, j, h, true).await?;
        } else {
            p.matches_restored(row)?;
        }
        let Some(id) = j.profile_id.clone() else {
            if j.profile_create_started && !j.profile_absence_confirmed {
                return Err(Error::Conflict(
                    "RADIUS creation acknowledgement is unknown".into(),
                ));
            }
            j.recovered = true;
            return self.checkpoint(p, j, h, true).await;
        };
        let fresh = self.inventory(p).await?;
        if fresh.profile_is_referenced(&id) {
            return Err(Error::Conflict("RADIUS profile is in use".into()));
        }
        if fresh.has_profile(&id) {
            if j.profile_delete_started {
                return Err(Error::Conflict(
                    "RADIUS deletion acknowledgement is unknown".into(),
                ));
            }
            let profile = fresh.profile_row(&id)?;
            profile_matches(p, profile)?;
            if j.profile_fingerprint
                .as_ref()
                .is_some_and(|hash| profile_hash(profile).as_ref() != Ok(hash))
            {
                return Err(Error::StalePlan);
            }
            j.profile_delete_started = true;
            self.checkpoint(p, j, h, true).await?;
            self.client
                .enterprise_mutation(&r.identity.site_id, Mutation::DeleteProfile(id.clone()))
                .await?;
            if self.inventory(p).await?.has_profile(&id) {
                return Err(Error::StalePlan);
            }
        }
        j.recovered = true;
        self.checkpoint(p, j, h, true).await
    }
}
fn profile_hash(row: &Value) -> Result<String, Error> {
    let mut row = row.as_object().ok_or_else(invalid)?.clone();
    // Secret masking is presentation-only. The application retains its exact
    // generated secret; no controller-provided masked value is adopted.
    if let Some(rows) = row.get_mut("auth_servers").and_then(Value::as_array_mut) {
        for v in rows {
            v.as_object_mut().ok_or_else(invalid)?.remove("x_secret");
        }
    }
    digest(&row)
}
fn profile_matches(plan: &EnterprisePlan, row: &Value) -> Result<(), Error> {
    let expected = plan.profile();
    for (key, value) in expected.as_object().unwrap() {
        if key == "auth_servers" {
            let rows = row
                .get(key)
                .and_then(Value::as_array)
                .ok_or(Error::StalePlan)?;
            if rows.len() != 1
                || rows[0]["ip"] != value[0]["ip"]
                || rows[0]["port"]
                    .as_u64()
                    .or_else(|| rows[0]["port"].as_str()?.parse().ok())
                    != value[0]["port"].as_u64()
            {
                return Err(Error::StalePlan);
            }
            if let Some(secret) = rows[0].get("x_secret").and_then(Value::as_str) {
                if secret != plan.0.secret
                    && !(secret.len() >= 8 && secret.bytes().all(|b| b == b'*'))
                {
                    return Err(Error::StalePlan);
                }
            }
        } else if row.get(key) != Some(value) {
            return Err(Error::StalePlan);
        }
    }
    Ok(())
}
pub(crate) enum Mutation {
    CreateProfile(Value),
    UpdateWifi(String, Value),
    DeleteProfile(String),
}
impl Mutation {
    pub(crate) fn request(self) -> Result<(reqwest::Method, String, Option<Value>), Error> {
        Ok(match self {
            Self::CreateProfile(v) => (reqwest::Method::POST, "rest/radiusprofile".into(), Some(v)),
            Self::UpdateWifi(id, v) => {
                validate_resource_id(&id)?;
                if v.get("_id").and_then(Value::as_str) != Some(&id) {
                    return Err(invalid());
                }
                (reqwest::Method::PUT, format!("rest/wlanconf/{id}"), Some(v))
            }
            Self::DeleteProfile(id) => {
                validate_resource_id(&id)?;
                (
                    reqwest::Method::DELETE,
                    format!("rest/radiusprofile/{id}"),
                    None,
                )
            }
        })
    }
}

// The caller first verifies the current applied enterprise receipt and profile.
// This reconstruction only proves that all unrelated original creation fields
// still match their authenticated historical fingerprint.
fn reconstruct_created_wifi(
    raw: &Value,
    creation_key: &SecretString,
    original_fingerprint: &str,
) -> Result<Value, Error> {
    for mask in 0..8 {
        let mut before = raw.clone();
        let fields = before.as_object_mut().ok_or_else(invalid)?;
        for key in OWNED {
            fields.remove(*key);
        }
        fields.insert("security".into(), json!("wpapsk"));
        fields.insert("wpa_mode".into(), json!("wpa2"));
        fields.insert("x_passphrase".into(), json!(creation_key.expose_secret()));
        if mask & 1 != 0 {
            fields.insert("radiusprofile_id".into(), Value::Null);
        }
        if mask & 2 != 0 {
            fields.insert("radius_mac_auth_enabled".into(), json!(false));
        }
        if mask & 4 != 0 {
            fields.insert("hotspot2conf_enabled".into(), json!(false));
        }
        if crate::session_provision_execute::prepared_wifi_fingerprint(&before)?
            == original_fingerprint
        {
            return Ok(before);
        }
    }
    Err(Error::StalePlan)
}

#[cfg(test)]
mod creation_transition_tests {
    use super::*;
    #[test]
    fn approved_authentication_delta_preserves_the_original_creation_pin() {
        for null_profile in [false, true] {
            let key = SecretString::from("fixture-created-key-1234".to_string());
            let mut original = json!({"_id":"wifi","name":"Family","networkconf_id":"family",
                "enabled":true,"is_guest":true,"security":"wpapsk","wpa_mode":"wpa2",
                "x_passphrase":key.expose_secret(),"wpa_enc":"ccmp"});
            if null_profile {
                original["radiusprofile_id"] = Value::Null;
                original["radius_mac_auth_enabled"] = json!(false);
            }
            let pin =
                crate::session_provision_execute::prepared_wifi_fingerprint(&original).unwrap();
            let mut live = original.clone();
            live["security"] = json!("wpaeap");
            live["radiusprofile_id"] = json!("approved-profile");
            live["radius_mac_auth_enabled"] = json!(false);
            live["hotspot2conf_enabled"] = json!(false);
            let reconstructed = reconstruct_created_wifi(&live, &key, &pin).unwrap();
            assert_eq!(
                crate::session_provision_execute::prepared_wifi_fingerprint(&reconstructed)
                    .unwrap(),
                pin
            );
            for (field, value) in [
                ("networkconf_id", json!("other")),
                ("name", json!("Other")),
                ("wpa_enc", json!("tkip")),
            ] {
                let mut drift = live.clone();
                drift[field] = value;
                assert!(
                    reconstruct_created_wifi(&drift, &key, &pin).is_err(),
                    "Unexpected {field} must remain a conflict"
                );
            }
            assert!(reconstruct_created_wifi(
                &live,
                &SecretString::from("wrong-private-key".to_string()),
                &pin
            )
            .is_err());
        }
    }
}
