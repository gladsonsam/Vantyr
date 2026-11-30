//! Runtime SQL for controlled-query challenges and the bounded latest
//! verification. All statements are static runtime `sqlx::query*`. The only
//! proof material ever written is a SHA-256 digest on first delivery.

use chrono::{DateTime, Utc};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

#[derive(Clone, FromRow)]
pub struct ChallengeRow {
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub challenge_id: Uuid,
    pub report_id: Uuid,
    pub boot_id: Uuid,
    pub credential_id: Uuid,
    pub dashboard_session_id: i64,
    pub origin_session_id: Uuid,
    pub transport: String,
    pub policy_revision: i64,
    pub policy_published_at: DateTime<Utc>,
    pub policy_sha256: String,
    pub qname: String,
    pub proof_hash: Option<String>,
    pub delivered_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, FromRow)]
pub struct VerificationRow {
    pub credential_id: Uuid,
    pub dashboard_session_id: i64,
    pub origin_session_id: Uuid,
    pub policy_revision: i64,
    pub policy_published_at: DateTime<Utc>,
    pub policy_sha256: String,
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub challenge_id: Uuid,
    pub report_id: Uuid,
    pub transport: String,
    pub completed_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

pub async fn count_live_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    gateway_id: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<i64> {
    sqlx::query_scalar::<_, i64>(
        r"
        SELECT COUNT(*) FROM network_dns_verification_challenges
        WHERE household_id = $1 AND gateway_id = $2 AND expires_at > $3
        ",
    )
    .bind(household_id)
    .bind(gateway_id)
    .bind(now)
    .fetch_one(conn)
    .await
}

pub async fn sweep_expired_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    gateway_id: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query(
        "DELETE FROM network_dns_verification_challenges WHERE household_id = $1 AND gateway_id = $2 AND expires_at <= $3",
    )
    .bind(household_id)
    .bind(gateway_id)
    .bind(now)
    .execute(conn)
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn insert_challenge_on_conn(
    conn: &mut PgConnection,
    row: &ChallengeRow,
) -> sqlx::Result<()> {
    sqlx::query(
        r"
        INSERT INTO network_dns_verification_challenges
            (household_id, gateway_id, challenge_id, report_id, boot_id,
             credential_id, dashboard_session_id, origin_session_id,
             transport, policy_revision,
             policy_published_at, policy_sha256, qname, proof_hash,
             delivered_at, created_at, expires_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, NULL, NULL, $14, $15)
        ",
    )
    .bind(row.household_id)
    .bind(row.gateway_id)
    .bind(row.challenge_id)
    .bind(row.report_id)
    .bind(row.boot_id)
    .bind(row.credential_id)
    .bind(row.dashboard_session_id)
    .bind(row.origin_session_id)
    .bind(&row.transport)
    .bind(row.policy_revision)
    .bind(row.policy_published_at)
    .bind(&row.policy_sha256)
    .bind(&row.qname)
    .bind(row.created_at)
    .bind(row.expires_at)
    .execute(conn)
    .await?;
    Ok(())
}

/// Single-use first delivery. Only the digest is stored; a concurrent or
/// replayed delivery writes zero rows and must not reveal a secret.
pub async fn deliver_proof_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    gateway_id: Uuid,
    challenge_id: Uuid,
    proof_hash: &str,
    delivered_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> sqlx::Result<bool> {
    let result = sqlx::query(
        r"
        UPDATE network_dns_verification_challenges
        SET proof_hash = $4, delivered_at = $5
        WHERE household_id = $1 AND gateway_id = $2 AND challenge_id = $3
          AND proof_hash IS NULL AND expires_at > GREATEST($6, clock_timestamp())
        ",
    )
    .bind(household_id)
    .bind(gateway_id)
    .bind(challenge_id)
    .bind(proof_hash)
    .bind(delivered_at)
    .bind(now)
    .execute(conn)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Undelivered challenges pinned to the exact live report, capped at eight.
pub async fn pending_challenges_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    gateway_id: Uuid,
    boot_id: Uuid,
    report_id: Uuid,
    now: DateTime<Utc>,
    limit: i64,
) -> sqlx::Result<Vec<ChallengeRow>> {
    sqlx::query_as::<_, ChallengeRow>(
        r"
        SELECT household_id, gateway_id, challenge_id, report_id, boot_id,
               credential_id, dashboard_session_id, origin_session_id,
               transport, policy_revision,
               policy_published_at, policy_sha256, qname, proof_hash,
               delivered_at, created_at, expires_at
        FROM network_dns_verification_challenges
        WHERE household_id = $1 AND gateway_id = $2 AND boot_id = $3
          AND report_id = $4 AND proof_hash IS NULL AND expires_at > $5
        ORDER BY challenge_id
        LIMIT $6
        ",
    )
    .bind(household_id)
    .bind(gateway_id)
    .bind(boot_id)
    .bind(report_id)
    .bind(now)
    .bind(limit)
    .fetch_all(conn)
    .await
}

/// Read-only coordinate peek taken while only the household lock is held. It
/// takes NO row lock so the exact origin SHARE can be acquired before the
/// challenge row is locked for the completion mutation.
pub async fn peek_challenge_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    gateway_id: Uuid,
    challenge_id: Uuid,
) -> sqlx::Result<Option<ChallengeRow>> {
    sqlx::query_as::<_, ChallengeRow>(
        r"
        SELECT household_id, gateway_id, challenge_id, report_id, boot_id,
               credential_id, dashboard_session_id, origin_session_id,
               transport, policy_revision,
               policy_published_at, policy_sha256, qname, proof_hash,
               delivered_at, created_at, expires_at
        FROM network_dns_verification_challenges
        WHERE household_id = $1 AND gateway_id = $2 AND challenge_id = $3
        ",
    )
    .bind(household_id)
    .bind(gateway_id)
    .bind(challenge_id)
    .fetch_optional(conn)
    .await
}

pub async fn challenge_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    gateway_id: Uuid,
    challenge_id: Uuid,
) -> sqlx::Result<Option<ChallengeRow>> {
    sqlx::query_as::<_, ChallengeRow>(
        r"
        SELECT household_id, gateway_id, challenge_id, report_id, boot_id,
               credential_id, dashboard_session_id, origin_session_id,
               transport, policy_revision,
               policy_published_at, policy_sha256, qname, proof_hash,
               delivered_at, created_at, expires_at
        FROM network_dns_verification_challenges
        WHERE household_id = $1 AND gateway_id = $2 AND challenge_id = $3
        FOR UPDATE
        ",
    )
    .bind(household_id)
    .bind(gateway_id)
    .bind(challenge_id)
    .fetch_optional(conn)
    .await
}

/// Scoped 0097 cancellation for maintained network origin invalidation. Called
/// only under the already-held household lock with the exact live origin ids;
/// never a global sweep, never a user/credential-wide delete, and no new
/// authority decision is made here.
pub async fn invalidate_for_origins_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    origin_session_ids: &[Uuid],
) -> sqlx::Result<()> {
    if origin_session_ids.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "DELETE FROM network_dns_verification_challenges WHERE household_id=$1 AND origin_session_id = ANY($2::uuid[])",
    )
    .bind(household_id)
    .bind(origin_session_ids)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "DELETE FROM network_dns_verifications WHERE household_id=$1 AND origin_session_id = ANY($2::uuid[])",
    )
    .bind(household_id)
    .bind(origin_session_ids)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn delete_challenge_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    gateway_id: Uuid,
    challenge_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "DELETE FROM network_dns_verification_challenges WHERE household_id = $1 AND gateway_id = $2 AND challenge_id = $3",
    )
    .bind(household_id)
    .bind(gateway_id)
    .bind(challenge_id)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn latest_verification_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    gateway_id: Uuid,
) -> sqlx::Result<Option<VerificationRow>> {
    sqlx::query_as::<_, VerificationRow>(
        r"
        SELECT household_id, gateway_id, challenge_id, report_id, transport,
               credential_id, dashboard_session_id, origin_session_id,
               policy_revision, policy_published_at, policy_sha256, completed_at, expires_at
        FROM network_dns_verifications
        WHERE household_id = $1 AND gateway_id = $2 AND expires_at > clock_timestamp()
        ",
    )
    .bind(household_id)
    .bind(gateway_id)
    .fetch_optional(conn)
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn upsert_verification_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    gateway_id: Uuid,
    id: Uuid,
    challenge_id: Uuid,
    report_id: Uuid,
    credential_id: Uuid,
    dashboard_session_id: i64,
    origin_session_id: Uuid,
    transport: &str,
    policy_revision: i64,
    policy_published_at: DateTime<Utc>,
    policy_sha256: &str,
    completed_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query(
        r"
        INSERT INTO network_dns_verifications
            (household_id, gateway_id, id, challenge_id, report_id,
             credential_id, dashboard_session_id, origin_session_id,
             transport, policy_revision, policy_published_at, policy_sha256,
             completed_at, expires_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
        ON CONFLICT (household_id, gateway_id) DO UPDATE SET
            id = EXCLUDED.id,
            challenge_id = EXCLUDED.challenge_id,
            report_id = EXCLUDED.report_id,
            credential_id = EXCLUDED.credential_id,
            dashboard_session_id = EXCLUDED.dashboard_session_id,
            origin_session_id = EXCLUDED.origin_session_id,
            transport = EXCLUDED.transport,
            policy_revision = EXCLUDED.policy_revision,
            policy_published_at = EXCLUDED.policy_published_at,
            policy_sha256 = EXCLUDED.policy_sha256,
            completed_at = EXCLUDED.completed_at,
            expires_at = EXCLUDED.expires_at
        ",
    )
    .bind(household_id)
    .bind(gateway_id)
    .bind(id)
    .bind(challenge_id)
    .bind(report_id)
    .bind(credential_id)
    .bind(dashboard_session_id)
    .bind(origin_session_id)
    .bind(transport)
    .bind(policy_revision)
    .bind(policy_published_at)
    .bind(policy_sha256)
    .bind(completed_at)
    .bind(expires_at)
    .execute(conn)
    .await?;
    Ok(())
}
