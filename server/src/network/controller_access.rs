//! Parent-owned service access review. Existing controller leases and identity
//! custody are reused; guests cannot choose endpoints, ports or rule documents.
use super::{
    controller_db as storage, controller_portal, controller_service as controllers,
    controller_setup, parent_session::ParentSession,
};
use crate::{
    error::{ApiError, ApiResult},
    http::AuthUser,
    state::AppState,
};
use axum::{
    extract::{DefaultBodyLimit, Extension, Path, State},
    http::HeaderMap,
    routing::{get, post},
    Json, Router,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{FromRow, PgConnection};
use std::sync::Arc;
use uuid::Uuid;
use vantyr_network_unifi::{
    session::SessionClient,
    session_firewall_execute::{
        FirewallCheckpoint, FirewallExecutor, FirewallJournal, FirewallPlan, CONTRACT,
    },
    ControllerIdentity,
};

fn stale() -> ApiError {
    ApiError::conflict("Network access needs a fresh review")
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    expected_revision: i64,
    expected_scope_revision: i64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    plan_id: Uuid,
    request_id: Uuid,
    approved: bool,
}
#[derive(FromRow)]
struct Record {
    scope_revision: i64,
    journal: Value,
    has_effects: bool,
    recovered: bool,
}
async fn record(conn: &mut PgConnection, hid: Uuid, cid: Uuid, pid: Uuid) -> ApiResult<Record> {
    sqlx::query_as("SELECT scope_revision,journal,has_effects,recovered FROM network_controller_firewall_changes WHERE household_id=$1 AND connection_id=$2 AND plan_id=$3 FOR UPDATE")
        .bind(hid).bind(cid).bind(pid).fetch_optional(conn).await?.ok_or_else(stale)
}
fn view(pid: Uuid, row: &Record) -> Value {
    json!({"plan_id":pid,"journal":row.journal,"has_effects":row.has_effects,
        "recovered":row.recovered,"client_verification":"pending"})
}
async fn connection(
    conn: &mut PgConnection,
    hid: Uuid,
    cid: Uuid,
    site: Option<&str>,
) -> ApiResult<storage::ConnectionRow> {
    let row = storage::lock_connection(conn, hid, cid)
        .await?
        .ok_or_else(stale)?;
    let sites: Vec<String> =
        serde_json::from_value(row.site_allowlist.clone()).map_err(|_| stale())?;
    if row.auth_kind != "session" || site.is_some_and(|site| !sites.iter().any(|s| s == site)) {
        return Err(stale());
    }
    Ok(row)
}
async fn history(
    Path((hid, cid)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let proof = ParentSession::from_request(&user, &headers, false)?;
    let mut tx = proof.begin(&s.db, hid).await?;
    connection(&mut tx, hid, cid, None).await?;
    let now = proof.authorize(&mut tx, hid, false).await?;
    controller_setup::expire_owned(&mut tx, hid, cid, now).await?;
    let rows:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('plan_id',f.plan_id,'operation_id',f.operation_id,'has_effects',f.has_effects,'recovered',f.recovered,'updated_at',f.updated_at,'plan',p.body,'state',o.state,'reason_code',o.reason_code,'client_verification','pending') FROM network_controller_firewall_changes f JOIN network_controller_plans p ON (p.household_id,p.connection_id,p.id)=(f.household_id,f.connection_id,f.plan_id) LEFT JOIN network_controller_operations o ON (o.household_id,o.connection_id,o.id)=(f.household_id,f.connection_id,f.operation_id) WHERE f.household_id=$1 AND f.connection_id=$2 ORDER BY f.updated_at DESC,f.plan_id DESC LIMIT 100")
        .bind(hid).bind(cid).fetch_all(&mut *tx).await?;
    proof.authorize(&mut tx, hid, false).await?;
    tx.commit().await?;
    Ok(Json(json!({"reviews":rows})))
}

async fn preview(
    Path((hid, cid)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    Json(body): Json<Preview>,
) -> ApiResult<Json<Value>> {
    let proof = ParentSession::from_request(&user, &headers, true)?;
    let mut tx = proof.begin(&s.db, hid).await?;
    let row = connection(&mut tx, hid, cid, None).await?;
    let scope = controller_portal::scope(&mut tx, hid, cid).await?;
    if body.expected_revision != row.revision
        || body.expected_scope_revision != scope.revision
        || scope.connection_revision != row.revision
    {
        return Err(stale());
    }
    connection(&mut tx, hid, cid, Some(&scope.site_id)).await?;
    proof.authorize(&mut tx, hid, false).await?;
    tx.commit().await?;
    let _permit = controllers::controller_io()?;
    let client =
        controllers::stored_session(&row, controllers::custody(&s.controller_credentials)?)?;
    let read = async {
        let version = client
            .application_version_for_site(&scope.site_id)
            .await
            .map_err(controllers::controller_error)?;
        let inventory = client
            .firewall_inventory(&scope.site_id)
            .await
            .map_err(controllers::controller_error)?;
        let flows = controller_portal::required_service_flows(&s, hid).await?;
        Ok::<_, ApiError>((version, inventory, flows))
    }
    .await;
    let _ = client.logout().await;
    let (version, inventory, flows) = read?;
    let mut tx = proof.begin(&s.db, hid).await?;
    let current = connection(&mut tx, hid, cid, Some(&scope.site_id)).await?;
    let current_scope = controller_portal::scope(&mut tx, hid, cid).await?;
    if current.revision != row.revision || current_scope.revision != scope.revision {
        return Err(stale());
    }
    controllers::require_idle(&mut tx, hid, cid).await?;
    let now = proof.authorize(&mut tx, hid, false).await?;
    let checks = inventory
        .assess(&scope.network.network_id, &flows)
        .map_err(controllers::controller_error)?;
    let plan = FirewallPlan::new(
        ControllerIdentity {
            authority: client.authority(),
            site_id: scope.site_id,
            application_version: version,
            api_doc_version: CONTRACT.into(),
        },
        scope.network.network_id,
        flows,
        &inventory,
        now,
    )
    .map_err(controllers::controller_error)?;
    storage::prune_expired_plans_on_conn(&mut tx, hid, cid, now).await?;
    if storage::count_plans(&mut tx, hid, cid).await? >= storage::TARGET_MAX_PLANS_PER_CONNECTION {
        return Err(stale());
    }
    let pid = Uuid::new_v4();
    let value = serde_json::to_value(&plan).map_err(|_| stale())?;
    storage::insert_plan(
        &mut tx,
        pid,
        hid,
        cid,
        row.revision,
        &value,
        &plan.fingerprint,
        plan.expires_at,
        Some(proof.user()),
    )
    .await?;
    let journal = serde_json::to_value(FirewallJournal::new(&plan)).map_err(|_| stale())?;
    sqlx::query("INSERT INTO network_controller_firewall_changes(household_id,connection_id,plan_id,scope_revision,journal) VALUES($1,$2,$3,$4,$5)")
        .bind(hid).bind(cid).bind(pid).bind(scope.revision).bind(journal).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(
        json!({"plan_id":pid,"plan":value,"checks":checks,"connection_revision":row.revision,
        "scope_revision":scope.revision,"client_verification":"pending"}),
    ))
}
struct Run<'a> {
    s: &'a AppState,
    proof: &'a ParentSession,
    hid: Uuid,
    cid: Uuid,
    pid: Uuid,
    op: Uuid,
    revision: i64,
    scope_revision: i64,
    plan: &'a FirewallPlan,
    client: &'a SessionClient,
    recovery: bool,
}
#[async_trait::async_trait]
impl FirewallCheckpoint for Run<'_> {
    async fn save(
        &self,
        journal: &FirewallJournal,
    ) -> Result<DateTime<Utc>, vantyr_network_unifi::Error> {
        self.persist(journal)
            .await
            .map_err(|_| vantyr_network_unifi::Error::AuthDenied)
    }
}
impl Run<'_> {
    async fn persist(&self, journal: &FirewallJournal) -> ApiResult<DateTime<Utc>> {
        let mut tx = self.proof.begin(&self.s.db, self.hid).await?;
        let row = connection(
            &mut tx,
            self.hid,
            self.cid,
            Some(&self.plan.identity.site_id),
        )
        .await?;
        if row.revision != self.revision {
            return Err(stale());
        }
        if !self.recovery {
            let scope = controller_portal::scope(&mut tx, self.hid, self.cid).await?;
            if scope.revision != self.scope_revision
                || scope.network.network_id != self.plan.network_id
            {
                return Err(stale());
            }
        }
        let now = self.proof.authorize(&mut tx, self.hid, false).await?;
        self.plan
            .validate(self.client, now, self.recovery)
            .map_err(controllers::controller_error)?;
        let op=sqlx::query("UPDATE network_controller_operations SET lease_expires_at=$4+interval '90 seconds' WHERE household_id=$1 AND connection_id=$2 AND id=$3 AND state='running' AND lease_expires_at>$4")
            .bind(self.hid).bind(self.cid).bind(self.op).bind(now).execute(&mut *tx).await?;
        if op.rows_affected() != 1 {
            return Err(stale());
        }
        let value = serde_json::to_value(journal).map_err(|_| stale())?;
        let effects = journal.rules.iter().any(|r| r.create_started)
            || journal.orders.iter().any(|r| r.started);
        let changed=sqlx::query("UPDATE network_controller_firewall_changes SET journal=$5,has_effects=$6,recovered=$7,updated_at=clock_timestamp() WHERE household_id=$1 AND connection_id=$2 AND plan_id=$3 AND operation_id=$4")
            .bind(self.hid).bind(self.cid).bind(self.pid).bind(self.op).bind(value).bind(effects).bind(journal.recovered).execute(&mut *tx).await?;
        if changed.rows_affected() != 1 {
            return Err(stale());
        }
        tx.commit().await?;
        Ok(now)
    }
}
async fn change(
    s: Arc<AppState>,
    user: AuthUser,
    headers: HeaderMap,
    hid: Uuid,
    cid: Uuid,
    body: Change,
    recovery: bool,
) -> ApiResult<Json<Value>> {
    let proof = ParentSession::from_request(&user, &headers, true)?;
    if !body.approved || body.plan_id.is_nil() || body.request_id.is_nil() {
        return Err(ApiError::bad_request(
            "Review and approve the network access change first",
        ));
    }
    let _permit = controllers::controller_io()?;
    let request_hash = crate::auth::secrets::sha256_hex_bytes(
        &serde_json::to_vec(&json!({"plan_id":body.plan_id,"recovery":recovery,"approved":true}))
            .map_err(|_| stale())?,
    );
    let mut tx = proof.begin(&s.db, hid).await?;
    let row = connection(&mut tx, hid, cid, None).await?;
    if recovery && sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM network_controller_enterprise_changes WHERE household_id=$1 AND connection_id=$2 AND has_effects AND NOT recovered)")
        .bind(hid).bind(cid).fetch_one(&mut *tx).await? {
        return Err(ApiError::conflict("Restore personal Wi-Fi before removing its network access"));
    }

    let now = proof.authorize(&mut tx, hid, false).await?;
    controller_setup::expire_owned(&mut tx, hid, cid, now).await?;
    if let Some(prior) =
        storage::find_operation_by_request(&mut tx, hid, cid, body.request_id).await?
    {
        if prior.request_sha256 != request_hash {
            return Err(stale());
        }
        let saved = record(&mut tx, hid, cid, body.plan_id).await?;
        tx.commit().await?;
        return Ok(Json(
            json!({"operation_id":prior.id,"state":prior.state,"access":view(body.plan_id,&saved)}),
        ));
    }
    controllers::require_idle(&mut tx, hid, cid).await?;
    let saved = storage::find_plan(&mut tx, hid, cid, body.plan_id)
        .await?
        .ok_or_else(stale)?;
    let plan: FirewallPlan = serde_json::from_value(saved.body).map_err(|_| stale())?;
    if plan.fingerprint != saved.fingerprint
        || (!recovery && saved.connection_revision != row.revision)
    {
        return Err(stale());
    }
    connection(&mut tx, hid, cid, Some(&plan.identity.site_id)).await?;
    let saved = record(&mut tx, hid, cid, body.plan_id).await?;
    let mut journal: FirewallJournal =
        serde_json::from_value(saved.journal).map_err(|_| stale())?;
    if !recovery {
        let scope = controller_portal::scope(&mut tx, hid, cid).await?;
        if scope.revision != saved.scope_revision
            || scope.connection_revision != row.revision
            || scope.network.network_id != plan.network_id
        {
            return Err(stale());
        }
    }
    let client =
        controllers::stored_session(&row, controllers::custody(&s.controller_credentials)?)?;
    plan.validate(&client, now, recovery)
        .map_err(controllers::controller_error)?;
    if storage::count_operations(&mut tx, hid, cid).await?
        >= storage::TARGET_MAX_OPERATIONS_PER_CONNECTION
    {
        return Err(stale());
    }
    let op = Uuid::new_v4();
    let kind = if recovery { "rollback" } else { "apply" };
    if !matches!(
        storage::reserve_operation(
            &mut tx,
            &storage::NewOperation {
                id: op,
                household_id: hid,
                connection_id: cid,
                plan_id: body.plan_id,
                kind,
                request_id: body.request_id,
                request_sha256: &request_hash,
                lease_expires_at: now + chrono::Duration::seconds(90)
            }
        )
        .await?,
        storage::ReserveOutcome::Reserved(_)
    ) {
        return Err(stale());
    }
    sqlx::query("UPDATE network_controller_firewall_changes SET operation_id=$4 WHERE household_id=$1 AND connection_id=$2 AND plan_id=$3")
        .bind(hid).bind(cid).bind(body.plan_id).bind(op).execute(&mut *tx).await?;
    tx.commit().await?;
    let run = Run {
        s: &s,
        proof: &proof,
        hid,
        cid,
        pid: body.plan_id,
        op,
        revision: row.revision,
        scope_revision: saved.scope_revision,
        plan: &plan,
        client: &client,
        recovery,
    };
    let result = async {
        if !recovery && controller_portal::required_service_flows(&s, hid).await? != plan.flows {
            return Err(stale());
        }
        tokio::time::timeout(std::time::Duration::from_secs(60), async {
            if recovery {
                FirewallExecutor::new(&client)
                    .rollback(&plan, &mut journal, &run, now)
                    .await
            } else {
                FirewallExecutor::new(&client)
                    .apply(&plan, &mut journal, &run, now)
                    .await
            }
        })
        .await
        .map_err(|_| stale())?
        .map_err(controllers::controller_error)
    }
    .await;
    let _ = client.logout().await;
    let mut tx = s.db.begin().await?;
    super::db::lock_household(&mut tx, hid).await?;
    storage::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(stale)?;
    let latest = record(&mut tx, hid, cid, body.plan_id).await?;
    let finished: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut *tx)
        .await?;
    let terminal = if result.is_ok() {
        if recovery {
            "restored_verified"
        } else {
            "applied_verified"
        }
    } else if latest.has_effects {
        "uncertain"
    } else {
        "rejected"
    };
    if !storage::finalize_operation(
        &mut tx,
        hid,
        cid,
        op,
        kind,
        terminal,
        Some(if result.is_ok() {
            "network_access_fields_verified"
        } else {
            "network_access_needs_check"
        }),
        finished,
    )
    .await?
    {
        return Err(stale());
    }
    tx.commit().await?;
    Ok(Json(
        json!({"operation_id":op,"state":terminal,"access":view(body.plan_id,&latest)}),
    ))
}
async fn apply(
    Path((hid, cid)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    Json(body): Json<Change>,
) -> ApiResult<Json<Value>> {
    change(s, user, headers, hid, cid, body, false).await
}
async fn recover(
    Path((hid, cid)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    Json(body): Json<Change>,
) -> ApiResult<Json<Value>> {
    change(s, user, headers, hid, cid, body, true).await
}
pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/network/households/{hid}/controllers/{cid}/access",
            get(history),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/access/preview",
            post(preview),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/access/apply",
            post(apply),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/access/recover",
            post(recover),
        )
        .layer(DefaultBodyLimit::max(16 * 1024))
}
