//! Bounded SQL seam for saved Vantyr Network controller setup.
//!
//! This module owns storage only. It performs NO network calls, NO
//! encryption/decryption, NO key-custody init, NO plan construction and NO
//! authorization decisions. Callers pass already-validated values (normalized
//! HTTPS base URL, allowlist, trusted public certificate, opaque ciphertext,
//! server-built trusted plan body and digests).
//!
//! Locking contract: every mutator runs inside a transaction that first calls
//! `super::db::lock_household(&mut tx, household_id)` and then this module's
//! `lock_connection(&mut tx, household_id, connection_id)`. That fixes the
//! global order household -> connection -> operation and prevents deadlocks.
//! `required_key_ids` is the one startup read and takes a `&PgPool` directly.
//!
//! Every query is a runtime `sqlx::query*` with bound parameters. There are no
//! `query!` macros, no formatted/dynamic SQL and no `AssertSqlSafe` escape hatch,
//! so no offline query cache is involved.
//!
//! Secret handling: `ConnectionRow` deliberately derives neither `Debug` nor
//! `Serialize` because it carries ciphertext. The parent maps its own metadata
//! DTO for responses; `list_connections` returns a separate ciphertext-free
//! `ConnectionMeta` for that purpose.

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{FromRow, PgConnection, PgPool};
use uuid::Uuid;

// ─── Bounds and state vocabulary ──────────────────────────────────────────────

/// Target caps only. The service enforces them; these helpers only expose the
/// counts and keep the startup custody read bounded.
pub const TARGET_MAX_CONNECTIONS_PER_HOUSEHOLD: i64 = 32;
pub const TARGET_MAX_PLANS_PER_CONNECTION: i64 = 100;
pub const TARGET_MAX_OPERATIONS_PER_CONNECTION: i64 = 100;

/// Maximum distinct custody key ids accepted at startup. `required_key_ids`
/// reads one extra row so a caller can detect and refuse an over-cap set.
pub const MAX_REQUIRED_KEY_IDS: usize = 64;

pub const OP_KIND_APPLY: &str = "apply";
pub const OP_KIND_VERIFY: &str = "verify";
pub const OP_KIND_ROLLBACK: &str = "rollback";

pub const OP_STATE_RUNNING: &str = "running";
pub const OP_STATE_APPLIED_VERIFIED: &str = "applied_verified";
pub const OP_STATE_ALREADY_APPLIED: &str = "already_applied";
pub const OP_STATE_RESTORED_VERIFIED: &str = "restored_verified";
pub const OP_STATE_ALREADY_RESTORED: &str = "already_restored";
pub const OP_STATE_UNCERTAIN: &str = "uncertain";
pub const OP_STATE_REJECTED: &str = "rejected";

/// Reason code written by `mark_expired_running_uncertain`. Bounded to 64.
pub const REASON_LEASE_EXPIRED: &str = "lease_expired";

// ─── Row shapes ───────────────────────────────────────────────────────────────

/// Full stored connection, including opaque credential ciphertext.
///
/// Intentionally NOT `Debug` and NOT `Serialize`: this row must never be
/// logged or returned directly. The parent decrypts `credential_ciphertext`
/// and maps a metadata-only DTO for API responses.
#[derive(FromRow)]
pub struct ConnectionRow {
    pub id: Uuid,
    pub household_id: Uuid,
    pub label: String,
    pub base_url: String,
    pub allow_hostname: bool,
    pub auth_kind: String,
    pub connect_ip: Option<String>,
    pub site_allowlist: Value,
    pub trusted_ca_pem: Option<String>,
    pub credential_ciphertext: Vec<u8>,
    pub credential_key_id: Uuid,
    pub credential_version: i64,
    pub revision: i64,
    pub created_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub last_checked_at: Option<DateTime<Utc>>,
    pub last_check_code: Option<String>,
}

/// Ciphertext-free connection view for listings. No CA PEM, no ciphertext.
#[derive(Debug, Clone, FromRow)]
pub struct ConnectionMeta {
    pub id: Uuid,
    pub household_id: Uuid,
    pub label: String,
    pub base_url: String,
    pub allow_hostname: bool,
    pub auth_kind: String,
    pub connect_ip: Option<String>,
    pub site_allowlist: Value,
    pub has_trusted_ca: bool,
    pub credential_key_id: Uuid,
    pub credential_version: i64,
    pub revision: i64,
    pub created_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub last_checked_at: Option<DateTime<Utc>>,
    pub last_check_code: Option<String>,
}

/// Immutable trusted plan snapshot built by the server.
#[derive(Debug, Clone, FromRow)]
pub struct PlanRow {
    pub id: Uuid,
    pub household_id: Uuid,
    pub connection_id: Uuid,
    pub connection_revision: i64,
    pub body: Value,
    pub fingerprint: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub created_by: Option<Uuid>,
}

/// Durable operation record. Metadata only; no secret material.
#[derive(Debug, Clone, FromRow)]
pub struct OperationRow {
    pub id: Uuid,
    pub household_id: Uuid,
    pub connection_id: Uuid,
    pub plan_id: Uuid,
    pub kind: String,
    pub request_id: Uuid,
    pub request_sha256: String,
    pub state: String,
    pub reason_code: Option<String>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub lease_expires_at: DateTime<Utc>,
}

// ─── Inputs and outcomes ──────────────────────────────────────────────────────

/// Values needed to reserve one operation. All are server-generated except the
/// caller's idempotency `request_id` and its canonical request digest.
#[derive(Debug, Clone)]
pub struct NewOperation<'a> {
    pub id: Uuid,
    pub household_id: Uuid,
    pub connection_id: Uuid,
    pub plan_id: Uuid,
    pub kind: &'a str,
    pub request_id: Uuid,
    pub request_sha256: &'a str,
    pub lease_expires_at: DateTime<Utc>,
}

/// Result of an idempotent reserve. Conflicts are distinct so the parent can
/// return "retry with the stored result" vs "hostile digest reuse" vs "busy".
#[derive(Debug)]
pub enum ReserveOutcome {
    /// A new running row was inserted.
    Reserved(OperationRow),
    /// Same request id and same digest: the prior record is returned.
    AlreadyRecorded(OperationRow),
    /// Same request id but a DIFFERENT digest: conflict, never a retry.
    DigestMismatch(OperationRow),
    /// This connection already has a live running operation (durable lease).
    RunningOperation(OperationRow),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteConnectionOutcome {
    Deleted,
    NotFound,
    /// Deletion refused: a running operation still holds the connection.
    RunningOperation,
    UnrecoveredFirewallChanges,
    UnrecoveredPersonalWifiChanges,
}

// ─── Locking ──────────────────────────────────────────────────────────────────

/// Second lock in the global order. The caller MUST have locked the household
/// first with `super::db::lock_household`. Returns `None` when the id is not in
/// this household (no cross-household lock is ever taken here).
pub async fn lock_connection(
    conn: &mut PgConnection,
    household_id: Uuid,
    connection_id: Uuid,
) -> sqlx::Result<Option<ConnectionRow>> {
    sqlx::query_as::<_, ConnectionRow>(
        r"
        SELECT id, household_id, label, base_url, allow_hostname, auth_kind, connect_ip, site_allowlist, trusted_ca_pem,
               credential_ciphertext, credential_key_id, credential_version,
               revision, created_by, created_at, updated_at,
               last_checked_at, last_check_code
        FROM network_controller_connections
        WHERE household_id = $1 AND id = $2
        FOR UPDATE
        ",
    )
    .bind(household_id)
    .bind(connection_id)
    .fetch_optional(conn)
    .await
}

// ─── Connections ──────────────────────────────────────────────────────────────

/// Non-locking exact read. Use `lock_connection` instead inside a mutator.
pub async fn find_connection(
    conn: &mut PgConnection,
    household_id: Uuid,
    connection_id: Uuid,
) -> sqlx::Result<Option<ConnectionRow>> {
    sqlx::query_as::<_, ConnectionRow>(
        r"
        SELECT id, household_id, label, base_url, allow_hostname, auth_kind, connect_ip, site_allowlist, trusted_ca_pem,
               credential_ciphertext, credential_key_id, credential_version,
               revision, created_by, created_at, updated_at,
               last_checked_at, last_check_code
        FROM network_controller_connections
        WHERE household_id = $1 AND id = $2
        ",
    )
    .bind(household_id)
    .bind(connection_id)
    .fetch_optional(conn)
    .await
}

/// Bounded, ciphertext-free listing for a household.
pub async fn list_connections(
    conn: &mut PgConnection,
    household_id: Uuid,
    limit: i64,
    offset: i64,
) -> sqlx::Result<Vec<ConnectionMeta>> {
    sqlx::query_as::<_, ConnectionMeta>(
        r"
        SELECT id, household_id, label, base_url, allow_hostname, auth_kind, connect_ip, site_allowlist,
               (trusted_ca_pem IS NOT NULL) AS has_trusted_ca,
               credential_key_id, credential_version, revision, created_by,
               created_at, updated_at, last_checked_at, last_check_code
        FROM network_controller_connections
        WHERE household_id = $1
        ORDER BY created_at DESC, id DESC
        LIMIT $2 OFFSET $3
        ",
    )
    .bind(household_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(conn)
    .await
}

/// Insert a new connection with an already-encrypted credential. The parent
/// supplies the id, validates the URL/allowlist/CA and owns the crypto.
pub struct ConnectionCreate<'a> {
    pub id: Uuid,
    pub household_id: Uuid,
    pub label: &'a str,
    pub base_url: &'a str,
    pub site_allowlist: &'a Value,
    pub trusted_ca_pem: Option<&'a str>,
    pub credential_ciphertext: &'a [u8],
    pub credential_key_id: Uuid,
    pub created_by: Option<Uuid>,
    pub allow_hostname: bool,
    pub auth_kind: &'a str,
    pub connect_ip: Option<String>,
}

pub async fn create_connection(
    conn: &mut PgConnection,
    value: ConnectionCreate<'_>,
) -> sqlx::Result<()> {
    sqlx::query(
        r"
        INSERT INTO network_controller_connections
            (id, household_id, label, base_url, site_allowlist, trusted_ca_pem,
             credential_ciphertext, credential_key_id, credential_version,
             revision, created_by, allow_hostname,auth_kind,connect_ip)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 1, 1, $9, $10,$11,$12)
        ",
    )
    .bind(value.id)
    .bind(value.household_id)
    .bind(value.label)
    .bind(value.base_url)
    .bind(value.site_allowlist)
    .bind(value.trusted_ca_pem)
    .bind(value.credential_ciphertext)
    .bind(value.credential_key_id)
    .bind(value.created_by)
    .bind(value.allow_hostname)
    .bind(value.auth_kind)
    .bind(value.connect_ip)
    .execute(conn)
    .await?;
    Ok(())
}

/// Compare-and-swap config edit. Bumps `revision` only; the credential is
/// untouched. Returns `false` on a stale revision or unknown id.
#[allow(clippy::too_many_arguments)]
pub async fn update_connection_config(
    conn: &mut PgConnection,
    household_id: Uuid,
    connection_id: Uuid,
    expected_revision: i64,
    label: &str,
    base_url: &str,
    site_allowlist: &Value,
    trusted_ca_pem: Option<&str>,
    allow_hostname: bool,
) -> sqlx::Result<bool> {
    let res = sqlx::query(
        r"
        UPDATE network_controller_connections
        SET label = $4,
            base_url = $5,
            site_allowlist = $6,
            trusted_ca_pem = $7,
            allow_hostname = $8,
            revision = revision + 1,
            updated_at = NOW()
        WHERE household_id = $1 AND id = $2 AND revision = $3
        ",
    )
    .bind(household_id)
    .bind(connection_id)
    .bind(expected_revision)
    .bind(label)
    .bind(base_url)
    .bind(site_allowlist)
    .bind(trusted_ca_pem)
    .bind(allow_hostname)
    .execute(conn)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// Compare-and-swap credential rotation. On a matching revision it replaces
/// the ciphertext/key id, increments BOTH `credential_version` and `revision`,
/// and returns `true`. No plaintext key, username or password ever appears.
pub async fn replace_credential(
    conn: &mut PgConnection,
    household_id: Uuid,
    connection_id: Uuid,
    expected_revision: i64,
    credential_ciphertext: &[u8],
    credential_key_id: Uuid,
) -> sqlx::Result<bool> {
    let res = sqlx::query(
        r"
        UPDATE network_controller_connections
        SET credential_ciphertext = $4,
            credential_key_id = $5,
            credential_version = credential_version + 1,
            revision = revision + 1,
            updated_at = NOW()
        WHERE household_id = $1 AND id = $2 AND revision = $3
        ",
    )
    .bind(household_id)
    .bind(connection_id)
    .bind(expected_revision)
    .bind(credential_ciphertext)
    .bind(credential_key_id)
    .execute(conn)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// Record the bounded outcome code of a check. Metadata only: this does not
/// apply anything, bump the config revision or write to the controller.
pub async fn record_check(
    conn: &mut PgConnection,
    household_id: Uuid,
    connection_id: Uuid,
    checked_at: DateTime<Utc>,
    code: Option<&str>,
) -> sqlx::Result<bool> {
    let res = sqlx::query(
        r"
        UPDATE network_controller_connections
        SET last_checked_at = $3, last_check_code = $4
        WHERE household_id = $1 AND id = $2
        ",
    )
    .bind(household_id)
    .bind(connection_id)
    .bind(checked_at)
    .bind(code)
    .execute(conn)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// Delete a connection only when no running operation holds it. Plans cascade;
/// operations stay as historical audit rows with their original ids.
pub async fn delete_connection(
    conn: &mut PgConnection,
    household_id: Uuid,
    connection_id: Uuid,
) -> sqlx::Result<DeleteConnectionOutcome> {
    let res = sqlx::query(
        r"
        DELETE FROM network_controller_connections c
        WHERE c.household_id = $1 AND c.id = $2
          AND NOT EXISTS (SELECT 1 FROM network_controller_firewall_changes f WHERE f.household_id=c.household_id AND f.connection_id=c.id AND f.has_effects AND NOT f.recovered)
          AND NOT EXISTS (SELECT 1 FROM network_controller_enterprise_changes e WHERE e.household_id=c.household_id AND e.connection_id=c.id AND e.has_effects AND NOT e.recovered)
          AND NOT EXISTS (
              SELECT 1 FROM network_controller_operations o
              WHERE o.household_id = $1
                AND o.connection_id = $2
                AND o.state = 'running'
          )
        ",
    )
    .bind(household_id)
    .bind(connection_id)
    .execute(&mut *conn)
    .await?;
    if res.rows_affected() == 1 {
        return Ok(DeleteConnectionOutcome::Deleted);
    }

    if sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM network_controller_enterprise_changes WHERE household_id=$1 AND connection_id=$2 AND has_effects AND NOT recovered)")
        .bind(household_id).bind(connection_id).fetch_one(&mut *conn).await? {
        return Ok(DeleteConnectionOutcome::UnrecoveredPersonalWifiChanges);
    }
    let unrecovered = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM network_controller_firewall_changes WHERE household_id=$1 AND connection_id=$2 AND has_effects AND NOT recovered)",
    ).bind(household_id).bind(connection_id).fetch_one(&mut *conn).await?;
    if unrecovered {
        return Ok(DeleteConnectionOutcome::UnrecoveredFirewallChanges);
    }

    // Distinguish an id that simply is not there from one held by a lease.
    let running = sqlx::query_scalar::<_, bool>(
        r"
        SELECT EXISTS (
            SELECT 1 FROM network_controller_operations
            WHERE household_id = $1 AND connection_id = $2 AND state = 'running'
        )
        ",
    )
    .bind(household_id)
    .bind(connection_id)
    .fetch_one(conn)
    .await?;
    if running {
        Ok(DeleteConnectionOutcome::RunningOperation)
    } else {
        Ok(DeleteConnectionOutcome::NotFound)
    }
}

/// Exposed for service-side cap checks; the service decides what to do.
pub async fn count_connections(conn: &mut PgConnection, household_id: Uuid) -> sqlx::Result<i64> {
    sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM network_controller_connections WHERE household_id = $1",
    )
    .bind(household_id)
    .fetch_one(conn)
    .await
}

// ─── Plans ────────────────────────────────────────────────────────────────────

/// Store a server-built trusted plan exactly as hashed by the caller.
#[allow(clippy::too_many_arguments)]
pub async fn insert_plan(
    conn: &mut PgConnection,
    id: Uuid,
    household_id: Uuid,
    connection_id: Uuid,
    connection_revision: i64,
    body: &Value,
    fingerprint: &str,
    expires_at: DateTime<Utc>,
    created_by: Option<Uuid>,
) -> sqlx::Result<()> {
    sqlx::query(
        r"
        INSERT INTO network_controller_plans
            (id, household_id, connection_id, connection_revision, body,
             fingerprint, expires_at, created_by)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        ",
    )
    .bind(id)
    .bind(household_id)
    .bind(connection_id)
    .bind(connection_revision)
    .bind(body)
    .bind(fingerprint)
    .bind(expires_at)
    .bind(created_by)
    .execute(conn)
    .await?;
    Ok(())
}

/// Exact trusted plan read, scoped to household and connection.
pub async fn find_plan(
    conn: &mut PgConnection,
    household_id: Uuid,
    connection_id: Uuid,
    plan_id: Uuid,
) -> sqlx::Result<Option<PlanRow>> {
    sqlx::query_as::<_, PlanRow>(
        r"
        SELECT id, household_id, connection_id, connection_revision, body,
               fingerprint, created_at, expires_at, created_by
        FROM network_controller_plans
        WHERE household_id = $1 AND connection_id = $2 AND id = $3
        ",
    )
    .bind(household_id)
    .bind(connection_id)
    .bind(plan_id)
    .fetch_optional(conn)
    .await
}

/// Exposed for service-side cap checks.
pub async fn count_plans(
    conn: &mut PgConnection,
    household_id: Uuid,
    connection_id: Uuid,
) -> sqlx::Result<i64> {
    sqlx::query_scalar::<_, i64>(
        r"
        SELECT COUNT(*) FROM network_controller_plans
        WHERE household_id = $1 AND connection_id = $2
        ",
    )
    .bind(household_id)
    .bind(connection_id)
    .fetch_one(conn)
    .await
}

/// Prune expired plans for ONE connection, but never a plan referenced by any
/// operation: the trusted source for a later rollback must survive.
pub async fn prune_expired_plans_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    connection_id: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<u64> {
    let res = sqlx::query(
        r"
        DELETE FROM network_controller_plans p
        WHERE p.household_id = $1
          AND p.connection_id = $2
          AND p.expires_at <= $3
          AND NOT EXISTS (
              SELECT 1 FROM network_controller_operations o
              WHERE o.household_id = p.household_id AND o.plan_id = p.id
          )
        ",
    )
    .bind(household_id)
    .bind(connection_id)
    .bind(now)
    .execute(conn)
    .await?;
    Ok(res.rows_affected())
}

/// Bounded global sweep for a retention task. Also reference-guarded.
pub async fn prune_expired_plans(
    conn: &mut PgConnection,
    now: DateTime<Utc>,
    max_rows: i64,
) -> sqlx::Result<u64> {
    let res = sqlx::query(
        r"
        DELETE FROM network_controller_plans p
        WHERE p.id IN (
            SELECT p2.id FROM network_controller_plans p2
            WHERE p2.expires_at <= $1
              AND NOT EXISTS (
                  SELECT 1 FROM network_controller_operations o
                  WHERE o.household_id = p2.household_id AND o.plan_id = p2.id
              )
            ORDER BY p2.expires_at
            LIMIT $2
        )
        ",
    )
    .bind(now)
    .bind(max_rows)
    .execute(conn)
    .await?;
    Ok(res.rows_affected())
}

// ─── Operations ───────────────────────────────────────────────────────────────

/// Exact operation read by its own id, scoped to household.
pub async fn find_operation(
    conn: &mut PgConnection,
    household_id: Uuid,
    operation_id: Uuid,
) -> sqlx::Result<Option<OperationRow>> {
    sqlx::query_as::<_, OperationRow>(
        r"
        SELECT id, household_id, connection_id, plan_id, kind, request_id,
               request_sha256, state, reason_code, started_at, finished_at,
               lease_expires_at
        FROM network_controller_operations
        WHERE household_id = $1 AND id = $2
        ",
    )
    .bind(household_id)
    .bind(operation_id)
    .fetch_optional(conn)
    .await
}

/// Idempotency lookup: one durable record per (household, connection, request).
pub async fn find_operation_by_request(
    conn: &mut PgConnection,
    household_id: Uuid,
    connection_id: Uuid,
    request_id: Uuid,
) -> sqlx::Result<Option<OperationRow>> {
    sqlx::query_as::<_, OperationRow>(
        r"
        SELECT id, household_id, connection_id, plan_id, kind, request_id,
               request_sha256, state, reason_code, started_at, finished_at,
               lease_expires_at
        FROM network_controller_operations
        WHERE household_id = $1 AND connection_id = $2 AND request_id = $3
        ",
    )
    .bind(household_id)
    .bind(connection_id)
    .bind(request_id)
    .fetch_optional(conn)
    .await
}

/// The single live operation on a connection, if any.
pub async fn running_operation_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    connection_id: Uuid,
) -> sqlx::Result<Option<OperationRow>> {
    sqlx::query_as::<_, OperationRow>(
        r"
        SELECT id, household_id, connection_id, plan_id, kind, request_id,
               request_sha256, state, reason_code, started_at, finished_at,
               lease_expires_at
        FROM network_controller_operations
        WHERE household_id = $1 AND connection_id = $2 AND state = 'running'
        ",
    )
    .bind(household_id)
    .bind(connection_id)
    .fetch_optional(conn)
    .await
}

fn classify_prior(row: OperationRow, digest: &str) -> ReserveOutcome {
    if row.request_sha256 == digest {
        ReserveOutcome::AlreadyRecorded(row)
    } else {
        ReserveOutcome::DigestMismatch(row)
    }
}

/// Insert a durable exclusive operation. Idempotent: a repeated request id with
/// the same digest returns the stored row; a different digest is a conflict;
/// a second live operation on the same connection is refused by the partial
/// unique index and surfaced as `RunningOperation`. Caller holds both locks.
pub async fn reserve_operation(
    conn: &mut PgConnection,
    new: &NewOperation<'_>,
) -> sqlx::Result<ReserveOutcome> {
    if let Some(prior) = find_operation_by_request(
        &mut *conn,
        new.household_id,
        new.connection_id,
        new.request_id,
    )
    .await?
    {
        return Ok(classify_prior(prior, new.request_sha256));
    }

    if let Some(running) =
        running_operation_on_conn(&mut *conn, new.household_id, new.connection_id).await?
    {
        return Ok(ReserveOutcome::RunningOperation(running));
    }

    let inserted = sqlx::query_as::<_, OperationRow>(
        r"
        INSERT INTO network_controller_operations
            (id, household_id, connection_id, plan_id, kind, request_id,
             request_sha256, state, lease_expires_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7, 'running', $8)
        ON CONFLICT DO NOTHING
        RETURNING id, household_id, connection_id, plan_id, kind, request_id,
                  request_sha256, state, reason_code, started_at, finished_at,
                  lease_expires_at
        ",
    )
    .bind(new.id)
    .bind(new.household_id)
    .bind(new.connection_id)
    .bind(new.plan_id)
    .bind(new.kind)
    .bind(new.request_id)
    .bind(new.request_sha256)
    .bind(new.lease_expires_at)
    .fetch_optional(&mut *conn)
    .await?;

    match inserted {
        Some(row) => Ok(ReserveOutcome::Reserved(row)),
        None => {
            // A concurrent writer won a unique index. Under the caller's locks
            // this is either the idempotent twin or the live lease. Re-read and
            // classify rather than surfacing a raw driver error.
            if let Some(prior) = find_operation_by_request(
                &mut *conn,
                new.household_id,
                new.connection_id,
                new.request_id,
            )
            .await?
            {
                return Ok(classify_prior(prior, new.request_sha256));
            }
            if let Some(running) =
                running_operation_on_conn(&mut *conn, new.household_id, new.connection_id).await?
            {
                return Ok(ReserveOutcome::RunningOperation(running));
            }
            Err(sqlx::Error::Protocol(
                "controller operation reservation conflict".into(),
            ))
        }
    }
}

/// Move a RUNNING operation to a terminal state. The UPDATE is guarded by the
/// exact operation id, kind, household/connection scope and the running state,
/// so a stale finalizer can never rewrite another operation. Returns `true`
/// only when the guarded row was actually transitioned.
pub async fn finalize_operation(
    conn: &mut PgConnection,
    household_id: Uuid,
    connection_id: Uuid,
    operation_id: Uuid,
    expected_kind: &str,
    terminal_state: &str,
    reason_code: Option<&str>,
    finished_at: DateTime<Utc>,
) -> sqlx::Result<bool> {
    let res = sqlx::query(
        r"
        UPDATE network_controller_operations
        SET state = $5, reason_code = $6, finished_at = $7
        WHERE household_id = $1 AND connection_id = $2 AND id = $3
          AND kind = $4
          AND state = 'running'
          AND $5 IN ('applied_verified', 'already_applied', 'restored_verified',
                    'already_restored', 'uncertain', 'rejected')
        ",
    )
    .bind(household_id)
    .bind(connection_id)
    .bind(operation_id)
    .bind(expected_kind)
    .bind(terminal_state)
    .bind(reason_code)
    .bind(finished_at)
    .execute(conn)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// Startup/recovery metadata sweep: mark stale RUNNING leases as `uncertain`.
/// This NEVER issues an HTTP request, never applies, verifies, rolls back or
/// writes to a controller, and never touches a plan or credential. The bounded
/// row set uses `FOR UPDATE SKIP LOCKED` so a live finalizer wins.
pub async fn mark_expired_running_uncertain(
    conn: &mut PgConnection,
    now: DateTime<Utc>,
    max_rows: i64,
) -> sqlx::Result<u64> {
    let res = sqlx::query(
        r"
        WITH doomed AS (
            SELECT id FROM network_controller_operations
            WHERE state = 'running' AND lease_expires_at <= $1
            ORDER BY lease_expires_at
            LIMIT $2
            FOR UPDATE SKIP LOCKED
        )
        UPDATE network_controller_operations o
        SET state = 'uncertain', reason_code = 'lease_expired', finished_at = $1
        FROM doomed
        WHERE o.id = doomed.id
        ",
    )
    .bind(now)
    .bind(max_rows)
    .execute(conn)
    .await?;
    Ok(res.rows_affected())
}

/// Exposed for service-side cap checks.
pub async fn count_operations(
    conn: &mut PgConnection,
    household_id: Uuid,
    connection_id: Uuid,
) -> sqlx::Result<i64> {
    sqlx::query_scalar::<_, i64>(
        r"
        SELECT COUNT(*) FROM network_controller_operations
        WHERE household_id = $1 AND connection_id = $2
        ",
    )
    .bind(household_id)
    .bind(connection_id)
    .fetch_one(conn)
    .await
}

// ─── Startup custody seam ─────────────────────────────────────────────────────

/// Distinct key ids still referenced by stored connections, for pre-startup
/// custody initialization. Reads at most `MAX_REQUIRED_KEY_IDS + 1` rows: a
/// caller that receives more than `MAX_REQUIRED_KEY_IDS` ids must refuse
/// startup rather than silently dropping keys. The root deployment is expected
/// to hold a single key for every row.
pub async fn required_key_ids(pool: &PgPool) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar::<_, Uuid>(
        r"
        SELECT credential_key_id FROM network_controller_connections
        UNION
        SELECT credential_key_id FROM network_controller_creations
        UNION
        SELECT credential_key_id FROM network_controller_enterprise_changes
        ORDER BY credential_key_id
        LIMIT $1
        ",
    )
    .bind(MAX_REQUIRED_KEY_IDS as i64 + 1)
    .fetch_all(pool)
    .await
}
