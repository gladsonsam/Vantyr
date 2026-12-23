//! One established server WebSocket: the hello frames, the loop that relays frames both
//! ways, and admission of the commands the server sends.

use std::pin::pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, watch};
use tokio::time::{interval, Instant, Interval, MissedTickBehavior};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;
use tracing::{info, warn};

use super::backlog::Backlog;
use super::{
    agent_info_message, auth_rejected_message, CommandFeed, OutboundFrame, Target, WsClientOpts,
};
use crate::config::{AgentStatus, Config};
use crate::connection::reconnect::{changed, set_status};

/// How long the server may leave a ping unanswered before the connection counts as dead.
const PING_PATIENCE: Duration = Duration::from_secs(60);
/// The same after this device slept or its network changed, from when the ping is written:
/// the connection may well be gone, and nothing else would say so.
const PROBE_PATIENCE: Duration = Duration::from_secs(20);

/// What a live connection shares with the reconnect loop that owns it.
pub(super) struct Link<'a> {
    pub(super) status: &'a Mutex<AgentStatus>,
    pub(super) shared_cfg: &'a Mutex<Config>,
    pub(super) target: &'a Target,
    pub(super) outbound_rx: &'a mut mpsc::Receiver<OutboundFrame>,
    /// Sent first, and keeps the frame that was being written when the connection ended.
    pub(super) backlog: &'a mut Backlog,
    pub(super) commands: &'a CommandFeed,
    pub(super) stop_rx: &'a mut watch::Receiver<bool>,
    pub(super) config_changed_rx: &'a mut watch::Receiver<u64>,
    pub(super) network_rx: &'a mut watch::Receiver<u64>,
    pub(super) opts: &'a WsClientOpts,
}

/// Why a connection ended.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum End {
    /// It broke, the server closed it, or this client is stopping.
    Lost,
    /// The configuration now points at another server or identity.
    TargetChanged,
    /// The server removed this agent, with the `"type"` it said so in (`agent_deleted` /
    /// `agent_credentials_revoked`, ahead of Close): reconnecting is pointless.
    Removed(String),
}

/// Run one connection until it ends.
pub(super) async fn serve<S>(link: Link<'_>, ws_stream: WebSocketStream<S>) -> End
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let Link {
        status,
        shared_cfg,
        target,
        outbound_rx,
        backlog,
        commands,
        stop_rx,
        config_changed_rx,
        network_rx,
        opts,
    } = link;

    let (ws_tx, mut ws_rx) = ws_stream.split();
    // This client's own messages, which go ahead of queued telemetry and screen frames.
    let (control, control_rx) = mpsc::unbounded_channel();

    // The server accepts no device command before it knows the grants, so they go first.
    let mut grants = crate::permissions::load_shared().unwrap_or_default();
    let mut grant_report = grants.wire();
    let _ = control.send(Message::text(grant_report.to_string()));

    // Beside the loop rather than in it: a large frame on a slow link must not keep the
    // server's commands waiting.
    let pings_written = AtomicU64::new(0);
    let writer = write_frames(ws_tx, control_rx, outbound_rx, backlog, &pings_written);
    let mut writer = pin!(writer);

    let mut checks = ticker(Duration::from_millis(250));
    let mut pings = ticker(Duration::from_secs(20));
    // Ticks at once, which sends the first `agent_info`.
    let mut agent_info = ticker(Duration::from_secs(opts.agent_info_interval_secs.max(1)));
    let mut liveness = Liveness::new(SystemTime::now());

    // Set when the server tells us this agent was deleted / revoked. The socket is about
    // to drop; what matters is that the caller does not reconnect.
    let mut removed_by_server = None;

    let end = loop {
        tokio::select! {
            () = &mut writer => break End::Lost,
            () = changed(stop_rx) => {
                if *stop_rx.borrow() {
                    break End::Lost;
                }
            }
            () = changed(config_changed_rx) => {
                if Target::current(shared_cfg) != *target {
                    info!("Config changed; reconnecting WebSocket with updated settings.");
                    break End::TargetChanged;
                }
            }
            () = changed(network_rx) => {
                liveness.probe(Instant::now());
                let _ = control.send(ping());
            }
            _ = checks.tick() => {
                if liveness.slept(SystemTime::now()) {
                    liveness.probe(Instant::now());
                    let _ = control.send(ping());
                }
                liveness.written(pings_written.load(Ordering::Relaxed), Instant::now());
                if liveness.is_dead(Instant::now()) {
                    warn!("WS server stopped answering; reconnecting.");
                    break End::Lost;
                }
                let current = crate::permissions::load_shared().unwrap_or_default();
                if !Arc::ptr_eq(&current, &grants) {
                    grants = current;
                    let report = grants.wire();
                    if report != grant_report {
                        grant_report = report;
                        let _ = control.send(Message::text(grant_report.to_string()));
                    }
                }
            }
            _ = pings.tick() => {
                liveness.pinged(Instant::now());
                let _ = control.send(ping());
            }
            _ = agent_info.tick(), if opts.agent_info_interval_secs > 0 => {
                // Collecting takes a while, and nothing here waits for it.
                let control = control.clone();
                let run_context = opts.run_context;
                tokio::spawn(async move {
                    if let Some(message) = agent_info_message(run_context).await {
                        let _ = control.send(message);
                    }
                });
            }
            message = ws_rx.next() => {
                liveness.heard();
                match message {
                    None | Some(Ok(Message::Close(_))) => break End::Lost,
                    Some(Err(e)) => {
                        warn!("WS read error: {e:#}");
                        break End::Lost;
                    }
                    Some(Ok(Message::Text(text))) => {
                        let parsed = serde_json::from_str::<serde_json::Value>(&text).ok();
                        // Sent just before the server drops a deleted / revoked agent.
                        // Still forwarded, so the companion / UI sees the same reason.
                        if let Some(kind) = parsed.as_ref().and_then(removal_notice) {
                            warn!(
                                "Server removed this agent ({kind}); stopping reconnects until re-enrolled."
                            );
                            set_status(status, AgentStatus::Error(auth_rejected_message(401)));
                            removed_by_server = Some(kind.to_string());
                        }
                        match parsed {
                            Some(message) => {
                                if let Some(command) = admit(message, &control).await {
                                    let kind = command["type"].as_str().unwrap_or_default();
                                    commands.send(kind, command.to_string());
                                }
                            }
                            None => commands.send("", text.to_string()),
                        }
                    }
                    // tungstenite answers pings itself; the server sends no binary frames.
                    Some(Ok(_)) => {}
                }
            }
        }
    };

    match (end, removed_by_server) {
        (End::TargetChanged, _) => End::TargetChanged,
        (_, Some(kind)) => End::Removed(kind),
        (end, None) => end,
    }
}

/// An interval that skips the ticks it missed instead of catching up.
fn ticker(period: Duration) -> Interval {
    let mut ticker = interval(period);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    ticker
}

fn ping() -> Message {
    Message::Ping(Vec::new().into())
}

/// Write frames until the socket fails or `outbound_rx` closes. Every frame passes the
/// permission fence at the last moment, however long it was queued. Counts the pings.
async fn write_frames<S>(
    mut ws_tx: SplitSink<WebSocketStream<S>, Message>,
    mut control_rx: mpsc::UnboundedReceiver<Message>,
    outbound_rx: &mut mpsc::Receiver<OutboundFrame>,
    backlog: &mut Backlog,
    pings_written: &AtomicU64,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    loop {
        // `_place` is given back once the frame is written.
        let (message, _place) = if let Ok(message) = control_rx.try_recv() {
            if !write_control(&mut ws_tx, message, pings_written).await {
                return;
            }
            continue;
        } else if let Some(message) = backlog.pop() {
            (message, None)
        } else {
            tokio::select! {
                biased;
                Some(message) = control_rx.recv() => {
                    if !write_control(&mut ws_tx, message, pings_written).await {
                        return;
                    }
                    continue;
                }
                frame = outbound_rx.recv() => match frame {
                    Some(frame) => frame.into_parts(),
                    None => return,
                },
            }
        };
        backlog.sending(&message);
        if !write(&mut ws_tx, message).await {
            return;
        }
        backlog.sent();
    }
}

/// [`write`] one of this client's own messages.
async fn write_control<S>(
    ws_tx: &mut SplitSink<WebSocketStream<S>, Message>,
    message: Message,
    pings_written: &AtomicU64,
) -> bool
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let pings = u64::from(message.is_ping());
    let ok = write(ws_tx, message).await;
    pings_written.fetch_add(pings, Ordering::Relaxed);
    ok
}

/// Write one frame, unless the fence drops it. `false` when the socket failed.
async fn write<S>(ws_tx: &mut SplitSink<WebSocketStream<S>, Message>, message: Message) -> bool
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    match crate::permissions::prepare_message(message) {
        Some(message) => ws_tx.send(message).await.is_ok(),
        None => true,
    }
}

/// Notices a connection that is gone without anyone having said so.
struct Liveness {
    /// Something must arrive from the server before this.
    answer_due: Option<Instant>,
    /// How many pings were queued.
    pings: u64,
    /// Which of them asks whether a connection in doubt still works, until something
    /// arrives.
    probe: Option<u64>,
    last_check: SystemTime,
}

impl Liveness {
    fn new(now: SystemTime) -> Self {
        Self {
            answer_due: None,
            pings: 0,
            probe: None,
            last_check: now,
        }
    }

    /// A ping was queued. An earlier unanswered one keeps its deadline.
    fn pinged(&mut self, now: Instant) {
        self.pings += 1;
        self.answer_due.get_or_insert(now + PING_PATIENCE);
    }

    /// The ping queued now asks whether a connection in doubt still works. It may have to
    /// wait for a large frame to be written, so its shorter deadline starts in
    /// [`Self::written`].
    fn probe(&mut self, now: Instant) {
        self.pinged(now);
        self.probe.get_or_insert(self.pings);
    }

    /// `pings` of the queued pings are written.
    fn written(&mut self, pings: u64, now: Instant) {
        if self.probe.is_some_and(|probe| pings >= probe) {
            let due = now + PROBE_PATIENCE;
            // Only ever sooner, however often this is called.
            self.answer_due = Some(self.answer_due.map_or(due, |known| known.min(due)));
        }
    }

    fn heard(&mut self) {
        self.answer_due = None;
        self.probe = None;
    }

    /// Whether this device slept since the last call, going by the clock having jumped.
    fn slept(&mut self, now: SystemTime) -> bool {
        let gap = now.duration_since(self.last_check).unwrap_or_default();
        self.last_check = now;
        let slept = gap > Duration::from_secs(5);
        if slept && self.probe.is_none() {
            // A routine ping's time ran on while nothing could answer it.
            self.answer_due = None;
        }
        slept
    }

    fn is_dead(&self, now: Instant) -> bool {
        self.answer_due.is_some_and(|due| now >= due)
    }
}

/// The `"type"` of a server message that says this agent was removed, if it is one.
fn removal_notice(message: &serde_json::Value) -> Option<&str> {
    message
        .get("type")?
        .as_str()
        .filter(|kind| matches!(*kind, "agent_deleted" | "agent_credentials_revoked"))
}

/// Admit one server message for forwarding to the companion: a `disable_module` is
/// answered here (never forwarded), a command that fails admission is dropped, and
/// clipboard commands get a local deadline.
async fn admit(
    message: serde_json::Value,
    control: &mpsc::UnboundedSender<Message>,
) -> Option<serde_json::Value> {
    if message["type"] == "disable_module" {
        let ack = crate::permissions::disable_and_wait(&message).await;
        let _ = control.send(Message::text(ack.to_string()));
        return None;
    }
    let mut message = crate::permissions::admit_command(message)?;
    if matches!(
        message["type"].as_str(),
        Some("ClipboardRead" | "ClipboardWrite")
    ) {
        crate::input::clipboard::pin_request(&mut message);
    }
    Some(message)
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tokio_tungstenite::tungstenite::protocol::Role;

    use super::*;

    #[test]
    fn only_removal_notices_are_recognised() {
        assert_eq!(
            removal_notice(&json!({"type": "agent_deleted"})),
            Some("agent_deleted")
        );
        assert_eq!(
            removal_notice(&json!({"type": "agent_credentials_revoked", "reason": "x"})),
            Some("agent_credentials_revoked")
        );
        assert_eq!(removal_notice(&json!({"type": "RequestInfo"})), None);
        assert_eq!(removal_notice(&json!({"type": 7})), None);
        assert_eq!(removal_notice(&json!("agent_deleted")), None);
    }

    #[test]
    fn an_unanswered_ping_ends_the_connection() {
        let start = Instant::now();
        let mut liveness = Liveness::new(SystemTime::now());
        assert!(!liveness.is_dead(start + PING_PATIENCE * 2));

        liveness.pinged(start);
        // Later pings do not move the deadline.
        liveness.pinged(start + PING_PATIENCE / 2);
        assert!(!liveness.is_dead(start + PING_PATIENCE / 2));
        assert!(liveness.is_dead(start + PING_PATIENCE));

        liveness.heard();
        assert!(!liveness.is_dead(start + PING_PATIENCE));
    }

    #[test]
    fn after_sleep_the_connection_gets_a_new_and_shorter_chance() {
        let start = Instant::now();
        let clock = SystemTime::now();
        let mut liveness = Liveness::new(clock);
        assert!(!liveness.slept(clock + Duration::from_secs(1)));

        liveness.pinged(start);
        let woke = start + Duration::from_secs(3600);
        assert!(liveness.slept(clock + Duration::from_secs(3600)));
        liveness.probe(woke);
        liveness.written(2, woke);
        assert!(!liveness.is_dead(woke));
        assert!(liveness.is_dead(woke + PROBE_PATIENCE));
        // A clock set back is not sleep.
        assert!(!liveness.slept(clock));
    }

    #[test]
    fn a_probe_waiting_behind_a_large_frame_is_not_overdue() {
        let start = Instant::now();
        let mut liveness = Liveness::new(SystemTime::now());
        liveness.probe(start);
        liveness.written(0, start + PROBE_PATIENCE);
        assert!(!liveness.is_dead(start + PROBE_PATIENCE));
        // A socket that takes nothing at all is dead too.
        assert!(liveness.is_dead(start + PING_PATIENCE));

        let written = start + PROBE_PATIENCE + Duration::from_secs(2);
        liveness.written(1, written);
        assert!(!liveness.is_dead(written));
        assert!(liveness.is_dead(written + PROBE_PATIENCE));
    }

    #[test]
    fn another_probe_does_not_extend_a_pending_one() {
        let start = Instant::now();
        let clock = SystemTime::now();
        let mut liveness = Liveness::new(clock);
        liveness.probe(start);
        liveness.written(1, start);

        let later = start + PROBE_PATIENCE / 2;
        liveness.probe(later);
        assert!(liveness.slept(clock + Duration::from_secs(60)));
        liveness.probe(later);
        liveness.written(3, later);
        assert!(liveness.is_dead(start + PROBE_PATIENCE));

        liveness.heard();
        liveness.written(3, later);
        assert!(!liveness.is_dead(start + PING_PATIENCE * 2));
    }

    #[test]
    fn a_frame_stuck_in_the_socket_neither_blocks_commands_nor_gets_lost() {
        let run = async {
            let (ours, theirs) = tokio::io::duplex(64 * 1024);
            let ours = WebSocketStream::from_raw_socket(ours, Role::Client, None).await;
            let mut server = WebSocketStream::from_raw_socket(theirs, Role::Server, None).await;

            let stuck = json!({"type": "telemetry", "data": "x".repeat(200_000)}).to_string();
            let (outbound_tx, mut outbound_rx) = mpsc::channel(4);
            outbound_tx
                .send(OutboundFrame::Text(stuck.clone()))
                .await
                .unwrap();
            let commands = CommandFeed::default();
            let (_, mut inbound_rx) = commands.subscribe();
            let (stop_tx, mut stop_rx) = watch::channel(false);
            let (_config_tx, mut config_changed_rx) = watch::channel(0);
            let (_network_tx, mut network_rx) = watch::channel(0);
            let status = Mutex::new(AgentStatus::Connected);
            let shared_cfg = Mutex::new(Config::default());
            let target = Target::current(&shared_cfg);
            let mut backlog = Backlog::new(10);

            let link = Link {
                status: &status,
                shared_cfg: &shared_cfg,
                target: &target,
                outbound_rx: &mut outbound_rx,
                backlog: &mut backlog,
                commands: &commands,
                stop_rx: &mut stop_rx,
                config_changed_rx: &mut config_changed_rx,
                network_rx: &mut network_rx,
                opts: &WsClientOpts {
                    agent_info_interval_secs: 0,
                    ..Default::default()
                },
            };
            // The server never reads, so the frame cannot get through.
            let (end, ()) = tokio::join!(serve(link, ours), async {
                server.send(Message::text("hello")).await.unwrap();
                let received = tokio::time::timeout(Duration::from_secs(10), inbound_rx.recv());
                assert_eq!(received.await.unwrap().unwrap(), "hello");
                stop_tx.send(true).unwrap();
            });
            assert_eq!(end, End::Lost);
            assert_eq!(backlog.pop(), Some(Message::text(stuck)));
        };
        crate::permissions::with_test_store(&crate::permissions::State::default(), || {
            tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .unwrap()
                .block_on(run);
        });
    }
}
