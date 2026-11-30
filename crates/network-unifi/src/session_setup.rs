//! DNS setup through the authenticated Network session API. This is a
//! separate, closed write shape from the official Integration API; no modern
//! network DTO is ever sent to the session endpoint. Controller I/O remains
//! bounded and writes are never retried or automatically compensated.
use crate::{
    planner::{fingerprint_of, plan_integrity_holds},
    session::{SessionClient, SessionNetwork},
    BeforeValue, ControllerIdentity, Dependency, Error, PlanDisposition, PlannedChange,
    RemoteResult, RemoteState, SetupPlan,
};
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Map, Value};
use std::net::{IpAddr, Ipv4Addr};

pub const CONTRACT: &str = "session-networkconf-dns-v1";
const GROUP: &str = "dhcpv4_dns";
const KEYS: [&str; 5] = [
    "dhcpd_dns_enabled",
    "dhcpd_dns_1",
    "dhcpd_dns_2",
    "dhcpd_dns_3",
    "dhcpd_dns_4",
];

fn snapshot(raw: &Value) -> Result<Value, Error> {
    let mut result = Map::new();
    for key in KEYS {
        if let Some(value) = raw.get(key) {
            if (key == KEYS[0] && !value.is_boolean())
                || (key != KEYS[0] && !value.is_string() && !value.is_null())
            {
                return Err(Error::Malformed("session DNS fields"));
            }
            result.insert(key.into(), value.clone());
        }
    }
    Ok(Value::Object(result))
}

fn proposed(ip: Ipv4Addr) -> Value {
    json!({"dhcpd_dns_enabled":true,"dhcpd_dns_1":ip.to_string(),"dhcpd_dns_2":"","dhcpd_dns_3":"","dhcpd_dns_4":""})
}

/// The same typed read surface as Integration plans, with a distinct contract
/// tag and one closed DNS group. A preview is not permission to write.
pub fn plan(
    identity: ControllerIdentity,
    network: SessionNetwork,
    address: IpAddr,
    dns_replied: bool,
    now: DateTime<Utc>,
) -> Result<SetupPlan, Error> {
    let mut manual = Vec::new();
    let mut disposition = PlanDisposition::Ready;
    if identity.api_doc_version != CONTRACT {
        return Err(Error::InvalidPlan("session contract mismatch".into()));
    }
    if !network.enabled
        || !matches!(network.purpose.as_str(), "corporate" | "guest")
        || network.raw.get("dhcpd_enabled") != Some(&Value::Bool(true))
    {
        disposition = PlanDisposition::Unsupported;
        manual.push("This network does not provide a supported home DHCP service.".into());
    }
    // The explicit interface discriminator is authoritative; legacy boolean
    // fields can remain set even after IPv6 has been disabled in the console.
    if network
        .raw
        .get("ipv6_interface_type")
        .and_then(Value::as_str)
        != Some("none")
    {
        disposition = PlanDisposition::NeedsManual;
        manual.push(
            "IPv6 needs a verified home DNS endpoint before this network can be changed.".into(),
        );
    }
    if !dns_replied {
        disposition = PlanDisposition::NeedsManual;
        manual.push("The home DNS check did not receive UDP and TCP answers.".into());
    }
    let before = snapshot(&network.raw)?;
    let changes = if let IpAddr::V4(ip) = address {
        vec![PlannedChange {
            network_id: network.id.clone(),
            field_path: GROUP.into(),
            before: BeforeValue::Present(before),
            proposed: proposed(ip),
            note: None,
        }]
    } else {
        disposition = PlanDisposition::NeedsManual;
        manual.push("This DHCP service needs an IPv4 home DNS address.".into());
        Vec::new()
    };
    let mut plan = SetupPlan {
        fingerprint: String::new(),
        identity,
        created_at: now,
        expires_at: now + Duration::minutes(5),
        disposition,
        selected_network_ids: vec![network.id],
        changes,
        dependencies: vec![Dependency {
            name: "Home DNS answered on UDP and TCP".into(),
            satisfied: dns_replied,
            evidence: "Checked from the app server; device reachability is a separate check."
                .into(),
        }],
        manual_steps: manual,
        verification_steps: vec![
            "Check router settings, then reconnect a device and check its DNS activity.".into(),
        ],
    };
    plan.fingerprint = fingerprint_of(&plan);
    Ok(plan)
}

pub fn target_matches(plan: &SetupPlan, address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => plan.changes.len() == 1 && plan.changes[0].proposed == proposed(ip),
        _ => false,
    }
}

pub struct SessionExecutor<'a> {
    client: &'a SessionClient,
}
impl<'a> SessionExecutor<'a> {
    pub fn new(client: &'a SessionClient) -> Self {
        Self { client }
    }

    fn validate<'p>(
        &self,
        plan: &'p SetupPlan,
        now: DateTime<Utc>,
        recovery: bool,
    ) -> Result<&'p str, Error> {
        if !plan_integrity_holds(plan)
            || plan.identity.api_doc_version != CONTRACT
            || plan.identity.authority != self.client.authority()
            || plan.selected_network_ids.len() != 1
            || plan.changes.len() != 1
            || plan.changes[0].field_path != GROUP
            || plan.changes[0].network_id != plan.selected_network_ids[0]
        {
            return Err(Error::InvalidPlan("session preview is invalid".into()));
        }
        self.client.selected(&plan.identity.site_id)?;
        crate::config::validate_resource_id(&plan.selected_network_ids[0])?;
        if !recovery && (plan.disposition != PlanDisposition::Ready || plan.expires_at <= now) {
            return Err(Error::PlanExpired);
        }
        let BeforeValue::Present(before) = &plan.changes[0].before else {
            return Err(Error::InvalidPlan(
                "session before-values are invalid".into(),
            ));
        };
        if !before.is_object() || snapshot(before)? != *before {
            return Err(Error::InvalidPlan(
                "session before-values are invalid".into(),
            ));
        }
        let ip = plan.changes[0]
            .proposed
            .get(KEYS[1])
            .and_then(Value::as_str)
            .and_then(|v| v.parse::<Ipv4Addr>().ok())
            .ok_or_else(|| Error::InvalidPlan("session DNS target is invalid".into()))?;
        if proposed(ip) != plan.changes[0].proposed {
            return Err(Error::InvalidPlan("session DNS target is invalid".into()));
        }
        Ok(&plan.selected_network_ids[0])
    }

    async fn identity(&self, plan: &SetupPlan) -> Result<(), Error> {
        if self
            .client
            .application_version_for_site(&plan.identity.site_id)
            .await?
            != plan.identity.application_version
        {
            return Err(Error::StalePlan);
        }
        Ok(())
    }

    pub async fn verify(
        &self,
        plan: &SetupPlan,
        now: DateTime<Utc>,
    ) -> Result<RemoteResult, Error> {
        let id = self.validate(plan, now, true)?;
        self.identity(plan).await?;
        let current = self.client.network(&plan.identity.site_id, id).await?;
        let actual = snapshot(&current.raw)?;
        let BeforeValue::Present(before) = &plan.changes[0].before else {
            unreachable!()
        };
        let state = if actual == plan.changes[0].proposed {
            RemoteState::AlreadyApplied
        } else if actual == *before {
            RemoteState::AlreadyRestored
        } else {
            RemoteState::Uncertain
        };
        self.identity(plan).await?;
        Ok(RemoteResult {
            fingerprint: plan.fingerprint.clone(),
            state,
            reason: if state == RemoteState::Uncertain {
                "verification_owned_fields_changed"
            } else {
                "current_fields_match"
            },
        })
    }

    pub async fn apply(&self, plan: &SetupPlan, now: DateTime<Utc>) -> Result<RemoteResult, Error> {
        self.execute(plan, now, false).await
    }
    pub async fn rollback(
        &self,
        plan: &SetupPlan,
        now: DateTime<Utc>,
    ) -> Result<RemoteResult, Error> {
        self.execute(plan, now, true).await
    }

    async fn execute(
        &self,
        plan: &SetupPlan,
        now: DateTime<Utc>,
        restore: bool,
    ) -> Result<RemoteResult, Error> {
        let id = self.validate(plan, now, restore)?;
        self.identity(plan).await?;
        let current = self.client.network(&plan.identity.site_id, id).await?;
        let actual = snapshot(&current.raw)?;
        let BeforeValue::Present(before) = &plan.changes[0].before else {
            unreachable!()
        };
        let desired = if restore {
            before
        } else {
            &plan.changes[0].proposed
        };
        if actual == *desired {
            self.identity(plan).await?;
            return Ok(RemoteResult {
                fingerprint: plan.fingerprint.clone(),
                state: if restore {
                    RemoteState::AlreadyRestored
                } else {
                    RemoteState::AlreadyApplied
                },
                reason: "current_fields_match",
            });
        }
        let expected = if restore {
            &plan.changes[0].proposed
        } else {
            before
        };
        if actual != *expected {
            return Err(Error::Conflict(GROUP.into()));
        }
        if !restore
            && (!current.enabled
                || !matches!(current.purpose.as_str(), "corporate" | "guest")
                || current.raw.get("dhcpd_enabled") != Some(&Value::Bool(true))
                || current
                    .raw
                    .get("ipv6_interface_type")
                    .and_then(Value::as_str)
                    != Some("none"))
        {
            return Err(Error::StalePlan);
        }
        let mut update = current.raw.clone();
        let map = update
            .as_object_mut()
            .ok_or(Error::Malformed("session network"))?;
        for key in KEYS {
            match desired.get(key) {
                Some(value) => {
                    map.insert(key.into(), value.clone());
                }
                None => {
                    map.remove(key);
                }
            }
        }
        // The API has no conditional-write contract. Do not edit the same
        // network concurrently in UniFi; a lost response remains uncertain.
        self.client
            .put_network(&plan.identity.site_id, id, &update)
            .await?;
        let after = self.client.network(&plan.identity.site_id, id).await?;
        self.identity(plan).await?;
        let state = if snapshot(&after.raw)? == *desired {
            if restore {
                RemoteState::RestoredAndVerified
            } else {
                RemoteState::AppliedAndVerified
            }
        } else {
            RemoteState::Uncertain
        };
        Ok(RemoteResult {
            fingerprint: plan.fingerprint.clone(),
            state,
            reason: if state == RemoteState::Uncertain {
                "verification_mismatch"
            } else {
                "changed_and_verified"
            },
        })
    }
}
