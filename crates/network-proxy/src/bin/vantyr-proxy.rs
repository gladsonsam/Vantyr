//! Vantyr Proxy command-line entry point.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{anyhow, bail, Result};
use uuid::Uuid;
use vantyr_network_proxy::server_authority::{
    HttpEvidenceVerifier, RemoteCredentialStore, DEFAULT_SYNC_TTL_SECS,
};
use vantyr_network_proxy::{Config, ProxyServer};

const USAGE: &str = "\
Vantyr Proxy — bounded HTTP/CONNECT forward proxy for Vantyr Network

Usage:
  vantyr-proxy --config <FILE>      validate FILE, then serve until Ctrl-C or SIGTERM
  vantyr-proxy --check-config FILE  validate FILE without binding a listener
  vantyr-proxy --server-auth        opt in to server-backed credentials/evidence
  vantyr-proxy --help               show this help
  vantyr-proxy --version            show the version

The default listener is an unprivileged high loopback port. Credentials come
from a private (mode 0600) config file. Optional TLS inspection is off by
default and requires explicit client scope, a unique CA and client trust.
Opaque CONNECT keeps client-validated TLS. HTTP/2 and WebSocket are unsupported.
No host resolver, DHCP, firewall, router or CA setting is changed.

transport_tls configures the encrypted client-to-proxy hop independently of
inspection. Server-backed authentication on a LAN listener requires TLS.
public_web egress permits public sockets on ports 80/443 after authentication
and policy; private addresses remain blocked. Pinned mode remains the default.

--server-auth is opt-in and reads:
  VANTYR_PROXY_INTROSPECTION_URL   https base URL of the server authority
  VANTYR_PROXY_WORKER_TOKEN        gateway Bearer with introspect_proxy scope
  VANTYR_PROXY_GATEWAY_ID          gateway uuid this worker is bound to
  VANTYR_PROXY_SYNC_TTL_SECS       optional, 1..=60 (default 5)
A stale authoritative cache fails closed; no bootstrap fallback is used.
Configured bootstrap secrets are always rejected in --server-auth mode.
";

fn env_required(name: &str) -> Result<String> {
    std::env::var(name).map_err(|_| anyhow!("{name} is required with --server-auth\n{USAGE}"))
}

/// Shutdown watcher. Handlers are installed before any socket is bound so a
/// signal arriving immediately after the "listening" line cannot be lost to a
/// lazy-install race. Ctrl-C works on every platform; on Unix SIGTERM is
/// equivalent. Both feed the same orderly `ProxyServer::stop` path, so a
/// supervisor `kill` closes live connections instead of abandoning them.
struct ShutdownWatcher {
    #[cfg(unix)]
    term: tokio::signal::unix::Signal,
    #[cfg(unix)]
    interrupt: tokio::signal::unix::Signal,
}

impl ShutdownWatcher {
    fn install() -> Result<Self> {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            let term = signal(SignalKind::terminate())
                .map_err(|error| anyhow!("cannot install SIGTERM handler: {error}"))?;
            let interrupt = signal(SignalKind::interrupt())
                .map_err(|error| anyhow!("cannot install SIGINT handler: {error}"))?;
            Ok(Self { term, interrupt })
        }
        #[cfg(not(unix))]
        {
            Ok(Self {})
        }
    }

    async fn wait(mut self) -> Result<()> {
        #[cfg(unix)]
        {
            tokio::select! {
                _ = self.interrupt.recv() => (),
                _ = self.term.recv() => (),
            }
        }
        #[cfg(not(unix))]
        {
            tokio::signal::ctrl_c().await?;
        }
        Ok(())
    }
}

async fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("{USAGE}");
        return Ok(());
    }
    if args.iter().any(|arg| arg == "--version") {
        println!("Vantyr Proxy {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    let mut check_only = false;
    let mut server_auth = false;
    let mut path: Option<PathBuf> = None;
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--check-config" => check_only = true,
            "--server-auth" => server_auth = true,
            "--config" => {
                if path.is_some() {
                    bail!("configuration file supplied more than once\n{USAGE}");
                }
                let value = iter
                    .next()
                    .ok_or_else(|| anyhow!("--config needs a file path\n{USAGE}"))?;
                path = Some(PathBuf::from(value));
            }
            other if other.starts_with('-') => bail!("unknown option '{other}'\n{USAGE}"),
            other => {
                if path.is_some() {
                    bail!("configuration file supplied more than once\n{USAGE}");
                }
                path = Some(PathBuf::from(other));
            }
        }
    }
    let path = path.ok_or_else(|| anyhow!("a configuration file is required\n{USAGE}"))?;

    // All validation, including config permissions, completes before any
    // socket is bound.
    let config = Config::load(&path)?;
    if server_auth
        && !vantyr_network_proxy::config::normalize_ip(config.bind_addr().ip()).is_loopback()
        && config.transport_tls.is_none()
    {
        bail!("server-backed authentication requires TLS on a non-loopback listener");
    }
    let scheme = if config.transport_tls.is_some() {
        "https"
    } else {
        "http"
    };
    if check_only {
        if let Some(tls) = &config.transport_tls {
            tls.check_materials()?;
        }
        println!(
            "Vantyr Proxy: configuration valid (policy revision {}, {} bootstrap client(s), {} pinned destination(s))",
            config.policy_revision,
            config.clients.len(),
            config.destinations.len()
        );
        return Ok(());
    }

    // Install before binding: a signal delivered as soon as the listener is
    // announced must reach the orderly path, not kill the process outright.
    let shutdown = ShutdownWatcher::install()?;

    if !server_auth {
        let server = ProxyServer::start(config).await?;
        eprintln!("Vantyr Proxy: listening on {scheme} {}", server.bind_addr());
        let signal = shutdown.wait().await;
        eprintln!("Vantyr Proxy: shutting down");
        server.stop().await;
        signal?;
        return Ok(());
    }

    // Explicit opt-in only. Secrets come from the environment, never argv.
    let base_url = env_required("VANTYR_PROXY_INTROSPECTION_URL")?;
    let bearer = env_required("VANTYR_PROXY_WORKER_TOKEN")?;
    let gateway_id = Uuid::parse_str(&env_required("VANTYR_PROXY_GATEWAY_ID")?)?;
    let household_id = Uuid::parse_str(&config.household_id)?;
    let ttl_secs = match std::env::var("VANTYR_PROXY_SYNC_TTL_SECS") {
        Ok(value) => value.parse::<u64>()?,
        Err(_) => DEFAULT_SYNC_TTL_SECS,
    };

    let authority = RemoteCredentialStore::new(
        base_url.trim_end_matches('/'),
        bearer.clone(),
        household_id,
        gateway_id,
        ttl_secs,
    )?;
    authority.sync().await?;
    let verifier = HttpEvidenceVerifier::new(
        base_url.trim_end_matches('/'),
        bearer.clone(),
        household_id,
        gateway_id,
        authority.fresh_gate(),
    )?;

    let resolver = config.build_resolver()?;

    // Periodic authoritative refresh. A failed sync leaves the previous cache
    // in place; the shared freshness gate denies requests once it goes stale.
    // The handle is owned: on startup failure or shutdown the task is aborted
    // and joined, never left detached behind the process. The refresh is
    // itself async: no blocking thread and no unbounded queue.
    let refresher = authority.clone();
    let period = authority.ttl();
    let refresh_task = tokio::spawn(async move {
        loop {
            tokio::time::sleep(period).await;
            if let Err(error) = refresher.sync().await {
                eprintln!("Vantyr Proxy: sync task failed: {error}");
            }
        }
    });

    let start = ProxyServer::start_with_session_auth(
        config,
        resolver,
        authority.snapshot_source(),
        Arc::new(verifier),
    )
    .await;
    let server = match start {
        Ok(server) => server,
        Err(error) => {
            refresh_task.abort();
            let _ = refresh_task.await;
            return Err(error);
        }
    };

    eprintln!(
        "Vantyr Proxy: listening on {scheme} {} (server-backed auth)",
        server.bind_addr()
    );
    let signal = shutdown.wait().await;
    eprintln!("Vantyr Proxy: shutting down");
    refresh_task.abort();
    let _ = refresh_task.await;
    server.stop().await;
    signal?;
    Ok(())
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Vantyr Proxy: {error:#}");
            ExitCode::FAILURE
        }
    }
}
