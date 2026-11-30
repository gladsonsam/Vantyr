//! Runtime SQL for DNS endpoint reports and advertised intent. Every statement
//! is a static runtime `sqlx::query*` (no compile-time macros, no new cache).
//! Mutators run inside the household-locked transaction created by the service.

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

#[derive(Debug, FromRow)]
pub struct EndpointReportRow {
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub credential_id: Uuid,
    pub report_id: Uuid,
    pub boot_id: Uuid,
    pub observed_at: DateTime<Utc>,
    pub received_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub policy_revision: i64,
    pub policy_published_at: DateTime<Utc>,
    pub policy_sha256: String,
    pub identity_sha256: String,
    pub endpoints: Value,
}

pub async fn latest_report_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    gateway_id: Uuid,
) -> sqlx::Result<Option<EndpointReportRow>> {
    sqlx::query_as::<_, EndpointReportRow>(
        r"
        SELECT household_id, gateway_id, credential_id, report_id, boot_id,
               observed_at, received_at, expires_at, policy_revision,
               policy_published_at, policy_sha256, identity_sha256, endpoints
        FROM network_dns_endpoint_reports
        WHERE household_id = $1 AND gateway_id = $2
        ",
    )
    .bind(household_id)
    .bind(gateway_id)
    .fetch_optional(conn)
    .await
}

/// Scoped credential expiry read under the held h -> g lock. The shared worker
/// auth helper validates the secret/scope but intentionally does not return
/// expiry; this row read supplies it for the receipt cap and final recheck.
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
          AND c.allowed_commands @> ARRAY['report_dns_status']::text[]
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

#[allow(clippy::too_many_arguments)]
pub async fn upsert_report_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    gateway_id: Uuid,
    credential_id: Uuid,
    report_id: Uuid,
    boot_id: Uuid,
    observed_at: DateTime<Utc>,
    received_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    policy_revision: i64,
    policy_published_at: DateTime<Utc>,
    policy_sha256: &str,
    identity_sha256: &str,
    endpoints: &Value,
) -> sqlx::Result<()> {
    sqlx::query(
        r"
        INSERT INTO network_dns_endpoint_reports
            (household_id, gateway_id, credential_id, report_id, boot_id,
             observed_at, received_at, expires_at, policy_revision,
             policy_published_at, policy_sha256, identity_sha256, endpoints)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
        ON CONFLICT (household_id, gateway_id) DO UPDATE SET
            credential_id = EXCLUDED.credential_id,
            report_id = EXCLUDED.report_id,
            boot_id = EXCLUDED.boot_id,
            observed_at = EXCLUDED.observed_at,
            received_at = EXCLUDED.received_at,
            expires_at = EXCLUDED.expires_at,
            policy_revision = EXCLUDED.policy_revision,
            policy_published_at = EXCLUDED.policy_published_at,
            policy_sha256 = EXCLUDED.policy_sha256,
            identity_sha256 = EXCLUDED.identity_sha256,
            endpoints = EXCLUDED.endpoints
        ",
    )
    .bind(household_id)
    .bind(gateway_id)
    .bind(credential_id)
    .bind(report_id)
    .bind(boot_id)
    .bind(observed_at)
    .bind(received_at)
    .bind(expires_at)
    .bind(policy_revision)
    .bind(policy_published_at)
    .bind(policy_sha256)
    .bind(identity_sha256)
    .bind(endpoints)
    .execute(conn)
    .await?;
    Ok(())
}

/// A changed report identity or an expired original receipt invalidates every
/// prior challenge and the latest verification; a same-identity, still-live
/// renewal extends the receipt in place and leaves delivered challenges alone.
pub async fn delete_challenges_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    gateway_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "DELETE FROM network_dns_verification_challenges WHERE household_id = $1 AND gateway_id = $2",
    )
    .bind(household_id)
    .bind(gateway_id)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "DELETE FROM network_dns_verifications WHERE household_id = $1 AND gateway_id = $2",
    )
    .bind(household_id)
    .bind(gateway_id)
    .execute(conn)
    .await?;
    Ok(())
}

#[derive(Debug, FromRow)]
pub struct IntentRow {
    pub version: i64,
    pub transport: String,
    pub target: String,
    pub note: Option<String>,
    pub updated_at: DateTime<Utc>,
}

pub async fn intent_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    gateway_id: Uuid,
) -> sqlx::Result<Option<IntentRow>> {
    sqlx::query_as::<_, IntentRow>(
        r"
        SELECT version, transport, target, note, updated_at
        FROM network_dns_endpoint_intents
        WHERE household_id = $1 AND gateway_id = $2
        ",
    )
    .bind(household_id)
    .bind(gateway_id)
    .fetch_optional(conn)
    .await
}

/// Exact version CAS: version 1 creates; later writes require `old + 1`.
#[allow(clippy::too_many_arguments)]
pub async fn upsert_intent_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    gateway_id: Uuid,
    version: i64,
    transport: &str,
    target: &str,
    note: Option<&str>,
    updated_at: DateTime<Utc>,
) -> sqlx::Result<bool> {
    let result = sqlx::query(
        r"
        INSERT INTO network_dns_endpoint_intents
            (household_id, gateway_id, version, transport, target, note, updated_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        ON CONFLICT (household_id, gateway_id) DO UPDATE SET
            version = EXCLUDED.version,
            transport = EXCLUDED.transport,
            target = EXCLUDED.target,
            note = EXCLUDED.note,
            updated_at = EXCLUDED.updated_at
        WHERE network_dns_endpoint_intents.version = $3 - 1
        ",
    )
    .bind(household_id)
    .bind(gateway_id)
    .bind(version)
    .bind(transport)
    .bind(target)
    .bind(note)
    .bind(updated_at)
    .execute(conn)
    .await?;
    Ok(result.rows_affected() == 1)
}
