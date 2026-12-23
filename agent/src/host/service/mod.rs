//! Windows service (`--service`, LocalSystem, Session 0).
//!
//! Owns the agent WebSocket, keeps the user-session companion and the SYSTEM
//! capture worker running in the console session, and serves two named pipes:
//! the persistent companion IPC pipe and the one-shot privileged request pipe.
//!
//! - [`scm`]: Service Control Manager entry point and status reporting.
//! - [`pipe_server`]: pipe listeners, DACLs and caller identification.
//! - [`requests`]: the privileged request pipe ([`crate::host::ipc::ServiceRequest`]).
//! - [`companion`]: one companion connection on the IPC pipe.
//! - [`host_commands`]: commands that must work with nobody signed in.
//! - [`session_launch`]: process launch into the console session.
//! - [`msi_install`]: running a staged update MSI.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use tracing::{info, warn};

mod companion;
mod host_commands;
mod msi_install;
mod pipe_server;
mod requests;
mod scm;
mod session_launch;

pub use scm::{run_windows_service, set_service_log_guard};

use pipe_server::{
    ensure_agent_ipc_pipe_server, ensure_vantyr_service_pipe_server, pipe_caller_is_trusted_agent,
};
use session_launch::{enable_privileges, ConsoleSessionProcesses};

/// Keeps a pipe that cannot be listened on from being retried in a tight loop.
const PIPE_RETRY_PAUSE: Duration = Duration::from_millis(250);

/// What the Service Control Manager tells the service.
enum ServiceEvent {
    Stop,
    /// Somebody signed in or out, locked, unlocked or switched user.
    SessionChanged,
}

fn run_service() -> windows_service::Result<()> {
    // Needed on some machines for CreateProcessAsUserW. `SeTcbPrivilege` is
    // additionally required to retarget a duplicated token at the console session
    // (SetTokenInformation/TokenSessionId) when launching the SYSTEM capture worker.
    if let Err(e) = enable_privileges(&[
        "SeIncreaseQuotaPrivilege",
        "SeAssignPrimaryTokenPrivilege",
        "SeTcbPrivilege",
    ]) {
        warn!("Failed enabling service privileges: {e:#}");
    }

    let (event_tx, events) = mpsc::unbounded_channel();
    let status_handle = scm::register_control_handler(event_tx)?;
    scm::report_running(status_handle)?;

    info!("Service started; waiting for user sessions and update requests.");

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(windows_service::Error::Winapi)?;

    rt.block_on(serve(events));

    scm::report_stopped(status_handle)?;

    info!("Service stopped.");
    Ok(())
}

/// The service main loop: owns the WebSocket, keeps the console-session
/// processes running and accepts both pipes until the SCM asks us to stop.
async fn serve(mut events: mpsc::UnboundedReceiver<ServiceEvent>) {
    // WebSocket owner (Session 0): accepts frames from user-session companion via IPC
    // and forwards to the server, while also staying online at lock screen.
    let ws_status: Arc<Mutex<crate::config::AgentStatus>> =
        Arc::new(Mutex::new(crate::config::AgentStatus::Disconnected));
    let shared_cfg = Arc::new(Mutex::new(crate::config::load_config()));
    let (ws_stop_tx, ws_stop_rx) = watch::channel(false);
    let (config_changed_tx, config_changed_rx) = watch::channel(0_u64);
    // Each companion connection limits what it has waiting here; see `companion`.
    let (to_ws_tx, to_ws_rx) = mpsc::channel::<crate::connection::ws_client::OutboundFrame>(1024);
    let commands = crate::connection::ws_client::CommandFeed::default();
    let clipboard_routes = Arc::new(Mutex::new(
        crate::input::clipboard::session::Routes::default(),
    ));
    tokio::spawn(crate::connection::ws_client::run_ws_client(
        shared_cfg.clone(),
        ws_status.clone(),
        to_ws_rx,
        commands.clone(),
        ws_stop_rx,
        config_changed_rx,
        crate::connection::ws_client::WsClientOpts::default(),
    ));

    let live = host_commands::Live::default();
    let console_companions = companion::ConsoleCompanions::default();
    tokio::spawn(host_commands::run(
        commands.subscribe().1,
        live.clone(),
        console_companions.clone(),
        to_ws_tx.clone(),
    ));

    let mut session_processes = ConsoleSessionProcesses::default();

    // Create the next pipe instance synchronously after each accept so another client never
    // hits ERROR_PIPE_BUSY (231) while a long handler runs.
    let mut updater_server = ensure_vantyr_service_pipe_server();
    let mut agent_ipc_server = ensure_agent_ipc_pipe_server();

    // Replaces a process that ended. Session changes are announced.
    let mut process_check = Instant::now();

    loop {
        tokio::select! {
            Some(event) = events.recv() => match event {
                ServiceEvent::Stop => {
                    let _ = ws_stop_tx.send(true);
                    break;
                }
                ServiceEvent::SessionChanged => {
                    session_processes.session_changed();
                    process_check = Instant::now() + session_processes.next_check();
                    console_companions.recheck();
                }
            },
            () = tokio::time::sleep_until(process_check) => {
                session_processes.ensure_running();
                process_check = Instant::now() + session_processes.next_check();
            }
            res = updater_server.connect() => {
                if let Err(e) = res {
                    warn!("Named pipe connect failed: {e}");
                    tokio::time::sleep(PIPE_RETRY_PAUSE).await;
                    updater_server = ensure_vantyr_service_pipe_server();
                } else {
                    let pipe = updater_server;
                    updater_server = ensure_vantyr_service_pipe_server();

                    // Identify the caller while the pipe is connected; privileged actions
                    // are refused unless the caller is one of our own agent binaries.
                    let caller_trusted = pipe_caller_is_trusted_agent(&pipe);

                    tokio::spawn(requests::handle_service_request(pipe, caller_trusted));
                }
            }
            res = agent_ipc_server.connect() => {
                if let Err(e) = res {
                    warn!("Agent IPC pipe connect failed: {e}");
                    tokio::time::sleep(PIPE_RETRY_PAUSE).await;
                    agent_ipc_server = ensure_agent_ipc_pipe_server();
                } else {
                    let pipe = agent_ipc_server;
                    agent_ipc_server = ensure_agent_ipc_pipe_server();
                    let link = companion::CompanionLink {
                        to_ws_tx: to_ws_tx.clone(),
                        shared_cfg: shared_cfg.clone(),
                        config_changed_tx: config_changed_tx.clone(),
                        ws_status: ws_status.clone(),
                        live: live.clone(),
                        console_companions: console_companions.clone(),
                        clipboard_routes: clipboard_routes.clone(),
                        clipboard_client: uuid::Uuid::new_v4(),
                        clipboard_trusted: pipe_caller_is_trusted_agent(&pipe),
                    };
                    let (policies, commands) = commands.subscribe();
                    tokio::spawn(companion::serve_companion(pipe, link, policies, commands));
                }
            }
        }
    }

    session_launch::stop_user_agents();
}

pub fn to_wide_z(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn program_data_path(filename: &str) -> std::path::PathBuf {
    let base = std::env::var_os("ProgramData").map_or_else(
        || std::path::PathBuf::from(r"C:\ProgramData"),
        std::path::PathBuf::from,
    );
    base.join("Vantyr").join(filename)
}
