//! Bounded, optional UniFi Network controller adapter for Vantyr Network.
//!
//! Discovery uses the official versioned API with verified TLS, explicit
//! operator URL/site scope and redacted API keys. Pure planners propose only
//! documented DNS override fields and gateway DHCP proxy discovery. The guarded
//! remote executor performs one-network apply, read-back verification and
//! conflict-aware rollback; uncertain writes are never retried automatically.
//!
//! These primitives do not provide saved controller credentials, parent-facing
//! orchestration, host network changes, device trust installation or evidence
//! of complete traffic coverage. No live controller validation is claimed.

pub mod auth;
pub mod capabilities;
pub mod certificate;
pub mod config;
pub mod discovery;
pub mod error;
pub mod execution;
pub mod guest;
pub mod model;
pub mod planner;
pub mod proxy_discovery;
pub mod remote_execution;
pub mod session;
pub mod session_firewall;
pub mod session_firewall_execute;
pub mod session_guest;
pub mod session_guest_access;
pub mod session_portal;
mod session_portal_preauth;
pub mod session_provision;
pub mod session_provision_execute;
pub mod session_setup;
pub mod transport;
pub mod update;

pub use auth::ApiKey;
pub use capabilities::{Capabilities, Operation, Support};
pub use config::{ControllerConfig, API_DOC_VERSION, LOCAL_BASE_PATH};
pub use discovery::{Discovery, DiscoveryReport};
pub use error::Error;
pub use execution::{
    apply, preview, rollback, verify, ApplyOutcome, AuditRecord, FieldCheck, Preview,
    PreviewStatus, Rejection, RollbackOutcome, SimulatedController, Verification,
};
pub use model::{
    get_field, remove_field, set_field, ApplicationInfo, BeforeValue, ClientObservation, DnsView,
    Ipv6View, Management, NetworkObservation, NetworkOverview, Page, SiteOverview, IPV4_DNS_PATH,
    IPV6_DNS_PATH,
};
pub use planner::{
    identity_matches, plan, plan_integrity_holds, ControllerIdentity, Dependency,
    DependencyEvidence, PlanDisposition, PlannedChange, SetupInputs, SetupPlan, WorkerEndpoint,
    ADVERTISED_DNS_PORT, WORKER_DEFAULT_PORT,
};
pub use remote_execution::{RemoteExecutor, RemoteResult, RemoteState};
pub use transport::{Endpoint, HttpTransport, RawResponse, Transport, WriteTransport};
pub use update::NetworkUpdate;

pub mod session_visibility;

/// SHA-256 as lowercase hex, the form that saved plans and approvals are compared in.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
