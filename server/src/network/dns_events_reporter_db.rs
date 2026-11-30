//! SQL for the latest events-only reporter observation. No history, no
//! person, no qname, no client IP and no policy material is ever stored.
//! Validation, auth and freshness labels live in the service module.

use chrono::{DateTime, Utc};
use sqlx::{FromRow, PgConnection, PgPool};
use uuid::Uuid;

use super::dns_events_reporter_dto::ValidReporterStatus;

#[derive(Clone, Debug, FromRow)]
pub struct ReporterRow {
    pub gateway_id: Uuid,
    // Every report-derived column is NULL when no current, provenance-valid
    // credential backs the row. Counters fall back to zero, never to an old
    // value that could be read as a current report.
    pub boot_id: Option<Uuid>,
    pub observed_at: Option<DateTime<Utc>>,
    pub last_accepted_at: Option<DateTime<Utc>>,
    pub received_at: Option<DateTime<Utc>>,
    pub emitted: i64,
    pub sent: i64,
    pub acked: i64,
    pub rejected: i64,
    pub dropped_retry: i64,
    pub lost_queue: i64,
    pub invalid: i64,
    pub counters_saturated: bool,
    pub prior_run_losses_unknown: bool,
    pub report_present: bool,
}

#[allow(clippy::too_many_arguments)]
pub async fn upsert(
    conn: &mut PgConnection,
    household_id: Uuid,
    gateway_id: Uuid,
    credential_id: Uuid,
    status: &ValidReporterStatus,
    received_at: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query(
        r"
        INSERT INTO network_dns_reporter_reports (
            household_id, gateway_id, credential_id, kind, boot_id, observed_at,
            last_accepted_at, received_at, emitted, sent, acked, rejected,
            dropped_retry, lost_queue, invalid, counters_saturated,
            prior_run_losses_unknown
        ) VALUES (
            $1, $2, $3, 'dns', $4, $5, $6, $7, $8, $9, $10, $11, $12, $13,
            $14, $15, $16
        )
        ON CONFLICT (household_id, gateway_id) DO UPDATE SET
            credential_id = EXCLUDED.credential_id,
            boot_id = EXCLUDED.boot_id,
            observed_at = EXCLUDED.observed_at,
            last_accepted_at = EXCLUDED.last_accepted_at,
            received_at = EXCLUDED.received_at,
            emitted = EXCLUDED.emitted,
            sent = EXCLUDED.sent,
            acked = EXCLUDED.acked,
            rejected = EXCLUDED.rejected,
            dropped_retry = EXCLUDED.dropped_retry,
            lost_queue = EXCLUDED.lost_queue,
            invalid = EXCLUDED.invalid,
            counters_saturated = EXCLUDED.counters_saturated,
            prior_run_losses_unknown = EXCLUDED.prior_run_losses_unknown
        ",
    )
    .bind(household_id)
    .bind(gateway_id)
    .bind(credential_id)
    .bind(status.boot_id)
    .bind(status.observed_at)
    .bind(status.last_accepted_at)
    .bind(received_at)
    .bind(status.emitted)
    .bind(status.sent)
    .bind(status.acked)
    .bind(status.rejected)
    .bind(status.dropped_retry)
    .bind(status.lost_queue)
    .bind(status.invalid)
    .bind(status.counters_saturated)
    .bind(status.prior_run_losses_unknown)
    .execute(conn)
    .await?;
    Ok(())
}

#[derive(Clone, Debug, FromRow)]
pub struct LatestReporterRow {
    pub credential_id: Uuid,
    pub boot_id: Uuid,
    pub observed_at: DateTime<Utc>,
    pub received_at: DateTime<Utc>,
    pub emitted: i64,
    pub sent: i64,
    pub acked: i64,
    pub rejected: i64,
    pub dropped_retry: i64,
    pub lost_queue: i64,
    pub invalid: i64,
    pub counters_saturated: bool,
}

/// Latest row under the held household -> gateway lock. The caller decides
/// whether an arriving observation may advance this watermark.
pub async fn latest_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    gateway_id: Uuid,
) -> sqlx::Result<Option<LatestReporterRow>> {
    sqlx::query_as::<_, LatestReporterRow>(
        r"
        SELECT credential_id, boot_id, observed_at, received_at, emitted, sent,
               acked, rejected, dropped_retry, lost_queue, invalid,
               counters_saturated
        FROM network_dns_reporter_reports
        WHERE household_id = $1 AND gateway_id = $2
        ",
    )
    .bind(household_id)
    .bind(gateway_id)
    .fetch_optional(conn)
    .await
}

/// Scoped credential expiry under the held h -> g lock. The shared worker auth
/// helper validates the secret/scope but does not return expiry; this row read
/// supplies it for the final recheck, exactly like the endpoint report path.
/// A different credential that is still live cannot silently take over a
/// latest row; only a revoked/expired predecessor may be replaced.
pub async fn credential_expiry_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    gateway_id: Uuid,
    credential_id: Uuid,
) -> sqlx::Result<Option<DateTime<Utc>>> {
    sqlx::query_scalar::<_, DateTime<Utc>>(
        r"
        SELECT c.expires_at FROM network_gateway_credentials c
        JOIN network_gateways g ON g.id = c.gateway_id AND g.household_id = c.household_id
        WHERE c.id = $1 AND c.household_id = $2 AND c.gateway_id = $3 AND c.kind = 'dns'
          AND c.audience = 'vantyr-gateway-worker' AND c.revoked_at IS NULL
          AND c.allowed_commands @> ARRAY['report_dns_events']::text[]
          AND g.kind = 'dns' AND g.enabled AND g.revoked_at IS NULL
        FOR SHARE OF c
        ",
    )
    .bind(credential_id)
    .bind(household_id)
    .bind(gateway_id)
    .fetch_optional(conn)
    .await
}

/// One bounded page of current DNS gateways with their latest provenance-valid
/// reporter observation. A gateway whose credential was rotated, revoked,
/// expired or lost the scope yields no report fields at all: an old row can
/// never claim to be current. `as_of` is the server clock from the read.
pub async fn list_current(
    pool: &PgPool,
    household_id: Uuid,
    as_of: DateTime<Utc>,
    limit: i64,
) -> sqlx::Result<Vec<ReporterRow>> {
    sqlx::query_as::<_, ReporterRow>(
        r"
        SELECT g.id AS gateway_id,
               CASE WHEN c.id IS NOT NULL THEN r.boot_id ELSE NULL END AS boot_id,
               CASE WHEN c.id IS NOT NULL THEN r.observed_at ELSE NULL END AS observed_at,
               CASE WHEN c.id IS NOT NULL THEN r.last_accepted_at ELSE NULL END AS last_accepted_at,
               CASE WHEN c.id IS NOT NULL THEN r.received_at ELSE NULL END AS received_at,
               CASE WHEN c.id IS NOT NULL THEN r.emitted ELSE 0 END AS emitted,
               CASE WHEN c.id IS NOT NULL THEN r.sent ELSE 0 END AS sent,
               CASE WHEN c.id IS NOT NULL THEN r.acked ELSE 0 END AS acked,
               CASE WHEN c.id IS NOT NULL THEN r.rejected ELSE 0 END AS rejected,
               CASE WHEN c.id IS NOT NULL THEN r.dropped_retry ELSE 0 END AS dropped_retry,
               CASE WHEN c.id IS NOT NULL THEN r.lost_queue ELSE 0 END AS lost_queue,
               CASE WHEN c.id IS NOT NULL THEN r.invalid ELSE 0 END AS invalid,
               CASE WHEN c.id IS NOT NULL THEN r.counters_saturated ELSE false END AS counters_saturated,
               CASE WHEN c.id IS NOT NULL THEN r.prior_run_losses_unknown ELSE true END AS prior_run_losses_unknown,
               (c.id IS NOT NULL) AS report_present
        FROM network_gateways g
        LEFT JOIN network_dns_reporter_reports r
          ON r.household_id = g.household_id AND r.gateway_id = g.id
        LEFT JOIN network_gateway_credentials c
          ON c.id = r.credential_id
         AND c.household_id = g.household_id
         AND c.gateway_id = g.id
         AND c.kind = 'dns'
         AND c.revoked_at IS NULL
         AND c.expires_at > $2
         AND c.allowed_commands @> ARRAY['report_dns_events']::text[]
        WHERE g.household_id = $1 AND g.kind = 'dns'
        ORDER BY r.received_at DESC NULLS LAST, g.id ASC
        LIMIT $3
        ",
    )
    .bind(household_id)
    .bind(as_of)
    .bind(limit)
    .fetch_all(pool)
    .await
}
