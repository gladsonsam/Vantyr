//! One connection on the persistent companion IPC pipe
//! ([`crate::host::ipc::AGENT_IPC_PIPE_NAME`]): the user-session companion's frames go
//! up to the service-owned WebSocket, server commands come back down, and the
//! WebSocket status is mirrored to the companion.

use std::borrow::Cow;
use std::collections::HashSet;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{ready, Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader, ReadBuf};
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::sync::{broadcast, mpsc, watch, Semaphore};
use tokio::time::{interval, MissedTickBehavior};
use tokio_tungstenite::tungstenite::Message;
use tracing::{info, warn};

use crate::commands::ServerCommand;
use crate::config::{AgentStatus, Config};
use crate::connection::reconnect::{changed, status_and_connections, status_changes};
use crate::connection::ws_client::OutboundFrame;
use crate::host::ipc::IpcLine;
use crate::input::clipboard::session;
use crate::permissions::{command_module, Module};

/// How much of one connection may wait for the server. Beyond it the pipe is not read, so
/// screen capture skips pictures and a download pauses, instead of the service queuing
/// what a slow link cannot carry.
const QUEUE_BYTES: usize = 1024 * 1024;
/// What a binary frame counts for at least, so that no more than two wait however small
/// they are: a live picture is only worth sending while it is fresh.
const MIN_BINARY_COST: usize = QUEUE_BYTES / 2;

/// Connections whose process runs as the user signed in on the console.
///
/// With fast user switching several users have a companion at once. Only the one
/// on screen speaks and listens for the device; otherwise two would answer the
/// same file or terminal request. While nobody is signed in on the console (for
/// example during a Remote Desktop session) every companion counts.
#[derive(Clone, Default)]
pub(super) struct ConsoleCompanions(Arc<Shared>);

#[derive(Default)]
struct Shared {
    companions: Mutex<Companions>,
    /// Counts the reasons to look again at who is on screen.
    changes: watch::Sender<u64>,
}

#[derive(Default, Clone, PartialEq, Eq)]
struct Companions {
    on_screen: HashSet<uuid::Uuid>,
    /// In a Remote Desktop session, or switched away from.
    elsewhere: HashSet<uuid::Uuid>,
}

impl ConsoleCompanions {
    fn lock(&self) -> std::sync::MutexGuard<'_, Companions> {
        self.0.companions.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Have every connection look again at who is on screen.
    pub fn recheck(&self) {
        self.0.changes.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Change the entries, and tell the other connections if that made a difference.
    fn update<T>(&self, change: impl FnOnce(&mut Companions) -> T) -> T {
        let mut companions = self.lock();
        let before = companions.clone();
        let result = change(&mut companions);
        let differs = *companions != before;
        drop(companions);
        if differs {
            self.recheck();
        }
        result
    }

    fn forget(&self, client: uuid::Uuid) {
        self.update(|companions| companions.forget(client));
    }

    /// Whether any user has a companion running that answers commands.
    pub fn any(&self) -> bool {
        let companions = self.lock();
        !companions.on_screen.is_empty() || !companions.elsewhere.is_empty()
    }

    /// Update this connection's entry; returns whether somebody else is on screen.
    fn off_screen(&self, client: uuid::Uuid, pipe: &NamedPipeServer) -> bool {
        let on_screen = session::pipe_user_session(pipe).is_some();
        // The capture worker is in the console session but is no user's process.
        let elsewhere =
            !on_screen && session::pipe_session(pipe) != Some(session::active_console());
        self.update(|companions| {
            companions.forget(client);
            if on_screen {
                companions.on_screen.insert(client);
            } else if elsewhere {
                companions.elsewhere.insert(client);
            }
            elsewhere && !companions.on_screen.is_empty()
        })
    }
}

impl Companions {
    fn forget(&mut self, client: uuid::Uuid) {
        self.on_screen.remove(&client);
        self.elsewhere.remove(&client);
    }
}

/// Forgets a connection's [`ConsoleCompanions`] entry when it ends.
struct ConsoleEntry<'a>(&'a CompanionLink);

impl Drop for ConsoleEntry<'_> {
    fn drop(&mut self) {
        self.0.console_companions.forget(self.0.clipboard_client);
    }
}

/// The service-side state one companion connection talks to.
pub(super) struct CompanionLink {
    pub to_ws_tx: mpsc::Sender<OutboundFrame>,
    pub shared_cfg: Arc<Mutex<Config>>,
    pub config_changed_tx: watch::Sender<u64>,
    pub ws_status: Arc<Mutex<AgentStatus>>,
    pub live: super::host_commands::Live,
    pub console_companions: ConsoleCompanions,
    pub clipboard_routes: Arc<Mutex<crate::input::clipboard::session::Routes>>,
    pub clipboard_client: uuid::Uuid,
    /// Whether the peer is one of our own agent binaries, decided while the
    /// pipe was connected. Clipboard routing only trusts its pipe identity then.
    pub clipboard_trusted: bool,
}

/// Why nothing more is sent to a companion.
enum SendEnd {
    /// It is gone. Lines it wrote before that may still be waiting in the pipe: some
    /// clients only hand one over and leave.
    PipeBroken,
    /// The connection must end now: a clipboard write was given up halfway, or the
    /// service is stopping.
    Close,
}

/// Serve `pipe` until the companion disconnects. `policies` are the server's settings in
/// force, `cmd_rx` carries its commands since then.
pub(super) async fn serve_companion(
    pipe: NamedPipeServer,
    link: CompanionLink,
    policies: Vec<String>,
    cmd_rx: broadcast::Receiver<String>,
) {
    let _clipboard_connection = session::ConnectionGuard {
        client: link.clipboard_client,
        routes: link.clipboard_routes.clone(),
    };
    let _console_entry = ConsoleEntry(&link);
    // Set while somebody else is on screen: this connection does not speak for the device.
    let muted = AtomicBool::new(false);
    // Side by side, so that neither direction waits for the other: commands still get
    // through while frames wait for a slow server.
    tokio::select! {
        () = lines_from_companion(&pipe, &link, &muted) => {}
        () = async {
            match lines_to_companion(&pipe, &link, &muted, policies, cmd_rx).await {
                SendEnd::Close => {}
                SendEnd::PipeBroken => {
                    // Reading goes on, but nobody is there to answer for the device.
                    link.console_companions.forget(link.clipboard_client);
                    std::future::pending().await
                }
            }
        } => {}
    }
}

/// Reads the pipe through a shared reference, so that it can be written meanwhile.
struct PipeReader<'a>(&'a NamedPipeServer);

impl AsyncRead for PipeReader<'_> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        loop {
            ready!(self.0.poll_read_ready(cx))?;
            match self.0.try_read(buf.initialize_unfilled()) {
                Ok(n) => {
                    buf.advance(n);
                    return Poll::Ready(Ok(()));
                }
                // Not ready after all; the next round waits.
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Poll::Ready(Err(e)),
            }
        }
    }
}

async fn write_all(pipe: &NamedPipeServer, mut bytes: &[u8]) -> io::Result<()> {
    while !bytes.is_empty() {
        pipe.writable().await?;
        match pipe.try_write(bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => bytes = &bytes[n..],
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Act on the companion's lines until it disconnects.
async fn lines_from_companion(pipe: &NamedPipeServer, link: &CompanionLink, muted: &AtomicBool) {
    // As much as the pipe hands over at once.
    let mut reader = BufReader::with_capacity(64 * 1024, PipeReader(pipe));
    let queue = Arc::new(Semaphore::new(QUEUE_BYTES));
    let mut line = Vec::new();
    loop {
        line.clear();
        // Reused for the next line, unless an unusually large one made it grow.
        line.shrink_to(2 * QUEUE_BYTES);
        match reader.read_until(b'\n', &mut line).await {
            Ok(0) => return,
            Ok(_) => {}
            Err(e) => {
                warn!("Agent IPC pipe read failed: {e:#}");
                return;
            }
        }
        while matches!(line.last().copied(), Some(b'\n' | b'\r')) {
            line.pop();
        }
        let Some(line) = IpcLine::from_slice(&line) else {
            continue;
        };
        let muted = muted.load(Ordering::Relaxed);
        if let Some(message) = handle_companion_line(link, line, pipe, muted) {
            let cost = match &message {
                Message::Binary(bytes) => bytes.len().max(MIN_BINARY_COST),
                other => other.len(),
            };
            let cost = cost.min(QUEUE_BYTES) as u32;
            let Ok(place) = queue.clone().acquire_many_owned(cost).await else {
                return;
            };
            let _ = link
                .to_ws_tx
                .send(OutboundFrame::Paced(message, place))
                .await;
        }
    }
}

/// Send the companion the server's commands and the connection status for as long as
/// that works.
async fn lines_to_companion(
    pipe: &NamedPipeServer,
    link: &CompanionLink,
    muted: &AtomicBool,
    mut policies: Vec<String>,
    mut cmd_rx: broadcast::Receiver<String>,
) -> SendEnd {
    let mut status_changes = status_changes();
    let mut console_changes = link.console_companions.0.changes.subscribe();
    // Only in case Windows did not report a session change.
    let mut recheck = interval(Duration::from_secs(5));
    recheck.set_missed_tick_behavior(MissedTickBehavior::Skip);
    // Ends clipboard requests at their deadline, or once another session is on screen.
    let mut clipboard_ticker = interval(Duration::from_millis(20));
    clipboard_ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    // The deadline of the last clipboard request sent here, or 0 with none open.
    let mut clipboard_until = 0;

    let mut last_status = None;
    let mut last_connections = 0;
    // `None` until the first look, which also replays what is being watched.
    let mut off_screen: Option<bool> = None;
    loop {
        let (status, connections) = status_and_connections(&link.ws_status);
        if !matches!(status, AgentStatus::Connected) {
            link.live.clear();
        }
        let reconnected = connections != last_connections && status == AgentStatus::Connected;
        if last_status.as_ref() != Some(&status) || reconnected {
            let mut lines = String::new();
            if last_status == Some(AgentStatus::Connected) && reconnected {
                // The time in between was too short to see here, but the other side needs
                // to know: what it told the old connection has to be repeated.
                lines.push_str(&IpcLine::ws_status(&AgentStatus::Connecting).to_line());
            }
            lines.push_str(&IpcLine::ws_status(&status).to_line());
            if let Err(e) = write_all(pipe, lines.as_bytes()).await {
                warn!("Agent IPC status write failed: {e:#}");
                return SendEnd::PipeBroken;
            }
            last_status = Some(status);
        }
        last_connections = connections;

        let now_off_screen = link
            .console_companions
            .off_screen(link.clipboard_client, pipe);
        muted.store(now_off_screen, Ordering::Relaxed);
        let before = off_screen.replace(now_off_screen);
        if before != Some(now_off_screen) {
            // Once, and also to a companion off screen: it enforces them too.
            let mut replay = std::mem::take(&mut policies);
            if now_off_screen {
                replay.push(ServerCommand::StopAudio.to_value().to_string());
            } else {
                // A new worker needs the capture; a companion ignores it, and
                // one that merely came back on screen has nothing to restart.
                let capture = before.is_none().then(|| link.live.capture()).flatten();
                replay.extend(capture.into_iter().chain(link.live.audio()));
            }
            for command in replay {
                if let Err(end) = forward_server_command(link, command, false, pipe).await {
                    return end;
                }
            }
        }

        // Commands, until there is a reason to look at the status and the screen again.
        loop {
            tokio::select! {
                // The status goes first: the capture worker stops at a lost connection, so
                // hearing of it after the new connection's commands would undo them.
                biased;
                () = changed(&mut status_changes) => break,
                () = changed(&mut console_changes) => break,
                _ = recheck.tick() => break,
                _ = clipboard_ticker.tick(), if clipboard_until > 0 => {
                    let now = session::now_ms();
                    link.clipboard_routes
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .refresh(session::active_console(), now);
                    if now >= clipboard_until {
                        clipboard_until = 0;
                    }
                }
                command = cmd_rx.recv() => match command {
                    Ok(text) => {
                        match forward_server_command(link, text, now_off_screen, pipe).await {
                            Ok(deadline) => clipboard_until = clipboard_until.max(deadline),
                            Err(end) => return end,
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(missed)) => {
                        warn!("Agent IPC: {missed} server commands were too many to keep.");
                    }
                    Err(broadcast::error::RecvError::Closed) => return SendEnd::Close,
                },
            }
        }
    }
}

/// Whether an off-screen companion still needs a command of this kind: the policies it
/// enforces, and everything that only stops or configures something.
fn reaches_everyone(kind: &str) -> bool {
    matches!(
        command_module(kind),
        None | Some(Module::AppPolicy | Module::NetworkPolicy)
    )
}

/// Act on one line from the companion: a config reload/persist request, or a message for
/// the server, which is returned if it still has to be queued.
fn handle_companion_line(
    link: &CompanionLink,
    line: IpcLine,
    pipe: &NamedPipeServer,
    off_screen: bool,
) -> Option<Message> {
    let CompanionLink {
        shared_cfg,
        config_changed_tx,
        ..
    } = link;
    match line {
        IpcLine::ConfigChanged => {
            // Reload machine config so WS URL/auth changes apply without service restart.
            let config = crate::config::load_config();
            *shared_cfg.lock().unwrap_or_else(|e| e.into_inner()) = config;
            config_changed_tx.send_modify(|n| *n = n.wrapping_add(1));
            None
        }
        IpcLine::PersistConfig { config } => {
            // The unprivileged user session can't write %ProgramData%\Vantyr;
            // persist on its behalf with the service's SYSTEM rights. No
            // `config_changed` here: connection-relevant changes (URL/token)
            // arrive with a separate ConfigChanged nudge.
            match crate::config::save_config(&config) {
                Ok(()) => {
                    if let Ok(mut g) = shared_cfg.lock() {
                        *g = *config;
                    }
                    info!("Persisted machine config on behalf of user session.");
                }
                Err(e) => warn!("Failed to persist config from user session: {e:#}"),
            }
            None
        }
        _ if off_screen => None,
        other => {
            let message = other.into_message()?;
            if let Message::Text(text) = &message {
                if let Some(value) = clipboard_result(text) {
                    send_clipboard_result(link, &value, text, pipe);
                    return None;
                }
            }
            Some(message)
        }
    }
}

/// `text` as JSON, if there is a clipboard result in it.
fn clipboard_result(text: &str) -> Option<serde_json::Value> {
    // Most messages can be told apart without parsing them, and a file chunk is large.
    // JSON can write these letters only as they are or as \u escapes.
    if !text.contains("clipboard_result") && !text.contains("\\u") {
        return None;
    }
    serde_json::from_str(text)
        .ok()
        .filter(session::contains_result)
}

/// Pass on a clipboard result if this connection was asked for it.
fn send_clipboard_result(
    link: &CompanionLink,
    value: &serde_json::Value,
    text: &str,
    pipe: &NamedPipeServer,
) {
    // Kernel-derived pipe identity, not fields supplied by the companion.
    let session = if link.clipboard_trusted {
        session::pipe_user_session(pipe)
    } else {
        None
    };
    let allowed = link
        .clipboard_routes
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .result_allowed(
            value,
            link.clipboard_client,
            session,
            session::active_console(),
            session::now_ms(),
        );
    if allowed && session::console_current(value) {
        // Never wait with sensitive content queued behind telemetry.
        let _ = link
            .to_ws_tx
            .try_send(OutboundFrame::Text(text.to_string()));
    }
}

/// The one field of a server command that decides where it goes.
#[derive(serde::Deserialize)]
struct CommandKind<'a> {
    #[serde(rename = "type", borrow, default)]
    kind: Cow<'a, str>,
}

/// Write one server command down to the companion, after clipboard routing. An
/// off-screen companion gets only what [`reaches_everyone`].
///
/// Returns the deadline of a clipboard request, or 0.
async fn forward_server_command(
    link: &CompanionLink,
    mut text: String,
    off_screen: bool,
    pipe: &NamedPipeServer,
) -> Result<u64, SendEnd> {
    // Reads past the other fields without building them.
    let Ok(CommandKind { kind }) = serde_json::from_str(&text) else {
        return Ok(0);
    };
    let clipboard = matches!(
        &*kind,
        "ClipboardRead" | "ClipboardWrite" | "ClipboardCancel"
    );
    if off_screen && !reaches_everyone(&kind) {
        return Ok(0);
    }
    if clipboard {
        return forward_clipboard_command(link, text, pipe).await;
    }
    text.push('\n');
    if let Err(e) = write_all(pipe, text.as_bytes()).await {
        warn!("Agent IPC pipe write failed: {e:#}");
        return Err(SendEnd::PipeBroken);
    }
    Ok(0)
}

async fn forward_clipboard_command(
    link: &CompanionLink,
    mut text: String,
    pipe: &NamedPipeServer,
) -> Result<u64, SendEnd> {
    let CompanionLink {
        clipboard_routes,
        clipboard_client,
        clipboard_trusted,
        ..
    } = link;
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Ok(0);
    };
    let session = if *clipboard_trusted {
        session::pipe_user_session(pipe)
    } else {
        None
    };
    let allowed = clipboard_routes
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .command_allowed(
            &value,
            *clipboard_client,
            session,
            session::active_console(),
            session::now_ms(),
        );
    // Filter BEFORE any bytes (including write text) reach the pipe.
    if !allowed {
        return Ok(0);
    }
    text.push('\n');
    if value["type"] == "ClipboardCancel" {
        if let Err(e) = write_all(pipe, text.as_bytes()).await {
            warn!("Agent IPC pipe write failed: {e:#}");
            return Err(SendEnd::PipeBroken);
        }
        return Ok(0);
    }
    // `command_allowed` only admits clipboard commands with a valid request id.
    let Some(id) = value["request_id"]
        .as_str()
        .and_then(|id| id.parse::<uuid::Uuid>().ok())
    else {
        return Ok(0);
    };
    let deadline = value["__clipboard_deadline_ms"].as_u64().unwrap_or(0);
    let remaining = Duration::from_millis(deadline.saturating_sub(session::now_ms()));
    let abandoned = async {
        loop {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let owned = clipboard_routes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .owns(
                    id,
                    *clipboard_client,
                    session,
                    session::active_console(),
                    session::now_ms(),
                );
            if !owned {
                break;
            }
        }
    };
    tokio::select! {
        result = tokio::time::timeout(remaining, write_all(pipe, text.as_bytes())) => {
            match result {
                Ok(Ok(())) => Ok(deadline),
                Ok(Err(_)) => Err(SendEnd::PipeBroken),
                Err(_) => Err(SendEnd::Close),
            }
        }
        () = abandoned => Err(SendEnd::Close),
    }
}
