//! Owned encrypted listeners sharing the frozen DNS policy and admission state.
//! The parent owns socket reservations and task handles until shutdown.
//! Acquire every socket before starting any encrypted DNS task.
use crate::{
    config::Config,
    dot::PreparedTls,
    endpoint::{ActualEndpoint, Transport},
    events::EventQueue,
    handler::FilteringHandler,
    runtime::{reject_upstream_self_loop, SnapshotHandle},
    verification::ChallengeRegistry,
};
use anyhow::{bail, Result};
use hickory_server::server::Server;
use rustls::ServerConfig;
use std::{
    net::{SocketAddr, TcpListener as StdTcp, UdpSocket as StdUdp},
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::{
    net::{TcpListener, UdpSocket},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub(crate) struct TlsContext {
    pub current: SnapshotHandle,
    pub events: Option<Arc<EventQueue>>,
    pub challenges: Arc<RwLock<ChallengeRegistry>>,
}
impl TlsContext {
    fn handler(&self) -> FilteringHandler {
        FilteringHandler::with_events(
            self.current.clone(),
            self.events.clone(),
            self.challenges.clone(),
        )
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Role {
    Dot,
    Doh,
    Doq,
    H3,
}
impl Role {
    fn transport(self) -> Transport {
        match self {
            Self::Dot => Transport::Dot,
            Self::Doh => Transport::Doh,
            Self::Doq => Transport::Doq,
            Self::H3 => Transport::H3,
        }
    }
    fn udp(self) -> bool {
        matches!(self, Self::Doq | Self::H3)
    }
    fn config(self, tls: &PreparedTls) -> Option<Arc<ServerConfig>> {
        match self {
            Self::Dot => tls.dot.clone(),
            Self::Doh => tls.doh.clone(),
            Self::Doq => tls.doq.clone(),
            Self::H3 => tls.h3.clone(),
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ListenerSpec {
    pub role: Role,
    pub configured: SocketAddr,
    pub hostname: Option<String>,
    pub path: Option<String>,
}
impl ListenerSpec {
    fn from_config(config: &Config) -> Vec<Self> {
        let mut specs = Vec::new();
        if let Some(s) = config.dot_listener.as_ref().filter(|s| s.enabled) {
            specs.push(Self {
                role: Role::Dot,
                configured: s.bind.configured_addr(),
                hostname: None,
                path: None,
            });
        }
        if let Some(s) = config.doh_listener.as_ref().filter(|s| s.enabled) {
            specs.push(Self {
                role: Role::Doh,
                configured: s.bind.configured_addr(),
                hostname: Some(s.hostname.clone()),
                path: Some(s.path.clone()),
            });
        }
        if let Some(s) = config.doq_listener.as_ref().filter(|s| s.enabled) {
            specs.push(Self {
                role: Role::Doq,
                configured: s.bind.configured_addr(),
                hostname: None,
                path: None,
            });
        }
        if let Some(s) = config.h3_listener.as_ref().filter(|s| s.enabled) {
            specs.push(Self {
                role: Role::H3,
                configured: s.bind.configured_addr(),
                hostname: Some(s.hostname.clone()),
                path: Some(s.path.clone()),
            });
        }
        specs
    }
}
#[derive(Clone)]
pub(crate) enum SocketReservation {
    Tcp(Arc<StdTcp>),
    Udp(Arc<StdUdp>),
}
impl SocketReservation {
    fn bind(spec: &ListenerSpec) -> Result<Self> {
        Ok(if spec.role.udp() {
            let s = StdUdp::bind(spec.configured)?;
            s.set_nonblocking(true)?;
            Self::Udp(Arc::new(s))
        } else {
            let s = StdTcp::bind(spec.configured)?;
            s.set_nonblocking(true)?;
            Self::Tcp(Arc::new(s))
        })
    }
    fn address(&self) -> Result<SocketAddr> {
        Ok(match self {
            Self::Tcp(s) => s.local_addr()?,
            Self::Udp(s) => s.local_addr()?,
        })
    }
    fn tcp(&self) -> Result<TcpListener> {
        match self {
            Self::Tcp(s) => Ok(TcpListener::from_std(s.try_clone()?)?),
            _ => bail!("TLS listener requires a TCP socket"),
        }
    }
    fn udp(&self) -> Result<UdpSocket> {
        match self {
            Self::Udp(s) => Ok(UdpSocket::from_std(s.try_clone()?)?),
            _ => bail!("QUIC listener requires a UDP socket"),
        }
    }
}
pub(crate) struct RunningListener {
    pub spec: ListenerSpec,
    pub socket: SocketReservation,
    shutdown: CancellationToken,
    task: Option<JoinHandle<()>>,
}
impl RunningListener {
    fn start(
        spec: ListenerSpec,
        socket: SocketReservation,
        tls: Arc<ServerConfig>,
        context: &TlsContext,
    ) -> Result<Self> {
        if spec.role == Role::H3 {
            let server = hickory_server::net::h3::h3_server::H3Server::with_socket_and_tls_config(
                socket.udp()?,
                tls,
            )?;
            let shutdown = CancellationToken::new();
            let task = tokio::spawn(crate::h3_listener::serve(
                server,
                spec.hostname.clone().expect("validated HTTP/3 hostname"),
                context.handler(),
                shutdown.clone(),
            ));
            return Ok(Self {
                spec,
                socket,
                shutdown,
                task: Some(task),
            });
        }
        let mut server = Server::new(context.handler());
        let timeout = Duration::from_secs(5);
        match spec.role {
            Role::Dot => {
                server.register_tls_listener_with_tls_config(socket.tcp()?, timeout, tls.clone())?
            }
            Role::Doh => server.register_https_listener_with_tls_config(
                socket.tcp()?,
                timeout,
                tls.clone(),
                spec.hostname.clone(),
                spec.path.clone().expect("validated HTTPS path"),
            )?,
            Role::Doq => {
                server.register_quic_listener_and_tls_config(socket.udp()?, timeout, tls.clone())?
            }
            Role::H3 => unreachable!("HTTP/3 uses the checked HTTP adapter"),
        }
        let shutdown = server.shutdown_token().clone();
        let task = tokio::spawn(async move {
            if let Err(error) = server.block_until_done().await {
                tracing::debug!(%error,"encrypted DNS listener stopped");
            }
        });
        Ok(Self {
            spec,
            socket,
            shutdown,
            task: Some(task),
        })
    }
    async fn stop(&mut self) {
        self.shutdown.cancel();
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
    fn endpoint(&self) -> ActualEndpoint {
        ActualEndpoint {
            transport: self.spec.role.transport(),
            local_addr: self.socket.address().expect("owned socket address"),
            server_name: self.spec.hostname.clone(),
            path: self.spec.path.clone(),
        }
    }
}
impl Drop for RunningListener {
    fn drop(&mut self) {
        self.shutdown.cancel();
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}
#[derive(Default)]
pub(crate) struct TlsListeners {
    listeners: Vec<RunningListener>,
}
impl TlsListeners {
    pub async fn start(
        config: &Config,
        tls: &PreparedTls,
        context: &TlsContext,
        base_addresses: &[SocketAddr],
    ) -> Result<Self> {
        // Acquire every socket before starting any encrypted listener task.
        let mut bindings: Vec<(ListenerSpec, SocketReservation, Arc<ServerConfig>)> = Vec::new();
        for spec in ListenerSpec::from_config(config) {
            let identity = spec
                .role
                .config(tls)
                .ok_or_else(|| anyhow::anyhow!("TLS identity was not prepared"))?;
            let socket = SocketReservation::bind(&spec)?;
            let bound = socket.address()?;
            reject_upstream_self_loop(config, bound)?;
            if base_addresses.contains(&bound)
                || bindings.iter().any(|(old, old_socket, _)| {
                    old_socket.address().ok() == Some(bound)
                        && !matches!(
                            (old.role, spec.role),
                            (Role::Doh, Role::H3) | (Role::H3, Role::Doh)
                        )
                })
            {
                bail!("listener address {bound} collides with another listener");
            }
            bindings.push((spec, socket, identity));
        }
        let mut result = Self::default();
        for (spec, socket, identity) in bindings {
            match RunningListener::start(spec, socket, identity, context) {
                Ok(listener) => result.listeners.push(listener),
                Err(error) => {
                    result.stop().await;
                    return Err(error);
                }
            }
        }
        Ok(result)
    }
    pub fn endpoints(&self) -> Vec<ActualEndpoint> {
        self.listeners
            .iter()
            .map(RunningListener::endpoint)
            .collect()
    }
    pub async fn stop(&mut self) {
        for listener in &self.listeners {
            listener.shutdown.cancel();
        }
        for listener in &mut self.listeners {
            listener.stop().await;
        }
        self.listeners.clear();
    }
}
