//! Household authorization, durable credential custody and bounded controller
//! discovery. Controller configuration is observed separately from traffic or
//! device-trust coverage. Network I/O never holds household database locks.

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use chrono::Utc;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;
use vantyr_network_unifi::{ApiKey, ControllerConfig, Discovery, Error, HttpTransport};

use super::authz::{self, NetworkGrant};
use super::controller_custody::{ControllerCredentialStore, CredentialScope};
use super::controller_db::{self, ConnectionRow};
use super::controller_dto::{self, CreateConnectionBody, ReplaceCredentialBody, SelectSitesBody};
use super::db;
use crate::error::{ApiError, ApiResult};

/// Process-wide controller I/O admission. There is no waiting queue: a busy
/// setup call fails explicitly while ordinary control-plane routes keep running.
/// This does not alter dashboard or worker rate budgets.
const MAX_CONTROLLER_IO: usize = 8;
static CONTROLLER_IO: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(MAX_CONTROLLER_IO);
pub(super) fn controller_io() -> ApiResult<tokio::sync::SemaphorePermit<'static>> {
    CONTROLLER_IO.try_acquire().map_err(|_| {
        ApiError::coded(
            StatusCode::SERVICE_UNAVAILABLE,
            "controller_busy",
            "Controller operations are busy",
        )
    })
}

fn unavailable(code: &'static str) -> ApiError {
    ApiError::coded(
        StatusCode::SERVICE_UNAVAILABLE,
        code,
        "Controller setup is unavailable",
    )
}
pub(super) fn controller_error(error: Error) -> ApiError {
    // SDK diagnostics contain bounded labels/codes, never response bodies or
    // credentials. Keep the upstream cause available when a guarded operation
    // deliberately returns a generic parent-facing error.
    tracing::warn!(controller_error = %error, "Controller action stopped");
    if matches!(&error, Error::Unavailable("guest association pending")) {
        return ApiError::coded(
            StatusCode::CONFLICT,
            "controller_association_pending",
            "Your Wi-Fi connection is still being confirmed. Try again in a moment.",
        );
    }
    if matches!(&error, Error::Unavailable("router address reservations")) {
        return ApiError::coded(
            StatusCode::SERVICE_UNAVAILABLE,
            "controller_reservations_unavailable",
            "The router could not verify its reserved address ranges. Refresh and try again.",
        );
    }
    if matches!(&error, Error::Conflict(field) if field=="router service subnet" || field=="network subnet")
    {
        return ApiError::coded(
            StatusCode::CONFLICT,
            "controller_subnet_reserved",
            "That address range is already used or reserved by the router. Choose another range.",
        );
    }
    if let Error::CreationRejected {
        status,
        reason,
        diagnostic_code,
    } = &error
    {
        tracing::warn!(
            controller_status = *status,
            rejection = *reason,
            controller_code = diagnostic_code.as_deref().unwrap_or("not_provided"),
            "Router rejected resource creation"
        );
        return ApiError::coded(
            StatusCode::BAD_REQUEST,
            "controller_creation_rejected",
            match *reason {
                "vlan_in_use" => "That VLAN is already in use. Review the network settings.",
                "name_in_use" => "That name is already in use. Review the network settings.",
                "permission_denied" => "The router account cannot create networks or Wi-Fi.",
                "subnet_in_use" => "The router reserves that address range. Choose another range.",
                _ => "The router rejected the network or Wi-Fi settings. Check the saved attempt before trying again.",
            },
        );
    }
    let code = match error {
        Error::AuthDenied => "controller_auth_denied",
        Error::SiteNotAllowed(_) => "controller_site_not_selected",
        Error::Missing => "controller_resource_missing",
        Error::Unsupported(_) => "controller_capability_unsupported",
        Error::Conflict(_) | Error::StalePlan => "controller_state_conflict",
        Error::PlanExpired => "controller_plan_expired",
        _ => "controller_unavailable",
    };
    unavailable(code)
}
pub(super) fn custody(
    store: &Option<Arc<ControllerCredentialStore>>,
) -> ApiResult<&ControllerCredentialStore> {
    store
        .as_deref()
        .ok_or_else(|| unavailable("controller_custody_unavailable"))
}
pub(super) async fn require_admin(conn: &mut PgConnection, hid: Uuid, uid: Uuid) -> ApiResult<()> {
    db::lock_household(&mut *conn, hid).await?;
    if !authz::has_grant_on_conn(conn, uid, hid, NetworkGrant::Admin).await? {
        return Err(ApiError::forbidden());
    }
    Ok(())
}
pub(super) async fn require_idle(conn: &mut PgConnection, hid: Uuid, cid: Uuid) -> ApiResult<()> {
    if controller_db::running_operation_on_conn(conn, hid, cid)
        .await?
        .is_some()
    {
        return Err(ApiError::conflict("controller operation is running"));
    }
    if super::family_wifi_access_db::running(conn, hid, cid).await? {
        return Err(ApiError::conflict(
            "Check the pending family Wi-Fi access first",
        ));
    }
    Ok(())
}
fn bounded_config(config: ControllerConfig) -> ApiResult<ControllerConfig> {
    config
        .with_limits(Duration::from_secs(5), 256 * 1024, 100, 4)
        .map_err(controller_error)
}
pub(super) fn stored_config(
    row: &ConnectionRow,
    store: &ControllerCredentialStore,
) -> ApiResult<ControllerConfig> {
    if row.auth_kind != "api_key" {
        return Err(unavailable("controller_session_setup_required"));
    }
    if row.credential_key_id != store.key_id() {
        return Err(unavailable("controller_custody_wrong_key"));
    }
    let secret = store
        .unseal(
            CredentialScope {
                household_id: row.household_id,
                connection_id: row.id,
                credential_version: u64::try_from(row.credential_version)
                    .map_err(|_| unavailable("controller_stored_credential_invalid"))?,
            },
            &row.credential_ciphertext,
        )
        .map_err(|_| unavailable("controller_credential_unavailable"))?;
    let value = std::str::from_utf8(secret.expose())
        .map_err(|_| unavailable("controller_stored_credential_invalid"))?;
    let sites: Vec<String> = serde_json::from_value(row.site_allowlist.clone())
        .map_err(|_| unavailable("controller_stored_scope_invalid"))?;
    let config = if sites.is_empty() {
        ControllerConfig::for_discovery(&row.base_url, ApiKey::new(value), row.allow_hostname)
    } else if row.allow_hostname {
        ControllerConfig::from_base_url_allow_hostname(&row.base_url, ApiKey::new(value), sites)
    } else {
        ControllerConfig::from_base_url(&row.base_url, ApiKey::new(value), sites)
    }
    .map_err(controller_error)?;
    let config = match &row.trusted_ca_pem {
        Some(pem) => config.with_trusted_ca_pem(pem),
        None => config,
    };
    let config = if let Some(ip) = &row.connect_ip {
        config
            .with_connect_ip(
                ip.parse()
                    .map_err(|_| unavailable("controller_stored_address_invalid"))?,
            )
            .map_err(controller_error)?
    } else {
        config
    };
    bounded_config(config)
}

pub(super) fn stored_session(
    row: &ConnectionRow,
    store: &ControllerCredentialStore,
) -> ApiResult<vantyr_network_unifi::session::SessionClient> {
    if row.auth_kind != "session" || row.credential_key_id != store.key_id() {
        return Err(unavailable("controller_stored_credential_invalid"));
    }
    let secret = store
        .unseal(
            CredentialScope {
                household_id: row.household_id,
                connection_id: row.id,
                credential_version: u64::try_from(row.credential_version)
                    .map_err(|_| unavailable("controller_stored_credential_invalid"))?,
            },
            &row.credential_ciphertext,
        )
        .map_err(|_| unavailable("controller_credential_unavailable"))?;
    let value = std::str::from_utf8(secret.expose())
        .map_err(|_| unavailable("controller_stored_credential_invalid"))?;
    let sites = serde_json::from_value(row.site_allowlist.clone())
        .map_err(|_| unavailable("controller_stored_scope_invalid"))?;
    let ip = row
        .connect_ip
        .as_deref()
        .map(str::parse)
        .transpose()
        .map_err(|_| unavailable("controller_stored_address_invalid"))?;
    let config = controller_dto::session_config(
        &row.base_url,
        value,
        sites,
        row.allow_hostname,
        row.trusted_ca_pem.as_deref(),
        ip,
    )?;
    vantyr_network_unifi::session::SessionClient::new(config).map_err(controller_error)
}

async fn session_discover(
    client: &vantyr_network_unifi::session::SessionClient,
) -> ApiResult<(Vec<vantyr_network_unifi::SiteOverview>, Option<String>)> {
    let result = async {
        let sites = client.sites().await?;
        let version = client.application_version().await.unwrap_or(None);
        Ok::<_, Error>((sites, version))
    }
    .await;
    let _ = client.logout().await;
    result.map_err(controller_error)
}

async fn discover_row(
    row: &ConnectionRow,
    store: &ControllerCredentialStore,
) -> ApiResult<(Vec<vantyr_network_unifi::SiteOverview>, Option<String>)> {
    if row.auth_kind == "session" {
        return session_discover(&stored_session(row, store)?).await;
    }
    let config = stored_config(row, store)?;
    let transport = HttpTransport::new(&config).map_err(controller_error)?;
    let discovery = Discovery::new(&config, &transport);
    let info = discovery.info().await.map_err(controller_error)?;
    let sites = discovery.list_sites().await.map_err(controller_error)?;
    Ok((sites, Some(info.application_version)))
}
fn metadata(row: &ConnectionRow) -> Value {
    json!({"id":row.id,"household_id":row.household_id,"label":row.label,
        "base_url":row.base_url,"allow_hostname":row.allow_hostname,"auth_kind":row.auth_kind,"connect_ip":row.connect_ip,
        "site_allowlist":row.site_allowlist,"has_trusted_ca":row.trusted_ca_pem.is_some(),
        "revision":row.revision,"credential_version":row.credential_version,
        "last_checked_at":row.last_checked_at,"last_check_code":row.last_check_code,
        "network_coverage":"unknown"})
}
fn site_metadata(site: &vantyr_network_unifi::SiteOverview) -> Value {
    json!({"id":site.id,"name":site.name,"internal_reference":site.internal_reference})
}

/// Connect validates real controller TLS/auth and discovers sites before storing
/// one encrypted credential. An empty site selection retains discovery-only scope.
pub async fn connect(
    pool: &PgPool,
    store: &Option<Arc<ControllerCredentialStore>>,
    hid: Uuid,
    uid: Uuid,
    body: CreateConnectionBody,
) -> ApiResult<Value> {
    authz::require_network_admin(pool, uid, hid).await?;
    let store = custody(store)?;
    let body = controller_dto::validate_create_connection(body)?;
    let _permit = controller_io()?;
    let (base_url, sites, version) = if body.auth_kind == "session" {
        let client = vantyr_network_unifi::session::SessionClient::new(body.session_config()?)
            .map_err(controller_error)?;
        let base = client.base_url().to_owned();
        let (sites, version) = session_discover(&client).await?;
        (base, sites, version)
    } else {
        let config = bounded_config(body.controller_config()?)?;
        let transport = HttpTransport::new(&config).map_err(controller_error)?;
        let discovery = Discovery::new(&config, &transport);
        let info = discovery.info().await.map_err(controller_error)?;
        let sites = discovery.list_sites().await.map_err(controller_error)?;
        (
            config.base_url().to_owned(),
            sites,
            Some(info.application_version),
        )
    };
    if body
        .site_allowlist()
        .iter()
        .any(|id| !sites.iter().any(|site| &site.id == id))
    {
        return Err(ApiError::bad_request(
            "selected site was not discovered on this controller",
        ));
    }
    let mut tx = pool.begin().await?;
    require_admin(&mut tx, hid, uid).await?;
    if controller_db::count_connections(&mut tx, hid).await?
        >= controller_db::TARGET_MAX_CONNECTIONS_PER_HOUSEHOLD
    {
        return Err(ApiError::conflict(
            "stored controller connection limit reached",
        ));
    }
    let cid = Uuid::new_v4();
    let encrypted = store
        .seal(
            CredentialScope {
                household_id: hid,
                connection_id: cid,
                credential_version: 1,
            },
            body.credential_payload().as_bytes(),
        )
        .map_err(|_| unavailable("controller_credential_unavailable"))?;
    controller_db::create_connection(&mut tx,controller_db::ConnectionCreate {
        id:cid,household_id:hid,label:body.label(),base_url:&base_url,site_allowlist:&json!(body.site_allowlist()),
        trusted_ca_pem:body.trusted_ca_pem(),credential_ciphertext:&encrypted,credential_key_id:store.key_id(),
        created_by:Some(uid),allow_hostname:body.allow_hostname(),auth_kind:&body.auth_kind,
        connect_ip:body.connect_ip.map(|ip|ip.to_string()),
    })
    .await.map_err(|error| {
        if matches!(&error, sqlx::Error::Database(database) if database.code().as_deref() == Some("23505")) {
            ApiError::conflict("controller connection already exists")
        } else { ApiError::from(error) }
    })?;
    controller_db::record_check(
        &mut tx,
        hid,
        cid,
        Utc::now(),
        Some("controller_discovery_succeeded"),
    )
    .await?;
    let row = controller_db::find_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(|| unavailable("controller_connection_unavailable"))?;
    tx.commit().await?;
    Ok(
        json!({"connection":metadata(&row),"sites":sites.iter().map(site_metadata).collect::<Vec<_>>(),
        "application_version":version,"network_coverage":"unknown"}),
    )
}

/// Site selection is fenced by the same stored connection revision and credential
/// generation before and after real TLS discovery. Clearing needs no controller
/// I/O and immediately invalidates every old plan through the revision increment.
pub async fn select_sites(
    pool: &PgPool,
    store: &Option<Arc<ControllerCredentialStore>>,
    hid: Uuid,
    uid: Uuid,
    cid: Uuid,
    body: SelectSitesBody,
) -> ApiResult<Value> {
    authz::require_network_admin(pool, uid, hid).await?;
    let _ = custody(store)?;
    controller_dto::validate_site_selection(&body)?;
    let mut tx = pool.begin().await?;
    require_admin(&mut tx, hid, uid).await?;
    let row = controller_db::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(|| ApiError::not_found("controller connection not found"))?;
    if row.revision != body.expected_revision {
        return Err(ApiError::conflict("controller connection revision changed"));
    }
    require_idle(&mut tx, hid, cid).await?;
    require_wifi_recovered(&mut tx, hid, cid).await?;
    require_creation_recovered(&mut tx, hid, cid).await?;
    tx.commit().await?;
    let _permit = if body.site_ids.is_empty() {
        None
    } else {
        Some(controller_io()?)
    };
    if !body.site_ids.is_empty() {
        let (sites, _) = discover_row(&row, custody(store)?).await?;
        if body
            .site_ids
            .iter()
            .any(|id| !sites.iter().any(|site| &site.id == id))
        {
            return Err(ApiError::bad_request(
                "selected site was not discovered on this controller",
            ));
        }
    }
    let mut tx = pool.begin().await?;
    require_admin(&mut tx, hid, uid).await?;
    let current = controller_db::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(|| ApiError::not_found("controller connection not found"))?;
    if current.revision != row.revision || current.credential_version != row.credential_version {
        return Err(ApiError::conflict("controller connection revision changed"));
    }
    require_idle(&mut tx, hid, cid).await?;
    require_wifi_recovered(&mut tx, hid, cid).await?;
    require_creation_recovered(&mut tx, hid, cid).await?;
    if !controller_db::update_connection_config(
        &mut tx,
        hid,
        cid,
        row.revision,
        &row.label,
        &row.base_url,
        &json!(body.site_ids),
        row.trusted_ca_pem.as_deref(),
        row.allow_hostname,
    )
    .await?
    {
        return Err(ApiError::conflict("controller connection revision changed"));
    }
    let current = controller_db::find_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(|| unavailable("controller_connection_unavailable"))?;
    tx.commit().await?;
    Ok(json!({"connection":metadata(&current)}))
}

pub async fn replace_credential(
    pool: &PgPool,
    store: &Option<Arc<ControllerCredentialStore>>,
    hid: Uuid,
    uid: Uuid,
    cid: Uuid,
    body: ReplaceCredentialBody,
) -> ApiResult<Value> {
    authz::require_network_admin(pool, uid, hid).await?;
    let store = custody(store)?;
    let body = controller_dto::validate_replace_credential(body)?;
    let mut tx = pool.begin().await?;
    require_admin(&mut tx, hid, uid).await?;
    let row = controller_db::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(|| ApiError::not_found("controller connection not found"))?;
    if row.revision != body.expected_revision() {
        return Err(ApiError::conflict("controller connection revision changed"));
    }
    require_idle(&mut tx, hid, cid).await?;
    if row.auth_kind != body.auth_kind {
        return Err(ApiError::bad_request(
            "Reconnect the router to change its login method",
        ));
    }
    let version = row
        .credential_version
        .checked_add(1)
        .ok_or_else(|| ApiError::conflict("controller credential version exhausted"))?;
    let encrypted = store
        .seal(
            CredentialScope {
                household_id: hid,
                connection_id: cid,
                credential_version: version as u64,
            },
            body.credential_payload().as_bytes(),
        )
        .map_err(|_| unavailable("controller_credential_unavailable"))?;
    if !controller_db::replace_credential(
        &mut tx,
        hid,
        cid,
        row.revision,
        &encrypted,
        store.key_id(),
    )
    .await?
    {
        return Err(ApiError::conflict("controller connection revision changed"));
    }
    let current = controller_db::find_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(|| unavailable("controller_connection_unavailable"))?;
    tx.commit().await?;
    Ok(json!({"connection":metadata(&current),"credential_verified":false}))
}

pub async fn list(
    pool: &PgPool,
    hid: Uuid,
    uid: Uuid,
    query: controller_dto::ConnectionQuery,
) -> ApiResult<Value> {
    let (limit, offset) = controller_dto::validate_connection_query(&query)?;
    let mut tx = pool.begin().await?;
    require_admin(&mut tx, hid, uid).await?;
    let rows = controller_db::list_connections(&mut tx, hid, limit, offset).await?;
    let connections: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            json!({
        "id":row.id,"household_id":row.household_id,"label":row.label,
        "base_url":row.base_url,"allow_hostname":row.allow_hostname,"auth_kind":row.auth_kind,"connect_ip":row.connect_ip,
        "site_allowlist":row.site_allowlist,"has_trusted_ca":row.has_trusted_ca,
        "revision":row.revision,"credential_version":row.credential_version,
        "last_checked_at":row.last_checked_at,"last_check_code":row.last_check_code,
        "network_coverage":"unknown"})
        })
        .collect();
    tx.commit().await?;
    Ok(json!({"connections":connections,"limit":limit,"offset":offset}))
}

pub async fn remove(
    pool: &PgPool,
    store: &Option<Arc<ControllerCredentialStore>>,
    hid: Uuid,
    uid: Uuid,
    cid: Uuid,
) -> ApiResult<Value> {
    authz::require_network_admin(pool, uid, hid).await?;
    let _ = custody(store)?;
    let mut tx = pool.begin().await?;
    require_admin(&mut tx, hid, uid).await?;
    controller_db::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(|| ApiError::not_found("controller connection not found"))?;
    require_wifi_recovered(&mut tx, hid, cid).await?;
    require_creation_recovered(&mut tx, hid, cid).await?;
    require_idle(&mut tx, hid, cid).await?;
    match controller_db::delete_connection(&mut tx, hid, cid).await? {
        controller_db::DeleteConnectionOutcome::RunningOperation => {
            return Err(ApiError::conflict("controller operation is running"))
        }
        controller_db::DeleteConnectionOutcome::UnrecoveredPersonalWifiChanges => {
            return Err(ApiError::conflict(
                "Restore personal Wi-Fi before removing this router",
            ))
        }
        controller_db::DeleteConnectionOutcome::UnrecoveredFirewallChanges => {
            return Err(ApiError::conflict(
                "Restore Vantyr's network access changes before removing this router",
            ))
        }
        controller_db::DeleteConnectionOutcome::NotFound => {
            return Err(ApiError::not_found("controller connection not found"))
        }
        controller_db::DeleteConnectionOutcome::Deleted => (),
    }
    tx.commit().await?;
    Ok(json!({"deleted":true,"controller_configuration_changed":false}))
}

pub(super) async fn read_authorized(
    pool: &PgPool,
    hid: Uuid,
    uid: Uuid,
    cid: Uuid,
) -> ApiResult<ConnectionRow> {
    let mut tx = pool.begin().await?;
    require_admin(&mut tx, hid, uid).await?;
    let row = controller_db::find_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(|| ApiError::not_found("controller connection not found"))?;
    tx.commit().await?;
    Ok(row)
}
pub(super) async fn finish_read(
    pool: &PgPool,
    hid: Uuid,
    uid: Uuid,
    row: &ConnectionRow,
) -> ApiResult<()> {
    let mut tx = pool.begin().await?;
    require_admin(&mut tx, hid, uid).await?;
    let current = controller_db::lock_connection(&mut tx, hid, row.id)
        .await?
        .ok_or_else(|| ApiError::not_found("controller connection not found"))?;
    if current.revision != row.revision || current.credential_version != row.credential_version {
        return Err(ApiError::conflict("controller connection revision changed"));
    }
    controller_db::record_check(
        &mut tx,
        hid,
        row.id,
        Utc::now(),
        Some("controller_discovery_succeeded"),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn discover(
    pool: &PgPool,
    store: &Option<Arc<ControllerCredentialStore>>,
    hid: Uuid,
    uid: Uuid,
    cid: Uuid,
) -> ApiResult<Value> {
    let row = read_authorized(pool, hid, uid, cid).await?;
    let _permit = controller_io()?;
    let (sites, version) = discover_row(&row, custody(store)?).await?;
    finish_read(pool, hid, uid, &row).await?;
    Ok(json!({"application_version":version,
        "sites":sites.iter().map(site_metadata).collect::<Vec<_>>(),
        "connection_revision":row.revision,"network_coverage":"unknown"}))
}

pub async fn networks(
    pool: &PgPool,
    store: &Option<Arc<ControllerCredentialStore>>,
    hid: Uuid,
    uid: Uuid,
    cid: Uuid,
    site: &str,
) -> ApiResult<Value> {
    let row = read_authorized(pool, hid, uid, cid).await?;
    let selected: Vec<String> = serde_json::from_value(row.site_allowlist.clone())
        .map_err(|_| unavailable("controller_stored_scope_invalid"))?;
    if !selected.iter().any(|id| id == site) {
        return Err(ApiError::coded(
            StatusCode::FORBIDDEN,
            "controller_site_not_selected",
            "Controller site is not selected",
        ));
    }
    let _permit = controller_io()?;
    if row.auth_kind == "session" {
        let client = stored_session(&row, custody(store)?)?;
        let result = client.networks(site).await;
        let _ = client.logout().await;
        let networks = result.map_err(controller_error)?;
        finish_read(pool, hid, uid, &row).await?;
        let networks:Vec<Value>=networks.into_iter().map(|network| {
            let eligible=matches!(network.purpose.as_str(),"corporate"|"guest");
            json!({"id":network.id,"name":network.name,"enabled":network.enabled&&eligible,"management":if eligible {"SESSION"}else{"UNSUPPORTED"}})
        }).collect();
        return Ok(
            json!({"networks":networks,"connection_revision":row.revision,"network_coverage":"unknown"}),
        );
    }
    let config = stored_config(&row, custody(store)?)?;
    let transport = HttpTransport::new(&config).map_err(controller_error)?;
    let networks = Discovery::new(&config, &transport)
        .list_networks(site)
        .await
        .map_err(controller_error)?;
    finish_read(pool, hid, uid, &row).await?;
    let networks: Vec<Value> = networks
        .into_iter()
        .map(|network| {
            json!({"id":network.id,"name":network.name,
        "management":network.management,"vlan_id":network.vlan_id,"enabled":network.enabled,
        "default":network.default_network,"zone_id":network.zone_id})
        })
        .collect();
    Ok(json!({"networks":networks,"connection_revision":row.revision,"network_coverage":"unknown"}))
}

/// Read-only status observations through the connection's configured authentication.
pub(super) async fn network_visibility(
    row: &ConnectionRow,
    store: &ControllerCredentialStore,
    site: &str,
) -> ApiResult<vantyr_network_unifi::session_visibility::Visibility> {
    if row.auth_kind == "session" {
        let client = stored_session(row, store)?;
        let result = client.network_visibility(site).await;
        let _ = client.logout().await;
        result.map_err(controller_error)
    } else {
        let config = stored_config(row, store)?;
        let transport = HttpTransport::new(&config).map_err(controller_error)?;
        Discovery::new(&config, &transport)
            .network_visibility(site)
            .await
            .map_err(controller_error)
    }
}

/// Router-reported names/addresses are inventory hints, never person proof.
pub async fn clients(
    pool: &PgPool,
    store: &Option<Arc<ControllerCredentialStore>>,
    hid: Uuid,
    uid: Uuid,
    cid: Uuid,
    site: &str,
) -> ApiResult<Value> {
    let row = read_authorized(pool, hid, uid, cid).await?;
    let _permit = controller_io()?;
    let observed = if row.auth_kind == "session" {
        let client = stored_session(&row, custody(store)?)?;
        let result = client.clients(site).await;
        let _ = client.logout().await;
        result.map_err(controller_error)?
    } else {
        let config = stored_config(&row, custody(store)?)?;
        let transport = HttpTransport::new(&config).map_err(controller_error)?;
        Discovery::new(&config, &transport)
            .list_clients(site)
            .await
            .map_err(controller_error)?
    };
    finish_read(pool, hid, uid, &row).await?;
    let clients: Vec<Value> = observed.into_iter().map(|client| {
        let mac = client.mac_address.as_deref().and_then(crate::agents::wol::parse_mac_str)
                .filter(|bytes| bytes[0] & 1 == 0 && bytes.iter().any(|byte| *byte != 0));
        let canonical_key = mac.map(|bytes| bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>());
        let address = client.ip_address.and_then(|value| value.parse::<std::net::IpAddr>().ok());
        json!({"id":client.id,"label":client.name.chars().take(128).collect::<String>(),
            "client_addr":address,"canonical_key":canonical_key,"observation":"router","person_id":null})
    }).collect();
    Ok(json!({"clients":clients,"connection_revision":row.revision}))
}

pub(super) async fn require_wifi_recovered(
    conn: &mut PgConnection,
    hid: Uuid,
    cid: Uuid,
) -> ApiResult<()> {
    if sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM network_controller_enterprise_changes WHERE household_id=$1 AND connection_id=$2 AND has_effects AND NOT recovered)")
        .bind(hid).bind(cid).fetch_one(&mut *conn).await? {
        return Err(ApiError::conflict("Reconcile retired Wi-Fi changes before changing this router setup"));
    }

    if super::family_wifi_access_db::unrecovered(conn, hid, cid).await? {
        return Err(ApiError::conflict(
            "Revoke and check family Wi-Fi access before changing this router setup",
        ));
    }
    Ok(())
}

async fn require_creation_recovered(
    conn: &mut PgConnection,
    hid: Uuid,
    cid: Uuid,
) -> ApiResult<()> {
    if super::controller_creation::unrecovered(conn, hid, cid).await? {
        return Err(ApiError::conflict("Check the created network and Wi-Fi before removing or changing this router connection"));
    }
    Ok(())
}
