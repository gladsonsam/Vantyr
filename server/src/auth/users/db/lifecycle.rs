//! Account lifecycle source candidate. Requires assembled migrations 0089/0090/0091/0093/0094.
//! No schema-absence bypass: missing ledger/runtime attribution tables fail closed.
//! Reserved global advisory lock -> all households -> user -> all sessions ->
//! final closure comparison -> frozen transaction token -> downstream phases.
use std::collections::{BTreeMap, BTreeSet};

use futures_util::TryStreamExt;
use sqlx::{Connection, PgConnection, PgPool};
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};

const ACCOUNT_LOCK: i64 = 7_432_100_198_832;
// Deliberate refusal bounds, not partial cleanup. LIMIT observes bound+1.
const MAX_ROWS: usize = 16_384;
const MAX_HOUSEHOLDS: usize = 128;
const MAX_SESSIONS: usize = 4_096;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Coordinate {
    kind: String,
    household: Option<Uuid>,
    id: String,
}
#[derive(Debug, PartialEq, Eq)]
struct Closure {
    rows: BTreeSet<Coordinate>,
}
impl Closure {
    fn households(&self) -> BTreeSet<Uuid> {
        self.rows.iter().filter_map(|r| r.household).collect()
    }
    fn sessions(&self) -> ApiResult<Vec<i64>> {
        self.rows
            .iter()
            .filter(|r| r.kind == "S")
            .map(|r| {
                r.id.parse::<i64>()
                    .map_err(|e| ApiError::Internal(anyhow::Error::new(e)))
            })
            .collect::<ApiResult<Vec<_>>>()
            .map(|mut ids| {
                ids.sort_unstable();
                ids
            })
    }
    fn ids(&self, kind: &str) -> ApiResult<Vec<(Uuid, Uuid)>> {
        self.rows
            .iter()
            .filter(|r| r.kind == kind)
            .map(|r| {
                let hid = r
                    .household
                    .ok_or_else(|| ApiError::conflict("missing closure household"))?;
                let id = Uuid::parse_str(&r.id).map_err(|e| ApiError::Internal(e.into()))?;
                Ok((hid, id))
            })
            .collect()
    }
}
fn scope_conflict() -> ApiError {
    ApiError::conflict("Account authority scope changed or exceeds lifecycle limits; retry, or reduce its scope before retrying")
}
fn check_bounds(rows: &BTreeSet<Coordinate>) -> ApiResult<()> {
    if rows.len() > MAX_ROWS
        || rows
            .iter()
            .filter_map(|r| r.household)
            .collect::<BTreeSet<_>>()
            .len()
            > MAX_HOUSEHOLDS
        || rows.iter().filter(|r| r.kind == "S").count() > MAX_SESSIONS
    {
        return Err(scope_conflict());
    }
    Ok(())
}
// Only outer entry points call this on a newly begun transaction. Never expose
// an API that enters the global protocol from an arbitrary locked connection.
async fn enter(conn: &mut PgConnection) -> ApiResult<()> {
    if !conn.is_in_transaction() {
        return Err(ApiError::conflict("lifecycle requires transaction"));
    }
    // All callers enter immediately after BEGIN. Rediscovery must see commits
    // made while waiting for user/session locks, irrespective of pool defaults.
    sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut *conn)
        .await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(ACCOUNT_LOCK)
        .execute(conn)
        .await?;
    Ok(())
}
async fn role(conn: &mut PgConnection, user: Uuid) -> ApiResult<Option<String>> {
    Ok(
        sqlx::query_scalar("SELECT role FROM dashboard_users WHERE id=$1")
            .bind(user)
            .fetch_optional(conn)
            .await?,
    )
}
async fn require_admin(conn: &mut PgConnection, actor: Uuid) -> ApiResult<()> {
    if role(conn, actor).await?.as_deref() != Some("admin") {
        return Err(ApiError::forbidden());
    }
    Ok(())
}
async fn admin_count(conn: &mut PgConnection) -> ApiResult<i64> {
    Ok(
        sqlx::query_scalar("SELECT COUNT(*) FROM dashboard_users WHERE role='admin'")
            .fetch_one(conn)
            .await?,
    )
}
async fn insert_user(
    conn: &mut PgConnection,
    username: &str,
    hash: &str,
    role: &str,
    display: &str,
) -> ApiResult<Uuid> {
    if !matches!(role, "admin" | "operator" | "viewer") {
        return Err(ApiError::bad_request("invalid role"));
    }
    Ok(sqlx::query_scalar("INSERT INTO dashboard_users(username,password_hash,role,display_name) VALUES($1,$2,$3,$4) RETURNING id")
        .bind(username).bind(hash).bind(role).bind(display).fetch_one(conn).await?)
}

async fn discover(conn: &mut PgConnection, user: Uuid, deleting: bool) -> ApiResult<Closure> {
    let mut rows = BTreeSet::new();
    let mut stream = sqlx::query_as::<_, (String, Option<Uuid>, String)>(r#"
WITH s AS (SELECT id FROM dashboard_sessions WHERE user_id=$1),
b AS (SELECT household_id,id FROM network_principal_bindings WHERE dashboard_user=$1),
e AS (SELECT household_id,id FROM network_device_enrollments WHERE (household_id,binding_id) IN (SELECT * FROM b)),
g AS (SELECT household_id,id FROM network_enrollment_grants WHERE dashboard_user=$1 OR dashboard_session_id IN (SELECT id FROM s)
 OR ($2 AND ((household_id,binding_id) IN (SELECT * FROM b) OR (household_id,device_enrollment_id) IN (SELECT * FROM e)))),
v AS (SELECT household_id,id FROM network_verified_sessions WHERE dashboard_user=$1 OR dashboard_session_id IN (SELECT id FROM s)
 OR ($2 AND (household_id,binding_id) IN (SELECT * FROM b))),
c AS (SELECT household_id,id FROM network_proxy_credentials WHERE (household_id,origin_session_id) IN (SELECT * FROM v)
 OR ($2 AND ((household_id,binding_id) IN (SELECT * FROM b) OR (household_id,device_enrollment_id) IN (SELECT * FROM e)))),
a AS (SELECT household_id,id FROM network_policy_approvals WHERE actor_dashboard_user_id=$1 OR dashboard_session_id IN (SELECT id FROM s)
 OR (household_id,origin_session_id) IN (SELECT * FROM v)
 OR ($2 AND ((household_id,binding_id) IN (SELECT * FROM b) OR (household_id,device_enrollment_id) IN (SELECT * FROM e)))),
x AS (SELECT household_id,session_id AS id FROM network_proxy_session_evidence WHERE (household_id,credential_id) IN (SELECT * FROM c)
 OR (household_id,origin_session_id) IN (SELECT * FROM v)
 OR ($2 AND ((household_id,binding_id) IN (SELECT * FROM b) OR (household_id,device_enrollment_id) IN (SELECT * FROM e)))),
p AS (SELECT household_id,id FROM network_proxy_sessions WHERE (household_id,credential_id) IN (SELECT * FROM c)),
r AS (SELECT household_id,id FROM network_alert_bindings WHERE recipient_user_id=$1),
d AS (SELECT household_id,id FROM network_alert_bindings WHERE approved_by=$1),
o AS (SELECT household_id,id FROM network_alert_outbox WHERE (household_id,binding_id) IN (SELECT * FROM r UNION SELECT * FROM d)),
-- 0097: discover both household coordinates before any origin/downstream lock.
-- dashboard_session_id is the exact originating cookie session and cascades on
-- logout/account removal; no historical actor or device/person row is stored.
k AS (SELECT c.household_id, c.challenge_id::text AS id
      FROM network_dns_verification_challenges c
      WHERE c.dashboard_session_id IN (SELECT id FROM s)),
l AS (SELECT v.household_id, v.id::text AS id
      FROM network_dns_verifications v
      WHERE v.dashboard_session_id IN (SELECT id FROM s)),
coordinates AS (
 SELECT 'S'::text AS kind, NULL::uuid AS household, id::text AS id FROM s
 UNION ALL SELECT 'B', household_id, id::text FROM b
 UNION ALL SELECT 'E', household_id, id::text FROM e
 UNION ALL SELECT 'G', household_id, id::text FROM g
 UNION ALL SELECT 'V', household_id, id::text FROM v
 UNION ALL SELECT 'C', household_id, id::text FROM c
 UNION ALL SELECT 'A', household_id, id::text FROM a
 UNION ALL SELECT 'X', household_id, id::text FROM x
 UNION ALL SELECT 'P', household_id, id::text FROM p
 UNION ALL SELECT 'N',household_id,grant_name FROM network_grants WHERE user_id=$1
 UNION ALL SELECT 'R',household_id,id::text FROM r
 UNION ALL SELECT 'D',household_id,id::text FROM d
 UNION ALL SELECT 'O',household_id,id::text FROM o
 UNION ALL SELECT 'K', household_id, id::text FROM k
 UNION ALL SELECT 'L', household_id, id::text FROM l
 UNION ALL SELECT DISTINCT 'H',id,'network_households:' || (id::text) FROM network_households WHERE created_by=$1
 UNION ALL SELECT DISTINCT 'H',household_id,'network_household_agents:' || (agent_id::text) FROM network_household_agents WHERE enrolled_by=$1
 UNION ALL SELECT DISTINCT 'H',household_id,'network_grants:' || (user_id::text || ':' || grant_name) FROM network_grants WHERE granted_by=$1
 UNION ALL SELECT DISTINCT 'H',household_id,'network_gateways:' || (id::text) FROM network_gateways WHERE created_by=$1
 UNION ALL SELECT DISTINCT 'H',household_id,'network_gateway_credentials:' || (id::text) FROM network_gateway_credentials WHERE issued_by=$1
 UNION ALL SELECT DISTINCT 'H',household_id,'network_policies:' || (revision::text) FROM network_policies WHERE published_by=$1
 UNION ALL SELECT DISTINCT 'H',household_id,'network_gateway_desired_policy:' || (gateway_id::text) FROM network_gateway_desired_policy WHERE assigned_by=$1
 UNION ALL SELECT DISTINCT 'H',household_id,'network_principal_bindings:' || (id::text) FROM network_principal_bindings WHERE created_by=$1
 UNION ALL SELECT DISTINCT 'H',household_id,'network_device_enrollments:' || (id::text) FROM network_device_enrollments WHERE authorized_by=$1
 UNION ALL SELECT DISTINCT 'H',household_id,'network_proxy_credentials:' || (id::text) FROM network_proxy_credentials WHERE issued_by=$1
 UNION ALL SELECT DISTINCT 'H',household_id,'network_dns_management_config:' || (household_id::text) FROM network_dns_management_config WHERE updated_by=$1
 UNION ALL SELECT DISTINCT 'H',household_id,'network_dns_refresh_request:' || (source_id::text) FROM network_dns_refresh_request WHERE requested_by=$1
 UNION ALL SELECT DISTINCT 'H',household_id,'network_dns_cache_clear_request:' || (household_id::text) FROM network_dns_cache_clear_request WHERE requested_by=$1
 UNION ALL SELECT DISTINCT 'H',household_id,'network_controller_connections:' || (id::text) FROM network_controller_connections WHERE created_by=$1
 UNION ALL SELECT DISTINCT 'H',household_id,'network_controller_plans:' || (id::text) FROM network_controller_plans WHERE created_by=$1
 UNION ALL SELECT DISTINCT 'H',household_id,'network_policy_approvals:' || (id::text) FROM network_policy_approvals WHERE revoked_by=$1
 UNION ALL SELECT DISTINCT 'H',m.household_id,'network_family_members:' || m.id::text FROM network_family_members m JOIN dashboard_identities i ON i.issuer=m.issuer AND i.subject=m.subject WHERE i.user_id=$1
 UNION ALL SELECT DISTINCT 'H',household_id,'network_persons:' || (id::text) FROM network_persons WHERE account_user_id=$1
 UNION ALL SELECT DISTINCT 'H',household_id,'network_device_links:' || (secondary_device_id::text) FROM network_device_links WHERE created_by=$1
 UNION ALL SELECT DISTINCT 'H',household_id,'network_proxy_runtime_desired:' || (gateway_id::text) FROM network_proxy_runtime_desired WHERE updated_by=$1
 ) SELECT DISTINCT kind,household,id FROM coordinates LIMIT 16385
"#).bind(user).bind(deleting).fetch(&mut *conn);
    while let Some((kind, household, id)) = stream.try_next().await? {
        rows.insert(Coordinate {
            kind,
            household,
            id,
        });
        if rows.len() > MAX_ROWS {
            return Err(scope_conflict());
        }
    }
    check_bounds(&rows)?;
    Ok(Closure { rows })
}

// Fixed table phase order. H attribution only adds a lock requirement; it
// never adds a coordinate to authority or R/D/O alert cancellation predicates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum LockTable {
    Approvals,
    ProxyCredentials,
    Evidence,
    ProxySessions,
    Grants,
    Verified,
    Enrollments,
    Bindings,
    NetworkGrants,
    HouseholdAgents,
    Gateways,
    GatewayCredentials,
    DesiredPolicy,
    DnsConfig,
    DnsRefresh,
    DnsClear,
    DnsChallenges,
    DnsVerifications,
    ControllerConnections,
    ControllerPlans,
    RuntimeAttribution,
    People,
    DeviceLinks,
    AlertBindings,
    AlertOutbox,
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct LockKey {
    table: LockTable,
    household: Uuid,
    key: String,
}

fn downstream_plan(closure: &Closure, user: Uuid) -> ApiResult<BTreeMap<LockKey, bool>> {
    let mut plan = BTreeMap::new();
    for row in &closure.rows {
        let table = match row.kind.as_str() {
            "A" => LockTable::Approvals,
            "C" => LockTable::ProxyCredentials,
            "X" => LockTable::Evidence,
            "P" => LockTable::ProxySessions,
            "G" => LockTable::Grants,
            "V" => LockTable::Verified,
            "E" => LockTable::Enrollments,
            "B" => LockTable::Bindings,
            "N" => LockTable::NetworkGrants,
            "R" | "D" => LockTable::AlertBindings,
            "O" => LockTable::AlertOutbox,
            "K" => LockTable::DnsChallenges,
            "L" => LockTable::DnsVerifications,
            "S" | "H" => continue,
            _ => return Err(scope_conflict()),
        };
        let household = row.household.ok_or_else(scope_conflict)?;
        let key = if row.kind == "N" {
            format!("{user}:{}", row.id)
        } else {
            row.id.clone()
        };
        plan.insert(
            LockKey {
                table,
                household,
                key,
            },
            false,
        );
    }
    for row in closure.rows.iter().filter(|r| r.kind == "H") {
        let (name, key) = row.id.split_once(':').ok_or_else(scope_conflict)?;
        let table = match name {
            // Household rows were already locked in H order. These two other
            // tables have historical IDs, not live-user attribution FKs.
            "network_households" | "network_policies" | "network_policy_approvals" => continue,
            "network_proxy_credentials" => LockTable::ProxyCredentials,
            "network_device_enrollments" => LockTable::Enrollments,
            "network_principal_bindings" => LockTable::Bindings,
            "network_grants" => LockTable::NetworkGrants,
            "network_household_agents" => LockTable::HouseholdAgents,
            "network_gateways" => LockTable::Gateways,
            "network_gateway_credentials" => LockTable::GatewayCredentials,
            "network_gateway_desired_policy" => LockTable::DesiredPolicy,
            "network_dns_management_config" => LockTable::DnsConfig,
            "network_dns_refresh_request" => LockTable::DnsRefresh,
            "network_dns_cache_clear_request" => LockTable::DnsClear,
            "network_controller_connections" => LockTable::ControllerConnections,
            "network_controller_plans" => LockTable::ControllerPlans,
            "network_proxy_runtime_desired" => LockTable::RuntimeAttribution,
            "network_persons" => LockTable::People,
            "network_device_links" => LockTable::DeviceLinks,
            "network_family_members" => continue,
            _ => return Err(scope_conflict()),
        };
        let household = row.household.ok_or_else(scope_conflict)?;
        // Authority duplicates merge into the same table/H/PK lock. `true`
        // requires that the captured mutable attribution still equals U.
        plan.insert(
            LockKey {
                table,
                household,
                key: key.into(),
            },
            true,
        );
    }
    Ok(plan)
}

async fn prelock_downstream(
    conn: &mut PgConnection,
    locked: &LockedClosure,
) -> ApiResult<Vec<LockKey>> {
    locked.check(conn).await?;
    let mut trace = Vec::new();
    for (key, attribution) in downstream_plan(&locked.closure, locked.user)? {
        let hid = key.household;
        let found = if key.table == LockTable::NetworkGrants {
            let (user, grant) = key.key.split_once(':').ok_or_else(scope_conflict)?;
            let user = Uuid::parse_str(user).map_err(|_| scope_conflict())?;
            sqlx::query_scalar::<_, Uuid>("SELECT user_id FROM network_grants WHERE household_id=$1 AND user_id=$2 AND grant_name=$3 AND (NOT $4 OR granted_by=$5) FOR UPDATE")
                .bind(hid).bind(user).bind(grant).bind(attribution).bind(locked.user)
                .fetch_optional(&mut *conn).await?.is_some()
        } else if key.table == LockTable::DnsRefresh {
            // source_id is bounded TEXT, not UUID (0079).
            sqlx::query_scalar::<_, String>("SELECT source_id FROM network_dns_refresh_request WHERE household_id=$1 AND source_id=$2 AND (NOT $3 OR requested_by=$4) FOR UPDATE")
                .bind(hid).bind(&key.key).bind(attribution).bind(locked.user)
                .fetch_optional(&mut *conn).await?.is_some()
        } else {
            let id = Uuid::parse_str(&key.key).map_err(|_| scope_conflict())?;
            match key.table {
                LockTable::Approvals => sqlx::query_scalar::<_, Uuid>("SELECT id FROM network_policy_approvals WHERE household_id=$1 AND id=$2 AND (NOT $3 AND $4::uuid IS NOT NULL) FOR UPDATE")
                    .bind(hid).bind(id).bind(attribution).bind(locked.user).fetch_optional(&mut *conn).await?.is_some(),
                LockTable::ProxyCredentials => sqlx::query_scalar::<_, Uuid>("SELECT id FROM network_proxy_credentials WHERE household_id=$1 AND id=$2 AND (NOT $3 OR issued_by=$4) FOR UPDATE")
                    .bind(hid).bind(id).bind(attribution).bind(locked.user).fetch_optional(&mut *conn).await?.is_some(),
                LockTable::Evidence => sqlx::query_scalar::<_, Uuid>("SELECT session_id FROM network_proxy_session_evidence WHERE household_id=$1 AND session_id=$2 AND (NOT $3 AND $4::uuid IS NOT NULL) FOR UPDATE")
                    .bind(hid).bind(id).bind(attribution).bind(locked.user).fetch_optional(&mut *conn).await?.is_some(),
                LockTable::ProxySessions => sqlx::query_scalar::<_, Uuid>("SELECT id FROM network_proxy_sessions WHERE household_id=$1 AND id=$2 AND (NOT $3 AND $4::uuid IS NOT NULL) FOR UPDATE")
                    .bind(hid).bind(id).bind(attribution).bind(locked.user).fetch_optional(&mut *conn).await?.is_some(),
                LockTable::Grants => sqlx::query_scalar::<_, Uuid>("SELECT id FROM network_enrollment_grants WHERE household_id=$1 AND id=$2 AND (NOT $3 AND $4::uuid IS NOT NULL) FOR UPDATE")
                    .bind(hid).bind(id).bind(attribution).bind(locked.user).fetch_optional(&mut *conn).await?.is_some(),
                LockTable::Verified => sqlx::query_scalar::<_, Uuid>("SELECT id FROM network_verified_sessions WHERE household_id=$1 AND id=$2 AND (NOT $3 AND $4::uuid IS NOT NULL) FOR UPDATE")
                    .bind(hid).bind(id).bind(attribution).bind(locked.user).fetch_optional(&mut *conn).await?.is_some(),
                LockTable::Enrollments => sqlx::query_scalar::<_, Uuid>("SELECT id FROM network_device_enrollments WHERE household_id=$1 AND id=$2 AND (NOT $3 OR authorized_by=$4) FOR UPDATE")
                    .bind(hid).bind(id).bind(attribution).bind(locked.user).fetch_optional(&mut *conn).await?.is_some(),
                LockTable::Bindings => sqlx::query_scalar::<_, Uuid>("SELECT id FROM network_principal_bindings WHERE household_id=$1 AND id=$2 AND (NOT $3 OR created_by=$4) FOR UPDATE")
                    .bind(hid).bind(id).bind(attribution).bind(locked.user).fetch_optional(&mut *conn).await?.is_some(),
                LockTable::HouseholdAgents => sqlx::query_scalar::<_, Uuid>("SELECT agent_id FROM network_household_agents WHERE household_id=$1 AND agent_id=$2 AND (NOT $3 OR enrolled_by=$4) FOR UPDATE")
                    .bind(hid).bind(id).bind(attribution).bind(locked.user).fetch_optional(&mut *conn).await?.is_some(),
                LockTable::Gateways => sqlx::query_scalar::<_, Uuid>("SELECT id FROM network_gateways WHERE household_id=$1 AND id=$2 AND (NOT $3 OR created_by=$4) FOR UPDATE")
                    .bind(hid).bind(id).bind(attribution).bind(locked.user).fetch_optional(&mut *conn).await?.is_some(),
                LockTable::GatewayCredentials => sqlx::query_scalar::<_, Uuid>("SELECT id FROM network_gateway_credentials WHERE household_id=$1 AND id=$2 AND (NOT $3 OR issued_by=$4) FOR UPDATE")
                    .bind(hid).bind(id).bind(attribution).bind(locked.user).fetch_optional(&mut *conn).await?.is_some(),
                LockTable::DesiredPolicy => sqlx::query_scalar::<_, Uuid>("SELECT gateway_id FROM network_gateway_desired_policy WHERE household_id=$1 AND gateway_id=$2 AND (NOT $3 OR assigned_by=$4) FOR UPDATE")
                    .bind(hid).bind(id).bind(attribution).bind(locked.user).fetch_optional(&mut *conn).await?.is_some(),
                LockTable::DnsConfig => sqlx::query_scalar::<_, Uuid>("SELECT household_id FROM network_dns_management_config WHERE household_id=$1 AND household_id=$2 AND (NOT $3 OR updated_by=$4) FOR UPDATE")
                    .bind(hid).bind(id).bind(attribution).bind(locked.user).fetch_optional(&mut *conn).await?.is_some(),
                LockTable::DnsRefresh => unreachable!("bounded text key handled above"),
                LockTable::DnsClear => sqlx::query_scalar::<_, Uuid>("SELECT household_id FROM network_dns_cache_clear_request WHERE household_id=$1 AND household_id=$2 AND (NOT $3 OR requested_by=$4) FOR UPDATE")
                    .bind(hid).bind(id).bind(attribution).bind(locked.user).fetch_optional(&mut *conn).await?.is_some(),
                // 0097 challenge/latest rows are authority coordinates with no
                // mutable attribution: exact household + discovered id lock.
                LockTable::DnsChallenges => sqlx::query_scalar::<_, Uuid>("SELECT challenge_id FROM network_dns_verification_challenges WHERE household_id=$1 AND challenge_id=$2 AND (NOT $3 AND $4::uuid IS NOT NULL) FOR UPDATE")
                    .bind(hid).bind(id).bind(attribution).bind(locked.user).fetch_optional(&mut *conn).await?.is_some(),
                LockTable::DnsVerifications => sqlx::query_scalar::<_, Uuid>("SELECT id FROM network_dns_verifications WHERE household_id=$1 AND id=$2 AND (NOT $3 AND $4::uuid IS NOT NULL) FOR UPDATE")
                    .bind(hid).bind(id).bind(attribution).bind(locked.user).fetch_optional(&mut *conn).await?.is_some(),
                LockTable::ControllerConnections => sqlx::query_scalar::<_, Uuid>("SELECT id FROM network_controller_connections WHERE household_id=$1 AND id=$2 AND (NOT $3 OR created_by=$4) FOR UPDATE")
                    .bind(hid).bind(id).bind(attribution).bind(locked.user).fetch_optional(&mut *conn).await?.is_some(),
                LockTable::ControllerPlans => sqlx::query_scalar::<_, Uuid>("SELECT id FROM network_controller_plans WHERE household_id=$1 AND id=$2 AND (NOT $3 OR created_by=$4) FOR UPDATE")
                    .bind(hid).bind(id).bind(attribution).bind(locked.user).fetch_optional(&mut *conn).await?.is_some(),
                LockTable::RuntimeAttribution => sqlx::query_scalar::<_, Uuid>("SELECT gateway_id FROM network_proxy_runtime_desired WHERE household_id=$1 AND gateway_id=$2 AND (NOT $3 OR updated_by=$4) FOR UPDATE")
                    .bind(hid).bind(id).bind(attribution).bind(locked.user).fetch_optional(&mut *conn).await?.is_some(),
                LockTable::AlertBindings => sqlx::query_scalar::<_, Uuid>("SELECT id FROM network_alert_bindings WHERE household_id=$1 AND id=$2 AND NOT $3 AND (recipient_user_id=$4 OR approved_by=$4) FOR UPDATE")
                    .bind(hid).bind(id).bind(attribution).bind(locked.user).fetch_optional(&mut *conn).await?.is_some(),
                LockTable::AlertOutbox => sqlx::query_scalar::<_, Uuid>("SELECT o.id FROM network_alert_outbox o WHERE o.household_id=$1 AND o.id=$2 AND NOT $3 AND EXISTS(SELECT 1 FROM network_alert_bindings b WHERE b.household_id=o.household_id AND b.id=o.binding_id AND (b.recipient_user_id=$4 OR b.approved_by=$4)) FOR UPDATE OF o")
                    .bind(hid).bind(id).bind(attribution).bind(locked.user).fetch_optional(&mut *conn).await?.is_some(),
                LockTable::People => sqlx::query_scalar::<_,Uuid>("SELECT id FROM network_persons WHERE household_id=$1 AND id=$2 AND account_user_id=$3 FOR UPDATE").bind(hid).bind(id).bind(locked.user).fetch_optional(&mut *conn).await?.is_some(),
                LockTable::DeviceLinks => sqlx::query_scalar::<_,Uuid>("SELECT secondary_device_id FROM network_device_links WHERE household_id=$1 AND secondary_device_id=$2 AND created_by=$3 FOR UPDATE").bind(hid).bind(id).bind(locked.user).fetch_optional(&mut *conn).await?.is_some(),
                LockTable::NetworkGrants => unreachable!("handled above"),
            }
        };
        if !found {
            return Err(scope_conflict());
        }
        // Returned only after that exact static FOR UPDATE succeeded. Ordinary
        // regression source can inspect the successful SQL selection trace.
        trace.push(key);
    }
    Ok(trace)
}

// Fields private; constructed only after all global/H/U/S prelocks and final
// closure equality. The token cannot grow or be supplied by a caller.
struct LockedClosure {
    transaction: i64,
    user: Uuid,
    closure: Closure,
}
impl LockedClosure {
    async fn check(&self, conn: &mut PgConnection) -> ApiResult<()> {
        if !conn.is_in_transaction()
            || sqlx::query_scalar::<_, i64>("SELECT txid_current()")
                .fetch_one(conn)
                .await?
                != self.transaction
        {
            return Err(ApiError::conflict(
                "lifecycle token belongs to another transaction",
            ));
        }
        Ok(())
    }
}
#[derive(Debug, Default, serde::Serialize)]
pub(crate) struct ChangeSummary {
    pub user_id: Uuid,
    pub approvals_revoked: u64,
    pub credentials_revoked: u64,
    pub evidence_revoked: u64,
    pub proxy_sessions_ended: u64,
    pub sessions_revoked: u64,
    pub alert_jobs_cancelled: u64,
}

async fn prelock_sessions(conn: &mut PgConnection, user: Uuid) -> ApiResult<Vec<i64>> {
    // User lock already prevents new sessions for U. Expired and unknown roots
    // are intentionally included. Enforce bound before taking any root lock.
    let ids = sqlx::query_scalar::<_, i64>(
        "SELECT id FROM dashboard_sessions WHERE user_id=$1 ORDER BY id LIMIT 4097",
    )
    .bind(user)
    .fetch_all(&mut *conn)
    .await?;
    if ids.len() > MAX_SESSIONS {
        return Err(scope_conflict());
    }
    for id in &ids {
        sqlx::query("SELECT id FROM dashboard_sessions WHERE id=$1 AND user_id=$2 FOR UPDATE")
            .bind(id)
            .bind(user)
            .fetch_optional(&mut *conn)
            .await?;
    }
    Ok(ids)
}

async fn invariants(
    conn: &mut PgConnection,
    actor: Uuid,
    user: Uuid,
    deleting: bool,
    next_role: Option<&str>,
    closure: &Closure,
) -> ApiResult<()> {
    require_admin(conn, actor).await?;
    let current = role(conn, user)
        .await?
        .ok_or_else(|| ApiError::not_found("user not found"))?;
    if current == "admin"
        && (deleting || next_role != Some("admin"))
        && admin_count(conn).await? <= 1
    {
        return Err(ApiError::bad_request(if deleting {
            "Cannot delete the last admin user"
        } else {
            "Cannot demote the last admin user"
        }));
    }
    if deleting {
        for hid in closure.households() {
            let orphan: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_grants WHERE household_id=$1 AND user_id=$2 AND grant_name='network_admin') AND NOT EXISTS(SELECT 1 FROM network_grants g JOIN dashboard_users u ON u.id=g.user_id WHERE g.household_id=$1 AND g.user_id<>$2 AND g.grant_name='network_admin')")
                .bind(hid).bind(user).fetch_one(&mut *conn).await?;
            if orphan {
                return Err(ApiError::conflict(format!("Grant another user network_admin for household {hid} before deleting this user")));
            }
        }
    }
    Ok(())
}

/// Whole-transaction restart once. Neither origins nor household locks can be
/// appended after a scope mismatch; every retry starts with a fresh global lock.
pub(crate) async fn change(
    pool: &PgPool,
    actor: Uuid,
    user: Uuid,
    next_role: Option<&str>,
) -> ApiResult<ChangeSummary> {
    change_inner(pool, actor, user, next_role, None).await
}
pub(crate) async fn set_login(
    pool: &PgPool,
    actor: Uuid,
    user: Uuid,
    enabled: bool,
) -> ApiResult<ChangeSummary> {
    change_inner(pool, actor, user, Some("viewer"), Some(enabled)).await
}
pub(crate) async fn account_lock(conn: &mut PgConnection) -> ApiResult<()> {
    enter(conn).await
}

async fn change_inner(
    pool: &PgPool,
    actor: Uuid,
    user: Uuid,
    requested_role: Option<&str>,
    login: Option<bool>,
) -> ApiResult<ChangeSummary> {
    let deleting = requested_role.is_none() && login.is_none();
    if deleting && actor == user {
        return Err(ApiError::bad_request("cannot delete your own user"));
    }
    if requested_role.is_some_and(|r| !matches!(r, "admin" | "operator" | "viewer")) {
        return Err(ApiError::bad_request("invalid role"));
    }
    let mut retry_households = BTreeSet::new();
    for attempt in 0..2 {
        let mut tx = pool.begin().await?;
        enter(&mut tx).await?;
        let initial = discover(&mut tx, user, deleting).await?;
        let mut households = initial.households();
        households.extend(retry_households.iter().copied());
        if households.len() > MAX_HOUSEHOLDS {
            return Err(scope_conflict());
        }
        let mut missing_household = false;
        for hid in &households {
            let found: Option<Uuid> =
                sqlx::query_scalar("SELECT id FROM network_households WHERE id=$1 FOR UPDATE")
                    .bind(hid)
                    .fetch_optional(&mut *tx)
                    .await?;
            missing_household |= found.is_none();
        }
        let target: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM dashboard_users WHERE id=$1 FOR UPDATE")
                .bind(user)
                .fetch_optional(&mut *tx)
                .await?;
        if target.is_none() {
            return Err(ApiError::not_found("user not found"));
        }
        let current_role = role(&mut tx, user)
            .await?
            .ok_or_else(|| ApiError::not_found("user not found"))?;
        let next_role = if login.is_some() {
            Some(current_role.as_str())
        } else {
            requested_role
        };
        let enabled: bool =
            sqlx::query_scalar("SELECT login_enabled FROM dashboard_users WHERE id=$1")
                .bind(user)
                .fetch_one(&mut *tx)
                .await?;
        if login == Some(enabled) {
            require_admin(&mut tx, actor).await?;
            tx.rollback().await?;
            return Ok(ChangeSummary {
                user_id: user,
                ..Default::default()
            });
        }
        if login == Some(false) && (current_role == "admin" || actor == user) {
            return Err(ApiError::conflict(
                "Parent accounts keep sign-in enabled. Change the role first.",
            ));
        }
        if next_role == Some("admin") && !enabled {
            return Err(ApiError::conflict(
                "Enable sign-in before assigning the administrator role",
            ));
        }
        let before = discover(&mut tx, user, deleting).await?;
        if missing_household || !before.households().is_subset(&households) {
            retry_households.extend(before.households());
            tx.rollback().await?;
            if attempt == 0 {
                continue;
            }
            return Err(scope_conflict());
        }
        invariants(&mut tx, actor, user, deleting, next_role, &before).await?;
        let sessions = prelock_sessions(&mut tx, user).await?;
        let final_scope = discover(&mut tx, user, deleting).await?;
        if final_scope != before || final_scope.sessions()? != sessions {
            retry_households.extend(final_scope.households());
            tx.rollback().await?;
            if attempt == 0 {
                continue;
            }
            return Err(scope_conflict());
        }
        invariants(&mut tx, actor, user, deleting, next_role, &final_scope).await?;
        let transaction = sqlx::query_scalar("SELECT txid_current()")
            .fetch_one(&mut *tx)
            .await?;
        let locked = LockedClosure {
            transaction,
            user,
            closure: final_scope,
        };
        let summary = match mutate(&mut tx, &locked, actor, next_role).await {
            Ok(summary) => summary,
            Err(error) => {
                tx.rollback().await?;
                return Err(error);
            }
        };
        if let Some(enabled) = login {
            if !enabled {
                sqlx::query("DELETE FROM network_family_sessions s USING network_family_members m WHERE s.household_id=m.household_id AND s.member_id=m.id AND EXISTS(SELECT 1 FROM dashboard_identities i WHERE i.user_id=$1 AND i.issuer=m.issuer AND i.subject=m.subject)").bind(user).execute(&mut *tx).await?;
            }
            sqlx::query("UPDATE dashboard_users SET login_enabled=$2 WHERE id=$1")
                .bind(user)
                .bind(enabled)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        return Ok(summary);
    }
    Err(scope_conflict())
}

async fn mutate(
    conn: &mut PgConnection,
    locked: &LockedClosure,
    actor: Uuid,
    next_role: Option<&str>,
) -> ApiResult<ChangeSummary> {
    prelock_downstream(conn, locked).await?;
    // A missing/retargeted captured row never becomes a silent skipped write.
    // All new locks were downstream only; mismatch fails closed and the outer
    // service rolls back the entire transaction before returning 409.
    if discover(conn, locked.user, next_role.is_none()).await? != locked.closure {
        return Err(scope_conflict());
    }
    let mut summary = ChangeSummary {
        user_id: locked.user,
        ..Default::default()
    };
    // Alert edges are authority coordinates, not historical attribution. Both
    // user columns and ALL job states were captured even for disabled bindings.
    // Cancel only frozen active job IDs before any account/binding cascade;
    // terminal state/error/attempt metadata and immutable history are untouched.
    // Recipient platform-role changes do not revoke independent network grants.
    let deleting = next_role.is_none();
    let demoting_approver = next_role.is_some_and(|role| role != "admin");
    for (hid, id) in locked.closure.ids("O")? {
        summary.alert_jobs_cancelled += sqlx::query("UPDATE network_alert_outbox o SET state='cancelled',lease_id=NULL,lease_until=NULL,last_error_code='revoked' WHERE o.household_id=$1 AND o.id=$2 AND o.state IN ('pending','retry','sending') AND EXISTS(SELECT 1 FROM network_alert_bindings b WHERE b.household_id=o.household_id AND b.id=o.binding_id AND (($4 AND b.recipient_user_id=$3) OR (($4 OR $5) AND b.approved_by=$3)))")
            .bind(hid).bind(id).bind(locked.user).bind(deleting).bind(demoting_approver)
            .execute(&mut *conn).await?.rows_affected();
    }
    // Phase A: immutable closure coordinates; no root/household lock here.
    for (hid, id) in locked.closure.ids("A")? {
        summary.approvals_revoked += sqlx::query("UPDATE network_policy_approvals SET revoked_at=GREATEST(approved_at,clock_timestamp()),revoked_by=$3 WHERE household_id=$1 AND id=$2 AND revoked_at IS NULL")
            .bind(hid).bind(id).bind(actor).execute(&mut *conn).await?.rows_affected();
    }
    // Phase C: immutable closure coordinates; no root/household lock here.
    for (hid, id) in locked.closure.ids("C")? {
        summary.credentials_revoked += sqlx::query("UPDATE network_proxy_credentials SET revoked_at=clock_timestamp() WHERE household_id=$1 AND id=$2 AND revoked_at IS NULL")
            .bind(hid).bind(id).execute(&mut *conn).await?.rows_affected();
    }
    // Phase X: immutable closure coordinates; no root/household lock here.
    for (hid, id) in locked.closure.ids("X")? {
        summary.evidence_revoked += sqlx::query("UPDATE network_proxy_session_evidence SET revoked_at=clock_timestamp() WHERE household_id=$1 AND session_id=$2 AND revoked_at IS NULL")
            .bind(hid).bind(id).execute(&mut *conn).await?.rows_affected();
    }
    // Phase P: immutable closure coordinates; no root/household lock here.
    for (hid, id) in locked.closure.ids("P")? {
        summary.proxy_sessions_ended += sqlx::query("UPDATE network_proxy_sessions SET ended_at=clock_timestamp(),end_reason='credential_revoked' WHERE household_id=$1 AND id=$2 AND ended_at IS NULL")
            .bind(hid).bind(id).execute(&mut *conn).await?.rows_affected();
    }
    for (hid, id) in locked.closure.ids("G")? {
        if next_role.is_some() {
            sqlx::query("UPDATE network_enrollment_grants SET revoked_at=clock_timestamp() WHERE household_id=$1 AND id=$2 AND revoked_at IS NULL")
                .bind(hid).bind(id).execute(&mut *conn).await?;
        } else {
            sqlx::query("DELETE FROM network_enrollment_grants WHERE household_id=$1 AND id=$2")
                .bind(hid)
                .bind(id)
                .execute(&mut *conn)
                .await?;
        }
    }
    for (hid, id) in locked.closure.ids("V")? {
        if next_role.is_some() {
            sqlx::query("UPDATE network_verified_sessions SET ended_at=clock_timestamp(),end_reason='superseded' WHERE household_id=$1 AND id=$2 AND ended_at IS NULL")
                .bind(hid).bind(id).execute(&mut *conn).await?;
        } else {
            sqlx::query("DELETE FROM network_verified_sessions WHERE household_id=$1 AND id=$2")
                .bind(hid)
                .bind(id)
                .execute(&mut *conn)
                .await?;
        }
    }
    if next_role.is_none() {
        for (hid, id) in locked.closure.ids("E")? {
            sqlx::query("DELETE FROM network_device_enrollments WHERE household_id=$1 AND id=$2")
                .bind(hid)
                .bind(id)
                .execute(&mut *conn)
                .await?;
        }
    }
    if next_role.is_none() {
        for (hid, id) in locked.closure.ids("B")? {
            sqlx::query("DELETE FROM network_principal_bindings WHERE household_id=$1 AND id=$2")
                .bind(hid)
                .bind(id)
                .execute(&mut *conn)
                .await?;
        }
    }
    if next_role.is_none() {
        for row in locked.closure.rows.iter().filter(|r| r.kind == "N") {
            let hid = row
                .household
                .ok_or_else(|| ApiError::conflict("missing grant household"))?;
            sqlx::query(
                "DELETE FROM network_grants WHERE household_id=$1 AND user_id=$2 AND grant_name=$3",
            )
            .bind(hid)
            .bind(locked.user)
            .bind(&row.id)
            .execute(&mut *conn)
            .await?;
        }
    }
    for id in locked.closure.sessions()? {
        summary.sessions_revoked +=
            sqlx::query("DELETE FROM dashboard_sessions WHERE id=$1 AND user_id=$2")
                .bind(id)
                .bind(locked.user)
                .execute(&mut *conn)
                .await?
                .rows_affected();
    }
    if let Some(next_role) = next_role {
        sqlx::query("UPDATE dashboard_users SET role=$2 WHERE id=$1")
            .bind(locked.user)
            .bind(next_role)
            .execute(&mut *conn)
            .await?;
    } else {
        sqlx::query("DELETE FROM dashboard_users WHERE id=$1")
            .bind(locked.user)
            .execute(&mut *conn)
            .await?;
    }
    Ok(summary)
}

pub(crate) async fn create(
    pool: &PgPool,
    actor: Uuid,
    username: &str,
    hash: &str,
    role: &str,
    display: &str,
) -> ApiResult<Uuid> {
    create_inner(pool, Some(actor), username, hash, role, display).await
}
#[cfg(test)]
pub(crate) async fn fixture_create(
    pool: &PgPool,
    username: &str,
    hash: &str,
    role: &str,
    display: &str,
) -> ApiResult<Uuid> {
    create_inner(pool, None, username, hash, role, display).await
}

async fn create_inner(
    pool: &PgPool,
    actor: Option<Uuid>,
    username: &str,
    hash: &str,
    role: &str,
    display: &str,
) -> ApiResult<Uuid> {
    let mut tx = pool.begin().await?;
    enter(&mut tx).await?;
    if let Some(actor) = actor {
        require_admin(&mut tx, actor).await?;
    }
    let id = insert_user(&mut tx, username, hash, role, display).await?;
    tx.commit().await?;
    Ok(id)
}

pub(crate) async fn bootstrap(pool: &PgPool, username: &str, hash: &str) -> ApiResult<bool> {
    let mut tx = pool.begin().await?;
    enter(&mut tx).await?;
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM dashboard_users")
        .fetch_one(&mut *tx)
        .await?;
    if count != 0 {
        tx.commit().await?;
        return Ok(false);
    }
    insert_user(&mut tx, username, hash, "admin", "").await?;
    tx.commit().await?;
    Ok(true)
}

pub(crate) struct ProvisionIdentity<'a> {
    pub issuer: &'a str,
    pub subject: &'a str,
    pub username: &'a str,
    pub password_hash: &'a str,
    pub role: &'a str,
    pub preferred_username: Option<&'a str>,
    pub email: Option<&'a str>,
    pub name: Option<&'a str>,
}
/// Called after callback cryptographic validation. The fixed key covers first
/// provisioning for every mapped role, and the mapping is re-read after waiting.
pub(crate) async fn provision(pool: &PgPool, identity: ProvisionIdentity<'_>) -> ApiResult<Uuid> {
    let mut tx = pool.begin().await?;
    enter(&mut tx).await?;
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT user_id FROM dashboard_identities WHERE issuer=$1 AND subject=$2",
    )
    .bind(identity.issuer)
    .bind(identity.subject)
    .fetch_optional(&mut *tx)
    .await?;
    let user = if let Some(user) = existing {
        // Existing login never rewrites the role.
        user
    } else {
        let user = insert_user(
            &mut tx,
            identity.username,
            identity.password_hash,
            identity.role,
            identity.name.unwrap_or("").trim(),
        )
        .await?;
        // A concurrent identity-link operation may have claimed the unique key.
        // Never rebind it or commit an orphan user: conflict rolls everything back.
        sqlx::query("INSERT INTO dashboard_identities(issuer,subject,user_id,preferred_username,email,name,last_login_at) VALUES($1,$2,$3,$4,$5,$6,NOW())")
            .bind(identity.issuer).bind(identity.subject).bind(user).bind(identity.preferred_username)
            .bind(identity.email).bind(identity.name).execute(&mut *tx).await?;
        user
    };
    tx.commit().await?;
    Ok(user)
}

#[cfg(test)]
#[path = "lifecycle_tests.rs"]
mod tests;
