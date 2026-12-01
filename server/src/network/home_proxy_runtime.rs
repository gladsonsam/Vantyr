//! One app-owned home proxy. No router changes, phone installation or person
//! evidence are implied by a listener being available.
use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Weak,
    },
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use parking_lot::{Mutex, RwLock};
use serde::Serialize;
use time::OffsetDateTime;
use tokio::{sync::oneshot, task::JoinHandle};
use uuid::Uuid;
use vantyr_network_proxy::{
    AuthoritySnapshot, AuthoritySnapshotSource, NoEvidenceVerifier, ProxyServer,
};

use super::{
    home_proxy_activity,
    home_proxy_pki::HomeCertificates,
    home_proxy_state::{self, Transport},
};
use crate::state::AppState;

#[derive(Clone, Debug)]
pub struct Options {
    pub directory: PathBuf,
    pub endpoint: SocketAddr,
    pub bind_address: std::net::IpAddr,
    pub dns_server: SocketAddr,
    pub dns_worker: String,
}

impl Options {
    pub fn validate(&self, dns_directory: &std::path::Path) -> Result<()> {
        ensure!(
            self.directory.is_absolute()
                && !self
                    .directory
                    .components()
                    .any(|part| matches!(part, std::path::Component::ParentDir)),
            "Invalid private web-protection directory"
        );
        ensure!(
            !self.directory.starts_with(dns_directory)
                && !dns_directory.starts_with(&self.directory),
            "Web-protection keys must be separate from DNS-shared storage"
        );
        ensure!(
            !self.endpoint.ip().is_unspecified()
                && !self.endpoint.ip().is_multicast()
                && self.endpoint.port() >= 1024,
            "Web protection needs a concrete unprivileged endpoint"
        );
        ensure!(
            !self.bind_address.is_multicast()
                && (!self.bind_address.is_unspecified()
                    || self.bind_address.is_ipv4() == self.endpoint.is_ipv4()),
            "Web protection needs a compatible unicast or explicit container bind"
        );
        ensure!(
            !self.dns_server.ip().is_unspecified()
                && !self.dns_server.ip().is_multicast()
                && self.dns_server.port() != 0
                && self.dns_server != self.endpoint,
            "Web protection needs a distinct DNS endpoint"
        );
        ensure!(
            self.dns_server != SocketAddr::new(self.bind_address, self.endpoint.port()),
            "Web protection cannot use its own listener as DNS"
        );
        ensure!(
            !self.dns_worker.is_empty() && self.dns_worker.len() <= 128,
            "Web protection needs its configured DNS worker identity"
        );
        Ok(())
    }

    fn transport(&self) -> Transport {
        Transport {
            bind: vantyr_network_proxy::BindConfig {
                address: self.bind_address.to_string(),
                port: self.endpoint.port(),
                allow_non_loopback: !self.bind_address.is_loopback(),
                allow_wildcard: self.bind_address.is_unspecified(),
            },
            tls: Some(vantyr_network_proxy::ingress_tls::ListenerTlsConfig {
                certificate_file: self
                    .directory
                    .join("listener.cert.pem")
                    .to_string_lossy()
                    .into_owned(),
                private_key_file: self
                    .directory
                    .join("listener.key.pem")
                    .to_string_lossy()
                    .into_owned(),
                handshake_timeout_secs: 10,
            }),
            dns_server: self.dns_server,
        }
    }
}

#[derive(Clone, Serialize)]
pub(crate) struct Status {
    pub phase: &'static str,
    pub checked_at: Option<DateTime<Utc>>,
    pub endpoint: Option<SocketAddr>,
    pub coverage: &'static str,
    pub activity: home_proxy_activity::Status,
}

struct Current {
    home: Option<Uuid>,
    configured_endpoint: Option<SocketAddr>,
    status: Status,
    public_certificate: Option<vantyr_network_pki::CaMetadata>,
    public_certificate_der: Option<Vec<u8>>,
    dns_server: Option<SocketAddr>,
    observations: Option<vantyr_network_proxy::observations::ProxyObservations>,
}

pub(crate) struct Shared {
    wifi_owners: AtomicUsize,
    current: Mutex<Current>,
    authority: RwLock<Option<AuthoritySnapshot>>,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            current: Mutex::new(Current {
                home: None,
                configured_endpoint: None,
                public_certificate: None,
                public_certificate_der: None,
                dns_server: None,
                observations: None,
                status: Status {
                    phase: "unavailable",
                    checked_at: None,
                    endpoint: None,
                    coverage: "unverified",
                    activity: Default::default(),
                },
            }),
            authority: RwLock::new(None),
            wifi_owners: AtomicUsize::new(0),
        }
    }
}

impl Shared {
    // Configuration for a parent-owned network review; not listener/traffic proof.
    pub(super) fn planning_endpoint(&self) -> Option<SocketAddr> {
        self.current.lock().configured_endpoint
    }
    pub(super) fn wifi_cleanup_running(&self) -> bool {
        self.wifi_owners.load(Ordering::Acquire) > 0
    }

    pub(super) fn can_setup(&self, home: Uuid) -> bool {
        let current = self.current.lock();
        current.home == Some(home)
            && matches!(
                current.status.phase,
                "not_enabled" | "preparing" | "listening"
            )
    }

    pub(super) fn connection_for(
        &self,
        home: Uuid,
        device: Uuid,
        credential: &vantyr_network_proxy::PresentedCredential,
    ) -> crate::error::ApiResult<Connection> {
        use crate::error::ApiError;
        let unavailable = || ApiError::conflict("The device connection is not ready yet");
        let current = self.current.lock();
        if current.home != Some(home)
            || current.status.phase != "listening"
            || current
                .status
                .checked_at
                .is_none_or(|at| Utc::now().signed_duration_since(at).num_seconds() > 15)
        {
            return Err(unavailable());
        }
        let authority = self
            .authority
            .read()
            .clone()
            .filter(|snapshot| snapshot.fresh())
            .ok_or_else(unavailable)?;
        authority
            .credentials
            .verify(
                credential,
                &vantyr_network_proxy::CredentialScope {
                    household_id: home,
                    allowed_devices: &std::collections::BTreeSet::from([device]),
                    command: vantyr_network_proxy::COMMAND_PROXY_HTTP,
                },
                Utc::now(),
            )
            .map_err(|_| unavailable())?;
        let events = current
            .observations
            .as_ref()
            .ok_or_else(unavailable)?
            .snapshot(Utc::now());
        let matching = events.events.iter().filter(|event| {
            event.household_id == home
                && event.device_id == device
                && event.credential_id == credential.id
        });
        Ok(Connection {
            endpoint: current.status.endpoint.ok_or_else(unavailable)?,
            dns_server: current.dns_server.ok_or_else(unavailable)?,
            certificate: current.public_certificate.clone().ok_or_else(unavailable)?,
            certificate_der: current
                .public_certificate_der
                .clone()
                .ok_or_else(unavailable)?,
            last_proxy_at: matching.clone().map(|event| event.at).max(),
            last_inspected_at: matching
                .filter(|event| {
                    event.visibility
                        == vantyr_network_proxy::observations::HttpVisibility::InspectedHttps
                })
                .map(|event| event.at)
                .max(),
        })
    }
    pub(crate) fn status_for(&self, home: Uuid) -> Status {
        let current = self.current.lock();
        if current.home != Some(home) {
            return Status {
                phase: "unavailable",
                checked_at: None,
                endpoint: None,
                coverage: "unverified",
                activity: Default::default(),
            };
        }
        let mut status = current.status.clone();
        if status.phase == "listening"
            && status
                .checked_at
                .is_some_and(|at| Utc::now().signed_duration_since(at).num_seconds() > 15)
        {
            status.phase = "needs_attention";
            status.endpoint = None;
        }
        status
    }

    fn phase(&self, home: Option<Uuid>, phase: &'static str, endpoint: Option<SocketAddr>) {
        let mut current = self.current.lock();
        let activity = if current.home == home {
            current.status.activity.clone()
        } else {
            Default::default()
        };
        if current.home != home {
            current.public_certificate = None;
            current.public_certificate_der = None;
            current.dns_server = None;
        }
        if endpoint.is_none() {
            current.observations = None;
        }
        current.home = home;
        current.status = Status {
            phase,
            checked_at: Some(Utc::now()),
            endpoint,
            coverage: "unverified",
            activity,
        };
    }
}

pub(super) struct Connection {
    pub endpoint: SocketAddr,
    pub dns_server: SocketAddr,
    pub certificate: vantyr_network_pki::CaMetadata,
    pub certificate_der: Vec<u8>,
    pub last_proxy_at: Option<DateTime<Utc>>,
    pub last_inspected_at: Option<DateTime<Utc>>,
}

pub struct Handle {
    stop: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}
impl Handle {
    pub async fn stop(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        // The task remains owned by Tokio until it stops its generation. Never
        // abort the retained proxy cleanup by dropping an HTTP/server facade.
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

struct Owner {
    shared: Arc<Shared>,
    options: Options,
    certificates: Option<(Uuid, HomeCertificates)>,
    proxy: Option<ProxyServer>,
    fingerprint: Option<[u8; 32]>,
    renew_leaf_at: Option<OffsetDateTime>,
    activity: Option<home_proxy_activity::Reporter>,
}

impl Owner {
    async fn stop_generation(&mut self) -> bool {
        if let (Some(activity), Some(proxy)) = (self.activity.as_mut(), self.proxy.as_ref()) {
            activity.collect(&proxy.observations());
        }
        let home = self.shared.current.lock().home;
        self.shared.phase(home, "stopping", None);
        *self.shared.authority.write() = None;
        self.fingerprint = None;
        if let Some(proxy) = self.proxy.as_mut() {
            if !proxy.stop_and_confirm(Duration::from_secs(2)).await {
                return false;
            }
        }
        self.proxy = None;
        true
    }

    async fn flush_activity(&mut self, state: &AppState) {
        let Some(activity) = self.activity.as_mut() else {
            return;
        };
        if let Some(proxy) = self.proxy.as_ref() {
            activity.collect(&proxy.observations());
        }
        if tokio::time::timeout(Duration::from_secs(3), activity.flush(&state.db))
            .await
            .is_err()
        {
            activity.timed_out();
        }
        let mut current = self.shared.current.lock();
        if current.home == Some(activity.home()) {
            current.status.activity = activity.status();
        }
    }

    async fn refresh(&mut self, state: &AppState) -> Result<()> {
        let appliance = state
            .local_appliance
            .as_ref()
            .context("Home DNS is not configured")?
            .clone();
        let home = appliance
            .proxy_home()?
            .context("Home DNS is not connected")?;
        let worker = self.options.dns_worker.clone();
        let source = tokio::task::spawn_blocking(move || appliance.proxy_source(home, &worker))
            .await
            .context("Reading accepted DNS settings stopped")?
            .map_err(|_| anyhow::anyhow!("Accepted DNS settings are unavailable"))?;
        let prepared = tokio::time::timeout(
            Duration::from_secs(4),
            home_proxy_state::prepare(&state.db, home, &source, &self.options.transport()),
        )
        .await
        .context("Home authorization refresh timed out")?
        .map_err(|_| anyhow::anyhow!("Home web settings need attention"))?;
        let Some(mut prepared) = prepared else {
            ensure!(
                self.stop_generation().await,
                "Previous connections are still closing"
            );
            self.shared.phase(Some(home), "not_enabled", None);
            return Ok(());
        };
        if self.certificates.as_ref().map(|(id, _)| *id) != Some(home) {
            ensure!(
                self.stop_generation().await,
                "Previous connections are still closing"
            );
            self.certificates = None;
            self.activity = None;
            self.shared.phase(Some(home), "preparing", None);
            let directory = self.options.directory.clone();
            let certificates =
                tokio::task::spawn_blocking(move || HomeCertificates::open(&directory, home))
                    .await
                    .context("Preparing certificate storage stopped")??;
            self.activity = Some(home_proxy_activity::Reporter::open(&certificates)?);
            {
                let mut current = self.shared.current.lock();
                current.public_certificate = Some(certificates.public_metadata());
                current.public_certificate_der = Some(certificates.public_der());
            }
            self.certificates = Some((home, certificates));
            // Vault work may be slow on first initialization. Discard this
            // authority and reread all settings/credentials on the next tick.
            return Ok(());
        }
        let now = OffsetDateTime::now_utc();
        let renew = self.renew_leaf_at.is_none_or(|at| now >= at);
        if self.fingerprint != Some(prepared.fingerprint) || renew || self.proxy.is_none() {
            ensure!(
                self.stop_generation().await,
                "Previous connections are still closing"
            );
            self.shared.phase(Some(home), "preparing", None);
            let certificates = &mut self.certificates.as_mut().expect("home certificates").1;
            if renew {
                prepared.config.transport_tls = Some(
                    certificates.listener_config(&self.options.endpoint.ip().to_string(), now)?,
                );
                let root_expiry = OffsetDateTime::parse(
                    &certificates.public_metadata().not_after,
                    &time::format_description::well_known::Rfc3339,
                )?;
                self.renew_leaf_at = Some(
                    (now + time::Duration::hours(12))
                        .min(root_expiry - time::Duration::minutes(10)),
                );
            }
            prepared.config.inspection = certificates.inspection_config(
                prepared
                    .config
                    .devices
                    .iter()
                    .map(|device| device.id.clone())
                    .collect(),
            );
            prepared.config.validate()?;
            *self.shared.authority.write() = Some(prepared.authority);
            let source: AuthoritySnapshotSource = {
                let shared = self.shared.clone();
                Arc::new(move || shared.authority.read().clone())
            };
            let proxy = ProxyServer::start_with_session_auth_filter_and_signer(
                prepared.config,
                source,
                Arc::new(NoEvidenceVerifier),
                prepared.filter,
                certificates.signer(),
            )
            .await?;
            {
                let mut current = self.shared.current.lock();
                current.dns_server = Some(self.options.dns_server);
                current.observations = Some(proxy.observations());
            }
            self.proxy = Some(proxy);
            self.fingerprint = Some(prepared.fingerprint);
        } else {
            *self.shared.authority.write() = Some(prepared.authority);
        }
        self.shared
            .phase(Some(home), "listening", Some(self.options.endpoint));
        Ok(())
    }
}

// Retain the public wrapper for installations/tests with web protection.
#[cfg(test)]
pub fn start(state: Weak<AppState>, shared: Arc<Shared>, options: Options) -> Handle {
    start_optional(state, shared, Some(options))
}
struct WifiOwner(Arc<Shared>);
impl Drop for WifiOwner {
    fn drop(&mut self) {
        self.0.wifi_owners.fetch_sub(1, Ordering::AcqRel);
    }
}
struct Sweep(Option<JoinHandle<crate::error::ApiResult<Option<Uuid>>>>);
impl Drop for Sweep {
    fn drop(&mut self) {
        if let Some(task) = self.0.take() {
            task.abort();
        }
    }
}
/// One existing lifecycle owns both optional proxy refresh and family Wi-Fi
/// removal. Slow controller I/O runs in one bounded, cancellable sweep.
pub fn start_optional(
    state: Weak<AppState>,
    shared: Arc<Shared>,
    options: Option<Options>,
) -> Handle {
    shared.current.lock().configured_endpoint = options.as_ref().map(|o| o.endpoint);
    let (stop, mut stopping) = oneshot::channel();
    let task = tokio::spawn(async move {
        shared.wifi_owners.fetch_add(1, Ordering::AcqRel);
        let _live = WifiOwner(shared.clone());
        let mut owner = options.map(|options| Owner {
            shared,
            options,
            certificates: None,
            proxy: None,
            fingerprint: None,
            renew_leaf_at: None,
            activity: None,
        });
        let mut sweep = Sweep(None);
        let mut cursor = None;
        let mut interval = tokio::time::interval(Duration::from_secs(5));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut reported_failure = false;
        loop {
            tokio::select! {_=&mut stopping=>break,_=interval.tick()=>{}}
            let Some(app) = state.upgrade() else {
                break;
            };
            if sweep.0.as_ref().is_some_and(|job| job.is_finished()) {
                match sweep.0.take().expect("finished sweep").await {
                    Ok(Ok(next)) => cursor = next,
                    _ => {
                        cursor = None;
                        tracing::warn!("Family Wi-Fi removal needs attention");
                    }
                }
            }
            if sweep.0.is_none() {
                let app = app.clone();
                sweep.0 = Some(tokio::spawn(async move {
                    super::family_wifi_access::cleanup_batch(&app, cursor).await
                }));
            }
            if let Some(owner) = owner.as_mut() {
                if owner.refresh(&app).await.is_err() {
                    let _ = owner.stop_generation().await;
                    let home = owner.shared.current.lock().home;
                    owner.shared.phase(home, "needs_attention", None);
                    if !reported_failure {
                        tracing::warn!("Home web-protection setup needs attention");
                    }
                    reported_failure = true;
                } else {
                    reported_failure = false;
                }
                owner.flush_activity(&app).await;
            }
        }
        if let Some(job) = sweep.0.take() {
            job.abort();
            let _ = job.await;
        }
        if let Some(owner) = owner.as_mut() {
            let confirmed = owner.stop_generation().await;
            if let Some(app) = state.upgrade() {
                owner.flush_activity(&app).await;
            }
            let home = owner.shared.current.lock().home;
            owner.shared.phase(
                home,
                if confirmed {
                    "stopped"
                } else {
                    "needs_attention"
                },
                None,
            );
        }
    });
    Handle {
        stop: Some(stop),
        task: Some(task),
    }
}
