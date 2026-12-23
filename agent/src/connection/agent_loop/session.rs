//! One connected session: the select loop that fans telemetry, commands, frames and
//! Recall keyframes between the local IPC channel and the server.
//!
//! [`run_session`] owns the channels and tickers the `select!` polls. Everything its
//! branches share and mutate (pending telemetry, AFK state, trackers, the input
//! controller, the capture stop-flags) lives in [`Session`], with one method per
//! branch, so each branch reads on its own.

use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::pin::Pin;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::Duration;

use anyhow::Result;
use tokio::sync::{mpsc, Semaphore};
use tokio::time::{interval, interval_at, Instant, MissedTickBehavior, Sleep};
use tokio_tungstenite::tungstenite::Message;
use tracing::warn;

use super::events::{
    flush_events, push_window_focus, send_app_icon_once, send_session_hello, CLOSED_OUTBOUND,
};
use super::history::{
    handle_history_ack, pump_history_spool, InFlightFrame, RecallPipeline,
    HISTORY_PUMP_INTERVAL_SECS,
};
use super::transport::LiveFrame;
use super::url_session::{UrlSample, UrlTracker};
use super::{now_epoch_ms, FRAME_CHANNEL_CAP};
use crate::config::{AgentStatus, Config};
use crate::connection::reconnect::status_and_connections;
use crate::input::remote::InputController;
use crate::inventory::system_info::{self, MetricsSampler};
use crate::outbound::{self, telemetry};
use crate::permissions::{Generation, Module, State};
use crate::platform::activity_tracker::WindowTracker;
use crate::platform::keyboard_monitor::InputEvent;

/// The session's one short timer: grant changes, the foreground window and sending the
/// queued telemetry share it, so that an idle machine is woken once and not three times.
const TICK_INTERVAL_MS: u64 = 200;
/// The same while the user is AFK and nothing live is running.
const TICK_AFK_INTERVAL_MS: u64 = 500;

/// How often to sample the active browser URL (UIAutomation-backed).
const URL_POLL_INTERVAL_SECS: u64 = 2;

/// The same while AFK (saves laptop CPU/battery; resumes instantly on activity).
const URL_POLL_AFK_INTERVAL_SECS: u64 = 10;

/// How often to sample CPU/memory/disk for the health-history feature.
const METRICS_INTERVAL_SECS: u64 = 60;

/// What a session is started with: the channels its `select!` polls, plus the
/// handles its branches act through ([`SessionHandles`]).
pub(super) struct RunSessionArgs<'a> {
    pub(super) in_rx: mpsc::Receiver<Message>,
    pub(super) live_tx: mpsc::Sender<LiveFrame>,
    pub(super) frame_rx: &'a mut mpsc::Receiver<Vec<u8>>,
    pub(super) key_rx: &'a mut mpsc::Receiver<InputEvent>,
    pub(super) kill_report_tx: crate::policy::app_block::KillReportTx,
    pub(super) handles: SessionHandles<'a>,
}

/// Process-lifetime handles a session acts through; they outlive reconnects.
pub(super) struct SessionHandles<'a> {
    pub(super) out_tx: mpsc::Sender<Message>,
    pub(super) frame_tx: &'a mpsc::Sender<Vec<u8>>,
    pub(super) capture_stop: &'a mut Option<Arc<AtomicBool>>,
    pub(super) audio_stop: &'a mut Option<Arc<AtomicBool>>,
    pub(super) recall: RecallPipeline,
    pub(super) status: Arc<Mutex<AgentStatus>>,
    pub(super) shared_cfg: Arc<Mutex<Config>>,
    pub(super) config_tx: tokio::sync::watch::Sender<Option<Config>>,
    pub(super) shared_rules: crate::policy::app_block::SharedRules,
}

/// What the `select!` branches share and mutate between ticks.
struct Session<'a> {
    out_tx: mpsc::Sender<Message>,
    frame_tx: &'a mpsc::Sender<Vec<u8>>,
    capture_stop: &'a mut Option<Arc<AtomicBool>>,
    audio_stop: &'a mut Option<Arc<AtomicBool>>,
    recall: RecallPipeline,
    status: Arc<Mutex<AgentStatus>>,
    /// The number of the server connection last seen up.
    connection: Option<u64>,
    shared_cfg: Arc<Mutex<Config>>,
    config_tx: tokio::sync::watch::Sender<Option<Config>>,
    shared_rules: crate::policy::app_block::SharedRules,

    /// Telemetry waiting for the next tick.
    pending_events: Vec<serde_json::Value>,
    /// The module-grant report last sent; a change is re-sent.
    permission_report: serde_json::Value,
    /// The grants [`Self::permission_report`] was last compared with.
    permissions_seen: Option<Arc<State>>,
    /// Remote input injection; `None` when the backend is unavailable.
    controller: Option<InputController>,

    win_tracker: WindowTracker,
    sent_app_icons: HashSet<String>,
    icon_tx: mpsc::UnboundedSender<serde_json::Value>,
    url_tracker: UrlTracker,
    /// Cached so we don't query the OS for every event.
    active_user: Option<String>,
    is_afk: bool,
    idle_generation: Option<Generation>,
    metrics: Arc<Mutex<MetricsSampler>>,
    last_software_fingerprint: Arc<tokio::sync::Mutex<Option<(u64, Generation)>>>,
    /// Screen-history keyframes handed to the server but not yet acked, keyed by the
    /// spool uid. Dropped wholesale when the session ends, so anything unacked is
    /// simply re-sent next session (the server dedupes on uid).
    history_in_flight: HashMap<String, InFlightFrame>,

    /// Pollers with a moving deadline: re-armed by their branch and by AFK changes.
    url_sleep: Pin<Box<Sleep>>,
    tick_sleep: Pin<Box<Sleep>>,
}

pub(super) async fn run_session(args: RunSessionArgs<'_>) -> Result<()> {
    let RunSessionArgs {
        mut in_rx,
        live_tx,
        frame_rx,
        key_rx,
        kill_report_tx,
        handles,
    } = args;

    // Register this session as the kill-event sink so the enforcer can report kills.
    let (kill_ev_tx, mut kill_ev_rx) =
        tokio::sync::mpsc::unbounded_channel::<crate::policy::app_block::KillEvent>();
    *kill_report_tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(kill_ev_tx);

    // NOTE: `out_tx` writes to the Session 0 service over IPC; the service owns the real WebSocket.
    let permission_report = send_session_hello(&handles.out_tx).await;
    let (icon_tx, mut icon_rx) = mpsc::unbounded_channel();
    let mut session = Session::new(handles, permission_report, icon_tx);

    let live_places = Arc::new(Semaphore::new(FRAME_CHANNEL_CAP));

    let mut user_ticker = interval(Duration::from_secs(10));
    user_ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    // First software inventory ~1 minute after connect, then periodically (only if changed).
    let mut software_ticker = interval_at(
        Instant::now() + Duration::from_secs(60),
        Duration::from_secs(300),
    );
    software_ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut metrics_ticker = interval_at(
        Instant::now() + Duration::from_secs(METRICS_INTERVAL_SECS),
        Duration::from_secs(METRICS_INTERVAL_SECS),
    );
    metrics_ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut history_ticker = interval(Duration::from_secs(HISTORY_PUMP_INTERVAL_SECS));
    history_ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);

    // Event loop. A branch ends the session by returning `Break` (channel closed) or an error.
    let result: Result<()> = loop {
        let step: Result<ControlFlow<()>> = tokio::select! {
            biased;

            // Inbound server commands forwarded by the service over IPC.
            msg = in_rx.recv() => match msg {
                Some(Message::Text(text)) => {
                    session.on_server_text(&text);
                    Ok(ControlFlow::Continue(()))
                }
                Some(_) => Ok(ControlFlow::Continue(())),
                None => Ok(ControlFlow::Break(())),
            },

            // Active username refresh (best-effort).
            _ = user_ticker.tick() => {
                session.refresh_active_user().await;
                Ok(ControlFlow::Continue(()))
            }

            // Grant housekeeping, foreground window changes, telemetry flush.
            () = &mut session.tick_sleep => session.on_tick().await.map(ControlFlow::Continue),

            // App block kill reports.
            ev = kill_ev_rx.recv() => {
                if let Some(kill) = ev {
                    session.on_kill_event(kill);
                }
                Ok(ControlFlow::Continue(()))
            }

            // Screen and audio frame delivery, in order.
            sent = forward_frame(frame_rx, &live_tx, &live_places) => {
                sent.map(ControlFlow::Continue)
            }

            // Ship spooled screen-history keyframes (Recall). Woken by the spool writer
            // on each new capture; the ticker below covers backlog drain on reconnect
            // and ack-timeout retries. Frames are sent as their own message (bypassing
            // the batch buffer) and deleted from the spool only once the server acks them.
            () = session.recall.notify.notified(), if session.recall.enabled => {
                session.pump_history().await.map(ControlFlow::Continue)
            }
            _ = history_ticker.tick(), if session.recall.enabled => {
                session.pump_history().await.map(ControlFlow::Continue)
            }

            // Active browser URL: ask, then take the answer whenever it comes.
            () = &mut session.url_sleep => {
                session.on_url_poll();
                Ok(ControlFlow::Continue(()))
            }
            sample = session.url_tracker.looked_up() => {
                session.on_url_sample(sample);
                Ok(ControlFlow::Continue(()))
            }

            // App icons, read off this loop. The session holds a sender, so this never closes.
            Some(icon) = icon_rx.recv() => {
                session.pending_events.push(icon);
                session.tick_soon();
                Ok(ControlFlow::Continue(()))
            }

            // Keystrokes / AFK.
            event = key_rx.recv() => Ok(session.on_input_event(event)),

            // Installed-software inventory (only if changed).
            _ = software_ticker.tick() => {
                session.on_software_tick();
                Ok(ControlFlow::Continue(()))
            }

            // Resource metrics (CPU/mem/disk) for health history.
            _ = metrics_ticker.tick() => {
                session.on_metrics_tick();
                Ok(ControlFlow::Continue(()))
            }
        };
        match step {
            Ok(ControlFlow::Continue(())) => {}
            Ok(ControlFlow::Break(())) => break Ok(()),
            Err(e) => break Err(e),
        }
    };

    session.shutdown().await;
    result
}

impl<'a> Session<'a> {
    fn new(
        handles: SessionHandles<'a>,
        permission_report: serde_json::Value,
        icon_tx: mpsc::UnboundedSender<serde_json::Value>,
    ) -> Self {
        let SessionHandles {
            out_tx,
            frame_tx,
            capture_stop,
            audio_stop,
            recall,
            status,
            shared_cfg,
            config_tx,
            shared_rules,
        } = handles;
        // Input controller. Remote input injection is best-effort: on Wayland-only
        // sessions the X11/xdo backend may be unavailable. Never let that fail the
        // whole session (which would take telemetry, capture, and keystroke
        // streaming down with it) — just disable injection for this session.
        let controller = match InputController::new() {
            Ok(c) => Some(c),
            Err(e) => {
                warn!("Remote input injection unavailable; continuing without it: {e:#}");
                None
            }
        };

        Self {
            out_tx,
            frame_tx,
            capture_stop,
            audio_stop,
            recall,
            status,
            connection: None,
            shared_cfg,
            config_tx,
            shared_rules,
            pending_events: Vec::new(),
            permission_report,
            permissions_seen: None,
            controller,
            win_tracker: WindowTracker::new(),
            sent_app_icons: HashSet::new(),
            icon_tx,
            url_tracker: UrlTracker::default(),
            active_user: current_user(),
            is_afk: false,
            idle_generation: Generation::capture(Module::IdleActivity),
            metrics: Arc::default(),
            last_software_fingerprint: Arc::new(tokio::sync::Mutex::new(None)),
            history_in_flight: HashMap::new(),
            url_sleep: Box::pin(tokio::time::sleep(Duration::from_secs(
                URL_POLL_INTERVAL_SECS,
            ))),
            tick_sleep: Box::pin(tokio::time::sleep(Duration::from_millis(TICK_INTERVAL_MS))),
        }
    }

    /// Hand a server command to the dispatcher, or consume a keyframe ack here.
    fn on_server_text(&mut self, text: &str) {
        // A command may start live work or change a grant; look again soon.
        self.tick_soon();
        // Keyframe acks are session bookkeeping, not a server command: consume them
        // here and nudge the pump so the next frame ships right away instead of
        // waiting for the tick.
        if text.contains("history_frame_ack")
            && handle_history_ack(text, &mut self.history_in_flight)
        {
            self.recall.notify.notify_one();
            return;
        }
        crate::commands::handle_server_command(crate::commands::ServerCommandArgs {
            text,
            frame_tx: self.frame_tx,
            capture_stop: self.capture_stop,
            audio_stop: self.audio_stop,
            controller: self.controller.as_mut(),
            shared_cfg: &self.shared_cfg,
            config_tx: &self.config_tx,
            out_tx: self.out_tx.clone(),
            shared_rules: &self.shared_rules,
            history_settings: &self.recall.settings,
        });
    }

    async fn refresh_active_user(&mut self) {
        // The OS answers from another process, so ask off this loop's thread.
        self.active_user = tokio::task::spawn_blocking(current_user)
            .await
            .ok()
            .flatten();
    }

    /// The short tick: notice grant changes, stop work whose module was revoked, look at
    /// the foreground window and send the queued telemetry.
    async fn on_tick(&mut self) -> Result<()> {
        self.repeat_window_after_reconnect();
        self.on_grants().await;
        self.poll_window();
        // Time-based flush keeps the UI reasonably fresh without spamming frames.
        flush_events(&self.out_tx, &mut self.pending_events).await?;
        let live = self.capture_stop.is_some()
            || self.audio_stop.is_some()
            || self.controller.as_ref().is_some_and(|c| !c.is_idle());
        self.tick_sleep
            .as_mut()
            .reset(Instant::now() + tick_interval(self.is_afk, live));
        Ok(())
    }

    /// Make sure the next tick is no further away than when the user is active.
    fn tick_soon(&mut self) {
        let soon = Instant::now() + Duration::from_millis(TICK_INTERVAL_MS);
        if self.tick_sleep.deadline() > soon {
            self.tick_sleep.as_mut().reset(soon);
        }
    }

    async fn on_grants(&mut self) {
        let state = crate::permissions::load_shared().unwrap_or_default();
        let next_idle = Generation::from_state(&state, Module::IdleActivity);
        if next_idle != self.idle_generation {
            self.idle_generation = next_idle;
            self.is_afk = false;
            self.url_tracker.blocked_by_afk = false;
            self.recall.active.store(true, Ordering::Relaxed);
        }
        if let Some(c) = self.controller.as_mut() {
            c.cleanup_revoked();
        }
        if !state.enabled(Module::BrowserUrls) {
            self.url_tracker.reset();
        }
        if !state.enabled(Module::LiveScreen) {
            if let Some(s) = self.capture_stop.take() {
                s.store(true, Ordering::Relaxed);
            }
        }
        if !state.enabled(Module::LiveAudio) {
            if let Some(s) = self.audio_stop.take() {
                s.store(true, Ordering::Relaxed);
            }
        }
        // An unchanged store comes back as the same allocation, which saves building the
        // report just to find that it says the same.
        if self
            .permissions_seen
            .as_ref()
            .is_some_and(|seen| Arc::ptr_eq(seen, &state))
        {
            return;
        }
        let next = state.wire();
        self.permissions_seen = Some(state);
        if next != self.permission_report {
            self.permission_report = next;
            let _ = self
                .out_tx
                .send(Message::text(self.permission_report.to_string()))
                .await;
        }
    }

    /// This session outlives the server connection, and the server only trusts a window
    /// reported since the device came back. Forget the last one so the next poll sends it.
    fn repeat_window_after_reconnect(&mut self) {
        let (status, connections) = status_and_connections(&self.status);
        if reconnected(&mut self.connection, &status, connections) {
            self.win_tracker = WindowTracker::new();
        }
    }

    fn on_kill_event(&mut self, kill: crate::policy::app_block::KillEvent) {
        self.pending_events.push(outbound::stamped(
            &telemetry::AppBlockKill {
                rule_id: kill.rule_id,
                rule_name: &kill.rule_name,
                exe_name: &kill.exe_name,
            },
            Some(kill.generation),
        ));
        self.tick_soon();
    }

    async fn pump_history(&mut self) -> Result<()> {
        if let Some(spool) = self.recall.spool.as_deref() {
            pump_history_spool(spool, &self.out_tx, &mut self.history_in_flight).await?;
        }
        Ok(())
    }

    fn on_url_poll(&mut self) {
        let secs = if self.is_afk {
            URL_POLL_AFK_INTERVAL_SECS
        } else {
            URL_POLL_INTERVAL_SECS
        };
        self.url_sleep
            .as_mut()
            .reset(Instant::now() + Duration::from_secs(secs));
        self.url_tracker.start_lookup();
    }

    fn on_url_sample(&mut self, sample: UrlSample) {
        self.url_tracker.on_lookup(
            sample,
            self.active_user.as_deref(),
            &mut self.pending_events,
        );
    }

    /// Queue a keystroke / AFK / active event. `Break` when the monitor has gone away.
    fn on_input_event(&mut self, event: Option<InputEvent>) -> ControlFlow<()> {
        let Some(event) = event else {
            return ControlFlow::Break(());
        };
        if !event.generation().valid() {
            return ControlFlow::Continue(());
        }
        let module = match event {
            InputEvent::Keys { .. } => Module::KeyboardText,
            _ => Module::IdleActivity,
        };
        if !crate::permissions::allowed(module) {
            return ControlFlow::Continue(());
        }
        let payload = match event {
            InputEvent::Keys {
                text,
                app,
                app_display,
                window,
                ts,
                generation,
                context_generation,
            } => {
                // Typing is active interaction — speed up screen-history capture.
                self.recall
                    .last_input
                    .store(now_epoch_ms(), Ordering::Relaxed);
                outbound::stamped(
                    &telemetry::Keys {
                        window_generation: context_generation,
                        text: &text,
                        app: &app,
                        app_display: &app_display,
                        window: &window,
                        ts,
                        user: self.active_user.as_deref(),
                    },
                    Some(generation),
                )
            }
            InputEvent::Afk {
                idle_secs,
                generation,
            } => {
                self.enter_afk();
                outbound::stamped(
                    &telemetry::Afk {
                        idle_secs,
                        ts: crate::unix_timestamp_secs(),
                        user: self.active_user.as_deref(),
                    },
                    Some(generation),
                )
            }
            InputEvent::Active { generation } => {
                self.leave_afk();
                outbound::stamped(
                    &telemetry::Active {
                        ts: crate::unix_timestamp_secs(),
                        user: self.active_user.as_deref(),
                    },
                    Some(generation),
                )
            }
        };
        self.pending_events.push(payload);
        self.tick_soon();
        ControlFlow::Continue(())
    }

    fn enter_afk(&mut self) {
        self.is_afk = true;
        // Close any in-flight URL session when the user goes AFK.
        self.url_tracker.blocked_by_afk = true;
        // Pause screen-history capture while idle (no keyframes for an unchanging,
        // unattended screen).
        self.recall.active.store(false, Ordering::Relaxed);
        self.url_tracker.end_session(&mut self.pending_events);
        // Slow down polling immediately while AFK.
        self.url_sleep
            .as_mut()
            .reset(Instant::now() + Duration::from_secs(URL_POLL_AFK_INTERVAL_SECS));
    }

    fn leave_afk(&mut self) {
        self.is_afk = false;
        self.url_tracker.blocked_by_afk = false;
        // Resume screen-history capture now the user is back, and mark this as fresh
        // interaction so capture starts on the fast cadence.
        self.recall.active.store(true, Ordering::Relaxed);
        self.recall
            .last_input
            .store(now_epoch_ms(), Ordering::Relaxed);
        // Resume normal polling immediately.
        self.url_sleep
            .as_mut()
            .reset(Instant::now() + Duration::from_secs(URL_POLL_INTERVAL_SECS));
    }

    fn poll_window(&mut self) {
        // Taken before looking at the window: a grant given in between must not cover it.
        let generation = Generation::capture_cached(Module::WindowActivity);
        if generation.is_none() {
            return;
        }
        if let Some(event) = self.win_tracker.poll() {
            // Switching windows is active interaction — speed up screen-history capture.
            self.recall
                .last_input
                .store(now_epoch_ms(), Ordering::Relaxed);
            send_app_icon_once(&event, generation, &mut self.sent_app_icons, &self.icon_tx);
            push_window_focus(
                &event,
                generation,
                self.active_user.as_deref(),
                &mut self.pending_events,
            );
        }
    }

    fn on_software_tick(&self) {
        if !crate::permissions::allowed(Module::SoftwareInventory) {
            return;
        }
        let out = self.out_tx.clone();
        let fingerprint = self.last_software_fingerprint.clone();
        tokio::spawn(async move {
            crate::inventory::software::send_inventory_if_changed(out, &fingerprint).await;
        });
    }

    /// Sample off this loop: asking every volume for its free space can wait on a slow disk.
    fn on_metrics_tick(&self) {
        if !crate::permissions::allowed(Module::ResourceMetrics) {
            return;
        }
        let out = self.out_tx.clone();
        let metrics = self.metrics.clone();
        tokio::task::spawn_blocking(move || {
            let sample = metrics.lock().unwrap_or_else(|e| e.into_inner()).sample();
            if let Some(m) = sample {
                let _ = out.blocking_send(Message::text(m.to_string()));
            }
        });
    }

    /// Release held input, close the open URL session and make a final best-effort
    /// flush so the last activity/url_session isn't lost.
    async fn shutdown(&mut self) {
        if let Some(c) = self.controller.as_mut() {
            c.release_all();
        }
        self.url_tracker.end_session(&mut self.pending_events);
        let _ = flush_events(&self.out_tx, &mut self.pending_events).await;
    }
}

/// Forward one screen or audio frame. Nothing is dropped here: video frames build on each
/// other, and capture already waits while there is no room. Waits for a place before
/// taking a frame, so a slow connection never holds up the rest of the session.
///
/// Cancel-safe: a frame is sent on in the same step that takes it.
async fn forward_frame(
    frame_rx: &mut mpsc::Receiver<Vec<u8>>,
    live_tx: &mpsc::Sender<LiveFrame>,
    places: &Arc<Semaphore>,
) -> Result<()> {
    let place = places.clone().acquire_owned().await?;
    let Some(frame) = frame_rx.recv().await else {
        // Capture is gone for good; the session stays alive.
        return std::future::pending().await;
    };
    // There is room: the queue is as long as there are places.
    live_tx
        .try_send((frame, place))
        .map_err(|_| anyhow::anyhow!(CLOSED_OUTBOUND))
}

/// The signed-in user, as the server's events name them.
fn current_user() -> Option<String> {
    system_info::active_username().or_else(system_info::env_username_fallback)
}

/// Whether the server connection is up and another one than `last`, which becomes this one.
fn reconnected(last: &mut Option<u64>, status: &AgentStatus, connections: u64) -> bool {
    *status == AgentStatus::Connected
        && last
            .replace(connections)
            .is_some_and(|before| before != connections)
}

/// How long until the next tick. `live` work (screen, audio, held remote input) keeps the
/// short one even while the user is away: an admin is looking.
fn tick_interval(afk: bool, live: bool) -> Duration {
    Duration::from_millis(if afk && !live {
        TICK_AFK_INTERVAL_MS
    } else {
        TICK_INTERVAL_MS
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_live_frame_waits_until_the_one_before_is_written() {
        let (frame_tx, mut frame_rx) = mpsc::channel(2);
        let (live_tx, mut live_rx) = mpsc::channel(1);
        let places = Arc::new(Semaphore::new(1));
        frame_tx.try_send(vec![1]).unwrap();
        frame_tx.try_send(vec![2]).unwrap();

        forward_frame(&mut frame_rx, &live_tx, &places)
            .await
            .unwrap();
        let (first, place) = live_rx.recv().await.unwrap();
        assert_eq!(first, [1]);
        tokio::select! {
            biased;
            _ = forward_frame(&mut frame_rx, &live_tx, &places) => panic!("must wait"),
            () = std::future::ready(()) => {}
        }
        drop(place);
        forward_frame(&mut frame_rx, &live_tx, &places)
            .await
            .unwrap();
        assert_eq!(live_rx.recv().await.unwrap().0, [2]);

        drop(live_rx);
        frame_tx.try_send(vec![3]).unwrap();
        assert!(forward_frame(&mut frame_rx, &live_tx, &places)
            .await
            .is_err());
    }

    #[test]
    fn the_tick_slows_down_only_when_away_and_unwatched() {
        assert!(tick_interval(true, false) > tick_interval(false, false));
        assert_eq!(tick_interval(true, true), tick_interval(false, false));
    }

    #[test]
    fn every_new_connection_but_the_first_is_a_reconnect() {
        let mut last = None;
        let looks = [
            (AgentStatus::Connecting, 0, false),
            (AgentStatus::Connected, 1, false),
            (AgentStatus::Connected, 1, false),
            // Nobody looked while it was down.
            (AgentStatus::Connected, 2, true),
            (AgentStatus::Disconnected, 2, false),
            // Up and down again unseen; it counts once it is up.
            (AgentStatus::Connecting, 3, false),
            (AgentStatus::Connected, 4, true),
            (AgentStatus::Connected, 4, false),
        ];
        for (status, connections, expected) in looks {
            assert_eq!(reconnected(&mut last, &status, connections), expected);
        }
    }
}
