//! Closed, bounded DTOs for the events-only DNS reporter observation.
//!
//! This is a REPORTER OBSERVATION of the worker's own EventQueue health, not a
//! gateway heartbeat, probe, online claim, coverage proof or enforcement
//! signal. It carries no qname, client IP, policy digest, config version,
//! free text or person identity. All clocks from the worker are observations;
//! only `received_at` is a server-owned clock.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};

use super::gateway_auth;

/// Small dedicated body cap; the status body is a handful of counters.
pub const MAX_REQUEST_BYTES: usize = 16 * 1024;
/// Every counter is U31 on the wire, in the database and in the read DTO.
pub const COUNTER_MAX: u32 = 2_147_483_647;
/// Freshness label only. Never an offline or probe claim.
pub const STALE_AFTER_SECONDS: i64 = 120;
/// Hard read cap; an extra row is fetched so truncation can be reported.
pub const MAX_REPORTERS: usize = 128;
/// Worker clocks are observation windows, not authentication.
pub const MAX_OBSERVATION_AGE: chrono::Duration = chrono::Duration::days(30);

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReporterStatusBody {
    pub audience: String,
    pub command: String,
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub kind: String,
    /// Fresh UUID generated per worker start. A restart is a new boot.
    pub boot_id: Uuid,
    /// Worker clock at emission. Never used to authenticate anything.
    pub observed_at: DateTime<Utc>,
    /// Worker clock at the last accepted event-batch ack; null until one exists.
    pub last_accepted_at: Option<DateTime<Utc>>,
    pub emitted: u32,
    pub sent: u32,
    pub acked: u32,
    pub rejected: u32,
    pub dropped_retry: u32,
    pub lost_queue: u32,
    pub invalid: u32,
    /// True when any producer counter hit its U31 cap and saturated.
    #[serde(default)]
    pub counters_saturated: bool,
    /// Prior-run loss history is always unknown; false is never accepted.
    #[serde(default = "prior_losses_unknown")]
    pub prior_run_losses_unknown: bool,
}

fn prior_losses_unknown() -> bool {
    true
}

/// Server-owned copy of an accepted body. No raw request text is retained.
#[derive(Clone, Debug)]
pub struct ValidReporterStatus {
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub boot_id: Uuid,
    pub observed_at: DateTime<Utc>,
    pub last_accepted_at: Option<DateTime<Utc>>,
    pub emitted: i64,
    pub sent: i64,
    pub acked: i64,
    pub rejected: i64,
    pub dropped_retry: i64,
    pub lost_queue: i64,
    pub invalid: i64,
    pub counters_saturated: bool,
    pub prior_run_losses_unknown: bool,
}

fn counter(value: u32, field: &'static str) -> ApiResult<i64> {
    if value > COUNTER_MAX {
        return Err(ApiError::bad_request(field));
    }
    Ok(value as i64)
}

/// Validate the closed body before any database work. Bounds only: no secret,
/// identity, qname, IP, policy or free-text field exists to sanitise.
pub fn validate(body: &ReporterStatusBody, now: DateTime<Utc>) -> ApiResult<ValidReporterStatus> {
    let reject = || {
        ApiError::status(
            axum::http::StatusCode::UNAUTHORIZED,
            "invalid gateway credential",
        )
    };
    if body.audience != gateway_auth::AUDIENCE
        || body.command != gateway_auth::COMMAND_REPORT_DNS_EVENTS
    {
        return Err(reject());
    }
    if super::gateway_dto::normalize_kind(&body.kind).map_err(|_| reject())? != "dns" {
        return Err(reject());
    }
    if body.observed_at > now + gateway_auth::MAX_FUTURE_SKEW
        || body.observed_at < now - MAX_OBSERVATION_AGE
    {
        return Err(ApiError::bad_request(
            "observed_at is outside the accepted window",
        ));
    }
    if let Some(accepted) = body.last_accepted_at {
        if accepted > body.observed_at + gateway_auth::MAX_FUTURE_SKEW {
            return Err(ApiError::bad_request(
                "last_accepted_at is after observed_at",
            ));
        }
    }
    if !body.prior_run_losses_unknown {
        return Err(ApiError::bad_request(
            "prior_run_losses_unknown must be true",
        ));
    }
    Ok(ValidReporterStatus {
        household_id: body.household_id,
        gateway_id: body.gateway_id,
        boot_id: body.boot_id,
        observed_at: body.observed_at,
        last_accepted_at: body.last_accepted_at,
        emitted: counter(body.emitted, "emitted exceeds the U31 cap")?,
        sent: counter(body.sent, "sent exceeds the U31 cap")?,
        acked: counter(body.acked, "acked exceeds the U31 cap")?,
        rejected: counter(body.rejected, "rejected exceeds the U31 cap")?,
        dropped_retry: counter(body.dropped_retry, "dropped_retry exceeds the U31 cap")?,
        lost_queue: counter(body.lost_queue, "lost_queue exceeds the U31 cap")?,
        invalid: counter(body.invalid, "invalid exceeds the U31 cap")?,
        counters_saturated: body.counters_saturated,
        prior_run_losses_unknown: true,
    })
}

/// Bounded acknowledgement. The worker verifies all three identities and ok.
#[derive(Clone, Debug, Serialize)]
pub struct ReporterAck {
    pub ok: bool,
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub boot_id: Uuid,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct ReporterCounters {
    pub emitted: u32,
    pub sent: u32,
    pub acked: u32,
    pub rejected: u32,
    pub dropped_retry: u32,
    pub lost_queue: u32,
    pub invalid: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct ReporterView {
    pub gateway_id: Uuid,
    /// Null when no current provenance-valid report exists.
    pub boot_id: Option<Uuid>,
    pub observed_at: Option<DateTime<Utc>>,
    pub last_accepted_at: Option<DateTime<Utc>>,
    /// Server clock at authenticated receipt; never an online/heartbeat claim.
    pub last_reporter_report_at: Option<DateTime<Utc>>,
    /// A current provenance-valid report exists. No `connected` field exists.
    pub report_present: bool,
    /// Real arithmetic against `server_as_of`; null when no report.
    pub age_seconds: Option<i64>,
    /// A freshness label only, never offline/probe/enforcement.
    pub stale: bool,
    pub counters: ReporterCounters,
    pub counters_saturated: bool,
    pub prior_run_losses_unknown: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct ReportersView {
    pub server_as_of: DateTime<Utc>,
    pub stale_after_seconds: i64,
    pub reporters: Vec<ReporterView>,
    pub truncated: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn status() -> serde_json::Value {
        json!({
            "audience": "vantyr-gateway-worker",
            "command": "report_dns_events",
            "household_id": "00000000-0000-0000-0000-000000000001",
            "gateway_id": "00000000-0000-0000-0000-000000000002",
            "kind": "dns",
            "boot_id": "00000000-0000-0000-0000-000000000003",
            "observed_at": Utc::now().to_rfc3339(),
            "last_accepted_at": null,
            "emitted": 1,
            "sent": 1,
            "acked": 1,
            "rejected": 0,
            "dropped_retry": 0,
            "lost_queue": 0,
            "invalid": 0,
            "counters_saturated": false,
            "prior_run_losses_unknown": true
        })
    }

    #[test]
    fn counters_are_u31_and_prior_losses_never_false() {
        let now = Utc::now();
        let valid: ReporterStatusBody = serde_json::from_value(status()).unwrap();
        assert!(validate(&valid, now).is_ok());
        let mut over = status();
        over["emitted"] = json!(2_147_483_648u64);
        let over: ReporterStatusBody = serde_json::from_value(over).unwrap();
        assert!(validate(&over, now).is_err());
        let mut losses = status();
        losses["prior_run_losses_unknown"] = json!(false);
        let losses: ReporterStatusBody = serde_json::from_value(losses).unwrap();
        assert!(validate(&losses, now).is_err());
    }
}
