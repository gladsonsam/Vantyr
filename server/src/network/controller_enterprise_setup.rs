//! Parent-reviewed personal Wi-Fi switch. Public reviews and private encrypted
//! recovery snapshots share the existing controller operation lease.
use super::controller_custody::EnterpriseScope;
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
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{FromRow, PgConnection};
use std::sync::Arc;
use uuid::Uuid;
use vantyr_network_unifi::{
    session::SessionClient,
    session_enterprise_execute::{
        EnterpriseCheckpoint, EnterpriseExecutor, EnterpriseJournal, EnterprisePlan,
        EnterpriseReview, CONTRACT,
    },
    ControllerIdentity,
};

fn stale() -> ApiError {
    ApiError::conflict("Personal Wi-Fi needs a fresh review")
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
    #[serde(default)]
    acknowledge_absent_profile: bool,
}
#[derive(FromRow)]
struct Record {
    scope_revision: i64,
    journal: Value,
    has_effects: bool,
    recovered: bool,
    service_fingerprint: String,
    credential_key_id: Uuid,
    backup_ciphertext: Vec<u8>,
}
async fn record(conn: &mut PgConnection, hid: Uuid, cid: Uuid, pid: Uuid) -> ApiResult<Record> {
    sqlx::query_as("SELECT scope_revision,journal,has_effects,recovered,service_fingerprint,credential_key_id,backup_ciphertext FROM network_controller_enterprise_changes WHERE household_id=$1 AND connection_id=$2 AND plan_id=$3 FOR UPDATE")
        .bind(hid).bind(cid).bind(pid).fetch_optional(conn).await?.ok_or_else(stale)
}
fn view(pid: Uuid, row: &Record) -> Value {
    json!({"plan_id":pid,"journal":row.journal,"has_effects":row.has_effects,
        "recovered":row.recovered,"phone_verification":"pending"})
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
fn configuration(
    s: &AppState,
    hid: Uuid,
) -> ApiResult<super::controller_enterprise_runtime::Configuration> {
    let config = s
        .personal_wifi
        .as_ref()
        .ok_or_else(|| ApiError::conflict("Set up personal Wi-Fi authentication first"))?
        .read()?;
    if config.home() != hid {
        return Err(ApiError::forbidden());
    }
    Ok(config)
}
/// Internal read witness for composing the welcome page with the approved
/// account-sign-in change. It cannot be supplied by a browser or inferred
/// from the SSID name, address or a historical success alone.
pub(super) async fn applied_creation_transition(
    s: &AppState,
    hid: Uuid,
    cid: Uuid,
    creation: Uuid,
    network: &str,
    wifi: &str,
) -> ApiResult<Option<(EnterprisePlan, EnterpriseJournal)>> {
    let mut tx = s.db.begin().await?;
    super::db::lock_household(&mut tx, hid).await?;
    let rows:Vec<(Uuid,String,i64,i64,Uuid,Vec<u8>,Value,Value)>=sqlx::query_as(
        "SELECT f.plan_id,o.state,p.connection_revision,f.scope_revision,f.credential_key_id,f.backup_ciphertext,f.journal,p.body FROM network_controller_enterprise_changes f JOIN network_controller_plans p ON (p.household_id,p.connection_id,p.id)=(f.household_id,f.connection_id,f.plan_id) JOIN network_controller_operations o ON (o.household_id,o.connection_id,o.id)=(f.household_id,f.connection_id,f.operation_id) WHERE f.household_id=$1 AND f.connection_id=$2 AND f.has_effects AND NOT f.recovered AND f.journal->>'applied'='true' ORDER BY f.updated_at DESC,f.plan_id DESC LIMIT 2")
        .bind(hid).bind(cid).fetch_all(&mut *tx).await?;
    if rows.is_empty() {
        tx.commit().await?;
        return Ok(None);
    }
    let saved = controller_portal::scope(&mut tx, hid, cid).await?;
    let current = connection(&mut tx, hid, cid, Some(&saved.site_id)).await?;
    if rows.len() != 1
        || saved.network.creation_plan_id != Some(creation)
        || saved.network.network_id != network
        || saved.connection_revision != current.revision
    {
        return Err(stale());
    }
    let (pid, state, revision, scope_revision, key, cipher, journal, body) =
        rows.into_iter().next().ok_or_else(stale)?;
    if !matches!(state.as_str(), "applied_verified" | "already_applied")
        || revision != current.revision
        || scope_revision != saved.revision
    {
        return Err(stale());
    }
    let service = configuration(s, hid)?;
    let fingerprint: String=sqlx::query_scalar("SELECT service_fingerprint FROM network_controller_enterprise_changes WHERE household_id=$1 AND connection_id=$2 AND plan_id=$3")
        .bind(hid).bind(cid).bind(pid).fetch_one(&mut *tx).await?;
    if fingerprint != service.fingerprint() {
        return Err(stale());
    }
    let store = controllers::custody(&s.controller_credentials)?;
    if store.key_id() != key {
        return Err(stale());
    }
    let secret = store
        .unseal_enterprise(
            EnterpriseScope {
                household_id: hid,
                connection_id: cid,
                plan_id: pid,
            },
            &cipher,
        )
        .map_err(|_| stale())?;
    let secret = SecretString::from(
        std::str::from_utf8(secret.expose())
            .map_err(|_| stale())?
            .to_owned(),
    );
    let plan =
        EnterprisePlan::from_private_backup(&secret).map_err(controllers::controller_error)?;
    let review: EnterpriseReview = serde_json::from_value(body).map_err(|_| stale())?;
    if plan.review() != &review
        || review.wifi_id != wifi
        || review.network_id != network
        || review.identity.site_id != saved.site_id
    {
        return Err(stale());
    }
    let journal: EnterpriseJournal = serde_json::from_value(journal).map_err(|_| stale())?;
    tx.commit().await?;
    Ok(Some((plan, journal)))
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
    let rows:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('plan_id',f.plan_id,'operation_id',f.operation_id,'has_effects',f.has_effects,'recovered',f.recovered,'updated_at',f.updated_at,'plan',p.body,'state',o.state,'reason_code',o.reason_code,'phone_verification','pending') FROM network_controller_enterprise_changes f JOIN network_controller_plans p ON (p.household_id,p.connection_id,p.id)=(f.household_id,f.connection_id,f.plan_id) LEFT JOIN network_controller_operations o ON (o.household_id,o.connection_id,o.id)=(f.household_id,f.connection_id,f.operation_id) WHERE f.household_id=$1 AND f.connection_id=$2 ORDER BY f.updated_at DESC,f.plan_id DESC LIMIT 100")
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
    if sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM network_controller_enterprise_changes WHERE household_id=$1 AND connection_id=$2 AND has_effects AND NOT recovered)")
        .bind(hid).bind(cid).fetch_one(&mut *tx).await? {return Err(ApiError::conflict("Check the current personal Wi-Fi setup first"));}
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
    let service = configuration(&s, hid)?;
    let read = async {
        let version = client
            .application_version_for_site(&scope.site_id)
            .await
            .map_err(controllers::controller_error)?;
        let inventory = client
            .enterprise_inventory(&scope.site_id)
            .await
            .map_err(controllers::controller_error)?;
        let candidate = inventory
            .candidate(&scope.network.network_id, service.wifi())
            .map_err(controllers::controller_error)?;
        let addresses: std::collections::BTreeSet<_> = candidate
            .access_points
            .iter()
            .filter_map(|a| a.address)
            .collect();
        if service.network() != scope.network.network_id
            || !scope.network.wifi_ssids.contains(&candidate.label)
            || addresses != service.nas().into_iter().collect()
        {
            return Err(stale());
        }
        Ok::<_, ApiError>((version, inventory))
    }
    .await;
    let _ = client.logout().await;
    let (version, inventory) = read?;
    let mut tx = proof.begin(&s.db, hid).await?;
    let current = connection(&mut tx, hid, cid, Some(&scope.site_id)).await?;
    let current_scope = controller_portal::scope(&mut tx, hid, cid).await?;
    if current.revision != row.revision || current_scope.revision != scope.revision {
        return Err(stale());
    }
    controllers::require_idle(&mut tx, hid, cid).await?;
    let now = proof.authorize(&mut tx, hid, false).await?;
    if configuration(&s, hid)?.fingerprint() != service.fingerprint() {
        return Err(stale());
    }
    let plan = EnterprisePlan::new(
        ControllerIdentity {
            authority: client.authority(),
            site_id: scope.site_id,
            application_version: version,
            api_doc_version: CONTRACT.into(),
        },
        &scope.network.network_id,
        service.wifi(),
        &inventory,
        service.address(),
        service.port(),
        service.secret(),
        now,
    )
    .map_err(controllers::controller_error)?;
    storage::prune_expired_plans_on_conn(&mut tx, hid, cid, now).await?;
    if storage::count_plans(&mut tx, hid, cid).await? >= storage::TARGET_MAX_PLANS_PER_CONNECTION {
        return Err(stale());
    }
    let pid = Uuid::new_v4();
    let value = serde_json::to_value(plan.review()).map_err(|_| stale())?;
    storage::insert_plan(
        &mut tx,
        pid,
        hid,
        cid,
        row.revision,
        &value,
        &plan.review().fingerprint,
        plan.review().expires_at,
        Some(proof.user()),
    )
    .await?;
    let journal = serde_json::to_value(EnterpriseJournal::new(&plan)).map_err(|_| stale())?;
    let store = controllers::custody(&s.controller_credentials)?;
    let scope_key = EnterpriseScope {
        household_id: hid,
        connection_id: cid,
        plan_id: pid,
    };
    let backup = plan
        .private_backup()
        .map_err(controllers::controller_error)?;
    let cipher = store
        .seal_enterprise(scope_key, backup.expose_secret().as_bytes())
        .map_err(|_| stale())?;
    sqlx::query("INSERT INTO network_controller_enterprise_changes(household_id,connection_id,plan_id,scope_revision,service_fingerprint,credential_key_id,backup_ciphertext,journal) VALUES($1,$2,$3,$4,$5,$6,$7,$8)")
        .bind(hid).bind(cid).bind(pid).bind(scope.revision).bind(service.fingerprint()).bind(store.key_id()).bind(cipher).bind(journal).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(
        json!({"plan_id":pid,"plan":value,"service":service.view(),"connection_revision":row.revision,
        "scope_revision":scope.revision,"phone_verification":"pending"}),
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
    plan: &'a EnterprisePlan,
    client: &'a SessionClient,
    recovery: bool,
    service_fingerprint: &'a str,
}
#[async_trait::async_trait]
impl EnterpriseCheckpoint for Run<'_> {
    async fn save(
        &self,
        journal: &EnterpriseJournal,
    ) -> Result<DateTime<Utc>, vantyr_network_unifi::Error> {
        self.persist(journal)
            .await
            .map_err(|_| vantyr_network_unifi::Error::AuthDenied)
    }
}
impl Run<'_> {
    async fn persist(&self, journal: &EnterpriseJournal) -> ApiResult<DateTime<Utc>> {
        let mut tx = self.proof.begin(&self.s.db, self.hid).await?;
        let row = connection(
            &mut tx,
            self.hid,
            self.cid,
            Some(&self.plan.review().identity.site_id),
        )
        .await?;
        if row.revision != self.revision {
            return Err(stale());
        }
        if !self.recovery {
            let scope = controller_portal::scope(&mut tx, self.hid, self.cid).await?;
            if scope.revision != self.scope_revision
                || scope.network.network_id != self.plan.review().network_id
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
        let effects = journal.profile_create_started || journal.security_write_started;
        if !self.recovery
            && configuration(self.s, self.hid)?.fingerprint() != self.service_fingerprint
        {
            return Err(stale());
        }
        let changed=sqlx::query("UPDATE network_controller_enterprise_changes SET journal=$5,has_effects=$6,recovered=$7,updated_at=clock_timestamp() WHERE household_id=$1 AND connection_id=$2 AND plan_id=$3 AND operation_id=$4")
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
    if !body.approved
        || body.plan_id.is_nil()
        || body.request_id.is_nil()
        || (body.acknowledge_absent_profile && !recovery)
    {
        return Err(ApiError::bad_request(
            "Review and approve personal Wi-Fi first",
        ));
    }
    let _permit = controllers::controller_io()?;
    let mut request = json!({"plan_id":body.plan_id,"recovery":recovery,"approved":true});
    if body.acknowledge_absent_profile {
        request["acknowledge_absent_profile"] = json!(true);
    }
    let request_hash =
        crate::auth::secrets::sha256_hex_bytes(&serde_json::to_vec(&request).map_err(|_| stale())?);
    let mut tx = proof.begin(&s.db, hid).await?;
    let row = connection(&mut tx, hid, cid, None).await?;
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
            json!({"operation_id":prior.id,"state":prior.state,"personal_wifi":view(body.plan_id,&saved)}),
        ));
    }
    controllers::require_idle(&mut tx, hid, cid).await?;
    if !recovery && sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM network_controller_enterprise_changes WHERE household_id=$1 AND connection_id=$2 AND plan_id<>$3 AND has_effects AND NOT recovered)")
        .bind(hid).bind(cid).bind(body.plan_id).fetch_one(&mut *tx).await? {return Err(stale());}
    let saved = storage::find_plan(&mut tx, hid, cid, body.plan_id)
        .await?
        .ok_or_else(stale)?;
    let saved_review: EnterpriseReview = serde_json::from_value(saved.body).map_err(|_| stale())?;
    if saved_review.fingerprint != saved.fingerprint
        || (!recovery && saved.connection_revision != row.revision)
    {
        return Err(stale());
    }
    connection(&mut tx, hid, cid, Some(&saved_review.identity.site_id)).await?;
    let saved = record(&mut tx, hid, cid, body.plan_id).await?;
    let store = controllers::custody(&s.controller_credentials)?;
    if store.key_id() != saved.credential_key_id {
        return Err(stale());
    }
    let backup = store
        .unseal_enterprise(
            EnterpriseScope {
                household_id: hid,
                connection_id: cid,
                plan_id: body.plan_id,
            },
            &saved.backup_ciphertext,
        )
        .map_err(|_| stale())?;
    let private = SecretString::from(
        std::str::from_utf8(backup.expose())
            .map_err(|_| stale())?
            .to_owned(),
    );
    let plan =
        EnterprisePlan::from_private_backup(&private).map_err(controllers::controller_error)?;
    if plan.review() != &saved_review {
        return Err(stale());
    }
    let mut journal: EnterpriseJournal =
        serde_json::from_value(saved.journal).map_err(|_| stale())?;
    if !recovery {
        let scope = controller_portal::scope(&mut tx, hid, cid).await?;
        if scope.revision != saved.scope_revision
            || scope.connection_revision != row.revision
            || scope.network.network_id != plan.review().network_id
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
    sqlx::query("UPDATE network_controller_enterprise_changes SET operation_id=$4 WHERE household_id=$1 AND connection_id=$2 AND plan_id=$3")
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
        service_fingerprint: &saved.service_fingerprint,
    };
    let result = async {
        if !recovery && configuration(&s, hid)?.fingerprint() != saved.service_fingerprint {
            return Err(stale());
        }
        if !recovery {
            let flows = controller_portal::required_service_flows(&s, hid).await?;
            let inventory = client
                .firewall_inventory(&plan.review().identity.site_id)
                .await
                .map_err(controllers::controller_error)?;
            let checks = inventory
                .assess(&plan.review().network_id, &flows)
                .map_err(controllers::controller_error)?;
            if checks.iter().any(|c| {
                !matches!(
                    c.access,
                    vantyr_network_unifi::session_firewall::Access::SameSubnet
                        | vantyr_network_unifi::session_firewall::Access::AllowedByPolicy
                )
            }) {
                return Err(ApiError::conflict(
                    "Confirm the required network access before switching sign-in",
                ));
            }
        }
        tokio::time::timeout(std::time::Duration::from_secs(60), async {
            if recovery {
                if body.acknowledge_absent_profile {
                    EnterpriseExecutor::new(&client)
                        .rollback_confirming_absent_profile(&plan, &mut journal, &run, now)
                        .await
                } else {
                    EnterpriseExecutor::new(&client)
                        .rollback(&plan, &mut journal, &run, now)
                        .await
                }
            } else {
                EnterpriseExecutor::new(&client)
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
            "personal_wifi_fields_verified"
        } else {
            "personal_wifi_needs_check"
        }),
        finished,
    )
    .await?
    {
        return Err(stale());
    }
    tx.commit().await?;
    Ok(Json(
        json!({"operation_id":op,"state":terminal,"personal_wifi":view(body.plan_id,&latest)}),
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
            "/network/households/{hid}/controllers/{cid}/enterprise",
            get(history),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/enterprise/preview",
            post(preview),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/enterprise/apply",
            post(apply),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/enterprise/recover",
            post(recover),
        )
        .layer(DefaultBodyLimit::max(16 * 1024))
}
