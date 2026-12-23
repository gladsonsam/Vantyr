//! SQL for durable DNS event observations. All statements use the runtime
//! `sqlx` API: search/stat predicates are assembled dynamically, and keeping
//! them here avoids any change to the committed compile-time query cache.
//!
//! This module only runs SQL. Validation, auth, retention policy and clock
//! decisions live in the service/retention modules.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use sqlx::{FromRow, PgConnection, PgPool, Postgres, QueryBuilder};
use uuid::Uuid;

use super::dns_client_devices::AddressDevice;
use super::dns_events_dto::{ValidEvent, MAX_TOP_N};

#[derive(Clone, Debug, FromRow, serde::Serialize)]
pub struct EventRow {
    pub id: i64,
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub event_id: Uuid,
    pub device_id: Option<Uuid>,
    pub observed_at: DateTime<Utc>,
    pub received_at: DateTime<Utc>,
    pub name: Option<String>,
    pub query_type: Option<String>,
    pub protocol: String,
    pub allow: Option<bool>,
    pub reason_code: String,
    pub policy_revision: Option<i64>,
    pub applied_rule: Option<String>,
    pub upstream: Option<String>,
    pub cache_state: String,
    pub flags_rd: bool,
    pub flags_cd: bool,
    pub flags_ra: bool,
    pub flags_ad: bool,
    pub filter_blocked: bool,
    pub filter_source_id: Option<String>,
    pub filter_source_kind: Option<String>,
    pub denied_alias_target: Option<String>,
    pub correlation_id: Option<String>,
    // Additive visibility facts. NULL means unknown, never an invented value.
    pub client_addr: Option<String>,
    pub response_rcode: Option<i64>,
    pub response_outcome: Option<String>,
    pub response_error: Option<String>,
    /// Join label from the household's device inventory; weak, never a person.
    pub device_label: Option<String>,
}

#[derive(Clone, Debug, FromRow)]
pub struct BatchReceipt {
    pub body_sha256: String,
    pub event_count: i32,
    pub inserted_count: i32,
}

const EVENT_COLUMNS: &str = r"
    network_dns_events.id AS id, network_dns_events.household_id AS household_id,
    network_dns_events.gateway_id AS gateway_id, network_dns_events.event_id AS event_id,
    network_dns_events.device_id AS device_id, network_dns_events.observed_at AS observed_at,
    network_dns_events.received_at AS received_at, network_dns_events.name AS name,
    network_dns_events.query_type AS query_type, network_dns_events.protocol AS protocol,
    network_dns_events.allow AS allow, network_dns_events.reason_code AS reason_code,
    network_dns_events.policy_revision AS policy_revision,
    network_dns_events.applied_rule AS applied_rule, network_dns_events.upstream AS upstream,
    network_dns_events.cache_state AS cache_state, network_dns_events.flags_rd AS flags_rd,
    network_dns_events.flags_cd AS flags_cd, network_dns_events.flags_ra AS flags_ra,
    network_dns_events.flags_ad AS flags_ad, network_dns_events.filter_blocked AS filter_blocked,
    network_dns_events.filter_source_id AS filter_source_id,
    network_dns_events.filter_source_kind AS filter_source_kind,
    network_dns_events.denied_alias_target AS denied_alias_target,
    network_dns_events.correlation_id AS correlation_id,
    network_dns_events.client_addr AS client_addr,
    network_dns_events.response_rcode::bigint AS response_rcode,
    network_dns_events.response_outcome AS response_outcome,
    network_dns_events.response_error AS response_error
";

/// A weak association is accepted only when the device is actually assigned
/// inside this household. It identifies a device, never a person.
pub async fn device_in_household(
    conn: &mut PgConnection,
    household_id: Uuid,
    device_id: Uuid,
) -> sqlx::Result<bool> {
    // Inventory ownership is the tenant boundary. A newly added device needs
    // no invented person assignment to receive settings or report DNS activity.
    super::db::device_in_household_on_conn(conn, household_id, device_id).await
}

pub async fn batch_receipt(
    conn: &mut PgConnection,
    household_id: Uuid,
    gateway_id: Uuid,
    batch_id: Uuid,
) -> sqlx::Result<Option<BatchReceipt>> {
    sqlx::query_as::<_, BatchReceipt>(
        r"SELECT body_sha256, event_count, inserted_count
          FROM network_dns_event_batches
          WHERE household_id = $1 AND gateway_id = $2 AND batch_id = $3",
    )
    .bind(household_id)
    .bind(gateway_id)
    .bind(batch_id)
    .fetch_optional(conn)
    .await
}

/// Insert one batch's new events and return how many were stored. Duplicate
/// `(household_id, event_id)` rows are ignored so a replay cannot double-count an
/// observation.
pub async fn insert_events(
    conn: &mut PgConnection,
    household_id: Uuid,
    gateway_id: Uuid,
    events: &[&ValidEvent],
) -> sqlx::Result<u64> {
    if events.is_empty() {
        return Ok(0);
    }
    let mut query = QueryBuilder::<Postgres>::new(
        r"INSERT INTO network_dns_events (
            household_id, gateway_id, event_id, device_id, observed_at, name,
            query_type, protocol, allow, reason_code, policy_revision, applied_rule,
            upstream, cache_state, flags_rd, flags_cd, flags_ra, flags_ad,
            filter_blocked, filter_source_id, filter_source_kind, denied_alias_target,
            correlation_id, client_addr, response_rcode, response_outcome, response_error
        ) ",
    );
    query.push_values(events, |mut row, event| {
        row.push_bind(household_id)
            .push_bind(gateway_id)
            .push_bind(event.event_id)
            .push_bind(event.device_id)
            .push_bind(event.observed_at)
            .push_bind(&event.name)
            .push_bind(&event.query_type)
            .push_bind(&event.protocol)
            .push_bind(event.allow)
            .push_bind(&event.reason_code)
            .push_bind(event.policy_revision)
            .push_bind(&event.applied_rule)
            .push_bind(&event.upstream)
            .push_bind(&event.cache_state)
            .push_bind(event.flags.rd)
            .push_bind(event.flags.cd)
            .push_bind(event.flags.ra)
            .push_bind(event.flags.ad)
            .push_bind(event.filter_blocked)
            .push_bind(&event.filter_source_id)
            .push_bind(&event.filter_source_kind)
            .push_bind(&event.denied_alias_target)
            .push_bind(&event.correlation_id)
            .push_bind(&event.client_addr)
            .push_bind(event.response_rcode)
            .push_bind(&event.response_outcome)
            .push_bind(&event.response_error);
    });
    query.push(" ON CONFLICT (household_id, event_id) DO NOTHING");
    // The text differs per batch size, so caching it would only fill the cache.
    let res = query.build().persistent(false).execute(conn).await?;
    Ok(res.rows_affected())
}

#[allow(clippy::too_many_arguments)]
pub async fn insert_receipt(
    conn: &mut PgConnection,
    household_id: Uuid,
    gateway_id: Uuid,
    batch_id: Uuid,
    digest: &str,
    event_count: usize,
    inserted_count: usize,
) -> sqlx::Result<()> {
    sqlx::query(
        r"
        INSERT INTO network_dns_event_batches (
            household_id, gateway_id, batch_id, body_sha256, event_count, inserted_count
        ) VALUES ($1, $2, $3, $4, $5, $6)
        ",
    )
    .bind(household_id)
    .bind(gateway_id)
    .bind(batch_id)
    .bind(digest)
    .bind(event_count as i32)
    .bind(inserted_count as i32)
    .execute(conn)
    .await?;
    Ok(())
}

/// A place in a household's log, newest first: `(observed_at, id)`.
pub type LogPosition = (DateTime<Utc>, i64);

/// The newest lookup beyond the `keep` newest, if there are that many. Walks the
/// time index past every kept row, so it is not for the ingest or read path.
pub async fn count_bound(
    conn: &mut PgConnection,
    household_id: Uuid,
    keep: i64,
) -> sqlx::Result<Option<LogPosition>> {
    sqlx::query_as(
        r"SELECT observed_at, id FROM network_dns_events WHERE household_id = $1
          ORDER BY observed_at DESC, id DESC OFFSET $2 LIMIT 1",
    )
    .bind(household_id)
    .bind(keep)
    .fetch_optional(conn)
    .await
}

/// Delete up to `limit` of the household's oldest lookups at or before `bound`.
/// The caller holds the household lock.
pub async fn evict_batch(
    conn: &mut PgConnection,
    household_id: Uuid,
    bound: LogPosition,
    limit: i64,
) -> sqlx::Result<u64> {
    let res = sqlx::query(
        r"DELETE FROM network_dns_events WHERE household_id = $1 AND id IN (
              SELECT id FROM network_dns_events
              WHERE household_id = $1 AND (observed_at, id) <= ($2, $3)
              ORDER BY observed_at, id LIMIT $4
          )",
    )
    .bind(household_id)
    .bind(bound.0)
    .bind(bound.1)
    .bind(limit)
    .execute(conn)
    .await?;
    Ok(res.rows_affected())
}

pub async fn households_with_events(pool: &PgPool) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        r"SELECT h.id FROM network_households h WHERE EXISTS (
              SELECT 1 FROM network_dns_events e WHERE e.household_id = h.id
          ) ORDER BY h.id",
    )
    .fetch_all(pool)
    .await
}

pub async fn prune_household_batches(
    conn: &mut PgConnection,
    household_id: Uuid,
    cutoff: DateTime<Utc>,
    max_per_household: i64,
) -> sqlx::Result<u64> {
    let res = sqlx::query(
        r"
        DELETE FROM network_dns_event_batches
        WHERE household_id = $1 AND (
            received_at < $2
            OR (household_id, gateway_id, batch_id) NOT IN (
                SELECT household_id, gateway_id, batch_id
                FROM network_dns_event_batches
                WHERE household_id = $1
                ORDER BY received_at DESC, gateway_id DESC, batch_id DESC
                LIMIT $3
            )
        )
        ",
    )
    .bind(household_id)
    .bind(cutoff)
    .bind(max_per_household)
    .execute(conn)
    .await?;
    Ok(res.rows_affected())
}

/// Production sweep for idle households. Bounded age + count in one statement.
pub async fn prune_all_events(
    pool: &PgPool,
    cutoff: DateTime<Utc>,
    max_per_household: i64,
) -> sqlx::Result<u64> {
    super::network_alert_retention::sweep(pool, "dns_events", cutoff, max_per_household, 1000).await
}

pub async fn prune_all_batches(
    pool: &PgPool,
    cutoff: DateTime<Utc>,
    max_per_household: i64,
) -> sqlx::Result<u64> {
    super::network_alert_retention::sweep(pool, "dns_batches", cutoff, 5000, max_per_household)
        .await
}

// ─── Bounded reads ───────────────────────────────────────────────────────────

/// Everything that identifies one device in the log: the ids it may be recorded
/// under, and the addresses it holds with the time it has held each since.
#[derive(Clone, Debug, Default)]
pub struct DeviceScope {
    pub device_ids: Vec<Uuid>,
    pub addresses: Vec<(String, DateTime<Utc>)>,
}

#[derive(Clone, Debug)]
pub struct EventFilter<'a> {
    pub household_id: Uuid,
    pub domain: Option<&'a str>,
    pub device: Option<&'a DeviceScope>,
    pub reason: Option<&'a str>,
    pub allow: Option<bool>,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
}

/// Escape LIKE wildcards so a search term is literal. Bound and deterministic.
fn escape_like(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// Append the shared tenant + time + optional filters. The identical predicate is
/// used for the page, the total, top-domain, top-device and time-series queries
/// inside one REPEATABLE READ snapshot, so counts cannot disagree.
fn push_where(qb: &mut QueryBuilder<Postgres>, filter: &EventFilter<'_>) {
    qb.push(" WHERE network_dns_events.household_id = ")
        .push_bind(filter.household_id)
        .push(" AND network_dns_events.observed_at >= ")
        .push_bind(filter.from)
        .push(" AND network_dns_events.observed_at <= ")
        .push_bind(filter.to);
    if let Some(domain) = filter.domain {
        qb.push(" AND network_dns_events.name LIKE '%' || ")
            .push_bind(escape_like(domain))
            .push(" || '%' ESCAPE '\\'");
    }
    if let Some(device) = filter.device {
        qb.push(" AND (network_dns_events.device_id = ANY(")
            .push_bind(device.device_ids.clone())
            .push(")");
        // Spelled out rather than joined, so each address can use the client index.
        for (address, since) in &device.addresses {
            qb.push(
                " OR (network_dns_events.device_id IS NULL AND network_dns_events.client_addr = ",
            )
            .push_bind(address.clone())
            .push(" AND network_dns_events.observed_at >= ")
            .push_bind(*since)
            .push(")");
        }
        qb.push(")");
    }
    if let Some(reason) = filter.reason {
        qb.push(" AND network_dns_events.reason_code = ")
            .push_bind(reason.to_string());
    }
    if let Some(allow) = filter.allow {
        qb.push(" AND network_dns_events.allow = ").push_bind(allow);
    }
}

pub async fn count_events(conn: &mut PgConnection, filter: &EventFilter<'_>) -> sqlx::Result<i64> {
    let mut qb = QueryBuilder::<Postgres>::new("SELECT COUNT(*)::bigint FROM network_dns_events");
    push_where(&mut qb, filter);
    let row: (i64,) = qb.build_query_as().fetch_one(conn).await?;
    Ok(row.0)
}

pub async fn search_events(
    conn: &mut PgConnection,
    filter: &EventFilter<'_>,
    limit: i64,
    offset: i64,
) -> sqlx::Result<Vec<EventRow>> {
    let mut qb = QueryBuilder::<Postgres>::new(format!(
        "SELECT {EVENT_COLUMNS}, d.label AS device_label FROM network_dns_events
         LEFT JOIN network_devices d ON d.id = network_dns_events.device_id"
    ));
    push_where(&mut qb, filter);
    qb.push(" ORDER BY network_dns_events.observed_at DESC, network_dns_events.id DESC LIMIT ");
    qb.push_bind(limit);
    qb.push(" OFFSET ");
    qb.push_bind(offset);
    qb.build_query_as::<EventRow>().fetch_all(conn).await
}

pub async fn count_since(
    conn: &mut PgConnection,
    household_id: Uuid,
    cutoff: DateTime<Utc>,
) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM network_dns_events WHERE household_id = $1 AND observed_at >= $2",
    )
    .bind(household_id)
    .bind(cutoff)
    .fetch_one(conn)
    .await
}

/// Oldest and newest retained lookup of the household or one device, independent of
/// the read window. Used to report shortened windows honestly.
pub async fn coverage(
    conn: &mut PgConnection,
    household_id: Uuid,
    device: Option<&DeviceScope>,
    cutoff: DateTime<Utc>,
) -> sqlx::Result<(Option<DateTime<Utc>>, Option<DateTime<Utc>>)> {
    let filter = EventFilter {
        household_id,
        domain: None,
        device,
        reason: None,
        allow: None,
        from: cutoff,
        // Ingest accepts clocks up to a minute ahead.
        to: Utc::now() + chrono::Duration::days(1),
    };
    let mut qb = QueryBuilder::<Postgres>::new(
        "SELECT min(at), max(at) FROM (SELECT observed_at AS at FROM network_dns_events",
    );
    push_where(&mut qb, &filter);
    // Without a device both ends come straight off the time index. With one that
    // walk would pass every other device's rows, so the subquery is kept whole.
    qb.push(if device.is_some() {
        " OFFSET 0) scoped"
    } else {
        ") scoped"
    });
    qb.build_query_as().fetch_one(conn).await
}

/// Latest server clock at which an authenticated batch was ingested for this
/// household. Server-owned, never worker-asserted.
pub async fn last_ingest_at(
    conn: &mut PgConnection,
    household_id: Uuid,
) -> sqlx::Result<Option<DateTime<Utc>>> {
    sqlx::query_scalar(
        "SELECT max(received_at) FROM network_dns_event_batches WHERE household_id = $1",
    )
    .bind(household_id)
    .fetch_one(conn)
    .await
}

/// Keyset cursor: `(observed_at, id)` strictly older than the last row.
pub async fn search_events_after(
    conn: &mut PgConnection,
    filter: &EventFilter<'_>,
    cursor_at: DateTime<Utc>,
    cursor_id: i64,
    limit: i64,
) -> sqlx::Result<Vec<EventRow>> {
    let mut qb = QueryBuilder::<Postgres>::new(format!(
        "SELECT {EVENT_COLUMNS}, d.label AS device_label FROM network_dns_events
         LEFT JOIN network_devices d ON d.id = network_dns_events.device_id"
    ));
    push_where(&mut qb, filter);
    qb.push(" AND (network_dns_events.observed_at < ");
    qb.push_bind(cursor_at);
    qb.push(" OR (network_dns_events.observed_at = ");
    qb.push_bind(cursor_at);
    qb.push(" AND network_dns_events.id < ");
    qb.push_bind(cursor_id);
    qb.push(")) ORDER BY network_dns_events.observed_at DESC, network_dns_events.id DESC LIMIT ");
    qb.push_bind(limit);
    qb.build_query_as::<EventRow>().fetch_all(conn).await
}

#[derive(Clone, Debug, FromRow, serde::Serialize)]
pub struct NameCount {
    pub name: String,
    pub count: i64,
}

#[derive(Clone, Debug, FromRow, serde::Serialize)]
pub struct DeviceCount {
    pub device_id: Uuid,
    pub count: i64,
}

#[derive(Clone, Debug, FromRow, serde::Serialize)]
pub struct BucketCount {
    pub bucket: DateTime<Utc>,
    pub count: i64,
    pub blocked: i64,
    /// Lookups whose policy decision was withheld; part of `count` only.
    #[serde(skip)]
    pub unknown: i64,
}

pub async fn top_domains(
    conn: &mut PgConnection,
    filter: &EventFilter<'_>,
) -> sqlx::Result<Vec<NameCount>> {
    let mut qb = QueryBuilder::<Postgres>::new(
        "SELECT name, COUNT(*)::bigint AS count FROM network_dns_events",
    );
    push_where(&mut qb, filter);
    qb.push(" GROUP BY name ORDER BY count DESC, name ASC LIMIT ");
    qb.push_bind(MAX_TOP_N as i64 + 1);
    qb.build_query_as::<NameCount>().fetch_all(conn).await
}

/// Most active devices, counting a lookup without a device id for the device that
/// holds its address, plus the number of lookups that match no device.
pub async fn top_devices(
    conn: &mut PgConnection,
    filter: &EventFilter<'_>,
    holders: &[AddressDevice],
) -> sqlx::Result<(Vec<DeviceCount>, i64)> {
    let mut qb = QueryBuilder::<Postgres>::new(
        "SELECT COALESCE(network_dns_events.device_id, holder.device_id) AS device_id, COUNT(*)::bigint AS count
         FROM network_dns_events LEFT JOIN unnest(",
    );
    qb.push_bind(
        holders
            .iter()
            .map(|h| h.address.clone())
            .collect::<Vec<_>>(),
    )
    .push(", ")
    .push_bind(holders.iter().map(|h| h.since).collect::<Vec<_>>())
    .push(", ")
    .push_bind(holders.iter().map(|h| h.device_id).collect::<Vec<_>>())
    .push(
        ") AS holder(address, since, device_id)
              ON network_dns_events.device_id IS NULL
             AND network_dns_events.client_addr = holder.address
             AND network_dns_events.observed_at >= holder.since",
    );
    push_where(&mut qb, filter);
    qb.push(" GROUP BY 1 ORDER BY 2 DESC, 1 ASC");
    let rows: Vec<(Option<Uuid>, i64)> = qb.build_query_as().fetch_all(conn).await?;
    let mut unknown = 0;
    let mut devices = Vec::new();
    for (device_id, count) in rows {
        match device_id {
            Some(device_id) => devices.push(DeviceCount { device_id, count }),
            None => unknown = count,
        }
    }
    Ok((devices, unknown))
}

/// Time series over fixed-width buckets from `origin`, with honest zeros for empty
/// buckets. Every bucket uses the same tenant/time/filter predicate as the total,
/// and a lookup at the very end of the window belongs to the last bucket.
pub async fn time_series(
    conn: &mut PgConnection,
    filter: &EventFilter<'_>,
    origin: DateTime<Utc>,
    bucket_seconds: i64,
    bucket_count: i64,
) -> sqlx::Result<Vec<BucketCount>> {
    // Buckets are matched by value, so use the precision the database keeps.
    let origin = DateTime::from_timestamp_micros(origin.timestamp_micros()).unwrap_or(origin);
    let at = |i: i64| origin + chrono::Duration::seconds(i * bucket_seconds);
    let mut qb = QueryBuilder::<Postgres>::new("SELECT LEAST(date_bin(make_interval(secs => ");
    qb.push_bind(bucket_seconds as f64)
        .push("), observed_at, ")
        .push_bind(origin)
        .push("), ")
        .push_bind(at(bucket_count - 1))
        .push(
            ") AS bucket, COUNT(*)::bigint AS count,
               COUNT(*) FILTER (WHERE NOT allow)::bigint AS blocked,
               COUNT(*) FILTER (WHERE allow IS NULL)::bigint AS unknown
             FROM network_dns_events",
        );
    push_where(&mut qb, filter);
    qb.push(" GROUP BY 1");
    let mut found: HashMap<DateTime<Utc>, BucketCount> = qb
        .build_query_as::<BucketCount>()
        .fetch_all(conn)
        .await?
        .into_iter()
        .map(|row| (row.bucket, row))
        .collect();
    Ok((0..bucket_count)
        .map(|i| {
            found.remove(&at(i)).unwrap_or(BucketCount {
                bucket: at(i),
                count: 0,
                blocked: 0,
                unknown: 0,
            })
        })
        .collect())
}
