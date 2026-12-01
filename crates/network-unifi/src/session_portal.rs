//! Parent-reviewed existing-Wi-Fi portal changes. Shared site settings are
//! explicit; secret-bearing controller documents never enter a plan or PUT.
use crate::session_portal_preauth as preauth;
use crate::{
    config::validate_resource_id, planner::fingerprint_of, session::SessionClient, BeforeValue,
    ControllerIdentity, Dependency, Error, PlanDisposition, PlannedChange, RemoteResult,
    RemoteState, SetupPlan,
};
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use std::net::Ipv4Addr;
use url::Url;

pub const CONTRACT: &str = "session-existing-wifi-portal-v1";
pub const CREATED_CONTRACT: &str = "session-created-wifi-portal-v1";
pub fn is_portal_contract(value: &str) -> bool {
    matches!(value, CONTRACT | CREATED_CONTRACT)
}
const OWNERSHIP: &str = "Prepared Wi-Fi ownership";
const WIFI: &str = "wifi_guest";
const SITE: &str = "site_guest_portal";
const PREAUTH: &str = "site_prelogin_access";

#[derive(Clone, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct OwnershipPin {
    network_fingerprint: String,
    wifi_fingerprint: String,
    source_fingerprint: String,
}
fn ownership_pin(p: &SetupPlan) -> Result<Option<OwnershipPin>, Error> {
    let mut pins = p.dependencies.iter().filter(|d| d.name == OWNERSHIP);
    let first = pins.next();
    if p.identity.api_doc_version != CREATED_CONTRACT {
        return if first.is_none() {
            Ok(None)
        } else {
            Err(invalid())
        };
    }
    let pin = first.filter(|p| p.satisfied).ok_or_else(invalid)?;
    if pins.next().is_some() {
        return Err(invalid());
    }
    let pin: OwnershipPin = serde_json::from_str(&pin.evidence).map_err(|_| invalid())?;
    if [
        &pin.network_fingerprint,
        &pin.wifi_fingerprint,
        &pin.source_fingerprint,
    ]
    .iter()
    .any(|s| {
        s.len() != 64
            || !s
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }) {
        return Err(invalid());
    }
    Ok(Some(pin))
}
pub fn matches_prepared_wifi(
    p: &SetupPlan,
    owned: &crate::session_provision_execute::PreparedWifi,
) -> bool {
    p.identity.api_doc_version == CREATED_CONTRACT
        && crate::plan_integrity_holds(p)
        && p.identity.authority == owned.authority
        && p.identity.site_id == owned.site
        && p.selected_network_ids == [owned.network.clone()]
        && p.changes.get(1).is_some_and(|c| c.network_id == owned.wifi)
        && ownership_pin(p).is_ok_and(|pin| {
            pin.is_some_and(|pin| {
                pin.network_fingerprint == owned.network_fingerprint
                    && pin.wifi_fingerprint == owned.wifi_fingerprint
                    && pin.source_fingerprint == owned.source_fingerprint
            })
        })
}

/// Evidence supplied by trusted application checks, never a browser approval.
/// All four must be established before a plan is eligible to apply.
pub struct PortalReadiness {
    pub local_bootstrap_reachable: bool,
    pub family_signin_ready: bool,
    pub provider_preauthorization_ready: bool,
    pub authority_closure_ready: bool,
}

/// The local HTTP entry identifies the current LAN association and redirects
/// to verified HTTPS. Controller HTTP bootstrap is not a certificate bypass.
pub struct PortalTarget {
    ip: Ipv4Addr,
    origin: String,
}
impl PortalTarget {
    pub fn new(ip: Ipv4Addr, origin: &str) -> Result<Self, Error> {
        let url = Url::parse(origin).map_err(|_| invalid())?;
        if !ip.is_private()
            || url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.path() != "/"
            || url.port().is_some_and(|p| p != 443)
            || !matches!(url.host(),Some(url::Host::Domain(name)) if name.contains('.'))
        {
            return Err(invalid());
        }
        Ok(Self {
            ip,
            origin: url.origin().ascii_serialization(),
        })
    }
}
fn invalid() -> Error {
    Error::InvalidPlan("Wi-Fi portal preview is invalid".into())
}
fn text<'a>(v: &'a Value, key: &str) -> Result<&'a str, Error> {
    v.get(key).and_then(Value::as_str).ok_or_else(invalid)
}
fn wifi_fields(v: &Value) -> Result<Value, Error> {
    let guest = v
        .get("is_guest")
        .and_then(Value::as_bool)
        .ok_or_else(invalid)?;
    let name = text(v, "name")?;
    let network = text(v, "networkconf_id")?;
    validate_resource_id(network)?;
    if name.is_empty() || name.len() > 32 || name.chars().any(char::is_control) {
        return Err(invalid());
    }
    Ok(json!({"name":name,"networkconf_id":network,"is_guest":guest}))
}
fn selected_wifi_fields(v: &Value, created: bool) -> Result<Value, Error> {
    let mut fields = wifi_fields(v)?;
    if created {
        fields["enabled"] = json!(v
            .get("enabled")
            .and_then(Value::as_bool)
            .ok_or_else(invalid)?);
    }
    Ok(fields)
}
fn site_fields(v: &Value) -> Result<Value, Error> {
    let enabled = v
        .get("portal_enabled")
        .and_then(Value::as_bool)
        .ok_or_else(invalid)?;
    let auth = text(v, "auth")?;
    let ip = text(v, "custom_ip")?;
    if !matches!(auth, "none" | "custom" | "hotspot")
        || (!ip.is_empty() && ip.parse::<Ipv4Addr>().is_err())
    {
        return Err(invalid());
    }
    let mut fields = json!({"portal_enabled":enabled,"auth":auth,"custom_ip":ip});
    for key in ["redirect_to_https", "redirect_https"] {
        if let Some(value) = v.get(key) {
            fields[key] = json!(value.as_bool().ok_or_else(invalid)?);
        }
    }
    Ok(fields)
}

// No Debug/Serialize: raw controller collections can contain passwords.
struct Observed {
    wifi_id: String,
    settings_id: String,
    wifi: Value,
    site: Value,
    access: Result<Value, Error>,
    other_guest_wifi: usize,
    bootstrap_shape_supported: bool,
    hostname_mode_supported: bool,
    https_redirect: Option<bool>,
    https_interception: Option<bool>,
}
fn observed_site(
    current: &Observed,
    include_https: bool,
    include_interception: bool,
) -> Result<Value, Error> {
    let mut site = current.site.clone();
    if include_https {
        site["redirect_to_https"] = json!(current.https_redirect.ok_or_else(invalid)?);
    }
    if include_interception {
        site["redirect_https"] = json!(current.https_interception.ok_or_else(invalid)?);
    }
    Ok(site)
}
fn reviews_https_interception(plan: &SetupPlan) -> bool {
    plan.changes
        .first()
        .is_some_and(|c| c.proposed.get("redirect_https").is_some())
}
fn reviews_https_redirect(plan: &SetupPlan) -> bool {
    plan.changes
        .first()
        .is_some_and(|c| c.proposed.get("redirect_to_https").is_some())
}
async fn observe(
    client: &SessionClient,
    site: &str,
    network: &str,
    wifi: &str,
    owner: Option<&OwnershipPin>,
) -> Result<Observed, Error> {
    client.selected(site)?;
    validate_resource_id(network)?;
    validate_resource_id(wifi)?;
    let net = client.network(site, network).await?;
    if !net.enabled || !matches!(net.purpose.as_str(), "corporate" | "guest") {
        return Err(Error::Unsupported("portal network"));
    }
    let wlans = client
        .collection(&format!("s/{site}/rest/wlanconf"))
        .await?;
    let mut selected = wlans
        .iter()
        .filter(|w| w.get("_id").and_then(Value::as_str) == Some(wifi));
    let wlan = selected.next().ok_or(Error::Missing)?;
    if selected.next().is_some() {
        return Err(invalid());
    }
    if (owner.is_none() && wlan.get("enabled") != Some(&Value::Bool(true)))
        || text(wlan, "networkconf_id")? != network
    {
        return Err(Error::StalePlan);
    }
    if let Some(owner) = owner {
        if crate::session_provision_execute::configuration_fingerprint(&net.raw)?
            != owner.network_fingerprint
            || crate::session_provision_execute::prepared_wifi_fingerprint(wlan)?
                != owner.wifi_fingerprint
        {
            return Err(Error::StalePlan);
        }
    }
    let settings = client
        .collection(&format!("s/{site}/rest/setting/guest_access"))
        .await?;
    if settings.len() != 1 {
        return Err(invalid());
    }
    let settings = &settings[0];
    let settings_id = text(settings, "_id")?;
    validate_resource_id(settings_id)?;
    let internal_site = text(&net.raw, "site_id")?;
    validate_resource_id(internal_site)?;
    if text(wlan, "site_id")? != internal_site
        || text(settings, "site_id")? != internal_site
        || text(settings, "key")? != "guest_access"
    {
        return Err(Error::StalePlan);
    }
    // Unknown guest flags must not conceal another affected Wi-Fi.
    let mut other_guest_wifi = 0;
    for other in &wlans {
        if other.get("enabled") == Some(&Value::Bool(true))
            && other.get("_id").and_then(Value::as_str) != Some(wifi)
        {
            match other.get("is_guest").and_then(Value::as_bool) {
                Some(true) => other_guest_wifi += 1,
                Some(false) => {}
                None => return Err(invalid()),
            }
        }
    }
    Ok(Observed {
        wifi_id: wifi.to_owned(),
        settings_id: settings_id.to_owned(),
        wifi: selected_wifi_fields(wlan, owner.is_some())?,
        // Legacy plans own only these three fields. HTTPS redirection and
        // interception are separate, explicitly reviewed optional fields.
        // Neither can be silently added to an old plan or its rollback.
        site: site_fields(&json!({"portal_enabled":settings.get("portal_enabled"),
            "auth":settings.get("auth"),"custom_ip":settings.get("custom_ip")}))?,
        access: preauth::fields(settings),
        other_guest_wifi,
        bootstrap_shape_supported: settings.get("portal_use_hostname") == Some(&Value::Bool(false))
            && settings.get("redirect_to_https") == Some(&Value::Bool(false))
            && settings.get("redirect_https") == Some(&Value::Bool(false)),
        hostname_mode_supported: settings.get("portal_use_hostname") == Some(&Value::Bool(false)),
        https_redirect: settings.get("redirect_to_https").and_then(Value::as_bool),
        https_interception: settings.get("redirect_https").and_then(Value::as_bool),
    })
}

/// Read-only preview. Application code stores the returned trusted plan and
/// requires exact current parent authority plus explicit approval to execute it.
pub async fn preview(
    client: &SessionClient,
    site: &str,
    network: &str,
    wifi: &str,
    target: &PortalTarget,
    ready: PortalReadiness,
    now: DateTime<Utc>,
) -> Result<SetupPlan, Error> {
    preview_base(
        client,
        site,
        network,
        wifi,
        crate::session_portal::PortalSetup { target, ready },
        None,
        now,
    )
    .await
}
/// A portal target and the readiness evidence reviewed with it.
pub struct PortalSetup<'a> {
    pub target: &'a PortalTarget,
    pub ready: PortalReadiness,
}
async fn preview_base(
    client: &SessionClient,
    site: &str,
    network: &str,
    wifi: &str,
    setup: PortalSetup<'_>,
    owner: Option<OwnershipPin>,
    now: DateTime<Utc>,
) -> Result<SetupPlan, Error> {
    let PortalSetup { target, ready } = setup;
    let application_version = client.application_version_for_site(site).await?;
    let current = observe(client, site, network, wifi, owner.as_ref()).await?;
    let mut site_after =
        json!({"portal_enabled":true,"auth":"custom","custom_ip":target.ip.to_string()});
    let reviews_https = current.hostname_mode_supported && current.https_redirect == Some(true);
    let reviews_interception =
        current.hostname_mode_supported && current.https_interception == Some(true);
    let site_before = observed_site(&current, reviews_https, reviews_interception)?;
    if reviews_https {
        site_after["redirect_to_https"] = json!(false);
    }
    if reviews_interception {
        site_after["redirect_https"] = json!(false);
    }
    let mut wifi_after = current.wifi.clone();
    wifi_after["is_guest"] = json!(true);
    if owner.is_some() {
        if current.wifi["enabled"] != false || current.wifi["is_guest"] != false {
            return Err(Error::StalePlan);
        }
        wifi_after["enabled"] = json!(true);
    }
    let safe_site = site_before == site_after || current.other_guest_wifi == 0;
    let mut dependencies=vec![
        Dependency{name:"Private portal entry".into(),satisfied:ready.local_bootstrap_reachable,evidence:format!("Local HTTP entry at {}; HTTPS continuation at {}",target.ip,target.origin)},
        Dependency{name:"Family access removal".into(),satisfied:ready.authority_closure_ready,evidence:"The app owns automatic removal when the parent removes family/device access; uncertain results remain available for a parent check".into()},
        Dependency{name:"Family sign-in".into(),satisfied:ready.family_signin_ready,evidence:"A current verified family sign-in is approved by a parent".into()},
        Dependency{name:"Sign-in reachable before joining".into(),satisfied:ready.provider_preauthorization_ready,evidence:"Configured preauthorization entries cover the current portal and provider addresses; verify from a guest device".into()},
        Dependency{name:"Other guest Wi-Fi unchanged".into(),satisfied:safe_site,evidence:format!("{} other enabled guest Wi-Fi broadcasts use the shared site portal",current.other_guest_wifi)},
        Dependency{name:"Supported portal entry mode".into(),satisfied:current.bootstrap_shape_supported || (current.hostname_mode_supported && (reviews_https || current.https_redirect == Some(false))
            && (reviews_interception || current.https_interception == Some(false))),evidence:if reviews_https || reviews_interception {"This review disables the selected router HTTPS redirection/interception fields for the HTTP welcome entry. Family sign-in continues over verified HTTPS; rollback restores each reviewed setting."} else {"Existing hostname/HTTPS interception settings are preserved; unsupported entry modes require review"}.into()},
    ];
    if let Some(pin) = owner.as_ref() {
        dependencies.push(Dependency {
            name: OWNERSHIP.into(),
            satisfied: true,
            evidence: serde_json::to_string(pin).map_err(|_| invalid())?,
        });
    }
    let mut plan=SetupPlan {
        fingerprint:String::new(),identity:ControllerIdentity{authority:client.authority(),site_id:site.to_owned(),api_doc_version:if owner.is_some(){CREATED_CONTRACT}else{CONTRACT}.into(),application_version},
        created_at:now,expires_at:now+Duration::minutes(5),
        disposition:if dependencies.iter().all(|d|d.satisfied){PlanDisposition::Ready}else{PlanDisposition::NeedsManual},
        selected_network_ids:vec![network.to_owned()],
        changes:vec![
            PlannedChange{network_id:current.settings_id,field_path:SITE.into(),before:BeforeValue::Present(site_before),proposed:site_after,note:Some("The portal destination is shared by the site. Apply it before enabling the selected guest Wi-Fi.".into())},
            PlannedChange{network_id:current.wifi_id,field_path:WIFI.into(),before:BeforeValue::Present(current.wifi),proposed:wifi_after,note:Some("Enable guest policy on this Wi-Fi only. Its name, password, network and isolation settings are preserved.".into())},
        ],dependencies,manual_steps:vec![],verification_steps:vec!["Join the selected Wi-Fi, complete family sign-in and phone setup, then check DNS and HTTPS activity.".into()],
    };
    plan.fingerprint = fingerprint_of(&plan);
    Ok(plan)
}

pub(crate) enum PortalPatch {
    Wifi {
        id: String,
        guest: bool,
    },
    CreatedWifi {
        id: String,
        guest: bool,
        enabled: bool,
    },
    Site {
        id: String,
        values: Value,
    },
    Prelogin {
        id: String,
        values: Value,
    },
}
impl PortalPatch {
    pub(crate) fn path_and_body(&self) -> Result<(String, Value), Error> {
        match self {
            Self::CreatedWifi { id, guest, enabled } => {
                validate_resource_id(id)?;
                if guest != enabled {
                    return Err(invalid());
                }
                Ok((
                    format!("rest/wlanconf/{id}"),
                    json!({"is_guest":guest,"enabled":enabled}),
                ))
            }
            Self::Wifi { id, guest } => {
                validate_resource_id(id)?;
                Ok((format!("rest/wlanconf/{id}"), json!({"is_guest":guest})))
            }
            Self::Prelogin { id, values } => {
                validate_resource_id(id)?;
                if !preauth::valid(values) {
                    return Err(invalid());
                }
                Ok(("rest/setting/guest_access".to_owned(), values.clone()))
            }
            Self::Site { id, values } => {
                validate_resource_id(id)?;
                if site_fields(values)? != *values {
                    return Err(invalid());
                }
                Ok(("rest/setting/guest_access".to_owned(), values.clone()))
            }
        }
    }
}

pub struct PortalExecutor<'a> {
    client: &'a SessionClient,
}
impl<'a> PortalExecutor<'a> {
    pub fn new(client: &'a SessionClient) -> Self {
        Self { client }
    }
    fn validate<'p>(
        &self,
        p: &'p SetupPlan,
        now: DateTime<Utc>,
        recovery: bool,
    ) -> Result<(&'p str, &'p str), Error> {
        if !crate::plan_integrity_holds(p)
            || !is_portal_contract(&p.identity.api_doc_version)
            || p.identity.authority != self.client.authority()
            || p.selected_network_ids.len() != 1
            || !matches!(p.changes.len(), 2 | 3)
            || p.changes[0].field_path != SITE
            || p.changes[1].field_path != WIFI
            || p.expires_at - p.created_at != Duration::minutes(5)
            || p.created_at > now + Duration::seconds(60)
        {
            return Err(invalid());
        }
        self.client.selected(&p.identity.site_id)?;
        validate_resource_id(&p.selected_network_ids[0])?;
        for c in &p.changes {
            validate_resource_id(&c.network_id)?;
        }
        if !recovery
            && (p.expires_at <= now
                || p.disposition != PlanDisposition::Ready
                || !p.dependencies.iter().all(|d| d.satisfied))
        {
            return Err(Error::PlanExpired);
        }
        if let Some(c) = p.changes.get(2) {
            if c.field_path != PREAUTH
                || c.network_id != p.changes[0].network_id
                || !preauth::only_additions(before(c)?, &c.proposed)
            {
                return Err(invalid());
            }
        }
        let owner = ownership_pin(p)?;
        let created = owner.is_some();
        let site_before = before(&p.changes[0])?;
        let wifi_before = before(&p.changes[1])?;
        if site_fields(site_before)? != *site_before
            || site_fields(&p.changes[0].proposed)? != p.changes[0].proposed
            || selected_wifi_fields(wifi_before, created)? != *wifi_before
            || selected_wifi_fields(&p.changes[1].proposed, created)? != p.changes[1].proposed
        {
            return Err(invalid());
        }
        for key in ["redirect_to_https", "redirect_https"] {
            match (site_before.get(key), p.changes[0].proposed.get(key)) {
                (None, None) => {}
                (Some(Value::Bool(true)), Some(Value::Bool(false))) => {}
                _ => return Err(invalid()),
            }
        }
        if p.changes[0].proposed["portal_enabled"] != true
            || p.changes[0].proposed["auth"] != "custom"
            || !text(&p.changes[0].proposed, "custom_ip")?
                .parse::<Ipv4Addr>()
                .is_ok_and(|i| i.is_private())
        {
            return Err(invalid());
        }
        let mut expected = wifi_before.clone();
        expected["is_guest"] = json!(true);
        if created {
            if wifi_before["enabled"] != false || wifi_before["is_guest"] != false {
                return Err(invalid());
            }
            expected["enabled"] = json!(true);
        }
        if expected != p.changes[1].proposed
            || text(wifi_before, "networkconf_id")? != p.selected_network_ids[0]
        {
            return Err(invalid());
        }
        Ok((&p.selected_network_ids[0], &p.changes[1].network_id))
    }
    async fn read(&self, p: &SetupPlan) -> Result<Observed, Error> {
        if self
            .client
            .application_version_for_site(&p.identity.site_id)
            .await?
            != p.identity.application_version
        {
            return Err(Error::StalePlan);
        }
        let mut o = observe(
            self.client,
            &p.identity.site_id,
            &p.selected_network_ids[0],
            &p.changes[1].network_id,
            ownership_pin(p)?.as_ref(),
        )
        .await?;
        let entry_supported = o.hostname_mode_supported
            && if reviews_https_redirect(p) {
                o.https_redirect.is_some()
            } else {
                o.https_redirect == Some(false)
            }
            && if reviews_https_interception(p) {
                o.https_interception.is_some()
            } else {
                o.https_interception == Some(false)
            };
        if o.settings_id != p.changes[0].network_id || !entry_supported {
            return Err(Error::StalePlan);
        }
        o.site = observed_site(&o, reviews_https_redirect(p), reviews_https_interception(p))?;
        Ok(o)
    }
    pub fn validate_plan(
        &self,
        p: &SetupPlan,
        now: DateTime<Utc>,
        recovery: bool,
    ) -> Result<(), Error> {
        self.validate(p, now, recovery).map(|_| ())
    }
    /// Read-only composition with freshly verified creation evidence.
    /// Stored reviews remain unchanged and this view is never used for writes.
    pub async fn verify_with_prepared(
        &self,
        p: &SetupPlan,
        owned: &crate::session_provision_execute::PreparedWifi,
        now: DateTime<Utc>,
    ) -> Result<RemoteResult, Error> {
        if !matches_prepared_wifi(p, owned) {
            return Err(Error::StalePlan);
        }
        let mut view = p.clone();
        let pin = OwnershipPin {
            network_fingerprint: owned.network_fingerprint.clone(),
            wifi_fingerprint: owned.wifi_fingerprint.clone(),
            source_fingerprint: owned.source_fingerprint.clone(),
        };
        let dependency = view
            .dependencies
            .iter_mut()
            .find(|d| d.name == OWNERSHIP)
            .ok_or_else(invalid)?;
        dependency.evidence = serde_json::to_string(&pin).map_err(|_| invalid())?;
        view.fingerprint = fingerprint_of(&view);
        let mut result = self.verify(&view, now).await?;
        result.fingerprint = p.fingerprint.clone();
        Ok(result)
    }
    pub async fn verify(&self, p: &SetupPlan, now: DateTime<Utc>) -> Result<RemoteResult, Error> {
        self.validate(p, now, true)?;
        let o = self.read(p).await?;
        let access_after = p
            .changes
            .get(2)
            .is_none_or(|c| o.access.as_ref().is_ok_and(|v| v == &c.proposed));
        let access_before = match p.changes.get(2) {
            None => true,
            Some(c) => o
                .access
                .as_ref()
                .is_ok_and(|v| before(c).is_ok_and(|b| v == b)),
        };
        let state =
            if o.site == p.changes[0].proposed && o.wifi == p.changes[1].proposed && access_after {
                RemoteState::AlreadyApplied
            } else if o.site == *before(&p.changes[0])?
                && o.wifi == *before(&p.changes[1])?
                && access_before
            {
                RemoteState::AlreadyRestored
            } else {
                RemoteState::Uncertain
            };
        Ok(result(p, state, "portal_current_fields"))
    }
    pub async fn apply(&self, p: &SetupPlan, now: DateTime<Utc>) -> Result<RemoteResult, Error> {
        self.execute(p, now, false).await
    }
    pub async fn rollback(&self, p: &SetupPlan, now: DateTime<Utc>) -> Result<RemoteResult, Error> {
        self.execute(p, now, true).await
    }
    async fn execute(
        &self,
        p: &SetupPlan,
        now: DateTime<Utc>,
        restore: bool,
    ) -> Result<RemoteResult, Error> {
        self.validate(p, now, restore)?;
        let mut attempted = false;
        // Stage the shared portal first; on recovery disable the owned Wi-Fi first.
        let order: &[usize] = match (restore, p.changes.len() == 3) {
            (true, true) => &[1, 0, 2],
            (false, true) => &[2, 0, 1],
            (true, false) => &[1, 0],
            (false, false) => &[0, 1],
        };
        for &index in order {
            let o = match self.read(p).await {
                Ok(o) => o,
                Err(e) if !attempted => return Err(e),
                Err(_) => return Ok(uncertain(p)),
            };
            let access = o.access.as_ref().map_err(|_| invalid());
            let mut current = vec![&o.site, &o.wifi];
            if p.changes.len() == 3 {
                match access {
                    Ok(v) => current.push(v),
                    Err(e) => return if attempted { Ok(uncertain(p)) } else { Err(e) },
                }
            }

            for (i, c) in p.changes.iter().enumerate() {
                if current[i] != before(c)? && *current[i] != c.proposed {
                    return if attempted {
                        Ok(uncertain(p))
                    } else {
                        Err(Error::Conflict(c.field_path.clone()))
                    };
                }
            }
            // A successful acknowledgement is not application. Keep the selected
            // Wi-Fi off until its portal is read back, and keep the portal during
            // recovery until the Wi-Fi's previous state is read back.
            if (!restore
                && index != 2
                && p.changes.get(2).is_some_and(|c| current[2] != &c.proposed))
                || (restore
                    && index == 2
                    && (o.wifi != *before(&p.changes[1])? || o.site != *before(&p.changes[0])?))
                || (!restore && index == 1 && o.site != p.changes[0].proposed)
                || (restore && index == 0 && o.wifi != *before(&p.changes[1])?)
            {
                return Ok(uncertain(p));
            }
            if !restore && p.expires_at <= Utc::now() {
                return if attempted {
                    Ok(uncertain(p))
                } else {
                    Err(Error::PlanExpired)
                };
            }
            let change = &p.changes[index];
            let desired = if restore {
                before(change)?
            } else {
                &change.proposed
            };
            if current[index] == desired {
                continue;
            }
            if matches!(index, 0 | 2) && o.other_guest_wifi > 0 {
                return if attempted {
                    Ok(uncertain(p))
                } else {
                    Err(Error::Conflict(SITE.into()))
                };
            }
            let patch = if index == 2 {
                PortalPatch::Prelogin {
                    id: change.network_id.clone(),
                    values: desired.clone(),
                }
            } else if index == 0 {
                PortalPatch::Site {
                    id: change.network_id.clone(),
                    values: desired.clone(),
                }
            } else if p.identity.api_doc_version == CREATED_CONTRACT {
                PortalPatch::CreatedWifi {
                    id: change.network_id.clone(),
                    guest: desired["is_guest"].as_bool().ok_or_else(invalid)?,
                    enabled: desired["enabled"].as_bool().ok_or_else(invalid)?,
                }
            } else {
                PortalPatch::Wifi {
                    id: change.network_id.clone(),
                    guest: desired["is_guest"].as_bool().ok_or_else(invalid)?,
                }
            };
            attempted = true;
            if self
                .client
                .put_portal_patch(&p.identity.site_id, &patch)
                .await
                .is_err()
            {
                return Ok(uncertain(p));
            }
        }
        let final_observation = match self.read(p).await {
            Ok(o) => o,
            Err(_) => return Ok(uncertain(p)),
        };
        let desired_site = if restore {
            before(&p.changes[0])?
        } else {
            &p.changes[0].proposed
        };
        let desired_wifi = if restore {
            before(&p.changes[1])?
        } else {
            &p.changes[1].proposed
        };
        let access_ok = match p.changes.get(2) {
            None => true,
            Some(c) => {
                let desired = if restore { before(c)? } else { &c.proposed };
                final_observation
                    .access
                    .as_ref()
                    .is_ok_and(|v| v == desired)
            }
        };
        if final_observation.site != *desired_site
            || final_observation.wifi != *desired_wifi
            || !access_ok
        {
            return Ok(uncertain(p));
        }
        Ok(result(
            p,
            match (restore, attempted) {
                (true, true) => RemoteState::RestoredAndVerified,
                (true, false) => RemoteState::AlreadyRestored,
                (false, true) => RemoteState::AppliedAndVerified,
                (false, false) => RemoteState::AlreadyApplied,
            },
            "portal_changed_and_verified",
        ))
    }
}
fn before(c: &PlannedChange) -> Result<&Value, Error> {
    match &c.before {
        BeforeValue::Present(v) => Ok(v),
        _ => Err(invalid()),
    }
}
fn result(p: &SetupPlan, state: RemoteState, reason: &'static str) -> RemoteResult {
    RemoteResult {
        fingerprint: p.fingerprint.clone(),
        state,
        reason,
    }
}
fn uncertain(p: &SetupPlan) -> RemoteResult {
    result(p, RemoteState::Uncertain, "portal_write_uncertain")
}

/// Safe discovery for a parent choosing one Wi-Fi on an already selected network.
#[derive(serde::Serialize)]
pub struct WifiChoice {
    pub id: String,
    pub label: String,
    pub guest: Option<bool>,
}
impl SessionClient {
    pub async fn portal_wifi(&self, site: &str, network: &str) -> Result<Vec<WifiChoice>, Error> {
        self.selected(site)?;
        validate_resource_id(network)?;
        let net = self.network(site, network).await?;
        if !net.enabled {
            return Err(Error::Unsupported("disabled portal network"));
        }
        let mut out = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for row in self.collection(&format!("s/{site}/rest/wlanconf")).await? {
            if row.get("enabled") != Some(&Value::Bool(true))
                || row.get("networkconf_id").and_then(Value::as_str) != Some(network)
            {
                continue;
            }
            let id = text(&row, "_id")?;
            validate_resource_id(id)?;
            if !seen.insert(id.to_owned()) {
                return Err(invalid());
            }
            let label = text(&row, "name")?;
            if label.is_empty() || label.len() > 32 || label.chars().any(char::is_control) {
                return Err(invalid());
            }
            out.push(WifiChoice {
                id: id.to_owned(),
                label: label.to_owned(),
                guest: row.get("is_guest").and_then(Value::as_bool),
            });
            if out.len() > 32 {
                return Err(Error::LimitExceeded("selected Wi-Fi"));
            }
        }
        out.sort_by(|a, b| a.label.cmp(&b.label).then(a.id.cmp(&b.id)));
        Ok(out)
    }
    /// Configured legacy IPv4 allowances, not packet-level guest verification.
    /// IPv6/unknown shapes stay unproved instead of being treated as allowed.
    pub async fn portal_preauthorization_covers(
        &self,
        site: &str,
        addresses: &[std::net::IpAddr],
    ) -> Result<bool, Error> {
        self.selected(site)?;
        if addresses.is_empty() || addresses.len() > 32 || addresses.iter().any(|ip| ip.is_ipv6()) {
            return Ok(false);
        }
        let rows = self
            .collection(&format!("s/{site}/rest/setting/guest_access"))
            .await?;
        if rows.len() != 1 {
            return Err(invalid());
        }
        let mut ranges = Vec::new();
        for i in 1..=32 {
            if let Some(value) = rows[0].get(format!("allowed_subnet_{i}")) {
                let value = value.as_str().ok_or_else(invalid)?;
                if !value.is_empty() {
                    ranges.push(value.parse::<ipnet::Ipv4Net>().map_err(|_| invalid())?);
                }
            }
        }
        Ok(addresses.iter().all(|ip| match ip {
            std::net::IpAddr::V4(ip) => ranges.iter().any(|r| r.contains(ip)),
            _ => false,
        }))
    }
}
const SCOPE_PIN: &str = "Selected Home Wi-Fi";
/// Binds a trusted app preview to the exact parent-saved selection revision.
pub fn bind_scope_revision(mut plan: SetupPlan, revision: i64) -> Result<SetupPlan, Error> {
    if revision <= 0
        || !is_portal_contract(&plan.identity.api_doc_version)
        || !crate::plan_integrity_holds(&plan)
        || plan.dependencies.iter().any(|d| d.name == SCOPE_PIN)
    {
        return Err(invalid());
    }
    plan.dependencies.push(Dependency {
        name: SCOPE_PIN.into(),
        satisfied: true,
        evidence: revision.to_string(),
    });
    plan.fingerprint = fingerprint_of(&plan);
    Ok(plan)
}
pub fn scope_matches(plan: &SetupPlan, revision: i64) -> bool {
    let mut pins = plan.dependencies.iter().filter(|d| d.name == SCOPE_PIN);
    pins.next()
        .is_some_and(|d| d.satisfied && d.evidence == revision.to_string())
        && pins.next().is_none()
}
pub fn target_matches(plan: &SetupPlan, target: &PortalTarget) -> bool {
    is_portal_contract(&plan.identity.api_doc_version)
        && plan
            .changes
            .first()
            .is_some_and(|c| c.proposed["custom_ip"] == target.ip.to_string())
        && plan.dependencies.first().is_some_and(|d| {
            d.evidence
                == format!(
                    "Local HTTP entry at {}; HTTPS continuation at {}",
                    target.ip, target.origin
                )
        })
}

/// Old plans cannot silently acquire a newly introduced removal promise.
pub fn closure_supported(plan: &SetupPlan) -> bool {
    plan.dependencies
        .iter()
        .any(|d| d.name == "Family access removal" && d.satisfied)
}

/// Includes exact host allowances in the same parent-reviewed, sealed plan.
/// No controller write occurs here. IPv6 or full/unknown slot layouts remain
/// manual, without broadening access or discarding existing ranges.
pub async fn preview_with_preauthorization(
    client: &SessionClient,
    site: &str,
    network: &str,
    wifi: &str,
    setup: PortalSetup<'_>,
    addresses: &[std::net::IpAddr],
    now: DateTime<Utc>,
) -> Result<SetupPlan, Error> {
    let PortalSetup { target, ready } = setup;
    let plan = preview(client, site, network, wifi, target, ready, now).await?;
    add_preauthorization(client, plan, addresses).await
}

/// Only a verified, app-owned disabled SSID can use the activation contract.
pub async fn preview_created_with_preauthorization(
    client: &SessionClient,
    owned: &crate::session_provision_execute::PreparedWifi,
    target: &PortalTarget,
    ready: PortalReadiness,
    addresses: &[std::net::IpAddr],
    now: DateTime<Utc>,
) -> Result<SetupPlan, Error> {
    if owned.authority != client.authority() || owned.enabled() {
        return Err(invalid());
    }
    let pin = OwnershipPin {
        network_fingerprint: owned.network_fingerprint.clone(),
        wifi_fingerprint: owned.wifi_fingerprint.clone(),
        source_fingerprint: owned.source_fingerprint.clone(),
    };
    let plan = preview_base(
        client,
        &owned.site,
        &owned.network,
        &owned.wifi,
        crate::session_portal::PortalSetup { target, ready },
        Some(pin),
        now,
    )
    .await?;
    add_preauthorization(client, plan, addresses).await
}
async fn add_preauthorization(
    client: &SessionClient,
    mut plan: SetupPlan,
    addresses: &[std::net::IpAddr],
) -> Result<SetupPlan, Error> {
    let owner = ownership_pin(&plan)?;
    let observed = observe(
        client,
        &plan.identity.site_id,
        &plan.selected_network_ids[0],
        &plan.changes[1].network_id,
        owner.as_ref(),
    )
    .await?;
    if observed_site(
        &observed,
        reviews_https_redirect(&plan),
        reviews_https_interception(&plan),
    )? != *before(&plan.changes[0])?
        || observed.wifi != *before(&plan.changes[1])?
    {
        return Err(Error::StalePlan);
    }
    let current = observed.access?;
    match preauth::additions(&current, addresses) {
        Ok(proposed) => {
            if current != proposed && observed.other_guest_wifi > 0 {
                if let Some(d) = plan
                    .dependencies
                    .iter_mut()
                    .find(|d| d.name == "Other guest Wi-Fi unchanged")
                {
                    d.satisfied = false;
                }
            }
            if let Some(d) = plan
                .dependencies
                .iter_mut()
                .find(|d| d.name == "Sign-in reachable before joining")
            {
                d.satisfied = true;
                d.evidence="The reviewed exact IPv4 host allowances cover the app and identity provider; verify from a guest device after applying".into();
            }
            plan.changes.push(PlannedChange{network_id:plan.changes[0].network_id.clone(),field_path:PREAUTH.into(),before:BeforeValue::Present(current),proposed,
                note:Some("Allow the app and sign-in provider before joining. Shared site access is reviewed; existing entries remain unchanged.".into())});
        }
        Err(Error::Unsupported(_) | Error::LimitExceeded(_)) => {
            if let Some(d) = plan
                .dependencies
                .iter_mut()
                .find(|d| d.name == "Sign-in reachable before joining")
            {
                d.satisfied = false;
                d.evidence="This controller cannot add the required exact pre-login destinations with its supported IPv4 slots".into();
            }
        }
        Err(e) => return Err(e),
    }
    plan.disposition = if plan.dependencies.iter().all(|d| d.satisfied) {
        PlanDisposition::Ready
    } else {
        PlanDisposition::NeedsManual
    };
    plan.fingerprint = fingerprint_of(&plan);
    Ok(plan)
}
/// Trusted app code recomputes destinations before APPLY. This is a proposed
/// configuration coverage check, never packet-level guest reachability proof.
pub fn preauthorization_plan_covers(plan: &SetupPlan, addresses: &[std::net::IpAddr]) -> bool {
    crate::plan_integrity_holds(plan)
        && is_portal_contract(&plan.identity.api_doc_version)
        && plan
            .changes
            .get(2)
            .is_some_and(|c| c.field_path == PREAUTH && preauth::covers(&c.proposed, addresses))
}

/// Bind trusted application sign-in destinations without invalidating the
/// sealed controller changes. The browser never supplies this evidence.
pub fn bind_signin_destinations(mut plan: SetupPlan, evidence: String) -> Result<SetupPlan, Error> {
    const NAME: &str = "Sign-in destinations";
    if !is_portal_contract(&plan.identity.api_doc_version)
        || !crate::plan_integrity_holds(&plan)
        || evidence.is_empty()
        || evidence.len() > 4096
        || evidence.chars().any(char::is_control)
        || plan.dependencies.len() >= 15
        || plan.dependencies.iter().any(|d| d.name == NAME)
    {
        return Err(invalid());
    }
    plan.dependencies.push(Dependency {
        name: NAME.into(),
        satisfied: true,
        evidence,
    });
    plan.fingerprint = fingerprint_of(&plan);
    Ok(plan)
}
