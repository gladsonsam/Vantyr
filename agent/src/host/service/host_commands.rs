//! Server commands the service carries out itself, because they must work at the
//! sign-in screen too, where no user-session companion runs: Ctrl+Alt+Del,
//! restart, shut down and reading the agent's own logs. Also remembers what is
//! being watched, for a companion or capture worker that starts (or is replaced)
//! while somebody watches.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::Value;
use tokio::sync::{broadcast, mpsc};
use tokio_tungstenite::tungstenite::Message;
use tracing::{info, warn};
use windows::core::{s, w};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

use super::companion::ConsoleCompanions;
use crate::commands::{logs, ServerCommand};
use crate::connection::ws_client::OutboundFrame;
use crate::host::log_sources::resolve_fixed_log_kind;
use crate::permissions::Generation;

/// The `start_capture` / `start_audio` commands in force, as the server sent them.
#[derive(Clone, Default)]
pub(super) struct Live(Arc<Mutex<LiveCommands>>);

#[derive(Default)]
struct LiveCommands {
    capture: Option<Value>,
    audio: Option<String>,
}

impl Live {
    fn lock(&self) -> std::sync::MutexGuard<'_, LiveCommands> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn capture(&self) -> Option<String> {
        self.lock().capture.as_ref().map(Value::to_string)
    }

    pub fn audio(&self) -> Option<String> {
        self.lock().audio.clone()
    }

    /// The server is gone; it starts what it still wants after reconnecting.
    pub fn clear(&self) {
        *self.lock() = LiveCommands::default();
    }

    fn observe(&self, command: &ServerCommand, text: &str, value: Value) {
        let mut live = self.lock();
        match command {
            // A tuning changes the running capture, so a restart must keep it.
            ServerCommand::StartCapture(tuning) if tuning.live_tuning => {
                if let Some(running) = &mut live.capture {
                    for field in ["jpeg_quality", "interval_ms"] {
                        if let Some(new) = value.get(field) {
                            running[field] = new.clone();
                        }
                    }
                }
            }
            ServerCommand::StartCapture(_) => live.capture = Some(value),
            ServerCommand::StopCapture => live.capture = None,
            ServerCommand::StartAudio => live.audio = Some(text.to_owned()),
            ServerCommand::StopAudio => live.audio = None,
            _ => {}
        }
    }
}

/// Handle commands from the WebSocket until it closes for good. They have already
/// passed the device's module permissions.
pub(super) async fn run(
    mut commands: broadcast::Receiver<String>,
    live: Live,
    companions: ConsoleCompanions,
    to_ws_tx: mpsc::Sender<OutboundFrame>,
) {
    let replies = reply_channel(to_ws_tx);
    loop {
        let text = match commands.recv().await {
            Ok(text) => text,
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => return,
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let command = ServerCommand::parse(&value);
        if matches!(
            command,
            ServerCommand::ListLogSources(_) | ServerCommand::ReadLogTail(_)
        ) {
            // With a companion running, that one answers, including its own log.
            if !companions.any() && crate::permissions::command_allowed(&value) {
                answer_log_command(command, &value, replies.clone());
            }
            continue;
        }
        let action: fn() -> Result<()> = match command {
            ServerCommand::CtrlAltDel => ctrl_alt_del,
            ServerCommand::RestartHost => crate::platform::system_control::restart_host,
            ServerCommand::ShutdownHost => crate::platform::system_control::shutdown_host,
            _ => {
                live.observe(&command, &text, value);
                continue;
            }
        };
        if !crate::permissions::command_allowed(&value) {
            continue;
        }
        tokio::task::spawn_blocking(move || match action() {
            Ok(()) => info!("Carried out {command:?}."),
            Err(e) => warn!("{command:?} failed: {e:#}"),
        });
    }
}

fn answer_log_command(command: ServerCommand, value: &Value, replies: mpsc::Sender<Message>) {
    // As for a companion, a command not bound to a permission is not carried out.
    let Ok(generation) = serde_json::from_value::<Generation>(value["__module_generation"].clone())
    else {
        return;
    };
    match command {
        ServerCommand::ListLogSources(cmd) => {
            logs::list_log_sources(cmd, Some(generation), replies, readable_log);
        }
        ServerCommand::ReadLogTail(cmd) => {
            logs::read_log_tail(cmd, Some(generation), replies, readable_log);
        }
        _ => {}
    }
}

/// The logs SYSTEM reads for the server: the fixed files, never a path from the request or
/// the environment, nor another file that a link in their place leads to.
fn readable_log(kind: &str) -> Result<PathBuf, String> {
    let path = resolve_fixed_log_kind(kind)?;
    match std::fs::symlink_metadata(&path) {
        Ok(file) if !file.is_file() => Err(format!("{} is not a regular file", path.display())),
        _ => Ok(path),
    }
}

/// Command handlers reply with WebSocket messages; the service's socket takes frames.
fn reply_channel(to_ws_tx: mpsc::Sender<OutboundFrame>) -> mpsc::Sender<Message> {
    let (tx, mut rx) = mpsc::channel(4);
    tokio::spawn(async move {
        while let Some(message) = rx.recv().await {
            if let Message::Text(text) = message {
                if to_ws_tx
                    .send(OutboundFrame::Text(text.to_string()))
                    .await
                    .is_err()
                {
                    return;
                }
            }
        }
    });
    tx
}

const SAS_POLICY_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";
const SAS_POLICY_VALUE: &str = "SoftwareSASGeneration";

/// Ask Windows for Ctrl+Alt+Del. Windows ignores the keys from any program and
/// takes this request only from a service, and only while policy allows it. The
/// policy is off by default, so it is switched on just for the request.
fn ctrl_alt_del() -> Result<()> {
    let library = unsafe { LoadLibraryExW(w!("sas.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
        .context("sas.dll")?;
    let send_sas = unsafe { GetProcAddress(library, s!("SendSAS")) }.context("SendSAS")?;
    // SAFETY: the documented signature is `VOID WINAPI SendSAS(BOOL AsUser)`.
    let send_sas: unsafe extern "system" fn(i32) = unsafe { std::mem::transmute(send_sas) };

    let (policy, _) = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .create_subkey(SAS_POLICY_KEY)
        .context("open the Ctrl+Alt+Del policy")?;
    let before = policy.get_value::<u32, _>(SAS_POLICY_VALUE).ok();
    // 1: services may ask. 3: services and accessibility programs may.
    let allowed = matches!(before, Some(1 | 3));
    if !allowed {
        policy
            .set_value(SAS_POLICY_VALUE, &(before.unwrap_or(0) | 1))
            .context("allow the Ctrl+Alt+Del request")?;
    }
    unsafe { send_sas(0) };
    if !allowed {
        // Winlogon reads the policy when it handles the request, shortly after.
        std::thread::sleep(Duration::from_secs(1));
        match before {
            Some(value) => policy.set_value(SAS_POLICY_VALUE, &value),
            None => policy.delete_value(SAS_POLICY_VALUE),
        }
        .context("restore the Ctrl+Alt+Del policy")?;
    }
    Ok(())
}
