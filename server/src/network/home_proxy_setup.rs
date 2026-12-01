//! Short-lived private phone handoff; persistent credentials stay hash-only in
//! PostgreSQL. No native trust installation or person identity is asserted.
use std::{
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    extract::{
        rejection::{FormRejection, JsonRejection},
        ConnectInfo, Extension, Form, Path, State,
    },
    http::{header, HeaderMap, StatusCode},
    middleware::{from_fn, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use parking_lot::Mutex;
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use super::{authz, gateway_auth, home_proxy, home_proxy_api, home_proxy_runtime::Connection};
use crate::{
    error::{ApiError, ApiResult},
    http::AuthUser,
    state::AppState,
};

const LINK_LIFETIME: Duration = Duration::from_secs(600);
const MAX_LINKS: usize = 64;

#[derive(Clone)]
struct Pending {
    token_hash: String,
    home: Uuid,
    device: Uuid,
    credential: Uuid,
    secret: SecretString,
    expires: Instant,
}

#[derive(Default)]
pub(crate) struct Links(Mutex<VecDeque<Pending>>);
impl Links {
    fn put(&self, home: Uuid, issued: &home_proxy::Issued) -> String {
        let token = gateway_auth::new_secret();
        let mut links = self.0.lock();
        links.retain(|link| {
            link.expires > Instant::now()
                && (link.home, link.device) != (home, issued.protection.device_id)
        });
        if links.len() == MAX_LINKS {
            links.pop_front();
        }
        links.push_back(Pending {
            token_hash: token_hash(&token),
            home,
            device: issued.protection.device_id,
            credential: issued.protection.credential_id,
            secret: SecretString::from(issued.secret.expose().to_owned()),
            expires: Instant::now() + LINK_LIFETIME,
        });
        token
    }
    fn peek(&self, token: &str) -> Option<Pending> {
        if token.len() != 43
            || !token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return None;
        }
        let hash = token_hash(token);
        let mut links = self.0.lock();
        links.retain(|link| link.expires > Instant::now());
        links.iter().find(|link| link.token_hash == hash).cloned()
    }
    fn consume(&self, token: &str, expected: Uuid) -> Option<(Pending, String)> {
        let hash = token_hash(token);
        let mut links = self.0.lock();
        links.retain(|link| link.expires > Instant::now());
        let index = links
            .iter()
            .position(|link| link.token_hash == hash && link.credential == expected)?;
        let mut pending = links.remove(index)?;
        let continuation = gateway_auth::new_secret();
        pending.token_hash = token_hash(&continuation);
        // Resume after an OS/app switch without retaining the device secret
        // in browser storage. Each cursor is single-use; original expiry is
        // unchanged and the same bounded memory-only handoff owns the secret.
        links.push_back(pending.clone());
        Some((pending, continuation))
    }
    pub(super) fn cancel(&self, home: Uuid, device: Uuid) {
        self.0
            .lock()
            .retain(|link| (link.home, link.device) != (home, device));
    }
}
fn token_hash(token: &str) -> String {
    crate::auth::secrets::sha256_hex_bytes(token.as_bytes())
}
fn denied() -> ApiError {
    ApiError::status(
        StatusCode::UNAUTHORIZED,
        "This setup link is invalid or has expired",
    )
}

#[derive(Serialize)]
pub(super) struct Created {
    pub setup_url: String,
    pub setup_qr_svg_base64: String,
    pub expires_in_seconds: u64,
    #[serde(skip)]
    pub credential_id: Uuid,
}

fn origin(state: &AppState) -> ApiResult<url::Url> {
    let error = || ApiError::conflict("Connect a secure app address before setting up a phone");
    let value = state
        .settings
        .public_base_url
        .as_deref()
        .ok_or_else(error)?;
    let url = url::Url::parse(value).map_err(|_| error())?;
    if value.len() > 512
        || url.scheme() != "https"
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
    {
        return Err(error());
    }
    Ok(url)
}

pub(super) async fn begin(
    state: &AppState,
    actor: Uuid,
    home: Uuid,
    device: Uuid,
) -> ApiResult<Created> {
    begin_inner(state, actor, home, device, None).await
}
async fn begin_inner(
    state: &AppState,
    actor: Uuid,
    home: Uuid,
    device: Uuid,
    parent: Option<&super::parent_session::ParentSession>,
) -> ApiResult<Created> {
    authz::require_network_admin(&state.db, actor, home).await?;
    let url = origin(state)?;
    if !state.home_web_protection.can_setup(home) {
        return Err(ApiError::conflict(
            "Web protection is not ready for setup on this installation",
        ));
    }
    let issued = if let Some(parent) = parent {
        home_proxy::issue_parent(&state.db, home, device, parent).await?
    } else {
        home_proxy::issue(&state.db, home, actor, device).await?
    };
    make_link(state, home, issued, url)
}
pub(super) async fn begin_family(
    state: &AppState,
    family: &super::family_device_setup::FamilySession,
    device: Uuid,
    replace_existing: bool,
) -> ApiResult<Created> {
    let home = family.home();
    super::home_network_scope::load(&state.db, home)
        .await?
        .ok_or_else(|| ApiError::conflict("Ask a parent to choose Home Wi-Fi first"))?;
    let url = origin(state)?;
    if !state.home_web_protection.can_setup(home) {
        return Err(ApiError::conflict(
            "Web protection needs a parent's attention",
        ));
    }
    let issued = home_proxy::issue_family(&state.db, device, family, replace_existing).await?;
    make_link(state, home, issued, url)
}
fn make_link(
    state: &AppState,
    home: Uuid,
    issued: home_proxy::Issued,
    mut url: url::Url,
) -> ApiResult<Created> {
    let token = state.home_web_setup.put(home, &issued);
    url.set_path("/network/device-setup");
    // The browser fragment never becomes a reverse-proxy URL or referrer.
    url.set_fragment(Some(&token));
    let setup_url: String = url.into();
    let qr = qrcode::QrCode::new(setup_url.as_bytes())
        .map_err(|_| ApiError::conflict("The secure setup address is too long"))?;
    let svg = qr
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(256, 256)
        .quiet_zone(true)
        .build();
    Ok(Created {
        setup_url,
        setup_qr_svg_base64: STANDARD.encode(svg),
        expires_in_seconds: LINK_LIFETIME.as_secs(),
        credential_id: issued.protection.credential_id,
    })
}

async fn create(
    Path((home, device)): Path<(Uuid, Uuid)>,
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    body: Result<Json<home_proxy_api::Empty>, JsonRejection>,
) -> ApiResult<Response> {
    home_proxy_api::require_https(&state, &headers, peer)?;
    home_proxy_api::body(body)?;
    let parent = super::parent_session::ParentSession::from_request(&user, &headers, true)?;
    let created = begin_inner(&state, parent.user(), home, device, Some(&parent)).await?;
    super::api::audit_network(
        &state,
        &user,
        None,
        home,
        "home_proxy_device_setup",
        json!({"device_id":device,"credential_id":created.credential_id}),
    )
    .await;
    Ok(private(Json(created).into_response()))
}

fn basic(headers: &HeaderMap) -> Option<vantyr_network_proxy::PresentedCredential> {
    if headers.get_all(header::AUTHORIZATION).iter().count() != 1 {
        return None;
    }
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, encoded) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") || encoded.len() > 512 {
        return None;
    }
    let decoded = String::from_utf8(STANDARD.decode(encoded).ok()?).ok()?;
    let (id, secret) = decoded.split_once(':')?;
    vantyr_network_proxy::PresentedCredential::from_parts(id.parse().ok()?, secret)
}
async fn authenticate(
    state: &AppState,
    credential: &vantyr_network_proxy::PresentedCredential,
) -> ApiResult<home_proxy::Renewed> {
    home_proxy::renew(
        &state.db,
        Some(&gateway_auth::format_bearer(
            credential.id,
            credential.secret(),
        )),
    )
    .await
}

fn profile(
    state: &AppState,
    connection: &Connection,
    credential: &vantyr_network_proxy::PresentedCredential,
    scope: Option<&vantyr_network_proxy::connection_profile::HomeNetwork>,
) -> ApiResult<Value> {
    let origin = origin(state)?;
    let control_host = match origin.host().expect("validated origin") {
        url::Host::Domain(host) => host.to_owned(),
        url::Host::Ipv4(ip) => ip.to_string(),
        url::Host::Ipv6(ip) => ip.to_string(),
    };
    let server_name = connection.endpoint.ip().to_string();
    let outbound = vantyr_network_proxy::connection_profile::HttpOutbound::new(
        connection.endpoint,
        &server_name,
        Some(&connection.certificate.public_cert_pem),
        credential.id,
        credential.secret(),
    )
    .map_err(|_| ApiError::conflict("Device connection settings need attention"))?;
    // Only a parent-selected, controller-observed scope enables automatic
    // Home matching. Existing explicit manual profiles remain distinguishable.
    let profile = vantyr_network_proxy::connection_profile::MobileProfile::new(
        outbound,
        connection.dns_server,
        &control_host,
        scope,
    )
    .map_err(|_| ApiError::conflict("Device connection settings need attention"))?;
    serde_json::to_value(profile)
        .map_err(|_| ApiError::conflict("Device connection settings need attention"))
}

async fn read_profile(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
) -> ApiResult<Response> {
    home_proxy_api::require_https(&state, &headers, peer)?;
    let credential = basic(&headers).ok_or_else(denied)?;
    let authorized = authenticate(&state, &credential).await?;
    let connection = state.home_web_protection.connection_for(
        authorized.household_id,
        authorized.device_id,
        &credential,
    )?;
    let saved = super::home_network_scope::load(&state.db, authorized.household_id).await?;
    if authorized.family_setup && saved.is_none() {
        return Err(ApiError::conflict("Home Wi-Fi needs a parent's attention"));
    }
    let scope = saved.as_ref().map(|s| s.profile_scope()).transpose()?;
    Ok(private(
        Json(profile(&state, &connection, &credential, scope.as_ref())?).into_response(),
    ))
}

async fn read_status(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
) -> ApiResult<Response> {
    home_proxy_api::require_https(&state, &headers, peer)?;
    let credential = basic(&headers).ok_or_else(denied)?;
    let authorized = authenticate(&state, &credential).await?;
    let connection = state.home_web_protection.connection_for(
        authorized.household_id,
        authorized.device_id,
        &credential,
    )?;
    Ok(private(Json(json!({"device_id":authorized.device_id,"last_proxy_at":connection.last_proxy_at,
        "last_inspected_at":connection.last_inspected_at,"certificate_fingerprint":connection.certificate.cert_fingerprint_sha256,
        "coverage":"observed_requests_only","device_trust_removed":false})).into_response()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Handoff {
    token: String,
    #[serde(default)]
    consume: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum CertificateFormat {
    Apple,
    Android,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CertificateDownload {
    token: String,
    format: CertificateFormat,
}

/// A real HTTPS file response for native certificate installers. The private
/// capability travels in a POST body, never a URL, cookie or long-lived secret.
async fn certificate(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    request: Result<Form<CertificateDownload>, FormRejection>,
) -> ApiResult<Response> {
    home_proxy_api::require_https(&state, &headers, peer)?;
    let Form(request) =
        request.map_err(|_| ApiError::bad_request("Invalid certificate request"))?;
    let pending = state
        .home_web_setup
        .peek(&request.token)
        .ok_or_else(denied)?;
    let credential = vantyr_network_proxy::PresentedCredential::from_parts(
        pending.credential,
        pending.secret.expose_secret(),
    )
    .ok_or_else(denied)?;
    let authorized = authenticate(&state, &credential).await?;
    if (authorized.household_id, authorized.device_id) != (pending.home, pending.device) {
        return Err(denied());
    }
    let connection =
        state
            .home_web_protection
            .connection_for(pending.home, pending.device, &credential)?;
    let (content_type, disposition, bytes) = match request.format {
        CertificateFormat::Apple => (
            "application/x-apple-aspen-config",
            "attachment; filename=\"Vantyr.mobileconfig\"",
            apple_profile(pending.home, &connection.certificate_der).into_bytes(),
        ),
        CertificateFormat::Android => (
            "application/x-x509-ca-cert",
            "attachment; filename=\"Vantyr-Home.cer\"",
            connection.certificate_der,
        ),
    };
    Ok(private(
        (
            [
                (header::CONTENT_TYPE, content_type),
                (header::CONTENT_DISPOSITION, disposition),
            ],
            bytes,
        )
            .into_response(),
    ))
}

async fn handoff(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    body: Result<Json<Handoff>, JsonRejection>,
) -> ApiResult<Response> {
    home_proxy_api::require_https(&state, &headers, peer)?;
    let Json(request) = body.map_err(|error| {
        ApiError::status(
            if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
                StatusCode::PAYLOAD_TOO_LARGE
            } else {
                StatusCode::BAD_REQUEST
            },
            "Invalid setup request",
        )
    })?;
    let pending = state
        .home_web_setup
        .peek(&request.token)
        .ok_or_else(denied)?;
    let credential = vantyr_network_proxy::PresentedCredential::from_parts(
        pending.credential,
        pending.secret.expose_secret(),
    )
    .ok_or_else(denied)?;
    let authorized = authenticate(&state, &credential).await?;
    if (authorized.household_id, authorized.device_id) != (pending.home, pending.device) {
        return Err(denied());
    }
    let connection =
        state
            .home_web_protection
            .connection_for(pending.home, pending.device, &credential);
    if !request.consume {
        return Ok(private(Json(json!({"ready":connection.is_ok(),"expires_in_seconds":pending.expires.saturating_duration_since(Instant::now()).as_secs()})).into_response()));
    }
    let connection = connection?;
    let saved = super::home_network_scope::load(&state.db, pending.home).await?;
    if authorized.family_setup && saved.is_none() {
        return Err(ApiError::conflict("Home Wi-Fi needs a parent's attention"));
    }
    let (pending, continuation) = state
        .home_web_setup
        .consume(&request.token, pending.credential)
        .ok_or_else(denied)?;
    let mut remote = origin(&state)?;
    remote.set_path("/device/network/web-protection/profile");
    remote
        .set_username(&pending.credential.to_string())
        .map_err(|_| denied())?;
    remote
        .set_password(Some(pending.secret.expose_secret()))
        .map_err(|_| denied())?;
    let mut import =
        url::Url::parse("sing-box://import-remote-profile").expect("static import scheme");
    import.query_pairs_mut().append_pair("url", remote.as_str());
    import.set_fragment(Some("Vantyr"));
    let mode = if saved.is_some() {
        "home_wifi"
    } else {
        "manual_home"
    };
    let home_wifi = saved
        .as_ref()
        .map(|s| json!({"label":s.network.label,"wifi_ssids":s.network.wifi_ssids}));
    let der = connection.certificate_der;
    Ok(private(Json(json!({"import_url":import.as_str(),"credential_id":pending.credential,"secret":pending.secret.expose_secret(),"continuation_token":continuation,
        "certificate_der_base64":STANDARD.encode(&der),"apple_profile":apple_profile(pending.home, &der),
        "certificate_fingerprint":connection.certificate.cert_fingerprint_sha256,"certificate_subject":connection.certificate.subject,
        "expires_at":authorized.expires_at,"mode":mode,"home_wifi":home_wifi,"coverage":"unverified"})).into_response()))
}

fn apple_profile(home: Uuid, der: &[u8]) -> String {
    // Only fixed text, UUIDs and base64 enter XML. No parent-provided label or
    // certificate key is inserted. This installs a root, not a supervised-only
    // global proxy payload. OS installation/full-trust approval stays explicit.
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>PayloadType</key><string>Configuration</string><key>PayloadVersion</key><integer>1</integer>
<key>PayloadIdentifier</key><string>com.vantyr.home.{home}.web-trust</string><key>PayloadUUID</key><string>{}</string>
<key>PayloadDisplayName</key><string>Vantyr web protection</string><key>PayloadRemovalDisallowed</key><false/>
<key>PayloadDescription</key><string>Allows Vantyr to inspect supported HTTPS traffic. Approve only for your own home.</string>
<key>PayloadContent</key><array><dict><key>PayloadType</key><string>com.apple.security.root</string>
<key>PayloadVersion</key><integer>1</integer><key>PayloadIdentifier</key><string>com.vantyr.home.{home}.root</string>
<key>PayloadUUID</key><string>{}</string><key>PayloadDisplayName</key><string>Vantyr Home</string>
<key>PayloadContent</key><data>{}</data></dict></array></dict></plist>"#,
        Uuid::new_v4(),
        Uuid::new_v4(),
        STANDARD.encode(der)
    )
}

fn private(mut response: Response) -> Response {
    for (name, value) in [
        (header::CACHE_CONTROL, "no-store"),
        (header::PRAGMA, "no-cache"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ] {
        response
            .headers_mut()
            .insert(name, value.parse().expect("static privacy header"));
    }
    response
}
async fn challenge(request: axum::extract::Request, next: Next) -> Response {
    let mut response = private(next.run(request).await);
    if response.status() == StatusCode::UNAUTHORIZED {
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            "Basic realm=\"Vantyr device\", charset=\"UTF-8\""
                .parse()
                .unwrap(),
        );
    }
    response
}
async fn privacy(request: axum::extract::Request, next: Next) -> Response {
    private(next.run(request).await)
}
pub(super) fn parent_routes() -> Router<Arc<AppState>> {
    Router::new().route(
        "/network/households/{hid}/devices/{did}/web-protection/setup",
        post(create),
    )
}
pub(super) fn device_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/device/network/web-protection/profile", get(read_profile))
        .route("/device/network/web-protection/status", get(read_status))
        .layer(from_fn(challenge))
        .merge(
            Router::new()
                .route("/device/network/web-protection/setup", post(handoff))
                .route(
                    "/device/network/web-protection/certificate",
                    post(certificate),
                )
                .layer(from_fn(privacy)),
        )
}
