//! Database primitives for proxy sign-in credentials, sessions and evidence.
//!
//! Every mutator takes a `PgConnection` that already holds the household row
//! lock (see `db::lock_household`). Replay state lives on the evidence row and
//! is consumed under that same lock, so concurrent introspections cannot both
//! accept one receipt. No secret, digest or person value is logged here.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::auth::users::db::sessions::live_oidc_origin_on_conn;

use super::proxy_dto::{CredentialRow, EvidenceProof, SessionRow, WorkerCredentialRow};

/// Upper bound on the credentials sent to a worker in one scoped sync. Must
/// match the server-side live issuance cap; exceeding it fails the whole sync
/// rather than silently dropping live authority.
const MAX_WORKER_SYNC_CREDENTIALS: i64 = 256;

/// Safe bound on how many pinned ROOT origin refs one availability check may
/// resolve. A verified session is already bounded to one live row per device;
/// exceeding this bound fails closed instead of scanning without limit.
const MAX_ORIGIN_CANDIDATES: i64 = MAX_WORKER_SYNC_CREDENTIALS + 1;

/// Check a captured effective expiry AFTER any preceding row-lock wait.
async fn expiry_live_on_conn(
    conn: &mut PgConnection,
    expires_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT $1::timestamptz > GREATEST($2::timestamptz, clock_timestamp())")
        .bind(expires_at)
        .bind(now)
        .fetch_one(conn)
        .await
}

/// The exact live OIDC-backed verified session that authorised issuance. The
/// row id is pinned durably: a later sign-in for the same person and device,
/// even at the same generation, is a DIFFERENT session and cannot substitute.
#[derive(Debug, Clone)]
pub struct OidcSession {
    pub id: Uuid,
    pub binding_id: Uuid,
    pub dashboard_user: Uuid,
    pub person_id: Uuid,
    pub device_id: Uuid,
    pub generation: i64,
    /// The exact ROOT dashboard session that authorised this network session.
    /// `Some(id)` on every live row returned here; legacy NULL origins deny
    /// closed and are never reconstructed from a label or a later sign-in.
    pub dashboard_session_id: Option<i64>,
    pub expires_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
}

/// A pinned origin row re-read at issuance and consumption. Only its immutable
/// id is stored; status is always read fresh from the current row under the
/// household lock.
#[derive(Debug, Clone)]
pub struct OriginEnrollment {
    pub generation: i64,
    pub binding_id: Uuid,
    pub device_id: Uuid,
    pub status: String,
}

/// The household-kind flag from the device row. The worker derives the same
/// value from its own device config, so storing it on the credential keeps the
/// two checks consistent.
pub struct DeviceScope {
    pub shared: bool,
}

pub async fn device_scope_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    device_id: Uuid,
) -> sqlx::Result<Option<DeviceScope>> {
    sqlx::query_as::<_, (bool,)>(
        "SELECT shared FROM network_devices WHERE household_id = $1 AND id = $2",
    )
    .bind(household_id)
    .bind(device_id)
    .fetch_optional(&mut *conn)
    .await
    .map(|row| row.map(|(shared,)| DeviceScope { shared }))
}

/// The most recent non-ended, unexpired OIDC session for this person + device.
/// Returns the exact row so the caller can pin it; it is never reduced to a
/// generation that a later sign-in could also satisfy.
///
/// Lock order: caller household lock -> ROOT dashboard session FOR SHARE
/// (`live_oidc_origin_on_conn`) -> network row FOR UPDATE, never the reverse.
/// A plain, unlocked peek resolves the pinned root ref first so no network row
/// is locked before the root (a concurrent logout can SET NULL that ref).
pub async fn live_oidc_session_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    person_id: Uuid,
    device_id: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<Option<OidcSession>> {
    let peek = sqlx::query_as::<_, (Uuid, i64, Uuid)>(
        r"
        SELECT id, dashboard_session_id, dashboard_user
        FROM network_verified_sessions
        WHERE household_id = $1 AND person_id = $2 AND device_id = $3
          AND verification_method = 'oidc_session'
          AND ended_at IS NULL AND expires_at > $4
          AND dashboard_session_id IS NOT NULL
        ORDER BY verified_at DESC, id DESC
        LIMIT 1
        ",
    )
    .bind(household_id)
    .bind(person_id)
    .bind(device_id)
    .bind(now)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((session_id, dashboard_session_id, dashboard_user)) = peek else {
        return Ok(None);
    };
    // Exact live validated OIDC root, FOR SHARE, before any network row lock.
    if live_oidc_origin_on_conn(&mut *conn, dashboard_session_id, dashboard_user, now)
        .await?
        .is_none()
    {
        return Ok(None);
    }
    #[allow(clippy::type_complexity)]
    let row = sqlx::query_as::<
        _,
        (
            Uuid,
            Uuid,
            Uuid,
            Uuid,
            Uuid,
            i64,
            i64,
            DateTime<Utc>,
            Option<DateTime<Utc>>,
        ),
    >(
        r"
        SELECT vs.id, vs.binding_id, vs.dashboard_user, vs.person_id,
               vs.device_id, vs.generation, vs.dashboard_session_id,
               LEAST(vs.expires_at, ds.expires_at) AS expires_at, vs.ended_at
        FROM network_verified_sessions vs
        JOIN dashboard_sessions ds
          ON ds.id = vs.dashboard_session_id AND ds.user_id = vs.dashboard_user
        WHERE vs.household_id = $1 AND vs.id = $2
          AND vs.dashboard_session_id = $3
          AND vs.person_id = $4 AND vs.device_id = $5
          AND vs.verification_method = 'oidc_session'
          AND vs.ended_at IS NULL AND vs.expires_at > GREATEST($6, clock_timestamp())
          AND ds.authentication_method = 'oidc'
          AND ds.oidc_issuer IS NOT NULL AND ds.oidc_subject IS NOT NULL
          AND ds.authenticated_at IS NOT NULL
          AND ds.expires_at > GREATEST($6, clock_timestamp())
        FOR UPDATE OF vs
        ",
    )
    .bind(household_id)
    .bind(session_id)
    .bind(dashboard_session_id)
    .bind(person_id)
    .bind(device_id)
    .bind(now)
    .fetch_optional(&mut *conn)
    .await?;
    // The network row lock may itself have waited after the root check.
    // Re-read the database clock in a separate statement after that wait.
    if let Some(row) = row.as_ref() {
        if !expiry_live_on_conn(conn, row.7, now).await? {
            return Ok(None);
        }
    }
    Ok(row.map(
        |(
            id,
            binding_id,
            dashboard_user,
            person_id,
            device_id,
            generation,
            dashboard_session_id,
            expires_at,
            ended_at,
        )| OidcSession {
            id,
            binding_id,
            dashboard_user,
            person_id,
            device_id,
            generation,
            dashboard_session_id: Some(dashboard_session_id),
            expires_at,
            ended_at,
        },
    ))
}

/// Re-read the EXACT pinned verified session, never "any live session" for the
/// same person/device. Returns None for a NULL/local/unknown/deleted/expired
/// ROOT origin; a later login of the same user has a different id and cannot
/// revive the pinned row. Same lock order as `live_oidc_session_on_conn`: root
/// FOR SHARE before this network row FOR UPDATE.
pub async fn origin_session_by_id_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    session_id: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<Option<OidcSession>> {
    let peek = sqlx::query_as::<_, (i64, Uuid)>(
        r"
        SELECT dashboard_session_id, dashboard_user
        FROM network_verified_sessions
        WHERE household_id = $1 AND id = $2
          AND verification_method = 'oidc_session'
          AND ended_at IS NULL AND expires_at > $3
          AND dashboard_session_id IS NOT NULL
        ",
    )
    .bind(household_id)
    .bind(session_id)
    .bind(now)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((dashboard_session_id, dashboard_user)) = peek else {
        return Ok(None);
    };
    if live_oidc_origin_on_conn(&mut *conn, dashboard_session_id, dashboard_user, now)
        .await?
        .is_none()
    {
        return Ok(None);
    }
    #[allow(clippy::type_complexity)]
    let row = sqlx::query_as::<
        _,
        (
            Uuid,
            Uuid,
            Uuid,
            Uuid,
            Uuid,
            i64,
            i64,
            DateTime<Utc>,
            Option<DateTime<Utc>>,
        ),
    >(
        r"
        SELECT vs.id, vs.binding_id, vs.dashboard_user, vs.person_id,
               vs.device_id, vs.generation, vs.dashboard_session_id,
               LEAST(vs.expires_at, ds.expires_at) AS expires_at, vs.ended_at
        FROM network_verified_sessions vs
        JOIN dashboard_sessions ds
          ON ds.id = vs.dashboard_session_id AND ds.user_id = vs.dashboard_user
        WHERE vs.household_id = $1 AND vs.id = $2
          AND vs.dashboard_session_id = $3
          AND vs.verification_method = 'oidc_session'
          AND vs.ended_at IS NULL AND vs.expires_at > GREATEST($4, clock_timestamp())
          AND ds.authentication_method = 'oidc'
          AND ds.oidc_issuer IS NOT NULL AND ds.oidc_subject IS NOT NULL
          AND ds.authenticated_at IS NOT NULL
          AND ds.expires_at > GREATEST($4, clock_timestamp())
        FOR UPDATE OF vs
        ",
    )
    .bind(household_id)
    .bind(session_id)
    .bind(dashboard_session_id)
    .bind(now)
    .fetch_optional(&mut *conn)
    .await?;
    // The network row lock may itself have waited after the root check.
    // Re-read the database clock in a separate statement after that wait.
    if let Some(row) = row.as_ref() {
        if !expiry_live_on_conn(conn, row.7, now).await? {
            return Ok(None);
        }
    }
    Ok(row.map(
        |(
            id,
            binding_id,
            dashboard_user,
            person_id,
            device_id,
            generation,
            dashboard_session_id,
            expires_at,
            ended_at,
        )| OidcSession {
            id,
            binding_id,
            dashboard_user,
            person_id,
            device_id,
            generation,
            dashboard_session_id: Some(dashboard_session_id),
            expires_at,
            ended_at,
        },
    ))
}

/// The pinned principal binding including the dashboard user it maps to. The
/// mutable generation is read fresh and compared by the caller; it is never a
/// foreign-key target.
#[derive(Debug, Clone)]
pub struct OriginBinding {
    pub id: Uuid,
    pub person_id: Uuid,
    pub generation: i64,
    pub active: bool,
    pub dashboard_user: Uuid,
}

pub async fn origin_binding_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    binding_id: Uuid,
) -> sqlx::Result<Option<OriginBinding>> {
    let row = sqlx::query_as::<_, (Uuid, Uuid, i64, bool, Uuid)>(
        r"
        SELECT id, person_id, generation, active, dashboard_user
        FROM network_principal_bindings
        WHERE household_id = $1 AND id = $2
        FOR UPDATE
        ",
    )
    .bind(household_id)
    .bind(binding_id)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row.map(
        |(id, person_id, generation, active, dashboard_user)| OriginBinding {
            id,
            person_id,
            generation,
            active,
            dashboard_user,
        },
    ))
}

/// The pinned device enrollment. Its current status, device and binding are
/// re-read here and checked by the caller, never inherited from a snapshot.
pub async fn enrollment_by_id_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    enrollment_id: Uuid,
) -> sqlx::Result<Option<OriginEnrollment>> {
    let row = sqlx::query_as::<_, (Uuid, Uuid, i64, String)>(
        r"
        SELECT binding_id, device_id, generation, status
        FROM network_device_enrollments
        WHERE household_id = $1 AND id = $2
        FOR UPDATE
        ",
    )
    .bind(household_id)
    .bind(enrollment_id)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row.map(
        |(binding_id, device_id, generation, status)| OriginEnrollment {
            generation,
            binding_id,
            device_id,
            status,
        },
    ))
}

/// An active, correctly resolved person-to-device assignment. This is a
/// current-scope check, not an inherited person claim; the worker repeats it
/// independently from its own authoritative snapshot.
pub async fn active_assignment_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    person_id: Uuid,
    device_id: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar::<_, bool>(
        r"
        SELECT EXISTS (
            SELECT 1 FROM network_assignments
            WHERE household_id = $1 AND person_id = $2 AND device_id = $3
              AND active
              AND role IN ('owner', 'administrator', 'member', 'guest', 'managed')
        )
        ",
    )
    .bind(household_id)
    .bind(person_id)
    .bind(device_id)
    .fetch_one(&mut *conn)
    .await
}

/// Safe availability metadata: whether any genuinely OIDC-backed sign-in
/// exists in this household right now. It does not assert DNS/proxy enforcement
/// or coverage, and it never trusts the network row's `oidc_session` label.
pub async fn any_live_oidc_session(pool: &PgPool, household_id: Uuid) -> sqlx::Result<bool> {
    // Bounded transaction: household lock -> bounded plain peek of pinned root
    // refs -> ROOT FOR SHARE via the helper. No network row lock, no unbounded
    // scan; a bound breach fails closed rather than claiming availability.
    let mut tx = pool.begin().await?;
    super::db::lock_household(&mut tx, household_id).await?;
    let candidates = sqlx::query_as::<_, (i64, Uuid, DateTime<Utc>)>(
        r"
        SELECT vs.dashboard_session_id, vs.dashboard_user, vs.expires_at
        FROM network_verified_sessions vs
        WHERE vs.household_id = $1
          AND vs.verification_method = 'oidc_session'
          AND vs.ended_at IS NULL AND vs.expires_at > NOW()
          AND vs.dashboard_session_id IS NOT NULL
        ORDER BY vs.dashboard_session_id
        LIMIT $2
        ",
    )
    .bind(household_id)
    .bind(MAX_ORIGIN_CANDIDATES)
    .fetch_all(&mut *tx)
    .await?;
    if candidates.len() as i64 >= MAX_ORIGIN_CANDIDATES {
        return Ok(false);
    }
    let now = Utc::now();
    for (dashboard_session_id, dashboard_user, session_expires_at) in candidates {
        if live_oidc_origin_on_conn(&mut tx, dashboard_session_id, dashboard_user, now)
            .await?
            .is_some()
            && expiry_live_on_conn(&mut tx, session_expires_at, now).await?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Read-only display projection of an explicitly resolved same-household
/// person. Never a lookup by display name and never an identity claim.
pub async fn person_label_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    person_id: Uuid,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar::<_, String>(
        "SELECT display_name FROM network_persons WHERE household_id = $1 AND id = $2",
    )
    .bind(household_id)
    .bind(person_id)
    .fetch_optional(&mut *conn)
    .await
}

/// Latest live OIDC session for a person anywhere in the household. Used when
/// the issue body omits `device_id`: the device is derived from authoritative
/// proof, never chosen by the caller.
pub async fn latest_oidc_session_for_person_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    person_id: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<Option<(Uuid, i64)>> {
    // Peek a bounded newest-first set, then prelock ALL candidate origins in
    // ascending order before any network row. An invalid newer origin must not
    // hide a valid older one, nor make selection acquire roots out of order.
    let candidates = sqlx::query_as::<_, (Uuid, i64, Uuid)>(
        r"
        SELECT id, dashboard_session_id, dashboard_user
        FROM network_verified_sessions
        WHERE household_id = $1 AND person_id = $2
          AND verification_method = 'oidc_session'
          AND ended_at IS NULL AND expires_at > GREATEST($3, clock_timestamp())
          AND dashboard_session_id IS NOT NULL
        ORDER BY verified_at DESC, id DESC
        LIMIT $4
        ",
    )
    .bind(household_id)
    .bind(person_id)
    .bind(now)
    .bind(MAX_ORIGIN_CANDIDATES)
    .fetch_all(&mut *conn)
    .await?;
    if candidates.len() as i64 >= MAX_ORIGIN_CANDIDATES {
        return Ok(None);
    }
    let origins: BTreeSet<_> = candidates
        .iter()
        .map(|(_, id, owner)| (*id, *owner))
        .collect();
    let mut live_origins = BTreeSet::new();
    for (id, owner) in origins {
        if live_oidc_origin_on_conn(&mut *conn, id, owner, now)
            .await?
            .is_some()
        {
            live_origins.insert((id, owner));
        }
    }
    for (session_id, dashboard_session_id, dashboard_user) in candidates {
        if !live_origins.contains(&(dashboard_session_id, dashboard_user)) {
            continue;
        }
        let row = sqlx::query_as::<_, (Uuid, i64, DateTime<Utc>)>(
            r"
            SELECT vs.device_id, vs.generation, LEAST(vs.expires_at, ds.expires_at)
            FROM network_verified_sessions vs
            JOIN dashboard_sessions ds
              ON ds.id = vs.dashboard_session_id AND ds.user_id = vs.dashboard_user
            WHERE vs.household_id = $1 AND vs.id = $2
              AND vs.person_id = $3
              AND vs.dashboard_session_id = $4
              AND vs.verification_method = 'oidc_session'
              AND vs.ended_at IS NULL AND vs.expires_at > GREATEST($5, clock_timestamp())
              AND ds.authentication_method = 'oidc'
              AND ds.oidc_issuer IS NOT NULL AND ds.oidc_subject IS NOT NULL
              AND ds.authenticated_at IS NOT NULL
              AND LEAST(vs.expires_at, ds.expires_at) > GREATEST($5, clock_timestamp())
            FOR UPDATE OF vs
            ",
        )
        .bind(household_id)
        .bind(session_id)
        .bind(person_id)
        .bind(dashboard_session_id)
        .bind(now)
        .fetch_optional(&mut *conn)
        .await?;
        if let Some((device_id, generation, expires_at)) = row {
            if expiry_live_on_conn(conn, expires_at, now).await? {
                return Ok(Some((device_id, generation)));
            }
        }
    }
    Ok(None)
}

#[allow(clippy::too_many_arguments)] // one locked insert, all bound fields
pub async fn insert_credential_on_conn(
    conn: &mut PgConnection,
    id: Uuid,
    household_id: Uuid,
    person_id: Uuid,
    device_id: Uuid,
    label: &str,
    scopes: &[String],
    secret_hash: &str,
    generation: i64,
    household_kind: &str,
    issued_by: Uuid,
    expires_at: DateTime<Utc>,
    origin_session_id: Uuid,
    binding_id: Uuid,
    device_enrollment_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        r"
        INSERT INTO network_proxy_credentials
            (id, household_id, person_id, device_id, label, scopes, secret_hash,
             binding_generation, household_kind, issued_by, expires_at,
             origin_session_id, binding_id, device_enrollment_id)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
        ",
    )
    .bind(id)
    .bind(household_id)
    .bind(person_id)
    .bind(device_id)
    .bind(label)
    .bind(scopes)
    .bind(secret_hash)
    .bind(generation)
    .bind(household_kind)
    .bind(issued_by)
    .bind(expires_at)
    .bind(origin_session_id)
    .bind(binding_id)
    .bind(device_enrollment_id)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Everything needed to bind an evidence receipt to an authoritative credential.
#[derive(Debug, Clone)]
pub struct EvidenceCredential {
    pub person_id: Uuid,
    pub device_id: Uuid,
    pub binding_generation: i64,
    pub household_kind: String,
    pub expires_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub scopes: Vec<String>,
    /// Pre-0087 rows have NULL here and must deny closed; no identity is
    /// reconstructed from the remaining columns.
    pub origin_session_id: Option<Uuid>,
    pub binding_id: Option<Uuid>,
    pub device_enrollment_id: Option<Uuid>,
}

pub async fn credential_for_evidence_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    credential_id: Uuid,
) -> sqlx::Result<Option<EvidenceCredential>> {
    #[allow(clippy::type_complexity)]
    let row = sqlx::query_as::<
        _,
        (
            Uuid,
            Uuid,
            i64,
            String,
            DateTime<Utc>,
            Option<DateTime<Utc>>,
            Vec<String>,
            Option<Uuid>,
            Option<Uuid>,
            Option<Uuid>,
        ),
    >(
        r"
        SELECT person_id, device_id, binding_generation, household_kind,
               expires_at, revoked_at, scopes,
               origin_session_id, binding_id, device_enrollment_id
        FROM network_proxy_credentials
        WHERE household_id = $1 AND id = $2
        FOR UPDATE
        ",
    )
    .bind(household_id)
    .bind(credential_id)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row.map(
        |(
            person_id,
            device_id,
            binding_generation,
            household_kind,
            expires_at,
            revoked_at,
            scopes,
            origin_session_id,
            binding_id,
            device_enrollment_id,
        )| EvidenceCredential {
            person_id,
            device_id,
            binding_generation,
            household_kind,
            expires_at,
            revoked_at,
            scopes,
            origin_session_id,
            binding_id,
            device_enrollment_id,
        },
    ))
}

/// Plain (NO row lock) resolution of a credential's pinned network origin to
/// its ROOT dashboard session id and owner. The evidence service calls this
/// after locking the REQUEST origin via the root helper and compares the exact
/// pair BEFORE taking any credential/binding lock, so a mismatched request
/// never locks a different origin session. NULL legacy refs deny closed.
pub async fn credential_dashboard_origin_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    credential_id: Uuid,
) -> sqlx::Result<Option<(i64, Uuid)>> {
    sqlx::query_as::<_, (i64, Uuid)>(
        r"
        SELECT vs.dashboard_session_id, vs.dashboard_user
        FROM network_proxy_credentials c
        JOIN network_verified_sessions vs
          ON vs.id = c.origin_session_id AND vs.household_id = c.household_id
        WHERE c.household_id = $1 AND c.id = $2
          AND c.origin_session_id IS NOT NULL
          AND vs.dashboard_session_id IS NOT NULL
        ",
    )
    .bind(household_id)
    .bind(credential_id)
    .fetch_optional(&mut *conn)
    .await
}

pub async fn credential_in_scope(
    pool: &PgPool,
    household_id: Uuid,
    credential_id: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM network_proxy_credentials WHERE household_id = $1 AND id = $2)",
    )
    .bind(household_id)
    .bind(credential_id)
    .fetch_one(pool)
    .await
}

pub async fn list_credentials(
    pool: &PgPool,
    household_id: Uuid,
    limit: i64,
    offset: i64,
) -> sqlx::Result<Vec<CredentialRow>> {
    sqlx::query_as::<_, CredentialRow>(
        r"
        SELECT c.id, c.label, c.person_id, p.display_name AS person_label,
               c.device_id, c.created_at, c.expires_at, c.last_used_at,
               (c.revoked_at IS NOT NULL) AS revoked, c.revoked_at, c.scopes
        FROM network_proxy_credentials c
        JOIN network_persons p ON p.id = c.person_id AND p.household_id = c.household_id
        WHERE c.household_id = $1
        ORDER BY c.created_at DESC, c.id DESC
        LIMIT $2 OFFSET $3
        ",
    )
    .bind(household_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await
}

pub async fn revoke_credential_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    credential_id: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<bool> {
    let result = sqlx::query(
        r"
        UPDATE network_proxy_credentials
        SET revoked_at = $3
        WHERE household_id = $1 AND id = $2 AND revoked_at IS NULL
        ",
    )
    .bind(household_id)
    .bind(credential_id)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub async fn revoke_all_for_person_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    person_id: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<u64> {
    let result = sqlx::query(
        r"
        UPDATE network_proxy_credentials
        SET revoked_at = $3
        WHERE household_id = $1 AND person_id = $2 AND revoked_at IS NULL
        ",
    )
    .bind(household_id)
    .bind(person_id)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(result.rows_affected())
}

pub async fn end_sessions_for_credential_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    credential_id: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<u64> {
    let result = sqlx::query(
        r"
        UPDATE network_proxy_sessions
        SET ended_at = $3, end_reason = 'credential_revoked'
        WHERE household_id = $1 AND credential_id = $2 AND ended_at IS NULL
        ",
    )
    .bind(household_id)
    .bind(credential_id)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(result.rows_affected())
}

pub async fn end_sessions_for_person_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    person_id: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<u64> {
    let result = sqlx::query(
        r"
        UPDATE network_proxy_sessions
        SET ended_at = $3, end_reason = 'credential_revoked'
        WHERE household_id = $1 AND person_id = $2 AND ended_at IS NULL
        ",
    )
    .bind(household_id)
    .bind(person_id)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(result.rows_affected())
}

/// Invalidate every unexpired receipt owned by a credential. Revoked receipts
/// keep their row (and replay state) until their own retention window.
pub async fn revoke_evidence_for_credential_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    credential_id: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<u64> {
    let result = sqlx::query(
        r"
        UPDATE network_proxy_session_evidence
        SET revoked_at = $3
        WHERE household_id = $1 AND credential_id = $2
          AND revoked_at IS NULL AND expires_at > $3
        ",
    )
    .bind(household_id)
    .bind(credential_id)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(result.rows_affected())
}

pub async fn revoke_evidence_for_person_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    person_id: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<u64> {
    let result = sqlx::query(
        r"
        UPDATE network_proxy_session_evidence
        SET revoked_at = $3
        WHERE household_id = $1 AND person_id = $2
          AND revoked_at IS NULL AND expires_at > $3
        ",
    )
    .bind(household_id)
    .bind(person_id)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(result.rows_affected())
}

#[allow(clippy::too_many_arguments)] // one locked insert, all bound fields
pub async fn insert_session_on_conn(
    conn: &mut PgConnection,
    id: Uuid,
    household_id: Uuid,
    credential_id: Uuid,
    device_id: Uuid,
    person_id: Uuid,
    generation: i64,
    household_kind: &str,
    expires_at: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query(
        r"
        INSERT INTO network_proxy_sessions
            (id, household_id, credential_id, device_id, person_id,
             binding_generation, household_kind, expires_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        ",
    )
    .bind(id)
    .bind(household_id)
    .bind(credential_id)
    .bind(device_id)
    .bind(person_id)
    .bind(generation)
    .bind(household_kind)
    .bind(expires_at)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

pub async fn list_sessions(
    pool: &PgPool,
    household_id: Uuid,
    limit: i64,
    offset: i64,
) -> sqlx::Result<Vec<SessionRow>> {
    sqlx::query_as::<_, SessionRow>(
        r"
        SELECT s.id, s.credential_id, s.device_id, s.person_id,
               p.display_name AS person_label, s.started_at, s.last_active_at,
               s.expires_at, (s.ended_at IS NOT NULL) AS revoked
        FROM network_proxy_sessions s
        JOIN network_persons p ON p.id = s.person_id AND p.household_id = s.household_id
        WHERE s.household_id = $1
        ORDER BY s.started_at DESC, s.id DESC
        LIMIT $2 OFFSET $3
        ",
    )
    .bind(household_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await
}

pub async fn session_in_scope_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    session_id: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM network_proxy_sessions WHERE household_id = $1 AND id = $2)",
    )
    .bind(household_id)
    .bind(session_id)
    .fetch_one(&mut *conn)
    .await
}

pub async fn end_session_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    session_id: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<bool> {
    let result = sqlx::query(
        r"
        UPDATE network_proxy_sessions
        SET ended_at = $3, end_reason = 'session_ended'
        WHERE household_id = $1 AND id = $2 AND ended_at IS NULL
        ",
    )
    .bind(household_id)
    .bind(session_id)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(result.rows_affected() == 1)
}

#[allow(clippy::too_many_arguments)] // one locked insert, all bound fields
pub async fn insert_evidence_on_conn(
    conn: &mut PgConnection,
    session_id: Uuid,
    household_id: Uuid,
    credential_id: Uuid,
    device_id: Uuid,
    person_id: Option<Uuid>,
    generation: i64,
    household_kind: &str,
    command: &str,
    digest: &str,
    nonce: &str,
    issued_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    origin_session_id: Uuid,
    binding_id: Uuid,
    device_enrollment_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        r"
        INSERT INTO network_proxy_session_evidence
            (session_id, household_id, credential_id, device_id, person_id,
             binding_generation, household_kind, command, digest, nonce,
             issued_at, expires_at,
             origin_session_id, binding_id, device_enrollment_id)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)
        ",
    )
    .bind(session_id)
    .bind(household_id)
    .bind(credential_id)
    .bind(device_id)
    .bind(person_id)
    .bind(generation)
    .bind(household_kind)
    .bind(command)
    .bind(digest)
    .bind(nonce)
    .bind(issued_at)
    .bind(expires_at)
    .bind(origin_session_id)
    .bind(binding_id)
    .bind(device_enrollment_id)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Bounded hash-only cohort of CURRENT-authority credentials for a scoped
/// worker. Only live, unrevoked, unexpired rows with complete durable origin
/// linkage are sent: the worker replaces its whole local set, so omitted
/// revoked/expired/historical rows simply disappear from its cache and cannot
/// consume a sync slot. The server keeps those rows for audit retention.
///
/// Every current-scope condition is rechecked here as well as at introspection.
/// `LIMIT max + 1` lets the caller fail the WHOLE sync if the bound is breached
/// rather than truncate live authorization.
pub async fn worker_credentials_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    now: DateTime<Utc>,
    max_rows: i64,
) -> sqlx::Result<Vec<WorkerCredentialRow>> {
    // Bounded, unlocked peek of the candidate ROOT origin refs for the current
    // cohort, sorted by root id so the FOR SHARE locks below cannot deadlock.
    let candidate_cap = max_rows + 1;
    let candidates = sqlx::query_as::<_, (i64, Uuid)>(
        r"
        SELECT DISTINCT vs.dashboard_session_id, vs.dashboard_user
        FROM network_proxy_credentials c
        JOIN network_verified_sessions vs
          ON vs.id = c.origin_session_id AND vs.household_id = c.household_id
        WHERE c.household_id = $1
          AND c.revoked_at IS NULL AND c.expires_at > $2
          AND c.origin_session_id IS NOT NULL
          AND vs.ended_at IS NULL AND vs.expires_at > $2
          AND vs.dashboard_session_id IS NOT NULL
        ORDER BY vs.dashboard_session_id
        LIMIT $3
        ",
    )
    .bind(household_id)
    .bind(now)
    .bind(candidate_cap)
    .fetch_all(&mut *conn)
    .await?;
    if candidates.len() as i64 > max_rows {
        // Never truncate live authority to fit the bound: fail the WHOLE sync.
        return Err(sqlx::Error::Protocol(
            "proxy credential origin candidate bound exceeded".into(),
        ));
    }
    let mut valid_origins = Vec::with_capacity(candidates.len());
    for (dashboard_session_id, dashboard_user) in candidates {
        if live_oidc_origin_on_conn(&mut *conn, dashboard_session_id, dashboard_user, now)
            .await?
            .is_some()
        {
            valid_origins.push(dashboard_session_id);
        }
    }
    sqlx::query_as::<_, WorkerCredentialRow>(
        r"
        SELECT c.id, c.household_id, c.device_id, c.secret_hash,
               c.binding_generation, c.household_kind, c.scopes,
               c.created_at AS issued_at,
               LEAST(c.expires_at, vs.expires_at, ds.expires_at) AS expires_at,
               c.revoked_at
        FROM network_proxy_credentials c
        JOIN network_verified_sessions vs
          ON vs.id = c.origin_session_id AND vs.household_id = c.household_id
        JOIN dashboard_sessions ds
          ON ds.id = vs.dashboard_session_id AND ds.user_id = vs.dashboard_user
        JOIN network_principal_bindings b
          ON b.id = c.binding_id AND b.household_id = c.household_id
        JOIN network_device_enrollments de
          ON de.id = c.device_enrollment_id AND de.household_id = c.household_id
        JOIN network_devices d
          ON d.id = c.device_id AND d.household_id = c.household_id
        WHERE c.household_id = $1
          AND c.revoked_at IS NULL AND c.expires_at > GREATEST($2, clock_timestamp())
          AND c.origin_session_id IS NOT NULL
          AND vs.ended_at IS NULL AND vs.expires_at > GREATEST($2, clock_timestamp())
              AND vs.dashboard_session_id IS NOT NULL
              AND vs.dashboard_session_id = ANY($3)
              AND vs.person_id = c.person_id AND vs.device_id = c.device_id
              AND vs.generation = c.binding_generation
              AND vs.binding_id = c.binding_id
              AND vs.verification_method = 'oidc_session'
          AND ds.authentication_method = 'oidc'
              AND ds.oidc_issuer IS NOT NULL AND ds.oidc_subject IS NOT NULL
              AND ds.authenticated_at IS NOT NULL
              AND ds.expires_at > GREATEST($2, clock_timestamp())
          AND b.dashboard_user = vs.dashboard_user
          AND b.active AND b.generation = c.binding_generation
              AND b.person_id = c.person_id
          AND de.status IN ('authorized', 'active')
              AND de.device_id = c.device_id AND de.binding_id = c.binding_id
              AND de.generation = c.binding_generation
          AND d.shared = false
          AND EXISTS (
              SELECT 1 FROM network_assignments a
              WHERE a.household_id = c.household_id AND a.person_id = c.person_id
                AND a.device_id = c.device_id AND a.active
                AND a.role IN ('owner', 'administrator', 'member', 'guest', 'managed')
          )
        ORDER BY c.created_at DESC, c.id DESC
        LIMIT $4
        ",
    )
    .bind(household_id)
    .bind(now)
    .bind(valid_origins)
    .bind(max_rows + 1)
    .fetch_all(&mut *conn)
    .await
}

/// Concurrency-admission bound shared with the service issuance cap.
pub fn worker_sync_row_cap() -> i64 {
    MAX_WORKER_SYNC_CREDENTIALS
}

pub async fn revoke_evidence_for_session_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    session_id: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<u64> {
    let result = sqlx::query(
        r"
        UPDATE network_proxy_session_evidence
        SET revoked_at = $3
        WHERE household_id = $1 AND session_id = $2
          AND revoked_at IS NULL AND expires_at > $3
        ",
    )
    .bind(household_id)
    .bind(session_id)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(result.rows_affected())
}

/// Active household assignments for the scoped worker. `unknown` roles are
/// deliberately excluded: they do not establish a person-to-device binding.
pub async fn worker_assignments_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
) -> sqlx::Result<Vec<super::proxy_dto::WorkerAssignmentRow>> {
    sqlx::query_as::<_, super::proxy_dto::WorkerAssignmentRow>(
        r"
        SELECT id, person_id, device_id,
               CASE role
                   WHEN 'owner' THEN 'owner'
                   WHEN 'administrator' THEN 'administrator'
                   WHEN 'member' THEN 'member'
                   WHEN 'guest' THEN 'member'
                   WHEN 'managed' THEN 'member'
                   ELSE 'unknown'
               END AS role,
               active
        FROM network_assignments
        WHERE household_id = $1 AND active
          AND role <> 'unknown'
        ",
    )
    .bind(household_id)
    .fetch_all(&mut *conn)
    .await
}

/// Atomically recheck CURRENT authority and consume one receipt.
///
/// Every authority condition (exact originating sign-in, current binding id and
/// generation, enrollment status, device kind, active assignment, credential
/// expiry/revocation) is applied in the SAME locked read, BEFORE `consumed_at`
/// is written. A denial therefore leaves the receipt unconsumed but permanently
/// invalid: the pinned origin session stays ended/remapped and no later login
/// has that id. `FOR UPDATE OF e` serializes concurrent presentations: exactly
/// one can pass `consumed_at IS NULL`.
pub async fn consume_evidence_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    digest: &str,
    now: DateTime<Utc>,
) -> sqlx::Result<Option<EvidenceProof>> {
    // Plain peek: receipt -> its PINNED network session -> ROOT origin ref.
    // No row lock is taken here, so the root FOR SHARE below is always acquired
    // before any network/evidence lock and a concurrent logout cannot deadlock.
    let peek = sqlx::query_as::<_, (Uuid, i64, Uuid)>(
        r"
        SELECT e.origin_session_id, vs.dashboard_session_id, vs.dashboard_user
        FROM network_proxy_session_evidence e
        JOIN network_verified_sessions vs
          ON vs.id = e.origin_session_id AND vs.household_id = e.household_id
        WHERE e.household_id = $1 AND e.digest = $2
          AND e.revoked_at IS NULL AND e.consumed_at IS NULL
          AND e.issued_at <= $3 AND e.expires_at > $3
          AND e.origin_session_id IS NOT NULL
          AND vs.dashboard_session_id IS NOT NULL
        ",
    )
    .bind(household_id)
    .bind(digest)
    .bind(now)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((origin_session_id, dashboard_session_id, dashboard_user)) = peek else {
        return Ok(None);
    };
    // Exact live validated OIDC root, FOR SHARE, before the receipt FOR UPDATE.
    // An expired/local/unknown/deleted root denies without consuming.
    if live_oidc_origin_on_conn(&mut *conn, dashboard_session_id, dashboard_user, now)
        .await?
        .is_none()
    {
        return Ok(None);
    }
    #[allow(clippy::type_complexity)]
    let row = sqlx::query_as::<
        _,
        (
            Uuid,
            Uuid,
            Uuid,
            Uuid,
            Option<Uuid>,
            i64,
            String,
            String,
            DateTime<Utc>,
            DateTime<Utc>,
        ),
    >(
        r"
        SELECT e.session_id, e.household_id, e.credential_id, e.device_id, e.person_id,
               e.binding_generation, e.household_kind, e.command, e.issued_at,
               LEAST(e.expires_at, c.expires_at, vs.expires_at, ds.expires_at) AS expires_at
        FROM network_proxy_session_evidence e
        JOIN network_proxy_credentials c
          ON c.id = e.credential_id AND c.household_id = e.household_id
        JOIN network_verified_sessions vs
          ON vs.id = e.origin_session_id AND vs.household_id = e.household_id
        JOIN dashboard_sessions ds
          ON ds.id = vs.dashboard_session_id AND ds.user_id = vs.dashboard_user
        JOIN network_principal_bindings b
          ON b.id = e.binding_id AND b.household_id = e.household_id
        JOIN network_device_enrollments de
          ON de.id = e.device_enrollment_id AND de.household_id = e.household_id
        JOIN network_devices d
          ON d.id = e.device_id AND d.household_id = e.household_id
        WHERE e.household_id = $1 AND e.digest = $2
          AND e.revoked_at IS NULL AND e.consumed_at IS NULL
          AND e.issued_at <= $3 AND e.expires_at > GREATEST($3, clock_timestamp())
          AND e.origin_session_id = $4
          -- Owning credential is still current and still owns this receipt.
          AND c.revoked_at IS NULL AND c.expires_at > GREATEST($3, clock_timestamp())
          AND c.origin_session_id = e.origin_session_id
          AND c.binding_id = e.binding_id
          AND c.device_enrollment_id = e.device_enrollment_id
          AND c.person_id = e.person_id AND c.device_id = e.device_id
          AND c.binding_generation = e.binding_generation
          AND c.household_kind = e.household_kind
          AND e.command = ANY(c.scopes)
          -- EXACT originating sign-in: a later login has a different id.
          AND vs.ended_at IS NULL AND vs.expires_at > GREATEST($3, clock_timestamp())
          AND vs.dashboard_session_id IS NOT NULL
          AND vs.dashboard_session_id = $5
          AND vs.person_id = e.person_id AND vs.device_id = e.device_id
          AND vs.generation = e.binding_generation
          AND vs.binding_id = e.binding_id
          AND vs.verification_method = 'oidc_session'
          -- EXACT live ROOT origin, not the network row's `oidc_session` label.
          AND ds.id = vs.dashboard_session_id AND ds.user_id = vs.dashboard_user
          AND ds.authentication_method = 'oidc'
          AND ds.oidc_issuer IS NOT NULL AND ds.oidc_subject IS NOT NULL
          AND ds.authenticated_at IS NOT NULL
          AND ds.expires_at > GREATEST($3, clock_timestamp())
          AND b.dashboard_user = vs.dashboard_user
          -- Current principal binding and generation, not a same-person proxy.
          AND b.active AND b.generation = e.binding_generation
          AND b.person_id = e.person_id
          -- Enrollment and device authority are still live.
          AND de.status IN ('authorized', 'active')
          AND de.device_id = e.device_id AND de.binding_id = e.binding_id
          AND de.generation = e.binding_generation
          AND d.shared = false
          AND EXISTS (
              SELECT 1 FROM network_assignments a
              WHERE a.household_id = e.household_id AND a.person_id = e.person_id
                AND a.device_id = e.device_id AND a.active
                AND a.role IN ('owner', 'administrator', 'member', 'guest', 'managed')
          )
        FOR UPDATE OF e
        ",
    )
    .bind(household_id)
    .bind(digest)
    .bind(now)
    .bind(origin_session_id)
    .bind(dashboard_session_id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    if !expiry_live_on_conn(conn, row.9, now).await? {
        return Ok(None);
    }
    let updated = sqlx::query(
        r"
        UPDATE network_proxy_session_evidence
        SET consumed_at = $3
        WHERE household_id = $1 AND session_id = $2 AND consumed_at IS NULL
          AND expires_at > GREATEST($3, clock_timestamp())
        ",
    )
    .bind(household_id)
    .bind(row.0)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    if updated.rows_affected() != 1 {
        return Ok(None);
    }
    Ok(Some(EvidenceProof {
        valid: true,
        session_id: row.0,
        household_id: row.1,
        credential_id: row.2,
        device_id: row.3,
        person_id: row.4,
        binding_generation: row.5,
        household_kind: row.6,
        command: row.7,
        issued_at: row.8,
        expires_at: row.9,
    }))
}

/// Touch last-used metadata for a verified credential. Never logs a value.
pub async fn touch_credential_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    credential_id: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE network_proxy_credentials SET last_used_at = $3 WHERE household_id = $1 AND id = $2",
    )
    .bind(household_id)
    .bind(credential_id)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Count live (unrevoked, unexpired) credentials for a household, used for the
/// bounded issuance cap. Checked under the household lock.
pub async fn count_live_credentials_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    now: DateTime<Utc>,
) -> sqlx::Result<i64> {
    sqlx::query_scalar::<_, i64>(
        r"
        SELECT (SELECT COUNT(*) FROM network_proxy_credentials
                WHERE household_id=$1 AND revoked_at IS NULL AND expires_at>$2)
             + (SELECT COUNT(*) FROM network_home_proxy_devices
                WHERE household_id=$1 AND revoked_at IS NULL AND expires_at>$2)
        ",
    )
    .bind(household_id)
    .bind(now)
    .fetch_one(&mut *conn)
    .await
}

/// Reclaim retired credentials, proxy sessions and evidence once their audit
/// retention has elapsed. Natural expiry (NULL ended_at/revoked_at) is reclaimed
/// alongside explicit end/revocation; live rows and any receipt whose own
/// expiry is inside the retention window are never evicted. Evidence is deleted
/// FIRST so a cascading credential delete can never remove live replay state.
pub async fn prune_retired_on_conn(
    conn: &mut PgConnection,
    household_id: Uuid,
    cutoff: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query(
        r"
        DELETE FROM network_proxy_session_evidence
        WHERE household_id = $1
          AND ((revoked_at IS NOT NULL AND revoked_at < $2)
               OR (revoked_at IS NULL AND expires_at < $2))
        ",
    )
    .bind(household_id)
    .bind(cutoff)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        r"
        DELETE FROM network_proxy_sessions
        WHERE household_id = $1
          AND (
            (ended_at IS NOT NULL AND ended_at < $2)
            OR (ended_at IS NULL AND expires_at < $2)
          )
        ",
    )
    .bind(household_id)
    .bind(cutoff)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        r"
        DELETE FROM network_proxy_credentials c
        WHERE c.household_id = $1
          AND (
            (revoked_at IS NOT NULL AND revoked_at < $2)
            OR (revoked_at IS NULL AND expires_at < $2)
          )
          -- Keep a parent's audit row while any retained child still needs it;
          -- foreign-key cascades must not bypass the child's own retention.
          AND NOT EXISTS (
              SELECT 1 FROM network_proxy_session_evidence e
              WHERE e.household_id = c.household_id AND e.credential_id = c.id
          )
          AND NOT EXISTS (
              SELECT 1 FROM network_proxy_sessions s
              WHERE s.household_id = c.household_id AND s.credential_id = c.id
          )
        ",
    )
    .bind(household_id)
    .bind(cutoff)
    .execute(&mut *conn)
    .await?;
    Ok(())
}
