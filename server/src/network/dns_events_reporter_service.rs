//! Logic for the events-only DNS reporter observation. Auth, validation and
//! freshness labelling live here; SQL lives in `dns_events_reporter_db`.
//!
//! A reporter status is an observation of the worker's own queue health. It is
//! not a heartbeat, probe, online/offline claim, coverage proof or enforcement
//! signal. `last_reporter_report_at` is server-clock receipt and stays distinct
//! from event activity `last_ingest_at` and from worker-owned clocks.

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};

use super::dns_events_reporter_db as db;
use super::dns_events_reporter_dto::{
    validate, ReporterAck, ReporterCounters, ReporterStatusBody, ReporterView, ReportersView,
    ValidReporterStatus, COUNTER_MAX, MAX_OBSERVATION_AGE, MAX_REPORTERS, STALE_AFTER_SECONDS,
};
use super::{dns_endpoint_service, gateway_auth, gateway_db, gateway_service};

fn worker_auth_error() -> ApiError {
    ApiError::status(StatusCode::UNAUTHORIZED, "invalid gateway credential")
}

/// Accept one reporter observation under the household lock. The exact
/// authenticated credential is recorded as provenance so a stale report can
/// never be presented as current after rotation, revocation, expiry or scope
/// loss. The server clock, not the worker clock, timestamps receipt.
pub async fn ingest_status(
    pool: &PgPool,
    bearer: Option<&str>,
    body: ReporterStatusBody,
    now: DateTime<Utc>,
) -> ApiResult<ReporterAck> {
    let status = validate(&body, now)?;
    let mut tx = pool.begin().await?;
    if !gateway_db::lock_household_and_gateway(&mut tx, status.household_id, status.gateway_id)
        .await?
    {
        return Err(worker_auth_error());
    }
    let worker = gateway_service::authorize_worker_on_conn(
        &mut tx,
        bearer,
        status.household_id,
        status.gateway_id,
        "dns",
        gateway_auth::COMMAND_REPORT_DNS_EVENTS,
        now,
    )
    .await?;
    if worker.household_id != status.household_id || worker.gateway_id != status.gateway_id {
        return Err(worker_auth_error());
    }
    let credential_expiry =
        db::credential_expiry_on_conn(&mut tx, worker.household_id, worker.gateway_id, worker.id)
            .await?
            .filter(|expiry| *expiry > now)
            .ok_or_else(worker_auth_error)?;
    let latest = db::latest_on_conn(&mut tx, worker.household_id, worker.gateway_id).await?;

    // All waits are behind us. One final database clock decides whether any
    // authority is still live and whether the observation is still fresh.
    let final_now = dns_endpoint_service::fresh_clock(&mut tx, now).await?;
    if status.observed_at < final_now - MAX_OBSERVATION_AGE
        || status.observed_at > final_now + gateway_auth::MAX_FUTURE_SKEW
    {
        return Err(ApiError::conflict(
            "observation became stale after lock waits",
        ));
    }
    if let Some(accepted) = status.last_accepted_at {
        if accepted > status.observed_at + gateway_auth::MAX_FUTURE_SKEW {
            return Err(ApiError::bad_request(
                "last_accepted_at is after observed_at",
            ));
        }
    }
    if credential_expiry <= final_now {
        return Err(ApiError::conflict(
            "worker credential expired during report",
        ));
    }

    // A single latest row suffices: advancement is strictly ordered by the
    // worker clock, so a duplicate or a stale report never freshens the row.
    let mut advance = true;
    if let Some(row) = latest.as_ref() {
        if row.boot_id == status.boot_id {
            if status.observed_at <= row.observed_at {
                advance = false;
            } else if !non_decreasing(row, &status) {
                return Err(ApiError::bad_request(
                    "counters decreased within the same boot",
                ));
            } else if row.counters_saturated && !status.counters_saturated && any_capped(&status) {
                return Err(ApiError::bad_request(
                    "counters_saturated became false while a counter is at the cap",
                ));
            }
        } else {
            // New boot: an explicitly newer observation by the current
            // credential may reset counters. A late old boot cannot replace a
            // newer watermark, and a still-live different credential cannot
            // silently take over; only a revoked/expired predecessor yields.
            if status.observed_at <= row.observed_at {
                advance = false;
            } else if row.credential_id != worker.id {
                // A Some(expiry) in the past is NOT live: the helper returns
                // an unrevoked credential's raw expiry, so compare it against
                // the final database clock before refusing replacement.
                let predecessor_expiry = db::credential_expiry_on_conn(
                    &mut tx,
                    worker.household_id,
                    worker.gateway_id,
                    row.credential_id,
                )
                .await?;
                let predecessor_live = blocks_replacement(predecessor_expiry, final_now);
                if predecessor_live {
                    return Err(ApiError::conflict(
                        "a still-live credential cannot be silently replaced",
                    ));
                }
            }
        }
    }
    if advance {
        db::upsert(
            &mut tx,
            worker.household_id,
            worker.gateway_id,
            worker.id,
            &status,
            final_now,
        )
        .await?;
        gateway_db::mark_credential_used(&mut tx, worker.id).await?;
    }
    // A duplicate/stale report is acknowledged idempotently: no new receipt,
    // no freshness advance and no novel credential usage is recorded.
    tx.commit().await?;
    Ok(ReporterAck {
        ok: true,
        household_id: worker.household_id,
        gateway_id: worker.gateway_id,
        boot_id: status.boot_id,
    })
}

/// Only an unrevoked, unexpired predecessor blocks a credential change. A
/// stored expiry in the past (or a revoked credential) is NOT live and may be
/// replaced; a still-live different credential is refused.
fn blocks_replacement(expiry: Option<DateTime<Utc>>, final_now: DateTime<Utc>) -> bool {
    expiry.is_some_and(|at| at > final_now)
}

fn non_decreasing(row: &db::LatestReporterRow, status: &ValidReporterStatus) -> bool {
    status.emitted >= row.emitted
        && status.sent >= row.sent
        && status.acked >= row.acked
        && status.rejected >= row.rejected
        && status.dropped_retry >= row.dropped_retry
        && status.lost_queue >= row.lost_queue
        && status.invalid >= row.invalid
}

fn any_capped(status: &ValidReporterStatus) -> bool {
    [
        status.emitted,
        status.sent,
        status.acked,
        status.rejected,
        status.dropped_retry,
        status.lost_queue,
        status.invalid,
    ]
    .iter()
    .any(|value| *value >= COUNTER_MAX as i64)
}

fn counter(value: i64) -> u32 {
    // The database CHECK bounds every counter to U31; the fallback is only a
    // guard against a corrupt row and never a fabricated observation.
    u32::try_from(value).unwrap_or(0)
}

/// Bounded list of current DNS gateways with their latest reporter observation.
/// A missing or provenance-invalid report is UNKNOWN / NOT CONNECTED: there is
/// no `connected` field, and a stale report is not an offline claim.
pub async fn reporters_view(
    pool: &PgPool,
    household_id: Uuid,
    now: DateTime<Utc>,
) -> ApiResult<ReportersView> {
    let rows = db::list_current(pool, household_id, now, MAX_REPORTERS as i64 + 1).await?;
    let truncated = rows.len() > MAX_REPORTERS;
    let reporters = rows
        .into_iter()
        .take(MAX_REPORTERS)
        .map(|row| {
            let age_seconds = row.received_at.map(|at| (now - at).num_seconds().max(0));
            let stale = age_seconds
                .map(|age| age > STALE_AFTER_SECONDS)
                .unwrap_or(false);
            ReporterView {
                gateway_id: row.gateway_id,
                boot_id: row.boot_id,
                observed_at: row.observed_at,
                last_accepted_at: row.last_accepted_at,
                last_reporter_report_at: row.received_at,
                report_present: row.report_present,
                age_seconds,
                stale,
                counters: ReporterCounters {
                    emitted: counter(row.emitted),
                    sent: counter(row.sent),
                    acked: counter(row.acked),
                    rejected: counter(row.rejected),
                    dropped_retry: counter(row.dropped_retry),
                    lost_queue: counter(row.lost_queue),
                    invalid: counter(row.invalid),
                },
                counters_saturated: row.counters_saturated,
                prior_run_losses_unknown: row.prior_run_losses_unknown,
            }
        })
        .collect();
    Ok(ReportersView {
        server_as_of: now,
        stale_after_seconds: STALE_AFTER_SECONDS,
        reporters,
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_predecessor_allows_replacement_but_live_one_blocks() {
        let now = Utc::now();
        assert!(!blocks_replacement(None, now));
        assert!(!blocks_replacement(
            Some(now - chrono::Duration::seconds(1)),
            now
        ));
        assert!(blocks_replacement(
            Some(now + chrono::Duration::seconds(1)),
            now
        ));
    }
}
