//! Parent-only portal discovery and immutable previews. The selected Home,
//! controller credentials, origin and readiness evidence are server-owned.
use super::{
    controller_db as storage, controller_service as controllers, home_network_scope::Saved,
    parent_session::ParentSession,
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
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgConnection;
use std::{
    collections::BTreeSet,
    net::{IpAddr, Ipv4Addr},
    sync::Arc,
    time::Duration,
};
use uuid::Uuid;
use vantyr_network_unifi::{
    session::SessionClient,
    session_portal::{self, PortalReadiness, PortalTarget},
    SetupPlan,
};

pub(super) async fn scope(conn: &mut PgConnection, hid: Uuid, cid: Uuid) -> ApiResult<Saved> {
    let value: Option<Value> =
        sqlx::query_scalar("SELECT phone_network_scope FROM network_households WHERE id=$1")
            .bind(hid)
            .fetch_one(&mut *conn)
            .await?;
    let saved: Saved =
        serde_json::from_value(value.ok_or_else(|| ApiError::conflict("Choose Home Wi-Fi first"))?)
            .map_err(|_| ApiError::conflict("Home Wi-Fi needs a fresh selection"))?;
    saved.profile_scope()?;
    if saved.connection_id != cid {
        return Err(ApiError::conflict("Choose Wi-Fi from this router first"));
    }
    Ok(saved)
}
fn current(saved: &Saved, row: &storage::ConnectionRow) -> ApiResult<()> {
    let sites: Vec<String> =
        serde_json::from_value(row.site_allowlist.clone()).map_err(|_| ApiError::forbidden())?;
    if row.auth_kind != "session"
        || saved.connection_revision != row.revision
        || !sites.contains(&saved.site_id)
    {
        return Err(ApiError::conflict(
            "Router connection changed; choose Home Wi-Fi again",
        ));
    }
    Ok(())
}
pub(super) async fn selection(
    s: &AppState,
    proof: &ParentSession,
    hid: Uuid,
    cid: Uuid,
) -> ApiResult<(Saved, storage::ConnectionRow)> {
    let mut tx = proof.begin(&s.db, hid).await?;
    let row = storage::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(|| ApiError::not_found("Router connection not found"))?;
    let saved = scope(&mut tx, hid, cid).await?;
    current(&saved, &row)?;
    proof.authorize(&mut tx, hid, false).await?;
    tx.commit().await?;
    Ok((saved, row))
}
pub(super) async fn observed_scope(
    s: &AppState,
    hid: Uuid,
    client: &SessionClient,
    saved: &Saved,
) -> ApiResult<Option<vantyr_network_unifi::session_provision_execute::PreparedWifi>> {
    if let Some(pid) = saved.network.creation_plan_id {
        let owned = super::controller_creation::prepared_ownership(
            s,
            hid,
            saved.connection_id,
            pid,
            client,
        )
        .await?;
        if owned.site() != saved.site_id || owned.network_id() != saved.network.network_id {
            return Err(ApiError::conflict("Prepared Wi-Fi changed; check it again"));
        }
        let current = super::home_network_scope::prepared_candidate(
            saved.connection_id,
            saved.connection_revision,
            &saved.site_id,
            pid,
            owned.phone_network(),
        );
        if current.fingerprint != saved.network.fingerprint {
            return Err(ApiError::conflict("Home Wi-Fi changed; select it again"));
        }
        return Ok(Some(owned));
    }
    let observed = client
        .phone_networks(&saved.site_id)
        .await
        .map_err(controllers::controller_error)?;
    let network = observed
        .into_iter()
        .find(|n| n.network_id == saved.network.network_id)
        .ok_or_else(|| ApiError::conflict("Home Wi-Fi changed; select it again"))?;
    let current = super::home_network_scope::candidate(
        saved.connection_id,
        saved.connection_revision,
        &saved.site_id,
        network,
    );
    if current.fingerprint != saved.network.fingerprint {
        return Err(ApiError::conflict("Home Wi-Fi changed; select it again"));
    }
    Ok(None)
}
pub(super) async fn verify_applied_portal(
    s: &AppState,
    hid: Uuid,
    client: &SessionClient,
    saved: &Saved,
    plan: &SetupPlan,
) -> ApiResult<vantyr_network_unifi::RemoteResult> {
    let owned = observed_scope(s, hid, client, saved).await?;
    let executor = session_portal::PortalExecutor::new(client);
    match owned {
        Some(owned) => {
            executor
                .verify_with_prepared(plan, &owned, Utc::now())
                .await
        }
        None => executor.verify(plan, Utc::now()).await,
    }
    .map_err(controllers::controller_error)
}
async fn wifi(
    Path((hid, cid)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let proof = ParentSession::from_request(&user, &headers, false)?;
    let (saved, row) = selection(&s, &proof, hid, cid).await?;
    let _permit = controllers::controller_io()?;
    let client =
        controllers::stored_session(&row, controllers::custody(&s.controller_credentials)?)?;
    let choices = async {
        if let Some(owned) = observed_scope(&s, hid, &client, &saved).await? {
            return Ok(vec![vantyr_network_unifi::session_portal::WifiChoice {
                id: owned.wifi_id().into(),
                label: owned.ssid().into(),
                guest: Some(owned.enabled()),
            }]);
        }
        client
            .portal_wifi(&saved.site_id, &saved.network.network_id)
            .await
            .map_err(controllers::controller_error)
    }
    .await;
    let _ = client.logout().await;
    let mut choices = choices?;
    choices.retain(|w| saved.network.wifi_ssids.contains(&w.label));
    let (fresh, fresh_row) = selection(&s, &proof, hid, cid).await?;
    if fresh.revision != saved.revision || fresh_row.revision != row.revision {
        return Err(ApiError::conflict("Home Wi-Fi changed; refresh it"));
    }
    Ok(Json(
        json!({"wifi":choices,"network_label":saved.network.label,"connection_revision":row.revision,"scope_revision":saved.revision}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    expected_revision: i64,
    expected_scope_revision: i64,
    wifi_id: String,
}

pub(super) async fn target(s: &AppState, hid: Uuid) -> ApiResult<(Ipv4Addr, String, PortalTarget)> {
    let (gateway, address) = s
        .local_appliance
        .as_ref()
        .ok_or_else(|| ApiError::conflict("Connect Home DNS first"))?
        .planning_endpoint(hid)
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::conflict("Connect Home DNS first"))?;
    let owned:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_gateways WHERE id=$1 AND household_id=$2 AND kind='dns' AND enabled AND revoked_at IS NULL)")
        .bind(gateway).bind(hid).fetch_one(&s.db).await?;
    if !owned {
        return Err(ApiError::forbidden());
    }
    let IpAddr::V4(ip) = address.ip() else {
        return Err(ApiError::conflict(
            "Portal setup needs a supported local IPv4 entry",
        ));
    };
    let origin = s
        .settings
        .public_base_url
        .as_deref()
        .ok_or_else(|| ApiError::conflict("A public HTTPS address is required"))?;
    let target = PortalTarget::new(ip, origin).map_err(controllers::controller_error)?;
    Ok((ip, origin.to_owned(), target))
}
/// Only the bundled private endpoint calls this in production. The address is
/// not supplied by a browser; tests use an owned ephemeral listener.
pub(super) async fn entry_reachable(
    address: std::net::SocketAddr,
    origin: &str,
    site: &str,
) -> bool {
    if vantyr_network_unifi::config::validate_resource_id(site).is_err() {
        return false;
    }
    let Ok(mut expected) = url::Url::parse(origin) else {
        return false;
    };
    if expected.scheme() != "https"
        || expected.host_str().is_none()
        || !expected.username().is_empty()
        || expected.password().is_some()
        || expected.query().is_some()
        || expected.fragment().is_some()
        || !matches!(expected.path(), "" | "/")
    {
        return false;
    }
    // This is the actual public bootstrap handler, not a special status echo.
    // No redirect is followed and the synthetic hint never reaches controller
    // association lookup or creates an identity/browser context.
    const PROBE_MAC: &str = "02:00:00:00:00:00";
    expected.set_path(&format!("/api/family/guest/{site}"));
    expected.query_pairs_mut().append_pair("id", PROBE_MAC);
    let Ok(mut entry) = url::Url::parse(&format!("http://{address}/guest/s/{site}/")) else {
        return false;
    };
    entry
        .query_pairs_mut()
        .append_pair("id", PROBE_MAC)
        .append_pair("probe", &Uuid::new_v4().to_string());
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(2))
        .build()
    else {
        return false;
    };
    let Ok(response) = client
        .get(entry)
        .header("cache-control", "no-store")
        .send()
        .await
    else {
        return false;
    };
    let headers = response.headers();
    response.status() == reqwest::StatusCode::SEE_OTHER
        && headers.get_all("location").iter().count() == 1
        && headers.get("location").and_then(|v| v.to_str().ok()) == Some(expected.as_str())
        && !headers.contains_key("set-cookie")
        && headers
            .get("cache-control")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(',')
                    .any(|part| part.trim().eq_ignore_ascii_case("no-store"))
            })
}
/// All evidence is freshly collected here. Browser bodies cannot set readiness.
pub(super) async fn readiness(
    s: &AppState,
    hid: Uuid,
    saved: &Saved,
    wifi: &str,
    client: &SessionClient,
) -> ApiResult<PortalReadiness> {
    let owned = observed_scope(s, hid, client, saved).await?;
    let (ip, origin, _) = target(s, hid).await?;
    let unique = super::family_guest_entry::unique_home(s, &saved.site_id).await?;
    let unique = unique.is_some_and(|(home, scope)| {
        home == hid
            && scope.connection_id == saved.connection_id
            && scope.revision == saved.revision
            && scope.connection_revision == saved.connection_revision
            && scope.network.fingerprint == saved.network.fingerprint
    });
    let wifi_selected = if let Some(owned) = owned {
        owned.wifi_id() == wifi
            && saved
                .network
                .wifi_ssids
                .iter()
                .any(|name| name == owned.ssid())
    } else {
        client
            .portal_wifi(&saved.site_id, &saved.network.network_id)
            .await
            .map_err(controllers::controller_error)?
            .iter()
            .any(|item| item.id == wifi && saved.network.wifi_ssids.contains(&item.label))
    };
    let destinations = signin_destinations(s, hid, ip).await;
    let covered = match destinations {
        Ok(ref d) => client
            .portal_preauthorization_covers(&saved.site_id, &d.addresses)
            .await
            .map_err(controllers::controller_error)?,
        Err(_) => false,
    };
    Ok(PortalReadiness {
        local_bootstrap_reachable: unique
            && wifi_selected
            && entry_reachable(
                std::net::SocketAddr::from((ip, 80)),
                &origin,
                &saved.site_id,
            )
            .await,
        family_signin_ready: unique && super::family_portal::signin_ready(s, hid).await?,
        provider_preauthorization_ready: covered,
        authority_closure_ready: super::family_wifi_access::cleanup_running(s),
    })
}
const SIGNIN_DESTINATIONS: &str = "Sign-in destinations";
struct SigninDestinations {
    addresses: Vec<IpAddr>,
    pins: String,
}
async fn signin_destinations(
    s: &AppState,
    hid: Uuid,
    ip: Ipv4Addr,
) -> ApiResult<SigninDestinations> {
    let app = s
        .settings
        .public_base_url
        .as_deref()
        .ok_or_else(|| ApiError::conflict("Configure the sign-in address first"))?;
    let issuer = s
        .settings
        .oidc
        .as_ref()
        .map(|c| c.issuer_url.as_str())
        .ok_or_else(|| ApiError::conflict("Connect your identity provider first"))?;
    use hickory_resolver::{
        config::{
            ConnectionConfig, LookupIpStrategy, NameServerConfig, ResolveHosts, ResolverConfig,
            ResolverOpts,
        },
        net::runtime::TokioRuntimeProvider,
        Resolver,
    };
    let dns = super::controller_setup::dns_address(s, hid).await?;
    let mut udp = ConnectionConfig::udp();
    udp.port = dns.port();
    let mut tcp = ConnectionConfig::tcp();
    tcp.port = dns.port();
    let mut upstream = NameServerConfig::udp(dns.ip());
    upstream.connections = vec![udp, tcp];
    let mut options = ResolverOpts::default();
    options.use_hosts_file = ResolveHosts::Never;
    options.cache_size = 0;
    options.attempts = 1;
    options.timeout = Duration::from_secs(2);
    options.ip_strategy = LookupIpStrategy::Ipv4AndIpv6;
    let resolver = Resolver::builder_with_config(
        ResolverConfig::from_name_servers(vec![upstream]),
        TokioRuntimeProvider::default(),
    )
    .with_options(options)
    .build()
    .map_err(|_| ApiError::conflict("Home DNS could not be checked"))?;
    let mut addresses = BTreeSet::from([IpAddr::V4(ip)]);
    for value in [app, issuer] {
        let url =
            url::Url::parse(value).map_err(|_| ApiError::conflict("Check your sign-in address"))?;
        if url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(ApiError::conflict("Check your secure sign-in address"));
        }
        let host = url
            .host_str()
            .ok_or_else(|| ApiError::conflict("Check your sign-in address"))?;
        let found = tokio::time::timeout(Duration::from_secs(3), resolver.lookup_ip(host))
            .await
            .map_err(|_| ApiError::conflict("Home DNS lookup timed out"))?
            .map_err(|_| ApiError::conflict("Home DNS could not resolve the sign-in address"))?;
        let found: Vec<_> = found.iter().take(17).collect();
        if found.is_empty() || found.len() > 16 {
            return Err(ApiError::conflict("Review the sign-in destinations"));
        }
        addresses.extend(found);
    }
    if addresses.len() > 32 {
        return Err(ApiError::conflict(
            "Too many sign-in destinations for this router",
        ));
    }
    let pins =
        serde_json::to_string(&json!({"app":app,"identity_provider":issuer,"addresses":addresses}))
            .map_err(|e| ApiError::Internal(e.into()))?;
    Ok(SigninDestinations {
        addresses: addresses.into_iter().collect(),
        pins,
    })
}
/// Server-owned required services, not caller-selected probe targets. DNS
/// resolution here is server-side evidence; clients must verify their path.
pub(super) async fn required_service_flows(
    s: &AppState,
    hid: Uuid,
) -> ApiResult<Vec<vantyr_network_unifi::session_firewall::ServiceFlow>> {
    use vantyr_network_unifi::session_firewall::{Protocol, ServiceFlow};
    let dns = super::controller_setup::dns_address(s, hid).await?;
    let (ip, _, _) = target(s, hid).await?;
    let destinations = signin_destinations(s, hid, ip).await?;
    let mut flows = vec![
        ServiceFlow {
            address: dns.ip(),
            protocol: Protocol::Udp,
            port: 53,
        },
        ServiceFlow {
            address: dns.ip(),
            protocol: Protocol::Tcp,
            port: 53,
        },
        ServiceFlow {
            address: ip.into(),
            protocol: Protocol::Tcp,
            port: 80,
        },
    ];
    for address in destinations.addresses {
        flows.push(ServiceFlow {
            address,
            protocol: Protocol::Tcp,
            port: 443,
        });
    }
    #[cfg(target_os = "linux")]
    if let Some(endpoint) = s.home_web_protection.planning_endpoint() {
        flows.push(ServiceFlow {
            address: endpoint.ip(),
            protocol: Protocol::Tcp,
            port: endpoint.port(),
        });
    }
    flows.sort();
    flows.dedup();
    Ok(flows)
}

pub(super) async fn reviewed_readiness(
    s: &AppState,
    hid: Uuid,
    saved: &Saved,
    wifi: &str,
    client: &SessionClient,
    plan: &SetupPlan,
) -> ApiResult<PortalReadiness> {
    let mut ready = readiness(s, hid, saved, wifi, client).await?;
    if plan.identity.api_doc_version == session_portal::CREATED_CONTRACT {
        let pid = saved
            .network
            .creation_plan_id
            .ok_or_else(|| ApiError::conflict("Review prepared Wi-Fi again"))?;
        let owned = super::controller_creation::prepared_ownership(
            s,
            hid,
            saved.connection_id,
            pid,
            client,
        )
        .await?;
        if !session_portal::matches_prepared_wifi(plan, &owned) {
            return Err(ApiError::conflict(
                "Prepared Wi-Fi changed; review it again",
            ));
        }
    } else if saved.network.creation_plan_id.is_some() {
        return Err(ApiError::conflict(
            "Use the prepared Wi-Fi activation preview",
        ));
    }
    if plan.changes.len() == 3 {
        let (ip, _, _) = target(s, hid).await?;
        let destinations = signin_destinations(s, hid, ip).await?;
        let mut pins = plan
            .dependencies
            .iter()
            .filter(|d| d.name == SIGNIN_DESTINATIONS);
        let matches = pins
            .next()
            .is_some_and(|d| d.satisfied && d.evidence == destinations.pins)
            && pins.next().is_none();
        ready.provider_preauthorization_ready =
            matches && session_portal::preauthorization_plan_covers(plan, &destinations.addresses);
    }
    Ok(ready)
}
async fn preview(
    Path((hid, cid)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
    Json(body): Json<Preview>,
) -> ApiResult<Json<Value>> {
    let proof = ParentSession::from_request(&user, &headers, true)?;
    let (saved, row) = selection(&s, &proof, hid, cid).await?;
    if body.expected_revision != row.revision || body.expected_scope_revision != saved.revision {
        return Err(ApiError::conflict("Home Wi-Fi changed; refresh it"));
    }
    vantyr_network_unifi::config::validate_resource_id(&body.wifi_id)
        .map_err(|_| ApiError::bad_request("Choose a Wi-Fi"))?;
    let _permit = controllers::controller_io()?;
    let client =
        controllers::stored_session(&row, controllers::custody(&s.controller_credentials)?)?;
    let built = async {
        let ready = readiness(&s, hid, &saved, &body.wifi_id, &client).await?;
        let (ip, _, target) = target(&s, hid).await?;
        let destinations = signin_destinations(&s, hid, ip).await?;
        let plan = if let Some(pid) = saved.network.creation_plan_id {
            let owned =
                super::controller_creation::prepared_ownership(&s, hid, cid, pid, &client).await?;
            if owned.wifi_id() != body.wifi_id {
                return Err(ApiError::conflict("Choose the prepared Wi-Fi"));
            }
            session_portal::preview_created_with_preauthorization(
                &client,
                &owned,
                &target,
                ready,
                &destinations.addresses,
                chrono::Utc::now(),
            )
            .await
            .map_err(controllers::controller_error)?
        } else {
            session_portal::preview_with_preauthorization(
                &client,
                &saved.site_id,
                &saved.network.network_id,
                &body.wifi_id,
                &target,
                ready,
                &destinations.addresses,
                chrono::Utc::now(),
            )
            .await
            .map_err(controllers::controller_error)?
        };
        let plan = session_portal::bind_signin_destinations(plan, destinations.pins)
            .map_err(controllers::controller_error)?;
        let name = match &plan.changes[1].before {
            vantyr_network_unifi::BeforeValue::Present(v) => v["name"].as_str(),
            _ => None,
        };
        if name.is_none_or(|name| !saved.network.wifi_ssids.iter().any(|n| n == name)) {
            return Err(ApiError::conflict(
                "Choose Wi-Fi from the saved Home network",
            ));
        }
        session_portal::bind_scope_revision(plan, saved.revision)
            .map_err(controllers::controller_error)
    }
    .await;
    let _ = client.logout().await;
    let plan: SetupPlan = built?;
    let mut tx = proof.begin(&s.db, hid).await?;
    let fresh_row = storage::lock_connection(&mut tx, hid, cid)
        .await?
        .ok_or_else(|| ApiError::not_found("Router connection not found"))?;
    let fresh = scope(&mut tx, hid, cid).await?;
    current(&fresh, &fresh_row)?;
    if fresh.revision != saved.revision || fresh_row.revision != row.revision {
        return Err(ApiError::conflict("Home Wi-Fi changed; refresh it"));
    }
    let now = proof.authorize(&mut tx, hid, false).await?;
    storage::prune_expired_plans_on_conn(&mut tx, hid, cid, now).await?;
    if storage::count_plans(&mut tx, hid, cid).await? >= storage::TARGET_MAX_PLANS_PER_CONNECTION {
        return Err(ApiError::conflict("Router preview history is full"));
    }
    let value = serde_json::to_value(&plan)
        .map_err(|_| ApiError::bad_request("Portal preview is unavailable"))?;
    if serde_json::to_vec(&value)
        .map_err(|_| ApiError::bad_request("Portal preview is unavailable"))?
        .len()
        > 32768
    {
        return Err(ApiError::bad_request("Portal preview exceeds size limit"));
    }
    let id = Uuid::new_v4();
    storage::insert_plan(
        &mut tx,
        id,
        hid,
        cid,
        row.revision,
        &value,
        &plan.fingerprint,
        plan.expires_at,
        Some(user.user_id),
    )
    .await?;
    proof.authorize(&mut tx, hid, false).await?;
    tx.commit().await?;
    Ok(Json(
        json!({"id":id,"plan":value,"connection_revision":row.revision,"scope_revision":saved.revision}),
    ))
}
async fn history(
    Path((hid, cid)): Path<(Uuid, Uuid)>,
    State(s): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let proof = ParentSession::from_request(&user, &headers, false)?;
    super::controller_setup::portal_history(&s, hid, cid, &proof)
        .await
        .map(Json)
}
pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/network/households/{hid}/controllers/{cid}/portal/plans",
            get(history),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/portal/wifi",
            get(wifi),
        )
        .route(
            "/network/households/{hid}/controllers/{cid}/portal/preview",
            post(preview),
        )
        .layer(DefaultBodyLimit::max(4096))
}
