//! Operator-private configuration of the maintained Wi-Fi authentication service.
//! Presence describes configuration, never a phone's connection or installed trust.
use crate::error::{ApiError, ApiResult};
use chrono::{DateTime, Utc};
use secrecy::SecretString;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{net::Ipv4Addr, path::PathBuf};
use uuid::Uuid;
fn unavailable() -> ApiError {
    ApiError::conflict("Personal Wi-Fi authentication needs setup")
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    version: u32,
    home_id: Uuid,
    wifi_id: String,
    #[serde(default)]
    wifi_label: Option<String>,
    network_id: String,
    server_name: String,
    listen_address: Ipv4Addr,
    port: u16,
    nas_addresses: Vec<Ipv4Addr>,
    certificate_expires_at: DateTime<Utc>,
    ca_pem: String,
    nas_secret: String,
}
pub(super) struct Configuration(Stored);
impl Configuration {
    pub(super) fn home(&self) -> Uuid {
        self.0.home_id
    }
    pub(super) fn wifi(&self) -> &str {
        &self.0.wifi_id
    }
    pub(super) fn network(&self) -> &str {
        &self.0.network_id
    }
    pub(super) fn address(&self) -> Ipv4Addr {
        self.0.listen_address
    }
    pub(super) fn port(&self) -> u16 {
        self.0.port
    }
    pub(super) fn nas(&self) -> Vec<std::net::IpAddr> {
        self.0.nas_addresses.iter().map(|ip| (*ip).into()).collect()
    }
    pub(super) fn secret(&self) -> SecretString {
        self.0.nas_secret.clone().into()
    }
    pub(super) fn certificate(&self) -> &str {
        &self.0.ca_pem
    }
    pub(super) fn fingerprint(&self) -> String {
        crate::auth::secrets::sha256_hex_bytes(&serde_json::to_vec(&json!({"home":self.0.home_id,"wifi":self.0.wifi_id,"network":self.0.network_id,
            "address":self.0.listen_address,"port":self.0.port,"nas":self.0.nas_addresses,"name":self.0.server_name,
            "expires":self.0.certificate_expires_at,"ca":self.0.ca_pem,"secret":self.0.nas_secret})).expect("fixed configuration JSON"))
    }
    pub(super) fn view(&self) -> Value {
        json!({"configured":true,"wifi_id":self.0.wifi_id,"network_id":self.0.network_id,
        "wifi_label":self.0.wifi_label,"server_name":self.0.server_name,"certificate_expires_at":self.0.certificate_expires_at,"phone_verification":"pending"})
    }
}
/// The path comes from startup configuration, never a browser or worker.
pub(crate) struct Service {
    path: PathBuf,
}
impl Service {
    pub(crate) fn open(path: PathBuf) -> ApiResult<Self> {
        let service = Self { path };
        let _ = service.read()?;
        Ok(service)
    }
    pub(super) fn read(&self) -> ApiResult<Configuration> {
        let mut bytes = vantyr_network_pki::read_bounded_private(&self.path, 16384)
            .map_err(|_| unavailable())?;
        let parsed = serde_json::from_slice::<Stored>(&bytes);
        bytes.fill(0);
        let row = parsed.map_err(|_| unavailable())?;
        if row.version != 1
            || row.home_id.is_nil()
            || row.port == 0
            || !row.listen_address.is_private()
            || row.listen_address.is_loopback()
            || row
                .wifi_label
                .as_ref()
                .is_some_and(|s| s.is_empty() || s.len() > 32 || s.chars().any(char::is_control))
            || !matches!(row.nas_secret.len(), 48 | 64)
            || !row.nas_secret.bytes().all(|b| b.is_ascii_hexdigit())
            || row.nas_addresses.is_empty()
            || row.nas_addresses.len() > 128
            || row
                .nas_addresses
                .iter()
                .any(|ip| !ip.is_private() || ip.is_loopback())
            || row
                .nas_addresses
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != row.nas_addresses.len()
            || row.certificate_expires_at <= Utc::now() + chrono::Duration::minutes(10)
            || row.ca_pem.len() > 8192
            || !row.ca_pem.starts_with("-----BEGIN CERTIFICATE-----")
            || row.ca_pem.contains("PRIVATE KEY")
        {
            return Err(unavailable());
        }
        for id in [&row.network_id, &row.wifi_id] {
            vantyr_network_unifi::config::validate_resource_id(id).map_err(|_| unavailable())?;
        }
        vantyr_network_pki::names::validate_server_names(
            std::slice::from_ref(&row.server_name),
            &[],
        )
        .map_err(|_| unavailable())?;
        Ok(Configuration(row))
    }
}

fn configured(s: &crate::state::AppState, home: Uuid) -> ApiResult<Configuration> {
    let config = s.personal_wifi.as_ref().ok_or_else(unavailable)?.read()?;
    if config.home() != home {
        return Err(ApiError::forbidden());
    }
    Ok(config)
}
fn certificate_response(config: Configuration) -> axum::response::Response {
    use axum::response::IntoResponse;
    (
        [
            (
                axum::http::header::CONTENT_TYPE,
                "application/x-x509-ca-cert",
            ),
            (
                axum::http::header::CONTENT_DISPOSITION,
                "attachment; filename=Vantyr-WiFi.crt",
            ),
            (axum::http::header::CACHE_CONTROL, "no-store"),
        ],
        config.certificate().to_owned(),
    )
        .into_response()
}
async fn parent_status(
    axum::extract::Path(home): axum::extract::Path<Uuid>,
    axum::extract::State(s): axum::extract::State<std::sync::Arc<crate::state::AppState>>,
    axum::extract::Extension(user): axum::extract::Extension<crate::http::AuthUser>,
    headers: axum::http::HeaderMap,
) -> ApiResult<axum::Json<Value>> {
    let proof = super::parent_session::ParentSession::from_request(&user, &headers, false)?;
    let mut tx = proof.begin(&s.db, home).await?;
    let config = configured(&s, home)?;
    proof.authorize(&mut tx, home, false).await?;
    tx.commit().await?;
    Ok(axum::Json(config.view()))
}
async fn parent_certificate(
    axum::extract::Path(home): axum::extract::Path<Uuid>,
    axum::extract::State(s): axum::extract::State<std::sync::Arc<crate::state::AppState>>,
    axum::extract::Extension(user): axum::extract::Extension<crate::http::AuthUser>,
    headers: axum::http::HeaderMap,
) -> ApiResult<axum::response::Response> {
    let proof = super::parent_session::ParentSession::from_request(&user, &headers, false)?;
    let mut tx = proof.begin(&s.db, home).await?;
    let config = configured(&s, home)?;
    proof.authorize(&mut tx, home, false).await?;
    tx.commit().await?;
    Ok(certificate_response(config))
}
async fn family_config(
    s: &crate::state::AppState,
    headers: &axum::http::HeaderMap,
    peer: std::net::SocketAddr,
) -> ApiResult<Configuration> {
    super::home_proxy_api::require_https(s, headers, peer)?;
    let (session, member) = super::family_portal::session(s, headers, false).await?;
    if member.approved_at.is_none() || member.person_id.is_none() || member.revoked_at.is_some() {
        return Err(ApiError::forbidden());
    }
    configured(s, session.household_id)
}
async fn family_status(
    axum::extract::State(s): axum::extract::State<std::sync::Arc<crate::state::AppState>>,
    headers: axum::http::HeaderMap,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
) -> ApiResult<axum::Json<Value>> {
    let config = family_config(&s, &headers, peer).await?;
    let mut view = config.view();
    view["certificate_url"] = json!(format!(
        "/api/family/{}/personal-wifi/certificate",
        config.home()
    ));
    Ok(axum::Json(view))
}
async fn family_certificate(
    axum::extract::State(s): axum::extract::State<std::sync::Arc<crate::state::AppState>>,
    headers: axum::http::HeaderMap,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
) -> ApiResult<axum::response::Response> {
    Ok(certificate_response(
        family_config(&s, &headers, peer).await?,
    ))
}
/// Only the public Wi-Fi trust anchor is downloadable without a session.
/// Android's download manager may fetch outside the captive browser's cookie
/// jar. The Home is explicit; never select a default or export private config.
async fn public_family_certificate(
    axum::extract::Path(home): axum::extract::Path<Uuid>,
    axum::extract::State(s): axum::extract::State<std::sync::Arc<crate::state::AppState>>,
    headers: axum::http::HeaderMap,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
) -> ApiResult<axum::response::Response> {
    super::home_proxy_api::require_https(&s, &headers, peer)?;
    let enabled: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM network_households WHERE id=$1 AND family_portal_enabled)",
    )
    .bind(home)
    .fetch_one(&s.db)
    .await?;
    if !enabled {
        return Err(ApiError::not_found("Wi-Fi certificate not available"));
    }
    Ok(certificate_response(configured(&s, home)?))
}
pub(super) fn parent_routes() -> axum::Router<std::sync::Arc<crate::state::AppState>> {
    axum::Router::new()
        .route(
            "/network/households/{hid}/personal-wifi",
            axum::routing::get(parent_status),
        )
        .route(
            "/network/households/{hid}/personal-wifi/certificate",
            axum::routing::get(parent_certificate),
        )
}
pub(super) fn family_routes() -> axum::Router<std::sync::Arc<crate::state::AppState>> {
    axum::Router::new()
        .route(
            "/api/family/{hid}/personal-wifi/certificate",
            axum::routing::get(public_family_certificate),
        )
        .route(
            "/api/family/personal-wifi",
            axum::routing::get(family_status),
        )
        .route(
            "/api/family/personal-wifi/certificate",
            axum::routing::get(family_certificate),
        )
}
