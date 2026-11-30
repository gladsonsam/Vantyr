//! Guest access through the existing verified, site-scoped login session.
//! This is separate from the Integration API protocol. The caller still needs
//! current family authority and a server-bound portal continuation; a redirect
//! MAC or the association below is not permission to grant network access.
use crate::{
    config::validate_resource_id,
    guest::{GuestChange, GuestResult},
    session::SessionClient,
    Error,
};
use chrono::Utc;
use serde::Serialize;
use serde_json::Value;

/// Only a verified current controller read can create this association.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionGuest {
    controller: String,
    site: String,
    network: String,
    wifi: String,
    wifi_name: String,
    client: String,
    mac: String,
    ap: String,
    associated_at: i64,
    authorized: bool,
}
impl SessionGuest {
    /// Pins the observed association without exporting controller identifiers or
    /// trusting redirect hints as authorization. Access state is deliberately
    /// excluded: a subsequent grant changes it without changing the association.
    pub fn association_fingerprint(&self) -> String {
        use sha2::{Digest, Sha256};
        let bytes = serde_json::to_vec(&(
            &self.controller,
            &self.site,
            &self.network,
            &self.wifi,
            &self.wifi_name,
            &self.client,
            &self.mac,
            &self.ap,
            self.associated_at,
        ))
        .expect("fixed association metadata");
        format!("{:x}", Sha256::digest(bytes))
    }
    pub fn mac_address(&self) -> &str {
        &self.mac
    }
    pub fn authorized(&self) -> bool {
        self.authorized
    }
    fn same_association(&self, other: &Self) -> bool {
        self.controller == other.controller
            && self.site == other.site
            && self.network == other.network
            && self.wifi == other.wifi
            && self.wifi_name == other.wifi_name
            && self.client == other.client
            && self.mac == other.mac
            && self.ap == other.ap
            && self.associated_at == other.associated_at
    }
}
fn malformed() -> Error {
    Error::Malformed("guest association")
}
fn text<'a>(row: &'a Value, key: &str) -> Result<&'a str, Error> {
    row.get(key).and_then(Value::as_str).ok_or_else(malformed)
}
fn mac(value: &str) -> Result<String, Error> {
    let pieces: Vec<_> = value.split(':').collect();
    if pieces.len() != 6
        || !pieces
            .iter()
            .all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(malformed());
    }
    Ok(value.to_ascii_lowercase())
}
fn unique<'a>(rows: &'a [Value], key: &str, expected: &str) -> Result<&'a Value, Error> {
    let mut found = rows
        .iter()
        .filter(|r| r.get(key).and_then(Value::as_str) == Some(expected));
    let row = found.next().ok_or(Error::Missing)?;
    if found.next().is_some() {
        return Err(malformed());
    }
    Ok(row)
}
#[derive(Serialize)]
pub(crate) struct GuestCommand<'a> {
    cmd: &'static str,
    mac: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    minutes: Option<u16>,
}
impl SessionClient {
    /// Welcome-page discovery may race the controller's initial station report.
    /// Retry only read-only absence/incomplete observations; never infer missing
    /// authority or retry a guest authorization command.
    pub async fn guest_association_when_ready(
        &self,
        site: &str,
        network: &str,
        wifi: &str,
        client_mac: &str,
    ) -> Result<SessionGuest, Error> {
        for attempt in 0..4 {
            let result = self
                .guest_association(site, network, wifi, client_mac)
                .await;
            if attempt == 3
                || !matches!(
                    &result,
                    Err(Error::Missing | Error::Unavailable("guest association pending"))
                )
            {
                return result;
            }
            tokio::time::sleep(std::time::Duration::from_millis(500 * (attempt + 1))).await;
        }
        unreachable!("bounded association reads return on the final attempt")
    }
    /// Exact selected network and Wi-Fi IDs, not an SSID guessed from a redirect.
    /// Missing guest/authorization/linkage facts are unknown and are rejected.
    pub async fn guest_association(
        &self,
        site: &str,
        network: &str,
        wifi: &str,
        client_mac: &str,
    ) -> Result<SessionGuest, Error> {
        self.selected(site)?;
        validate_resource_id(network)?;
        validate_resource_id(wifi)?;
        let client_mac = mac(client_mac)?;
        let network_row = self.network(site, network).await?;
        if !network_row.enabled || !matches!(network_row.purpose.as_str(), "guest" | "corporate") {
            return Err(Error::Unsupported("guest network"));
        }
        let wlans = self.collection(&format!("s/{site}/rest/wlanconf")).await?;
        let wlan = unique(&wlans, "_id", wifi)?;
        if wlan.get("enabled") != Some(&Value::Bool(true))
            || wlan.get("is_guest") != Some(&Value::Bool(true))
            || text(wlan, "networkconf_id")? != network
        {
            return Err(Error::Unsupported("selected guest Wi-Fi"));
        }
        let ssid = text(wlan, "name")?;
        if ssid.is_empty() || ssid.len() > 32 || ssid.chars().any(char::is_control) {
            return Err(malformed());
        }
        let rows = self.collection(&format!("s/{site}/stat/sta")).await?;
        // Canonical comparison permits the controller's uppercase MAC spelling.
        let matches: Vec<_> = rows
            .iter()
            .filter(|r| {
                r.get("mac")
                    .and_then(Value::as_str)
                    .is_some_and(|v| v.eq_ignore_ascii_case(&client_mac))
            })
            .collect();
        if matches.len() != 1 {
            return Err(if matches.is_empty() {
                Error::Missing
            } else {
                malformed()
            });
        }
        let row = matches[0];
        // UniFi can publish a station before all association facts arrive.
        // Unknown facts cannot authorize access, but do not mean the controller
        // itself is unavailable. Invalid supplied values still fail below.
        for field in [
            "_id",
            "ap_mac",
            "site_id",
            "network_id",
            "wlanconf_id",
            "essid",
            "authorized",
            "is_guest",
            "is_wired",
            "last_seen",
            "latest_assoc_time",
        ] {
            if row.get(field).is_none_or(Value::is_null) {
                return Err(Error::Unavailable("guest association pending"));
            }
        }
        if row.get("is_guest") != Some(&Value::Bool(true))
            || row.get("is_wired") != Some(&Value::Bool(false))
            || text(row, "network_id")? != network
            || text(row, "wlanconf_id")? != wifi
            || text(row, "essid")? != ssid
            || text(row, "site_id")? != text(wlan, "site_id")?
            || text(row, "site_id")? != text(&network_row.raw, "site_id")?
        {
            return Err(Error::StalePlan);
        }
        let authorized = row
            .get("authorized")
            .and_then(Value::as_bool)
            .ok_or_else(malformed)?;
        let seen = row
            .get("last_seen")
            .and_then(Value::as_i64)
            .ok_or_else(malformed)?;
        let associated = row
            .get("latest_assoc_time")
            .and_then(Value::as_i64)
            .ok_or_else(malformed)?;
        let now = Utc::now().timestamp();
        if seen < now - 30 || seen > now + 60 || associated <= 0 || associated > seen + 60 {
            return Err(Error::StalePlan);
        }
        let client = text(row, "_id")?;
        validate_resource_id(client)?;
        Ok(SessionGuest {
            controller: self.base_url().to_owned(),
            site: site.to_owned(),
            network: network.to_owned(),
            wifi: wifi.to_owned(),
            wifi_name: ssid.to_owned(),
            client: client.to_owned(),
            mac: client_mac,
            ap: mac(text(row, "ap_mac")?)?,
            associated_at: associated,
            authorized,
        })
    }
    /// One attempted command. Fresh association read before mutation and exact
    /// association/access read-back; uncertain writes must not be retried.
    pub async fn change_session_guest(
        &self,
        expected: &SessionGuest,
        change: GuestChange,
    ) -> Result<GuestResult, Error> {
        self.change_guest(expected, change, None).await
    }
    /// Application deadline is rechecked after the last association read and
    /// before the single command; normal recovery does not inherit old TTLs.
    pub async fn change_session_guest_before(
        &self,
        expected: &SessionGuest,
        change: GuestChange,
        not_after: chrono::DateTime<Utc>,
    ) -> Result<GuestResult, Error> {
        self.change_guest(expected, change, Some(not_after)).await
    }
    async fn change_guest(
        &self,
        expected: &SessionGuest,
        change: GuestChange,
        deadline: Option<chrono::DateTime<Utc>>,
    ) -> Result<GuestResult, Error> {
        change.body()?;
        if expected.controller != self.base_url() {
            return Err(Error::StalePlan);
        }
        let current = self
            .guest_association(
                &expected.site,
                &expected.network,
                &expected.wifi,
                &expected.mac,
            )
            .await?;
        if !current.same_association(expected) || current.authorized != expected.authorized {
            return Err(Error::StalePlan);
        }
        if deadline.is_some_and(|until| Utc::now() >= until) {
            return Err(Error::StalePlan);
        }
        let command = match change {
            GuestChange::Authorize { minutes } if !current.authorized => GuestCommand {
                cmd: "authorize-guest",
                mac: &current.mac,
                minutes: Some(minutes),
            },
            GuestChange::Revoke if current.authorized => GuestCommand {
                cmd: "unauthorize-guest",
                mac: &current.mac,
                minutes: None,
            },
            _ => return Err(Error::StalePlan),
        };
        if self.guest_command(&expected.site, &command).await.is_err() {
            return Ok(GuestResult::Uncertain);
        }
        let desired = matches!(change, GuestChange::Authorize { .. });
        match self
            .guest_association(
                &expected.site,
                &expected.network,
                &expected.wifi,
                &expected.mac,
            )
            .await
        {
            Ok(after) if after.same_association(expected) && after.authorized == desired => {
                Ok(GuestResult::Verified)
            }
            _ => Ok(GuestResult::Uncertain),
        }
    }
}
