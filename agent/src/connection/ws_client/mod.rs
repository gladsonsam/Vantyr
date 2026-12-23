//! The reconnecting server WebSocket client: [`run_ws_client`] owns config, enrollment,
//! backoff and credential-rejection handling; [`connection`] runs one live socket,
//! [`feed`] hands out what the server sends and [`backlog`] keeps what could not be sent.

use std::future::Future;
use std::ops::ControlFlow;
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch, OwnedSemaphorePermit};
use tokio::time::{sleep, timeout, Instant};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::handshake::client::Request;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use tracing::{info, warn};

use crate::config::{AgentStatus, Config};
use crate::connection::reconnect::{changed, reconnect_backoff_delay, set_status};

mod backlog;
mod connection;
mod feed;
mod url;

// Whether the OS says when the network changed.
#[cfg(not(windows))]
mod linux;
#[cfg(windows)]
mod windows;
#[cfg(not(windows))]
use self::linux as imp;
#[cfg(windows)]
use self::windows as imp;

use backlog::Backlog;
use connection::{End, Link};
pub use feed::CommandFeed;
use url::{build_ws_url, redact_secret_from_ws_url};

/// How long one address of the server may take to accept a connection. The OS would keep
/// trying a dead one for 20 seconds (Windows) to over two minutes (Linux).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
/// How long the name lookup, and then TLS and the WebSocket upgrade, may each take.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
/// A connection that lasted this long was a good one: its loss restarts the backoff.
const STABLE_AFTER: Duration = Duration::from_secs(10);
/// A new address needs a moment before connections work, and changes come in bursts.
const NETWORK_SETTLE: Duration = Duration::from_millis(500);

/// Frames queued for the server WebSocket (by the Windows service on behalf of
/// the companion, or by the Linux agent itself).
#[derive(Debug)]
pub enum OutboundFrame {
    Text(String),
    /// Only the Linux agent; the Windows service gets its binary frames paced.
    #[cfg_attr(windows, allow(dead_code))]
    Binary(Vec<u8>),
    /// A frame holding a place its sender waits for, given back once the frame is
    /// written. This is how a slow link slows screen capture and downloads down instead
    /// of letting them pile up here.
    Paced(Message, OwnedSemaphorePermit),
}

impl OutboundFrame {
    fn into_parts(self) -> (Message, Option<OwnedSemaphorePermit>) {
        match self {
            Self::Text(text) => (Message::text(text), None),
            Self::Binary(bytes) => (Message::binary(bytes), None),
            Self::Paced(message, place) => (message, Some(place)),
        }
    }
}

/// Message shown on the agent when the server rejects its credentials.
///
/// Covers both deletion (`DELETE FROM agents`) and credential revocation: in
/// either case the stored per-device token no longer authenticates, and
/// hammering the server with reconnects only fills both logs. The agent parks
/// in `Error` until its config changes (re-enrollment) or it restarts.
fn auth_rejected_message(code: u16) -> String {
    format!(
        "Server rejected agent credentials (HTTP {code}). This agent was likely deleted on the server or its credentials were revoked. Re-enroll this agent from Settings to reconnect."
    )
}

/// Extract an HTTP status from a WebSocket handshake failure, if it carries one.
///
/// `tokio-tungstenite` surfaces a failed handshake (e.g. the server's `401
/// Unauthorized` from the agent WS auth gate) as `tungstenite::Error::Http`
/// with the response status. Anything else (DNS, TLS, refused) is transient
/// and keeps the normal reconnect backoff.
fn handshake_http_status(e: &tungstenite::Error) -> Option<u16> {
    match e {
        tungstenite::Error::Http(resp) => Some(resp.status().as_u16()),
        _ => None,
    }
}

fn is_auth_rejection_status(code: u16) -> bool {
    code == 401 || code == 403
}

/// The `agent_info` frame, tagged with the process that sends it.
async fn agent_info_message(run_context: &str) -> Option<Message> {
    let mut info = crate::inventory::system_info::collect_agent_info_async().await?;
    if let serde_json::Value::Object(ref mut obj) = info {
        obj.insert(
            "run_context".to_string(),
            serde_json::Value::String(run_context.to_string()),
        );
    }
    Some(Message::text(info.to_string()))
}

pub struct WsClientOpts {
    /// Max queued outbound frames while disconnected (drop oldest).
    pub max_buffered_frames: usize,
    /// Send `agent_info` on connect + every N seconds (0 disables).
    pub agent_info_interval_secs: u64,
    /// Include an extra field in `agent_info` to indicate which process sent it.
    pub run_context: &'static str,
}

impl Default for WsClientOpts {
    fn default() -> Self {
        Self {
            max_buffered_frames: 5_000,
            agent_info_interval_secs: 300,
            run_context: "service",
        }
    }
}

/// Which server this agent connects to, and as whom. Other settings change nothing about
/// the connection, so only a change here is worth reconnecting for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    url: String,
    token: String,
}

impl Target {
    fn of(cfg: &Config) -> Self {
        Self {
            url: build_ws_url(cfg),
            token: cfg.agent_token.trim().to_string(),
        }
    }

    fn current(shared_cfg: &Mutex<Config>) -> Self {
        Self::of(&shared_cfg.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

/// Run a reconnecting WebSocket client until `stop_rx` turns true or `outbound_rx` closes.
///
/// - `outbound_rx` receives frames to send to the server (from IPC and/or local timers)
/// - `commands` passes the server's commands on to its subscribers (typically the user-session companion)
pub async fn run_ws_client(
    shared_cfg: Arc<Mutex<Config>>,
    status: Arc<Mutex<AgentStatus>>,
    outbound_rx: mpsc::Receiver<OutboundFrame>,
    commands: CommandFeed,
    stop_rx: watch::Receiver<bool>,
    config_changed_rx: watch::Receiver<u64>,
    opts: WsClientOpts,
) {
    let mut network_rx = imp::network_changes();
    let mut client = Client {
        shared_cfg,
        status,
        outbound_rx,
        backlog: Backlog::new(opts.max_buffered_frames),
        commands,
        stop_rx,
        config_changed_rx,
        opts,
        attempt: 0,
    };
    while client.connect_once(&mut network_rx).await.is_continue() {}
}

struct Client {
    shared_cfg: Arc<Mutex<Config>>,
    status: Arc<Mutex<AgentStatus>>,
    outbound_rx: mpsc::Receiver<OutboundFrame>,
    backlog: Backlog,
    commands: CommandFeed,
    stop_rx: watch::Receiver<bool>,
    config_changed_rx: watch::Receiver<u64>,
    opts: WsClientOpts,
    /// Failed attempts since the last good connection.
    attempt: u32,
}

/// How [`Client::until`] ended.
enum Outcome<T> {
    Done(T),
    ConfigChanged,
    Stopped,
}

impl Client {
    fn config(&self) -> Config {
        self.shared_cfg
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn set_status(&self, status: AgentStatus) {
        set_status(&self.status, status);
    }

    /// Await `work` while there is no connection, cut short by a stop and by config
    /// changes that `interrupts` accepts. Outbound frames move to the backlog meanwhile,
    /// so their senders do not wait for the server to come back unless it fills up.
    async fn until<T>(
        &mut self,
        work: impl Future<Output = T>,
        interrupts: impl Fn(&Config) -> bool,
    ) -> Outcome<T> {
        let mut work = pin!(work);
        loop {
            if *self.stop_rx.borrow() {
                return Outcome::Stopped;
            }
            tokio::select! {
                done = &mut work => return Outcome::Done(done),
                () = changed(&mut self.stop_rx) => {}
                () = changed(&mut self.config_changed_rx) => {
                    if interrupts(&self.config()) {
                        return Outcome::ConfigChanged;
                    }
                }
                frame = self.outbound_rx.recv(), if self.backlog.has_room() => match frame {
                    Some(frame) => self.backlog.push(frame.into_parts().0),
                    // Whoever this connection was for is gone.
                    None => return Outcome::Stopped,
                },
            }
        }
    }

    /// Wait before trying again; a config change ends the wait and the backoff.
    async fn pause(&mut self, wait: impl Future<Output = ()>) -> ControlFlow<()> {
        match self.until(wait, |_| true).await {
            Outcome::Stopped => return ControlFlow::Break(()),
            Outcome::ConfigChanged => {
                self.attempt = 0;
                info!("Config changed; retrying WebSocket immediately.");
            }
            Outcome::Done(()) => {}
        }
        ControlFlow::Continue(())
    }

    /// Wait out the reconnect backoff, or until this device's network changes.
    async fn back_off(&mut self, network_rx: &mut watch::Receiver<u64>) -> ControlFlow<()> {
        self.attempt = self.attempt.saturating_add(1);
        let delay = reconnect_backoff_delay(self.attempt);
        let mut network_changed = false;
        self.pause(async {
            tokio::select! {
                () = sleep(delay) => {}
                () = changed(network_rx) => {
                    sleep(NETWORK_SETTLE).await;
                    network_rx.mark_unchanged();
                    network_changed = true;
                }
            }
        })
        .await?;
        if network_changed {
            self.attempt = 0;
        }
        ControlFlow::Continue(())
    }

    /// Connect with the current config and serve that connection until it ends, or wait
    /// for whatever keeps this agent from connecting. Breaks when the client should stop.
    async fn connect_once(&mut self, network_rx: &mut watch::Receiver<u64>) -> ControlFlow<()> {
        let mut cfg = self.config();
        self.commands.set_source(&Target::of(&cfg));
        // Auto-enrolment (mDNS discovery) only acts on Windows.
        if cfg.agent_token.trim().is_empty() {
            let enrolled = self
                .until(
                    crate::connection::enrollment::try_auto_discover_and_request_access(),
                    |cfg| !cfg.agent_token.trim().is_empty(),
                )
                .await;
            match enrolled {
                Outcome::Stopped => return ControlFlow::Break(()),
                Outcome::ConfigChanged => return ControlFlow::Continue(()),
                Outcome::Done(Ok(Some(new_cfg))) => {
                    cfg = new_cfg.clone();
                    if let Ok(mut g) = self.shared_cfg.lock() {
                        *g = new_cfg;
                    }
                }
                Outcome::Done(Ok(None)) => {}
                Outcome::Done(Err(e)) => warn!("Automatic Vantyr access request failed: {e:#}"),
            }
        }
        if cfg.server_url.trim().is_empty() {
            self.set_status(AgentStatus::Disconnected);
            return self.pause(sleep(Duration::from_secs(3))).await;
        }
        if cfg.agent_token.trim().is_empty() {
            self.set_status(AgentStatus::Disconnected);
            warn!("WS waiting for admin approval before connecting.");
            return self.pause(sleep(Duration::from_secs(15))).await;
        }

        let target = Target::of(&cfg);
        // Enrolment may have changed it.
        self.commands.set_source(&target);
        let ws_url_for_log = redact_secret_from_ws_url(&target.url);
        if !target.url.starts_with("wss://") {
            self.set_status(AgentStatus::Error(
                "Refusing non-TLS WebSocket URL (must be wss://)".into(),
            ));
            warn!("WS refusing to connect to non-TLS URL: {ws_url_for_log}");
            return self.pause(sleep(Duration::from_secs(15))).await;
        }

        self.set_status(AgentStatus::Connecting);
        info!("WS connecting to {ws_url_for_log} …");

        let mut request = match target.url.as_str().into_client_request() {
            Ok(r) => r,
            Err(e) => {
                self.set_status(AgentStatus::Error(format!("WS invalid URL: {e:#}")));
                warn!("WS invalid URL: {ws_url_for_log} ({e:#})");
                return self.back_off(network_rx).await;
            }
        };
        // Prefer header-based auth so secrets don't end up in URLs/logs.
        let bearer = format!("Bearer {}", target.token);
        if let Ok(value) = tungstenite::http::HeaderValue::from_str(&bearer) {
            request.headers_mut().insert("authorization", value);
        }

        let dialled = self
            .until(dial(request), |cfg| Target::of(cfg) != target)
            .await;
        let (ws_stream, http_status) = match dialled {
            Outcome::Stopped => return ControlFlow::Break(()),
            Outcome::ConfigChanged => {
                self.attempt = 0;
                return ControlFlow::Continue(());
            }
            Outcome::Done(Ok(connected)) => connected,
            Outcome::Done(Err(e)) => {
                let rejected = handshake_http_status(&e).filter(|c| is_auth_rejection_status(*c));
                if let Some(code) = rejected {
                    // Deleted on the server, or credentials revoked: the stored
                    // token will never succeed again. Park in Error until the
                    // config changes (re-enrollment) instead of backing off
                    // and retrying forever.
                    self.set_status(AgentStatus::Error(auth_rejected_message(code)));
                    warn!(
                        "WS auth rejected (HTTP {code}); parked in Error until re-enrolled: {e:#}"
                    );
                    return self.pause(std::future::pending()).await;
                }
                self.set_status(AgentStatus::Disconnected);
                warn!("WS connect failed: {e:#}");
                return self.back_off(network_rx).await;
            }
        };

        self.set_status(AgentStatus::Connected);
        info!("WS connected (HTTP {http_status}).");
        // Whatever happened to the network before now, this connection works.
        network_rx.mark_unchanged();
        let connected_at = Instant::now();

        let end = connection::serve(
            Link {
                status: &self.status,
                shared_cfg: &self.shared_cfg,
                target: &target,
                outbound_rx: &mut self.outbound_rx,
                backlog: &mut self.backlog,
                commands: &self.commands,
                stop_rx: &mut self.stop_rx,
                config_changed_rx: &mut self.config_changed_rx,
                network_rx,
                opts: &self.opts,
            },
            ws_stream,
        )
        .await;

        match end {
            End::TargetChanged => {
                self.attempt = 0;
                ControlFlow::Continue(())
            }
            End::Removed(kind) => {
                // Park here until the config changes (re-enrollment) or we stop.
                // Backing off would immediately reconnect with a dead token and
                // log a 401.
                warn!("Agent {kind} by server; parked in Error until re-enrolled (no reconnect).");
                self.pause(std::future::pending()).await
            }
            End::Lost => {
                self.set_status(AgentStatus::Disconnected);
                info!("WS disconnected; will reconnect.");
                if connected_at.elapsed() >= STABLE_AFTER {
                    self.attempt = 0;
                }
                self.back_off(network_rx).await
            }
        }
    }
}

/// Connect, and complete TLS and the WebSocket upgrade. Returns the HTTP status with the
/// socket.
async fn dial(
    request: Request,
) -> tungstenite::Result<(WebSocketStream<MaybeTlsStream<TcpStream>>, u16)> {
    let socket = connect_tcp(&request).await?;
    // Small messages (input, terminal output, acks) must not wait for a full packet.
    socket.set_nodelay(true)?;
    let upgrade = tokio_tungstenite::client_async_tls_with_config(request, socket, None, None);
    let (ws_stream, response) = timeout(HANDSHAKE_TIMEOUT, upgrade)
        .await
        .map_err(|_| timed_out("the server did not complete the handshake"))??;
    Ok((ws_stream, response.status().as_u16()))
}

async fn connect_tcp(request: &Request) -> tungstenite::Result<TcpStream> {
    let host = request.uri().host().unwrap_or_default();
    let port = request.uri().port_u16().unwrap_or(443);
    let addresses = timeout(
        HANDSHAKE_TIMEOUT,
        tokio::net::lookup_host(format!("{host}:{port}")),
    )
    .await
    .map_err(|_| timed_out("the name lookup did not finish"))??;

    let mut failure = std::io::Error::new(
        std::io::ErrorKind::NotFound,
        "the server name has no address",
    );
    for address in addresses {
        match timeout(CONNECT_TIMEOUT, TcpStream::connect(address)).await {
            Ok(Ok(socket)) => return Ok(socket),
            Ok(Err(e)) => failure = e,
            Err(_) => failure = timed_out("the server did not answer"),
        }
    }
    Err(failure.into())
}

fn timed_out(what: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::TimedOut, what)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_server_name_and_token_make_a_new_target() {
        let cfg = Config {
            server_url: "wss://example.com/ws".into(),
            agent_name: "a".into(),
            agent_token: "t".into(),
            ..Config::default()
        };
        let target = Target::of(&cfg);

        let mut same = cfg.clone();
        same.install_id = "other".into();
        same.agent_token = " t ".into();
        assert_eq!(Target::of(&same), target);

        for change in [
            |c: &mut Config| c.server_url = "wss://example.org/ws".into(),
            |c: &mut Config| c.agent_name = "b".into(),
            |c: &mut Config| c.agent_token = "u".into(),
        ] {
            let mut other = cfg.clone();
            change(&mut other);
            assert_ne!(Target::of(&other), target);
        }
    }
}
