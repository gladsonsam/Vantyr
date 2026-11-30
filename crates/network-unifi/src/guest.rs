//! Official guest-access primitives. Application code must bind the observed
//! association to its selected Home/site/Wi-Fi and authenticated family session.
//! A redirect MAC, this observation, or an API key alone is not that authority.
use crate::{config::validate_resource_id, transport::RawResponse, Error, HttpTransport};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Access {
    #[serde(rename = "type")]
    kind: String,
    authorized: bool,
}

/// Current controller association, not a person or installed-trust proof.
/// Only a successful controller read can construct this snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuestClient {
    id: String,
    kind: String,
    mac_address: String,
    connected_at: DateTime<Utc>,
    uplink_device_id: String,
    access: Access,
    site: String,
    controller: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClientWire {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    mac_address: String,
    connected_at: DateTime<Utc>,
    uplink_device_id: String,
    access: Access,
}
impl GuestClient {
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn mac_address(&self) -> &str {
        &self.mac_address
    }
    pub fn authorized(&self) -> bool {
        self.access.authorized
    }
    fn same_association(&self, other: &Self) -> bool {
        self.controller == other.controller
            && self.site == other.site
            && self.id == other.id
            && self.kind == other.kind
            && self.mac_address == other.mac_address
            && self.connected_at == other.connected_at
            && self.uplink_device_id == other.uplink_device_id
    }
    fn parse(raw: RawResponse, site: &str, id: &str, controller: &str) -> Result<Self, Error> {
        status(raw.status)?;
        let wire: ClientWire =
            serde_json::from_slice(&raw.body).map_err(|_| Error::Malformed("guest client"))?;
        let mut row = Self {
            id: wire.id,
            kind: wire.kind,
            mac_address: wire.mac_address,
            connected_at: wire.connected_at,
            uplink_device_id: wire.uplink_device_id,
            access: wire.access,
            site: site.to_owned(),
            controller: controller.to_owned(),
        };
        if row.id != id || row.kind != "WIRELESS" || row.access.kind != "GUEST" {
            return Err(Error::Unsupported("wireless guest association"));
        }
        validate_resource_id(&row.uplink_device_id)?;
        let pieces: Vec<_> = row.mac_address.split(':').collect();
        if pieces.len() != 6
            || !pieces
                .iter()
                .all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(Error::Malformed("guest client address"));
        }
        row.mac_address.make_ascii_lowercase();
        Ok(row)
    }
}

/// Single explicit action; no arbitrary body, URL, retry or implicit duration.
#[derive(Clone, Copy, Debug)]
pub enum GuestChange {
    Authorize { minutes: u16 },
    Revoke,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ActionBody {
    action: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    time_limit_minutes: Option<u16>,
}
impl GuestChange {
    pub(crate) fn body(self) -> Result<ActionBody, Error> {
        match self {
            Self::Authorize { minutes } if (1..=1440).contains(&minutes) => Ok(ActionBody {
                action: "AUTHORIZE_GUEST_ACCESS",
                time_limit_minutes: Some(minutes),
            }),
            Self::Authorize { .. } => Err(Error::InvalidConfig(
                "guest access duration must be 1–1440 minutes".into(),
            )),
            Self::Revoke => Ok(ActionBody {
                action: "UNAUTHORIZE_GUEST_ACCESS",
                time_limit_minutes: None,
            }),
        }
    }
    fn desired(self) -> bool {
        matches!(self, Self::Authorize { .. })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum GuestResult {
    /// Read-back saw the requested access state on the same association.
    Verified,
    /// A write may have happened. Never repeat it automatically.
    Uncertain,
}
fn status(code: u16) -> Result<(), Error> {
    match code {
        200..=299 => Ok(()),
        401 | 403 => Err(Error::AuthDenied),
        404 => Err(Error::Missing),
        405 | 501 => Err(Error::Unsupported("guest access")),
        _ => Err(Error::Unavailable("guest access")),
    }
}
impl HttpTransport {
    pub async fn guest_client(&self, site: &str, id: &str) -> Result<GuestClient, Error> {
        GuestClient::parse(
            self.guest_read(site, id).await?,
            site,
            id,
            self.guest_controller(),
        )
    }
    /// Caller supplies its server-held observed association after authentication.
    /// Fresh read prevents reusing it after reassociation; post-read checks the
    /// result. The controller offers no atomic compare-and-set across these calls.
    pub async fn change_guest(
        &self,
        expected: &GuestClient,
        change: GuestChange,
    ) -> Result<GuestResult, Error> {
        change.body()?;
        if expected.controller != self.guest_controller() {
            return Err(Error::StalePlan);
        }
        let current = self.guest_client(&expected.site, &expected.id).await?;
        if !current.same_association(expected) || current.access != expected.access {
            return Err(Error::StalePlan);
        }
        // Re-authorizing resets the controller's limits/counters. Require a
        // pending guest rather than silently extending an existing grant.
        if current.authorized() == change.desired() {
            return Err(Error::StalePlan);
        }
        let raw = match self
            .guest_action(&expected.site, &expected.id, change)
            .await
        {
            Ok(raw) => raw,
            Err(Error::SiteNotAllowed(s)) => return Err(Error::SiteNotAllowed(s)),
            Err(_) => return Ok(GuestResult::Uncertain),
        };
        if matches!(raw.status, 401 | 403 | 404 | 405 | 501) {
            status(raw.status)?;
        }
        if status(raw.status).is_err() {
            return Ok(GuestResult::Uncertain);
        }
        match self.guest_client(&expected.site, &expected.id).await {
            Ok(after)
                if after.same_association(expected) && after.authorized() == change.desired() =>
            {
                Ok(GuestResult::Verified)
            }
            _ => Ok(GuestResult::Uncertain),
        }
    }
}
