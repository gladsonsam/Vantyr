//! Vantyr DNS command-line entry point.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{anyhow, bail, Context, Result};
use chrono::Utc;
use sha2::{Digest, Sha256};
use vantyr_network_dns::config::read_config_bounded;
use vantyr_network_dns::{
    read_bounded, sync_once, BundleStore, BundleValidator, Config, ControllerClient,
    ControllerOptions, ControllerPoller, DnsServer, DurableOptions, EventClient, EventOptions,
    EventQueue, EventWorker, ManagementClient, ManagementOptions, ManagementWorker, ReloadOutcome,
    SubscriptionRuntime, SubscriptionSettings, SyncCapability, MAX_FILTER_BUNDLE_BYTES,
};

const USAGE: &str = "\
Vantyr DNS — policy-connected filtering resolver

Usage:
  vantyr-dns --appliance <DIRECTORY>         wait for parent setup, then serve
                                             with bundled reporting and management
  vantyr-dns --config <FILE>                 validate FILE, then serve in memory
  vantyr-dns --config <FILE> --state <FILE> --worker <ID>
                                             opt in to one durable config+policy bundle
  vantyr-dns --state <FILE> --worker <ID> [--config <FILE>]
                                             restart from the local bundle (config only
                                             for first-run bootstrap and SIGHUP reload)
  vantyr-dns --check-config <FILE>           validate FILE without binding a listener
  vantyr-dns --state-status --state <FILE> --worker <ID>
                                             print local bundle metadata, no listener
  vantyr-dns --config <FILE> --state <FILE> --worker <ID> --controller <FILE>
                                             opt in to one HTTPS controller policy pull
                                             at startup (durable mode required)
  vantyr-dns ... --controller <FILE> --poll  also poll with bounded backoff
  vantyr-dns --config <FILE> --state <FILE> --worker <ID> --subscriptions <FILE>
                                             opt in to scheduled public-list refresh
                                             (durable mode required; no fetch without it)
  vantyr-dns ... --dns-management <FILE>    opt in to private DNS management
                                             (durable mode required; default OFF)
  vantyr-dns ... --dns-events <FILE>        opt in to worker DNS event reporting
                                              (private 0600 options + bearer; default OFF)
  vantyr-dns ... --watch-service-options   restart after a committed connection update
                                              (container restart policy required)
  vantyr-dns --help                          show this help
  vantyr-dns --version                       show the version

--controller points to an owner-private (0600) options file containing the
HTTPS origin, credential FILE path and read-policy identities. The bearer secret
is never accepted as a command-line argument. Without --controller there is no
network control-plane contact; enrollment alone never configures this worker.
On Unix, SIGHUP re-reads --config (64 KiB legacy / 128 KiB carried policy) and performs one atomic
config reload; changes to the bind address or port require a full restart. On
Unix, SIGUSR1 re-reads the certificate/key files at the paths in the currently
selected config and rotates ALL encrypted listener identities in one atomic
swap; it never changes config, paths or generations, and invalid material is
rejected without disturbing the live identities. No host resolver, DHCP,
firewall or router setting is changed.";

#[derive(Default)]
struct Args {
    appliance: Option<PathBuf>,
    watch_service_options: bool,
    config: Option<PathBuf>,
    state: Option<PathBuf>,
    worker: Option<String>,
    controller: Option<PathBuf>,
    subscriptions: Option<PathBuf>,
    dns_management: Option<PathBuf>,
    dns_events: Option<PathBuf>,
    poll: bool,
    check_only: bool,
    state_status: bool,
}

fn parse_args() -> Result<Args> {
    let mut args = Args::default();
    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(Args::default());
            }
            "--version" => {
                println!("Vantyr DNS {}", env!("CARGO_PKG_VERSION"));
                return Ok(Args::default());
            }
            "--check-config" => args.check_only = true,
            "--state-status" => args.state_status = true,
            "--poll" => args.poll = true,
            "--watch-service-options" => args.watch_service_options = true,
            "--appliance" | "--config" | "--state" | "--worker" | "--controller"
            | "--subscriptions" | "--dns-management" | "--dns-events" => {
                let value = iter
                    .next()
                    .ok_or_else(|| anyhow!("{arg} needs a value\n{USAGE}"))?;
                match arg.as_str() {
                    "--appliance" => args.appliance = Some(PathBuf::from(value)),
                    "--config" => args.config = Some(PathBuf::from(value)),
                    "--state" => args.state = Some(PathBuf::from(value)),
                    "--controller" => args.controller = Some(PathBuf::from(value)),
                    "--subscriptions" => args.subscriptions = Some(PathBuf::from(value)),
                    "--dns-management" => args.dns_management = Some(PathBuf::from(value)),
                    "--dns-events" => args.dns_events = Some(PathBuf::from(value)),
                    _ => args.worker = Some(value),
                }
            }
            other if other.starts_with('-') => bail!("unknown option '{other}'\n{USAGE}"),
            other => {
                if args.config.is_some() {
                    bail!("configuration file supplied more than once\n{USAGE}");
                }
                args.config = Some(PathBuf::from(other));
            }
        }
    }
    Ok(args)
}

fn reload_from_file(server: &DnsServer, path: &std::path::Path) -> Result<ReloadOutcome> {
    let bytes = read_config_bounded(path)?;
    Ok(server.reload(&bytes, Utc::now())?)
}

fn show_help_requested() -> bool {
    std::env::args()
        .skip(1)
        .any(|a| a == "--help" || a == "-h" || a == "--version")
}

fn service_options_digest(events: &Path, management: &Path) -> Result<String> {
    let mut digest = Sha256::new();
    digest.update(read_bounded(events)?);
    digest.update(read_bounded(management)?);
    Ok(digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

async fn run() -> Result<()> {
    if show_help_requested() {
        let _ = parse_args()?;
        return Ok(());
    }
    let mut args = parse_args()?;
    if let Some(directory) = args.appliance.take() {
        if args.config.is_some()
            || args.state.is_some()
            || args.worker.is_some()
            || args.controller.is_some()
            || args.subscriptions.is_some()
            || args.dns_management.is_some()
            || args.dns_events.is_some()
            || args.check_only
            || args.state_status
            || args.poll
        {
            bail!("--appliance cannot be combined with manual service options");
        }
        if !directory.is_absolute() {
            bail!("--appliance needs an absolute directory");
        }
        // No listener exists until the parent's setup transaction publishes all
        // private service files. An app restart never resets durable DNS state.
        tracing::info!("Waiting for home setup");
        let ready = loop {
            match read_bounded(&directory.join("ready.json")) {
                Ok(bytes) => break bytes,
                Err(error)
                    if error
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound) =>
                {
                    tokio::select! {
                        () = tokio::time::sleep(std::time::Duration::from_secs(1)) => {},
                        result = tokio::signal::ctrl_c() => { result?; return Ok(()); },
                    }
                }
                Err(error) => return Err(error),
            }
        };
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Ready {
            household_id: uuid::Uuid,
            gateway_id: uuid::Uuid,
        }
        let ready: Ready = serde_json::from_slice(&ready)?;
        let config = directory.join("config.json");
        if Config::load(&config)?.household_id != ready.household_id.to_string() {
            bail!("Home setup identity does not match DNS configuration");
        }
        args.config = Some(config);
        args.state = Some(directory.join("bundle.json"));
        args.worker = Some(ready.gateway_id.to_string());
        args.subscriptions = Some(directory.join("subscriptions.settings.json"));
        args.dns_management = Some(directory.join("management.options.json"));
        args.dns_events = Some(directory.join("events.options.json"));
        args.watch_service_options = true;
    }

    if args.state_status {
        let path = args
            .state
            .ok_or_else(|| anyhow!("--state-status needs --state\n{USAGE}"))?;
        let worker = args
            .worker
            .ok_or_else(|| anyhow!("--state-status needs --worker\n{USAGE}"))?;
        let store = BundleStore::open_from_snapshot_with_limit(
            &path,
            worker,
            BundleValidator,
            MAX_FILTER_BUNDLE_BYTES,
        )
        .map_err(|e| anyhow!("{e}"))?;
        let snapshot = store.snapshot().expect("loaded state has a snapshot");
        println!(
            "Vantyr DNS: schema {}, household {}, worker {}, bundle_generation {}, policy_revision {}, filter_generation {}, published_at {}, saved_at {}",
            snapshot.schema,
            snapshot.household_id,
            snapshot.worker_id,
            snapshot.highwater,
            snapshot.policy.revision(),
            snapshot.policy.filter_generation(),
            snapshot.policy.published_at().to_rfc3339(),
            snapshot.saved_at.to_rfc3339()
        );
        return Ok(());
    }

    if args.check_only {
        let path = args
            .config
            .ok_or_else(|| anyhow!("--check-config needs a file\n{USAGE}"))?;
        let config = Config::load(&path)?;
        println!(
            "Vantyr DNS: configuration valid (policy revision {}, {} upstream(s), {} device(s))",
            config.policy_revision,
            config.upstreams.len(),
            config.devices.len()
        );
        return Ok(());
    }

    if args.poll && args.controller.is_none() {
        bail!("--poll requires --controller\n{USAGE}");
    }
    if args.watch_service_options
        && (!cfg!(unix)
            || args.state.is_none()
            || args.dns_management.is_none()
            || args.dns_events.is_none())
    {
        bail!("--watch-service-options requires Unix, durable state and both DNS service option files");
    }
    if args.subscriptions.is_some()
        && (args.state.is_none() || args.worker.is_none() || args.config.is_none())
    {
        bail!("--subscriptions requires --state, --worker and --config (durable mode)\n{USAGE}");
    }
    if args.dns_management.is_some() && (args.state.is_none() || args.worker.is_none()) {
        bail!("--dns-management requires --state and --worker (durable mode)\n{USAGE}");
    }
    if args.controller.is_some() {
        if args.state.is_none() || args.worker.is_none() {
            bail!("--controller requires --state and --worker (durable mode)\n{USAGE}");
        }
        if args.config.is_none() {
            bail!("--controller requires --config for transport and device mapping\n{USAGE}");
        }
    }

    // Controller options and the credential file are validated before a
    // listener exists. A misconfigured opt-in must fail closed at startup.
    let controller = match &args.controller {
        Some(path) => {
            let options = ControllerOptions::load(path)?;
            let client = Arc::new(ControllerClient::new(&options)?);
            Some((options, client))
        }
        None => None,
    };

    // Subscription settings are small and validated before any listener or
    // fetcher exists. With no opt-in there is no network list traffic at all.
    let subscription_runtime = match &args.subscriptions {
        Some(path) => {
            let settings: SubscriptionSettings = serde_json::from_slice(&read_bounded(path)?)?;
            settings.validate()?;
            let ca = match &settings.trusted_ca_pem {
                Some(path) => Some(read_bounded(Path::new(path))?),
                None => None,
            };
            Some(Arc::new(SubscriptionRuntime::new(
                &settings,
                ca.as_deref()
                    .map(|bytes| std::str::from_utf8(bytes))
                    .transpose()?,
            )?))
        }
        None => None,
    };

    // Management is opt-in and private. Credentials never appear on the
    // command line; the options file and bearer file are owner-private.
    let management = match &args.dns_management {
        Some(path) => {
            let options = ManagementOptions::load(path)?;
            let client = Arc::new(ManagementClient::new(&options)?);
            Some((options, client))
        }
        None => None,
    };

    // Event reporting is opt-in and private. No bearer is accepted on the
    // command line; the options and credential files must be owner-private.
    let dns_events_state = match &args.dns_events {
        Some(path) => {
            let options = EventOptions::load(path)?;
            // v2 visibility is capture-side opt-in only; the wire and the
            // credential are unchanged unless the owner enables it here.
            let queue = Arc::new(EventQueue::with_options(&options));
            let client = Arc::new(EventClient::new(&options)?);
            Some((options, queue, client))
        }
        None => None,
    };

    // The subscription startup path returns the ONE canonical Arc: the
    // integrator task must observe the same allocation for its whole life.
    let watched = if args.watch_service_options {
        let events = args.dns_events.as_ref().expect("checked service option");
        let management_path = args
            .dns_management
            .as_ref()
            .expect("checked service option");
        let management_options = &management.as_ref().expect("loaded service option").0;
        let event_options = &dns_events_state.as_ref().expect("loaded service option").0;
        if (event_options.household_id, event_options.gateway_id)
            != (
                management_options.household_id,
                management_options.gateway_id,
            )
        {
            bail!("DNS service options must identify the same home and gateway");
        }
        Some((
            service_options_digest(events, management_path)?,
            management_options.household_id,
            management_options.gateway_id,
        ))
    } else {
        None
    };
    #[cfg(unix)]
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .context("cannot install SIGTERM handler")?;
    let service_started = std::time::Instant::now();
    let server: Arc<DnsServer> = match (&args.state, &args.worker) {
        (Some(state), Some(worker)) => {
            let durable = DurableOptions {
                state_path: state.clone(),
                worker_id: worker.clone(),
                config_path: args.config.clone(),
                now: Utc::now(),
                hooks: None,
            };
            let queue = dns_events_state
                .as_ref()
                .map(|(_, queue, _)| Arc::clone(queue));
            match (subscription_runtime, queue) {
                (Some(runtime), Some(queue)) => {
                    DnsServer::start_durable_with_events(durable, Some(runtime), queue).await?
                }
                (Some(runtime), None) => {
                    DnsServer::start_durable_with_subscriptions(durable, Some(runtime)).await?
                }
                (None, Some(queue)) => {
                    DnsServer::start_durable_with_events(durable, None, queue).await?
                }
                (None, None) => Arc::new(DnsServer::start_durable(durable).await?),
            }
        }
        (None, None) => {
            let path = args
                .config
                .as_ref()
                .ok_or_else(|| anyhow!("a configuration file is required\n{USAGE}"))?;
            let config = Config::load(path)?;
            match &dns_events_state {
                Some((_, queue, _)) => {
                    Arc::new(DnsServer::start_with_events(config, Arc::clone(queue)).await?)
                }
                None => Arc::new(DnsServer::start(config).await?),
            }
        }
        _ => bail!("--state and --worker must be supplied together\n{USAGE}"),
    };
    eprintln!(
        "Vantyr DNS: listening on udp+tcp {} (durable: {})",
        server.bind_addr(),
        server.is_durable()
    );

    let mut poller = None;
    if let Some((options, client)) = &controller {
        // A first pull is part of the explicit opt-in. A controller outage or
        // rejection never discards the durable last-known-good bundle.
        match sync_once(&server, client, Utc::now()).await {
            Ok(SyncCapability::AppliedLocally { revision }) => {
                eprintln!("Vantyr DNS: controller policy applied locally at revision {revision}");
            }
            Ok(SyncCapability::Unchanged { revision }) => {
                eprintln!("Vantyr DNS: controller policy unchanged at revision {revision}");
            }
            Ok(SyncCapability::Unsupported(detail)) => {
                eprintln!("Vantyr DNS: controller policy unsupported: {detail}");
            }
            Err(error) => {
                // Error Display never contains a credential or response body.
                eprintln!("Vantyr DNS: initial controller pull failed: {error:#}");
            }
        }
        if args.poll {
            poller = Some(ControllerPoller::start(
                Arc::clone(&server),
                Arc::clone(client),
                options.clone(),
            ));
        }
    }

    let management_worker = match management {
        Some((options, client)) => {
            let worker = Arc::new(ManagementWorker::new(
                options,
                client,
                server.subscription_runtime(),
            ));
            worker.start(Arc::downgrade(&server));
            Some(worker)
        }
        None => None,
    };

    // The event worker is a side channel: it never owns the listener Arc and
    // its loop is cancellable and joined on shutdown.
    let event_worker = dns_events_state.map(|(options, queue, client)| {
        let worker = Arc::new(EventWorker::new(&options, queue, client));
        worker.start();
        worker
    });

    #[cfg(unix)]
    {
        let mut hup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())
            .context("cannot install SIGHUP handler")?;
        let mut usr1 =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::user_defined1())
                .context("cannot install SIGUSR1 handler")?;
        let mut connection_tick = tokio::time::interval(std::time::Duration::from_secs(5));
        connection_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => break,
                _ = terminate.recv() => break,
                _ = connection_tick.tick(), if watched.is_some() => {
                    // Let the container's restart policy finish monitoring its
                    // initial successful start before requesting a restart.
                    if service_started.elapsed() < std::time::Duration::from_secs(10) { continue; }
                    let (original_digest, household, gateway) = watched.as_ref().expect("enabled connection watch");
                    let events = args.dns_events.as_ref().expect("checked service option");
                    let management_path = args.dns_management.as_ref().expect("checked service option");
                    let marker = args.state.as_ref().and_then(|path| path.parent()).expect("durable state directory").join("connection.ready");
                    let committed = (|| -> Result<bool> {
                        let Ok(bytes) = read_bounded(&marker) else { return Ok(false) };
                        let marker = std::str::from_utf8(&bytes)?.trim();
                        if marker.len()!=64 || !marker.bytes().all(|byte| byte.is_ascii_hexdigit()) { bail!("invalid DNS connection commit marker"); }
                        let current = service_options_digest(events, management_path)?;
                        if marker != current || &current == original_digest { return Ok(false) }
                        let next_management = ManagementOptions::load(management_path)?;
                        let next_events = EventOptions::load(events)?;
                        if (next_management.household_id,next_management.gateway_id) != (*household,*gateway) || (next_events.household_id,next_events.gateway_id) != (*household,*gateway) { bail!("DNS connection update cannot change its home or gateway"); }
                        let _ = ManagementClient::new(&next_management)?;
                        let _ = EventClient::new(&next_events)?;
                        Ok(true)
                    })();
                    match committed {
                        Ok(true) => { tracing::info!("DNS connection updated; restarting to load the committed service options"); break; },
                        Ok(false) => {},
                        Err(_) => tracing::warn!("DNS connection update rejected; current resolver remains active"),
                    }
                }
                // SIGHUP stays the config-reload trigger; it never rotates certs.
                _ = hup.recv() => {
                    match &args.config {
                        Some(path) => {
                            let outcome = reload_from_file(&server, path);
                            match outcome {
                                Ok(outcome) => eprintln!(
                                    "Vantyr DNS: reload applied revision {} (published_at {})",
                                    outcome.revision,
                                    outcome.published_at.to_rfc3339()
                                ),
                                Err(error) => eprintln!("Vantyr DNS: reload rejected: {error:#}"),
                            }
                        }
                        None => eprintln!("Vantyr DNS: SIGHUP ignored; no --config path to reload"),
                    }
                }
                // SIGUSR1 is the explicit certificate rotation trigger. It
                // reuses the same owned server through the public API only;
                // no signal PID registry or control route is introduced.
                _ = usr1.recv() => {
                    match server.reload_certificates().await {
                        Ok(()) => eprintln!(
                            "Vantyr DNS: certificate rotation applied to all enabled listeners"
                        ),
                        Err(error) => eprintln!(
                            "Vantyr DNS: certificate rotation rejected; live identities unchanged: {error:#}"
                        ),
                    }
                }
            }
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await?;

    if let Some(worker) = management_worker {
        worker.shutdown().await;
    }
    if let Some(poller) = poller.take() {
        poller.stop().await;
    }
    if let Some(worker) = event_worker {
        worker.shutdown().await;
        let m = worker.metrics();
        eprintln!(
            "Vantyr DNS: event reporter final status — emitted {}, queued {}, lost_queue {}, invalid {}, sent {}, acked {}, rejected {}, dropped_retry {}, restored {} (prior-run losses unknown: volatile queue)",
            m.emitted,
            m.queued,
            m.lost_queue,
            m.invalid,
            m.sent,
            m.acked,
            m.rejected,
            m.dropped_retry,
            m.restored_on_shutdown
        );
    }
    eprintln!("Vantyr DNS: shutting down");
    // Join the integrator before consuming the listener; an in-flight download
    // may hold an upgraded Arc and must be cancelled and awaited first.
    server.stop_shared().await;
    eprintln!("Vantyr DNS: stopped");
    Ok(())
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Vantyr DNS: {error:#}");
            ExitCode::FAILURE
        }
    }
}
