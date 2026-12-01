//! Closed HTTP/read contract. Stored snapshots are decoded independently of live
//! rules; malformed/unsupported history becomes an explicit unreadable marker.
use super::network_alert_dto::*;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateRule {
    pub expected_revision: i64,
    pub rule: NetworkRuleWrite,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteRule {
    pub family: AlertFamily,
    pub expected_revision: i64,
}
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CreateBinding {
    UserPush { recipient_user_id: Uuid },
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisableBinding {
    pub family: AlertFamily,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserKeys {
    pub p256dh: String,
    pub auth: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterBrowser {
    pub endpoint: String,
    pub keys: BrowserKeys,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeliveryQuery {
    pub target_id: Uuid,
}
#[derive(Serialize)]
pub struct SelfBinding {
    pub binding_id: Option<Uuid>,
}
#[derive(Serialize)]
pub struct NotificationDetails {
    pub title: String,
    pub body: String,
    pub url: String,
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryQuery {
    pub before_matched_at: Option<DateTime<Utc>>,
    pub before_id: Option<Uuid>,
    pub limit: Option<i64>,
}
impl HistoryQuery {
    pub fn cursor(&self) -> Result<(DateTime<Utc>, Uuid, i64), &'static str> {
        let limit = self.limit.unwrap_or(100);
        if !(1..=200).contains(&limit) {
            return Err("history page bound");
        }
        match (self.before_matched_at, self.before_id) {
            (None, None) => Ok((DateTime::<Utc>::MAX_UTC, Uuid::from_u128(u128::MAX), limit)),
            (Some(t), Some(id)) if !id.is_nil() => Ok((t, id, limit)),
            _ => Err("history cursor requires timestamp and id"),
        }
    }
}
#[derive(Serialize)]
pub struct RuleView {
    pub id: Uuid,
    pub revision: i64,
    pub settings: NetworkRuleWrite,
}
#[derive(Serialize)]
pub struct RuleList {
    pub family: AlertFamily,
    pub rules: Vec<RuleView>,
    pub limit: usize,
}
#[derive(Serialize)]
pub struct BindingView {
    pub id: Uuid,
    pub recipient_user_id: Uuid,
    pub kind: String,
    pub provider_id: String,
    pub enabled: bool,
}
#[derive(Default, Serialize, sqlx::FromRow)]
pub struct TargetSummary {
    pub jobs_without_targets: i64,
    pub pending: i64,
    pub delivered: i64,
    pub retryable: i64,
    pub terminal: i64,
    pub cancelled: i64,
    pub expired: i64,
    pub browsers_pending: i64,
    pub browsers_accepted: i64,
    pub browsers_failed: i64,
    pub browsers_cancelled: i64,
}
#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum HistoryRecord {
    Available { history: Box<HistoryView> },
    Unreadable { id: Uuid, reason: &'static str },
}
#[derive(Serialize)]
pub struct HistoryView {
    pub family: AlertFamily,
    pub id: Uuid,
    pub rule_id: Uuid,
    pub rule_revision: i64,
    pub rule_name: String,
    pub source_key: NetworkSourceKey,
    pub gateway_id: Uuid,
    pub device_id: Option<Uuid>,
    pub observation: RetainedObservation,
    pub decision: ObservedDecision,
    pub category: CategoryEvidence,
    pub match_snapshot: MatchSnapshot,
    pub observed_at: DateTime<Utc>,
    pub received_at: DateTime<Utc>,
    pub matched_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub delivery: TargetSummary,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MatchSnapshot {
    pub version: u8,
    pub condition: NetworkCondition,
    pub outcome: Outcome,
}
#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Outcome {
    Matched { field: Field },
}
#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    Host,
    ObservablePath,
    Url,
    BlockedCategory,
}
#[derive(Deserialize)]
#[serde(tag = "source", rename_all = "snake_case", deny_unknown_fields)]
enum Key {
    Dns {
        household_id: Uuid,
        event_id: Uuid,
    },
    Proxy {
        household_id: Uuid,
        gateway_id: Uuid,
        event_id: Uuid,
    },
}
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Observation {
    Dns {
        host: String,
    },
    Http {
        visibility: Visibility,
        host: String,
        origin: String,
        path: Path,
    },
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Visibility {
    PlainHttp,
    InspectedHttps,
    Connect,
}
#[derive(Deserialize)]
#[serde(
    tag = "state",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum Path {
    Available(String),
    Redacted,
    Unavailable,
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Decision {
    Allowed,
    Blocked,
    Unknown,
}
#[derive(Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
enum Category {
    Unknown,
    Known { provenance: Provenance },
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Provenance {
    key: String,
    classifier_id: String,
    classifier_revision: u64,
    entry_id: String,
    basis: Basis,
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Basis {
    Domain,
    SafeUrlPrefix,
}
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Matched {
    Keyword {
        target: KeywordTarget,
        pattern: String,
    },
    Domain,
    Path,
    Url,
    BlockedCategory {
        category_key: String,
    },
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    version: u8,
    family: AlertFamily,
    source_key: Key,
    gateway_id: Uuid,
    device_id: Option<Uuid>,
    observation: Observation,
    decision: Decision,
    category: Category,
    observed_at: DateTime<Utc>,
    received_at: DateTime<Utc>,
    matched_at: DateTime<Utc>,
    rule_id: Uuid,
    rule_revision: i64,
    rule_name: String,
    matched: Matched,
    match_snapshot: MatchSnapshot,
}
/// Only persisted DB rows enter here. This is NOT an HTTP category constructor.
pub(super) fn decode(
    hid: Uuid,
    row: super::network_alert_db::HistoryRow,
    delivery: TargetSummary,
) -> HistoryRecord {
    let id = row.id;
    let parse = || -> Option<HistoryView> {
        let s: Stored = serde_json::from_value(row.payload).ok()?;
        if s.version != 2
            || s.match_snapshot.version != 1
            || s.rule_revision <= 0
            || s.rule_id.is_nil()
            || s.gateway_id.is_nil()
            || row.expires_at <= s.observed_at
        {
            return None;
        }
        let key = match s.source_key {
            Key::Dns {
                household_id,
                event_id,
            } => NetworkSourceKey::Dns {
                household_id,
                event_id,
            },
            Key::Proxy {
                household_id,
                gateway_id,
                event_id,
            } => NetworkSourceKey::Proxy {
                household_id,
                gateway_id,
                event_id,
            },
        };
        if key.household_id() != hid {
            return None;
        }
        let observation = match s.observation {
            Observation::Dns { host } => RetainedObservation::Dns { host },
            Observation::Http {
                visibility,
                host,
                origin,
                path,
            } => RetainedObservation::Http {
                visibility: match visibility {
                    Visibility::PlainHttp => HttpVisibility::PlainHttp,
                    Visibility::InspectedHttps => HttpVisibility::InspectedHttps,
                    Visibility::Connect => HttpVisibility::Connect,
                },
                host,
                origin,
                path: match path {
                    Path::Available(v) => RetainedPath::Available(v),
                    Path::Redacted => RetainedPath::Redacted,
                    Path::Unavailable => RetainedPath::Unavailable,
                },
            },
        };
        let decision = match s.decision {
            Decision::Allowed => ObservedDecision::Allowed,
            Decision::Blocked => ObservedDecision::Blocked,
            Decision::Unknown => ObservedDecision::Unknown,
        };
        let category = match s.category {
            Category::Unknown => CategoryEvidence::Unknown,
            Category::Known { provenance: p } => CategoryEvidence::Known {
                provenance: ServerCategoryEvidence::from_server_classifier(
                    p.key,
                    p.classifier_id,
                    p.classifier_revision,
                    p.entry_id,
                    match p.basis {
                        Basis::Domain => CategoryBasis::Domain,
                        Basis::SafeUrlPrefix => CategoryBasis::SafeUrlPrefix,
                    },
                )
                .ok()?,
            },
        };
        // The immutable snapshot is the sole authority for an old match. Derive
        // the reported field from the snapshot's own condition; never rebuild a
        // live rule body or re-run the matcher to explain retained history.
        let Outcome::Matched { field: expected } = &s.match_snapshot.outcome;
        let condition_field = match &s.match_snapshot.condition {
            NetworkCondition::Keyword { target, .. } => match target {
                KeywordTarget::Host => Field::Host,
                KeywordTarget::ObservablePath => Field::ObservablePath,
            },
            NetworkCondition::Domain { .. } => Field::Host,
            NetworkCondition::Path { .. } => Field::ObservablePath,
            NetworkCondition::Url { .. } => Field::Url,
            NetworkCondition::BlockedCategory { .. } => Field::BlockedCategory,
        };
        if *expected != condition_field {
            return None;
        }
        let summary_valid = match (&s.matched, &s.match_snapshot.condition) {
            (
                Matched::Keyword {
                    target: a,
                    pattern: b,
                },
                NetworkCondition::Keyword {
                    target: c,
                    pattern: d,
                    ..
                },
            ) => std::mem::discriminant(a) == std::mem::discriminant(c) && b == d,
            (Matched::Domain, NetworkCondition::Domain { .. })
            | (Matched::Path, NetworkCondition::Path { .. })
            | (Matched::Url, NetworkCondition::Url { .. }) => true,
            (
                Matched::BlockedCategory { category_key: a },
                NetworkCondition::BlockedCategory { category_key: b },
            ) => a == b,
            _ => false,
        };
        if !summary_valid {
            return None;
        }
        Some(HistoryView {
            family: s.family,
            id,
            rule_id: s.rule_id,
            rule_revision: s.rule_revision,
            rule_name: s.rule_name,
            source_key: key,
            gateway_id: s.gateway_id,
            device_id: s.device_id,
            observation,
            decision,
            category,
            match_snapshot: MatchSnapshot {
                version: 1,
                condition: s.match_snapshot.condition,
                outcome: Outcome::Matched { field: *expected },
            },
            observed_at: s.observed_at,
            received_at: s.received_at,
            matched_at: s.matched_at,
            expires_at: row.expires_at,
            delivery,
        })
    };
    match parse() {
        Some(history) => HistoryRecord::Available {
            history: Box::new(history),
        },
        None => HistoryRecord::Unreadable {
            id,
            reason: "unsupported_or_invalid_snapshot",
        },
    }
}
