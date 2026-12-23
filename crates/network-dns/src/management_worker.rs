//! One cancellable worker-side coordinator for optional DNS management.
//!
//! Network I/O (read/report/downloads) never happens under the update mutex.
//! Every durable commit captures the CURRENT whole-bundle generation and is
//! rejected if another update won first. The canonical server Arc is owned by
//! the caller; this task keeps only a Weak reference and is joined on stop.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, Weak};

use chrono::Utc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vantyr_network_subscriptions::config::SourceMetadata;

use crate::config::{
    Config, FilterConfig, ListFormatSpec, ServiceCatalogSpec, ServiceDomainSpec, ServiceSpec,
    SubscriptionSettings, SubscriptionSourceSpec,
};
use crate::filter::{material_identity, no_remote, prepare_over, MissingContent};
use crate::management::{
    ManagementClient, ManagementError, ManagementOptions, ManagementState, MAX_RECEIPTS,
};
use crate::management_dto::{
    canonical_bytes, digest, AppliedStatusDto, ClearAckDto, DownloadState, ManagementConfig,
    RefreshAckDto, RuntimeSettingsDto, SourceStatusDto, WorkerStatusBody,
};
use crate::server::{DnsServer, ReloadError};
use crate::subscription::{same_source, StagedManaged, SubscriptionRuntime};

const MAX_RETRIES: usize = 2;

/// Worker-side management coordinator. Default OFF: only constructed when the
/// operator supplies explicit private options.
pub struct ManagementWorker {
    client: Arc<ManagementClient>,
    options: ManagementOptions,
    subscriptions: Option<Arc<SubscriptionRuntime>>,
    cancel: CancellationToken,
    task: Mutex<Option<JoinHandle<()>>>,
    /// Why the desired config is not applied. An observation, not a durable
    /// commit: a failing poll must not churn the bundle generation or rewrite
    /// applied state.
    error: Mutex<Option<String>>,
    /// In-memory cache-clear ack. Deliberately NOT persisted: persisting a
    /// receipt would bump the bundle generation, which a clear must never do.
    clear_ack: Mutex<Option<ClearAckDto>>,
    probe_results: Mutex<BTreeMap<Uuid, vantyr_network_dns_settings::DnsProbeResult>>,
    last_renewal: Mutex<Option<std::time::Instant>>,
    /// The desired config that could not be applied, if any.
    pending: Mutex<Option<PendingApply>>,
    /// Its downloads, so the next attempt does not fetch them again.
    staged: Mutex<Option<StagedManaged>>,
    /// Manual refresh tokens whose download failed. The list's own backoff
    /// decides when they are tried again.
    failed_tokens: Mutex<BTreeSet<String>>,
}

struct PendingApply {
    version: u64,
    digest: String,
    failures: u32,
    not_before: std::time::Instant,
    error: String,
}

impl PendingApply {
    /// Two quick retries for a passing conflict, then 10 s doubling to 5 min:
    /// every attempt compiles the whole filter.
    fn delay(failures: u32) -> std::time::Duration {
        let secs = match failures {
            0..=2 => 0,
            more => (10u64 << (more - 3).min(5)).min(300),
        };
        std::time::Duration::from_secs(secs)
    }
}

impl ManagementWorker {
    pub fn new(
        options: ManagementOptions,
        client: Arc<ManagementClient>,
        subscriptions: Option<Arc<SubscriptionRuntime>>,
    ) -> Self {
        Self {
            client,
            options,
            subscriptions,
            cancel: CancellationToken::new(),
            task: Mutex::new(None),
            error: Mutex::new(None),
            clear_ack: Mutex::new(None),
            probe_results: Mutex::new(BTreeMap::new()),
            last_renewal: Mutex::new(None),
            pending: Mutex::new(None),
            staged: Mutex::new(None),
            failed_tokens: Mutex::new(BTreeSet::new()),
        }
    }

    pub fn handle(&self) -> CancellationToken {
        self.cancel.clone()
    }

    pub fn start(self: &Arc<Self>, server: Weak<DnsServer>) {
        if self.task.lock().unwrap().is_some() {
            return;
        }
        let cancel = self.cancel.clone();
        let worker = Arc::clone(self);
        let task = tokio::spawn(async move {
            let mut timer = tokio::time::interval(worker.options.poll());
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = timer.tick() => {
                        if let Some(server) = server.upgrade() {
                            worker.sync_once(&server).await;
                        }
                    }
                }
            }
        });
        *self.task.lock().unwrap() = Some(task);
    }

    pub async fn shutdown(&self) {
        self.cancel.cancel();
        let task = self.task.lock().unwrap().take();
        if let Some(task) = task {
            task.abort();
            let _ = task.await;
        }
    }

    /// One bounded read -> compile -> persist -> publish -> report cycle.
    pub async fn sync_once(&self, server: &DnsServer) {
        if self.options.credential_renewal_enabled() {
            let due = {
                let mut last = self.last_renewal.lock().unwrap();
                if last.is_some_and(|last| last.elapsed() < std::time::Duration::from_secs(60)) {
                    false
                } else {
                    *last = Some(std::time::Instant::now());
                    true
                }
            };
            if due {
                if let Err(reason) = self.client.renew_credential().await {
                    tracing::warn!(%reason, "DNS service credential renewal failed");
                }
            }
        }
        // A recovered cycle must not keep an earlier transient failure alive.
        *self.error.lock().unwrap() = None;
        // Endpoint verification has separate authority and an independent
        // operator opt-in. Ordinary list management must not attempt these
        // calls with a narrow management credential or retain their 403 as
        // an apparent list-activation failure.
        if self.options.endpoint_verification_enabled() {
            self.sync_endpoint_verification(server).await;
        }

        let response = match self.client.read().await {
            Ok(response) => response,
            Err(error) => {
                self.record_error(&error.to_string());
                return;
            }
        };
        if response.config_version == 0 {
            // No desired config: there is no delivery for a status report and
            // no applied management version to invent.
            return;
        }
        let desired_digest = match response.body_sha256.as_deref() {
            Some(digest) => digest.to_owned(),
            None => {
                self.record_error("desired config has no digest");
                return;
            }
        };
        let Some(desired) = response.config.clone() else {
            // `verify_read` already rejected an incomplete or unknown shape.
            self.record_error("desired config shape is unsupported");
            return;
        };

        let applied = server.management_state();
        // Equal-version polls still reconcile missing fetchers after restart;
        // healthy fetchers keep their due/backoff state.
        if let (Some(runtime), Some(applied)) = (&self.subscriptions, &applied) {
            let specs: Vec<_> = applied.config.sources.iter().map(to_source_spec).collect();
            runtime.ensure_managed(&specs);
        }
        match admit_version(applied.as_ref(), response.config_version, &desired_digest) {
            Ok(Admission::Idempotent) => {
                // Still report observations, but never rewrite applied state.
                *self.pending.lock().unwrap() = None;
                *self.staged.lock().unwrap() = None;
            }
            Err(error) => {
                self.record_error(&error.to_string());
                // An inadmissible envelope must not mutate fetchers/cache or
                // send a status report with an unacknowledged version.
                return;
            }
            Ok(Admission::Apply) => {
                self.apply_or_wait(server, response.config_version, &desired_digest, &desired)
                    .await;
            }
        }

        {
            let mut results = self.probe_results.lock().unwrap();
            results.retain(|id, _| {
                response
                    .pending_probes
                    .iter()
                    .any(|p| p.id == *id && p.expires_at > Utc::now())
            });
        }
        for probe in response.pending_probes.iter().take(2) {
            let cached = self.probe_results.lock().unwrap().contains_key(&probe.id);
            if cached || probe.expires_at <= Utc::now() {
                continue;
            }
            let result = crate::diagnostics::run(server, probe).await;
            self.probe_results.lock().unwrap().insert(probe.id, result);
        }
        self.handle_manual_tokens(server, &desired, &response.pending_refreshes)
            .await;
        let _ = self
            .report_status(
                server,
                response.config_version,
                &desired_digest,
                &desired,
                &response.pending_cache_clear,
            )
            .await;
    }

    /// Apply, or report the last failure while waiting to retry the same
    /// desired config. A newer edit is always tried at once.
    async fn apply_or_wait(
        &self,
        server: &DnsServer,
        version: u64,
        digest_value: &str,
        desired: &ManagementConfig,
    ) {
        let failures = {
            let pending = self.pending.lock().unwrap();
            match pending
                .as_ref()
                .filter(|pending| pending.version == version && pending.digest == digest_value)
            {
                Some(pending) if std::time::Instant::now() < pending.not_before => {
                    *self.error.lock().unwrap() = Some(pending.error.clone());
                    return;
                }
                Some(pending) => pending.failures,
                None => 0,
            }
        };
        let result = self
            .apply_desired(server, version, digest_value, desired)
            .await;
        *self.pending.lock().unwrap() = match result {
            Ok(()) => {
                *self.staged.lock().unwrap() = None;
                None
            }
            Err(error) => {
                let error = redact(&error.to_string());
                *self.error.lock().unwrap() = Some(error.clone());
                let failures = failures.saturating_add(1);
                Some(PendingApply {
                    version,
                    digest: digest_value.to_owned(),
                    failures,
                    not_before: std::time::Instant::now() + PendingApply::delay(failures),
                    error,
                })
            }
        };
    }

    async fn apply_desired(
        &self,
        server: &DnsServer,
        version: u64,
        digest_value: &str,
        desired: &ManagementConfig,
    ) -> Result<(), ManagementError> {
        for attempt in 0..MAX_RETRIES {
            // Capture the generation BEFORE reading settings or awaiting any
            // network I/O. Every retry re-reads local + applied management and
            // re-prepares material; no stale byte snapshot can win.
            let basis = server.status().bundle_generation;
            let local = server.local_config();
            let applied = server.management_state();
            admit_version(applied.as_ref(), version, digest_value)?;
            // An applied managed value without its captured local baseline is
            // invalid state: never invent a default or restore the managed
            // value itself as if it were the operator's local intent.
            if let Some(state) = &applied {
                if state.config.runtime.safe_search.is_some()
                    != state.captured_local_safe_search.is_some()
                    || state
                        .config
                        .runtime
                        .device_safe_search
                        .keys()
                        .copied()
                        .collect::<BTreeSet<_>>()
                        != state
                            .captured_device_safe_search
                            .keys()
                            .copied()
                            .collect::<BTreeSet<_>>()
                {
                    return Err(ManagementError::Integrity(
                        "applied SafeSearch state is missing a captured local baseline".into(),
                    ));
                }
            }
            let previous_device_dns = applied
                .as_ref()
                .map(|s| s.captured_device_dns.clone())
                .unwrap_or_default();
            let captured_device_dns = crate::managed_devices::capture(
                &local,
                &desired.runtime.device_dns,
                &previous_device_dns,
            );
            let previous_answers = applied
                .as_ref()
                .and_then(|state| state.captured_answers.clone());
            let captured_answers = desired.runtime.answer_settings.as_ref().map(|_| {
                previous_answers
                    .clone()
                    .unwrap_or_else(|| crate::managed_answers::capture(&local))
            });
            let previous_access = applied.as_ref().and_then(|s| s.captured_access.clone());
            let captured_access = desired.runtime.access_settings.as_ref().map(|_| {
                previous_access
                    .clone()
                    .unwrap_or_else(|| crate::managed_access::AccessBaseline::capture(&local))
            });
            let previous_upstreams = applied.as_ref().and_then(|s| s.captured_upstreams.clone());
            let captured_upstreams = desired.runtime.upstream_settings.as_ref().map(|_| {
                previous_upstreams
                    .clone()
                    .unwrap_or_else(|| crate::managed_upstreams::UpstreamBaseline::capture(&local))
            });
            let previous_records = applied
                .as_ref()
                .and_then(|s| s.captured_local_records.clone());
            let captured_local_records = desired.runtime.local_records.as_ref().map(|_| {
                previous_records
                    .clone()
                    .unwrap_or_else(|| local.rewrites.clone())
            });
            let previous_baseline = applied
                .as_ref()
                .and_then(|state| state.captured_local_safe_search.clone());
            let captured_local_safe_search = desired.runtime.safe_search.as_ref().map(|_| {
                previous_baseline
                    .clone()
                    .unwrap_or_else(|| local.safe_search.clone())
            });
            // Device baselines are captured per managed key. Keys already
            // managed retain their original raw baseline; a newly managed
            // device captures the raw local override (`None` = inherit global).
            let previous_device_baselines = applied
                .as_ref()
                .map(|state| state.captured_device_safe_search.clone())
                .unwrap_or_default();
            let mut captured_device_safe_search = BTreeMap::new();
            for id in desired.runtime.device_safe_search.keys() {
                let baseline = match previous_device_baselines.get(id) {
                    Some(baseline) => baseline.clone(),
                    None => {
                        let index = local.configured_device_index(id).ok_or_else(|| {
                            ManagementError::Conflict(format!(
                                "managed SafeSearch device {id} is not an existing operator device"
                            ))
                        })?;
                        local.devices[index].safe_search.clone()
                    }
                };
                captured_device_safe_search.insert(*id, baseline);
            }
            let combined = merge_config(&local, desired)?;
            combined
                .validate("managed")
                .map_err(|error| ManagementError::Integrity(error.to_string()))?;

            let managed = desired
                .sources
                .iter()
                .map(to_source_spec)
                .collect::<Vec<_>>();
            let staged = match &self.subscriptions {
                Some(runtime) => {
                    let earlier = self.staged.lock().unwrap().take();
                    let staged = runtime
                        .stage_managed_after(&managed, earlier.as_ref())
                        .map_err(|error| ManagementError::Integrity(error.to_string()))?;
                    *self.staged.lock().unwrap() = Some(staged.clone());
                    // Due time and backoff hold here too; only an explicitly
                    // delivered manual token forces a download.
                    let missing = SubscriptionRuntime::staged_missing(&staged);
                    for error in SubscriptionRuntime::staged_refresh(&staged, &missing, false).await
                    {
                        // Shown on the list itself; the edit goes ahead.
                        tracing::warn!("DNS list download failed: {}", redact(&error));
                    }
                    Some(staged)
                }
                None => None,
            };
            let remote = |id: &str| match (&staged, &self.subscriptions) {
                (Some(staged), _) if SubscriptionRuntime::is_staged(staged, id) => {
                    SubscriptionRuntime::staged_last_good(staged, id)
                }
                (_, Some(runtime)) => runtime.last_good(id),
                _ => no_remote(id),
            };
            let active = server.active_snapshot();
            let prepared = prepare_over(
                &combined,
                local.policy_revision,
                &remote,
                active.filter_material.as_ref(),
                // Without a fetcher nothing would ever fill the gap or report it.
                match staged {
                    Some(_) => MissingContent::HoldBack,
                    None => MissingContent::Reject,
                },
            )
            .map_err(|error| ManagementError::Integrity(error.to_string()))?;
            drop(active);
            let (material, filter, held_back) = match prepared {
                Some(prepared) => (prepared.material, prepared.snapshot, prepared.held_back),
                None => (
                    crate::filter::FilterMaterial::default(),
                    crate::filter::empty_filter(),
                    BTreeMap::new(),
                ),
            };
            // Persist settings and material in ONE atomic bundle publish.
            // Only the explicitly supported runtime fields are overridden;
            // policy revision/publication time and all local operator fields
            // are carried verbatim from the current config.
            let mut candidate = local.clone();
            apply_runtime_settings(
                &mut candidate,
                &desired.runtime,
                previous_baseline.as_ref(),
                &previous_device_baselines,
            )?;
            candidate.rewrites = match &desired.runtime.local_records {
                Some(records) => records.iter().map(|r| r.to_local()).collect(),
                None => previous_records.unwrap_or_else(|| local.rewrites.clone()),
            };
            match &desired.runtime.upstream_settings {
                Some(settings) => crate::managed_upstreams::apply(&mut candidate, settings)
                    .map_err(|e| ManagementError::Integrity(e.to_string()))?,
                None => {
                    if let Some(original) = previous_upstreams {
                        original.restore(&mut candidate);
                    }
                }
            }
            if let Some(settings) = desired
                .runtime
                .answer_settings
                .as_ref()
                .or(previous_answers.as_ref())
            {
                crate::managed_answers::apply(&mut candidate, settings)
                    .map_err(|e| ManagementError::Integrity(e.to_string()))?;
            }
            match &desired.runtime.access_settings {
                Some(settings) => crate::managed_access::apply(&mut candidate, settings)
                    .map_err(|e| ManagementError::Integrity(e.to_string()))?,
                None => {
                    if let Some(original) = previous_access {
                        original.restore(&mut candidate);
                    }
                }
            }
            candidate
                .validate()
                .map_err(|e| ManagementError::Integrity(e.to_string()))?;
            crate::managed_devices::apply(
                &mut candidate,
                &desired.runtime.device_dns,
                &previous_device_dns,
            )
            .map_err(|e| ManagementError::Integrity(e.to_string()))?;
            let state = ManagementState {
                captured_device_dns,
                captured_answers,
                captured_access,
                captured_upstreams,
                captured_local_records,
                config_version: version,
                digest: digest_value.to_owned(),
                config: desired.clone(),
                filter_identity: material_identity(Some(&material)),
                receipts: Vec::new(),
                receipt_expiry: Default::default(),
                applied_at: Some(Utc::now()),
                last_error: None,
                captured_local_safe_search,
                captured_device_safe_search,
            };
            match server.commit_management_with_config(
                Some(candidate),
                Some(material),
                Some(filter),
                state,
                basis,
                Utc::now(),
            ) {
                Ok(_) => {
                    // Activation is infallible and happens ONLY after the
                    // candidate is durable, under the same generation epoch.
                    if let (Some(runtime), Some(staged)) = (&self.subscriptions, staged) {
                        runtime.activate_staged(staged, &managed);
                        runtime.set_held_back(held_back);
                    }
                    return Ok(());
                }
                Err(ReloadError::StaleBasis { .. }) if attempt + 1 < MAX_RETRIES => continue,
                Err(error) => return Err(ManagementError::Conflict(redact(&error.to_string()))),
            }
        }
        Err(ManagementError::Conflict(
            "management basis changed repeatedly".into(),
        ))
    }

    async fn handle_manual_tokens(
        &self,
        server: &DnsServer,
        desired: &ManagementConfig,
        tokens: &[crate::management_dto::PendingRefreshView],
    ) {
        let Some(runtime) = &self.subscriptions else {
            return;
        };
        let Some(state) = server.management_state() else {
            return;
        };
        let configured: BTreeSet<&str> = desired
            .sources
            .iter()
            .filter(|source| source.enabled)
            .map(|source| source.id.as_str())
            .collect();
        let mut receipts = state.receipts.clone();
        let mut next_expiry = state.receipt_expiry.clone();
        let mut changed = false;
        let mut failed = {
            let delivered: BTreeSet<String> = tokens.iter().map(token_key).collect();
            let mut failed = self.failed_tokens.lock().unwrap();
            failed.retain(|key| delivered.contains(key));
            failed.clone()
        };
        for token in tokens {
            if token.config_version != state.config_version
                || !configured.contains(token.source_id.as_str())
                || token.expires_at <= Utc::now()
            {
                continue;
            }
            if receipts.iter().any(|receipt| {
                receipt.source_id == token.source_id
                    && receipt.refresh_seq == token.refresh_seq
                    && receipt.config_version == token.config_version
            }) {
                continue;
            }
            let key = token_key(token);
            if failed.contains(&key) && !runtime.is_due(&token.source_id) {
                continue;
            }
            let failures = runtime
                .refresh_only(std::slice::from_ref(&token.source_id), true)
                .await;
            if !failures.is_empty() {
                // Shown on the list itself, not as a failed configuration.
                tracing::warn!("DNS list refresh failed: {}", redact(&failures.join("; ")));
                failed.insert(key);
                continue;
            }
            failed.remove(&key);
            // A newer sequence supersedes older receipts for the same source
            // and config version; stale acknowledgements are never resent.
            receipts.retain(|receipt| {
                !(receipt.source_id == token.source_id
                    && receipt.config_version == token.config_version
                    && receipt.refresh_seq < token.refresh_seq)
            });
            receipts.push(RefreshAckDto {
                source_id: token.source_id.clone(),
                refresh_seq: token.refresh_seq,
                config_version: token.config_version,
            });
            if receipts.len() > MAX_RECEIPTS {
                let dropped = receipts.remove(0);
                next_expiry.remove(&crate::management::receipt_key(
                    &dropped.source_id,
                    dropped.refresh_seq,
                    dropped.config_version,
                ));
            }
            next_expiry.insert(
                crate::management::receipt_key(
                    &token.source_id,
                    token.refresh_seq,
                    token.config_version,
                ),
                token.expires_at,
            );
            changed = true;
        }
        *self.failed_tokens.lock().unwrap() = failed;
        if !changed {
            return;
        }
        let mut next = state;
        next.receipts = receipts;
        next.receipt_expiry = next_expiry;
        next.last_error = None;
        let basis = server.status().bundle_generation;
        if let Err(error) = server.commit_management(None, None, next, basis, Utc::now()) {
            // The token stays unacknowledged and is delivered again.
            tracing::warn!("DNS list refresh receipt was not saved: {error}");
        }
    }

    fn record_error(&self, detail: &str) {
        *self.error.lock().unwrap() = Some(redact(detail));
    }

    /// Report this process's ACTUAL bound listeners and pull at most eight
    /// one-delivery challenges into the single in-memory registry. Both calls
    /// reuse the existing authenticated client; neither changes OS/controller
    /// configuration, claims reachability, or persists a secret.
    async fn sync_endpoint_verification(&self, server: &DnsServer) {
        if let Err(error) = server.report_endpoints(&self.client, Utc::now()).await {
            tracing::warn!("DNS endpoint report failed: {error}");
            return;
        }
        if let Err(error) = server.install_challenges(&self.client).await {
            tracing::warn!("DNS endpoint challenge pull failed: {error}");
        }
    }

    async fn report_status(
        &self,
        server: &DnsServer,
        desired_version: u64,
        desired_digest: &str,
        desired: &ManagementConfig,
        clear_tokens: &[crate::management_dto::PendingCacheClearView],
    ) -> Result<(), ManagementError> {
        let active = server.active_snapshot();
        let state = active.management.clone();
        let status = server.status();
        let (all_sources, runtime_error) = match &self.subscriptions {
            Some(runtime) => {
                let (sources, applied) = runtime.status_over(active.filter_material.as_ref());
                (sources, applied.last_error)
            }
            None => (Vec::new(), None),
        };
        let scoped_ids: BTreeSet<&str> = desired
            .sources
            .iter()
            .take(crate::management::MAX_RECEIPTS)
            .map(|source| source.id.as_str())
            .collect();
        let applied_this_version = state
            .as_ref()
            .is_some_and(|applied| applied.config_version == desired_version);
        // Sources whose content the applied config and the desired one share.
        let unchanged: BTreeSet<&str> = desired
            .sources
            .iter()
            .filter(|source| {
                state.as_ref().is_some_and(|applied| {
                    applied
                        .config
                        .sources
                        .iter()
                        .any(|old| same_source(&to_source_spec(old), &to_source_spec(source)))
                })
            })
            .map(|source| source.id.as_str())
            .collect();
        // Execute at most one delivered clear per token, only against the
        // currently applied config. This is a real clear of the live cache;
        // it never persists a receipt or bumps a generation, and an exact ack
        // replay is idempotent on the server. No entries count is invented.
        let clear_ack = {
            let mut ack = self.clear_ack.lock().unwrap();
            let now = Utc::now();
            for token in clear_tokens {
                if !applied_this_version
                    || token.config_version != desired_version
                    || token.expires_at <= now
                {
                    continue;
                }
                if ack.as_ref().is_some_and(|accepted| {
                    accepted.clear_seq == token.clear_seq
                        && accepted.config_version == token.config_version
                }) {
                    continue;
                }
                server.clear_cache();
                *ack = Some(ClearAckDto {
                    clear_seq: token.clear_seq,
                    config_version: token.config_version,
                    cleared_at: Utc::now(),
                });
            }
            // Emit a cached ack ONLY while it still belongs to a token that is
            // delivered right now, unexpired, and whose config version is the
            // one actually applied. After a new clear cycle the server deletes
            // the old delivery/ack cascade; resending a cached ack from that
            // retired cycle is rejected with 409, which rolls back the whole
            // status report on every poll until apply succeeds or the worker
            // restarts. Scoping emission to the live token keeps the clear a
            // real one-shot action, preserves exact-replay idempotence and
            // lets a lost report be retried while its token is still live.
            ack.as_ref()
                .filter(|accepted| {
                    applied_this_version
                        && accepted.config_version == desired_version
                        && clear_tokens.iter().any(|token| {
                            token.clear_seq == accepted.clear_seq
                                && token.config_version == accepted.config_version
                                && token.expires_at > now
                        })
                })
                .cloned()
        };
        let sources = all_sources
            .into_iter()
            .filter(|source| scoped_ids.contains(source.id.as_str()))
            .take(crate::management::MAX_RECEIPTS)
            .map(|source| {
                if !unchanged.contains(source.id.as_str()) {
                    // The active cache belongs to an older applied URL. Never
                    // attribute it to the newer desired config, and do not call
                    // the pending config a problem of this list.
                    return SourceStatusDto {
                        id: source.id,
                        download: DownloadState::NeverFetched,
                        checked_at: None,
                        fetched_at: None,
                        content_changed_at: None,
                        next_due_at: None,
                        stale: true,
                        failure_count: 0,
                        cooldown_until: None,
                        last_error: None,
                        bytes: 0,
                        rule_count: None,
                        downloaded_sha256: None,
                    };
                }
                SourceStatusDto {
                    id: source.id,
                    download: source
                        .download
                        .parse::<DownloadState>()
                        .unwrap_or(DownloadState::Unavailable),
                    checked_at: source.checked_at,
                    fetched_at: source.fetched_at,
                    content_changed_at: source.content_changed_at,
                    next_due_at: source.next_due_at,
                    stale: source.stale,
                    failure_count: source.failure_count,
                    cooldown_until: source.cooldown_until,
                    last_error: source.last_error.map(|value| redact(&value)),
                    bytes: source.bytes,
                    rule_count: source.rule_count,
                    downloaded_sha256: source.content_version,
                }
            })
            .collect();
        let applied = state.as_ref().map(|state| AppliedStatusDto {
            config_version: state.config_version,
            generation: status.bundle_generation,
            filter_generation: status.filter_generation,
            filter_identity: status.filter_identity.clone(),
            applied_at: state.applied_at,
            // Only "the configuration, or newer list content, could not be
            // applied". A download problem is on the list itself.
            last_error: self
                .error
                .lock()
                .unwrap()
                .clone()
                .or_else(|| runtime_error.as_deref().map(redact)),
        });
        let body = WorkerStatusBody {
            audience: crate::controller::CONTROLLER_AUDIENCE.to_owned(),
            command: crate::management::COMMAND_STATUS.to_owned(),
            household_id: self.options.household_id,
            gateway_id: self.options.gateway_id,
            kind: "dns".to_owned(),
            report_id: uuid::Uuid::new_v4(),
            config_version: desired_version,
            body_sha256: desired_digest.to_owned(),
            reported_at: Utc::now(),
            applied,
            sources,
            refresh_ack: state
                .as_ref()
                .map(|state| {
                    let now = Utc::now();
                    state
                        .receipts
                        .iter()
                        .filter(|ack| ack.config_version == state.config_version)
                        .filter(|ack| {
                            state
                                .receipt_expiry
                                .get(&crate::management::receipt_key(
                                    &ack.source_id,
                                    ack.refresh_seq,
                                    ack.config_version,
                                ))
                                .is_some_and(|expiry| *expiry > now)
                        })
                        .take(crate::management::MAX_RECEIPTS)
                        .cloned()
                        .collect()
                })
                .unwrap_or_default(),
            clear_ack: clear_ack.into_iter().collect(),
            probe_results: self
                .probe_results
                .lock()
                .unwrap()
                .values()
                .take(2)
                .cloned()
                .collect(),
        };
        self.client.report(&body).await
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Admission {
    Apply,
    Idempotent,
}

/// Strict management-version admission, checked at read time and again under
/// the update lock by `commit_management`.
fn admit_version(
    applied: Option<&crate::management::ManagementState>,
    version: u64,
    digest_value: &str,
) -> Result<Admission, ManagementError> {
    let Some(applied) = applied else {
        return Ok(Admission::Apply);
    };
    if version < applied.config_version {
        return Err(ManagementError::Conflict(format!(
            "management version {version} is older than applied {}",
            applied.config_version
        )));
    }
    if version == applied.config_version {
        if applied.digest != digest_value {
            return Err(ManagementError::Conflict(
                "same management version has a different digest".to_owned(),
            ));
        }
        return Ok(Admission::Idempotent);
    }
    Ok(Admission::Apply)
}

fn token_key(token: &crate::management_dto::PendingRefreshView) -> String {
    crate::management::receipt_key(&token.source_id, token.refresh_seq, token.config_version)
}

/// Redact untrusted detail before it can be reported or persisted.
pub(crate) fn redact(detail: &str) -> String {
    let mut out = String::new();
    let mut skip = false;
    for word in detail.split_whitespace() {
        if word.contains("://") || word.starts_with("Bearer") || word.contains("token=") {
            skip = true;
            continue;
        }
        if skip {
            skip = false;
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        if out.len() > 200 {
            out.truncate(200);
            break;
        }
    }
    if out.is_empty() {
        "management operation failed".to_owned()
    } else {
        out
    }
}

pub(crate) fn to_source_spec(
    source: &crate::management_dto::SubscriptionSourceDto,
) -> SubscriptionSourceSpec {
    SubscriptionSourceSpec {
        id: source.id.clone(),
        url: source.url.clone(),
        format: match source.format {
            crate::management_dto::ListFormatDto::Hosts => ListFormatSpec::Hosts,
            crate::management_dto::ListFormatDto::Abp => ListFormatSpec::Abp,
        },
        enabled: source.enabled,
        interval_secs: source.interval_secs,
        max_stale_secs: source.max_stale_secs,
        metadata: SourceMetadata {
            title: source.metadata.title.clone(),
            publisher: source.metadata.publisher.clone(),
            license: source.metadata.license.clone(),
        },
    }
}

/// Overlay ONLY the server-manageable runtime fields onto a candidate config.
/// Every local operator field (bind, upstream, trust, hosts file, bogus-NXDOMAIN
/// IPs, device identity/profile/source selection and paths) is left untouched,
/// and the result is fully revalidated before it can be persisted.
pub(crate) fn apply_runtime_settings(
    config: &mut Config,
    settings: &RuntimeSettingsDto,
    captured_baseline: Option<&crate::config::SafeSearchConfig>,
    device_baselines: &BTreeMap<Uuid, Option<crate::config::SafeSearchConfig>>,
) -> Result<(), ManagementError> {
    config.cache.dnssec = settings.cache.dnssec;
    config.cache.enabled = settings.cache.enabled;
    config.cache.max_entries = settings.cache.max_entries;
    config.cache.positive_min_ttl_secs = settings.cache.positive_min_ttl_secs;
    config.cache.positive_max_ttl_secs = settings.cache.positive_max_ttl_secs;
    config.cache.negative_min_ttl_secs = settings.cache.negative_min_ttl_secs;
    config.cache.negative_max_ttl_secs = settings.cache.negative_max_ttl_secs;
    config.deny = match &settings.deny {
        crate::management_dto::DenySettingsDto::Nxdomain => crate::config::DenyConfig::Nxdomain,
        crate::management_dto::DenySettingsDto::Refused => crate::config::DenyConfig::Refused,
        crate::management_dto::DenySettingsDto::Sinkhole {
            ipv4,
            ipv6,
            ttl_secs,
        } => crate::config::DenyConfig::Sinkhole {
            ipv4: ipv4.clone(),
            ipv6: ipv6.clone(),
            ttl: *ttl_secs,
        },
    };
    // The GLOBAL config.safe_search maps independently of per-device entries.
    // `Some` replaces the whole provider policy; `None` restores the captured
    // operator-local baseline when one exists, otherwise the incoming local
    // value is kept as-is.
    match &settings.safe_search {
        Some(managed) => config.safe_search = managed.to_local(),
        None => {
            if let Some(baseline) = captured_baseline {
                config.safe_search = baseline.clone();
            }
        }
    }
    // Resolve every managed target before mutating any device. A single
    // missing local target rejects the whole candidate, so the previous
    // last-known-good bundle stays authoritative and unchanged.
    for id in settings.device_safe_search.keys() {
        if config.configured_device_index(id).is_none() {
            return Err(ManagementError::Conflict(format!(
                "managed SafeSearch device {id} is not an existing operator device"
            )));
        }
    }
    for (id, managed) in &settings.device_safe_search {
        let index = config
            .configured_device_index(id)
            .expect("targets resolved above");
        config.devices[index].safe_search = Some(managed.to_local());
    }
    // Narrowing or clearing the map restores only the affected devices' own
    // captured baselines (`None` = drop the override and inherit global).
    for (id, baseline) in device_baselines {
        if !settings.device_safe_search.contains_key(id) {
            if let Some(index) = config.configured_device_index(id) {
                config.devices[index].safe_search = baseline.clone();
            }
        }
    }
    config
        .validate()
        .map_err(|error| ManagementError::Integrity(error.to_string()))
}

/// Merge remote sources/catalog into the CURRENT local settings. Local paths,
/// trust, upstreams, device mapping and local file lists are never changed;
/// id collisions with local data are rejected rather than replaced.
pub(crate) fn merge_config(
    local: &Config,
    desired: &ManagementConfig,
) -> Result<FilterConfig, ManagementError> {
    let mut combined = local.filter.clone();
    if let Some(rules) = desired
        .runtime
        .custom_rules
        .as_ref()
        .filter(|rules| !rules.trim().is_empty())
    {
        if combined
            .enabled_source_ids()
            .iter()
            .any(|id| id == "managed-custom-rules")
        {
            return Err(ManagementError::Conflict(
                "Custom rule id collides with a local source".into(),
            ));
        }
        combined
            .inline_rules
            .insert("managed-custom-rules".into(), rules.clone());
    }
    let local_ids: BTreeSet<&str> = combined
        .sources
        .iter()
        .map(|source| source.id.as_str())
        .chain(
            combined
                .subscriptions
                .iter()
                .flat_map(|settings| settings.sources.iter())
                .map(|source| source.id.as_str()),
        )
        .collect();
    for source in &desired.sources {
        if local_ids.contains(source.id.as_str()) {
            return Err(ManagementError::Conflict(format!(
                "remote source {} collides with a local source",
                source.id
            )));
        }
    }
    if !desired.sources.is_empty() {
        let settings = combined
            .subscriptions
            .get_or_insert_with(|| SubscriptionSettings {
                cache_path: local
                    .filter
                    .subscriptions
                    .as_ref()
                    .map(|settings| settings.cache_path.clone())
                    .unwrap_or_else(|| ".".to_owned()),
                trusted_ca_pem: None,
                sources: Vec::new(),
            });
        for source in &desired.sources {
            settings.sources.push(to_source_spec(source));
        }
    }
    if let Some(catalog) = &desired.catalog {
        let merged = combined.catalog.get_or_insert_with(|| ServiceCatalogSpec {
            version: catalog.version.clone(),
            services: Vec::new(),
        });
        let local_service_ids: BTreeSet<String> = merged
            .services
            .iter()
            .map(|service| service.id.clone())
            .collect();
        for service in &catalog.services {
            if local_service_ids.contains(&service.id) {
                return Err(ManagementError::Conflict(format!(
                    "remote service {} collides with a local service",
                    service.id
                )));
            }
            merged.services.push(ServiceSpec {
                id: service.id.clone(),
                label: service.label.clone(),
                version: service.version.clone(),
                domains: service
                    .domains
                    .iter()
                    .map(|domain| match domain {
                        crate::management_dto::ServiceDomainDto::Exact { value } => {
                            ServiceDomainSpec::Exact {
                                value: value.clone(),
                            }
                        }
                        crate::management_dto::ServiceDomainDto::Suffix { value } => {
                            ServiceDomainSpec::Suffix {
                                value: value.clone(),
                            }
                        }
                    })
                    .collect(),
                source: service.source.clone(),
                evidence: service.evidence.clone(),
            });
        }
    }
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for id in desired.selected_services.iter().cloned() {
        if seen.insert(id.clone()) {
            combined.selected_services.push(id);
        }
    }
    Ok(combined)
}

/// Digest used by the golden wire fixture (same function as the read path).
pub fn config_digest(config: &ManagementConfig) -> String {
    digest(&canonical_bytes(config).expect("config serializes"))
}
