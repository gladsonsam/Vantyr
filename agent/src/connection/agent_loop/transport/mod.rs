//! The session's message channels. On Windows the companion talks to the
//! Session 0 service over the IPC pipe and the service owns the WebSocket; on
//! Linux the agent runs the WebSocket client itself.

use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, OwnedSemaphorePermit};
use tokio_tungstenite::tungstenite::Message;

use crate::config::{AgentStatus, Config};

#[cfg(not(windows))]
mod linux;
#[cfg(windows)]
mod windows;
#[cfg(not(windows))]
use self::linux as imp;
#[cfg(windows)]
use self::windows as imp;

/// A live screen or sound frame, and the place it holds until it is written. Whoever
/// sends them waits for a place, so that they never queue up on a slow connection.
pub(super) type LiveFrame = (Vec<u8>, OwnedSemaphorePermit);

pub(super) struct SessionChannels {
    /// Inbound server commands.
    pub(super) in_rx: mpsc::Receiver<Message>,
    /// Everything for the server except live frames.
    pub(super) out_tx: mpsc::Sender<Message>,
    pub(super) live_tx: mpsc::Sender<LiveFrame>,
    /// Drains both; ends once every `out_tx` is gone. May be aborted.
    pub(super) writer: tokio::task::JoinHandle<()>,
}

/// What the writer sends next. `None` once every `out_tx` is gone.
async fn next_outbound(
    out_rx: &mut mpsc::Receiver<Message>,
    live_rx: &mut mpsc::Receiver<LiveFrame>,
) -> Option<(Message, Option<OwnedSemaphorePermit>)> {
    tokio::select! {
        message = out_rx.recv() => message.map(|message| (message, None)),
        Some((frame, place)) = live_rx.recv() => Some((Message::binary(frame), Some(place))),
    }
}

/// Open the session's channels for the current platform.
pub(super) async fn connect(
    shared_cfg: &Arc<Mutex<Config>>,
    status: &Arc<Mutex<AgentStatus>>,
    config_rx: &tokio::sync::watch::Receiver<Option<Config>>,
) -> anyhow::Result<SessionChannels> {
    imp::connect(shared_cfg, status, config_rx).await
}
