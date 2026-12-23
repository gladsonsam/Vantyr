//! Vantyr server: Axum HTTP API, static dashboard, `WebSockets` for agents and viewers, `PostgreSQL`.
//!
//! Configuration is via environment variables; see `.env.example` in the repository root and the wiki (Configuration + Environment template).

mod agent_ws;
mod agents;
mod app;
mod auth;
mod config;
mod control;
mod db;
mod error;
mod http;
mod integration;
mod local_control;
mod network;
mod notify;
mod platform;
mod policy;
mod recall;
mod scripts;
mod state;
#[cfg(test)]
mod test_support;
mod viewer;
mod web_activity;

use std::io::{stderr, IsTerminal};
use std::net::SocketAddr;
use std::sync::Arc;

use axum::serve::ListenerExt;
use config::{LogConfig, ServerConfig};
use tracing::{info, warn};
use tracing_subscriber::{fmt, EnvFilter};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    if recall::encryption::command(&std::env::args().skip(1).collect::<Vec<_>>())? {
        return Ok(());
    }
    let log_cfg = LogConfig::from_env();
    if log_cfg.json {
        fmt()
            .json()
            .with_env_filter(
                EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
            )
            .with_target(false)
            .init();
    } else {
        let ansi = !log_cfg.no_color && (stderr().is_terminal() || log_cfg.force_color);
        fmt()
            .with_env_filter(
                EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
            )
            .with_target(false)
            .compact()
            .with_ansi(ansi)
            .init();
    }

    if std::env::args().nth(1).as_deref() == Some("--home-entry") {
        anyhow::ensure!(
            std::env::args().len() == 2,
            "--home-entry accepts no other arguments"
        );
        return network::home_entry::run_from_env().await;
    }

    let mut cfg = ServerConfig::from_env()?;
    error::set_expose_internal_errors(cfg.expose_internal_errors);

    let screen_history_dir = cfg.screen_history_dir.clone();
    let (recall_keyring, _recall_lock) = recall::encryption::initialize(&screen_history_dir)?;
    info!(dir = %screen_history_dir.display(), encrypted = recall_keyring.is_some(), "Screen-history blob store");

    if let Some(options) = cfg.automatic_vapid.take() {
        cfg.vapid = Some(options.load_or_create()?);
        info!("Browser notification identity loaded from private persistent storage");
    }

    let pool = db::connect_and_migrate(&cfg).await?;
    match agents::db::end_abandoned_sessions(&pool).await {
        Ok(0) => {}
        Ok(sessions) => info!(sessions, "Closed connections left open by an unclean stop"),
        Err(error) => warn!(%error, "Could not close connections left open by an unclean stop"),
    }
    recall::storage_check::report_missing_pictures(&pool, &screen_history_dir).await;

    let allow_insecure_dashboard_open = auth::users::bootstrap_dashboard_users(&pool, &cfg).await?;

    if allow_insecure_dashboard_open {
        info!("Dashboard can run without users (insecure opt-in).");
    }

    info!("Agent WebSocket auth: per-device bearer tokens only.");

    if let Some(oidc_cfg) = &cfg.oidc {
        if oidc_cfg.allowed_groups.is_empty() {
            tracing::warn!(
                "OIDC is configured with open provisioning: any successful IdP login creates a \
                 dashboard user. Set OIDC_ALLOWED_GROUPS to restrict who can be provisioned."
            );
        }
    }

    if !cfg.wol_min_interval.is_zero() {
        info!(
            "Wake-on-LAN per-agent throttle: {}s.",
            cfg.wol_min_interval.as_secs()
        );
    }

    if cfg.allow_remote_script {
        info!("Remote script execution from the dashboard is ENABLED (ALLOW_REMOTE_SCRIPT_EXECUTION).");
    }

    info!(
        "Scheduler timezone: {} (set SCHEDULER_TIMEZONE to change, e.g. Asia/Kuala_Lumpur)",
        cfg.scheduler_tz
    );

    let prom_metrics = if cfg.metrics_enabled {
        Some(platform::metrics::AppMetrics::new()?)
    } else {
        None
    };
    if cfg.metrics_enabled {
        info!("Prometheus metrics enabled at /metrics");
    }

    let notify_hub = notify::NotifyHub::from_env(&pool, cfg.vapid.as_ref());
    if !notify_hub.is_empty() {
        info!(
            providers = ?notify_hub.provider_ids(),
            "External notification providers enabled"
        );
    }
    let vapid_public_key = cfg.vapid.as_ref().map(|v| v.public_key.clone());

    if cfg.integration_api_token.is_some() {
        info!("Integration API enabled at GET /api/integration/agents/live (Bearer INTEGRATION_API_TOKEN).");
    }

    if let Some(ref base) = cfg.public_base_url {
        info!(public_base_url = %base, "Public base URL configured for external deep links");
    }

    let trusted_proxies = Arc::new(cfg.trusted_proxies.clone());
    if trusted_proxies.is_empty() {
        info!(
            "TRUSTED_PROXY_CIDRS not set: forwarding headers are ignored for rate limiting; \
             keying on the direct TCP peer. Set it if running behind a reverse proxy."
        );
    }

    let settings = state::Settings {
        allow_insecure_dashboard_open,
        wol_min_interval: cfg.wol_min_interval,
        allow_remote_script: cfg.allow_remote_script,
        integration_api_token: cfg.integration_api_token.clone(),
        public_base_url: cfg.public_base_url.clone(),
        scheduler_tz: cfg.scheduler_tz,
        trusted_proxies: trusted_proxies.clone(),
        screen_history_dir: screen_history_dir.clone(),
        recall_keyring,
        vapid_public_key,
        cookie_secure: cfg.cookie_secure,
        oidc: cfg.oidc.clone(),
        mdns: cfg.mdns.clone(),
    };
    let mut app_state = state::AppState::new(pool, settings, prom_metrics.clone(), notify_hub);
    if let Some(directory) = cfg.controller_key_dir.as_deref() {
        // A lost key must disable router setup, rather than creating a key
        // that cannot decrypt the existing saved connections. DNS stays up.
        match network::controller_db::required_key_ids(&app_state.db).await {
            Ok(required) if required.len() <= network::controller_db::MAX_REQUIRED_KEY_IDS => {
                let (store, failure) =
                    network::controller_custody::initialize(Some(directory), None, &required);
                app_state.controller_credentials = store;
                if let Some(code) = failure {
                    warn!(code, "Router credential storage unavailable");
                }
            }
            Ok(_) => warn!("Router credential storage key limit exceeded"),
            Err(_) => warn!("Router credential storage references unavailable"),
        }
    }
    #[cfg(unix)]
    if let (Some(directory), Some(control)) = (&cfg.local_dns_dir, &cfg.local_control_dir) {
        app_state.local_appliance = Some(Arc::new(network::local_appliance::LocalAppliance::open(
            directory.clone(),
            control,
            cfg.local_dns_address,
            cfg.local_dns_existing.clone(),
        )?));
    }
    let state = Arc::new(app_state);

    platform::retention::spawn_prune_task(
        state.clone(),
        cfg.retention_interval_secs,
        cfg.alert_event_retention_days,
        cfg.software_inventory_retention_days,
        cfg.script_execution_retention_days,
        cfg.metrics_retention_days,
        cfg.screen_history_retention_days,
    );

    // URL categorization (UT1 lists): background importer + categorization worker (disabled by default).
    web_activity::url_categorization::spawn(state.clone());

    scripts::scheduler::spawn(state.clone());
    control::runtime::spawn_expiry(state.clone());

    // Screen-history day-narrative worker (rule-based).
    recall::narrative::spawn(state.clone());

    // Periodic agent-offline alert evaluation (no-op unless offline rules exist).
    {
        let st = state.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tick.tick().await;
                policy::alert_rules::evaluate_offline_alerts(&st).await;
            }
        });
    }

    platform::mdns::spawn_vantyr_mdns_if_enabled(&cfg.mdns);

    if let Some(ref m) = prom_metrics {
        let st = state.clone();
        let m = m.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(5));
            loop {
                interval.tick().await;
                m.db_pool_size.set(i64::from(st.db.size()));
                m.db_pool_idle.set(st.db.num_idle() as i64);
                m.agents_online
                    .set(st.agents.connections.lock().len() as i64);
                let viewers: u64 = st
                    .media
                    .capture_viewers
                    .lock()
                    .values()
                    .map(|&c| u64::from(c))
                    .sum();
                m.ws_viewers_total.set(viewers as i64);
            }
        });
    }

    #[cfg(unix)]
    let _local_control = match cfg.local_control_dir.as_deref() {
        Some(directory) => Some(local_control::start(directory, state.clone()).await?),
        None => None,
    };
    let app = app::router(state.clone(), &cfg)?;

    let addr = cfg.listen;
    info!("Listening on http://{addr}");

    let listener = tokio::net::TcpListener::bind(addr).await?;

    let network_push = if cfg!(feature = "network-alert-push") {
        cfg.vapid
            .as_ref()
            .map(|keys| {
                notify::network_push::Sender::new(state.db.clone(), keys).map(|sender| {
                    network::network_alert_push::start(
                        state.db.clone(),
                        sender,
                        state.notify_hub.network_delivery_flag(),
                    )
                })
            })
            .transpose()?
    } else {
        None
    };

    #[cfg(target_os = "linux")]
    let home_proxy = network::home_proxy_runtime::start_optional(
        Arc::downgrade(&state),
        state.home_web_protection.clone(),
        cfg.home_proxy.clone(),
    );

    let router_observations = if matches!(
        std::env::var("VANTYR_ROUTER_OBSERVATIONS_ENABLED").as_deref(),
        Ok("false")
    ) {
        None
    } else {
        Some(network::router_observations::start(Arc::downgrade(&state)))
    };
    platform::version::refresh_in_background();
    // Small live updates (terminal echo, input) go out at once instead of waiting to be batched.
    let listener = listener.tap_io(|stream| {
        if let Err(error) = stream.set_nodelay(true) {
            tracing::debug!(%error, "could not set TCP_NODELAY");
        }
    });
    let sessions_db = state.db.clone();
    let served = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown_signal().await;
        if let Err(error) = agents::db::end_all_sessions(&sessions_db).await {
            warn!(%error, "Could not record that devices disconnected");
        }
    })
    .await;

    if let Some(task) = router_observations {
        task.abort();
        let _ = task.await;
    }
    if let Some(network_push) = network_push {
        network_push.stop().await;
    }

    #[cfg(target_os = "linux")]
    home_proxy.stop().await;
    served?;

    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(e) = tokio::signal::ctrl_c().await {
            tracing::warn!("Failed to install Ctrl+C handler: {e}");
        }
    };
    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install signal handler")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
    info!("shutdown signal received, draining connections");
}
