//! Strict HTTP-only adapters for nested shared policy values.
//!
//! These types define field sets, then convert one-for-one into the maintained
//! model. They do not validate rule meaning or authorize a grant. Stored Policy
//! and worker deserialization remain unchanged. Dynamic maps retain the shared
//! typed-key duplicate detector; no intermediate JSON Value collapses keys.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer};
use uuid::Uuid;
use vantyr_network_policy::{
    ActionKind, Effect, Exception, ExceptionScope, Rule, RuleMatcher, Schedule,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HttpRule {
    id: String,
    effect: Effect,
    matcher: HttpMatcher,
    schedule: Option<HttpSchedule>,
    reason: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HttpSchedule {
    weekdays: Vec<u8>,
    start_minute: u32,
    end_minute: u32,
    timezone: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum HttpMatcher {
    DomainSuffix(String),
    HostExact(String),
    Category(String),
    Any,
    HttpPathExact { host: String, path: String },
    HttpPathPrefix { host: String, path: String },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum HttpScope {
    Device(Uuid),
    Person(Uuid),
    DeviceAction { device_id: Uuid, action: ActionKind },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HttpException {
    id: String,
    approver: Uuid,
    approved_at: DateTime<Utc>,
    scope: HttpScope,
    rules: Vec<HttpRule>,
    expires_at: DateTime<Utc>,
    revoked_at: Option<DateTime<Utc>>,
}

impl From<HttpSchedule> for Schedule {
    fn from(value: HttpSchedule) -> Self {
        Self {
            weekdays: value.weekdays,
            start_minute: value.start_minute,
            end_minute: value.end_minute,
            timezone: value.timezone,
        }
    }
}

impl From<HttpMatcher> for RuleMatcher {
    fn from(value: HttpMatcher) -> Self {
        match value {
            HttpMatcher::DomainSuffix(v) => Self::DomainSuffix(v),
            HttpMatcher::HostExact(v) => Self::HostExact(v),
            HttpMatcher::Category(v) => Self::Category(v),
            HttpMatcher::Any => Self::Any,
            HttpMatcher::HttpPathExact { host, path } => Self::HttpPathExact { host, path },
            HttpMatcher::HttpPathPrefix { host, path } => Self::HttpPathPrefix { host, path },
        }
    }
}

impl From<HttpScope> for ExceptionScope {
    fn from(value: HttpScope) -> Self {
        match value {
            HttpScope::Device(id) => Self::Device(id),
            HttpScope::Person(id) => Self::Person(id),
            HttpScope::DeviceAction { device_id, action } => {
                Self::DeviceAction { device_id, action }
            }
        }
    }
}

impl From<HttpRule> for Rule {
    fn from(value: HttpRule) -> Self {
        Self {
            id: value.id,
            effect: value.effect,
            matcher: value.matcher.into(),
            schedule: value.schedule.map(Into::into),
            reason: value.reason,
        }
    }
}

impl From<HttpException> for Exception {
    fn from(value: HttpException) -> Self {
        Self {
            id: value.id,
            approver: value.approver,
            approved_at: value.approved_at,
            scope: value.scope.into(),
            rules: value.rules.into_iter().map(Into::into).collect(),
            expires_at: value.expires_at,
            revoked_at: value.revoked_at,
        }
    }
}

pub(super) fn deserialize_rules<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Rule>, D::Error> {
    Vec::<HttpRule>::deserialize(d).map(|rules| rules.into_iter().map(Into::into).collect())
}

pub(super) fn deserialize_profiles<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<String, Vec<Rule>>, D::Error> {
    let profiles: BTreeMap<String, Vec<HttpRule>> =
        vantyr_network_policy::deserialize_unique_btree_map(d)?;
    Ok(profiles
        .into_iter()
        .map(|(id, rules)| (id, rules.into_iter().map(Into::into).collect()))
        .collect())
}

pub(super) fn deserialize_person_rules<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<Uuid, Vec<Rule>>, D::Error> {
    let people: BTreeMap<Uuid, Vec<HttpRule>> =
        vantyr_network_policy::deserialize_unique_btree_map(d)?;
    Ok(people
        .into_iter()
        .map(|(id, rules)| (id, rules.into_iter().map(Into::into).collect()))
        .collect())
}

pub(super) fn deserialize_exceptions<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Vec<Exception>, D::Error> {
    Vec::<HttpException>::deserialize(d).map(|values| values.into_iter().map(Into::into).collect())
}

pub(super) fn deserialize_scope<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<ExceptionScope, D::Error> {
    HttpScope::deserialize(d).map(Into::into)
}
