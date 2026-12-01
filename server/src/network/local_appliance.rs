//! Parent-authorized provisioning of the bundled DNS process. The browser never
//! receives worker secrets or filesystem paths. A private intent survives a
//! crash between database commit and publishing service files.
use super::{authz, db, gateway_auth, gateway_db};
use crate::{
    error::{ApiError, ApiResult},
    http::AuthUser,
    state::AppState,
};
use axum::{
    extract::{Extension, Path as UrlPath, State},
    Json,
};
use chrono::{Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;

const DNS_COMMANDS: &[&str] = &[
    "read_dns_management",
    "report_dns_status",
    "report_dns_events",
    "renew_worker_credential",
];

/// Operator-pinned metadata for adopting an existing process. It carries no
/// secret and never comes from a browser request or the worker's writable state.
#[derive(Clone, Debug)]
pub struct ExistingDns {
    pub gateway_id: Uuid,
    pub credential_id: Uuid,
    pub config_file: PathBuf,
}

pub struct LocalAppliance {
    pub directory: PathBuf,
    socket: PathBuf,
    advertised_address: Option<std::net::IpAddr>,
    #[cfg(test)]
    planning_test_port: Option<u16>,
    existing: Option<ExistingDns>,
    gate: tokio::sync::Mutex<()>,
    _lock: std::fs::File,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    household_id: Uuid,
    gateway_id: Uuid,
    credential_id: Uuid,
    secret: String,
    rotated_from: Option<Uuid>,
}

impl LocalAppliance {
    #[cfg(target_os = "linux")]
    pub(super) fn proxy_home(&self) -> anyhow::Result<Option<Uuid>> {
        Ok(self.intent()?.map(|intent| intent.household_id))
    }

    /// Read only the accepted state of this Home's explicitly adopted DNS
    /// process. The operator pins the worker name; the original config pins
    /// its durable namespace, which may differ from the app's Home identity.
    #[cfg(unix)]
    pub(super) fn proxy_source(
        &self,
        home: Uuid,
        expected_worker: &str,
    ) -> ApiResult<vantyr_network_dns::bundle::Bundle> {
        let intent = self
            .intent()
            .map_err(|_| ApiError::conflict("DNS connection needs attention"))?
            .ok_or_else(|| ApiError::conflict("Connect Home DNS first"))?;
        if intent.household_id != home {
            return Err(ApiError::forbidden());
        }
        let worker = if self.existing.is_some() {
            if expected_worker.is_empty() || expected_worker.len() > 128 {
                return Err(ApiError::conflict("DNS worker identity is not configured"));
            }
            expected_worker.to_owned()
        } else {
            // --appliance pins the worker to ready.json's gateway UUID. An
            // adopted installation keeps its explicitly configured identity.
            intent.gateway_id.to_string()
        };
        let bootstrap = self
            .existing
            .as_ref()
            .map(|existing| existing.config_file.clone())
            .unwrap_or_else(|| self.directory.join("config.json"));
        let config = vantyr_network_dns::Config::load(&bootstrap)
            .map_err(|_| ApiError::conflict("Saved DNS configuration is unavailable"))?;
        let namespace = config
            .household_id
            .parse::<Uuid>()
            .map_err(|_| ApiError::conflict("Saved DNS namespace is invalid"))?;
        let store = vantyr_network_dns::bundle::BundleStore::open_with_limit(
            self.directory.join(if self.existing.is_some() {
                "state.json"
            } else {
                "bundle.json"
            }),
            namespace,
            &worker,
            vantyr_network_dns::bundle::BundleValidator,
            vantyr_network_dns::MAX_FILTER_BUNDLE_BYTES,
        )
        .map_err(|_| ApiError::conflict("Accepted DNS settings are unavailable"))?;
        store
            .snapshot()
            .map(|snapshot| snapshot.policy)
            .ok_or_else(|| ApiError::conflict("DNS has not saved its active settings yet"))
    }

    /// Operator-selected endpoint only. The caller still checks that the
    /// gateway belongs to this home before using it in a router preview.
    pub(crate) fn planning_endpoint(
        &self,
        household: Uuid,
    ) -> anyhow::Result<Option<(Uuid, std::net::SocketAddr)>> {
        let Some(address) = self.advertised_address else {
            return Ok(None);
        };
        let gateway = if let Some(intent) = self.intent()? {
            if intent.household_id != household {
                return Ok(None);
            }
            intent.gateway_id
        } else if let Some(existing) = &self.existing {
            existing.gateway_id
        } else {
            return Ok(None);
        };
        let port = 53;
        #[cfg(test)]
        let port = self.planning_test_port.unwrap_or(port);
        Ok(Some((gateway, std::net::SocketAddr::new(address, port))))
    }

    #[cfg(test)]
    pub(crate) fn with_planning_test_port(mut self, port: u16) -> Self {
        self.planning_test_port = Some(port);
        self
    }
    #[cfg(unix)]
    pub fn open(
        directory: PathBuf,
        socket_directory: &Path,
        advertised_address: Option<std::net::IpAddr>,
        existing: Option<ExistingDns>,
    ) -> anyhow::Result<Self> {
        use std::{
            fs,
            os::unix::fs::{DirBuilderExt, PermissionsExt},
        };
        anyhow::ensure!(
            directory.is_absolute()
                && !directory
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir)),
            "DNS service directory must be absolute"
        );
        match fs::DirBuilder::new().mode(0o700).create(&directory) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
        let meta = fs::symlink_metadata(&directory)?;
        anyhow::ensure!(
            meta.is_dir()
                && !meta.file_type().is_symlink()
                && meta.permissions().mode() & 0o077 == 0,
            "DNS service directory must be private"
        );
        if let Some(existing) = &existing {
            anyhow::ensure!(
                existing.config_file.is_absolute()
                    && !existing
                        .config_file
                        .components()
                        .any(|part| matches!(part, std::path::Component::ParentDir)),
                "Existing DNS config path must be absolute"
            );
            let config = fs::symlink_metadata(&existing.config_file)?;
            anyhow::ensure!(
                config.is_file() && !config.file_type().is_symlink(),
                "Existing DNS config must be a regular file"
            );
        }
        let lock = fs::File::open(&directory)?;
        lock.try_lock()?;
        Ok(Self {
            directory,
            socket: socket_directory.join("control.sock"),
            advertised_address,
            #[cfg(test)]
            planning_test_port: None,
            existing,
            gate: tokio::sync::Mutex::new(()),
            _lock: lock,
        })
    }

    #[cfg(unix)]
    fn read_control(&self, name: &str, limit: u64) -> anyhow::Result<Option<Vec<u8>>> {
        use std::{
            fs::OpenOptions,
            io::Read,
            os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
        };
        // This volume is read-only in the DNS container. Its writable cache
        // must never become the authority for which gateway the app connects.
        let path = self.socket.with_file_name(name);
        let mut file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let meta = file.metadata()?;
        anyhow::ensure!(
            meta.is_file()
                && meta.len() <= limit
                && meta.permissions().mode() & 0o077 == 0
                && meta.uid() == std::fs::metadata(&self.directory)?.uid(),
            "Unsafe DNS installation metadata"
        );
        let mut bytes = Vec::new();
        file.by_ref().take(limit + 1).read_to_end(&mut bytes)?;
        anyhow::ensure!(
            bytes.len() as u64 <= limit,
            "Oversized DNS installation metadata"
        );
        Ok(Some(bytes))
    }

    /// Private retry intent, never returned to the browser or logs.
    #[cfg(unix)]
    fn intent(&self) -> anyhow::Result<Option<Intent>> {
        let Some(bytes) = self.read_control("dns-installation.json", 4096)? else {
            return Ok(None);
        };
        let intent: Intent = serde_json::from_slice(&bytes)?;
        let token = format!("{}.{}", intent.credential_id, intent.secret);
        anyhow::ensure!(
            gateway_auth::parse_bearer(Some(&format!("Bearer {token}"))).is_some(),
            "Invalid DNS installation metadata"
        );
        Ok(Some(intent))
    }

    #[cfg(unix)]
    fn publish(&self, name: &str, bytes: &[u8]) -> anyhow::Result<()> {
        Self::publish_in(&self.directory, name, bytes)
    }

    #[cfg(unix)]
    fn publish_control(&self, name: &str, bytes: &[u8]) -> anyhow::Result<()> {
        Self::publish_in(
            self.socket.parent().expect("validated socket directory"),
            name,
            bytes,
        )
    }

    #[cfg(unix)]
    fn publish_in(directory: &Path, name: &str, bytes: &[u8]) -> anyhow::Result<()> {
        use std::{
            fs::{self, OpenOptions},
            io::Write,
            os::unix::fs::OpenOptionsExt,
        };
        let target = directory.join(name);
        // Atomic rename never follows a destination symlink. Refuse one anyway
        // so an unexpected operator file does not silently disappear.
        if let Ok(meta) = fs::symlink_metadata(&target) {
            anyhow::ensure!(
                meta.is_file() && !meta.file_type().is_symlink(),
                "Unsafe DNS service file"
            );
        }
        let temporary = directory.join(format!(".{name}-{}", Uuid::new_v4()));
        let result = (|| -> anyhow::Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temporary)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            fs::rename(&temporary, &target)?;
            std::fs::File::open(directory)?.sync_all()?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }
}

fn unavailable() -> ApiError {
    ApiError::bad_request("Bundled DNS is not configured on this installation")
}

/// Setup metadata only. "ready" means files and scoped authority exist; it is
/// deliberately separate from the worker's actual reporting/answering status.
pub async fn status(
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    UrlPath(hid): UrlPath<Uuid>,
) -> ApiResult<Json<Value>> {
    if !authz::has_grant(&state.db, user.user_id, hid, authz::NetworkGrant::Admin).await? {
        return Err(ApiError::forbidden());
    }
    #[cfg(unix)]
    if let Some(local) = &state.local_appliance {
        let _guard = local.gate.lock().await;
        let state_name = match local.intent().map_err(ApiError::from)? {
            None if local.directory.join("config.json").exists() && local.existing.is_none() => {
                "needs_adoption"
            }
            None => "needs_setup",
            Some(intent) if intent.household_id != hid => "unavailable",
            Some(intent) => {
                let mut connection = state.db.acquire().await?;
                let credential = gateway_db::peek_auth_credential_scoped(
                    &mut connection,
                    intent.credential_id,
                    hid,
                    intent.gateway_id,
                    "dns",
                )
                .await?;
                let now: chrono::DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
                    .fetch_one(&mut *connection)
                    .await?;
                let live = credential.is_some_and(|row| {
                    row.revoked_at.is_none()
                        && row.gateway_revoked_at.is_none()
                        && row.gateway_enabled
                        && row.expires_at > now
                        && DNS_COMMANDS.iter().all(|command| {
                            row.allowed_commands
                                .iter()
                                .any(|allowed| allowed == command)
                        })
                        && gateway_auth::verify_secret(&intent.secret, &row.secret_hash)
                });
                let file_matches = local
                    .read_control("dns.credential", 128)
                    .ok()
                    .flatten()
                    .is_some_and(|bytes| {
                        let Ok(token) = std::str::from_utf8(&bytes) else {
                            return false;
                        };
                        let Some((id, secret)) = token.trim().split_once('.') else {
                            return false;
                        };
                        id == intent.credential_id.to_string()
                            && gateway_auth::verify_secret(
                                secret,
                                &gateway_auth::hash_secret(&intent.secret),
                            )
                    });
                if live && file_matches && local.directory.join("ready.json").is_file() {
                    "ready"
                } else {
                    "needs_repair"
                }
            }
        };
        return Ok(Json(json!({"state":state_name})));
    }
    Ok(Json(json!({"state":"unavailable"})))
}

pub async fn setup(
    State(state): State<Arc<AppState>>,
    Extension(user): Extension<AuthUser>,
    UrlPath(hid): UrlPath<Uuid>,
) -> ApiResult<Json<Value>> {
    let result = provision(&state, &user, hid).await?;
    super::api::audit_network(
        &state,
        &user,
        None,
        hid,
        "network_local_dns_setup",
        json!({"configured":true}),
    )
    .await;
    Ok(Json(result))
}

#[cfg(unix)]
pub async fn provision(state: &AppState, user: &AuthUser, hid: Uuid) -> ApiResult<Value> {
    let local = state.local_appliance.as_ref().ok_or_else(unavailable)?;
    let _guard = local.gate.lock().await;
    let mut tx = state.db.begin().await?;
    db::lock_household(&mut tx, hid).await?;
    if !authz::has_grant_on_conn(&mut tx, user.user_id, hid, authz::NetworkGrant::Admin).await? {
        return Err(ApiError::forbidden());
    }
    let mut intent = match local.intent().map_err(ApiError::from)? {
        Some(intent) => {
            if intent.household_id != hid {
                return Err(ApiError::bad_request(
                    "Bundled DNS already belongs to another home",
                ));
            }
            intent
        }
        None => {
            // Existing operator installations require deliberate adoption;
            // never replace their running configuration during first-run setup.
            if local.directory.join("config.json").exists() && local.existing.is_none() {
                return Err(ApiError::bad_request(
                    "Existing DNS settings need to be connected before setup",
                ));
            }
            Intent {
                household_id: hid,
                gateway_id: local
                    .existing
                    .as_ref()
                    .map_or_else(Uuid::new_v4, |existing| existing.gateway_id),
                credential_id: Uuid::new_v4(),
                secret: gateway_auth::new_secret(),
                rotated_from: local
                    .existing
                    .as_ref()
                    .map(|existing| existing.credential_id),
            }
        }
    };
    if local.existing.is_none() {
        sqlx::query("INSERT INTO network_gateways (id, household_id, kind, label, created_by) VALUES ($1,$2,'dns','Home DNS',$3) ON CONFLICT (id) DO NOTHING")
            .bind(intent.gateway_id).bind(hid).bind(user.user_id).execute(&mut *tx).await?;
    }
    if !gateway_db::lock_household_and_gateway(&mut tx, hid, intent.gateway_id).await?
        || gateway_db::active_gateway_kind_on_conn(&mut tx, hid, intent.gateway_id)
            .await?
            .as_deref()
            != Some("dns")
    {
        return Err(ApiError::bad_request(
            "This DNS installation was removed; reconnect it explicitly",
        ));
    }
    let commands: Vec<String> = DNS_COMMANDS
        .iter()
        .map(|command| (*command).to_owned())
        .collect();
    let now: chrono::DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut *tx)
        .await?;
    let existing = gateway_db::auth_credential_scoped(
        &mut tx,
        intent.credential_id,
        hid,
        intent.gateway_id,
        "dns",
    )
    .await?;
    let issue = match existing {
        Some(ref row)
            if row.revoked_at.is_none()
                && row.expires_at > now
                && row.allowed_commands == commands
                && gateway_auth::verify_secret(&intent.secret, &row.secret_hash) =>
        {
            false
        }
        Some(_) => {
            let previous = intent.credential_id;
            intent.credential_id = Uuid::new_v4();
            intent.secret = gateway_auth::new_secret();
            intent.rotated_from = Some(previous);
            true
        }
        None => true,
    };
    if issue {
        if let Some(previous) = intent.rotated_from {
            if gateway_db::peek_auth_credential_scoped(
                &mut tx,
                previous,
                hid,
                intent.gateway_id,
                "dns",
            )
            .await?
            .is_none()
            {
                return Err(ApiError::bad_request(
                    "Existing DNS connection changed; refresh its installation settings",
                ));
            }
        }
        // Intent precedes commit. A crash retries these same identities rather
        // than accumulating gateways or issuing an unbounded token series.
        local
            .publish_control(
                "dns-installation.json",
                &serde_json::to_vec(&intent).map_err(|e| ApiError::Internal(e.into()))?,
            )
            .map_err(ApiError::from)?;
        if let Some(previous) = intent.rotated_from {
            gateway_db::revoke_credential_conn(&mut tx, hid, intent.gateway_id, previous).await?;
        }
        gateway_db::insert_credential(
            &mut tx,
            intent.credential_id,
            hid,
            intent.gateway_id,
            "dns",
            &commands,
            &gateway_auth::hash_secret(&intent.secret),
            now + Duration::days(30),
            user.user_id,
            intent.rotated_from,
        )
        .await?;
    }
    let timezone: String =
        sqlx::query_scalar("SELECT timezone FROM network_households WHERE id=$1")
            .bind(hid)
            .fetch_one(&mut *tx)
            .await?;
    tx.commit().await?;
    let token = format!("{}.{}", intent.credential_id, intent.secret);
    local
        .publish_control("dns.credential", token.as_bytes())
        .map_err(ApiError::from)?;
    let common = json!({"origin":"http://localhost", "unix_socket_file":local.socket, "credential_file":local.socket.with_file_name("dns.credential"), "household_id":hid,"gateway_id":intent.gateway_id,"renew_credential":true});
    let mut events = common.clone();
    events["extended_visibility"] = json!(true);
    let mut management = common;
    management["poll_interval_secs"] = json!(5);
    let mut connection_material = Vec::new();
    for (name, value) in [
        ("events.options.json", events),
        ("management.options.json", management),
    ] {
        let bytes = serde_json::to_vec(&value).map_err(|e| ApiError::Internal(e.into()))?;
        connection_material.extend_from_slice(&bytes);
        local.publish(name, &bytes).map_err(ApiError::from)?;
    }
    if local.existing.is_none() && !local.directory.join("config.json").exists() {
        let self_endpoints: Vec<String> = local
            .advertised_address
            .into_iter()
            .map(|address| std::net::SocketAddr::new(address, 53).to_string())
            .collect();
        let config = json!({"household_id":hid,"policy_revision":1,"timezone":timezone,"stale_after_secs":0,"additional_self_endpoints":self_endpoints,
            "bind":{"address":"0.0.0.0","port":15353,"allow_non_loopback":true,"allow_wildcard":true},
            "upstreams":["8.8.8.8:53","8.8.4.4:53"],"profiles":{"home":[{"effect":"allow","match":{"type":"any"},"reason":"Home settings"}]},"default_device_profile":"home"});
        local
            .publish(
                "config.json",
                &serde_json::to_vec(&config).map_err(|e| ApiError::Internal(e.into()))?,
            )
            .map_err(ApiError::from)?;
    }
    if !local.directory.join("subscriptions.settings.json").exists() {
        let settings = json!({"cache_path":local.directory.join("lists"),"sources":[]});
        local
            .publish(
                "subscriptions.settings.json",
                &serde_json::to_vec(&settings).map_err(|e| ApiError::Internal(e.into()))?,
            )
            .map_err(ApiError::from)?;
    }
    // Commit both connection files together before a running worker restarts
    // itself. A partial filesystem write must never trigger a handoff.
    local
        .publish(
            "connection.ready",
            crate::auth::secrets::sha256_hex_bytes(&connection_material).as_bytes(),
        )
        .map_err(ApiError::from)?;
    // Initial ready marker is published last. Neither marker contains a token.
    local
        .publish(
            "ready.json",
            &serde_json::to_vec(&json!({"household_id":hid,"gateway_id":intent.gateway_id}))
                .map_err(|e| ApiError::Internal(e.into()))?,
        )
        .map_err(ApiError::from)?;
    Ok(json!({"configured":true}))
}

#[cfg(not(unix))]
pub async fn provision(_state: &AppState, _user: &AuthUser, _hid: Uuid) -> ApiResult<Value> {
    Err(unavailable())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use vantyr_network_dns::{ManagementClient, ManagementOptions};

    #[cfg(target_os = "linux")]
    #[sqlx::test]
    async fn home_device_runtime_refreshes_saved_settings_and_stops_removed_devices(
        pool: sqlx::PgPool,
    ) {
        super::super::proxy_e2e_tests::run_on_thread(pool, |pool| {
            Box::pin(case_home_runtime(pool))
        })
        .await;
    }

    #[cfg(target_os = "linux")]
    async fn case_home_runtime(pool: sqlx::PgPool) {
        use super::super::{home_proxy, home_proxy_runtime};
        use base64::Engine as _;
        use std::time::Duration;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        async fn tls(
            endpoint: std::net::SocketAddr,
            pem: &str,
        ) -> tokio_rustls::client::TlsStream<tokio::net::TcpStream> {
            use rustls::pki_types::{pem::PemObject, CertificateDer, ServerName};
            let mut roots = rustls::RootCertStore::empty();
            roots
                .add(CertificateDer::from_pem_slice(pem.as_bytes()).unwrap())
                .unwrap();
            let config = rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::aws_lc_rs::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
            let socket = tokio::net::TcpStream::connect(endpoint).await.unwrap();
            tokio_rustls::TlsConnector::from(Arc::new(config))
                .connect(ServerName::IpAddress(endpoint.ip().into()), socket)
                .await
                .unwrap()
        }
        async fn denied(endpoint: std::net::SocketAddr, pem: &str, basic: &str, host: &str) {
            denied_frame(endpoint,pem,format!("GET http://{host}/ HTTP/1.1\r\nHost: {host}\r\nProxy-Authorization: Basic {basic}\r\nConnection: close\r\n\r\n")).await;
        }
        async fn denied_frame(endpoint: std::net::SocketAddr, pem: &str, frame: String) {
            let mut connection = tls(endpoint, pem).await;
            connection.write_all(frame.as_bytes()).await.unwrap();
            // HTTP message framing, not TCP/TLS EOF, defines a completed
            // denial. Missing headers/body still fail; trust stays verified.
            tokio::time::timeout(Duration::from_secs(8), async {
                let mut response = Vec::new();
                loop {
                    let expected = {
                        let mut headers = [httparse::EMPTY_HEADER; 32];
                        let mut parsed = httparse::Response::new(&mut headers);
                        match parsed.parse(&response).expect("Valid HTTP block response") {
                            httparse::Status::Partial => None,
                            httparse::Status::Complete(head) => {
                                assert_eq!(
                                    parsed.code,
                                    Some(403),
                                    "Saved parent block must be enforced over trusted TLS"
                                );
                                let lengths: Vec<_> = parsed
                                    .headers
                                    .iter()
                                    .filter(|h| h.name.eq_ignore_ascii_case("content-length"))
                                    .collect();
                                assert_eq!(
                                    lengths.len(),
                                    1,
                                    "Static block response has an exact body length"
                                );
                                let length = std::str::from_utf8(lengths[0].value)
                                    .unwrap()
                                    .trim()
                                    .parse::<usize>()
                                    .unwrap();
                                assert!(head + length <= 8192, "Bounded block response");
                                Some(head + length)
                            }
                        }
                    };
                    if let Some(expected) = expected {
                        if response.len() >= expected {
                            assert_eq!(
                                response.len(),
                                expected,
                                "No bytes after the framed response"
                            );
                            break;
                        }
                    }
                    assert!(response.len() < 8192);
                    let mut buffer = [0u8; 1024];
                    let count = connection.read(&mut buffer).await.unwrap_or_else(|error| {
                        panic!(
                            "Block response incomplete after {} bytes: {error}",
                            response.len()
                        )
                    });
                    assert!(count > 0, "Block response was truncated");
                    response.extend_from_slice(&buffer[..count]);
                }
            })
            .await
            .expect("Block response deadline");
        }

        let root = std::env::temp_dir().join(format!("vhr-{}", Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let mut parent = crate::test_support::admin();
        parent.user_id = sqlx::query_scalar("INSERT INTO dashboard_users(username,password_hash,role) VALUES('runtime-parent','test-hash','admin') RETURNING id")
            .fetch_one(&pool).await.unwrap();
        let home =
            super::super::service::bootstrap_default_household(&pool, &parent, "Home", "UTC")
                .await
                .unwrap();
        let mut state = crate::test_support::app_state(pool.clone());
        let control_dir = root.join("control");
        Arc::get_mut(&mut state).unwrap().local_appliance = Some(Arc::new(
            LocalAppliance::open(
                root.join("dns"),
                &control_dir,
                Some("192.0.2.30".parse().unwrap()),
                None,
            )
            .unwrap(),
        ));
        let (api_base, api_ca, api_guard) =
            super::super::dns_events_worker_e2e_tests::home_device_server(&mut state).await;
        let control = crate::local_control::start(&control_dir, state.clone())
            .await
            .unwrap();
        provision(&state, &parent, home).await.unwrap();
        let local = state.local_appliance.as_ref().unwrap();
        let list_path = root.join("home-list.hosts");
        std::fs::write(
            &list_path,
            "0.0.0.0 listed.test\n0.0.0.0 listed-connect.test\n",
        )
        .unwrap();
        let make_config = |revision, second: bool| {
            let mut rules = vec![
                json!({"effect":"deny","match":{"type":"suffix","value":"blocked.test"},"reason":"Parent block"}),
            ];
            if second {
                rules.push(json!({"effect":"deny","match":{"type":"suffix","value":"second.test"},"reason":"Parent block"}));
            }
            rules.push(json!({"effect":"allow","match":{"type":"any"},"reason":"Home settings"}));
            vantyr_network_dns::Config::parse(&serde_json::to_vec(&json!({"household_id":home,"policy_revision":revision,"timezone":"UTC","stale_after_secs":0,
                "bind":{"address":"127.0.0.1","port":0},"upstreams":["127.0.0.1:9"],"profiles":{"home":rules},"default_device_profile":"home",
                "filter":{"sources":[{"id":"home-list","format":"hosts","path":list_path,"enabled":true}]}})).unwrap()).unwrap()
        };
        let config = make_config(1, false);
        local
            .publish("config.json", &serde_json::to_vec(&config).unwrap())
            .unwrap();
        let store = vantyr_network_dns::bundle::BundleStore::open_with_limit(
            local.directory.join("bundle.json"),
            home,
            &local.intent().unwrap().unwrap().gateway_id.to_string(),
            vantyr_network_dns::bundle::BundleValidator,
            vantyr_network_dns::MAX_FILTER_BUNDLE_BYTES,
        )
        .unwrap();
        store
            .apply(
                vantyr_network_dns::bundle::Bundle::build_with_filter(
                    &config,
                    Utc::now(),
                    vantyr_network_dns::prepare_filter_material(
                        &config.filter,
                        1,
                        &vantyr_network_dns::no_remote,
                    )
                    .unwrap()
                    .map(|v| v.0),
                )
                .unwrap(),
                Utc::now(),
            )
            .unwrap();
        let device: Uuid = sqlx::query_scalar("INSERT INTO network_devices(household_id,canonical_key,label,device_type) VALUES($1,'aabbcc000044','Phone','phone') RETURNING id")
            .bind(home).fetch_one(&pool).await.unwrap();
        let issued = home_proxy::issue(&pool, home, parent.user_id, device)
            .await
            .unwrap();
        let mut basic = base64::engine::general_purpose::STANDARD.encode(format!(
            "{}:{}",
            issued.protection.credential_id,
            issued.secret.expose()
        ));
        let reservation = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = reservation.local_addr().unwrap();
        drop(reservation);
        // Named Docker volumes pre-create the private parent. Certificate
        // material belongs in a fresh child, never the empty mount root.
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(root.join("private-web"))
                .unwrap();
        }
        let options = home_proxy_runtime::Options {
            directory: root.join("private-web/certificates"),
            endpoint,
            bind_address: endpoint.ip(),
            dns_server: "127.0.0.1:9".parse().unwrap(),
            dns_worker: "owned-home-dns".into(),
        };
        options.validate(&local.directory).unwrap();
        let service = home_proxy_runtime::start(
            Arc::downgrade(&state),
            state.home_web_protection.clone(),
            options.clone(),
        );
        tokio::time::timeout(Duration::from_secs(180), async {
            while state.home_web_protection.status_for(home).phase != "listening" {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("Home service should start from accepted settings");
        let certificate = vantyr_network_pki::inspect_metadata(
            &options.directory.join("home-inspection.public.json"),
        )
        .unwrap();
        // A parent-approved domain rule uses the existing alert binding and
        // source admission service. No external notification is sent here.
        let alert_rule = {
            use super::super::{network_alert_dto as dto, network_alert_service as alerts};
            let mut tx = pool.begin().await.unwrap();
            super::super::db::lock_household(&mut tx, home)
                .await
                .unwrap();
            let _: Uuid =
                sqlx::query_scalar("SELECT id FROM dashboard_users WHERE id=$1 FOR UPDATE")
                    .bind(parent.user_id)
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
            let ctx =
                alerts::PrelockedHousehold::after_caller_locks(&mut tx, home, &[parent.user_id])
                    .await
                    .unwrap();
            let binding = alerts::create_binding(
                &mut tx,
                &ctx,
                parent.user_id,
                parent.user_id,
                alerts::BindingDestination::UserPush,
            )
            .await
            .unwrap();
            let settings = dto::validate_rule(dto::NetworkRuleWrite {
                family: dto::AlertFamily::Network,
                name: "Connection block".into(),
                enabled: true,
                scope: dto::NetworkScope::Household {},
                condition: dto::NetworkCondition::Domain {
                    host: "listed-connect.test".into(),
                    mode: dto::DomainMode::Exact,
                },
                cooldown_secs: 0,
                recipient_binding_ids: vec![binding],
            })
            .unwrap();
            let (rule, _) =
                alerts::save_rule(&mut tx, &ctx, parent.user_id, None, settings, Utc::now())
                    .await
                    .unwrap();
            tx.commit().await.unwrap();
            rule
        };
        denied(
            endpoint,
            &certificate.public_cert_pem,
            &basic,
            "blocked.test",
        )
        .await;
        let client = reqwest::Client::builder()
            .no_proxy()
            .tls_certs_merge([reqwest::Certificate::from_pem(api_ca.as_bytes()).unwrap()])
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        let setup_path = format!(
            "{api_base}/api/network/households/{home}/devices/{device}/web-protection/setup"
        );
        assert_eq!(
            client
                .post(&setup_path)
                .json(&json!({}))
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            401
        );
        let (session, csrf) =
            super::super::proxy_e2e_tests::session(&pool, parent.user_id, false).await;
        assert_eq!(
            client
                .post(&setup_path)
                .header("cookie", format!("session={session}"))
                .json(&json!({}))
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            403
        );
        let created = client
            .post(&setup_path)
            .header("cookie", format!("session={session}"))
            .header("x-csrf-token", csrf)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(created.status().as_u16(), 200);
        assert_eq!(created.headers()["cache-control"], "no-store");
        let created: Value = created.json().await.unwrap();
        assert!(created.get("secret").is_none());
        let qr = base64::engine::general_purpose::STANDARD
            .decode(created["setup_qr_svg_base64"].as_str().unwrap())
            .unwrap();
        assert!(std::str::from_utf8(&qr).unwrap().contains("<svg"));
        let setup_link = url::Url::parse(created["setup_url"].as_str().unwrap()).unwrap();
        assert_eq!(setup_link.path(), "/network/device-setup");
        assert!(setup_link.query().is_none() && setup_link.username().is_empty());
        let token = setup_link.fragment().unwrap();
        let handoff = format!("{api_base}/device/network/web-protection/setup");
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let response = client
                    .post(&handoff)
                    .json(&json!({"token":token}))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(response.status().as_u16(), 200);
                let response: Value = response.json().await.unwrap();
                assert!(response.get("secret").is_none() && response.get("import_url").is_none());
                if response["ready"] == true {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        })
        .await
        .unwrap();
        let consumed = client
            .post(&handoff)
            .json(&json!({"token":token,"consume":true}))
            .send()
            .await
            .unwrap();
        assert_eq!(consumed.status().as_u16(), 200);
        assert_eq!(consumed.headers()["cache-control"], "no-store");
        assert_eq!(consumed.headers()["referrer-policy"], "no-referrer");
        let delivered: Value = consumed.json().await.unwrap();
        assert_eq!(
            delivered["mode"], "manual_home",
            "Legacy homes keep their explicit manual mode"
        );
        let import = url::Url::parse(delivered["import_url"].as_str().unwrap()).unwrap();
        assert_eq!(import.scheme(), "sing-box");
        let remote: url::Url = import
            .query_pairs()
            .find(|(key, _)| key == "url")
            .unwrap()
            .1
            .parse()
            .unwrap();
        assert_eq!(remote.host_str(), Some("localhost"));
        assert_eq!(remote.path(), "/device/network/web-protection/profile");
        let credential = delivered["credential_id"].as_str().unwrap();
        let secret = delivered["secret"].as_str().unwrap();
        assert!(remote.username() == credential && remote.password() == Some(secret));
        basic = base64::engine::general_purpose::STANDARD.encode(format!("{credential}:{secret}"));
        let der = base64::engine::general_purpose::STANDARD
            .decode(delivered["certificate_der_base64"].as_str().unwrap())
            .unwrap();
        assert_eq!(
            vantyr_network_pki::metadata::sha256_hex(&der),
            certificate.cert_fingerprint_sha256
        );
        if let Some(path) = std::env::var_os("VANTYR_TEST_APPLE_PROFILE_PATH") {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)
                .unwrap();
            file.write_all(delivered["apple_profile"].as_str().unwrap().as_bytes())
                .unwrap();
        }
        let replay = client
            .post(&handoff)
            .json(&json!({"token":token,"consume":true}))
            .send()
            .await
            .unwrap();
        assert_eq!(replay.status().as_u16(), 401);
        assert!(replay.headers().get("www-authenticate").is_none());
        // Returning from the OS settings/app switch uses a fresh cursor, not
        // persisted browser credentials. It retains the same device identity.
        let continuation = delivered["continuation_token"].as_str().unwrap();
        // The controller HTTP case separately proves discovery/approval/CAS.
        // Here exercise that saved setting through the real private phone
        // handoff, authenticated profile sync and removal runtime.
        sqlx::query("UPDATE network_households SET phone_network_scope=$2 WHERE id=$1")
            .bind(home)
            .bind(
                json!({"version":1,"revision":1,"connection_id":Uuid::new_v4(),
                "site_id":"home","connection_revision":1,"selected_at":Utc::now(),
                "network":{"network_id":"wifi","label":"Home","ranges":["192.168.40.0/24"],
                    "wifi_ssids":["Family Wi-Fi"],"fingerprint":"a".repeat(64)}}),
            )
            .execute(&pool)
            .await
            .unwrap();
        let resumed = client
            .post(&handoff)
            .json(&json!({"token":continuation,"consume":true}))
            .send()
            .await
            .unwrap();
        assert_eq!(resumed.status().as_u16(), 200);
        let resumed: Value = resumed.json().await.unwrap();
        assert_eq!(resumed["mode"], "home_wifi");
        assert_eq!(resumed["home_wifi"]["wifi_ssids"], json!(["Family Wi-Fi"]));
        assert_eq!(resumed["credential_id"], delivered["credential_id"]);
        assert_eq!(resumed["secret"], delivered["secret"]);
        assert_ne!(
            resumed["continuation_token"],
            delivered["continuation_token"]
        );
        assert_eq!(
            client
                .post(&handoff)
                .json(&json!({"token":continuation}))
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            401
        );
        let certificate_url = format!("{api_base}/device/network/web-protection/certificate");
        let cursor = resumed["continuation_token"].as_str().unwrap();
        let download = client
            .post(&certificate_url)
            .form(&[("token", cursor), ("format", "android")])
            .send()
            .await
            .unwrap();
        assert_eq!(download.status().as_u16(), 200);
        assert_eq!(
            download.headers()["content-type"],
            "application/x-x509-ca-cert"
        );
        assert_eq!(download.headers()["cache-control"], "no-store");
        assert_eq!(download.bytes().await.unwrap().as_ref(), der.as_slice());
        let download = client
            .post(&certificate_url)
            .form(&[("token", cursor), ("format", "apple")])
            .send()
            .await
            .unwrap();
        assert_eq!(download.status().as_u16(), 200);
        assert_eq!(
            download.headers()["content-type"],
            "application/x-apple-aspen-config"
        );
        let profile = download.text().await.unwrap();
        assert!(profile.contains("com.apple.security.root"));
        assert!(profile.contains(delivered["certificate_der_base64"].as_str().unwrap()));
        let invalid = client
            .post(&certificate_url)
            .form(&[("token", token), ("format", "apple")])
            .send()
            .await
            .unwrap();
        assert_eq!(invalid.status().as_u16(), 401);
        assert_eq!(invalid.headers()["cache-control"], "no-store");
        assert!(invalid.headers().get("www-authenticate").is_none());
        // Native download and app-import actions share the real device
        // limiter. Allow its ordinary one-second refill before profile sync.
        tokio::time::sleep(Duration::from_secs(1)).await;
        let mut profile_url = remote.clone();
        profile_url.set_username("").unwrap();
        profile_url.set_password(None).unwrap();
        let missing = client.get(profile_url.clone()).send().await.unwrap();
        assert_eq!(missing.status().as_u16(), 401);
        assert!(missing.headers().get("www-authenticate").is_some());
        tokio::time::sleep(Duration::from_secs(1)).await;
        let profile = client
            .get(profile_url.clone())
            .basic_auth(credential, Some(secret))
            .send()
            .await
            .unwrap();
        assert_eq!(profile.status().as_u16(), 200);
        let profile: Value = profile.json().await.unwrap();
        assert_eq!(profile["inbounds"][0]["type"], "tun");
        assert_eq!(profile["outbounds"][0]["tls"]["insecure"], false);
        let scoped = profile["route"]["rules"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|rule| rule.get("wifi_ssid").is_some())
            .collect::<Vec<_>>();
        assert_eq!(
            scoped.len(),
            2,
            "Web and QUIC rules both use the saved Home Wi-Fi"
        );
        for rule in scoped {
            assert_eq!(rule["network_type"], "wifi");
            assert_eq!(rule["wifi_ssid"], json!(["Family Wi-Fi"]));
            assert_eq!(
                rule["network_interface_address"]["wifi"],
                json!(["192.168.40.0/24"])
            );
        }
        assert_eq!(
            profile["dns"]["rules"][0]["wifi_ssid"],
            json!(["Family Wi-Fi"])
        );
        denied(
            endpoint,
            &certificate.public_cert_pem,
            &basic,
            "blocked.test",
        )
        .await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        let observed: Value = client
            .get(format!("{api_base}/device/network/web-protection/status"))
            .basic_auth(credential, Some(secret))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(observed["last_proxy_at"].is_string());
        assert!(
            observed["last_inspected_at"].is_null(),
            "Outer TLS is not inspected browser HTTPS"
        );
        assert_eq!(
            state.home_web_protection.status_for(Uuid::new_v4()).phase,
            "unavailable"
        );
        denied(
            endpoint,
            &certificate.public_cert_pem,
            &basic,
            "listed.test",
        )
        .await;
        denied_frame(endpoint,&certificate.public_cert_pem,format!("CONNECT listed-connect.test:443 HTTP/1.1\r\nHost: listed-connect.test:443\r\nProxy-Authorization: Basic {basic}\r\nConnection: close\r\n\r\n")).await;
        tokio::time::timeout(Duration::from_secs(20),async {
            loop {
                let saved:i64=sqlx::query_scalar("SELECT count(*) FROM network_proxy_events WHERE household_id=$1 AND payload->>'reason_code'='filter_list'").bind(home).fetch_one(&pool).await.unwrap();
                if saved==2 {break;}
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }).await.expect("Actual proxy requests should reach retained activity");
        let history_path = format!("{api_base}/api/network/households/{home}/proxy/events");
        assert_eq!(
            client
                .get(&history_path)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            401
        );
        let response = client
            .get(&history_path)
            .header("cookie", format!("session={session}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 200);
        let history: Value = response.json().await.unwrap();
        let rows = history["events"].as_array().unwrap();
        assert!(rows
            .iter()
            .all(|row| row["event"]["device_id"] == json!(device)
                && row["event"]["reported_person_id"].is_null()));
        let connect = rows
            .iter()
            .find(|row| row["event"]["visibility"] == "connect")
            .unwrap();
        assert_eq!(
            connect["event"]["origin"],
            "connect://listed-connect.test:443"
        );
        assert_eq!(connect["event"]["path"], "");
        assert_eq!(connect["event"]["filter_source"]["source_id"], "home-list");
        assert_eq!(connect["event"]["allowed"], false);
        assert_eq!(history["history_complete"], false);
        // Protection is sufficient before a family assignment, but never for
        // another Home or after the device capability expires.
        let mut membership = pool.acquire().await.unwrap();
        assert!(super::super::proxy_events_db::device_in_household(
            &mut membership,
            home,
            device,
            Utc::now()
        )
        .await
        .unwrap());
        assert!(!super::super::proxy_events_db::device_in_household(
            &mut membership,
            Uuid::new_v4(),
            device,
            Utc::now()
        )
        .await
        .unwrap());
        assert!(!super::super::proxy_events_db::device_in_household(
            &mut membership,
            home,
            device,
            Utc::now() + chrono::Duration::days(31)
        )
        .await
        .unwrap());
        drop(membership);
        let alerts: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM network_alert_history WHERE household_id=$1 AND rule_id=$2",
        )
        .bind(home)
        .bind(alert_rule)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            alerts, 1,
            "A retained connection can match a domain alert, never a page path"
        );
        let jobs:i64=sqlx::query_scalar("SELECT count(*) FROM network_alert_outbox o JOIN network_alert_history h ON h.household_id=o.household_id AND h.id=o.history_id WHERE h.household_id=$1 AND h.rule_id=$2").bind(home).bind(alert_rule).fetch_one(&pool).await.unwrap();
        assert_eq!(jobs, 1);
        tokio::time::sleep(Duration::from_secs(6)).await;
        let saved:i64=sqlx::query_scalar("SELECT count(*) FROM network_proxy_events WHERE household_id=$1 AND payload->>'reason_code'='filter_list'").bind(home).fetch_one(&pool).await.unwrap();
        assert_eq!(
            saved, 2,
            "Repeated sampling must not duplicate captured requests"
        );
        let (activity_gateway,activity_credential):(Uuid,Uuid)=sqlx::query_as("SELECT g.id,c.id FROM network_gateways g JOIN network_gateway_credentials c ON c.gateway_id=g.id AND c.household_id=g.household_id WHERE g.household_id=$1 AND g.kind='proxy'").bind(home).fetch_one(&pool).await.unwrap();
        sqlx::query("UPDATE network_gateway_credentials SET expires_at=clock_timestamp()+INTERVAL '1 minute' WHERE id=$1").bind(activity_credential).execute(&pool).await.unwrap();
        denied(
            endpoint,
            &certificate.public_cert_pem,
            &basic,
            "blocked.test",
        )
        .await;
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let expiry: chrono::DateTime<Utc> = sqlx::query_scalar(
                    "SELECT expires_at FROM network_gateway_credentials WHERE id=$1",
                )
                .bind(activity_credential)
                .fetch_one(&pool)
                .await
                .unwrap();
                if expiry > Utc::now() + chrono::Duration::hours(23) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        })
        .await
        .expect("App-owned activity credential should renew automatically");
        let mut old_connection = tls(endpoint, &certificate.public_cert_pem).await;
        let changed = make_config(2, true);
        store
            .apply(
                vantyr_network_dns::bundle::Bundle::build_with_filter(
                    &changed,
                    Utc::now(),
                    vantyr_network_dns::prepare_filter_material(
                        &changed.filter,
                        2,
                        &vantyr_network_dns::no_remote,
                    )
                    .unwrap()
                    .map(|v| v.0),
                )
                .unwrap(),
                Utc::now(),
            )
            .unwrap();
        let mut byte = [0];
        let old_closed =
            tokio::time::timeout(Duration::from_secs(15), old_connection.read(&mut byte))
                .await
                .expect("Changed settings must close the previous generation");
        assert!(matches!(old_closed, Ok(0) | Err(_)));
        drop(old_connection);
        tokio::time::timeout(Duration::from_secs(15), async {
            while state.home_web_protection.status_for(home).phase != "listening" {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap();
        denied(
            endpoint,
            &certificate.public_cert_pem,
            &basic,
            "second.test",
        )
        .await;
        sqlx::query("UPDATE network_home_proxy_devices SET expires_at=clock_timestamp()+INTERVAL '1 day' WHERE credential_id=$1")
            .bind(credential.parse::<Uuid>().unwrap()).execute(&pool).await.unwrap();
        assert_eq!(
            client
                .get(profile_url.clone())
                .basic_auth(credential, Some(secret))
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            200
        );
        let expiry: chrono::DateTime<Utc> = sqlx::query_scalar(
            "SELECT expires_at FROM network_home_proxy_devices WHERE credential_id=$1",
        )
        .bind(credential.parse::<Uuid>().unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(expiry > Utc::now() + chrono::Duration::days(29));
        assert_eq!(
            vantyr_network_pki::inspect_metadata(
                &options.directory.join("home-inspection.public.json")
            )
            .unwrap()
            .cert_fingerprint_sha256,
            certificate.cert_fingerprint_sha256
        );
        // Explicit activity revocation remains revoked. It does not silently
        // grant a new token, turn off parental filtering or hide a failed save.
        sqlx::query(
            "UPDATE network_gateway_credentials SET revoked_at=clock_timestamp() WHERE id=$1",
        )
        .bind(activity_credential)
        .execute(&pool)
        .await
        .unwrap();
        denied(
            endpoint,
            &certificate.public_cert_pem,
            &basic,
            "second.test",
        )
        .await;
        tokio::time::timeout(Duration::from_secs(15), async {
            while !state
                .home_web_protection
                .status_for(home)
                .activity
                .needs_attention
            {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        })
        .await
        .expect("Revoked activity reporting must be visible");
        assert_eq!(
            state.home_web_protection.status_for(home).phase,
            "listening"
        );
        let credentials:i64=sqlx::query_scalar("SELECT count(*) FROM network_gateway_credentials WHERE household_id=$1 AND gateway_id=$2").bind(home).bind(activity_gateway).fetch_one(&pool).await.unwrap();
        assert_eq!(credentials, 1);
        let revoked: bool = sqlx::query_scalar(
            "SELECT revoked_at IS NOT NULL FROM network_gateway_credentials WHERE id=$1",
        )
        .bind(activity_credential)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(revoked);
        home_proxy::remove(&pool, home, parent.user_id, device)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(
            client
                .get(profile_url)
                .basic_auth(credential, Some(secret))
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            401
        );
        tokio::time::timeout(Duration::from_secs(15), async {
            while state.home_web_protection.status_for(home).phase != "not_enabled" {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap();
        assert!(tokio::net::TcpStream::connect(endpoint).await.is_err());
        service.stop().await;
        assert_eq!(state.home_web_protection.status_for(home).phase, "stopped");
        drop(control);
        drop(api_guard);
    }

    #[sqlx::test]
    async fn parent_setup_connects_private_dns_and_repairs_credentials_without_restart(
        pool: sqlx::PgPool,
    ) {
        let root = std::env::temp_dir().join(format!("vp-{}", Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let mut parent = crate::test_support::admin();
        parent.user_id = sqlx::query_scalar("INSERT INTO dashboard_users(username,password_hash,role) VALUES('setup-parent','test-hash','admin') RETURNING id").fetch_one(&pool).await.unwrap();
        let hid = super::super::service::bootstrap_default_household(
            &pool,
            &parent,
            "Home",
            "Australia/Perth",
        )
        .await
        .unwrap();
        let mut state = crate::test_support::app_state(pool.clone());
        let control_dir = root.join("control");
        Arc::get_mut(&mut state).unwrap().local_appliance = Some(Arc::new(
            LocalAppliance::open(
                root.join("dns"),
                &control_dir,
                Some("10.77.0.53".parse().unwrap()),
                None,
            )
            .unwrap(),
        ));
        let control = crate::local_control::start(&control_dir, state.clone())
            .await
            .unwrap();
        let mut stranger = parent.clone();
        stranger.user_id = Uuid::new_v4();
        assert!(matches!(
            provision(&state, &stranger, hid).await,
            Err(ApiError::Forbidden(_))
        ));
        assert!(!root.join("control/dns-installation.json").exists());
        assert_eq!(
            status(
                State(state.clone()),
                Extension(parent.clone()),
                UrlPath(hid)
            )
            .await
            .unwrap()
            .0["state"],
            "needs_setup"
        );
        assert!(provision(&state, &parent, hid).await.is_ok());
        let local = state.local_appliance.as_ref().unwrap();
        let original = local.intent().unwrap().unwrap();
        assert!(!local.directory.join("installation.json").exists());
        assert!(!local.directory.join("service.credential").exists());
        let config_bytes = std::fs::read(local.directory.join("config.json")).unwrap();
        let config =
            vantyr_network_dns::Config::load(&local.directory.join("config.json")).unwrap();
        assert_eq!(config.household_id, hid.to_string());
        assert_eq!(config.stale_after_secs, 0);
        assert_eq!(config.timezone, "Australia/Perth");
        assert_eq!(config.additional_self_endpoints, ["10.77.0.53:53"]);
        for entry in std::fs::read_dir(&local.directory).unwrap() {
            assert_eq!(
                entry.unwrap().metadata().unwrap().permissions().mode() & 0o077,
                0
            );
        }
        let options =
            ManagementOptions::load(&local.directory.join("management.options.json")).unwrap();
        let client = ManagementClient::new(&options).unwrap();
        assert_eq!(client.read().await.unwrap().config_version, 0);

        assert_eq!(
            status(
                State(state.clone()),
                Extension(parent.clone()),
                UrlPath(hid)
            )
            .await
            .unwrap()
            .0["state"],
            "ready"
        );
        let transport = reqwest::Client::builder()
            .no_proxy()
            .unix_socket(control_dir.join("control.sock"))
            .build()
            .unwrap();
        assert_eq!(
            transport
                .get("http://localhost/api/auth/config")
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
        assert_eq!(transport.post("http://localhost/worker/network/dns-management/read").json(&json!({"audience":gateway_auth::AUDIENCE,"command":"read_dns_management","household_id":hid,"gateway_id":original.gateway_id,"kind":"dns"})).send().await.unwrap().status(), 401);
        assert!(crate::local_control::start(&control_dir, state.clone())
            .await
            .is_err());
        assert!(provision(&state, &parent, hid).await.is_ok());
        assert_eq!(
            local.intent().unwrap().unwrap().credential_id,
            original.credential_id
        );
        sqlx::query("UPDATE network_gateway_credentials SET revoked_at=NOW() WHERE id=$1")
            .bind(original.credential_id)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            status(
                State(state.clone()),
                Extension(parent.clone()),
                UrlPath(hid)
            )
            .await
            .unwrap()
            .0["state"],
            "needs_repair"
        );
        assert!(matches!(
            client.read().await,
            Err(vantyr_network_dns::management::ManagementError::AuthDenied)
        ));
        assert!(provision(&state, &parent, hid).await.is_ok());
        let repaired = local.intent().unwrap().unwrap();
        assert_ne!(repaired.credential_id, original.credential_id);
        // Same live client re-reads the atomically replaced credential file.
        assert_eq!(client.read().await.unwrap().config_version, 0);
        std::fs::remove_file(control_dir.join("dns.credential")).unwrap();
        assert_eq!(
            status(
                State(state.clone()),
                Extension(parent.clone()),
                UrlPath(hid)
            )
            .await
            .unwrap()
            .0["state"],
            "needs_repair"
        );
        assert!(provision(&state, &parent, hid).await.is_ok());
        assert_eq!(
            local.intent().unwrap().unwrap().credential_id,
            repaired.credential_id
        );
        assert_eq!(client.read().await.unwrap().config_version, 0);
        assert_eq!(
            std::fs::read(local.directory.join("config.json")).unwrap(),
            config_bytes
        );
        let gateways: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM network_gateways")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(gateways, 1);
        drop(control);
        assert!(!control_dir.join("control.sock").exists());
        assert!(client.read().await.is_err());
        let _control = crate::local_control::start(&control_dir, state.clone())
            .await
            .unwrap();
        assert_eq!(client.read().await.unwrap().config_version, 0);
        // Adopt a legacy process with a separate local policy namespace and
        // durable worker identity. Only service connection files may change.
        let legacy_config = root.join("legacy-config.json");
        let mut legacy_json: Value = serde_json::from_slice(&config_bytes).unwrap();
        legacy_json["household_id"] = json!(Uuid::new_v4());
        let legacy_bytes = serde_json::to_vec(&legacy_json).unwrap();
        std::fs::write(&legacy_config, &legacy_bytes).unwrap();
        std::fs::set_permissions(&legacy_config, std::fs::Permissions::from_mode(0o400)).unwrap();
        let mut legacy_state = crate::test_support::app_state(pool.clone());
        let legacy_control = root.join("lc");
        let legacy_directory = root.join("legacy-state");
        Arc::get_mut(&mut legacy_state).unwrap().local_appliance = Some(Arc::new(
            LocalAppliance::open(
                legacy_directory.clone(),
                &legacy_control,
                Some("10.77.0.53".parse().unwrap()),
                Some(ExistingDns {
                    gateway_id: repaired.gateway_id,
                    credential_id: repaired.credential_id,
                    config_file: legacy_config.clone(),
                }),
            )
            .unwrap(),
        ));
        std::fs::write(
            legacy_directory.join("state.json"),
            b"existing worker state",
        )
        .unwrap();
        let _legacy_listener = crate::local_control::start(&legacy_control, legacy_state.clone())
            .await
            .unwrap();
        assert!(provision(&legacy_state, &stranger, hid).await.is_err());
        assert!(provision(&legacy_state, &parent, hid).await.is_ok());
        let adopted = legacy_state
            .local_appliance
            .as_ref()
            .unwrap()
            .intent()
            .unwrap()
            .unwrap();
        assert_eq!(adopted.gateway_id, repaired.gateway_id);
        assert_ne!(adopted.credential_id, repaired.credential_id);
        assert_eq!(adopted.rotated_from, Some(repaired.credential_id));
        assert_eq!(std::fs::read(&legacy_config).unwrap(), legacy_bytes);
        assert_eq!(
            std::fs::read(legacy_directory.join("state.json")).unwrap(),
            b"existing worker state"
        );
        assert!(!legacy_directory.join("config.json").exists());
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM network_gateways")
                .fetch_one(&pool)
                .await
                .unwrap(),
            1
        );
        assert!(matches!(
            client.read().await,
            Err(vantyr_network_dns::ManagementError::AuthDenied)
        ));
        let adopted_options =
            ManagementOptions::load(&legacy_directory.join("management.options.json")).unwrap();
        assert_eq!(
            ManagementClient::new(&adopted_options)
                .unwrap()
                .read()
                .await
                .unwrap()
                .config_version,
            0
        );
    }
}
