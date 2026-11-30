//! Parent-reviewed UniFi DNS changes. Plans live in trusted server storage;
//! callers send IDs, never a replacement controller document. All remote
//! writes use the existing guarded adapter and are attempted once.

use std::{net::SocketAddr, time::Duration};

use chrono::{DateTime, Utc};
use hickory_resolver::{
    config::{ConnectionConfig, NameServerConfig, ResolveHosts, ResolverConfig, ResolverOpts},
    net::runtime::TokioRuntimeProvider,
    proto::rr::RecordType,
    Resolver,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use uuid::Uuid;
use vantyr_network_unifi::{
    config::validate_resource_id, plan, ControllerIdentity, DependencyEvidence, Discovery,
    HttpTransport, PlanDisposition, RemoteExecutor, RemoteState, SetupInputs, SetupPlan,
    WorkerEndpoint, API_DOC_VERSION,
};

use super::{authz, controller_db as storage, controller_service as service, db};
use crate::{
    error::{ApiError, ApiResult},
    state::AppState,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewRequest {
    pub expected_revision: i64,
    pub site_id: String,
    pub network_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeRequest {
    pub plan_id: Uuid,
    pub request_id: Uuid,
    #[serde(default)]
    pub approved: bool,
}

#[derive(Clone, Copy)]
pub enum Action {
    Apply,
    Verify,
    Rollback,
}
impl Action {
    fn code(self) -> &'static str {
        match self {
            Self::Apply => "apply",
            Self::Verify => "verify",
            Self::Rollback => "rollback",
        }
    }
}

async fn clock(conn: &mut PgConnection) -> ApiResult<DateTime<Utc>> {
    Ok(sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(conn)
        .await?)
}

/// Only the bundled endpoint selected by the operator can be probed. A
/// browser cannot turn this check into a network scanner or select another
/// home's resolver.
pub(super) async fn dns_address(state: &AppState, hid: Uuid) -> ApiResult<SocketAddr> {
    let target = state
        .local_appliance
        .as_ref()
        .ok_or_else(|| ApiError::bad_request("Connect home DNS before setting up the router"))?
        .planning_endpoint(hid)
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::bad_request("Connect home DNS before setting up the router"))?;
    let owned: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_gateways WHERE household_id=$1 AND id=$2 AND kind='dns' AND enabled AND revoked_at IS NULL)")
        .bind(hid).bind(target.0).fetch_one(&state.db).await?;
    if !owned {
        return Err(ApiError::forbidden());
    }
    Ok(target.1)
}

async fn dns_reply(address: SocketAddr, tcp: bool) -> bool {
    let mut connection = if tcp {
        ConnectionConfig::tcp()
    } else {
        ConnectionConfig::udp()
    };
    let mut server = if tcp {
        NameServerConfig::tcp(address.ip())
    } else {
        NameServerConfig::udp(address.ip())
    };
    connection.port = address.port();
    server.connections = vec![connection]; // Standard LAN port53 in production.
    let config = ResolverConfig::from_name_servers(vec![server]);
    let mut options = ResolverOpts::default();
    options.use_hosts_file = ResolveHosts::Never;
    options.cache_size = 0;
    options.attempts = 1;
    options.timeout = Duration::from_secs(2);
    let Ok(resolver) = Resolver::builder_with_config(config, TokioRuntimeProvider::default())
        .with_options(options)
        .build()
    else {
        return false;
    };
    // Maintained framing/query validation, no system resolver or fallback.
    matches!(
        tokio::time::timeout(
            Duration::from_secs(2),
            resolver.lookup("example.org.", RecordType::A)
        )
        .await,
        Ok(Ok(_))
    )
}

pub(super) async fn dns_check(address: SocketAddr) -> Value {
    let (udp, tcp) = tokio::join!(dns_reply(address, false), dns_reply(address, true));
    json!({"address":address.ip(),"port":address.port(),"udp":udp,"tcp":tcp,"checked_at":Utc::now(),"vantage":"server"})
}

pub(super) fn answered(check: &Value) -> bool {
    check["udp"] == true && check["tcp"] == true
}

async fn current_revision(
    conn: &mut PgConnection,
    hid: Uuid,
    cid: Uuid,
    expected: i64,
) -> ApiResult<()> {
    let row = storage::lock_connection(conn, hid, cid)
        .await?
        .ok_or_else(|| ApiError::not_found("Router connection not found"))?;
    if row.revision != expected {
        return Err(ApiError::conflict(
            "Router connection changed; refresh the preview",
        ));
    }
    Ok(())
}

/// Construct one-network changes from a fresh, verified controller read. The
/// connection ID comes from the scoped route, never from a plan document.
pub async fn preview_for(
    state: &AppState,
    hid: Uuid,
    uid: Uuid,
    cid: Uuid,
    request: PreviewRequest,
) -> ApiResult<Value> {
    if request.expected_revision <= 0 {
        return Err(ApiError::bad_request("Invalid router revision"));
    }
    for id in [&request.site_id, &request.network_id] {
        validate_resource_id(id).map_err(|_| ApiError::bad_request("Invalid network selection"))?;
    }
    let row = service::read_authorized(&state.db, hid, uid, cid).await?;
    preview_row(state, hid, uid, row, request).await
}

async fn preview_row(
    state: &AppState,
    hid: Uuid,
    uid: Uuid,
    row: storage::ConnectionRow,
    request: PreviewRequest,
) -> ApiResult<Value> {
    if row.revision != request.expected_revision {
        return Err(ApiError::conflict("Router connection changed; refresh it"));
    }
    let _permit = service::controller_io()?;
    enum Observed {
        Integration(
            vantyr_network_unifi::ControllerConfig,
            vantyr_network_unifi::ApplicationInfo,
            vantyr_network_unifi::NetworkObservation,
        ),
        Session(
            String,
            Option<String>,
            vantyr_network_unifi::session::SessionNetwork,
        ),
    }
    let observed = if row.auth_kind == "session" {
        let client =
            service::stored_session(&row, service::custody(&state.controller_credentials)?)?;
        let result = async {
            let version = client
                .application_version_for_site(&request.site_id)
                .await?;
            let network = client
                .network(&request.site_id, &request.network_id)
                .await?;
            Ok::<_, vantyr_network_unifi::Error>((version, network))
        }
        .await;
        let _ = client.logout().await;
        let (version, network) = result.map_err(service::controller_error)?;
        Observed::Session(client.authority(), version, network)
    } else {
        let config =
            service::stored_config(&row, service::custody(&state.controller_credentials)?)?;
        let transport = HttpTransport::new(&config).map_err(service::controller_error)?;
        let discovery = Discovery::new(&config, &transport);
        let info = discovery.info().await.map_err(service::controller_error)?;
        let network = discovery
            .network_detail(&request.site_id, &request.network_id)
            .await
            .map_err(service::controller_error)?;
        Observed::Integration(config, info, network)
    };
    let address = dns_address(state, hid).await?;
    let check = dns_check(address).await;
    let mut tx = state.db.begin().await?;
    service::require_admin(&mut tx, hid, uid).await?;
    current_revision(&mut tx, hid, row.id, row.revision).await?;
    service::require_idle(&mut tx, hid, row.id).await?;
    let now = clock(&mut tx).await?;
    let plan = match observed {
        Observed::Session(authority, version, network) => {
            vantyr_network_unifi::session_setup::plan(
                ControllerIdentity {
                    authority,
                    site_id: request.site_id,
                    application_version: version,
                    api_doc_version: vantyr_network_unifi::session_setup::CONTRACT.into(),
                },
                network,
                address.ip(),
                answered(&check),
                now,
            )
            .map_err(service::controller_error)?
        }
        Observed::Integration(config, info, network) => plan(&SetupInputs {
            identity: ControllerIdentity {
                authority: config.authority().to_owned(),
                site_id: request.site_id,
                application_version: Some(info.application_version),
                api_doc_version: API_DOC_VERSION.to_owned(),
            },
            networks: vec![network],
            workers: vec![WorkerEndpoint {
                label: "Home DNS".into(),
                ipv4: address.is_ipv4().then_some(address.ip()),
                ipv6: address.is_ipv6().then_some(address.ip()),
            }],
            dependency_evidence: DependencyEvidence {
                vantyr_dns_reachable: answered(&check),
                external_port_53_mapped_to_worker: answered(&check),
            },
            // Documented adapter, not proof of the API key's write permission.
            api_update_supported: true,
            operator_approved_dns_override: true,
            now,
            ttl_secs: 300,
        })
        .map_err(service::controller_error)?,
    };
    let body = serde_json::to_value(&plan)
        .map_err(|_| ApiError::bad_request("Router preview is unavailable"))?;
    if serde_json::to_vec(&body)
        .map_err(|_| ApiError::bad_request("Router preview is unavailable"))?
        .len()
        > 32 * 1024
    {
        return Err(ApiError::bad_request(
            "Router preview exceeds the size limit",
        ));
    }
    storage::prune_expired_plans_on_conn(&mut tx, hid, row.id, now).await?;
    if storage::count_plans(&mut tx, hid, row.id).await? >= storage::TARGET_MAX_PLANS_PER_CONNECTION
    {
        return Err(ApiError::conflict("Router preview history is full"));
    }
    let id = Uuid::new_v4();
    storage::insert_plan(
        &mut tx,
        id,
        hid,
        row.id,
        row.revision,
        &body,
        &plan.fingerprint,
        plan.expires_at,
        Some(uid),
    )
    .await?;
    tx.commit().await?;
    Ok(json!({"id":id,"plan":body,"dns_check":check,"connection_revision":row.revision}))
}

fn operation(row: &storage::OperationRow) -> Value {
    json!({"id":row.id,"plan_id":row.plan_id,"kind":row.kind,"state":row.state,
        "reason_code":row.reason_code,"started_at":row.started_at,"finished_at":row.finished_at})
}

pub(super) async fn expire_owned(
    conn: &mut PgConnection,
    hid: Uuid,
    cid: Uuid,
    now: DateTime<Utc>,
) -> ApiResult<()> {
    sqlx::query("UPDATE network_controller_operations SET state='uncertain',reason_code='lease_expired',finished_at=$3 WHERE household_id=$1 AND connection_id=$2 AND state='running' AND lease_expires_at<=$3")
        .bind(hid).bind(cid).bind(now).execute(conn).await?;
    Ok(())
}

/// Read-only status also exposes process-loss recovery, without retrying a
/// controller write. A later explicit Verify can reconcile uncertain state.
pub async fn history(state: &AppState, hid: Uuid, uid: Uuid, cid: Uuid) -> ApiResult<Value> {
    history_for(state, hid, uid, cid, None, None).await
}
pub(super) async fn portal_history(
    state: &AppState,
    hid: Uuid,
    cid: Uuid,
    proof: &super::parent_session::ParentSession,
) -> ApiResult<Value> {
    history_for(
        state,
        hid,
        proof.user(),
        cid,
        Some(vantyr_network_unifi::session_portal::CONTRACT),
        Some(proof),
    )
    .await
}
async fn history_for(
    state: &AppState,
    hid: Uuid,
    uid: Uuid,
    cid: Uuid,
    contract: Option<&str>,
    proof: Option<&super::parent_session::ParentSession>,
) -> ApiResult<Value> {
    let mut tx = state.db.begin().await?;
    service::require_admin(&mut tx, hid, uid).await?;
    if let Some(proof) = proof {
        proof.authorize(&mut tx, hid, false).await?;
    }
    storage::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(|| ApiError::not_found("Router connection not found"))?;
    let now = clock(&mut tx).await?;
    expire_owned(&mut tx, hid, cid, now).await?;
    // At most100 bounded plans per connection. Metadata plus the latest
    // operation only, never full controller documents or credentials.
    let plans:Vec<Value> = sqlx::query_scalar("SELECT jsonb_build_object('id',p.id,'created_at',p.created_at,'expires_at',p.expires_at,'disposition',p.body->>'disposition','network_ids',p.body->'selected_network_ids','operation',(SELECT jsonb_build_object('id',o.id,'state',o.state,'kind',o.kind,'reason_code',o.reason_code,'finished_at',o.finished_at) FROM network_controller_operations o WHERE o.household_id=p.household_id AND o.connection_id=p.connection_id AND o.plan_id=p.id ORDER BY o.started_at DESC,o.id DESC LIMIT 1)) FROM network_controller_plans p WHERE p.household_id=$1 AND p.connection_id=$2 AND (($3::text IS NOT NULL AND p.body#>>'{identity,api_doc_version}' IN ($3,CASE WHEN $3=$5 THEN $7 ELSE $3 END)) OR ($3::text IS NULL AND COALESCE(p.body#>>'{identity,api_doc_version}','') NOT IN ($4,$5,$6,$7,$8,$9))) ORDER BY p.created_at DESC,p.id DESC LIMIT 100")
        .bind(hid).bind(cid).bind(contract).bind(vantyr_network_unifi::session_guest_access::CONTRACT).bind(vantyr_network_unifi::session_portal::CONTRACT).bind(vantyr_network_unifi::session_provision_execute::CONTRACT).bind(vantyr_network_unifi::session_portal::CREATED_CONTRACT).bind(vantyr_network_unifi::session_firewall_execute::CONTRACT).bind(vantyr_network_unifi::session_enterprise_execute::CONTRACT).fetch_all(&mut *tx).await?;
    if let Some(proof) = proof {
        proof.authorize(&mut tx, hid, false).await?;
    }
    tx.commit().await?;
    Ok(json!({"plans":plans,"server_as_of":now}))
}

pub async fn read_plan(
    state: &AppState,
    hid: Uuid,
    uid: Uuid,
    cid: Uuid,
    id: Uuid,
) -> ApiResult<Value> {
    let mut tx = state.db.begin().await?;
    service::require_admin(&mut tx, hid, uid).await?;
    let plan = storage::find_plan(&mut tx, hid, cid, id)
        .await?
        .ok_or_else(|| ApiError::not_found("Router preview not found"))?;
    tx.commit().await?;
    Ok(json!({"id":plan.id,"plan":plan.body,"connection_revision":plan.connection_revision}))
}

pub async fn execute(
    state: &AppState,
    hid: Uuid,
    uid: Uuid,
    cid: Uuid,
    action: Action,
    request: ChangeRequest,
) -> ApiResult<Value> {
    execute_inner(state, hid, uid, None, cid, action, request).await
}
pub(super) async fn execute_parent(
    state: &AppState,
    hid: Uuid,
    proof: &super::parent_session::ParentSession,
    cid: Uuid,
    action: Action,
    request: ChangeRequest,
) -> ApiResult<Value> {
    execute_inner(state, hid, proof.user(), Some(proof), cid, action, request).await
}
async fn execute_inner(
    state: &AppState,
    hid: Uuid,
    uid: Uuid,
    parent: Option<&super::parent_session::ParentSession>,
    cid: Uuid,
    action: Action,
    request: ChangeRequest,
) -> ApiResult<Value> {
    if request.plan_id.is_nil() || request.request_id.is_nil() {
        return Err(ApiError::bad_request("Invalid change ID"));
    }
    if !matches!(action, Action::Verify) && !request.approved {
        return Err(ApiError::bad_request(
            "Review and approve the router change first",
        ));
    }
    let _permit = service::controller_io()?;
    let digest: String = Sha256::digest(
        serde_json::to_vec(
            &json!({"plan":request.plan_id,"kind":action.code(),"approved":request.approved}),
        )
        .map_err(|_| ApiError::bad_request("Router change is unavailable"))?,
    )
    .iter()
    .map(|byte| format!("{byte:02x}"))
    .collect();
    let mut tx = state.db.begin().await?;
    service::require_admin(&mut tx, hid, uid).await?;
    if let Some(proof) = parent {
        proof.authorize(&mut tx, hid, false).await?;
    }
    let row = storage::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(|| ApiError::not_found("Router connection not found"))?;
    let now = clock(&mut tx).await?;
    expire_owned(&mut tx, hid, cid, now).await?;
    if let Some(prior) =
        storage::find_operation_by_request(&mut tx, hid, cid, request.request_id).await?
    {
        if prior.request_sha256 != digest {
            return Err(ApiError::conflict("Change ID was already used"));
        }
        tx.commit().await?;
        return Ok(json!({"operation":operation(&prior)}));
    }
    service::require_idle(&mut tx, hid, cid).await?;
    let saved = storage::find_plan(&mut tx, hid, cid, request.plan_id)
        .await?
        .ok_or_else(|| ApiError::not_found("Router preview not found"))?;
    let plan: SetupPlan = serde_json::from_value(saved.body)
        .map_err(|_| ApiError::conflict("Saved router preview is invalid"))?;
    if plan.identity.api_doc_version == vantyr_network_unifi::session_guest_access::CONTRACT {
        return Err(ApiError::bad_request(
            "Use Wi-Fi access recovery for this change",
        ));
    }
    if vantyr_network_unifi::session_portal::is_portal_contract(&plan.identity.api_doc_version)
        && !matches!(action, Action::Verify)
    {
        service::require_wifi_recovered(&mut tx, hid, cid).await?;
    }
    if !vantyr_network_unifi::plan_integrity_holds(&plan) || plan.fingerprint != saved.fingerprint {
        return Err(ApiError::conflict("Saved router preview is invalid"));
    }
    let portal =
        vantyr_network_unifi::session_portal::is_portal_contract(&plan.identity.api_doc_version);
    let portal_scope = if portal {
        let proof = parent.ok_or_else(ApiError::forbidden)?;
        proof.authorize(&mut tx, hid, false).await?;
        if row.auth_kind != "session" {
            return Err(ApiError::conflict(
                "Portal setup needs the saved router login",
            ));
        }
        let sites: Vec<String> = serde_json::from_value(row.site_allowlist.clone())
            .map_err(|_| ApiError::forbidden())?;
        if !sites.contains(&plan.identity.site_id) {
            return Err(ApiError::forbidden());
        }
        if matches!(action, Action::Apply) {
            let scope = super::controller_portal::scope(&mut tx, hid, cid).await?;
            if !vantyr_network_unifi::session_portal::scope_matches(&plan, scope.revision)
                || scope.connection_revision != row.revision
                || scope.site_id != plan.identity.site_id
                || plan.selected_network_ids != vec![scope.network.network_id.clone()]
            {
                return Err(ApiError::conflict(
                    "Home Wi-Fi changed; review the portal again",
                ));
            }
            Some(scope)
        } else {
            // Current parent/site authority can inspect or restore the original
            // owned fields even after a different Home Wi-Fi is selected.
            None
        }
    } else {
        None
    };
    if matches!(action, Action::Apply)
        && (row.revision != saved.connection_revision
            || plan.expires_at <= now
            || plan.disposition != PlanDisposition::Ready)
    {
        return Err(ApiError::conflict(
            "Refresh and review the router preview before applying it",
        ));
    }
    if !matches!(action, Action::Verify) {
        // A verified result reconciles prior uncertainty for this exact site/
        // network. Alternatively a newly built preview of that same target is
        // an explicit new baseline, still requiring approval and the adapter's
        // fresh before-value checks. The uncertain receipt remains immutable.
        let unresolved: bool = sqlx::query_scalar(r#"
            SELECT EXISTS (
                SELECT 1 FROM network_controller_operations u
                JOIN network_controller_plans old ON old.id=u.plan_id
                WHERE u.household_id=$1 AND u.connection_id=$2 AND u.state='uncertain'
                  AND NOT (COALESCE(old.body#>>'{identity,api_doc_version}','')=$7 AND EXISTS (
                    SELECT 1 FROM network_controller_creations c
                    WHERE c.household_id=u.household_id AND c.connection_id=u.connection_id
                      AND c.plan_id=u.plan_id AND c.stage IN ('prepared','recovered')
                  ))
                  AND NOT EXISTS (
                    SELECT 1 FROM network_controller_operations v
                    JOIN network_controller_plans checked ON checked.id=v.plan_id
                    WHERE v.household_id=u.household_id AND v.connection_id=u.connection_id
                      AND v.state IN ('applied_verified','already_applied','restored_verified','already_restored')
                      AND v.started_at>u.started_at
                      AND (checked.id=old.id OR (
                        checked.body->'selected_network_ids' IS NOT NULL
                        AND checked.body->'selected_network_ids'=old.body->'selected_network_ids'
                      ))
                      AND checked.body#>>'{identity,site_id}'=old.body#>>'{identity,site_id}'
                      AND checked.body#>>'{identity,api_doc_version}'=old.body#>>'{identity,api_doc_version}'
                  )
                  AND NOT (
                    u.finished_at IS NOT NULL AND $3::timestamptz>u.finished_at
                    AND old.body->'selected_network_ids'=$4::jsonb
                    AND old.body#>>'{identity,site_id}'=$5
                    AND old.body#>>'{identity,api_doc_version}'=$6
                  )
            )"#)
            .bind(hid).bind(cid).bind(plan.created_at)
            .bind(json!(plan.selected_network_ids)).bind(&plan.identity.site_id).bind(&plan.identity.api_doc_version)
            .bind(vantyr_network_unifi::session_provision_execute::CONTRACT)
            .fetch_one(&mut *tx).await?;
        if unresolved {
            return Err(ApiError::conflict(
                "Check the previous router change or review its current settings first",
            ));
        }
    }
    if storage::count_operations(&mut tx, hid, cid).await?
        >= storage::TARGET_MAX_OPERATIONS_PER_CONNECTION
    {
        return Err(ApiError::conflict("Router change history is full"));
    }
    enum Backend {
        Integration(vantyr_network_unifi::ControllerConfig, HttpTransport),
        Session(vantyr_network_unifi::session::SessionClient),
    }
    let backend = if row.auth_kind == "session" {
        Backend::Session(service::stored_session(
            &row,
            service::custody(&state.controller_credentials)?,
        )?)
    } else {
        let config =
            service::stored_config(&row, service::custody(&state.controller_credentials)?)?;
        let transport = HttpTransport::new(&config).map_err(service::controller_error)?;
        Backend::Integration(config, transport)
    };
    if portal {
        if let Backend::Session(client) = &backend {
            vantyr_network_unifi::session_portal::PortalExecutor::new(client)
                .validate_plan(&plan, now, !matches!(action, Action::Apply))
                .map_err(service::controller_error)?;
        }
    }
    let id = Uuid::new_v4();
    let reserved = storage::reserve_operation(
        &mut tx,
        &storage::NewOperation {
            id,
            household_id: hid,
            connection_id: cid,
            plan_id: saved.id,
            kind: action.code(),
            request_id: request.request_id,
            request_sha256: &digest,
            lease_expires_at: now + chrono::Duration::seconds(90),
        },
    )
    .await?;
    if !matches!(reserved, storage::ReserveOutcome::Reserved(_)) {
        return Err(ApiError::conflict("Another router change is in progress"));
    }
    tx.commit().await?;
    // No database locks across controller I/O. Cancellation leaves a durable
    // lease that becomes uncertain, never an automatically repeated write.
    let ready = if matches!(action, Action::Apply) && portal {
        match (&backend, portal_scope.as_ref()) {
            (Backend::Session(client), Some(scope)) => {
                let readiness = super::controller_portal::reviewed_readiness(
                    state,
                    hid,
                    scope,
                    &plan.changes[1].network_id,
                    client,
                    &plan,
                )
                .await;
                let target = super::controller_portal::target(state, hid).await;
                matches!((readiness,target),(Ok(r),Ok((_,_,target)))
                    if r.local_bootstrap_reachable && r.family_signin_ready && r.provider_preauthorization_ready && r.authority_closure_ready
                        && vantyr_network_unifi::session_portal::target_matches(&plan,&target))
            }
            _ => false,
        }
    } else if matches!(action, Action::Apply) {
        match dns_address(state, hid).await {
            Ok(address)
                if match &backend {
                    Backend::Session(_) => {
                        vantyr_network_unifi::session_setup::target_matches(&plan, address.ip())
                    }
                    Backend::Integration(_, _) => plan
                        .changes
                        .iter()
                        .all(|change| change.proposed == json!([address.ip()])),
                } =>
            {
                answered(&dns_check(address).await)
            }
            _ => false,
        }
    } else {
        true
    };
    // Recheck exact parent/session/selection after dependency I/O and lock waits.
    // Record a rejected operation rather than writing under superseded authority.
    let ready = if ready && portal {
        let checked = async {
            let proof = parent.ok_or_else(ApiError::forbidden)?;
            let mut tx = proof.begin(&state.db, hid).await?;
            let current = storage::lock_connection(&mut tx, hid, cid)
                .await?
                .ok_or_else(|| ApiError::not_found("Router connection not found"))?;
            if current.revision != row.revision {
                return Err(ApiError::conflict("Router connection changed"));
            }
            if matches!(action, Action::Apply) {
                let scope = super::controller_portal::scope(&mut tx, hid, cid).await?;
                if !vantyr_network_unifi::session_portal::scope_matches(&plan, scope.revision) {
                    return Err(ApiError::conflict("Home Wi-Fi changed"));
                }
            }
            proof.authorize(&mut tx, hid, false).await?;
            tx.commit().await?;
            Ok::<_, ApiError>(())
        }
        .await;
        checked.is_ok()
    } else {
        ready
    };
    let result = if ready {
        Some(
            tokio::time::timeout(Duration::from_secs(60), async {
                match &backend {
                    Backend::Integration(config, transport) => {
                        let mut remote = RemoteExecutor::new(config, transport);
                        match action {
                            Action::Apply => remote.apply(&plan, Utc::now()).await,
                            Action::Verify => remote.verify(&plan, Utc::now()).await,
                            Action::Rollback => remote.rollback(&plan, Utc::now()).await,
                        }
                    }
                    Backend::Session(client) if portal => {
                        let remote =
                            vantyr_network_unifi::session_portal::PortalExecutor::new(client);
                        match action {
                            Action::Apply => remote.apply(&plan, Utc::now()).await,
                            Action::Verify => remote.verify(&plan, Utc::now()).await,
                            Action::Rollback => remote.rollback(&plan, Utc::now()).await,
                        }
                    }
                    Backend::Session(client) => {
                        let remote =
                            vantyr_network_unifi::session_setup::SessionExecutor::new(client);
                        match action {
                            Action::Apply => remote.apply(&plan, Utc::now()).await,
                            Action::Verify => remote.verify(&plan, Utc::now()).await,
                            Action::Rollback => remote.rollback(&plan, Utc::now()).await,
                        }
                    }
                }
            })
            .await,
        )
    } else {
        None
    };
    if let Backend::Session(client) = &backend {
        let _ = client.logout().await;
    }
    let (terminal, reason) = match result {
        Some(Ok(Ok(result))) => (
            match result.state {
                RemoteState::AppliedAndVerified => "applied_verified",
                RemoteState::AlreadyApplied => "already_applied",
                RemoteState::RestoredAndVerified => "restored_verified",
                RemoteState::AlreadyRestored => "already_restored",
                RemoteState::Uncertain => "uncertain",
            },
            result.reason,
        ),
        None if portal => ("rejected", "portal_dependencies_changed"),
        None => ("rejected", "dns_check_failed"),
        _ => ("uncertain", "controller_result_unknown"),
    };
    let mut tx = state.db.begin().await?;
    db::lock_household(&mut tx, hid).await?;
    storage::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(|| ApiError::not_found("Router connection not found"))?;
    let now = clock(&mut tx).await?;
    if !storage::finalize_operation(
        &mut tx,
        hid,
        cid,
        id,
        action.code(),
        terminal,
        Some(reason),
        now,
    )
    .await?
    {
        return Err(ApiError::conflict("Router result needs a fresh check"));
    }
    let recorded = storage::find_operation(&mut tx, hid, id)
        .await?
        .ok_or_else(|| ApiError::not_found("Router change not found"))?;
    let allowed = authz::has_grant_on_conn(&mut tx, uid, hid, authz::NetworkGrant::Admin).await?;
    tx.commit().await?;
    if !allowed {
        return Err(ApiError::forbidden());
    }
    Ok(json!({"operation":operation(&recorded)}))
}
