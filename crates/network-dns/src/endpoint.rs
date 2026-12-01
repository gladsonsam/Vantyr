//! Typed ACTUAL listener endpoints and the worker's endpoint-report wire shape.
//!
//! This module describes sockets this process really bound, using the OS-assigned
//! address captured at a successful bind (including ephemeral ports and
//! wildcard/loopback binds). It deliberately reports what is bound, not what an
//! operator advertised or what a remote controller believes is reachable. No
//! address probe is performed here, the block-page HTTP listener is never a DNS
//! endpoint, and no routable address is ever inferred from a wildcard bind.
//!
//! Every object on the wire is closed (`deny_unknown_fields`). The transport
//! mapping is the one pinned by Hickory 0.26.4: `Udp`/`Tcp` are the plaintext
//! listeners, `Protocol::Tls` is DoT, `Protocol::Https` is DoH and
//! `Protocol::Quic` is DoQ and `Protocol::H3` is HTTP/3.

use std::fmt;
use std::net::SocketAddr;
use std::time::Duration;

use chrono::{DateTime, Utc};
use hickory_server::net::xfer::Protocol;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::controller::CONTROLLER_AUDIENCE;
use crate::management::COMMAND_STATUS;

/// Route the worker posts its actual-endpoint observation to.
pub const ENDPOINT_REPORT_PATH: &str = "/worker/network/dns/endpoints/report";
/// Reuses the existing scoped report command; this is an observation only.
pub const ENDPOINT_REPORT_COMMAND: &str = COMMAND_STATUS;
pub const ENDPOINT_KIND: &str = "dns";
/// One actual listener per transport (UDP and TCP share an address), so six
/// is the hard ceiling and no block-page listener is counted.
pub const MAX_ACTUAL_ENDPOINTS: usize = 6;
/// A receipt may not outlive this bound, even when the server offers more.
pub const MAX_RECEIPT_LIFETIME: Duration = Duration::from_secs(120);
/// Freshness window applied to the observation timestamp.
pub const MAX_OBSERVATION_AGE: Duration = Duration::from_secs(60);
pub const MAX_OBSERVATION_FUTURE: Duration = Duration::from_secs(5);

/// Fixed report order. Descriptors are always sorted by this order.
pub const TRANSPORT_ORDER: [Transport; MAX_ACTUAL_ENDPOINTS] = [
    Transport::Udp,
    Transport::Tcp,
    Transport::Dot,
    Transport::Doh,
    Transport::Doq,
    Transport::H3,
];

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    Udp,
    Tcp,
    Dot,
    Doh,
    Doq,
    H3,
}

impl Transport {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Udp => "udp",
            Self::Tcp => "tcp",
            Self::Dot => "dot",
            Self::Doh => "doh",
            Self::Doq => "doq",
            Self::H3 => "h3",
        }
    }

    /// Map the ACTUAL protocol Hickory attached to a request. Encrypted
    /// listeners are pinned by the server to `Tls`/`Https`/`Quic`; there is no
    /// custom codec or guessed transport here. Any other protocol is
    /// not a registered canary endpoint.
    pub const fn from_hickory(protocol: Protocol) -> Option<Self> {
        match protocol {
            Protocol::Udp => Some(Self::Udp),
            Protocol::Tcp => Some(Self::Tcp),
            Protocol::Tls => Some(Self::Dot),
            Protocol::Https => Some(Self::Doh),
            Protocol::Quic => Some(Self::Doq),
            Protocol::H3 => Some(Self::H3),
            _ => None,
        }
    }

    /// Index in the fixed report order, used only for sorting.
    const fn order(self) -> usize {
        match self {
            Self::Udp => 0,
            Self::Tcp => 1,
            Self::Dot => 2,
            Self::Doh => 3,
            Self::Doq => 4,
            Self::H3 => 5,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ActualEndpoint {
    pub transport: Transport,
    /// The OS-assigned local address, exactly as bound. An ephemeral port,
    /// wildcard or loopback address is reported honestly and never promoted.
    pub local_addr: SocketAddr,
    /// Certificate verification name from the encrypted-listener config only.
    /// Present for DoH and `None` for every other transport.
    pub server_name: Option<String>,
    /// Accepted HTTP path from the DoH config only; `None` elsewhere.
    pub path: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EndpointReportBody {
    pub audience: String,
    pub command: String,
    pub household_id: Uuid,
    pub gateway_id: Uuid,
    pub kind: String,
    pub boot_id: Uuid,
    pub observed_at: DateTime<Utc>,
    pub policy_revision: u64,
    pub policy_published_at: DateTime<Utc>,
    /// SHA-256 of the canonical typed bytes of the CURRENT FULL policy. Never
    /// a digest of a reduced or reconstructed policy.
    pub policy_sha256: String,
    pub endpoints: Vec<ActualEndpoint>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EndpointReportReceipt {
    pub report_id: Uuid,
    pub received_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EndpointError {
    TooMany,
    DuplicateTransport(Transport),
    Unsorted,
    PlaintextMetadata(Transport),
    EncryptedMetadataMissing,
    AddressMismatch,
    InvalidReceipt(&'static str),
    StaleReceipt,
}

impl fmt::Display for EndpointError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooMany => write!(f, "more than {} actual endpoints", MAX_ACTUAL_ENDPOINTS),
            Self::DuplicateTransport(transport) => {
                write!(
                    f,
                    "duplicate actual endpoint transport {}",
                    transport.as_str()
                )
            }
            Self::Unsorted => write!(f, "actual endpoints are not in fixed transport order"),
            Self::PlaintextMetadata(transport) => write!(
                f,
                "transport {} carries encrypted-listener metadata",
                transport.as_str()
            ),
            Self::EncryptedMetadataMissing => {
                write!(f, "DoH endpoint is missing its validated name or path")
            }
            Self::AddressMismatch => write!(f, "UDP and TCP endpoints do not share a bind address"),
            Self::InvalidReceipt(part) => write!(f, "endpoint receipt field {part} is invalid"),
            Self::StaleReceipt => write!(f, "endpoint receipt is expired or not yet current"),
        }
    }
}

impl std::error::Error for EndpointError {}

impl EndpointReportReceipt {
    /// Shape, bound and freshness checks. The server is expected to bound the
    /// receipt by the live credential expiry too; that cannot be observed from
    /// the opaque bearer token, so the worker enforces the 120s ceiling and
    /// its own freshness window here.
    pub fn check(&self, now: DateTime<Utc>) -> Result<(), EndpointError> {
        if self.report_id.is_nil() {
            return Err(EndpointError::InvalidReceipt("report_id"));
        }
        if self.expires_at <= self.received_at
            || self.expires_at - self.received_at
                > chrono::Duration::seconds(MAX_RECEIPT_LIFETIME.as_secs() as i64)
        {
            return Err(EndpointError::InvalidReceipt("expires_at"));
        }
        if self.expires_at <= now {
            return Err(EndpointError::StaleReceipt);
        }
        if now - self.received_at > chrono::Duration::seconds(MAX_OBSERVATION_AGE.as_secs() as i64)
            || self.received_at - now
                > chrono::Duration::seconds(MAX_OBSERVATION_FUTURE.as_secs() as i64)
        {
            return Err(EndpointError::StaleReceipt);
        }
        Ok(())
    }
}

/// Validate a set of descriptors: closed shape, bounded, unique and sorted by
/// the fixed transport order. UDP/TCP share one address; encrypted metadata is
/// restricted to the HTTPS listeners' validated config name/path; no wildcard is rewritten.
pub fn validate_endpoints(endpoints: &[ActualEndpoint]) -> Result<(), EndpointError> {
    if endpoints.is_empty() || endpoints.len() > MAX_ACTUAL_ENDPOINTS {
        return Err(EndpointError::TooMany);
    }
    let mut seen = [false; MAX_ACTUAL_ENDPOINTS];
    let mut previous = None;
    let mut udp = None;
    let mut tcp = None;
    for endpoint in endpoints {
        let index = endpoint.transport.order();
        if seen[index] {
            return Err(EndpointError::DuplicateTransport(endpoint.transport));
        }
        seen[index] = true;
        if previous.is_some_and(|p| p >= index) {
            return Err(EndpointError::Unsorted);
        }
        previous = Some(index);
        if endpoint.local_addr.port() == 0 {
            return Err(EndpointError::InvalidReceipt("bound_port"));
        }
        match endpoint.transport {
            Transport::Doh | Transport::H3 => {
                if endpoint.server_name.is_none() || endpoint.path.is_none() {
                    return Err(EndpointError::EncryptedMetadataMissing);
                }
            }
            Transport::Udp | Transport::Tcp | Transport::Dot | Transport::Doq => {
                if endpoint.server_name.is_some() || endpoint.path.is_some() {
                    return Err(EndpointError::PlaintextMetadata(endpoint.transport));
                }
            }
        }
        match endpoint.transport {
            Transport::Udp => udp = Some(endpoint.local_addr),
            Transport::Tcp => tcp = Some(endpoint.local_addr),
            _ => {}
        }
    }
    if let (Some(udp), Some(tcp)) = (udp, tcp) {
        if udp != tcp {
            return Err(EndpointError::AddressMismatch);
        }
    }
    Ok(())
}

/// Sort raw bind descriptors into the canonical report order and reject a
/// closed-shape violation before anything is reported. Callers provide only
/// sockets they actually bound; the sinkhole page socket is never supplied.
pub fn build_actual_endpoints(
    mut entries: Vec<ActualEndpoint>,
) -> Result<Vec<ActualEndpoint>, EndpointError> {
    entries.sort_by_key(|endpoint| endpoint.transport.order());
    validate_endpoints(&entries)?;
    Ok(entries)
}

/// Build the exact audience/command/kind tuple used by every worker report.
pub fn report_labels() -> (&'static str, &'static str, &'static str) {
    (CONTROLLER_AUDIENCE, ENDPOINT_REPORT_COMMAND, ENDPOINT_KIND)
}
