//! Transaction-bound network-alert store. Household rule routes and the owned
//! browser dispatcher reuse this store; the legacy generic provider prototype
//! below stays disconnected from production notification delivery.
//!
//! Required caller prefix: global advisory lock (when the operation uses it),
//! then sorted households, users, sorted dashboard origins, then downstream.
//! All recipient/approver users must be prelocked in that order before entry.
//! These functions NEVER acquire late root/user/household locks. Each mutating
//! routine uses a savepoint, so a caller cannot accidentally commit half an
//! alert admission after catching an error. Source insertion is still in the
//! outer transaction and must be rolled back by its owner if admission fails.

use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::{Acquire, Connection, PgConnection, Postgres, Transaction};
use std::collections::BTreeSet;
use uuid::Uuid;

use super::authz::{self, NetworkGrant};
use super::network_alert_db as db;
use super::network_alert_dto::*;
use super::network_alert_match::{evaluate_rules, MatchObservation, MatchOutcome, MatchedField};

pub const MAX_BINDINGS: i64 = 256;
// Compact exact identities live for30d even after visible query retention. The
// production budget must cover sustained Home traffic, not a small test run.
pub const MAX_ADMISSIONS: i64 = 10_000_000;
pub const MAX_EVALUATIONS: i64 = 262_144;
pub const MAX_COOLDOWNS: i64 = 4096;
pub const MAX_HISTORY: i64 = 5000;
pub const MAX_OUTBOX: i64 = 4096;
pub const MAX_ATTEMPTS: i32 = 8;
pub const LEASE_SECS: i64 = 30;
pub const MAX_HISTORY_PAGE: i64 = 200;
pub const EXTERNAL_DELIVERY_ENABLED: bool = false;

#[derive(Debug)]
pub enum StoreError {
    Invalid(&'static str),
    Forbidden,
    Conflict(&'static str),
    Capacity(&'static str),
    Sql(sqlx::Error),
    Encoding(serde_json::Error),
    DeliveryDisabled,
}
impl From<sqlx::Error> for StoreError {
    fn from(value: sqlx::Error) -> Self {
        Self::Sql(value)
    }
}
impl From<serde_json::Error> for StoreError {
    fn from(value: serde_json::Error) -> Self {
        Self::Encoding(value)
    }
}
pub type StoreResult<T> = Result<T, StoreError>;

/// Transaction-bound caller assertion, NOT proof that row locks were taken.
/// Conforming prefix is mandatory: optional global advisory -> sorted households
/// -> all needed users -> sorted dashboard origins -> downstream. Construction
/// and entry validation only READ maintained transaction state/coordinates;
/// neither takes a late lock. No Clone and no tx-independent constructor.
#[derive(Debug)]
pub struct PrelockedHousehold {
    household_id: Uuid,
    users: BTreeSet<Uuid>,
    transaction_id: String,
}
impl PrelockedHousehold {
    pub(super) async fn after_caller_locks(
        conn: &mut PgConnection,
        household_id: Uuid,
        users: &[Uuid],
    ) -> StoreResult<Self> {
        if !conn.is_in_transaction() {
            return Err(StoreError::Invalid(
                "alert context requires an active transaction",
            ));
        }
        if household_id.is_nil() || users.len() > 1024 || users.iter().any(Uuid::is_nil) {
            return Err(StoreError::Invalid("invalid prelock coordinates"));
        }
        let transaction_id = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
            .fetch_one(&mut *conn)
            .await?;
        let ctx = Self {
            household_id,
            users: users.iter().copied().collect(),
            transaction_id,
        };
        ctx.validate(conn).await?;
        Ok(ctx)
    }
    pub(super) async fn validate(&self, conn: &mut PgConnection) -> StoreResult<()> {
        if !conn.is_in_transaction() {
            return Err(StoreError::Invalid(
                "alert context requires an active transaction",
            ));
        }
        let current: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
            .fetch_one(&mut *conn)
            .await?;
        if current != self.transaction_id {
            return Err(StoreError::Invalid(
                "alert context belongs to another transaction",
            ));
        }
        let users: Vec<Uuid> = self.users.iter().copied().collect();
        let valid:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_households WHERE id=$1) AND (SELECT count(*) FROM dashboard_users WHERE id=ANY($2))=$3")
            .bind(self.household_id).bind(&users).bind(users.len() as i64).fetch_one(conn).await?;
        if !valid {
            return Err(StoreError::Invalid(
                "alert context coordinates are no longer live",
            ));
        }
        Ok(())
    }
    fn user(&self, id: Uuid) -> StoreResult<()> {
        if !self.users.contains(&id) {
            return Err(StoreError::Invalid("user was not prelocked"));
        }
        Ok(())
    }
}

async fn finish<T>(sp: Transaction<'_, Postgres>, result: StoreResult<T>) -> StoreResult<T> {
    match result {
        Ok(value) => {
            sp.commit().await?;
            Ok(value)
        }
        Err(error) => {
            sp.rollback().await?;
            Err(error)
        }
    }
}
async fn admin(conn: &mut PgConnection, ctx: &PrelockedHousehold, actor: Uuid) -> StoreResult<()> {
    ctx.user(actor)?;
    if db::live_user_role(conn, actor).await?.is_none()
        || !authz::has_grant_on_conn(conn, actor, ctx.household_id, NetworkGrant::Admin).await?
    {
        return Err(StoreError::Forbidden);
    }
    Ok(())
}
async fn all_coordinates(conn: &mut PgConnection, ctx: &PrelockedHousehold) -> StoreResult<()> {
    for user in db::household_user_coordinates(conn, ctx.household_id).await? {
        ctx.user(user)?;
    }
    Ok(())
}
async fn device(conn: &mut PgConnection, hid: Uuid, id: Uuid) -> StoreResult<()> {
    if id.is_nil()
        || !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM network_devices WHERE household_id=$1 AND id=$2)",
        )
        .bind(hid)
        .bind(id)
        .fetch_one(conn)
        .await?
    {
        return Err(StoreError::Invalid("device is not owned by household"));
    }
    Ok(())
}
async fn approved_binding(
    conn: &mut PgConnection,
    ctx: &PrelockedHousehold,
    row: &db::BindingRow,
) -> StoreResult<()> {
    ctx.user(row.recipient_user_id)?;
    if !row.enabled || !db::can_read(conn, ctx.household_id, row.recipient_user_id).await? {
        return Err(StoreError::Forbidden);
    }
    match row.kind.as_str() {
        "user_push" if row.provider_id == "web_push" && row.approved_by.is_none() => {}
        "global_provider"
            if provider_allowed(&row.provider_id) && row.provider_id != "web_push" =>
        {
            let approver = row.approved_by.ok_or(StoreError::Forbidden)?;
            ctx.user(approver)?;
            if db::live_user_role(conn, approver).await?.as_deref() != Some("admin")
                || !db::can_read(conn, ctx.household_id, approver).await?
            {
                return Err(StoreError::Forbidden);
            }
        }
        _ => return Err(StoreError::Forbidden),
    }
    Ok(())
}
fn provider_allowed(provider: &str) -> bool {
    matches!(
        provider,
        "web_push"
            | "email"
            | "slack"
            | "discord"
            | "teams"
            | "telegram"
            | "ntfy"
            | "pushover"
            | "webhook"
            | "home_assistant"
    )
}

/// Programmatic server-owned binding request. Never a URL/credential DTO.
/// A global destination approval requires an authenticated platform admin
/// `actor` equal to `approved_by`, not a user id supplied as an assertion.
pub enum BindingDestination {
    UserPush,
    GlobalProvider {
        provider_id: String,
        approved_by: Uuid,
    },
}
pub async fn create_binding(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &PrelockedHousehold,
    actor: Uuid,
    recipient: Uuid,
    destination: BindingDestination,
) -> StoreResult<Uuid> {
    ctx.validate(&mut **tx).await?;
    let mut sp = tx.begin().await?;
    let result = async {
        admin(&mut sp, ctx, actor).await?;
        let (kind, provider_id, approved_by) = match destination {
            BindingDestination::UserPush => ("user_push", "web_push".to_string(), None),
            BindingDestination::GlobalProvider {
                provider_id,
                approved_by,
            } => {
                if actor != approved_by
                    || db::live_user_role(&mut sp, actor).await?.as_deref() != Some("admin")
                {
                    return Err(StoreError::Forbidden);
                }
                ("global_provider", provider_id, Some(approved_by))
            }
        };
        let row = db::BindingRow {
            id: Uuid::new_v4(),
            recipient_user_id: recipient,
            kind: kind.into(),
            provider_id,
            approved_by,
            enabled: true,
        };
        approved_binding(&mut sp, ctx, &row).await?;
        if db::counts(&mut sp, ctx.household_id).await?.bindings >= MAX_BINDINGS {
            return Err(StoreError::Capacity("binding cap"));
        }
        db::insert_binding(&mut sp, ctx.household_id, &row).await?;
        Ok(row.id)
    }
    .await;
    finish(sp, result).await
}

/// None creates; Some(id,expected_revision) updates with CAS. Exact household
/// admin, referenced inventory device and every approved recipient are checked
/// again inside the caller's household lock. No platform-role inheritance.
pub async fn save_rule(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &PrelockedHousehold,
    actor: Uuid,
    target: Option<(Uuid, i64)>,
    rule: ValidatedNetworkRule,
    now: DateTime<Utc>,
) -> StoreResult<(Uuid, i64)> {
    ctx.validate(&mut **tx).await?;
    let mut sp = tx.begin().await?;
    let result = async {
        admin(&mut sp, ctx, actor).await?;
        let settings = rule.settings();
        if let NetworkScope::Device { device_id } = &settings.scope {
            device(&mut sp, ctx.household_id, *device_id).await?;
        }
        let bindings =
            db::bindings(&mut sp, ctx.household_id, &settings.recipient_binding_ids).await?;
        if bindings.len() != settings.recipient_binding_ids.len() {
            return Err(StoreError::Invalid("recipient binding outside household"));
        }
        for binding in &bindings {
            approved_binding(&mut sp, ctx, binding).await?;
        }
        let body = serde_json::to_value(settings)?;
        match target {
            None => {
                if db::counts(&mut sp, ctx.household_id).await?.rules
                    >= MAX_RULES_PER_HOUSEHOLD as i64
                {
                    return Err(StoreError::Capacity("rule cap"));
                }
                let id = Uuid::new_v4();
                db::insert_rule(&mut sp, ctx.household_id, id, &body, now).await?;
                Ok((id, 1))
            }
            Some((id, revision)) => {
                if id.is_nil() || revision <= 0 || revision == i64::MAX {
                    return Err(StoreError::Invalid("invalid rule revision"));
                }
                if !db::cas_rule(&mut sp, ctx.household_id, id, revision, &body, now).await? {
                    return Err(StoreError::Conflict("rule revision changed or absent"));
                }
                db::cancel_withdrawn_rule_jobs(
                    &mut sp,
                    ctx.household_id,
                    id,
                    settings.enabled,
                    &settings.recipient_binding_ids,
                )
                .await?;
                Ok((id, revision + 1))
            }
        }
    }
    .await;
    finish(sp, result).await
}
pub async fn delete_rule(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &PrelockedHousehold,
    actor: Uuid,
    id: Uuid,
    revision: i64,
) -> StoreResult<()> {
    ctx.validate(&mut **tx).await?;
    let mut sp = tx.begin().await?;
    let result = async {
        admin(&mut sp, ctx, actor).await?;
        if !db::delete_rule(&mut sp, ctx.household_id, id, revision).await? {
            return Err(StoreError::Conflict("rule revision changed or absent"));
        }
        db::cancel_rule_jobs(&mut sp, ctx.household_id, id).await?;
        Ok(())
    }
    .await;
    finish(sp, result).await
}

/// Trusted intake/classifier boundary, not Deserialize. Caller supplies only
/// the already persisted screened/redacted observation and its original digest.
/// Source insert and this call MUST share the outer transaction and lock.
pub struct RetainedAdmission {
    pub source_key: NetworkSourceKey,
    pub gateway_id: Uuid,
    pub device_id: Option<Uuid>,
    pub observation: RetainedObservation,
    pub decision: ObservedDecision,
    pub category: CategoryEvidence,
    pub observed_at: DateTime<Utc>,
    pub received_at: DateTime<Utc>,
    /// Source owner's current privacy deadline, already shortened as required.
    pub expires_at: DateTime<Utc>,
    /// Exact accepted-source payload digest; proxy includes instance binding.
    pub payload_sha256: String,
}
#[derive(Debug, PartialEq, Eq)]
pub enum AdmissionOutcome {
    CapacitySkipped,
    Replay,
    Novel {
        evaluations: usize,
        alerts: usize,
        jobs: usize,
    },
}

fn identity(key: &NetworkSourceKey) -> db::SourceIdentity {
    match key {
        NetworkSourceKey::Dns { event_id, .. } => db::SourceIdentity {
            source: "dns",
            source_gateway: Uuid::nil(),
            event_id: *event_id,
        },
        NetworkSourceKey::Proxy {
            gateway_id,
            event_id,
            ..
        } => db::SourceIdentity {
            source: "proxy",
            source_gateway: *gateway_id,
            event_id: *event_id,
        },
    }
}
fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

/// Immutable typed condition + actual outcome. The accepted HistoryMatch is
/// retained at the top-level read seam; no accepted DTO changes are required.
#[derive(Serialize)]
struct VersionedMatchSnapshot {
    version: u8,
    condition: NetworkCondition,
    outcome: SnapshotOutcome,
}
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum SnapshotOutcome {
    Matched { field: SnapshotField },
}
#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum SnapshotField {
    Host,
    ObservablePath,
    Url,
    BlockedCategory,
}

fn match_snapshot(
    rule: &ValidatedNetworkRule,
    field: MatchedField,
) -> StoreResult<(HistoryMatch, VersionedMatchSnapshot)> {
    let condition = &rule.settings().condition;
    let (matched, expected) = match condition {
        NetworkCondition::Keyword {
            target, pattern, ..
        } => (
            HistoryMatch::Keyword {
                target: *target,
                pattern: pattern.clone(),
            },
            match target {
                KeywordTarget::Host => MatchedField::Host,
                KeywordTarget::ObservablePath => MatchedField::ObservablePath,
            },
        ),
        NetworkCondition::Domain { .. } => (HistoryMatch::Domain, MatchedField::Host),
        NetworkCondition::Path { .. } => (HistoryMatch::Path, MatchedField::ObservablePath),
        NetworkCondition::Url { .. } => (HistoryMatch::Url, MatchedField::Url),
        NetworkCondition::BlockedCategory { category_key } => (
            HistoryMatch::BlockedCategory {
                category_key: category_key.clone(),
            },
            MatchedField::BlockedCategory,
        ),
    };
    if field != expected {
        return Err(StoreError::Invalid(
            "matcher outcome disagrees with configured condition",
        ));
    }
    let field = match field {
        MatchedField::Host => SnapshotField::Host,
        MatchedField::ObservablePath => SnapshotField::ObservablePath,
        MatchedField::Url => SnapshotField::Url,
        MatchedField::BlockedCategory => SnapshotField::BlockedCategory,
    };
    Ok((
        matched,
        VersionedMatchSnapshot {
            version: 1,
            condition: condition.clone(),
            outcome: SnapshotOutcome::Matched { field },
        },
    ))
}
#[derive(Serialize)]
struct HistoryPayload<'a> {
    version: u8,
    family: AlertFamily,
    source_key: &'a NetworkSourceKey,
    gateway_id: Uuid,
    device_id: Option<Uuid>,
    observation: &'a RetainedObservation,
    decision: ObservedDecision,
    category: &'a CategoryEvidence,
    observed_at: DateTime<Utc>,
    received_at: DateTime<Utc>,
    matched_at: DateTime<Utc>,
    rule_id: Uuid,
    rule_revision: i64,
    rule_name: &'a str,
    matched: HistoryMatch,
    match_snapshot: VersionedMatchSnapshot,
}

pub async fn admit_observation(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &PrelockedHousehold,
    input: &RetainedAdmission,
    now: DateTime<Utc>,
) -> StoreResult<AdmissionOutcome> {
    ctx.validate(&mut **tx).await?;
    let mut sp = tx.begin().await?;
    let result = admit_inner(&mut sp, ctx, input, now, false).await;
    finish(sp, result).await
}
/// Only actual source intake supplies this one-use transaction-bound token.
pub(super) async fn admit_reserved_observation(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &PrelockedHousehold,
    token: &mut super::network_alert_intake::NovelSource,
    input: &RetainedAdmission,
    now: DateTime<Utc>,
) -> StoreResult<AdmissionOutcome> {
    ctx.validate(&mut **tx).await?;
    token.consume(&mut **tx, input).await?;
    let mut sp = tx.begin().await?;
    let result = admit_inner(&mut sp, ctx, input, now, true).await;
    if matches!(&result, Err(StoreError::Capacity(_))) {
        // The already-retained query AND exact replay guard stay in the outer
        // transaction. Roll back all partial rule firings, record the gap once,
        // and never re-alert this source later. Auth/SQL/privacy errors still
        // roll back the source owner's complete transaction.
        sp.rollback().await?;
        db::note_capacity_skip(tx, ctx.household_id, now).await?;
        Ok(AdmissionOutcome::CapacitySkipped)
    } else {
        finish(sp, result).await
    }
}
async fn admit_inner(
    conn: &mut PgConnection,
    ctx: &PrelockedHousehold,
    input: &RetainedAdmission,
    now: DateTime<Utc>,
    reserved: bool,
) -> StoreResult<AdmissionOutcome> {
    if input.source_key.household_id() != ctx.household_id
        || input.gateway_id.is_nil()
        || !valid_digest(&input.payload_sha256)
        || input.observed_at < now - Duration::days(30)
        || input.observed_at > now + Duration::seconds(60)
        || input.received_at > now + Duration::seconds(60)
        || input.received_at < now - Duration::days(30)
        || input.expires_at <= now
        || input.expires_at <= input.observed_at
        || input.expires_at > input.observed_at + Duration::days(30)
    {
        return Err(StoreError::Invalid("invalid retained admission boundary"));
    }
    if matches!(&input.source_key,NetworkSourceKey::Proxy {gateway_id,..} if *gateway_id!=input.gateway_id)
    {
        return Err(StoreError::Invalid("gateway identity mismatch"));
    }
    // Validates source/path/category authority shape without promoting worker
    // strings. Only an owned classifier may construct known category evidence.
    let event = MatchObservation::from_retained(
        input.source_key.clone(),
        input.device_id,
        input.observation.clone(),
        input.decision,
        input.category.clone(),
    )
    .map_err(StoreError::Invalid)?;
    let key = identity(&input.source_key);
    if !reserved {
        if let Some(prior) = db::admission_digest(conn, ctx.household_id, &key).await? {
            return match prior {
                db::AdmissionDigest::LegacyDnsUnknown => Ok(AdmissionOutcome::Replay),
                db::AdmissionDigest::Known(hash) if hash == input.payload_sha256 => {
                    Ok(AdmissionOutcome::Replay)
                }
                db::AdmissionDigest::Known(_) => {
                    Err(StoreError::Conflict("source event digest changed"))
                }
            };
        }
    }
    if !db::gateway_owned(conn, ctx.household_id, input.gateway_id, key.source).await? {
        return Err(StoreError::Invalid("gateway is outside source household"));
    }
    if let Some(id) = input.device_id {
        device(conn, ctx.household_id, id).await?;
    }
    all_coordinates(conn, ctx).await?;
    db::prune_expired_admissions(conn, ctx.household_id, now).await?;
    db::prune_sensitive(conn, ctx.household_id, now).await?;
    db::prune_cooldowns(conn, ctx.household_id, now).await?;
    let rows = db::list_rules(conn, ctx.household_id).await?;
    let mut validated = Vec::with_capacity(rows.len());
    for row in &rows {
        if row.revision <= 0 {
            return Err(StoreError::Invalid("invalid stored revision"));
        }
        validated.push(
            validate_rule(serde_json::from_value(row.body.clone())?)
                .map_err(StoreError::Invalid)?,
        );
    }
    let outcomes =
        evaluate_rules(ctx.household_id, &validated, &event).map_err(StoreError::Invalid)?;
    let mut counts = db::counts(conn, ctx.household_id).await?;
    if !reserved && counts.admissions >= MAX_ADMISSIONS {
        return Err(StoreError::Capacity("admission tombstone cap"));
    }
    if counts.evaluations + rows.len() as i64 > MAX_EVALUATIONS {
        db::prune_evaluation_diagnostics(
            conn,
            ctx.household_id,
            (counts.evaluations + rows.len() as i64 - MAX_EVALUATIONS).max(64),
        )
        .await?;
        counts = db::counts(conn, ctx.household_id).await?;
        if counts.evaluations + rows.len() as i64 > MAX_EVALUATIONS {
            return Err(StoreError::Capacity("evaluation cap"));
        }
    }
    if !reserved {
        db::insert_admission(
            conn,
            ctx.household_id,
            &key,
            &input.payload_sha256,
            input.observed_at,
            input.observed_at + Duration::days(30) + Duration::seconds(60),
        )
        .await?;
    }
    let mut alerts = 0;
    let mut jobs = 0;
    for ((row, rule), outcome) in rows.iter().zip(&validated).zip(outcomes) {
        let mut evaluation = match outcome {
            MatchOutcome::Matched { .. } => "matched",
            MatchOutcome::NotMatched => "not_matched",
            MatchOutcome::NotEvaluable { .. } => "not_evaluable",
        };
        if let MatchOutcome::Matched { field } = outcome {
            let settings = rule.settings();
            let subject = input.device_id.unwrap_or(Uuid::nil());
            let cooldown = db::cooldown(conn, ctx.household_id, row.id, subject).await?;
            if settings.cooldown_secs > 0 && cooldown.is_some_and(|next| now < next) {
                evaluation = "cooldown";
            } else {
                // Revoked recipients do not broaden delivery or prevent local
                // history. Invalid/prelock-missing binding coordinates fail
                // closed; disabled/no-grant recipients are skipped explicitly.
                let bindings =
                    db::bindings(conn, ctx.household_id, &settings.recipient_binding_ids).await?;
                let mut eligible = Vec::new();
                for binding in bindings {
                    match approved_binding(conn, ctx, &binding).await {
                        Ok(()) => eligible.push(binding.id),
                        Err(StoreError::Forbidden) => {}
                        Err(error) => return Err(error),
                    }
                }
                if counts.history >= MAX_HISTORY
                    || counts.outbox + eligible.len() as i64 > MAX_OUTBOX
                {
                    db::prune_completed_history(conn, ctx.household_id, now).await?;
                    counts = db::counts(conn, ctx.household_id).await?;
                    if counts.history >= MAX_HISTORY
                        || counts.outbox + eligible.len() as i64 > MAX_OUTBOX
                    {
                        return Err(StoreError::Capacity("history or outbox cap"));
                    }
                }
                if settings.cooldown_secs > 0
                    && cooldown.is_none()
                    && counts.cooldowns >= MAX_COOLDOWNS
                {
                    return Err(StoreError::Capacity("cooldown bucket cap"));
                }
                let (matched, match_snapshot) = match_snapshot(rule, field)?;
                let payload = serde_json::to_value(HistoryPayload {
                    version: 2,
                    family: AlertFamily::Network,
                    source_key: &input.source_key,
                    gateway_id: input.gateway_id,
                    device_id: input.device_id,
                    observation: &input.observation,
                    decision: input.decision,
                    category: &input.category,
                    observed_at: input.observed_at,
                    received_at: input.received_at,
                    matched_at: now,
                    rule_id: row.id,
                    rule_revision: row.revision,
                    rule_name: &settings.name,
                    matched,
                    match_snapshot,
                })?;
                let history = Uuid::new_v4();
                db::insert_history(
                    conn,
                    ctx.household_id,
                    &db::HistoryInsert {
                        id: history,
                        rule_id: row.id,
                        revision: row.revision,
                        key: &key,
                        gateway_id: input.gateway_id,
                        device_id: input.device_id,
                        observed: input.observed_at,
                        received: input.received_at,
                        matched: now,
                        expires: input.expires_at,
                        payload: &payload,
                    },
                )
                .await?;
                for binding in eligible {
                    db::enqueue(
                        conn,
                        ctx.household_id,
                        Uuid::new_v4(),
                        history,
                        binding,
                        now,
                        input.expires_at,
                    )
                    .await?;
                    jobs += 1;
                    counts.outbox += 1;
                }
                if settings.cooldown_secs > 0 {
                    db::set_cooldown(
                        conn,
                        ctx.household_id,
                        row.id,
                        subject,
                        now + Duration::seconds(settings.cooldown_secs as i64),
                    )
                    .await?;
                    if cooldown.is_none() {
                        counts.cooldowns += 1;
                    }
                }
                alerts += 1;
                counts.history += 1;
            }
        }
        db::insert_evaluation(
            conn,
            ctx.household_id,
            &key,
            row.id,
            row.revision,
            evaluation,
        )
        .await?;
    }
    Ok(AdmissionOutcome::Novel {
        evaluations: rows.len(),
        alerts,
        jobs,
    })
}

/// Grant-filtered history. Sender grant checks do not authorize global history.
pub async fn read_history(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &PrelockedHousehold,
    user: Uuid,
    before_at: DateTime<Utc>,
    before_id: Uuid,
    now: DateTime<Utc>,
    limit: i64,
) -> StoreResult<Vec<db::HistoryRow>> {
    ctx.validate(&mut **tx).await?;
    ctx.user(user)?;
    if !(1..=MAX_HISTORY_PAGE).contains(&limit) {
        return Err(StoreError::Invalid("history page bound"));
    }
    if !db::can_read(tx, ctx.household_id, user).await? {
        return Err(StoreError::Forbidden);
    }
    Ok(db::history_page(tx, ctx.household_id, before_at, before_id, now, limit).await?)
}

/// Owned adapter seam only: immutable history payload plus a stable delivery ID.
/// It contains no provider URL/token, inferred agent/person or screenshot.
#[derive(Debug)]
pub struct DeliveryEnvelope {
    pub version: u8,
    pub delivery_id: Uuid,
    pub history_id: Uuid,
    pub household_id: Uuid,
    pub binding_id: Uuid,
    pub recipient_user_id: Uuid,
    pub provider_id: String,
    pub payload: Value,
    pub expires_at: DateTime<Utc>,
}
#[derive(Debug)]
pub struct DeliveryLease {
    pub envelope: DeliveryEnvelope,
    pub lease_id: Uuid,
    pub lease_until: DateTime<Utc>,
    pub attempt: i32,
}
#[derive(Clone, Copy, Debug)]
pub enum DeliveryResult {
    Accepted,
    Retryable,
    Terminal,
}

/// Legacy generic provider prototype, not the registered browser dispatcher.
/// Owned browser delivery uses immutable targets and fresh authorization in
/// network_alert_push; never send household data through the agent broadcast.
/// Generic retries are at-least-once on uncertain provider acknowledgement.
#[async_trait::async_trait]
pub trait ScopedDeliveryAdapter: Send + Sync {
    async fn deliver(&self, envelope: &DeliveryEnvelope) -> Result<DeliveryResult, &'static str>;
}
pub fn external_dispatch_disabled() -> StoreResult<()> {
    Err(StoreError::DeliveryDisabled)
}

/// Lease creation alone sends nothing. Caller commits the lease before the
/// future dispatcher can perform I/O; production dispatch remains disabled.
pub async fn claim_delivery(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &PrelockedHousehold,
    now: DateTime<Utc>,
) -> StoreResult<Option<DeliveryLease>> {
    ctx.validate(&mut **tx).await?;
    let mut sp = tx.begin().await?;
    let result = async {
        all_coordinates(&mut sp, ctx).await?;
        db::cancel_ineligible_jobs(&mut sp, ctx.household_id, now).await?;
        let Some(job) = db::next_job(&mut sp, ctx.household_id, now).await? else {
            return Ok(None);
        };
        let binding = db::bindings(&mut sp, ctx.household_id, &[job.binding_id])
            .await?
            .pop()
            .ok_or(StoreError::Forbidden)?;
        approved_binding(&mut sp, ctx, &binding).await?;
        let lease_id = Uuid::new_v4();
        let lease_until = (now + Duration::seconds(LEASE_SECS)).min(job.expires_at);
        db::lease_job(&mut sp, ctx.household_id, job.id, lease_id, lease_until).await?;
        Ok(Some(DeliveryLease {
            envelope: DeliveryEnvelope {
                version: 1,
                delivery_id: job.id,
                history_id: job.history_id,
                household_id: ctx.household_id,
                binding_id: binding.id,
                recipient_user_id: binding.recipient_user_id,
                provider_id: binding.provider_id,
                payload: job.payload,
                expires_at: job.expires_at,
            },
            lease_id,
            lease_until,
            attempt: job.attempts + 1,
        }))
    }
    .await;
    finish(sp, result).await
}
pub async fn complete_delivery(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &PrelockedHousehold,
    lease: &DeliveryLease,
    result: DeliveryResult,
    now: DateTime<Utc>,
) -> StoreResult<()> {
    ctx.validate(&mut **tx).await?;
    let mut sp = tx.begin().await?;
    let outcome = async {
        if lease.envelope.household_id != ctx.household_id
            || !(1..=MAX_ATTEMPTS).contains(&lease.attempt)
        {
            return Err(StoreError::Invalid("invalid delivery lease"));
        }
        all_coordinates(&mut sp, ctx).await?;
        db::cancel_ineligible_jobs(&mut sp, ctx.household_id, now).await?;
        let (state, error) = match result {
            DeliveryResult::Accepted => ("delivered", None),
            DeliveryResult::Terminal => ("terminal", Some("terminal")),
            DeliveryResult::Retryable if lease.attempt >= MAX_ATTEMPTS => {
                ("terminal", Some("attempt_limit"))
            }
            DeliveryResult::Retryable => ("retry", Some("retryable")),
        };
        let retry_at = now + Duration::seconds((5_i64 * (1_i64 << lease.attempt.min(6))).min(300));
        let applied = db::finish_job(
            &mut sp,
            ctx.household_id,
            lease.envelope.delivery_id,
            lease.lease_id,
            now,
            lease.attempt,
            state,
            retry_at,
            error,
        )
        .await?;
        Ok(applied)
    }
    .await;
    // Preserve cancellation/expiry reconciliation even when this particular
    // acknowledgement lost its lease. A stale ack still returns a conflict.
    if finish(sp, outcome).await? {
        Ok(())
    } else {
        Err(StoreError::Conflict(
            "delivery lease expired, cancelled or replaced",
        ))
    }
}

/// Does not send. Must be invoked again by any future owned dispatcher before
/// resolving a scoped destination. The lease/binding data is read from DB, not
/// trusted from the envelope. Production dispatch remains explicitly disabled.
pub async fn recheck_delivery_authorization(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &PrelockedHousehold,
    lease: &DeliveryLease,
    now: DateTime<Utc>,
) -> StoreResult<()> {
    ctx.validate(&mut **tx).await?;
    if lease.envelope.household_id != ctx.household_id {
        return Err(StoreError::Forbidden);
    }
    all_coordinates(tx, ctx).await?;
    let binding_id = db::owns_live_lease(
        tx,
        ctx.household_id,
        lease.envelope.delivery_id,
        lease.lease_id,
        lease.attempt,
        now,
    )
    .await?
    .ok_or(StoreError::Conflict("delivery lease is not live"))?;
    let binding = db::bindings(tx, ctx.household_id, &[binding_id])
        .await?
        .pop()
        .ok_or(StoreError::Forbidden)?;
    approved_binding(tx, ctx, &binding).await
}

pub async fn read_rules(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &PrelockedHousehold,
    actor: Uuid,
) -> StoreResult<Vec<db::RuleRow>> {
    ctx.validate(&mut **tx).await?;
    admin(tx, ctx, actor).await?;
    let rows = db::list_rules(tx, ctx.household_id).await?;
    if rows.len() > MAX_RULES_PER_HOUSEHOLD {
        return Err(StoreError::Capacity("rule cap"));
    }
    Ok(rows)
}
pub async fn read_rule(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &PrelockedHousehold,
    actor: Uuid,
    rule: Uuid,
) -> StoreResult<Option<db::RuleRow>> {
    ctx.validate(&mut **tx).await?;
    admin(tx, ctx, actor).await?;
    Ok(db::get_rule(tx, ctx.household_id, rule).await?)
}

/// One-way binding disable. Keep immutable history/terminal outcomes; never
/// DELETE the binding or silently revive it from a duplicate create request.
pub async fn disable_binding(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &PrelockedHousehold,
    actor: Uuid,
    id: Uuid,
) -> StoreResult<()> {
    ctx.validate(&mut **tx).await?;
    admin(tx, ctx, actor).await?;
    all_coordinates(tx, ctx).await?;
    let mut sp = tx.begin().await?;
    let result=async {
        let found=sqlx::query("UPDATE network_alert_bindings SET enabled=false WHERE household_id=$1 AND id=$2").bind(ctx.household_id).bind(id).execute(&mut *sp).await?.rows_affected();
        if found!=1 {return Err(StoreError::Conflict("binding changed or absent"));}
        sqlx::query("UPDATE network_alert_outbox SET state='cancelled',lease_id=NULL,lease_until=NULL,last_error_code='revoked' WHERE household_id=$1 AND binding_id=$2 AND state IN ('pending','retry','sending')").bind(ctx.household_id).bind(id).execute(&mut *sp).await?;
        sqlx::query("UPDATE network_alert_push_targets t SET display_revoked=true FROM network_alert_outbox o WHERE t.household_id=$1 AND o.household_id=t.household_id AND o.id=t.job_id AND o.binding_id=$2 AND NOT t.display_revoked").bind(ctx.household_id).bind(id).execute(&mut *sp).await?;
        Ok(())
    }.await;
    finish(sp, result).await
}
