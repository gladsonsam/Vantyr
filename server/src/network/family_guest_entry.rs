//! Guest redirect hints select an association; they never authorize it. The
//! HTTPS browser context survives the existing OIDC round trip, then binds to
//! exactly one verified family session and parent-approved personal device.
use super::{
    controller_db, controller_service as controllers, enroll_auth,
    family_device_setup::FamilySession, family_portal, home_network_scope::Saved, home_proxy_api,
};
use crate::{
    error::{ApiError, ApiResult},
    state::AppState,
};
use axum::{
    extract::{ConnectInfo, Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Redirect, Response},
    routing::get,
    Json, Router,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{FromRow, PgConnection};
use std::{net::SocketAddr, sync::Arc};
use uuid::Uuid;

const COOKIE: &str = "__Host-vantyr-guest";
const MAX_ENTRIES: i64 = 32;
/// The only plaintext portal surface is a canonical redirect-only GET path.
/// No API, nested path, escaped site, credential exchange or state creation.
pub fn is_bootstrap_path(path: &str) -> bool {
    path.strip_prefix("/guest/s/")
        .map(|site| site.strip_suffix('/').unwrap_or(site))
        .is_some_and(|site| vantyr_network_unifi::config::validate_resource_id(site).is_ok())
}

fn unavailable() -> ApiError {
    ApiError::conflict("Reconnect to Home Wi-Fi and try again")
}

// Other UniFi redirect fields (including url/redirect/ap/ssid) are intentionally
// ignored. They cannot select the origin, Home, Wi-Fi, device, or return path.
#[derive(Deserialize)]
struct Hint {
    id: String,
}
fn canonical_mac(value: &str) -> ApiResult<String> {
    let parts: Vec<_> = value.split(':').collect();
    if parts.len() != 6
        || parts
            .iter()
            .any(|p| p.len() != 2 || !p.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(ApiError::bad_request("Invalid Wi-Fi entry"));
    }
    Ok(value.to_ascii_lowercase())
}
fn origin(s: &AppState) -> ApiResult<url::Url> {
    bootstrap_origin(s.settings.public_base_url.as_deref())
}
pub(super) fn bootstrap_origin(value: Option<&str>) -> ApiResult<url::Url> {
    let url = url::Url::parse(value.ok_or_else(unavailable)?).map_err(|_| unavailable())?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "" | "/")
    {
        return Err(unavailable());
    }
    Ok(url)
}

/// HTTP bootstrap performs no identity lookup, cookie creation or router action.
/// The browser first reaches the configured, certificate-verified HTTPS origin.
async fn entry(
    Path(site): Path<String>,
    Query(hint): Query<Hint>,
    State(s): State<Arc<AppState>>,
) -> ApiResult<Response> {
    bootstrap_redirect(s.settings.public_base_url.as_deref(), &site, &hint.id)
}
/// Shared by the app and the standalone Docker entry. This creates no session,
/// database state or router authorization; the MAC remains an untrusted hint.
pub(super) fn bootstrap_redirect(
    public_base_url: Option<&str>,
    site: &str,
    hint: &str,
) -> ApiResult<Response> {
    vantyr_network_unifi::config::validate_resource_id(site).map_err(|_| unavailable())?;
    let mac = canonical_mac(hint)?;
    let mut url = bootstrap_origin(public_base_url)?;
    url.set_path(&format!("/api/family/guest/{site}"));
    url.query_pairs_mut().append_pair("id", &mac);
    Ok((
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        Redirect::to(url.as_str()),
    )
        .into_response())
}
async fn selection(conn: &mut PgConnection, hid: Uuid, expected: &Saved) -> ApiResult<()> {
    let enabled: Option<bool> = sqlx::query_scalar(
        "SELECT family_portal_enabled FROM network_households WHERE id=$1 FOR UPDATE",
    )
    .bind(hid)
    .fetch_optional(&mut *conn)
    .await?;
    if enabled != Some(true) {
        return Err(unavailable());
    }
    let saved = super::controller_portal::scope(conn, hid, expected.connection_id).await?;
    if saved.revision != expected.revision
        || saved.connection_revision != expected.connection_revision
        || saved.site_id != expected.site_id
        || saved.network.fingerprint != expected.network.fingerprint
    {
        return Err(unavailable());
    }
    let row = controller_db::lock_connection(conn, hid, saved.connection_id)
        .await?
        .ok_or_else(unavailable)?;
    let sites: Vec<String> =
        serde_json::from_value(row.site_allowlist).map_err(|_| unavailable())?;
    if row.auth_kind != "session"
        || row.revision != saved.connection_revision
        || !sites.contains(&saved.site_id)
    {
        return Err(unavailable());
    }
    Ok(())
}
/// A legacy redirect has only the site name. Never choose the first Home or
/// accept a caller-supplied Home UUID when the server's selection is ambiguous.
pub(super) async fn unique_home(s: &AppState, site: &str) -> ApiResult<Option<(Uuid, Saved)>> {
    let homes:Vec<(Uuid,Value)>=sqlx::query_as("SELECT id,phone_network_scope FROM network_households WHERE family_portal_enabled AND phone_network_scope->>'site_id'=$1 ORDER BY id LIMIT 2")
        .bind(site).fetch_all(&s.db).await?;
    if homes.len() != 1 {
        return Ok(None);
    }
    let (hid, value) = homes.into_iter().next().ok_or_else(unavailable)?;
    let saved: Saved = serde_json::from_value(value).map_err(|_| unavailable())?;
    saved.profile_scope()?;
    Ok(Some((hid, saved)))
}
async fn secure_entry(
    Path(site): Path<String>,
    Query(hint): Query<Hint>,
    State(s): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
) -> ApiResult<Response> {
    home_proxy_api::require_https(&s, &headers, peer)?;
    vantyr_network_unifi::config::validate_resource_id(&site).map_err(|_| unavailable())?;
    let mac = canonical_mac(&hint.id)?;
    let (hid, saved) = unique_home(&s, &site).await?.ok_or_else(unavailable)?;
    let mut tx = s.db.begin().await?;
    selection(&mut tx, hid, &saved).await?;
    let row = controller_db::lock_connection(&mut tx, hid, saved.connection_id)
        .await?
        .ok_or_else(unavailable)?;
    tx.commit().await?;
    let _permit = controllers::controller_io()?;
    let client =
        controllers::stored_session(&row, controllers::custody(&s.controller_credentials)?)?;
    let observed = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        let _ = super::controller_portal::observed_scope(&s, hid, &client, &saved).await?;
        let choices = client
            .portal_wifi(&site, &saved.network.network_id)
            .await
            .map_err(controllers::controller_error)?;
        if choices.len() > 16 {
            return Err(unavailable());
        }
        let mut found = None;
        for wifi in choices
            .into_iter()
            .filter(|w| w.guest == Some(true) && saved.network.wifi_ssids.contains(&w.label))
        {
            // Missing/wrong association is a non-match. All other controller
            // errors abort rather than treating an outage as an absent client.
            match client
                .guest_association_when_ready(&site, &saved.network.network_id, &wifi.id, &mac)
                .await
            {
                Ok(guest) => {
                    if found.is_some() {
                        return Err(unavailable());
                    }
                    found = Some((wifi.id, guest.association_fingerprint()));
                }
                Err(
                    vantyr_network_unifi::Error::Missing | vantyr_network_unifi::Error::StalePlan,
                ) => {}
                Err(error) => return Err(controllers::controller_error(error)),
            }
        }
        found.ok_or_else(unavailable)
    })
    .await;
    let _ = client.logout().await;
    let (wifi, fingerprint) = observed.map_err(|_| unavailable())??;
    let browser = enroll_auth::new_secret();
    let mut tx = s.db.begin().await?;
    selection(&mut tx, hid, &saved).await?;
    sqlx::query("DELETE FROM network_family_guest_entries WHERE household_id=$1 AND expires_at<=clock_timestamp()")
        .bind(hid).execute(&mut *tx).await?;
    // Refreshing this browser replaces its own context without consuming a new
    // slot. No context can be looked up by MAC, hostname or a query token.
    if let Ok(old) = family_portal::cookie(&headers, COOKIE) {
        sqlx::query(
            "DELETE FROM network_family_guest_entries WHERE browser_hash=$1 AND household_id=$2",
        )
        .bind(enroll_auth::hash_secret(&old))
        .bind(hid)
        .execute(&mut *tx)
        .await?;
    }
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM network_family_guest_entries WHERE household_id=$1",
    )
    .bind(hid)
    .fetch_one(&mut *tx)
    .await?;
    if count >= MAX_ENTRIES {
        return Err(ApiError::status(
            StatusCode::TOO_MANY_REQUESTS,
            "Please try again shortly",
        ));
    }
    sqlx::query("INSERT INTO network_family_guest_entries(browser_hash,household_id,connection_id,connection_revision,scope_revision,site_id,network_id,wifi_id,client_mac,association_hash,expires_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,clock_timestamp()+interval '10 minutes')")
        .bind(enroll_auth::hash_secret(&browser)).bind(hid).bind(saved.connection_id)
        .bind(saved.connection_revision).bind(saved.revision).bind(site).bind(saved.network.network_id)
        .bind(wifi).bind(mac).bind(fingerprint).execute(&mut *tx).await?;
    tx.commit().await?;
    let mut response = Redirect::to(&format!("/family/{hid}?wifi=join")).into_response();
    response.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_str(&format!(
            "{COOKIE}={}; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=600",
            browser.expose()
        ))
        .map_err(|_| unavailable())?,
    );
    Ok(response)
}

#[derive(FromRow)]
struct Entry {
    household_id: Uuid,
    connection_id: Uuid,
    connection_revision: i64,
    scope_revision: i64,
    site_id: String,
    network_id: String,
    wifi_id: String,
    client_mac: String,
    association_hash: String,
    family_session_hash: Option<String>,
    expires_at: DateTime<Utc>,
}
pub(super) struct Bound {
    pub proof: FamilySession,
    pub grant: super::family_device_setup::Grant,
    pub saved: Saved,
    pub row: controller_db::ConnectionRow,
    pub guest: vantyr_network_unifi::session_guest::SessionGuest,
    pub wifi: String,
    pub device: Uuid,
    pub label: String,
    pub expires_at: DateTime<Utc>,
    pub browser_hash: String,
    pub session_hash: String,
}
pub(super) async fn resolve(
    s: &AppState,
    headers: &HeaderMap,
    peer: SocketAddr,
    write: bool,
) -> ApiResult<Bound> {
    home_proxy_api::require_https(&s, &headers, peer)?;
    let proof = FamilySession::read(s, headers, write).await?;
    let browser = family_portal::cookie(&headers, COOKIE)?;
    let session = family_portal::cookie(&headers, family_portal::SESSION_COOKIE)?;
    let hash = enroll_auth::hash_secret(&browser);
    let session_hash = enroll_auth::hash_secret(&session);
    let initial: Entry = sqlx::query_as("SELECT household_id,connection_id,connection_revision,scope_revision,site_id,network_id,wifi_id,client_mac,association_hash,family_session_hash,expires_at FROM network_family_guest_entries WHERE browser_hash=$1 AND household_id=$2 AND expires_at>clock_timestamp()")
        .bind(&hash).bind(proof.home()).fetch_optional(&s.db).await?.ok_or_else(unavailable)?;
    if initial
        .family_session_hash
        .as_ref()
        .is_some_and(|h| h != &session_hash)
    {
        return Err(unavailable());
    }
    let mut tx = s.db.begin().await?;
    let saved =
        super::controller_portal::scope(&mut tx, proof.home(), initial.connection_id).await?;
    selection(&mut tx, proof.home(), &saved).await?;
    let row = controller_db::lock_connection(&mut tx, proof.home(), saved.connection_id)
        .await?
        .ok_or_else(unavailable)?;
    tx.commit().await?;
    let _permit = controllers::controller_io()?;
    let client =
        controllers::stored_session(&row, controllers::custody(&s.controller_credentials)?)?;
    let observed = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        let _ = super::controller_portal::observed_scope(s, proof.home(), &client, &saved).await?;
        client
            .guest_association(
                &initial.site_id,
                &initial.network_id,
                &initial.wifi_id,
                &initial.client_mac,
            )
            .await
            .map_err(controllers::controller_error)
    })
    .await;
    let _ = client.logout().await;
    let observed = observed.map_err(|_| unavailable())??;
    if observed.association_fingerprint() != initial.association_hash {
        return Err(unavailable());
    }
    let mut tx = s.db.begin().await?;
    selection(&mut tx, proof.home(), &saved).await?;
    let entry: Entry = sqlx::query_as("SELECT household_id,connection_id,connection_revision,scope_revision,site_id,network_id,wifi_id,client_mac,association_hash,family_session_hash,expires_at FROM network_family_guest_entries WHERE browser_hash=$1 AND household_id=$2 FOR UPDATE")
        .bind(&hash).bind(proof.home()).fetch_optional(&mut *tx).await?.ok_or_else(unavailable)?;
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut *tx)
        .await?;
    if entry.expires_at <= now
        || entry.connection_id != saved.connection_id
        || entry.connection_revision != saved.connection_revision
        || entry.scope_revision != saved.revision
        || entry.site_id != saved.site_id
        || entry.network_id != saved.network.network_id
        || entry.association_hash != initial.association_hash
        || entry.wifi_id != initial.wifi_id
        || entry.client_mac != initial.client_mac
        || entry
            .family_session_hash
            .as_ref()
            .is_some_and(|h| h != &session_hash)
    {
        return Err(unavailable());
    }
    // Only a current parent-confirmed personal assignment may match. No device
    // or person is created from a hostname, MAC or untrusted portal redirect.
    let device: Option<(Uuid,String)> = sqlx::query_as("SELECT d.id,d.label FROM network_devices d JOIN network_family_device_assignments a ON a.device_id=d.id WHERE a.household_id=$1 AND d.canonical_key=$2 AND a.member_id=(SELECT member_id FROM network_family_sessions WHERE token_hash=$3 AND household_id=$1) ORDER BY d.id LIMIT 1")
        .bind(entry.household_id).bind(entry.client_mac.replace(':',""))
        .bind(&session_hash).fetch_optional(&mut *tx).await?;
    let (device, label) = device.ok_or_else(|| ApiError::forbidden())?;
    let grant = proof.authorize(&mut tx, entry.household_id, device).await?;
    sqlx::query(
        "UPDATE network_family_guest_entries SET family_session_hash=$2 WHERE browser_hash=$1",
    )
    .bind(&hash)
    .bind(&session_hash)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Bound {
        proof,
        grant,
        saved,
        row,
        guest: observed,
        wifi: entry.wifi_id,
        device,
        label,
        expires_at: entry.expires_at,
        browser_hash: hash,
        session_hash,
    })
}
pub(super) async fn fresh(_s: &AppState, bound: &Bound, conn: &mut PgConnection) -> ApiResult<()> {
    selection(conn, bound.proof.home(), &bound.saved).await?;
    let current = bound
        .proof
        .authorize(conn, bound.proof.home(), bound.device)
        .await?;
    if current != bound.grant {
        return Err(ApiError::forbidden());
    }
    let valid:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_family_guest_entries WHERE browser_hash=$1 AND household_id=$2 AND family_session_hash=$3 AND expires_at>clock_timestamp() AND association_hash=$4 AND connection_revision=$5 AND scope_revision=$6)")
        .bind(&bound.browser_hash).bind(bound.proof.home()).bind(&bound.session_hash)
        .bind(bound.guest.association_fingerprint()).bind(bound.saved.connection_revision)
        .bind(bound.saved.revision).fetch_one(conn).await?;
    if !valid {
        return Err(unavailable());
    }
    Ok(())
}
async fn context(
    State(s): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
) -> ApiResult<Response> {
    let bound = resolve(&s, &headers, peer, false).await?;
    Ok(Json(json!({"device_id":bound.device,"label":bound.label,"expires_at":bound.expires_at,
        "wifi_id":bound.wifi,"guest_access_authorized":bound.guest.authorized(),"access_minutes":vantyr_network_unifi::session_guest_access::MINUTES,"stage":"family_entry"})).into_response())
}
pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/guest/s/{site}/", get(entry))
        .route("/guest/s/{site}", get(entry))
        .route("/api/family/guest/{site}", get(secure_entry))
}

pub(super) fn authenticated_routes() -> Router<Arc<AppState>> {
    Router::new().route("/api/family/wifi", get(context))
}
