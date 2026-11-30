//! Reviewed, single-attempt firewall changes. The application supplies durable
//! checkpoints under current parent authority. No name-based adoption, automatic
//! retry of uncertain writes, existing-policy edits or whole-ruleset restoration.
use crate::{
    config::validate_resource_id,
    session::SessionClient,
    session_firewall::{Access, ExceptionDraft, FirewallInventory, ServiceFlow},
    ControllerIdentity, Error,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const CONTRACT: &str = "session-service-firewall-v1";
const MAX_STEPS: usize = 32;
fn invalid() -> Error {
    Error::InvalidPlan("Network access review is invalid".into())
}
fn digest(value: &impl Serialize) -> Result<String, Error> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(value).map_err(|_| invalid())?)
    ))
}
fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)?.as_str()
}
fn pair(row: &Value) -> Option<(&str, &str)> {
    Some((
        text(&row["source"], "zone_id")?,
        text(&row["destination"], "zone_id")?,
    ))
}
fn semantic(row: &Value) -> Result<String, Error> {
    let mut row = row.clone();
    let m = row.as_object_mut().ok_or_else(invalid)?;
    for key in ["hits", "last_hit", "index"] {
        m.remove(key);
    }
    digest(&row)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FirewallPlan {
    pub identity: ControllerIdentity,
    pub network_id: String,
    pub flows: Vec<ServiceFlow>,
    pub exceptions: Vec<ExceptionDraft>,
    pub inventory_fingerprint: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub fingerprint: String,
}
impl FirewallPlan {
    pub fn new(
        identity: ControllerIdentity,
        network_id: String,
        mut flows: Vec<ServiceFlow>,
        inventory: &FirewallInventory,
        now: DateTime<Utc>,
    ) -> Result<Self, Error> {
        if identity.api_doc_version != CONTRACT || flows.is_empty() || flows.len() > MAX_STEPS {
            return Err(invalid());
        }
        validate_resource_id(&identity.site_id)?;
        validate_resource_id(&network_id)?;
        flows.sort();
        flows.dedup();
        let checks = inventory.assess(&network_id, &flows)?;
        if checks.iter().any(|c| c.access == Access::Unknown) {
            return Err(Error::Unsupported("network service policy"));
        }
        let mut plan = Self {
            identity,
            exceptions: inventory.exceptions(&network_id, &flows)?,
            network_id,
            flows,
            inventory_fingerprint: inventory.fingerprint()?,
            created_at: now,
            expires_at: now + Duration::minutes(5),
            fingerprint: String::new(),
        };
        if inventory.policies().len() + plan.exceptions.len() > super::session_firewall::LIMIT {
            return Err(Error::Unsupported("firewall policy capacity"));
        }
        for d in &plan.exceptions {
            current_order(inventory, &d.source_zone_id, &d.destination_zone_id)?;
        }
        plan.fingerprint = plan.calculate()?;
        Ok(plan)
    }
    fn calculate(&self) -> Result<String, Error> {
        digest(&(
            &self.identity,
            &self.network_id,
            &self.flows,
            &self.exceptions,
            &self.inventory_fingerprint,
            self.created_at,
            self.expires_at,
        ))
    }
    pub fn validate(
        &self,
        client: &SessionClient,
        now: DateTime<Utc>,
        recovery: bool,
    ) -> Result<(), Error> {
        if self.identity.api_doc_version != CONTRACT
            || self.identity.authority != client.authority()
            || self.fingerprint != self.calculate()?
            || self.expires_at - self.created_at != Duration::minutes(5)
            || self.flows.is_empty()
            || self.flows.len() > MAX_STEPS
            || self.exceptions.len() > MAX_STEPS
            || self.inventory_fingerprint.len() != 64
        {
            return Err(invalid());
        }
        validate_resource_id(&self.network_id)?;
        client.selected(&self.identity.site_id)?;
        if self.created_at > now + Duration::seconds(60) || (!recovery && now >= self.expires_at) {
            return Err(Error::PlanExpired);
        }
        Ok(())
    }
    fn body(&self, i: usize) -> Result<Value, Error> {
        let d = self.exceptions.get(i).ok_or_else(invalid)?;
        Ok(
            json!({"name":format!("Vantyr access {} {}",&self.fingerprint[..12],i+1),
            "description":"Selected network access to a Vantyr service", "enabled":true,"action":"ALLOW",
            "ip_version":"IPV4","protocol":d.flow.protocol.wire(),"connection_state_type":"ALL",
            "connection_states":[],"create_allow_respond":false,"logging":false,
            "match_ip_sec":false,"match_opposite_protocol":false,"schedule":{"mode":"ALWAYS"},
            "source":{"zone_id":d.source_zone_id,"matching_target":"NETWORK","matching_target_type":"SPECIFIC",
                "network_ids":[d.network_id],"match_mac":false,"match_opposite_networks":false,
                "match_opposite_ports":false,"port_matching_type":"ANY"},
            "destination":{"zone_id":d.destination_zone_id,"matching_target":"IP","matching_target_type":"SPECIFIC",
                "ips":[d.flow.address.to_string()],"match_opposite_ips":false,"match_opposite_ports":false,
                "port_matching_type":"SPECIFIC","port":d.flow.port.to_string()}}),
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleReceipt {
    pub create_started: bool,
    pub policy_id: Option<String>,
    pub semantic_fingerprint: Option<String>,
    pub delete_started: bool,
    pub deleted: bool,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderReceipt {
    pub source_zone_id: String,
    pub destination_zone_id: String,
    pub started: bool,
    pub verified: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FirewallJournal {
    pub plan_fingerprint: String,
    pub rules: Vec<RuleReceipt>,
    pub orders: Vec<OrderReceipt>,
    pub applied: bool,
    pub recovered: bool,
}
impl FirewallJournal {
    pub fn new(plan: &FirewallPlan) -> Self {
        Self {
            plan_fingerprint: plan.fingerprint.clone(),
            rules: vec![RuleReceipt::default(); plan.exceptions.len()],
            orders: vec![],
            applied: false,
            recovered: false,
        }
    }
    fn validate(&self, plan: &FirewallPlan) -> Result<(), Error> {
        if self.plan_fingerprint != plan.fingerprint
            || self.rules.len() != plan.exceptions.len()
            || self.orders.len() > MAX_STEPS
        {
            return Err(invalid());
        }
        let mut ids = BTreeSet::new();
        for r in &self.rules {
            if let Some(id) = &r.policy_id {
                validate_resource_id(id)?;
                if !ids.insert(id) {
                    return Err(invalid());
                }
                if !r.create_started {
                    return Err(invalid());
                }
            }
            if r.semantic_fingerprint.is_some() && r.policy_id.is_none() {
                return Err(invalid());
            }
            if r.deleted && (!r.delete_started || r.policy_id.is_none()) {
                return Err(invalid());
            }
        }
        let mut pairs = BTreeSet::new();
        for r in &self.orders {
            if !pairs.insert((&r.source_zone_id, &r.destination_zone_id))
                || !plan.exceptions.iter().any(|d| {
                    d.source_zone_id == r.source_zone_id
                        && d.destination_zone_id == r.destination_zone_id
                })
                || (r.verified && !r.started)
            {
                return Err(invalid());
            }
        }
        if self.recovered && !self.rules.iter().all(|r| r.deleted || !r.create_started) {
            return Err(invalid());
        }
        Ok(())
    }
    fn ids(&self) -> BTreeSet<String> {
        self.rules
            .iter()
            .filter_map(|r| r.policy_id.clone())
            .collect()
    }
}

/// The server must save the complete journal durably before returning, under
/// fresh parent authority and the controller's exclusive operation lease.
#[async_trait]
pub trait FirewallCheckpoint: Send + Sync {
    async fn save(&self, journal: &FirewallJournal) -> Result<DateTime<Utc>, Error>;
}

pub(crate) enum Mutation {
    Create(Value),
    Order(Value),
    Delete(String),
}
impl Mutation {
    pub(crate) fn method_suffix_body(
        self,
    ) -> Result<(reqwest::Method, String, Option<Value>), Error> {
        Ok(match self {
            Self::Create(body) => (
                reqwest::Method::POST,
                "firewall-policies".into(),
                Some(body),
            ),
            Self::Order(body) => (
                reqwest::Method::PUT,
                "firewall-policies/batch-reorder".into(),
                Some(body),
            ),
            Self::Delete(id) => {
                validate_resource_id(&id)?;
                (
                    reqwest::Method::DELETE,
                    format!("firewall-policies/{id}"),
                    None,
                )
            }
        })
    }
}

fn owned_matches(plan: &FirewallPlan, i: usize, row: &Value) -> Result<(), Error> {
    let body = plan.body(i)?;
    let observed = row.as_object().ok_or_else(invalid)?;
    let metadata = [
        "_id",
        "index",
        "hits",
        "last_hit",
        "predefined",
        "report_flow",
        "report_flow_supported",
        "icmp_typename",
        "icmp_v6_typename",
    ];
    if body
        .as_object()
        .ok_or_else(invalid)?
        .iter()
        .any(|(k, v)| row.get(k) != Some(v))
        || observed
            .keys()
            .any(|k| body.get(k).is_none() && !metadata.contains(&k.as_str()))
        || row.get("predefined") != Some(&Value::Bool(false))
    {
        return Err(Error::StalePlan);
    }
    Ok(())
}

pub struct FirewallExecutor<'a> {
    client: &'a SessionClient,
}
impl<'a> FirewallExecutor<'a> {
    pub fn new(client: &'a SessionClient) -> Self {
        Self { client }
    }
    async fn inventory(
        &self,
        plan: &FirewallPlan,
        journal: &FirewallJournal,
        recovery: bool,
    ) -> Result<FirewallInventory, Error> {
        if self
            .client
            .application_version_for_site(&plan.identity.site_id)
            .await?
            != plan.identity.application_version
        {
            return Err(Error::StalePlan);
        }
        let inv = self
            .client
            .firewall_inventory(&plan.identity.site_id)
            .await?;
        let base = inv.without_owned(&journal.ids());
        if base.fingerprint()? != plan.inventory_fingerprint {
            return Err(Error::StalePlan);
        }
        // Recompute the exact intended exceptions against the unmodified base;
        // a valid digest alone does not authorize another network or endpoint.
        if base.exceptions(&plan.network_id, &plan.flows)? != plan.exceptions {
            return Err(invalid());
        }
        for (i, r) in journal.rules.iter().enumerate() {
            if let Some(id) = &r.policy_id {
                if let Some(row) = inv
                    .policies()
                    .iter()
                    .find(|p| text(p, "_id") == Some(id.as_str()))
                {
                    owned_matches(plan, i, row)?;
                    if r.deleted {
                        return Err(Error::StalePlan);
                    }
                    if let Some(hash) = &r.semantic_fingerprint {
                        if semantic(row)? != *hash {
                            return Err(Error::StalePlan);
                        }
                    }
                } else if !(recovery && r.delete_started) {
                    return Err(Error::StalePlan);
                }
            }
        }
        if recovery {
            for o in journal.orders.iter().filter(|o| o.verified) {
                let indices: Vec<_> = plan
                    .exceptions
                    .iter()
                    .enumerate()
                    .filter(|(i, d)| {
                        d.source_zone_id == o.source_zone_id
                            && d.destination_zone_id == o.destination_zone_id
                            && journal.rules[*i].policy_id.as_deref().is_some_and(|id| {
                                inv.policies().iter().any(|r| text(r, "_id") == Some(id))
                            })
                    })
                    .map(|(i, _)| i)
                    .collect();
                if current_order(&inv, &o.source_zone_id, &o.destination_zone_id)?
                    != ordering(
                        plan,
                        journal,
                        &inv,
                        &o.source_zone_id,
                        &o.destination_zone_id,
                        &indices,
                    )?
                {
                    return Err(Error::StalePlan);
                }
            }
        }
        Ok(inv)
    }
    async fn checkpoint(
        &self,
        plan: &FirewallPlan,
        journal: &FirewallJournal,
        hook: &impl FirewallCheckpoint,
        recovery: bool,
    ) -> Result<(), Error> {
        journal.validate(plan)?;
        let now = hook.save(journal).await?;
        plan.validate(self.client, now, recovery)
    }
    /// Never retries a started creation or order write. A repeated explicit
    /// request may resume only known acknowledged/verified steps.
    pub async fn apply(
        &self,
        plan: &FirewallPlan,
        journal: &mut FirewallJournal,
        hook: &impl FirewallCheckpoint,
        now: DateTime<Utc>,
    ) -> Result<(), Error> {
        plan.validate(self.client, now, false)?;
        journal.validate(plan)?;
        if journal.recovered {
            return Err(invalid());
        }
        for i in 0..journal.rules.len() {
            let inv = self.inventory(plan, journal, false).await?;
            if journal.rules[i].policy_id.is_some() {
                if journal.rules[i].semantic_fingerprint.is_none() {
                    let id = journal.rules[i].policy_id.as_deref().ok_or_else(invalid)?;
                    let row = inv
                        .policies()
                        .iter()
                        .find(|p| text(p, "_id") == Some(id))
                        .ok_or(Error::StalePlan)?;
                    journal.rules[i].semantic_fingerprint = Some(semantic(row)?);
                    self.checkpoint(plan, journal, hook, false).await?;
                }
                continue;
            }
            if journal.rules[i].create_started {
                return Err(Error::Transport("uncertain firewall creation"));
            }
            journal.rules[i].create_started = true;
            self.checkpoint(plan, journal, hook, false).await?;
            let value = self
                .client
                .firewall_mutation(&plan.identity.site_id, Mutation::Create(plan.body(i)?))
                .await?;
            let id = value
                .get("_id")
                .and_then(Value::as_str)
                .ok_or(Error::Transport("unacknowledged firewall creation"))?;
            validate_resource_id(id)?;
            if inv.policies().iter().any(|r| text(r, "_id") == Some(id))
                || journal.ids().contains(id)
            {
                return Err(Error::StalePlan);
            }
            journal.rules[i].policy_id = Some(id.into());
            // ID is durable BEFORE readback or another controller write.
            self.checkpoint(plan, journal, hook, false).await?;
            let readback = self.inventory(plan, journal, false).await?;
            let row = readback
                .policies()
                .iter()
                .find(|p| text(p, "_id") == Some(id))
                .ok_or(Error::StalePlan)?;
            journal.rules[i].semantic_fingerprint = Some(semantic(row)?);
            self.checkpoint(plan, journal, hook, false).await?;
        }
        let mut pairs = BTreeMap::<(String, String), Vec<usize>>::new();
        for (i, d) in plan.exceptions.iter().enumerate() {
            pairs
                .entry((d.source_zone_id.clone(), d.destination_zone_id.clone()))
                .or_default()
                .push(i);
        }
        for ((source, destination), indices) in pairs {
            let inv = self.inventory(plan, journal, false).await?;
            let wanted = ordering(plan, journal, &inv, &source, &destination, &indices)?;
            let actual = current_order(&inv, &source, &destination)?;
            let o =
                match journal.orders.iter().position(|o| {
                    o.source_zone_id == source && o.destination_zone_id == destination
                }) {
                    Some(i) => i,
                    None => {
                        journal.orders.push(OrderReceipt {
                            source_zone_id: source.clone(),
                            destination_zone_id: destination.clone(),
                            ..OrderReceipt::default()
                        });
                        journal.orders.len() - 1
                    }
                };
            if actual != wanted {
                if journal.orders[o].started {
                    return Err(Error::Transport("uncertain firewall ordering"));
                }
                journal.orders[o].started = true;
                self.checkpoint(plan, journal, hook, false).await?;
                self.client
                    .firewall_mutation(
                        &plan.identity.site_id,
                        Mutation::Order(json!({
                    "source_zone_id":source,"destination_zone_id":destination,
                    "before_predefined_ids":wanted.0,"after_predefined_ids":wanted.1})),
                    )
                    .await?;
                let readback = self.inventory(plan, journal, false).await?;
                if current_order(&readback, &source, &destination)? != wanted {
                    return Err(Error::StalePlan);
                }
            }
            journal.orders[o].started = true;
            journal.orders[o].verified = true;
            self.checkpoint(plan, journal, hook, false).await?;
        }
        let inv = self.inventory(plan, journal, false).await?;
        if inv
            .assess(&plan.network_id, &plan.flows)?
            .iter()
            .any(|a| !matches!(a.access, Access::AllowedByPolicy | Access::SameSubnet))
        {
            return Err(Error::StalePlan);
        }
        journal.applied = true;
        self.checkpoint(plan, journal, hook, false).await
    }
    /// Recovery deletes only acknowledged, unchanged owned IDs. Removing those
    /// insertions restores the existing order without writing an old ruleset.
    pub async fn rollback(
        &self,
        plan: &FirewallPlan,
        journal: &mut FirewallJournal,
        hook: &impl FirewallCheckpoint,
        now: DateTime<Utc>,
    ) -> Result<(), Error> {
        plan.validate(self.client, now, true)?;
        journal.validate(plan)?;
        if journal
            .rules
            .iter()
            .any(|r| r.create_started && r.policy_id.is_none())
        {
            return Err(Error::Transport("unacknowledged firewall creation"));
        }
        for i in (0..journal.rules.len()).rev() {
            let inv = self.inventory(plan, journal, true).await?;
            if journal.rules[i].deleted || !journal.rules[i].create_started {
                continue;
            }
            let id = journal.rules[i].policy_id.clone().ok_or_else(invalid)?;
            if inv
                .policies()
                .iter()
                .any(|r| text(r, "_id") == Some(id.as_str()))
            {
                if journal.rules[i].delete_started {
                    return Err(Error::Transport("uncertain firewall deletion"));
                }
                journal.rules[i].delete_started = true;
                self.checkpoint(plan, journal, hook, true).await?;
                self.client
                    .firewall_mutation(&plan.identity.site_id, Mutation::Delete(id.clone()))
                    .await?;
                let readback = self.inventory(plan, journal, true).await?;
                if readback
                    .policies()
                    .iter()
                    .any(|r| text(r, "_id") == Some(id.as_str()))
                {
                    return Err(Error::Transport("firewall deletion not verified"));
                }
            }
            // A missing ID proves the desired recovery result even if DELETE's
            // acknowledgement was lost. Never adopt/delete a name-matched rule.
            journal.rules[i].deleted = true;
            self.checkpoint(plan, journal, hook, true).await?;
        }
        self.inventory(plan, journal, true).await?;
        journal.recovered = true;
        self.checkpoint(plan, journal, hook, true).await
    }
}

fn current_order(
    inv: &FirewallInventory,
    source: &str,
    destination: &str,
) -> Result<(Vec<String>, Vec<String>), Error> {
    let mut rules: Vec<_> = inv
        .policies()
        .iter()
        .filter(|p| pair(p) == Some((source, destination)))
        .collect();
    rules.sort_by_key(|p| p["index"].as_i64());
    let boundary = rules
        .iter()
        .filter(|p| p["predefined"] == true)
        .filter_map(|p| p["index"].as_i64())
        .min()
        .ok_or_else(invalid)?;
    let mut before = vec![];
    let mut after = vec![];
    for r in rules.into_iter().filter(|r| r["predefined"] == false) {
        let id = text(r, "_id").ok_or_else(invalid)?.to_owned();
        if r["index"].as_i64().ok_or_else(invalid)? < boundary {
            before.push(id);
        } else {
            after.push(id);
        }
    }
    Ok((before, after))
}
fn ordering(
    plan: &FirewallPlan,
    journal: &FirewallJournal,
    inv: &FirewallInventory,
    source: &str,
    destination: &str,
    indices: &[usize],
) -> Result<(Vec<String>, Vec<String>), Error> {
    let ids = journal.ids();
    let (mut before, mut after) = current_order(inv, source, destination)?;
    let current: BTreeSet<_> = before.iter().chain(&after).cloned().collect();
    before.retain(|id| !ids.contains(id));
    after.retain(|id| !ids.contains(id));
    for &i in indices {
        let d = &plan.exceptions[i];
        let id = journal.rules[i].policy_id.clone().ok_or_else(invalid)?;
        let list = if before.contains(&d.before_rule_id) {
            &mut before
        } else if after.contains(&d.before_rule_id) {
            &mut after
        } else {
            // A system-defined deny cannot be included in the user-ID list.
            // Place the insertion before the first system boundary instead.
            let block = inv
                .policies()
                .iter()
                .find(|r| text(r, "_id") == Some(d.before_rule_id.as_str()))
                .ok_or_else(invalid)?;
            if block["predefined"] != true {
                return Err(invalid());
            }
            &mut before
        };
        let position = list
            .iter()
            .position(|s| s == &d.before_rule_id)
            .unwrap_or(list.len());
        list.insert(position, id);
    }
    if current != before.iter().chain(&after).cloned().collect() {
        return Err(Error::StalePlan);
    }
    Ok((before, after))
}
