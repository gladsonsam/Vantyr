//! Source privacy lifetime coupling. No delivery I/O or late user/root locks.
//! Sweep cursor is taken before household rows; no source caller takes it later.
use chrono::{DateTime, Utc};
use sqlx::{Connection, PgConnection, PgPool};
use uuid::Uuid;

pub(super) async fn shorten_dns(
    conn: &mut PgConnection,
    hid: Uuid,
    now: DateTime<Utc>,
    days: i64,
) -> sqlx::Result<()> {
    if !conn.is_in_transaction() {
        return Err(sqlx::Error::Protocol(
            "privacy shortening requires caller transaction".into(),
        ));
    }
    let days = days.clamp(1, 30);
    sqlx::query("DELETE FROM network_alert_history WHERE household_id=$1 AND source='dns' AND LEAST(expires_at,observed_at+make_interval(days=>$3::integer))<=$2")
        .bind(hid).bind(now).bind(days as i32).execute(&mut *conn).await?;
    sqlx::query("UPDATE network_alert_history SET expires_at=LEAST(expires_at,observed_at+make_interval(days=>$2::integer)) WHERE household_id=$1 AND source='dns'")
        .bind(hid).bind(days as i32).execute(&mut *conn).await?;
    sqlx::query("UPDATE network_alert_outbox o SET expires_at=h.expires_at FROM network_alert_history h WHERE o.household_id=$1 AND h.household_id=o.household_id AND h.id=o.history_id AND o.expires_at>h.expires_at")
        .bind(hid).execute(conn).await?;
    Ok(())
}

pub(super) async fn shorten_proxy(
    conn: &mut PgConnection,
    hid: Uuid,
    now: DateTime<Utc>,
    secs: i64,
) -> sqlx::Result<()> {
    if !conn.is_in_transaction() {
        return Err(sqlx::Error::Protocol(
            "privacy shortening requires caller transaction".into(),
        ));
    }
    // Persist shortening in the SOURCE too; a later longer policy cannot extend
    // a prior privacy deadline. Existing rows with old, shorter expiry stay so.
    sqlx::query("UPDATE network_proxy_events SET expires_at=LEAST(expires_at,observed_at+make_interval(secs=>$2::bigint::double precision)) WHERE household_id=$1 AND expires_at>observed_at+make_interval(secs=>$2::bigint::double precision)")
        .bind(hid).bind(secs).execute(&mut *conn).await?;
    sqlx::query("DELETE FROM network_alert_history h USING network_proxy_events e WHERE h.household_id=$1 AND h.source='proxy' AND e.household_id=h.household_id AND e.gateway_id=h.source_gateway AND e.event_id=h.event_id AND LEAST(h.expires_at,e.expires_at)<=$2")
        .bind(hid).bind(now).execute(&mut *conn).await?;
    sqlx::query("UPDATE network_alert_history h SET expires_at=LEAST(h.expires_at,e.expires_at) FROM network_proxy_events e WHERE h.household_id=$1 AND h.source='proxy' AND e.household_id=h.household_id AND e.gateway_id=h.source_gateway AND e.event_id=h.event_id AND h.expires_at>e.expires_at")
        .bind(hid).execute(&mut *conn).await?;
    sqlx::query("UPDATE network_alert_outbox o SET expires_at=h.expires_at FROM network_alert_history h WHERE o.household_id=$1 AND h.household_id=o.household_id AND h.id=o.history_id AND o.expires_at>h.expires_at")
        .bind(hid).execute(conn).await?;
    Ok(())
}

// Caller holds the household. Immediate foreground policy/read/ingest paths
// deliberately retain the full shorten_* functions above. Idle maintenance does
// not invoke them. These checks bound source-delete FK/trigger fanout separately
// from the 1024 directly selected history records: at most 5000 histories and
// 4096 jobs per visited household, including terminal jobs. Over-cap households are skipped without mutations so the cursor can still
// advance and healthy households retain bounded maintenance progress.
async fn within_cascade_budget(conn: &mut PgConnection, hid: Uuid) -> sqlx::Result<bool> {
    let (history,jobs):(i64,i64)=sqlx::query_as("SELECT (SELECT count(*) FROM (SELECT 1 FROM network_alert_history WHERE household_id=$1 LIMIT 5001) h),(SELECT count(*) FROM (SELECT 1 FROM network_alert_outbox WHERE household_id=$1 LIMIT 4097) o)")
        .bind(hid).fetch_one(conn).await?;
    Ok(history <= super::network_alert_service::MAX_HISTORY
        && jobs <= super::network_alert_service::MAX_OUTBOX)
}

/// One combined selection for expiry AND deadline reduction, never 1024 of each.
/// Source deletion fanout is separate and checked before any source mutation.
/// A missing source never extends a history deadline. Proxy effective deadlines
/// also cover source rows not yet reached by the bounded source-update budget.
async fn maintain_history_bounded(
    conn: &mut PgConnection,
    hid: Uuid,
    now: DateTime<Utc>,
    dns_days: Option<i32>,
    proxy_secs: Option<i64>,
) -> sqlx::Result<usize> {
    let rows:Vec<(Uuid,DateTime<Utc>)>=sqlx::query_as(r"SELECT id,deadline FROM (
      SELECT h.id,h.expires_at,LEAST(h.expires_at,
        CASE WHEN h.source='dns' AND $3::integer IS NOT NULL THEN h.observed_at+make_interval(days=>$3::integer) ELSE h.expires_at END,
        CASE WHEN h.source='proxy' AND $4::bigint IS NOT NULL THEN h.observed_at+make_interval(secs=>$4::bigint::double precision) ELSE h.expires_at END,
        COALESCE(e.expires_at,h.expires_at)) AS deadline
      FROM network_alert_history h LEFT JOIN network_proxy_events e ON h.source='proxy' AND e.household_id=h.household_id AND e.gateway_id=h.source_gateway AND e.event_id=h.event_id
      WHERE h.household_id=$1
    ) candidate WHERE deadline<=$2 OR deadline<expires_at ORDER BY (deadline<=$2) DESC,deadline,id LIMIT 1024")
        .bind(hid).bind(now).bind(dns_days).bind(proxy_secs).fetch_all(&mut *conn).await?;
    let ids: Vec<Uuid> = rows.iter().map(|r| r.0).collect();
    let deadlines: Vec<DateTime<Utc>> = rows.iter().map(|r| r.1).collect();
    sqlx::query("DELETE FROM network_alert_history h USING unnest($2::uuid[],$3::timestamptz[]) AS c(id,deadline) WHERE h.household_id=$1 AND h.id=c.id AND c.deadline<=$4")
        .bind(hid).bind(&ids).bind(&deadlines).bind(now).execute(&mut *conn).await?;
    sqlx::query("UPDATE network_alert_history h SET expires_at=LEAST(h.expires_at,c.deadline) FROM unnest($2::uuid[],$3::timestamptz[]) AS c(id,deadline) WHERE h.household_id=$1 AND h.id=c.id AND h.expires_at>c.deadline")
        .bind(hid).bind(&ids).bind(&deadlines).execute(&mut *conn).await?;
    sqlx::query("UPDATE network_alert_outbox o SET expires_at=h.expires_at FROM network_alert_history h WHERE o.household_id=$1 AND o.history_id=ANY($2::uuid[]) AND h.household_id=o.household_id AND h.id=o.history_id AND o.expires_at>h.expires_at")
        .bind(hid).bind(&ids).execute(conn).await?;
    Ok(rows.len())
}

/// Each tick visits at most 64 households and mutates at most 5000 source
/// rows (proxy deletes + deadline updates) plus 1000 receipt deletes. Each
/// household directly selects <=1024 history records; source-delete fanout is
/// separately bounded by 5000 histories / 4096 jobs per household.
/// Persistent UUID cursor prevents a busy early household from monopolising all future ticks. No source/table SQL interpolation.
pub(super) async fn sweep(
    pool: &PgPool,
    kind: &str,
    cutoff: DateTime<Utc>,
    event_cap: i64,
    batch_cap: i64,
) -> sqlx::Result<u64> {
    let mut tx = pool.begin().await?;
    let cursor: Uuid = sqlx::query_scalar(
        "SELECT last_household FROM network_alert_retention_cursor WHERE kind=$1 FOR UPDATE",
    )
    .bind(kind)
    .fetch_one(&mut *tx)
    .await?;
    let households:Vec<Uuid>=sqlx::query_scalar(r"SELECT household_id FROM (
      SELECT DISTINCT household_id FROM network_dns_events WHERE $1='dns_events'
      UNION SELECT DISTINCT household_id FROM network_dns_event_batches WHERE $1='dns_batches'
      UNION SELECT DISTINCT household_id FROM network_proxy_events WHERE $1='proxy'
      UNION SELECT DISTINCT household_id FROM network_proxy_event_batches WHERE $1='proxy'
      UNION SELECT DISTINCT household_id FROM network_alert_admissions WHERE $1='dns_events' AND dedupe_until<=CURRENT_TIMESTAMP
      UNION SELECT DISTINCT household_id FROM network_alert_cooldowns WHERE $1='dns_events' AND next_allowed_at<=CURRENT_TIMESTAMP
      UNION SELECT DISTINCT household_id FROM network_alert_history WHERE $1='dns_events' AND expires_at<=CURRENT_TIMESTAMP
    ) h ORDER BY (household_id>$2) DESC,household_id LIMIT 64")
        .bind(kind).bind(cursor).fetch_all(&mut *tx).await?;
    let mut events_left = 5000_i64;
    let mut batches_left = 1000_i64;
    let mut removed = 0;
    for hid in households {
        let live: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM network_households WHERE id=$1 FOR UPDATE")
                .bind(hid)
                .fetch_optional(&mut *tx)
                .await?;
        // Exactly one household at a time is held per transaction below. The
        // cursor progresses even if the source household was concurrently erased.
        // Check before ANY household mutation. Only a measured budget refusal
        // is skipped; SQL failures still propagate and roll back this transaction.
        if live.is_some() && within_cascade_budget(&mut tx, hid).await? {
            // Independently bounded minimal-state expiry, even when source rows
            // are all gone. Eligible guards and earned live cooldowns survive.
            // Do not let admission FK cascade bypass the one history-selection
            // budget. Referenced expired guards wait for bounded history expiry.
            sqlx::query("DELETE FROM network_alert_admissions a WHERE a.household_id=$1 AND (a.source,a.source_gateway,a.event_id) IN (SELECT g.source,g.source_gateway,g.event_id FROM network_alert_admissions g WHERE g.household_id=$1 AND g.dedupe_until<=$2 AND NOT EXISTS(SELECT 1 FROM network_alert_history h WHERE h.household_id=g.household_id AND h.source=g.source AND h.source_gateway=g.source_gateway AND h.event_id=g.event_id) ORDER BY g.dedupe_until,g.source,g.source_gateway,g.event_id LIMIT 1024)")
                .bind(hid).bind(Utc::now()).execute(&mut *tx).await?;
            let now = Utc::now();
            let (dns_cutoff, dns_event_cap) = if kind == "dns_events" || kind == "dns_batches" {
                let cfg =
                    super::dns_events_retention::DnsEventRetention::for_household(&mut tx, hid)
                        .await?;
                (
                    cutoff.max(cfg.cutoff(now)),
                    event_cap.min(cfg.max_per_household),
                )
            } else {
                (cutoff, event_cap)
            };
            let dns_days = if kind == "dns_events" {
                Some((now - dns_cutoff).num_days().clamp(1, 30) as i32)
            } else {
                None
            };
            let proxy_secs = if kind == "proxy" {
                Some(super::proxy_events_db::retention_secs(&mut tx, hid).await?)
            } else {
                None
            };
            super::network_alert_db::prune_cooldowns(&mut tx, hid, Utc::now()).await?;
            if kind == "dns_events" {
                let n=sqlx::query("DELETE FROM network_dns_events WHERE household_id=$1 AND id IN (SELECT id FROM network_dns_events WHERE household_id=$1 AND (observed_at<$2 OR id NOT IN (SELECT id FROM network_dns_events WHERE household_id=$1 ORDER BY observed_at DESC,id DESC LIMIT $3)) ORDER BY observed_at,id LIMIT $4)")
                    .bind(hid).bind(dns_cutoff).bind(dns_event_cap).bind(events_left).execute(&mut *tx).await?.rows_affected();
                events_left -= n as i64;
                removed += n;
            } else if kind == "dns_batches" {
                let n=sqlx::query("DELETE FROM network_dns_event_batches WHERE household_id=$1 AND (gateway_id,batch_id) IN (SELECT gateway_id,batch_id FROM network_dns_event_batches WHERE household_id=$1 AND (received_at<$2 OR (gateway_id,batch_id) NOT IN (SELECT gateway_id,batch_id FROM network_dns_event_batches WHERE household_id=$1 ORDER BY received_at DESC,gateway_id DESC,batch_id DESC LIMIT $3)) ORDER BY received_at,gateway_id,batch_id LIMIT $4)")
                    .bind(hid).bind(dns_cutoff).bind(batch_cap).bind(batches_left).execute(&mut *tx).await?.rows_affected();
                batches_left -= n as i64;
                removed += n;
            } else {
                let secs = proxy_secs.expect("proxy kind has retention");
                let (a, b, updated) = super::proxy_events_db::prune_background(
                    &mut tx,
                    hid,
                    cutoff,
                    secs,
                    events_left,
                    batches_left,
                )
                .await?;
                events_left -= (a + updated) as i64;
                batches_left -= b as i64;
                removed += a + b;
            }
            maintain_history_bounded(&mut tx, hid, now, dns_days, proxy_secs).await?;
        }
        sqlx::query("UPDATE network_alert_retention_cursor SET last_household=$2 WHERE kind=$1")
            .bind(kind)
            .bind(hid)
            .execute(&mut *tx)
            .await?;
        // Release the household before selecting another; acquire cursor again
        // FIRST on a new transaction. No lower UUID household lock is taken late.
        tx.commit().await?;
        if (kind == "dns_events" && events_left == 0)
            || (kind == "dns_batches" && batches_left == 0)
            || (kind == "proxy" && events_left == 0 && batches_left == 0)
        {
            return Ok(removed);
        }
        tx = pool.begin().await?;
        let current: Uuid = sqlx::query_scalar(
            "SELECT last_household FROM network_alert_retention_cursor WHERE kind=$1 FOR UPDATE",
        )
        .bind(kind)
        .fetch_one(&mut *tx)
        .await?;
        if current != hid {
            tx.rollback().await?;
            return Ok(removed);
        }
    }
    tx.commit().await?;
    Ok(removed)
}
