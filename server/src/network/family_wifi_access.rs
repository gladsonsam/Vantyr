//! Latest family Wi-Fi access, independent of configuration history. Durable
//! leases prevent blind retries; the existing UniFi executor owns all commands.
use super::{
    controller_db as db, controller_service as controllers,
    family_guest_entry::{self, Bound},
    family_wifi_access_db as records,
    parent_session::ParentSession,
};
use crate::{
    auth::secrets,
    error::{ApiError, ApiResult},
    http::AuthUser,
    state::AppState,
};
use axum::{
    extract::{ConnectInfo, Extension, Path, State},
    http::HeaderMap,
    routing::{get, post},
    Json, Router,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgConnection;
use std::{net::SocketAddr, sync::Arc, time::Duration};
use uuid::Uuid;
use vantyr_network_unifi::{
    session_guest_access::{self as access, GuestAccessExecutor},
    session_portal, RemoteState, SetupPlan,
};

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Scope {
    member: Uuid,
    revision: i64,
    assignment: Uuid,
    device: Uuid,
    label: String,
    browser_hash: String,
    #[serde(default)]
    close_on_authority_change: bool,
}
fn scope(bound: &Bound) -> ApiResult<String> {
    serde_json::to_string(&Scope {
        member: bound.grant.member,
        revision: bound.grant.revision,
        assignment: bound.grant.assignment,
        device: bound.device,
        label: bound.label.clone(),
        browser_hash: bound.browser_hash.clone(),
        close_on_authority_change: true,
    })
    .map_err(|e| ApiError::Internal(e.into()))
}
async fn clock(conn: &mut PgConnection) -> ApiResult<DateTime<Utc>> {
    Ok(sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(conn)
        .await?)
}
fn invalid() -> ApiError {
    ApiError::conflict("Review Wi-Fi access again")
}
fn operation(row: &records::Row) -> Value {
    json!({"id":row.operation_id,"plan_id":row.review_id,"kind":row.kind,"state":row.state,
        "reason_code":row.reason_code,"finished_at":if row.state=="running"{None}else{Some(row.updated_at)}})
}
fn result(row: &records::Row) -> Value {
    json!({"revision":row.revision,"operation":operation(row)})
}
fn decoded(row: &records::Row) -> ApiResult<SetupPlan> {
    let plan: SetupPlan = serde_json::from_value(row.plan.clone()).map_err(|_| invalid())?;
    let scope: Scope = serde_json::from_str(
        &access::application_scope(&plan).map_err(controllers::controller_error)?,
    )
    .map_err(|_| invalid())?;
    if plan.identity.api_doc_version != access::CONTRACT
        || !vantyr_network_unifi::plan_integrity_holds(&plan)
        || scope.member != row.member_id
        || scope.revision != row.member_revision
        || scope.assignment != row.assignment_id
        || scope.device != row.device_id
        || scope.close_on_authority_change != row.authority_close
        || plan.selected_network_ids != vec![row.network_id.clone()]
    {
        return Err(invalid());
    }
    Ok(plan)
}
// Only a parent-applied portal on this exact selection enables family grants.
// Being a guest, or knowing a redirect MAC, is never that approval.
async fn portal(s: &AppState, bound: &Bound) -> ApiResult<SetupPlan> {
    let body:Option<Value>=sqlx::query_scalar("SELECT p.body FROM network_controller_operations o JOIN network_controller_plans p ON p.id=o.plan_id AND p.household_id=o.household_id AND p.connection_id=o.connection_id WHERE o.household_id=$1 AND o.connection_id=$2 AND p.body#>>'{identity,api_doc_version}' IN ($3,$5) AND p.body#>>'{identity,site_id}'=$4 AND o.state<>'rejected' AND EXISTS(SELECT 1 FROM network_controller_operations a WHERE a.plan_id=p.id AND a.household_id=p.household_id AND a.connection_id=p.connection_id AND a.kind='apply' AND a.state IN ('running','uncertain','applied_verified','already_applied')) ORDER BY o.started_at DESC,o.id DESC LIMIT 1")
        .bind(bound.proof.home()).bind(bound.saved.connection_id).bind(session_portal::CONTRACT)
        .bind(&bound.saved.site_id).bind(session_portal::CREATED_CONTRACT).fetch_optional(&s.db).await?;
    let plan: SetupPlan =
        serde_json::from_value(body.ok_or_else(invalid)?).map_err(|_| invalid())?;
    let (_, _, target) = super::controller_portal::target(s, bound.proof.home()).await?;
    if !session_portal::closure_supported(&plan)
        || !session_portal::scope_matches(&plan, bound.saved.revision)
        || !session_portal::target_matches(&plan, &target)
        || plan.selected_network_ids != vec![bound.saved.network.network_id.clone()]
        || plan
            .changes
            .get(1)
            .is_none_or(|c| c.network_id != bound.wifi)
    {
        return Err(invalid());
    }
    // The operation may be uncertain; only a fresh owned-field read can resolve
    // the current applied state. A historical receipt alone is insufficient.
    Ok(plan)
}
async fn preview(
    State(s): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
) -> ApiResult<Json<Value>> {
    if !cleanup_running(s.as_ref()) {
        return Err(ApiError::conflict("Family Wi-Fi setup is not ready"));
    }
    let bound = family_guest_entry::resolve(&s, &headers, peer, true).await?;
    let portal = portal(&s, &bound).await?;
    let prior:Option<records::Row>=sqlx::query_as("SELECT * FROM network_family_wifi_access WHERE household_id=$1 AND connection_id=$2 AND device_id=$3 AND network_id=$4 AND wifi_id=$5")
        .bind(bound.proof.home()).bind(bound.saved.connection_id).bind(bound.device).bind(&bound.saved.network.network_id).bind(&bound.wifi).fetch_optional(&s.db).await?;
    let _permit = controllers::controller_io()?;
    let client =
        controllers::stored_session(&bound.row, controllers::custody(&s.controller_credentials)?)?;
    let observed = async {
        if super::controller_portal::verify_applied_portal(
            &s,
            bound.proof.home(),
            &client,
            &bound.saved,
            &portal,
        )
        .await?
        .state
            != RemoteState::AlreadyApplied
        {
            return Err(invalid());
        }
        if let Some(prior) = prior
            .as_ref()
            .filter(|r| r.applied_once && r.closed_at.is_none())
        {
            if prior.state == "running" {
                return Err(invalid());
            }
            let old = decoded(prior)?;
            if GuestAccessExecutor::new(&client)
                .verify(&old, Utc::now())
                .await
                .map_err(controllers::controller_error)?
                .state
                != RemoteState::AlreadyRestored
            {
                return Err(ApiError::conflict(
                    "Ask a parent to check the previous Wi-Fi access",
                ));
            }
        }
        access::preview(
            &client,
            &bound.guest,
            &bound.saved.network.network_id,
            &bound.wifi,
            &bound.saved.site_id,
            scope(&bound)?,
            access::GuestReviewWindow {
                now: Utc::now(),
                not_after: bound.expires_at.min(bound.proof.expires_at()),
            },
        )
        .await
        .map_err(controllers::controller_error)
    }
    .await;
    let _ = client.logout().await;
    let plan = observed?;
    if plan.expires_at > bound.expires_at {
        return Err(invalid());
    }
    let mut tx = s.db.begin().await?;
    family_guest_entry::fresh(&s, &bound, &mut tx).await?;
    db::lock_connection(&mut tx, bound.proof.home(), bound.saved.connection_id)
        .await?
        .ok_or_else(invalid)?;
    controllers::require_idle(&mut tx, bound.proof.home(), bound.saved.connection_id).await?;
    let current:Option<records::Row>=sqlx::query_as("SELECT * FROM network_family_wifi_access WHERE household_id=$1 AND connection_id=$2 AND device_id=$3 AND network_id=$4 AND wifi_id=$5 FOR UPDATE")
        .bind(bound.proof.home()).bind(bound.saved.connection_id).bind(bound.device).bind(&bound.saved.network.network_id).bind(&bound.wifi).fetch_optional(&mut *tx).await?;
    if current.as_ref().map(|r| (r.review_id, r.revision))
        != prior.as_ref().map(|r| (r.review_id, r.revision))
    {
        return Err(invalid());
    }
    let now = clock(&mut tx).await?;
    if now >= plan.expires_at {
        return Err(invalid());
    }
    // Only expired unused or verified closed records may be reclaimed. Open or
    // uncertain grants survive device/member deletion for recovery.
    sqlx::query("DELETE FROM network_family_wifi_access WHERE household_id=$1 AND updated_at<$2-interval '7 days' AND ((NOT applied_once AND review_expires_at<$2) OR closed_at IS NOT NULL)")
        .bind(bound.proof.home()).bind(now).execute(&mut *tx).await?;
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM network_family_wifi_access WHERE household_id=$1")
            .bind(bound.proof.home())
            .fetch_one(&mut *tx)
            .await?;
    if current.is_none() && count >= 128 {
        return Err(ApiError::conflict(
            "Review previous family Wi-Fi access first",
        ));
    }
    let id = Uuid::new_v4();
    let revision = current.as_ref().map(|r| r.revision + 1).unwrap_or(1);
    sqlx::query("INSERT INTO network_family_wifi_access(household_id,connection_id,device_id,network_id,wifi_id,review_id,revision,controller_revision,member_id,member_revision,assignment_id,device_label,authority_close,plan,review_expires_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,true,$13,$14) ON CONFLICT(household_id,connection_id,device_id,network_id,wifi_id) DO UPDATE SET review_id=EXCLUDED.review_id,revision=EXCLUDED.revision,controller_revision=EXCLUDED.controller_revision,member_id=EXCLUDED.member_id,member_revision=EXCLUDED.member_revision,assignment_id=EXCLUDED.assignment_id,device_label=EXCLUDED.device_label,authority_close=true,plan=EXCLUDED.plan,review_expires_at=EXCLUDED.review_expires_at,applied_once=false,auto_close_attempted=false,closed_at=NULL,operation_id=NULL,request_id=NULL,request_sha256=NULL,kind=NULL,state='prepared',lease_expires_at=NULL,reason_code=NULL,updated_at=clock_timestamp()")
        .bind(bound.proof.home()).bind(bound.saved.connection_id).bind(bound.device).bind(&bound.saved.network.network_id).bind(&bound.wifi).bind(id).bind(revision).bind(bound.row.revision).bind(bound.grant.member).bind(bound.grant.revision).bind(bound.grant.assignment).bind(&bound.label)
        .bind(serde_json::to_value(&plan).map_err(|e|ApiError::Internal(e.into()))?).bind(plan.expires_at).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(
        json!({"plan_id":id,"revision":revision,"device_id":bound.device,"label":bound.label,"minutes":access::MINUTES,"expires_at":plan.expires_at}),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirm {
    plan_id: Uuid,
    expected_revision: i64,
    request_id: Uuid,
    approved: bool,
}
async fn connect(
    State(s): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Json(body): Json<Confirm>,
) -> ApiResult<Json<Value>> {
    if !body.approved || body.request_id.is_nil() {
        return Err(ApiError::bad_request("Confirm Wi-Fi access first"));
    }
    let bound = family_guest_entry::resolve(&s, &headers, peer, true).await?;
    execute(
        &s,
        (bound.proof.home(), bound.saved.connection_id, body.plan_id),
        body.expected_revision,
        body.request_id,
        Kind::Apply,
        Authority::Family(&bound),
    )
    .await
    .map(Json)
}
#[derive(Clone, Copy)]
enum Kind {
    Apply,
    Verify,
    Revoke,
}
impl Kind {
    fn code(self) -> &'static str {
        match self {
            Self::Apply => "apply",
            Self::Verify => "verify",
            Self::Revoke => "rollback",
        }
    }
}
enum Authority<'a> {
    Family(&'a Bound),
    Parent(&'a ParentSession),
    Withdrawn,
}
async fn authorize(
    s: &AppState,
    conn: &mut PgConnection,
    hid: Uuid,
    authority: &Authority<'_>,
) -> ApiResult<()> {
    match authority {
        Authority::Family(bound) => family_guest_entry::fresh(s, bound, conn).await,
        Authority::Parent(parent) => {
            controllers::require_admin(conn, hid, parent.user()).await?;
            parent.authorize(conn, hid, false).await?;
            Ok(())
        }
        Authority::Withdrawn => {
            super::db::lock_household(conn, hid).await?;
            Ok(())
        }
    }
}
async fn row_authority(
    conn: &mut PgConnection,
    row: &records::Row,
    plan: &SetupPlan,
    kind: Kind,
    authority: &Authority<'_>,
) -> ApiResult<()> {
    match authority {
        Authority::Family(bound) => {
            if !matches!(kind, Kind::Apply)
                || row.controller_revision != bound.row.revision
                || access::application_scope(plan).map_err(controllers::controller_error)?
                    != scope(bound)?
                || row.network_id != bound.saved.network.network_id
                || row.wifi_id != bound.wifi
            {
                return Err(ApiError::forbidden());
            }
        }
        Authority::Withdrawn => {
            if !matches!(kind, Kind::Revoke)
                || !row.authority_close
                || records::authority_current(conn, row).await?
            {
                return Err(invalid());
            }
        }
        Authority::Parent(_) => {}
    }
    Ok(())
}
async fn execute(
    s: &AppState,
    target: (Uuid, Uuid, Uuid),
    expected: i64,
    request: Uuid,
    kind: Kind,
    authority: Authority<'_>,
) -> ApiResult<Value> {
    let (hid, cid, pid) = target;
    let _permit = controllers::controller_io()?;
    let mut tx = s.db.begin().await?;
    authorize(s, &mut tx, hid, &authority).await?;
    let connection = db::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(invalid)?;
    let mut row = records::lock(&mut tx, hid, cid, pid)
        .await?
        .ok_or_else(invalid)?;
    let plan = decoded(&row)?;
    row_authority(&mut tx, &row, &plan, kind, &authority).await?;
    let sites: Vec<String> =
        serde_json::from_value(connection.site_allowlist.clone()).map_err(|_| invalid())?;
    if connection.auth_kind != "session" || !sites.contains(&plan.identity.site_id) {
        return Err(invalid());
    }
    let digest = secrets::sha256_hex_bytes(
        &serde_json::to_vec(&json!([pid, expected, kind.code()]))
            .map_err(|e| ApiError::Internal(e.into()))?,
    );
    let now = clock(&mut tx).await?;
    if row.state == "running" && row.lease_expires_at.is_some_and(|at| at <= now) {
        sqlx::query("UPDATE network_family_wifi_access SET state='uncertain',reason_code='lease_expired',updated_at=clock_timestamp() WHERE review_id=$1").bind(pid).execute(&mut *tx).await?;
        row = records::lock(&mut tx, hid, cid, pid)
            .await?
            .ok_or_else(invalid)?;
    }
    if row.request_id == Some(request) {
        if row.request_sha256.as_deref() != Some(&digest) {
            return Err(invalid());
        }
        let value = result(&row);
        tx.commit().await?;
        return Ok(value);
    }
    if row.revision != expected || row.closed_at.is_some() {
        return Err(invalid());
    }
    controllers::require_idle(&mut tx, hid, cid).await?;
    match kind {
        Kind::Apply => {
            if row.applied_once || now >= plan.expires_at {
                return Err(invalid());
            }
        }
        _ => {
            if !row.applied_once {
                return Err(invalid());
            }
        }
    }
    // Unknown revocation is reconciled by a read before another explicit write.
    if matches!(kind, Kind::Revoke)
        && row.state == "uncertain"
        && row.kind.as_deref() == Some("rollback")
    {
        return Err(ApiError::conflict(
            "Check Wi-Fi access before another revoke",
        ));
    }
    if matches!(authority, Authority::Withdrawn) && row.auto_close_attempted {
        return Err(invalid());
    }
    let client = controllers::stored_session(
        &connection,
        controllers::custody(&s.controller_credentials)?,
    )?;
    let id = Uuid::new_v4();
    let next = row.revision.checked_add(1).ok_or_else(invalid)?;
    sqlx::query("UPDATE network_family_wifi_access SET revision=$2,applied_once=true,auto_close_attempted=auto_close_attempted OR $3,operation_id=$4,request_id=$5,request_sha256=$6,kind=$7,state='running',lease_expires_at=$8,reason_code=NULL,updated_at=clock_timestamp() WHERE review_id=$1")
        .bind(pid).bind(next).bind(matches!(authority,Authority::Withdrawn)).bind(id).bind(request).bind(&digest).bind(kind.code()).bind(now+chrono::Duration::seconds(90)).execute(&mut *tx).await?;
    tx.commit().await?;
    let attempted = tokio::time::timeout(Duration::from_secs(60), async {
        if let Authority::Family(bound) = &authority {
            let portal = portal(s, bound).await?;
            if super::controller_portal::verify_applied_portal(
                s,
                hid,
                &client,
                &bound.saved,
                &portal,
            )
            .await?
            .state
                != RemoteState::AlreadyApplied
            {
                return Err(invalid());
            }
        }
        let mut tx = s.db.begin().await?;
        authorize(s, &mut tx, hid, &authority).await?;
        let current = db::lock_connection(&mut tx, hid, cid)
            .await?
            .ok_or_else(invalid)?;
        let active = records::lock(&mut tx, hid, cid, pid)
            .await?
            .ok_or_else(invalid)?;
        row_authority(&mut tx, &active, &plan, kind, &authority).await?;
        let now = clock(&mut tx).await?;
        if current.revision != connection.revision
            || active.operation_id != Some(id)
            || active.revision != next
            || active.state != "running"
            || active.lease_expires_at.is_none_or(|at| at <= now)
        {
            return Err(invalid());
        }
        tx.commit().await?;
        let executor = GuestAccessExecutor::new(&client);
        match kind {
            Kind::Apply => executor.apply(&plan, Utc::now()).await,
            Kind::Verify => executor.verify(&plan, Utc::now()).await,
            Kind::Revoke => executor.rollback(&plan, Utc::now()).await,
        }
        .map_err(controllers::controller_error)
    })
    .await;
    let _ = client.logout().await;
    let terminal = match attempted {
        Ok(Ok(remote)) => match remote.state {
            RemoteState::AppliedAndVerified => "applied_verified",
            RemoteState::AlreadyApplied => "already_applied",
            RemoteState::RestoredAndVerified => "restored_verified",
            RemoteState::AlreadyRestored => "already_restored",
            RemoteState::Uncertain => "uncertain",
        },
        _ => "uncertain",
    };
    let mut tx = s.db.begin().await?;
    super::db::lock_household(&mut tx, hid).await?;
    db::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(invalid)?;
    // A late result cannot overwrite a newer Check or recovery action.
    sqlx::query("UPDATE network_family_wifi_access SET state=$4,reason_code='family_wifi_access',closed_at=CASE WHEN $4 IN ('restored_verified','already_restored') THEN clock_timestamp() ELSE closed_at END,lease_expires_at=NULL,updated_at=clock_timestamp() WHERE household_id=$1 AND connection_id=$2 AND review_id=$3 AND operation_id=$5 AND state='running'")
        .bind(hid).bind(cid).bind(pid).bind(terminal).bind(id).execute(&mut *tx).await?;
    let row = records::lock(&mut tx, hid, cid, pid)
        .await?
        .ok_or_else(invalid)?;
    tx.commit().await?;
    Ok(result(&row))
}
/// One bounded sweep owned by the existing app lifecycle, even with proxy OFF.
/// No repeated automatic writes after an unknown result; the parent can Check.
pub(super) async fn cleanup_batch(s: &AppState, after: Option<Uuid>) -> ApiResult<Option<Uuid>> {
    let rows:Vec<(Uuid,Uuid,Uuid,i64)>=sqlx::query_as("SELECT w.household_id,w.connection_id,w.review_id,w.revision FROM network_family_wifi_access w WHERE w.applied_once AND w.closed_at IS NULL AND w.authority_close AND NOT w.auto_close_attempted AND ($1::uuid IS NULL OR w.review_id>$1) AND NOT EXISTS(SELECT 1 FROM network_family_device_assignments a JOIN network_households h ON h.id=a.household_id WHERE a.household_id=w.household_id AND a.member_id=w.member_id AND a.member_revision=w.member_revision AND a.assignment_id=w.assignment_id AND a.device_id=w.device_id AND h.family_portal_enabled AND h.phone_network_scope IS NOT NULL) ORDER BY w.review_id LIMIT 8")
        .bind(after).fetch_all(&s.db).await?;
    let cursor = if rows.len() == 8 {
        rows.last().map(|r| r.2)
    } else {
        None
    };
    for (hid, cid, id, revision) in rows {
        if execute(
            s,
            (hid, cid, id),
            revision,
            Uuid::new_v4(),
            Kind::Revoke,
            Authority::Withdrawn,
        )
        .await
        .is_err()
        {
            tracing::warn!("Family Wi-Fi access removal needs a parent check");
        }
    }
    Ok(cursor)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Recovery {
    request_id: Uuid,
    expected_revision: i64,
    approved: bool,
}
async fn recover(
    s: Arc<AppState>,
    user: AuthUser,
    headers: HeaderMap,
    target: (Uuid, Uuid, Uuid),
    body: Recovery,
    kind: Kind,
) -> ApiResult<Json<Value>> {
    let (hid, cid, pid) = target;
    if body.request_id.is_nil() || (!matches!(kind, Kind::Verify) && !body.approved) {
        return Err(ApiError::bad_request(
            "Review and confirm this Wi-Fi change",
        ));
    }
    let parent = ParentSession::from_request(&user, &headers, !matches!(kind, Kind::Verify))?;
    execute(
        &s,
        (hid, cid, pid),
        body.expected_revision,
        body.request_id,
        kind,
        Authority::Parent(&parent),
    )
    .await
    .map(Json)
}
async fn verify(
    Path((hid, cid, pid)): Path<(Uuid, Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    Json(body): Json<Recovery>,
) -> ApiResult<Json<Value>> {
    recover(s, user, headers, (hid, cid, pid), body, Kind::Verify).await
}
async fn revoke(
    Path((hid, cid, pid)): Path<(Uuid, Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    Json(body): Json<Recovery>,
) -> ApiResult<Json<Value>> {
    recover(s, user, headers, (hid, cid, pid), body, Kind::Revoke).await
}
async fn history(
    Path((hid, cid)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let proof = ParentSession::from_request(&user, &headers, false)?;
    let mut tx = proof.begin(&s.db, hid).await?;
    db::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(invalid)?;
    let rows:Vec<records::Row>=sqlx::query_as("SELECT * FROM network_family_wifi_access WHERE household_id=$1 AND connection_id=$2 ORDER BY updated_at DESC,review_id LIMIT 128").bind(hid).bind(cid).fetch_all(&mut *tx).await?;
    let plans:Vec<Value>=rows.iter().map(|r|json!({"id":r.review_id,"revision":r.revision,"device_label":r.device_label,"closed_at":r.closed_at,"automatic_removal":r.authority_close,"operation":if r.operation_id.is_some(){Some(operation(r))}else{None}})).collect();
    proof.authorize(&mut tx, hid, false).await?;
    tx.commit().await?;
    Ok(Json(json!({"plans":plans})))
}
pub(super) fn family_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/family/wifi/preview", post(preview))
        .route("/api/family/wifi/connect", post(connect))
}
pub(super) fn parent_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/network/households/{hid}/controllers/{cid}/wifi-access",
            get(history),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/wifi-access/{pid}/verify",
            post(verify),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/wifi-access/{pid}/revoke",
            post(revoke),
        )
        .layer(axum::extract::DefaultBodyLimit::max(4096))
}

pub(super) fn cleanup_running(s: &AppState) -> bool {
    #[cfg(target_os = "linux")]
    {
        s.home_web_protection.wifi_cleanup_running()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = s;
        false
    }
}
