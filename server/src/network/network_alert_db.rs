//! Static SQL for the migrated network-alert foundation and intake schema. Every operation is scoped by
//! household and runs on the caller's transaction/connection. No lock ordering
//! is established here. Required caller prefix: optional global advisory lock,
//! sorted households, users, sorted dashboard origins, downstream rows.

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct SourceIdentity {
    pub source: &'static str,
    /// Nil for DNS, real gateway UUID for proxy (mirrors existing unique keys).
    pub source_gateway: Uuid,
    pub event_id: Uuid,
}

#[derive(Debug, FromRow)]
pub struct RuleRow {
    pub id: Uuid,
    pub revision: i64,
    pub body: Value,
}

#[derive(Debug, FromRow)]
pub struct BindingRow {
    pub id: Uuid,
    pub recipient_user_id: Uuid,
    pub kind: String,
    pub provider_id: String,
    pub approved_by: Option<Uuid>,
    pub enabled: bool,
}

/// Discover coordinates before lock acquisition, then follow optional global
/// advisory -> sorted households -> users -> sorted origins -> downstream.
/// Returns both direct user coordinates, including disabled
/// bindings; deletion/revocation must discover and cancel those jobs too.
pub async fn household_user_coordinates(
    conn: &mut PgConnection,
    hid: Uuid,
) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar("SELECT recipient_user_id FROM network_alert_bindings WHERE household_id=$1 UNION SELECT approved_by FROM network_alert_bindings WHERE household_id=$1 AND approved_by IS NOT NULL ORDER BY 1 LIMIT 1025")
        .bind(hid).fetch_all(conn).await
}

pub async fn live_user_role(conn: &mut PgConnection, user: Uuid) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT role FROM dashboard_users WHERE id=$1")
        .bind(user)
        .fetch_optional(conn)
        .await
}

pub async fn can_read(conn: &mut PgConnection, hid: Uuid, user: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_grants g JOIN dashboard_users u ON u.id=g.user_id WHERE g.household_id=$1 AND g.user_id=$2 AND g.grant_name IN ('network_admin','network_events'))")
        .bind(hid).bind(user).fetch_one(conn).await
}

pub async fn bindings(
    conn: &mut PgConnection,
    hid: Uuid,
    ids: &[Uuid],
) -> sqlx::Result<Vec<BindingRow>> {
    sqlx::query_as("SELECT id,recipient_user_id,kind,provider_id,approved_by,enabled FROM network_alert_bindings WHERE household_id=$1 AND id=ANY($2) ORDER BY id")
        .bind(hid).bind(ids).fetch_all(conn).await
}

pub async fn insert_binding(
    conn: &mut PgConnection,
    hid: Uuid,
    row: &BindingRow,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO network_alert_bindings(household_id,id,recipient_user_id,kind,provider_id,approved_by,enabled) VALUES($1,$2,$3,$4,$5,$6,true)")
        .bind(hid).bind(row.id).bind(row.recipient_user_id).bind(&row.kind).bind(&row.provider_id).bind(row.approved_by).execute(conn).await?;
    Ok(())
}

#[derive(Debug, FromRow)]
pub struct Counts {
    pub rules: i64,
    pub bindings: i64,
    pub admissions: i64,
    pub evaluations: i64,
    pub cooldowns: i64,
    pub history: i64,
    pub outbox: i64,
}
pub async fn counts(conn: &mut PgConnection, hid: Uuid) -> sqlx::Result<Counts> {
    sqlx::query_as("SELECT rules,bindings,admissions,evaluations,cooldowns,history,outbox FROM network_alert_usage WHERE household_id=$1")
        .bind(hid).fetch_one(conn).await
}

/// Only optional diagnostics are evicted. The exact source/digest admission
/// survives, so a replay cannot evaluate again after its diagnostic rolls out.
pub(super) async fn prune_evaluation_diagnostics(
    conn: &mut PgConnection,
    hid: Uuid,
    limit: i64,
) -> sqlx::Result<u64> {
    Ok(sqlx::query("DELETE FROM network_alert_evaluations WHERE (household_id,source,source_gateway,event_id,rule_id) IN (SELECT e.household_id,e.source,e.source_gateway,e.event_id,e.rule_id FROM network_alert_evaluations e WHERE e.household_id=$1 AND NOT EXISTS(SELECT 1 FROM network_alert_history h WHERE h.household_id=e.household_id AND h.source=e.source AND h.source_gateway=e.source_gateway AND h.event_id=e.event_id AND h.rule_id=e.rule_id) ORDER BY e.source,e.source_gateway,e.event_id,e.rule_id LIMIT $2)")
        .bind(hid).bind(limit.clamp(0,2048)).execute(conn).await?.rows_affected())
}

/// Rolling retained alert history. Pending delivery and a recently accepted
/// browser hint are pinned; source privacy expiry still overrides these pins.
/// Counts are maintained by the same-transaction cascade triggers.
pub(super) async fn prune_completed_history(
    conn: &mut PgConnection,
    hid: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<u64> {
    Ok(sqlx::query("DELETE FROM network_alert_history WHERE (household_id,id) IN (SELECT h.household_id,h.id FROM network_alert_history h WHERE h.household_id=$1 AND h.matched_at<=$2::timestamptz-interval '5 minutes' AND NOT EXISTS(SELECT 1 FROM network_alert_outbox o WHERE o.household_id=h.household_id AND o.history_id=h.id AND o.state IN ('pending','retry','sending')) AND NOT EXISTS(SELECT 1 FROM network_alert_outbox o JOIN network_alert_push_targets t ON t.household_id=o.household_id AND t.job_id=o.id WHERE o.household_id=h.household_id AND o.history_id=h.id AND t.accepted_at>$2::timestamptz-interval '5 minutes') ORDER BY h.matched_at,h.id LIMIT 64)")
        .bind(hid).bind(now).execute(conn).await?.rows_affected())
}

#[derive(serde::Serialize, sqlx::FromRow)]
pub struct StorageStatus {
    pub skipped_observations: i32,
    pub skipped_saturated: bool,
    pub last_skipped_at: Option<DateTime<Utc>>,
}
pub(super) async fn storage_status(
    conn: &mut PgConnection,
    hid: Uuid,
) -> sqlx::Result<StorageStatus> {
    sqlx::query_as("SELECT skipped_observations,skipped_saturated,last_skipped_at FROM network_alert_usage WHERE household_id=$1")
        .bind(hid).fetch_one(conn).await
}
pub(super) async fn note_capacity_skip(
    conn: &mut PgConnection,
    hid: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    let changed=sqlx::query("UPDATE network_alert_usage SET skipped_observations=LEAST(skipped_observations::bigint+1,2147483647)::integer,skipped_saturated=skipped_saturated OR skipped_observations=2147483647,last_skipped_at=GREATEST(COALESCE(last_skipped_at,$2),$2) WHERE household_id=$1")
        .bind(hid).bind(now).execute(conn).await?.rows_affected();
    if changed != 1 {
        return Err(sqlx::Error::Protocol(
            "alert usage coordinate missing".into(),
        ));
    }
    Ok(())
}

pub async fn list_rules(conn: &mut PgConnection, hid: Uuid) -> sqlx::Result<Vec<RuleRow>> {
    // Fetch one past the cap so corruption/mis-wiring fails closed.
    sqlx::query_as("SELECT id,revision,body FROM network_alert_rules WHERE household_id=$1 ORDER BY id LIMIT 65")
        .bind(hid).fetch_all(conn).await
}
pub async fn get_rule(
    conn: &mut PgConnection,
    hid: Uuid,
    id: Uuid,
) -> sqlx::Result<Option<RuleRow>> {
    sqlx::query_as(
        "SELECT id,revision,body FROM network_alert_rules WHERE household_id=$1 AND id=$2",
    )
    .bind(hid)
    .bind(id)
    .fetch_optional(conn)
    .await
}
pub async fn insert_rule(
    conn: &mut PgConnection,
    hid: Uuid,
    id: Uuid,
    body: &Value,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO network_alert_rules(household_id,id,revision,body,created_at,updated_at) VALUES($1,$2,1,$3,$4,$4)")
        .bind(hid).bind(id).bind(body).bind(now).execute(conn).await?;
    Ok(())
}
pub async fn cas_rule(
    conn: &mut PgConnection,
    hid: Uuid,
    id: Uuid,
    expected: i64,
    body: &Value,
    now: DateTime<Utc>,
) -> sqlx::Result<bool> {
    Ok(sqlx::query("UPDATE network_alert_rules SET body=$4,revision=revision+1,updated_at=$5 WHERE household_id=$1 AND id=$2 AND revision=$3 AND revision<9223372036854775807")
        .bind(hid).bind(id).bind(expected).bind(body).bind(now).execute(conn).await?.rows_affected()==1)
}
pub async fn delete_rule(
    conn: &mut PgConnection,
    hid: Uuid,
    id: Uuid,
    expected: i64,
) -> sqlx::Result<bool> {
    Ok(sqlx::query(
        "DELETE FROM network_alert_rules WHERE household_id=$1 AND id=$2 AND revision=$3",
    )
    .bind(hid)
    .bind(id)
    .bind(expected)
    .execute(conn)
    .await?
    .rows_affected()
        == 1)
}
pub async fn cancel_rule_jobs(conn: &mut PgConnection, hid: Uuid, rule: Uuid) -> sqlx::Result<u64> {
    Ok(sqlx::query("UPDATE network_alert_outbox o SET state='cancelled',lease_id=NULL,lease_until=NULL,last_error_code='rule_deleted' FROM network_alert_history h WHERE o.household_id=$1 AND h.household_id=o.household_id AND h.id=o.history_id AND h.rule_id=$2 AND o.state IN ('pending','retry','sending')")
        .bind(hid).bind(rule).execute(conn).await?.rows_affected())
}

/// A successful settings change withdraws queued delivery to removed recipients.
/// History and already completed sends remain immutable. The caller holds the
/// household/user prefix, and this runs in the same savepoint as the rule CAS.
pub async fn cancel_withdrawn_rule_jobs(
    conn: &mut PgConnection,
    hid: Uuid,
    rule: Uuid,
    enabled: bool,
    recipients: &[Uuid],
) -> sqlx::Result<u64> {
    let cancelled=sqlx::query("UPDATE network_alert_outbox o SET state='cancelled',lease_id=NULL,lease_until=NULL,last_error_code='revoked' FROM network_alert_history h WHERE o.household_id=$1 AND h.household_id=o.household_id AND h.id=o.history_id AND h.rule_id=$2 AND o.state IN ('pending','retry','sending') AND (NOT $3 OR NOT (o.binding_id=ANY($4::uuid[])))")
        .bind(hid).bind(rule).bind(enabled).bind(recipients).execute(&mut *conn).await?.rows_affected();
    sqlx::query("UPDATE network_alert_push_targets t SET display_revoked=true FROM network_alert_outbox o JOIN network_alert_history h ON h.household_id=o.household_id AND h.id=o.history_id WHERE t.household_id=$1 AND t.job_id=o.id AND o.household_id=t.household_id AND h.rule_id=$2 AND (NOT $3 OR NOT(o.binding_id=ANY($4::uuid[]))) AND NOT t.display_revoked")
        .bind(hid).bind(rule).bind(enabled).bind(recipients).execute(conn).await?;
    Ok(cancelled)
}

#[derive(Debug)]
pub enum AdmissionDigest {
    Known(String),
    LegacyDnsUnknown,
}
pub async fn admission_digest(
    conn: &mut PgConnection,
    hid: Uuid,
    key: &SourceIdentity,
) -> sqlx::Result<Option<AdmissionDigest>> {
    let row:Option<(Option<String>,String)>=sqlx::query_as("SELECT payload_sha256,digest_kind FROM network_alert_admissions WHERE household_id=$1 AND source=$2 AND source_gateway=$3 AND event_id=$4")
        .bind(hid).bind(key.source).bind(key.source_gateway).bind(key.event_id).fetch_optional(conn).await?;
    match row {
        None => Ok(None),
        Some((None, kind)) if kind == "legacy_dns_unknown" => {
            Ok(Some(AdmissionDigest::LegacyDnsUnknown))
        }
        Some((Some(hash), _)) => Ok(Some(AdmissionDigest::Known(hash))),
        _ => Err(sqlx::Error::Protocol(
            "invalid admission digest state".into(),
        )),
    }
}

pub async fn gateway_owned(
    conn: &mut PgConnection,
    hid: Uuid,
    gateway: Uuid,
    kind: &str,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM network_gateways WHERE household_id=$1 AND id=$2 AND kind=$3)",
    )
    .bind(hid)
    .bind(gateway)
    .bind(kind)
    .fetch_one(conn)
    .await
}
pub async fn prune_cooldowns(
    conn: &mut PgConnection,
    hid: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<u64> {
    Ok(sqlx::query("DELETE FROM network_alert_cooldowns WHERE (household_id,rule_id,subject_id) IN (SELECT household_id,rule_id,subject_id FROM network_alert_cooldowns WHERE household_id=$1 AND next_allowed_at<=$2 ORDER BY next_allowed_at,rule_id,subject_id LIMIT 1024)")
        .bind(hid).bind(now).execute(conn).await?.rows_affected())
}
pub async fn insert_admission(
    conn: &mut PgConnection,
    hid: Uuid,
    key: &SourceIdentity,
    digest: &str,
    observed: DateTime<Utc>,
    until: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO network_alert_admissions(household_id,source,source_gateway,event_id,payload_sha256,observed_at,dedupe_until) VALUES($1,$2,$3,$4,$5,$6,$7)")
        .bind(hid).bind(key.source).bind(key.source_gateway).bind(key.event_id).bind(digest).bind(observed).bind(until).execute(conn).await?;
    Ok(())
}
pub async fn prune_expired_admissions(
    conn: &mut PgConnection,
    hid: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<u64> {
    // Never count-evict still-eligible IDs. Bounded sweep, then backpressure.
    Ok(sqlx::query("DELETE FROM network_alert_admissions WHERE (household_id,source,source_gateway,event_id) IN (SELECT household_id,source,source_gateway,event_id FROM network_alert_admissions WHERE household_id=$1 AND dedupe_until<=$2 ORDER BY dedupe_until,source,source_gateway,event_id LIMIT 1024)")
        .bind(hid).bind(now).execute(conn).await?.rows_affected())
}
pub async fn insert_evaluation(
    conn: &mut PgConnection,
    hid: Uuid,
    key: &SourceIdentity,
    rule: Uuid,
    revision: i64,
    outcome: &str,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO network_alert_evaluations(household_id,source,source_gateway,event_id,rule_id,rule_revision,outcome) VALUES($1,$2,$3,$4,$5,$6,$7)")
        .bind(hid).bind(key.source).bind(key.source_gateway).bind(key.event_id).bind(rule).bind(revision).bind(outcome).execute(conn).await?;
    Ok(())
}
pub async fn cooldown(
    conn: &mut PgConnection,
    hid: Uuid,
    rule: Uuid,
    subject: Uuid,
) -> sqlx::Result<Option<DateTime<Utc>>> {
    sqlx::query_scalar("SELECT next_allowed_at FROM network_alert_cooldowns WHERE household_id=$1 AND rule_id=$2 AND subject_id=$3")
        .bind(hid).bind(rule).bind(subject).fetch_optional(conn).await
}
pub async fn set_cooldown(
    conn: &mut PgConnection,
    hid: Uuid,
    rule: Uuid,
    subject: Uuid,
    next: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO network_alert_cooldowns(household_id,rule_id,subject_id,next_allowed_at) VALUES($1,$2,$3,$4) ON CONFLICT(household_id,rule_id,subject_id) DO UPDATE SET next_allowed_at=EXCLUDED.next_allowed_at")
        .bind(hid).bind(rule).bind(subject).bind(next).execute(conn).await?;
    Ok(())
}

#[derive(Debug)]
pub struct HistoryInsert<'a> {
    pub id: Uuid,
    pub rule_id: Uuid,
    pub revision: i64,
    pub key: &'a SourceIdentity,
    pub gateway_id: Uuid,
    pub device_id: Option<Uuid>,
    pub observed: DateTime<Utc>,
    pub received: DateTime<Utc>,
    pub matched: DateTime<Utc>,
    pub expires: DateTime<Utc>,
    pub payload: &'a Value,
}
pub async fn insert_history(
    conn: &mut PgConnection,
    hid: Uuid,
    h: &HistoryInsert<'_>,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO network_alert_history(household_id,id,rule_id,rule_revision,source,source_gateway,event_id,gateway_id,device_id,observed_at,received_at,matched_at,expires_at,payload) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)")
        .bind(hid).bind(h.id).bind(h.rule_id).bind(h.revision).bind(h.key.source).bind(h.key.source_gateway).bind(h.key.event_id).bind(h.gateway_id).bind(h.device_id).bind(h.observed).bind(h.received).bind(h.matched).bind(h.expires).bind(h.payload).execute(conn).await?;
    Ok(())
}
pub async fn enqueue(
    conn: &mut PgConnection,
    hid: Uuid,
    id: Uuid,
    history: Uuid,
    binding: Uuid,
    now: DateTime<Utc>,
    expires: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO network_alert_outbox(household_id,id,history_id,binding_id,state,available_at,expires_at) VALUES($1,$2,$3,$4,'pending',$5,$6)")
        .bind(hid).bind(id).bind(history).bind(binding).bind(now).bind(expires).execute(conn).await?;
    Ok(())
}

#[derive(Debug, FromRow)]
pub struct HistoryRow {
    pub id: Uuid,
    pub payload: Value,
    pub expires_at: DateTime<Utc>,
}
pub async fn history_page(
    conn: &mut PgConnection,
    hid: Uuid,
    before_at: DateTime<Utc>,
    before: Uuid,
    now: DateTime<Utc>,
    limit: i64,
) -> sqlx::Result<Vec<HistoryRow>> {
    sqlx::query_as("SELECT id,payload,expires_at FROM network_alert_history WHERE household_id=$1 AND (matched_at,id)<($2,$3) AND expires_at>$4 ORDER BY matched_at DESC,id DESC LIMIT $5")
        .bind(hid).bind(before_at).bind(before).bind(now).bind(limit).fetch_all(conn).await
}

/// Source retention owners must call this BEFORE their count eviction/erasure.
/// It removes sensitive history and cascades queued jobs, keeping only minimal
/// still-eligible admission/evaluation IDs so replay cannot re-alert.
pub async fn erase_source_payload(
    conn: &mut PgConnection,
    hid: Uuid,
    key: &SourceIdentity,
) -> sqlx::Result<u64> {
    Ok(sqlx::query("DELETE FROM network_alert_history WHERE household_id=$1 AND source=$2 AND source_gateway=$3 AND event_id=$4")
        .bind(hid).bind(key.source).bind(key.source_gateway).bind(key.event_id).execute(conn).await?.rows_affected())
}
pub async fn shorten_source(
    conn: &mut PgConnection,
    hid: Uuid,
    key: &SourceIdentity,
    deadline: DateTime<Utc>,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    if deadline <= now {
        erase_source_payload(conn, hid, key).await?;
        return Ok(());
    }
    sqlx::query("DELETE FROM network_alert_history WHERE household_id=$1 AND source=$2 AND source_gateway=$3 AND event_id=$4 AND observed_at>=$5")
        .bind(hid).bind(key.source).bind(key.source_gateway).bind(key.event_id).bind(deadline).execute(&mut *conn).await?;
    sqlx::query("UPDATE network_alert_history SET expires_at=LEAST(expires_at,$5) WHERE household_id=$1 AND source=$2 AND source_gateway=$3 AND event_id=$4")
        .bind(hid).bind(key.source).bind(key.source_gateway).bind(key.event_id).bind(deadline).execute(&mut *conn).await?;
    sqlx::query("UPDATE network_alert_outbox o SET expires_at=LEAST(o.expires_at,h.expires_at) FROM network_alert_history h WHERE o.household_id=$1 AND h.household_id=o.household_id AND o.history_id=h.id")
        .bind(hid).execute(&mut *conn).await?;
    prune_sensitive(conn, hid, now).await?;
    Ok(())
}
pub async fn prune_sensitive(
    conn: &mut PgConnection,
    hid: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<u64> {
    Ok(sqlx::query("DELETE FROM network_alert_history WHERE (household_id,id) IN (SELECT household_id,id FROM network_alert_history WHERE household_id=$1 AND expires_at<=$2 ORDER BY expires_at,id LIMIT 1024)")
        .bind(hid).bind(now).execute(conn).await?.rows_affected())
}

#[derive(Debug, FromRow)]
pub struct JobRow {
    pub id: Uuid,
    pub history_id: Uuid,
    pub binding_id: Uuid,
    pub attempts: i32,
    pub expires_at: DateTime<Utc>,
    pub payload: Value,
}
/// Called after sorted household/user/origin prefix; no late user locks.
pub async fn cancel_ineligible_jobs(
    conn: &mut PgConnection,
    hid: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE network_alert_outbox o SET state='cancelled',lease_id=NULL,lease_until=NULL,last_error_code='revoked' WHERE o.household_id=$1 AND o.state IN ('pending','retry','sending') AND NOT EXISTS(SELECT 1 FROM network_alert_bindings b JOIN dashboard_users u ON u.id=b.recipient_user_id WHERE b.household_id=o.household_id AND b.id=o.binding_id AND b.enabled AND EXISTS(SELECT 1 FROM network_grants g WHERE g.household_id=b.household_id AND g.user_id=b.recipient_user_id AND g.grant_name IN ('network_admin','network_events')) AND (b.kind='user_push' OR EXISTS(SELECT 1 FROM dashboard_users a WHERE a.id=b.approved_by AND a.role='admin')))")
        .bind(hid).execute(&mut *conn).await?;
    sqlx::query("UPDATE network_alert_outbox SET state=CASE WHEN expires_at<=$2 THEN 'expired' ELSE 'terminal' END,lease_id=NULL,lease_until=NULL,last_error_code=CASE WHEN expires_at<=$2 THEN NULL ELSE 'attempt_limit' END WHERE household_id=$1 AND state IN ('pending','retry','sending') AND (expires_at<=$2 OR (attempts>=8 AND (state<>'sending' OR lease_until<=$2)))")
        .bind(hid).bind(now).execute(conn).await?;
    Ok(())
}
pub async fn next_job(
    conn: &mut PgConnection,
    hid: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<Option<JobRow>> {
    sqlx::query_as("SELECT o.id,o.history_id,o.binding_id,o.attempts,LEAST(o.expires_at,h.expires_at) AS expires_at,h.payload FROM network_alert_outbox o JOIN network_alert_history h ON h.household_id=o.household_id AND h.id=o.history_id WHERE o.household_id=$1 AND o.expires_at>$2 AND h.expires_at>$2 AND o.attempts<8 AND ((o.state IN ('pending','retry') AND o.available_at<=$2) OR (o.state='sending' AND o.lease_until<=$2)) ORDER BY o.available_at,o.id LIMIT 1 FOR UPDATE OF o SKIP LOCKED")
        .bind(hid).bind(now).fetch_optional(conn).await
}
pub async fn lease_job(
    conn: &mut PgConnection,
    hid: Uuid,
    id: Uuid,
    lease: Uuid,
    until: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE network_alert_outbox SET state='sending',attempts=attempts+1,lease_id=$3,lease_until=$4,last_error_code=NULL WHERE household_id=$1 AND id=$2")
        .bind(hid).bind(id).bind(lease).bind(until).execute(conn).await?;
    Ok(())
}
/// An acknowledgement must own an unexpired lease; a stale runner cannot
/// overwrite a recovered lease. `state`/error are selected by the typed service.
pub async fn finish_job(
    conn: &mut PgConnection,
    hid: Uuid,
    id: Uuid,
    lease: Uuid,
    now: DateTime<Utc>,
    attempts: i32,
    state: &str,
    retry_at: DateTime<Utc>,
    error: Option<&str>,
) -> sqlx::Result<bool> {
    Ok(sqlx::query("UPDATE network_alert_outbox SET state=$6,available_at=$7,lease_id=NULL,lease_until=NULL,last_error_code=$8 WHERE household_id=$1 AND id=$2 AND lease_id=$3 AND state='sending' AND lease_until>$4 AND expires_at>$4 AND EXISTS(SELECT 1 FROM network_alert_history h WHERE h.household_id=$1 AND h.id=network_alert_outbox.history_id AND h.expires_at>$4) AND attempts=$5")
        .bind(hid).bind(id).bind(lease).bind(now).bind(attempts)
        .bind(state).bind(retry_at).bind(error).execute(conn).await?.rows_affected()==1)
}

/// Pure DB recheck for the future dispatcher immediately before scoped I/O.
/// Holding these locks across provider I/O is forbidden; lifecycle cancellation
/// coordination remains necessary to narrow the post-check revocation race.
pub async fn owns_live_lease(
    conn: &mut PgConnection,
    hid: Uuid,
    job: Uuid,
    lease: Uuid,
    attempt: i32,
    now: DateTime<Utc>,
) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar("SELECT o.binding_id FROM network_alert_outbox o JOIN network_alert_history h ON h.household_id=o.household_id AND h.id=o.history_id WHERE o.household_id=$1 AND o.id=$2 AND o.lease_id=$3 AND o.attempts=$4 AND o.state='sending' AND o.lease_until>$5 AND o.expires_at>$5 AND h.expires_at>$5")
        .bind(hid).bind(job).bind(lease).bind(attempt).bind(now).fetch_optional(conn).await
}

/// Account-lifecycle discovery query before the conforming lock prefix. Both
/// recipient and approving-admin coordinates must join discovery/revalidation:
/// optional global advisory -> sorted households -> users -> sorted origins
/// -> downstream. Discovery reads themselves do not establish any locks.
pub async fn households_for_user(conn: &mut PgConnection, user: Uuid) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar("SELECT DISTINCT household_id FROM network_alert_bindings WHERE recipient_user_id=$1 OR approved_by=$1 ORDER BY household_id")
        .bind(user).fetch_all(conn).await
}
pub async fn cancel_user_jobs(conn: &mut PgConnection, hid: Uuid, user: Uuid) -> sqlx::Result<u64> {
    let cancelled=sqlx::query("UPDATE network_alert_outbox o SET state='cancelled',lease_id=NULL,lease_until=NULL,last_error_code='revoked' FROM network_alert_bindings b WHERE o.household_id=$1 AND b.household_id=o.household_id AND b.id=o.binding_id AND (b.recipient_user_id=$2 OR b.approved_by=$2) AND o.state IN ('pending','retry','sending')")
        .bind(hid).bind(user).execute(&mut *conn).await?.rows_affected();
    sqlx::query("UPDATE network_alert_push_targets t SET display_revoked=true FROM network_alert_outbox o JOIN network_alert_bindings b ON b.household_id=o.household_id AND b.id=o.binding_id WHERE t.household_id=$1 AND o.household_id=t.household_id AND o.id=t.job_id AND (b.recipient_user_id=$2 OR b.approved_by=$2) AND NOT t.display_revoked")
        .bind(hid).bind(user).execute(conn).await?;
    Ok(cancelled)
}
/// Gateway deletion/revocation privacy hook; does not erase replay identities.
pub async fn erase_gateway_payload(
    conn: &mut PgConnection,
    hid: Uuid,
    gateway: Uuid,
) -> sqlx::Result<u64> {
    Ok(
        sqlx::query("DELETE FROM network_alert_history WHERE household_id=$1 AND gateway_id=$2")
            .bind(hid)
            .bind(gateway)
            .execute(conn)
            .await?
            .rows_affected(),
    )
}

/// Soft gateway revocation cancels unsent jobs only; source/history are retained
/// under existing privacy policy and no first-terminal metadata is replaced.
pub(super) async fn cancel_gateway_jobs(
    conn: &mut PgConnection,
    hid: Uuid,
    gid: Uuid,
) -> sqlx::Result<u64> {
    let cancelled=sqlx::query("UPDATE network_alert_outbox o SET state='cancelled',lease_id=NULL,lease_until=NULL,last_error_code='revoked' FROM network_alert_history h WHERE o.household_id=$1 AND h.household_id=o.household_id AND h.id=o.history_id AND h.gateway_id=$2 AND o.state IN ('pending','retry','sending')")
        .bind(hid).bind(gid).execute(&mut *conn).await?.rows_affected();
    sqlx::query("UPDATE network_alert_push_targets t SET display_revoked=true FROM network_alert_outbox o JOIN network_alert_history h ON h.household_id=o.household_id AND h.id=o.history_id WHERE t.household_id=$1 AND o.household_id=t.household_id AND o.id=t.job_id AND h.gateway_id=$2 AND NOT t.display_revoked")
        .bind(hid).bind(gid).execute(conn).await?;
    Ok(cancelled)
}
