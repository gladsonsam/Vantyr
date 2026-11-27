//! Durable observations, never a proof that every request was visible. The
//! worker's reported person/context are deliberately not upgraded to server
//! verified identity. Ingest and reads share the household transaction lock.

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{PgPool, Postgres, QueryBuilder};
use uuid::Uuid;

use super::proxy_events_db::{self as events_db, Filter};
use super::proxy_events_dto::{self as dto, EventBatchBody, EventQueryParams, StatsQueryParams};

use super::{authz, db, dns_events_db, gateway_auth, gateway_db, gateway_service};
use crate::error::{ApiError, ApiResult};

/// Bounded idle-household sweep. Reads and writes enforce privacy immediately;
/// each background tick removes at most 5,000 expired rows and 1,000 receipts.
/// The latest saved household setting may shorten, but never extend, a row's
/// original expiry. This uses no worker-controlled retention value.
pub async fn prune_proxy_events(pool: &PgPool) -> anyhow::Result<u64> {
    let mut events = QueryBuilder::<Postgres>::new(
        r"
        DELETE FROM network_proxy_events WHERE id IN (
          SELECT e.id FROM network_proxy_events e
          LEFT JOIN LATERAL (SELECT body FROM network_policies p
            WHERE p.household_id=e.household_id ORDER BY revision DESC LIMIT 1) p ON true
          WHERE e.expires_at <= NOW() OR e.observed_at <= NOW() -
            make_interval(secs => (",
    );
    events_db::push_retention(&mut events);
    events.push(")::double precision) ORDER BY e.expires_at,e.id LIMIT 5000)");
    let events = events.build().execute(pool).await?.rows_affected();
    let mut batches = QueryBuilder::<Postgres>::new(
        r"
        DELETE FROM network_proxy_event_batches WHERE (household_id,gateway_id,batch_id) IN (
          SELECT b.household_id,b.gateway_id,b.batch_id FROM network_proxy_event_batches b
          LEFT JOIN LATERAL (SELECT body FROM network_policies p
            WHERE p.household_id=b.household_id ORDER BY revision DESC LIMIT 1) p ON true
          WHERE b.expires_at <= NOW() OR b.received_at <= NOW() -
            make_interval(secs => (",
    );
    events_db::push_retention(&mut batches);
    batches.push(")::double precision) ORDER BY b.expires_at,b.batch_id LIMIT 1000)");
    let batches = batches.build().execute(pool).await?.rows_affected();
    Ok(events + batches)
}

fn unauthorized() -> ApiError {
    ApiError::status(StatusCode::UNAUTHORIZED, "invalid gateway credential")
}

#[derive(Serialize)]
pub struct IngestOutcome {
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub batch_id: Uuid,
    pub worker_instance_id: Uuid,
    pub reported_dropped_events: u64,
    pub event_count: usize,
    pub inserted: usize,
    pub duplicates: usize,
    pub replayed: bool,
    pub history_complete: bool,
}

pub async fn ingest(
    pool: &PgPool,
    bearer: Option<&str>,
    body: EventBatchBody,
    now: DateTime<Utc>,
) -> ApiResult<IngestOutcome> {
    if body.audience != gateway_auth::AUDIENCE
        || body.command != gateway_auth::COMMAND_REPORT_PROXY_EVENTS
        || body.kind != "proxy"
    {
        return Err(unauthorized());
    }
    let (events, digest) = dto::validate_batch(&body, now)?;
    let mut tx = pool.begin().await?;
    if !gateway_db::lock_household_and_gateway(&mut tx, body.household_id, body.gateway_id).await? {
        return Err(unauthorized());
    }
    let worker = gateway_service::authorize_worker_on_conn(
        &mut tx,
        bearer,
        body.household_id,
        body.gateway_id,
        "proxy",
        gateway_auth::COMMAND_REPORT_PROXY_EVENTS,
        now,
    )
    .await?;
    let secs = events_db::retention_secs(&mut tx, worker.household_id).await?;
    events_db::prune(&mut tx, worker.household_id, now, secs).await?;
    let prior = events_db::receipt(
        &mut tx,
        worker.household_id,
        worker.gateway_id,
        body.batch_id,
    )
    .await?;
    let replayed = prior.is_some();
    let inserted = if let Some(prior) = prior {
        if prior.body_sha256 != digest {
            return Err(ApiError::conflict(
                "batch_id already has a different payload",
            ));
        }
        if prior.event_count != events.len() as i32 {
            return Err(ApiError::conflict("batch receipt count disagrees"));
        }
        0
    } else {
        let mut inserted = 0;
        for (event, raw) in events.iter().zip(&body.events) {
            if event.observed_at <= now - chrono::Duration::seconds(secs) {
                return Err(ApiError::bad_request("event exceeds household retention"));
            }
            // This UUID is reported process provenance, not authenticated
            // process identity. It cannot change for a retained event id, but
            // a credential holder can choose it for a new event.
            let event_digest = dto::event_digest(raw)?;
            let binding = format!("{}:{event_digest}", body.worker_instance_id);
            let event_digest = crate::auth::secrets::sha256_hex_bytes(binding.as_bytes());
            if let Some(prior) = events_db::event_digest(
                &mut tx,
                worker.household_id,
                worker.gateway_id,
                event.event_id,
            )
            .await?
            {
                if prior != event_digest {
                    return Err(ApiError::conflict(
                        "event_id already has a different payload",
                    ));
                }
                continue;
            }
            if !dns_events_db::device_in_household(&mut tx, worker.household_id, event.device_id)
                .await?
            {
                return Err(ApiError::bad_request(
                    "device is not assigned in this household",
                ));
            }
            if let Some(person) = event.reported_person_id {
                if !events_db::person_in_household(&mut tx, worker.household_id, person).await? {
                    return Err(ApiError::bad_request("person is not in this household"));
                }
            }
            events_db::insert_event(
                &mut tx,
                worker.household_id,
                worker.gateway_id,
                body.worker_instance_id,
                event,
                &event_digest,
                now,
                event.observed_at + chrono::Duration::seconds(secs),
            )
            .await?;
            inserted += 1;
        }
        events_db::insert_receipt(
            &mut tx,
            worker.household_id,
            worker.gateway_id,
            body.batch_id,
            &digest,
            events.len() as i32,
            inserted as i32,
            now,
            now + chrono::Duration::seconds(secs),
        )
        .await?;
        events_db::prune(&mut tx, worker.household_id, now, secs).await?;
        inserted
    };
    gateway_db::mark_credential_used(&mut tx, worker.id).await?;
    tx.commit().await?;
    Ok(IngestOutcome {
        household_id: worker.household_id,
        gateway_id: worker.gateway_id,
        batch_id: body.batch_id,
        worker_instance_id: body.worker_instance_id,
        reported_dropped_events: body.dropped_events,
        event_count: events.len(),
        inserted,
        duplicates: events.len() - inserted,
        replayed,
        history_complete: false,
    })
}

fn parse_id(value: Option<&str>) -> ApiResult<Option<Uuid>> {
    if value.is_some_and(|raw| raw.len() > 36) {
        return Err(ApiError::bad_request("filter identifier exceeds limit"));
    }
    value
        .map(|raw| {
            Uuid::parse_str(raw).map_err(|_| ApiError::bad_request("invalid filter identifier"))
        })
        .transpose()
}

fn parse_time(value: Option<&str>, default: DateTime<Utc>) -> ApiResult<DateTime<Utc>> {
    match value {
        None => Ok(default),
        Some(raw) if raw.len() <= 40 => DateTime::parse_from_rfc3339(raw)
            .map(|v| v.with_timezone(&Utc))
            .map_err(|_| ApiError::bad_request("invalid time bound")),
        Some(_) => Err(ApiError::bad_request("time bound exceeds limit")),
    }
}

fn filter(
    hid: Uuid,
    params: &EventQueryParams,
    now: DateTime<Utc>,
    secs: i64,
) -> ApiResult<Filter> {
    let device_id = parse_id(params.device_id.as_deref())?;
    let person_id = parse_id(params.person_id.as_deref())?;
    let from = parse_time(
        params.from.as_deref(),
        now - chrono::Duration::seconds(secs),
    )?;
    let to = parse_time(params.to.as_deref(), now)?;
    if from > to || to > now || from < now - chrono::Duration::days(30) {
        return Err(ApiError::bad_request("invalid time window"));
    }
    let limit = match params.limit.as_deref() {
        None => 50,
        Some(raw) if raw.len() <= 3 => raw
            .parse::<u32>()
            .ok()
            .filter(|v| (1..=dto::MAX_PAGE_LIMIT).contains(v))
            .ok_or_else(|| ApiError::bad_request("invalid limit"))?,
        Some(_) => return Err(ApiError::bad_request("invalid limit")),
    };
    // Cursor is a bounded positive immutable row id, always scoped again by
    // household AND every filter. It confers no access to another household.
    let before_id = match params.cursor.as_deref() {
        None => i64::MAX,
        Some(raw) if raw.len() <= 19 => raw
            .parse::<i64>()
            .ok()
            .filter(|v| *v > 0)
            .ok_or_else(|| ApiError::bad_request("invalid cursor"))?,
        Some(_) => return Err(ApiError::bad_request("invalid cursor")),
    };
    Ok(Filter {
        household_id: hid,
        device_id,
        person_id,
        from,
        to,
        before_id,
        limit: i64::from(limit) + 1,
    })
}

#[derive(Serialize)]
pub struct SearchOutcome {
    pub events: Vec<events_db::EventRow>,
    pub next_cursor: Option<String>,
    pub retention_secs: i64,
    pub retained_event_cap: usize,
    pub history_complete: bool,
    pub identity_provenance: &'static str,
}

pub async fn search(
    pool: &PgPool,
    hid: Uuid,
    actor: Uuid,
    params: &EventQueryParams,
    now: DateTime<Utc>,
) -> ApiResult<SearchOutcome> {
    let mut tx = pool.begin().await?;
    db::lock_household(&mut tx, hid).await?;
    let admin = authz::has_grant_on_conn(&mut tx, actor, hid, authz::NetworkGrant::Admin).await?;
    let events = authz::has_grant_on_conn(&mut tx, actor, hid, authz::NetworkGrant::Events).await?;
    if !admin && !events {
        return Err(ApiError::forbidden());
    }
    let secs = events_db::retention_secs(&mut tx, hid).await?;
    let f = filter(hid, params, now, secs)?;
    events_db::prune(&mut tx, hid, now, secs).await?;
    let mut rows = events_db::search(&mut tx, &f).await?;
    let limit = (f.limit - 1) as usize;
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next_cursor = if more {
        rows.last().map(|row| row.id.to_string())
    } else {
        None
    };
    tx.commit().await?;
    Ok(SearchOutcome {
        events: rows,
        next_cursor,
        retention_secs: secs,
        retained_event_cap: 5000,
        history_complete: false,
        identity_provenance: "worker_reported_not_server_verified",
    })
}

#[derive(Serialize)]
pub struct StatsOutcome {
    pub counts: events_db::Counts,
    pub retention_secs: i64,
    pub history_complete: bool,
    pub identity_provenance: &'static str,
}

pub async fn stats(
    pool: &PgPool,
    hid: Uuid,
    actor: Uuid,
    params: &StatsQueryParams,
    now: DateTime<Utc>,
) -> ApiResult<StatsOutcome> {
    let query = EventQueryParams {
        device_id: params.device_id.clone(),
        person_id: params.person_id.clone(),
        from: params.from.clone(),
        to: params.to.clone(),
        limit: None,
        cursor: None,
    };
    let mut tx = pool.begin().await?;
    db::lock_household(&mut tx, hid).await?;
    let admin = authz::has_grant_on_conn(&mut tx, actor, hid, authz::NetworkGrant::Admin).await?;
    let events = authz::has_grant_on_conn(&mut tx, actor, hid, authz::NetworkGrant::Events).await?;
    if !admin && !events {
        return Err(ApiError::forbidden());
    }
    let secs = events_db::retention_secs(&mut tx, hid).await?;
    let f = filter(hid, &query, now, secs)?;
    events_db::prune(&mut tx, hid, now, secs).await?;
    let counts = events_db::stats(&mut tx, &f).await?;
    tx.commit().await?;
    Ok(StatsOutcome {
        counts,
        retention_secs: secs,
        history_complete: false,
        identity_provenance: "worker_reported_not_server_verified",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn params() -> EventQueryParams {
        EventQueryParams {
            device_id: None,
            person_id: None,
            from: None,
            to: None,
            limit: None,
            cursor: None,
        }
    }
    #[test]
    fn cursor_limit_and_time_windows_are_bounded() {
        let now = Utc::now();
        for cursor in ["0", "-1", "9223372036854775808", "not-a-cursor"] {
            let mut query = params();
            query.cursor = Some(cursor.into());
            assert!(filter(Uuid::new_v4(), &query, now, 604800).is_err());
        }
        for limit in ["0", "201", "10000000", "-1"] {
            let mut query = params();
            query.limit = Some(limit.into());
            assert!(filter(Uuid::new_v4(), &query, now, 604800).is_err());
        }
        let mut query = params();
        query.from = Some((now - chrono::Duration::days(31)).to_rfc3339());
        assert!(filter(Uuid::new_v4(), &query, now, 604800).is_err());
        let mut query = params();
        query.to = Some((now + chrono::Duration::days(1)).to_rfc3339());
        assert!(filter(Uuid::new_v4(), &query, now, 604800).is_err());
    }
    #[test]
    fn filters_always_retain_requested_household_scope() {
        let hid = Uuid::new_v4();
        let did = Uuid::new_v4();
        let pid = Uuid::new_v4();
        let mut query = params();
        query.device_id = Some(did.to_string());
        query.person_id = Some(pid.to_string());
        query.cursor = Some("99".into());
        let f = filter(hid, &query, Utc::now(), 604800).unwrap();
        assert_eq!(f.household_id, hid);
        assert_eq!(f.device_id, Some(did));
        assert_eq!(f.person_id, Some(pid));
        assert_eq!(f.before_id, 99);
        assert!(parse_id(Some(&"a".repeat(1000))).is_err());
    }
}
