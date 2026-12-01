//! Parent-authorized device credentials, independent of a person's sign-in.
//! The worker uses its maintained hash-only credential store. Every mutation
//! takes the existing household lock; secrets appear once, never in metadata.
//! Normal parent logout does not revoke saved home/device configuration.
use super::{authz, db, gateway_auth, proxy_auth, proxy_db, proxy_dto::WorkerCredentialRow};
use crate::error::{ApiError, ApiResult};
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use sqlx::{FromRow, PgConnection, PgPool};
use uuid::Uuid;

pub const MAX_DEVICE_RECORDS: i64 = 256;
const LIFETIME: Duration = Duration::days(30);
const RENEW_WINDOW: Duration = Duration::days(7);
const SUPPORTED_DEVICE_TYPES: &[&str] = &["computer", "phone", "tablet", "tv", "iot"];

pub(super) fn device_kind(kind: &str) -> Option<vantyr_network_policy::DeviceKind> {
    use vantyr_network_policy::DeviceKind;
    Some(match kind {
        "computer" => DeviceKind::PersonalComputer,
        "phone" => DeviceKind::Phone,
        "tablet" => DeviceKind::Tablet,
        "tv" => DeviceKind::Tv,
        "iot" => DeviceKind::Iot,
        _ => return None,
    })
}

#[derive(Serialize, FromRow)]
pub struct DeviceProtection {
    pub device_id: Uuid,
    pub label: String,
    pub credential_id: Uuid,
    pub generation: i64,
    pub issued_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub last_renewed_at: Option<DateTime<Utc>>,
    pub authorization_current: bool,
}
#[derive(FromRow)]
struct Current {
    household_id: Uuid,
    device_id: Uuid,
    credential_id: Uuid,
    generation: i64,
    secret_hash: String,
    issued_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    revoked_at: Option<DateTime<Utc>>,
    family_member_id: Option<Uuid>,
}
pub struct Issued {
    pub protection: DeviceProtection,
    pub secret: proxy_auth::Secret,
}
#[derive(Serialize)]
pub struct Renewed {
    #[serde(skip)]
    pub(super) household_id: Uuid,
    pub credential_id: Uuid,
    pub device_id: Uuid,
    pub expires_at: DateTime<Utc>,
    pub renewed: bool,
    #[serde(skip)]
    pub(super) family_setup: bool,
}
async fn clock(conn: &mut PgConnection) -> ApiResult<DateTime<Utc>> {
    Ok(sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(conn)
        .await?)
}
async fn admin(conn: &mut PgConnection, hid: Uuid, actor: Uuid) -> ApiResult<()> {
    if !authz::has_grant_on_conn(conn, actor, hid, authz::NetworkGrant::Admin).await? {
        return Err(ApiError::forbidden());
    }
    Ok(())
}
async fn metadata(conn: &mut PgConnection, hid: Uuid, did: Uuid) -> ApiResult<DeviceProtection> {
    sqlx::query_as(
        r#"
SELECT p.device_id, d.label, p.credential_id, p.generation, p.issued_at, p.expires_at,
p.revoked_at, p.last_renewed_at, EXISTS(SELECT 1 FROM network_home_proxy_authorized a WHERE a.household_id=p.household_id AND a.device_id=p.device_id) AS authorization_current FROM network_home_proxy_devices p JOIN network_devices d
ON d.id=p.device_id AND d.household_id=p.household_id WHERE p.household_id=$1 AND
p.device_id=$2
"#,
    )
    .bind(hid)
    .bind(did)
    .fetch_optional(conn)
    .await?
    .ok_or_else(|| ApiError::not_found("Device protection not found"))
}
pub async fn list(pool: &PgPool, hid: Uuid, actor: Uuid) -> ApiResult<Vec<DeviceProtection>> {
    let mut tx = pool.begin().await?;
    admin(&mut tx, hid, actor).await?;
    let rows = sqlx::query_as(
        r#"
SELECT p.device_id, d.label, p.credential_id, p.generation, p.issued_at, p.expires_at,
p.revoked_at, p.last_renewed_at, EXISTS(SELECT 1 FROM network_home_proxy_authorized a WHERE a.household_id=p.household_id AND a.device_id=p.device_id) AS authorization_current FROM network_home_proxy_devices p JOIN network_devices d
ON d.id=p.device_id AND d.household_id=p.household_id WHERE p.household_id=$1 ORDER BY
p.issued_at DESC, p.device_id LIMIT 257
"#,
    )
    .bind(hid)
    .fetch_all(&mut *tx)
    .await?;
    if rows.len() > MAX_DEVICE_RECORDS as usize {
        return Err(ApiError::conflict(
            "Device protection exceeds the supported bound",
        ));
    }
    tx.commit().await?;
    Ok(rows)
}

/// A new setup/rotation is an explicit parent action. No caller-provided
/// person, generation, scope, expiry or secret can override this capability.
pub async fn issue(pool: &PgPool, hid: Uuid, actor: Uuid, did: Uuid) -> ApiResult<Issued> {
    issue_inner(pool, hid, did, Issuer::Legacy(actor)).await
}
pub(super) async fn issue_parent(
    pool: &PgPool,
    hid: Uuid,
    did: Uuid,
    parent: &super::parent_session::ParentSession,
) -> ApiResult<Issued> {
    issue_inner(pool, hid, did, Issuer::Parent(parent)).await
}
pub(super) async fn issue_family(
    pool: &PgPool,
    did: Uuid,
    session: &super::family_device_setup::FamilySession,
    replace_existing: bool,
) -> ApiResult<Issued> {
    issue_inner(
        pool,
        session.home(),
        did,
        Issuer::Family(session, replace_existing),
    )
    .await
}
enum Issuer<'a> {
    Legacy(Uuid),
    Parent(&'a super::parent_session::ParentSession),
    Family(&'a super::family_device_setup::FamilySession, bool),
}
async fn issue_inner(pool: &PgPool, hid: Uuid, did: Uuid, issuer: Issuer<'_>) -> ApiResult<Issued> {
    if did.is_nil() {
        return Err(ApiError::bad_request("Choose a device"));
    }
    let mut tx = pool.begin().await?;
    db::lock_household(&mut tx, hid).await?;
    let (actor, family) = match &issuer {
        Issuer::Legacy(actor) => {
            admin(&mut tx, hid, *actor).await?;
            (Some(*actor), None)
        }
        Issuer::Parent(parent) => {
            parent.lock_user(&mut tx, hid).await?;
            (Some(parent.user()), None)
        }
        Issuer::Family(session, _) => (None, Some(session.authorize(&mut tx, hid, did).await?)),
    };
    let kind: Option<String> = sqlx::query_scalar(
        "SELECT device_type FROM network_devices WHERE household_id=$1 AND id=$2",
    )
    .bind(hid)
    .bind(did)
    .fetch_optional(&mut *tx)
    .await?;
    match kind.as_deref() {
        None => return Err(ApiError::not_found("Device not found in this home")),
        Some(kind) if device_kind(kind).is_none() => {
            return Err(ApiError::bad_request(
                "Choose a supported device for web protection",
            ))
        }
        _ => {}
    }
    let prior: Option<Current> = sqlx::query_as(
        r#"
SELECT household_id, device_id, credential_id, generation, secret_hash, issued_at,
expires_at, revoked_at,family_member_id FROM network_home_proxy_devices WHERE household_id=$1 AND
device_id=$2 FOR UPDATE
"#,
    )
    .bind(hid)
    .bind(did)
    .fetch_optional(&mut *tx)
    .await?;
    if prior.is_some() && matches!(&issuer, Issuer::Family(_, false)) {
        return Err(ApiError::conflict(
            "This device already has a setup. Choose replace to continue",
        ));
    }
    if prior.is_none() {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM network_home_proxy_devices WHERE household_id=$1",
        )
        .bind(hid)
        .fetch_one(&mut *tx)
        .await?;
        if count >= MAX_DEVICE_RECORDS {
            return Err(ApiError::conflict(
                "Remove an old device setup before adding another",
            ));
        }
    }
    let now = clock(&mut tx).await?;
    let replacing_live = prior
        .as_ref()
        .is_some_and(|row| row.revoked_at.is_none() && row.expires_at > now);
    if !replacing_live {
        let active: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM network_home_proxy_devices WHERE household_id=$1 AND revoked_at IS NULL AND issued_at<=$2 AND expires_at>$2"
        ).bind(hid).bind(now).fetch_one(&mut *tx).await?;
        if active >= vantyr_network_proxy::inspection::config::MAX_ENABLED_CLIENT_IDS as i64 {
            return Err(ApiError::conflict(
                "Remove an old web-protection setup before adding another",
            ));
        }
    }
    if !replacing_live
        && proxy_db::count_live_credentials_on_conn(&mut tx, hid, now).await?
            >= super::proxy_service::MAX_LIVE_CREDENTIALS_PER_HOUSEHOLD
    {
        return Err(ApiError::conflict("Device protection is at capacity"));
    }
    let generation = prior
        .as_ref()
        .map_or(Some(1), |row| row.generation.checked_add(1))
        .ok_or_else(|| ApiError::conflict("Device protection needs recovery"))?;
    let id = proxy_auth::new_id();
    let secret = proxy_auth::new_secret();
    let hash = proxy_auth::hash_secret(&secret);
    let now = clock(&mut tx).await?;
    let expiry = now + LIFETIME;
    sqlx::query(
        r#"
INSERT INTO network_home_proxy_devices(household_id, device_id, credential_id,
generation, secret_hash, issued_at, expires_at, authorized_by,family_member_id,family_member_revision,family_assignment_id) VALUES($1, $2, $3, $4,
$5, $6, $7, $8,$9,$10,$11) ON CONFLICT(household_id, device_id) DO UPDATE SET
credential_id=EXCLUDED.credential_id, generation=EXCLUDED.generation,
secret_hash=EXCLUDED.secret_hash, issued_at=EXCLUDED.issued_at,
expires_at=EXCLUDED.expires_at, revoked_at=NULL, last_renewed_at=NULL,
authorized_by=EXCLUDED.authorized_by, family_member_id=EXCLUDED.family_member_id,
family_member_revision=EXCLUDED.family_member_revision,family_assignment_id=EXCLUDED.family_assignment_id
"#,
    )
    .bind(hid)
    .bind(did)
    .bind(id)
    .bind(generation)
    .bind(hash)
    .bind(now)
    .bind(expiry)
    .bind(actor)
    .bind(family.map(|f|f.member))
    .bind(family.map(|f|f.revision))
    .bind(family.map(|f|f.assignment))
    .execute(&mut *tx)
    .await?;
    let protection = metadata(&mut tx, hid, did).await?;
    match &issuer {
        Issuer::Parent(parent) => {
            parent.authorize(&mut tx, hid, false).await?;
        }
        Issuer::Family(session, _) => {
            if Some(session.authorize(&mut tx, hid, did).await?) != family {
                return Err(ApiError::forbidden());
            }
        }
        Issuer::Legacy(actor) => {
            admin(&mut tx, hid, *actor).await?;
        }
    }
    tx.commit().await?;
    Ok(Issued { protection, secret })
}

#[cfg(test)]
pub async fn remove(pool: &PgPool, hid: Uuid, actor: Uuid, did: Uuid) -> ApiResult<Option<Uuid>> {
    remove_inner(pool, hid, actor, did, None).await
}
pub(super) async fn remove_parent(
    pool: &PgPool,
    hid: Uuid,
    did: Uuid,
    parent: &super::parent_session::ParentSession,
) -> ApiResult<Option<Uuid>> {
    remove_inner(pool, hid, parent.user(), did, Some(parent)).await
}
async fn remove_inner(
    pool: &PgPool,
    hid: Uuid,
    actor: Uuid,
    did: Uuid,
    parent: Option<&super::parent_session::ParentSession>,
) -> ApiResult<Option<Uuid>> {
    let mut tx = pool.begin().await?;
    db::lock_household(&mut tx, hid).await?;
    if let Some(parent) = parent {
        parent.lock_user(&mut tx, hid).await?;
    }
    admin(&mut tx, hid, actor).await?;
    // The ordinary audit keeps public IDs. No history of secret-bearing rows
    // is needed: old random IDs disappear from the worker's next full cohort.
    let id=sqlx::query_scalar("DELETE FROM network_home_proxy_devices WHERE household_id=$1 AND device_id=$2 RETURNING credential_id").bind(hid).bind(did).fetch_optional(&mut *tx).await?;
    if let Some(parent) = parent {
        parent.authorize(&mut tx, hid, false).await?;
    }
    tx.commit().await?;
    Ok(id)
}
fn denied() -> ApiError {
    ApiError::status(
        axum::http::StatusCode::UNAUTHORIZED,
        "Invalid device protection credential",
    )
}

/// Only this still-live device credential can renew itself. The existing
/// bearer parser/constant-time hash verifier are mechanics, not a gateway grant:
/// this lookup never reads the gateway or person-credential tables.
pub async fn renew(pool: &PgPool, bearer: Option<&str>) -> ApiResult<Renewed> {
    let (id, secret) = gateway_auth::parse_bearer(bearer).ok_or_else(denied)?;
    let hid: Uuid = sqlx::query_scalar(
        "SELECT household_id FROM network_home_proxy_devices WHERE credential_id=$1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(denied)?;
    let mut tx = pool.begin().await?;
    let locked: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM network_households WHERE id=$1 FOR UPDATE")
            .bind(hid)
            .fetch_optional(&mut *tx)
            .await?;
    if locked.is_none() {
        return Err(denied());
    }
    let row: Current = sqlx::query_as(
        r#"
SELECT household_id, device_id, credential_id, generation, secret_hash, issued_at,
expires_at, revoked_at,family_member_id FROM network_home_proxy_authorized WHERE household_id=$1 AND
credential_id=$2 FOR UPDATE
"#,
    )
    .bind(hid)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(denied)?;
    let now = clock(&mut tx).await?;
    if row.issued_at > now
        || row.revoked_at.is_some()
        || row.expires_at <= now
        || !gateway_auth::verify_secret(secret, &row.secret_hash)
    {
        return Err(denied());
    }
    let renewed = row.expires_at - now <= RENEW_WINDOW;
    let expiry = if renewed {
        now + LIFETIME
    } else {
        row.expires_at
    };
    if renewed {
        sqlx::query(
            r#"
UPDATE network_home_proxy_devices SET expires_at=$3, last_renewed_at=$4 WHERE
household_id=$1 AND credential_id=$2
"#,
        )
        .bind(row.household_id)
        .bind(row.credential_id)
        .bind(expiry)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Renewed {
        household_id: hid,
        credential_id: id,
        device_id: row.device_id,
        expires_at: expiry,
        renewed,
        family_setup: row.family_member_id.is_some(),
    })
}

/// Device defaults only. No verified-person evidence is minted or inferred.
pub async fn worker_credentials(
    conn: &mut PgConnection,
    hid: Uuid,
    max: i64,
) -> sqlx::Result<Vec<WorkerCredentialRow>> {
    sqlx::query_as(
        r#"
SELECT p.credential_id AS id, p.household_id, p.device_id, p.secret_hash, p.generation
AS binding_generation, CASE WHEN d.shared THEN 'shared' ELSE 'personal' END AS
household_kind, ARRAY['proxy_connect', 'proxy_http']::text[] AS scopes, p.issued_at,
p.expires_at, p.revoked_at FROM network_home_proxy_authorized p JOIN network_devices d ON
d.id=p.device_id AND d.household_id=p.household_id WHERE p.household_id=$1 AND
p.revoked_at IS NULL AND p.issued_at<=clock_timestamp() AND
p.expires_at>clock_timestamp() AND d.device_type=ANY($3)
ORDER BY p.issued_at DESC, p.credential_id LIMIT $2
"#,
    )
    .bind(hid)
    .bind(max + 1)
    .bind(SUPPORTED_DEVICE_TYPES)
    .fetch_all(conn)
    .await
}
