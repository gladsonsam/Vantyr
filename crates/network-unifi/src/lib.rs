//! Bounded UniFi Network controller adapter: read-only discovery, plans that
//! change only documented DNS override fields, and guarded one-network apply,
//! read-back verification and conflict-aware rollback. TLS is always verified,
//! API keys are redacted, and uncertain writes are never retried automatically.

pub mod auth;
pub mod capabilities;
pub mod certificate;
pub mod config;
pub mod discovery;
pub mod error;
pub mod model;
pub mod planner;
pub mod remote_execution;
pub mod session;
pub mod session_setup;
pub mod session_visibility;
pub mod transport;
pub mod update;

pub use auth::ApiKey;
pub use capabilities::{Capabilities, Operation, Support};
pub use config::{ControllerConfig, API_DOC_VERSION, LOCAL_BASE_PATH};
pub use discovery::{Discovery, DiscoveryReport};
pub use error::Error;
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
