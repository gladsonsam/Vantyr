//! Parent-selected Home Wi-Fi. Discovery is read-only; saving this local
//! setting never applies DNS, DHCP, VLAN, firewall or controller changes.
use super::{controller_db, controller_service as controllers, parent_session::ParentSession};
use crate::{
    error::{ApiError, ApiResult},
    http::AuthUser,
    state::AppState,
};
use axum::{
    extract::{DefaultBodyLimit, Extension, Path, State},
    http::HeaderMap,
    routing::get,
    Json, Router,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Candidate {
    pub network_id: String,
    pub label: String,
    pub ranges: Vec<String>,
    pub wifi_ssids: Vec<String>,
    pub fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creation_plan_id: Option<Uuid>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Saved {
    pub version: u8,
    pub revision: i64,
    pub connection_id: Uuid,
    pub site_id: String,
    pub connection_revision: i64,
    pub selected_at: DateTime<Utc>,
    pub network: Candidate,
}
impl Saved {
    pub(super) fn profile_scope(
        &self,
    ) -> ApiResult<vantyr_network_proxy::connection_profile::HomeNetwork> {
        if self.version != 1
            || self.revision <= 0
            || self.connection_revision <= 0
            || self.connection_id.is_nil()
        {
            return Err(unavailable());
        }
        vantyr_network_unifi::config::validate_resource_id(&self.site_id)
            .map_err(|_| unavailable())?;
        validate(&self.network)?;
        vantyr_network_proxy::connection_profile::HomeNetwork::for_wifi(
            &self.network.ranges,
            &self.network.wifi_ssids,
        )
        .map_err(|_| unavailable())
    }
}
fn unavailable() -> ApiError {
    ApiError::conflict("Home Wi-Fi settings need attention")
}
fn validate(c: &Candidate) -> ApiResult<()> {
    vantyr_network_unifi::config::validate_resource_id(&c.network_id).map_err(|_| unavailable())?;
    if c.creation_plan_id.is_some_and(|id| id.is_nil())
        || c.label.is_empty()
        || c.label.len() > 512
        || c.fingerprint.len() != 64
        || !c
            .fingerprint
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(unavailable());
    }
    vantyr_network_proxy::connection_profile::HomeNetwork::for_wifi(&c.ranges, &c.wifi_ssids)
        .map_err(|_| unavailable())?;
    Ok(())
}
pub(super) fn candidate(
    cid: Uuid,
    revision: i64,
    site: &str,
    n: vantyr_network_unifi::session::PhoneNetwork,
) -> Candidate {
    let ranges = vec![n.ipv4_subnet];
    let bytes = serde_json::to_vec(&(
        cid,
        revision,
        site,
        &n.network_id,
        &n.label,
        &ranges,
        &n.wifi_ssids,
    ))
    .expect("fixed serializable network metadata");
    Candidate {
        network_id: n.network_id,
        label: n.label,
        ranges,
        wifi_ssids: n.wifi_ssids,
        fingerprint: crate::auth::secrets::sha256_hex_bytes(&bytes),
        creation_plan_id: None,
    }
}
/// Only callers holding SDK ownership evidence may select a prepared SSID.
/// Legacy candidates retain their original hash and JSON shape.
pub(super) fn prepared_candidate(
    cid: Uuid,
    revision: i64,
    site: &str,
    pid: Uuid,
    network: vantyr_network_unifi::session::PhoneNetwork,
) -> Candidate {
    let mut result = candidate(cid, revision, site, network);
    result.fingerprint = crate::auth::secrets::sha256_hex_bytes(
        &serde_json::to_vec(&(&result.fingerprint, pid)).expect("fixed selection metadata"),
    );
    result.creation_plan_id = Some(pid);
    result
}
pub(super) struct Selection {
    pub connection_id: Uuid,
    pub site_id: String,
    pub connection_revision: i64,
    pub expected_scope_revision: i64,
}
pub(super) async fn load(pool: &PgPool, hid: Uuid) -> ApiResult<Option<Saved>> {
    let row: Option<Option<Value>> =
        sqlx::query_scalar("SELECT phone_network_scope FROM network_households WHERE id=$1")
            .bind(hid)
            .fetch_optional(pool)
            .await?;
    let Some(row) = row else {
        return Err(ApiError::forbidden());
    };
    row.map(|v| {
        let saved: Saved = serde_json::from_value(v).map_err(|_| unavailable())?;
        saved.profile_scope()?;
        Ok(saved)
    })
    .transpose()
}
async fn current_connection(
    conn: &mut PgConnection,
    hid: Uuid,
    cid: Uuid,
    revision: i64,
) -> ApiResult<()> {
    let row = controller_db::lock_connection(conn, hid, cid)
        .await?
        .ok_or_else(|| ApiError::not_found("Router connection not found"))?;
    if row.revision != revision {
        return Err(ApiError::conflict(
            "Router connection changed; refresh the networks",
        ));
    }
    Ok(())
}
async fn discover(
    s: &AppState,
    p: &ParentSession,
    hid: Uuid,
    cid: Uuid,
    site: &str,
) -> ApiResult<(i64, Vec<Candidate>)> {
    vantyr_network_unifi::config::validate_resource_id(site)
        .map_err(|_| ApiError::bad_request("Invalid site"))?;
    let mut tx = p.begin(&s.db, hid).await?;
    p.authorize(&mut tx, hid, false).await?;
    tx.commit().await?;
    let row = controllers::read_authorized(&s.db, hid, p.user(), cid).await?;
    let sites: Vec<String> =
        serde_json::from_value(row.site_allowlist.clone()).map_err(|_| unavailable())?;
    if !sites.iter().any(|selected| selected == site) {
        return Err(ApiError::forbidden());
    }
    if row.auth_kind != "session" {
        return Err(ApiError::coded(
            axum::http::StatusCode::CONFLICT,
            "router_needs_password_login",
            "Reading Wi-Fi networks needs the router connected with a username and password",
        ));
    }
    let _permit = controllers::controller_io()?;
    let client =
        controllers::stored_session(&row, controllers::custody(&s.controller_credentials)?)?;
    let result = client.phone_networks(site).await;
    let _ = client.logout().await;
    let networks = result.map_err(controllers::controller_error)?;
    let mut out = Vec::new();
    for n in networks {
        let c = candidate(cid, row.revision, site, n);
        validate(&c)?;
        out.push(c);
    }
    let mut tx = p.begin(&s.db, hid).await?;
    current_connection(&mut tx, hid, cid, row.revision).await?;
    p.authorize(&mut tx, hid, false).await?;
    tx.commit().await?;
    Ok((row.revision, out))
}
async fn read(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
) -> ApiResult<impl axum::response::IntoResponse> {
    let p = ParentSession::from_request(&user, &headers, false)?;
    let mut tx = p.begin(&s.db, hid).await?;
    let raw: Option<Value> =
        sqlx::query_scalar("SELECT phone_network_scope FROM network_households WHERE id=$1")
            .bind(hid)
            .fetch_one(&mut *tx)
            .await?;
    let saved = raw
        .map(|v| {
            let value: Saved = serde_json::from_value(v).map_err(|_| unavailable())?;
            value.profile_scope()?;
            Ok::<_, ApiError>(value)
        })
        .transpose()?;
    p.authorize(&mut tx, hid, false).await?;
    tx.commit().await?;
    Ok((
        [("cache-control", "no-store")],
        Json(json!({"scope":saved})),
    ))
}
async fn candidates(
    Path((hid, cid, site)): Path<(Uuid, Uuid, String)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
) -> ApiResult<impl axum::response::IntoResponse> {
    let p = ParentSession::from_request(&user, &headers, false)?;
    let (revision, networks) = discover(&s, &p, hid, cid, &site).await?;
    Ok((
        [("cache-control", "no-store")],
        Json(json!({"connection_revision":revision,"networks":networks})),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Choose {
    connection_id: Uuid,
    site_id: String,
    network_id: String,
    expected_connection_revision: i64,
    expected_scope_revision: i64,
    candidate_fingerprint: String,
    approved: bool,
}
async fn choose(
    Path(hid): Path<Uuid>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    Json(body): Json<Choose>,
) -> ApiResult<impl axum::response::IntoResponse> {
    let p = ParentSession::from_request(&user, &headers, true)?;
    if !body.approved
        || body.expected_connection_revision <= 0
        || body.expected_scope_revision < 0
        || body.candidate_fingerprint.len() != 64
    {
        return Err(ApiError::bad_request("Confirm the selected Home Wi-Fi"));
    }
    let (revision, networks) = discover(&s, &p, hid, body.connection_id, &body.site_id).await?;
    let selected = networks
        .into_iter()
        .find(|c| c.network_id == body.network_id)
        .ok_or_else(|| {
            ApiError::conflict("This network has no supported Wi-Fi; refresh the networks")
        })?;
    if revision != body.expected_connection_revision
        || selected.fingerprint != body.candidate_fingerprint
    {
        return Err(ApiError::conflict(
            "Wi-Fi settings changed; review them again",
        ));
    }
    let saved = save_selection(
        &s,
        &p,
        hid,
        Selection {
            connection_id: body.connection_id,
            site_id: body.site_id,
            connection_revision: revision,
            expected_scope_revision: body.expected_scope_revision,
        },
        selected,
    )
    .await?;
    Ok((
        [("cache-control", "no-store")],
        Json(json!({"scope":saved})),
    ))
}
pub(super) async fn save_selection(
    s: &AppState,
    p: &ParentSession,
    hid: Uuid,
    selection: Selection,
    selected: Candidate,
) -> ApiResult<Saved> {
    validate(&selected)?;
    let mut tx = p.begin(&s.db, hid).await?;
    current_connection(
        &mut tx,
        hid,
        selection.connection_id,
        selection.connection_revision,
    )
    .await?;
    if let Some(pid) = selected.creation_plan_id {
        super::controller_creation::ensure_selected(
            &mut tx,
            hid,
            selection.connection_id,
            pid,
            &selected.network_id,
        )
        .await?;
    }
    let prior: Option<Value> =
        sqlx::query_scalar("SELECT phone_network_scope FROM network_households WHERE id=$1")
            .bind(hid)
            .fetch_one(&mut *tx)
            .await?;
    let previous = prior
        .map(|v| serde_json::from_value::<Saved>(v).map_err(|_| unavailable()))
        .transpose()?;
    if let Some(ref value) = previous {
        value.profile_scope()?;
    }
    // A parent cannot switch the saved selection while a previously approved
    // router operation still owns either the old or new connection.
    controllers::require_idle(&mut tx, hid, selection.connection_id).await?;
    if let Some(prior) = &previous {
        if prior.connection_id != selection.connection_id {
            controllers::require_idle(&mut tx, hid, prior.connection_id).await?;
        }
    }
    let old = previous.as_ref().map_or(0, |p| p.revision);
    if old != selection.expected_scope_revision {
        return Err(ApiError::conflict("Home Wi-Fi changed; refresh it"));
    }
    if let Some(prior) = previous.as_ref().filter(|prior| {
        selected.creation_plan_id.is_some()
            && prior.connection_id == selection.connection_id
            && prior.connection_revision == selection.connection_revision
            && prior.site_id == selection.site_id
            && prior.network.fingerprint == selected.fingerprint
    }) {
        p.authorize(&mut tx, hid, false).await?;
        tx.commit().await?;
        return Ok(prior.clone());
    }
    let now = p.authorize(&mut tx, hid, false).await?;
    let saved = Saved {
        version: 1,
        revision: old.checked_add(1).ok_or_else(unavailable)?,
        connection_id: selection.connection_id,
        site_id: selection.site_id,
        connection_revision: selection.connection_revision,
        selected_at: now,
        network: selected,
    };
    let value = serde_json::to_value(&saved).map_err(|_| unavailable())?;
    if serde_json::to_vec(&value).map_err(|_| unavailable())?.len() > 8192 {
        return Err(unavailable());
    }
    sqlx::query("UPDATE network_households SET phone_network_scope=$2 WHERE id=$1")
        .bind(hid)
        .bind(value)
        .execute(&mut *tx)
        .await?;
    p.authorize(&mut tx, hid, false).await?;
    tx.commit().await?;
    Ok(saved)
}
pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/network/households/{hid}/web-protection/home-network",
            get(read).post(choose),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/sites/{site}/phone-networks",
            get(candidates),
        )
        .layer(DefaultBodyLimit::max(8192))
}
