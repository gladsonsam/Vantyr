//! SQL for bounded, immutable worker observations. No live identity joins are
//! used on historical reads, so deletion cannot silently reattribute events.

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::{Connection, PgConnection, Postgres, QueryBuilder};
use uuid::Uuid;

/// A parent can protect a Home device before assigning it to a person. Both
/// associations are tenant-scoped; neither establishes the person using it.
/// The ingest transaction already holds the household lock, also held by
/// protection removal/rotation. Expired or revoked protection is insufficient.
pub async fn device_in_household(
    conn: &mut PgConnection,
    hid: Uuid,
    device: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM network_assignments WHERE household_id=$1 AND device_id=$2)
         OR EXISTS (SELECT 1 FROM network_home_proxy_devices WHERE household_id=$1 AND device_id=$2
                    AND revoked_at IS NULL AND issued_at<=$3 AND expires_at>$3)",
    )
    .bind(hid)
    .bind(device)
    .bind(now)
    .fetch_one(conn)
    .await
}

#[derive(sqlx::FromRow)]
pub struct BatchReceipt {
    pub body_sha256: String,
    pub event_count: i32,
}

#[derive(sqlx::FromRow, Serialize)]
pub struct EventRow {
    pub id: i64,
    pub gateway_id: Uuid,
    pub worker_instance_id: Uuid,
    pub received_at: DateTime<Utc>,
    pub event: Value,
}

pub async fn receipt(
    conn: &mut PgConnection,
    hid: Uuid,
    gid: Uuid,
    bid: Uuid,
) -> sqlx::Result<Option<BatchReceipt>> {
    sqlx::query_as("SELECT body_sha256,event_count FROM network_proxy_event_batches WHERE household_id=$1 AND gateway_id=$2 AND batch_id=$3")
        .bind(hid).bind(gid).bind(bid).fetch_optional(conn).await
}

/// Return the exact persisted digest for duplicate/conflict classification.
pub async fn event_digest(
    conn: &mut PgConnection,
    hid: Uuid,
    gid: Uuid,
    eid: Uuid,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT payload_sha256 FROM network_proxy_events WHERE household_id=$1 AND gateway_id=$2 AND event_id=$3")
        .bind(hid).bind(gid).bind(eid).fetch_optional(conn).await
}

#[allow(clippy::too_many_arguments)]
pub async fn insert_event(
    conn: &mut PgConnection,
    hid: Uuid,
    gid: Uuid,
    instance: Uuid,
    event: &super::proxy_events_dto::ValidEvent,
    digest: &str,
    now: DateTime<Utc>,
    expires: DateTime<Utc>,
) -> sqlx::Result<()> {
    let payload =
        serde_json::to_value(event).map_err(|error| sqlx::Error::Encode(Box::new(error)))?;
    sqlx::query("INSERT INTO network_proxy_events (household_id,gateway_id,event_id,device_id,reported_person_id,worker_instance_id,observed_at,received_at,expires_at,payload,payload_sha256) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)")
        .bind(hid).bind(gid).bind(event.event_id).bind(event.device_id).bind(event.reported_person_id).bind(instance).bind(event.observed_at).bind(now).bind(expires).bind(payload).bind(digest).execute(conn).await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn insert_receipt(
    conn: &mut PgConnection,
    hid: Uuid,
    gid: Uuid,
    bid: Uuid,
    digest: &str,
    count: i32,
    inserted: i32,
    now: DateTime<Utc>,
    expires: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO network_proxy_event_batches (household_id,gateway_id,batch_id,body_sha256,event_count,inserted_count,received_at,expires_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)")
        .bind(hid).bind(gid).bind(bid).bind(digest).bind(count).bind(inserted).bind(now).bind(expires).execute(conn).await?;
    Ok(())
}

/// Validate a current association only on ingest. Read filtering intentionally
/// does not consult mutable inventory; a deleted device retains its own UUID.
pub async fn person_in_household(
    conn: &mut PgConnection,
    hid: Uuid,
    pid: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM network_persons WHERE household_id=$1 AND id=$2)",
    )
    .bind(hid)
    .bind(pid)
    .fetch_one(conn)
    .await
}

/// The latest saved household privacy setting governs maximum server retention
/// even when a gateway has not applied that policy. No worker can raise it.
pub fn push_retention(query: &mut QueryBuilder<Postgres>) {
    // Static SQL fragments only; values always use bind parameters. Reuse this
    // exact expression for foreground operations and the background sweep.
    let max = vantyr_network_policy::store::MAX_NETWORK_EVENT_RETENTION_SECS as i64;
    query.push("LEAST(").push_bind(max).push(r"::bigint, GREATEST(1, CASE
      WHEN p.body IS NULL THEN 604800
      WHEN jsonb_typeof(convert_from(p.body,'UTF8')::jsonb->'event_retention_secs')='number'
       AND (convert_from(p.body,'UTF8')::jsonb->>'event_retention_secs') ~ '^[0-9]{1,20}$'
       AND (convert_from(p.body,'UTF8')::jsonb->>'event_retention_secs')::numeric <= 18446744073709551615
      THEN LEAST((convert_from(p.body,'UTF8')::jsonb->>'event_retention_secs')::numeric,")
        .push_bind(max).push("::bigint)::bigint ELSE 1 END))");
}

pub async fn retention_secs(conn: &mut PgConnection, hid: Uuid) -> sqlx::Result<i64> {
    let mut query = QueryBuilder::<Postgres>::new("SELECT ");
    push_retention(&mut query);
    query.push(" FROM (SELECT 1) seed LEFT JOIN LATERAL (SELECT body FROM network_policies WHERE household_id=")
        .push_bind(hid).push(" ORDER BY revision DESC LIMIT 1) p ON true");
    query.build_query_scalar().fetch_one(conn).await
}

/// Caller holds the household lock. Enforce on writes AND reads; idle
/// households are handled by the production retention sweep.
pub async fn prune(
    conn: &mut PgConnection,
    hid: Uuid,
    now: DateTime<Utc>,
    secs: i64,
) -> sqlx::Result<u64> {
    let (a, b) = prune_bounded(conn, hid, now, secs, 5016, 1016).await?;
    Ok(a + b)
}
/// Foreground only: source/receipt limits do not limit the immediate full
/// privacy shortening. Idle work must use prune_background instead.
pub(super) async fn prune_bounded(
    conn: &mut PgConnection,
    hid: Uuid,
    now: DateTime<Utc>,
    secs: i64,
    event_limit: i64,
    batch_limit: i64,
) -> sqlx::Result<(u64, u64)> {
    super::network_alert_retention::shorten_proxy(conn, hid, now, secs).await?;
    delete_bounded(conn, hid, now, secs, event_limit, batch_limit).await
}

// Source mutations share one event budget; deletion takes priority so expired
// rows cannot be starved by rows requiring only a deadline reduction.
pub(super) async fn prune_background(
    conn: &mut PgConnection,
    hid: Uuid,
    now: DateTime<Utc>,
    secs: i64,
    event_limit: i64,
    batch_limit: i64,
) -> sqlx::Result<(u64, u64, u64)> {
    if !conn.is_in_transaction()
        || !(0..=5000).contains(&event_limit)
        || !(0..=1000).contains(&batch_limit)
        || secs < 1
    {
        return Err(sqlx::Error::Protocol(
            "bounded background privacy requires transaction and valid budgets".into(),
        ));
    }
    let (a, b) = delete_bounded(conn, hid, now, secs, event_limit, batch_limit).await?;
    let updated=sqlx::query("UPDATE network_proxy_events SET expires_at=LEAST(expires_at,observed_at+make_interval(secs=>$2::bigint::double precision)) WHERE household_id=$1 AND id IN (SELECT id FROM network_proxy_events WHERE household_id=$1 AND expires_at>observed_at+make_interval(secs=>$2::bigint::double precision) ORDER BY id LIMIT $3)")
        .bind(hid).bind(secs).bind(event_limit-a as i64).execute(conn).await?.rows_affected();
    Ok((a, b, updated))
}

async fn delete_bounded(
    conn: &mut PgConnection,
    hid: Uuid,
    now: DateTime<Utc>,
    secs: i64,
    event_limit: i64,
    batch_limit: i64,
) -> sqlx::Result<(u64, u64)> {
    let cutoff = now - chrono::Duration::seconds(secs);
    let a=sqlx::query("DELETE FROM network_proxy_events WHERE household_id=$1 AND id IN (SELECT id FROM network_proxy_events WHERE household_id=$1 AND (expires_at<=$2 OR observed_at<=$3 OR id IN (SELECT id FROM network_proxy_events WHERE household_id=$1 ORDER BY id DESC OFFSET 5000)) ORDER BY id LIMIT $4)")
        .bind(hid).bind(now).bind(cutoff).bind(event_limit).execute(&mut *conn).await?.rows_affected();
    let b=sqlx::query("DELETE FROM network_proxy_event_batches WHERE household_id=$1 AND (gateway_id,batch_id) IN (SELECT gateway_id,batch_id FROM network_proxy_event_batches WHERE household_id=$1 AND (expires_at<=$2 OR received_at<=$3 OR (gateway_id,batch_id) IN (SELECT gateway_id,batch_id FROM network_proxy_event_batches WHERE household_id=$1 ORDER BY received_at DESC,gateway_id DESC,batch_id DESC OFFSET 1000)) ORDER BY received_at,gateway_id,batch_id LIMIT $4)")
        .bind(hid).bind(now).bind(cutoff).bind(batch_limit).execute(conn).await?.rows_affected();
    Ok((a, b))
}

pub struct Filter {
    pub household_id: Uuid,
    pub device_id: Option<Uuid>,
    pub person_id: Option<Uuid>,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub before_id: i64,
    pub limit: i64,
}

pub async fn search(conn: &mut PgConnection, f: &Filter) -> sqlx::Result<Vec<EventRow>> {
    sqlx::query_as("SELECT id,gateway_id,worker_instance_id,received_at,payload AS event FROM network_proxy_events WHERE household_id=$1 AND ($2::uuid IS NULL OR device_id=$2) AND ($3::uuid IS NULL OR reported_person_id=$3) AND observed_at >= $4 AND observed_at <= $5 AND id < $6 ORDER BY id DESC LIMIT $7")
        .bind(f.household_id).bind(f.device_id).bind(f.person_id).bind(f.from).bind(f.to).bind(f.before_id).bind(f.limit).fetch_all(conn).await
}

#[derive(sqlx::FromRow, Serialize)]
pub struct Counts {
    pub observed_requests: i64,
    pub allowed: i64,
    pub denied: i64,
    pub plain_http: i64,
    pub inspected_https: i64,
    pub last_seen: Option<DateTime<Utc>>,
}

pub async fn stats(conn: &mut PgConnection, f: &Filter) -> sqlx::Result<Counts> {
    sqlx::query_as("SELECT COUNT(*) AS observed_requests, COUNT(*) FILTER (WHERE payload->>'allowed'='true') AS allowed, COUNT(*) FILTER (WHERE payload->>'allowed'='false') AS denied, COUNT(*) FILTER (WHERE payload->>'visibility'='plain_http') AS plain_http, COUNT(*) FILTER (WHERE payload->>'visibility'='inspected_https') AS inspected_https, MAX(observed_at) AS last_seen FROM network_proxy_events WHERE household_id=$1 AND ($2::uuid IS NULL OR device_id=$2) AND ($3::uuid IS NULL OR reported_person_id=$3) AND observed_at >= $4 AND observed_at <= $5")
        .bind(f.household_id).bind(f.device_id).bind(f.person_id).bind(f.from).bind(f.to).fetch_one(conn).await
}
