//! SYSTEM capture worker (Windows).
//!
//! Launched by the Session 0 service as **LocalSystem** into the active console
//! session (`--capture-worker`). It exists precisely to solve the lock-screen
//! gap: the ordinary user-session companion is pinned to the `Default` desktop
//! with the user's token and can neither see nor drive the secure `Winlogon`
//! desktop, and before anyone signs in there is no user token at all — so the
//! companion isn't even running yet. This worker, being SYSTEM in the console
//! session, is present from the sign-in screen onward and re-attaches its
//! capture and input threads to whichever desktop currently owns input.
//!
//! Wiring: it is just another client of the service's `AGENT_IPC` pipe. It
//! receives the same server-command broadcast as the companion, but acts only on
//! `start_capture` / `stop_capture` and remote-input commands; screen frames go
//! back to the service (and on to the dashboard) as `WsBinaryB64` IPC lines. The
//! companion suppresses those same commands (see [`crate::host::role`]) so exactly one
//! process captures each monitor.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::ClientOptions;
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::capture::screen::CaptureSettings;
use crate::commands::ServerCommand;
use crate::input::remote::{supersedes_move, InputController};

/// Frames waiting for the pipe besides the one being written. Capture skips pictures
/// while there is no room, so any more would only be older by the time they arrive.
const FRAME_QUEUE: usize = 1;

/// How often the input thread looks for a desktop switch or a withdrawn permission.
const INPUT_CHECK: Duration = Duration::from_millis(100);

/// Input from an earlier session is dropped; see [`Input::Command`].
static INPUT_SESSION: AtomicU64 = AtomicU64::new(0);
/// Somebody watches, so input is likely to follow.
static WATCHED: AtomicBool = AtomicBool::new(false);

/// What the pipe reader hands to the input thread.
enum Input {
    /// A remote input command, and the session it arrived in.
    Command { session: u64, command: Value },
    /// The dashboard is gone: let go of everything that is held.
    Disconnect,
}

/// Entry point for `--capture-worker`. Never returns under normal operation; it
/// reconnects to the service pipe forever (the service kills this process by
/// image name on stop / update).
pub fn run() {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            warn!("Capture worker: failed to build runtime: {e}");
            return;
        }
    };

    rt.block_on(async {
        // Dedicated OS thread for input injection: SendInput targets the desktop
        // its calling thread is attached to, so injection must run on a thread
        // that follows the input desktop — not a shared async worker.
        let (input_tx, input_rx) = std::sync::mpsc::channel::<Input>();
        std::thread::Builder::new()
            .name("worker-input".into())
            .spawn(move || input_thread(input_rx))
            .ok();

        loop {
            if let Err(e) = run_session(&input_tx).await {
                warn!("Capture worker session ended: {e:#}");
            }
            // Service may be restarting or the pipe briefly unavailable; retry.
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    });
}

/// One connection to the service IPC pipe: read commands, stream frames back.
async fn run_session(input_tx: &Sender<Input>) -> anyhow::Result<()> {
    let pipe = ClientOptions::new()
        .open(crate::host::ipc::AGENT_IPC_PIPE_NAME)
        .map_err(|e| anyhow::anyhow!("open agent IPC pipe: {e}"))?;
    info!("Capture worker connected to service IPC.");

    let (pipe_r, mut pipe_w) = tokio::io::split(pipe);
    let mut reader = BufReader::new(pipe_r);

    INPUT_SESSION.fetch_add(1, Ordering::SeqCst);
    // Frames from the capture thread → base64 IPC lines on the pipe.
    let (frame_tx, mut frame_rx) = mpsc::channel::<Vec<u8>>(FRAME_QUEUE);
    let writer = tokio::spawn(async move {
        while let Some(frame) = frame_rx.recv().await {
            let line = crate::host::ipc::outbound_binary_line(&frame);
            if pipe_w.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            if pipe_w.flush().await.is_err() {
                break;
            }
        }
    });

    // Current capture generation's stop flag (replaced on each start_capture).
    let mut capture_stop: Option<Arc<AtomicBool>> = None;

    let mut buf = Vec::new();
    let result = loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) => break Ok(()), // pipe closed
            Ok(_) => {}
            Err(e) => break Err(anyhow::anyhow!("pipe read: {e}")),
        }
        while matches!(buf.last().copied(), Some(b'\n' | b'\r')) {
            buf.pop();
        }
        if buf.is_empty() {
            continue;
        }

        let Ok(val) = serde_json::from_slice::<Value>(&buf) else {
            continue;
        };
        // The service's own connection status. Its other lines are not commands, so
        // they are refused below.
        if val["type"] == "ws_status" {
            if val["status"].as_str().is_some_and(|s| s != "Connected") {
                end_input_session(input_tx);
                stop_capture(&mut capture_stop);
            }
            continue;
        }
        if !crate::permissions::command_allowed(&val) {
            continue;
        }
        match ServerCommand::parse(&val) {
            ServerCommand::StartCapture(request) => {
                let Ok(generation) = serde_json::from_value::<crate::permissions::Generation>(
                    val["__module_generation"].clone(),
                ) else {
                    continue;
                };
                if request.live_tuning {
                    crate::capture::screen::tune(&request, generation, capture_stop.as_ref());
                    continue;
                }
                let mut settings = CaptureSettings::from_request(&request);
                // The whole point of this process: follow the input desktop.
                settings.follow_input_desktop = true;

                stop_capture(&mut capture_stop);
                let stop = Arc::new(AtomicBool::new(false));
                match crate::capture::screen::start_capture(
                    frame_tx.clone(),
                    stop.clone(),
                    settings,
                    generation,
                ) {
                    Ok(()) => {
                        capture_stop = Some(stop);
                        WATCHED.store(true, Ordering::Relaxed);
                        info!(
                            "Capture worker: streaming (jpeg_q={}, interval_ms={}).",
                            settings.jpeg_quality, settings.interval_ms
                        );
                    }
                    Err(e) => warn!("Capture worker: failed to start capture: {e:#}"),
                }
            }
            ServerCommand::StopCapture => {
                if stop_capture(&mut capture_stop) {
                    info!("Capture worker: capture stopped (no viewers).");
                }
            }
            // The service asks Windows for the first; the user's companion shows the other.
            ServerCommand::CtrlAltDel | ServerCommand::Notify => {}
            // Remote input: hand it to the desktop-following input thread.
            command if command.module() == Some(crate::permissions::Module::RemoteInput) => {
                let _ = input_tx.send(Input::Command {
                    session: INPUT_SESSION.load(Ordering::SeqCst),
                    command: val,
                });
            }
            // The rest is for the companion.
            _ => {}
        }
    };

    end_input_session(input_tx);
    // Tear down this generation's capture before reconnecting.
    stop_capture(&mut capture_stop);
    drop(frame_tx);
    let _ = writer.await;
    result
}

/// Nothing sent so far may be carried out any more.
fn end_input_session(input_tx: &Sender<Input>) {
    INPUT_SESSION.fetch_add(1, Ordering::SeqCst);
    let _ = input_tx.send(Input::Disconnect);
}

/// Stop the capture that runs. `false` when there is none.
fn stop_capture(capture_stop: &mut Option<Arc<AtomicBool>>) -> bool {
    WATCHED.store(false, Ordering::Relaxed);
    let Some(stop) = capture_stop.take() else {
        return false;
    };
    stop.store(true, Ordering::Relaxed);
    true
}

/// The input controller on whichever desktop has the input.
///
/// `SetThreadDesktop` is rejected once a thread owns windows, and `Enigo` may
/// create a message window bound to its desktop — so on every desktop switch we
/// drop the controller *before* re-attaching, then build a fresh one on the new
/// desktop.
struct DesktopInput {
    attachment: Option<crate::capture::secure_desktop::DesktopAttachment>,
    controller: Option<InputController>,
    /// Keeping up with desktop switches. Not before the first command, nor once
    /// nobody watches any more.
    following: bool,
    session: u64,
}

impl DesktopInput {
    fn new() -> Self {
        Self {
            attachment: None,
            controller: None,
            following: false,
            session: INPUT_SESSION.load(Ordering::SeqCst),
        }
    }

    /// Move to the desktop that has the input now. `false` when it changed since the
    /// last command, or cannot be reached.
    fn follow(&mut self) -> bool {
        let first = !self.following;
        if let (false, Some(attached), Some(_)) = (first, &self.attachment, &self.controller) {
            let current = crate::capture::secure_desktop::input_desktop_name();
            if current.is_some_and(|current| attached.name() == current) {
                return true;
            }
        }
        if !first {
            crate::capture::geometry::invalidate_current();
        }
        self.release_all();
        // Controller first so no window keeps us bound to the old desktop.
        self.controller = None;
        self.following = false;
        match crate::capture::secure_desktop::attach_current_thread_to_input_desktop() {
            Ok(attachment) => {
                info!(
                    "Capture worker: input attached to desktop '{}'.",
                    attachment.name()
                );
                // Closes the previous desktop, which works only now that this thread
                // has left it.
                self.attachment = Some(attachment);
            }
            Err(e) => {
                warn!("Capture worker: cannot attach input desktop: {e:#}");
                return false;
            }
        }
        self.following = true;
        match InputController::new() {
            Ok(controller) => self.controller = Some(controller),
            Err(e) => warn!("Capture worker: input controller init failed: {e:#}"),
        }
        first && self.controller.is_some()
    }

    /// Stop following until the next command. `false` while something is still held.
    fn rest(&mut self) -> bool {
        if self.controller.as_ref().is_some_and(|c| !c.is_idle()) {
            return false;
        }
        self.controller = None;
        self.following = false;
        true
    }

    /// Let go of what an ended session or a withdrawn permission left held.
    fn release_stale(&mut self) {
        let session = INPUT_SESSION.load(Ordering::SeqCst);
        if session != self.session {
            self.release_all();
            self.session = session;
        }
        if let Some(controller) = self.controller.as_mut() {
            controller.cleanup_revoked();
        }
    }

    fn release_all(&mut self) {
        if let Some(controller) = self.controller.as_mut() {
            controller.release_all();
        }
    }

    fn is_dragging(&self) -> bool {
        self.controller
            .as_ref()
            .is_some_and(InputController::is_dragging)
    }
}

/// The last of the mouse moves that wait in a row, starting with `command`, and
/// whatever else had to be taken from the queue to find it.
fn latest_move(rx: &Receiver<Input>, session: u64, mut command: Value) -> (Value, Option<Input>) {
    while command["type"] == "MouseMove" {
        match rx.try_recv() {
            Ok(Input::Command {
                session: newer_session,
                command: newer,
            }) if newer_session == session && supersedes_move(&newer, &command) => command = newer,
            Ok(other) => return (command, Some(other)),
            Err(_) => break,
        }
    }
    (command, None)
}

/// Carries out input commands, one after the other, on the desktop that has the input.
fn input_thread(rx: Receiver<Input>) {
    let mut desktop = DesktopInput::new();
    let mut waiting = None;
    loop {
        let received = match waiting.take() {
            Some(input) => Ok(input),
            // Nothing to follow or to let go of: sleep until there is a command.
            None if !desktop.following => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            None => rx.recv_timeout(INPUT_CHECK),
        };
        desktop.release_stale();
        let (session, mut command) = match received {
            Ok(Input::Command { session, command }) => (session, command),
            Ok(Input::Disconnect) => {
                desktop.release_all();
                continue;
            }
            Err(RecvTimeoutError::Timeout) => {
                // Follow a lock or an admin prompt as it appears, or the first key there is lost.
                if WATCHED.load(Ordering::Relaxed) || !desktop.rest() {
                    desktop.follow();
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };
        if session != INPUT_SESSION.load(Ordering::SeqCst) {
            continue;
        }
        if !desktop.is_dragging() {
            (command, waiting) = latest_move(&rx, session, command);
        }
        // A command sent just as the desktop changed was meant for the previous one.
        if !desktop.follow() {
            continue;
        }
        if let Some(controller) = desktop.controller.as_mut() {
            if !crate::permissions::allowed(crate::permissions::Module::RemoteInput) {
                continue;
            }
            if let Err(e) = controller.handle(command) {
                warn!("Capture worker: control command error: {e:#}");
            }
        }
    }
}
