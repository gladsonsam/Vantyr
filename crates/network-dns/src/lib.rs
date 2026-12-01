//! Vantyr DNS: a policy-connected filtering resolver built on Hickory.
//!
//! The `vantyr-dns` binary loads a bounded JSON configuration, validates it
//! before binding anything, then serves UDP and TCP on the same loopback high
//! port by default. Every query is evaluated with the accepted policy engine;
//! allowed queries are answered by an immutable catalog snapshot (local split
//! zones plus forwarding), while denied queries receive a configured
//! NXDOMAIN, REFUSED, or sinkhole answer. Operator-configured exact-domain
//! answer overrides are applied only after a question is allowed. Alias
//! inspection covers CNAME, differing-owner A/AAAA and SVCB/HTTPS targets;
//! DNAME and other redirection mechanisms remain out of scope, as do
//! TSIG-signed queries (keys are not validated and signatures are not
//! preserved). SVCB/HTTPS hints are inspected for configured bogus IPs;
//! disabling IPv6 then strips AAAA data and IPv6 hints with their mandatory
//! references, preserving unrelated parameters.
//!
//! Durable mode is opt-in: an explicit state path and worker id turn on one
//! atomic config+policy bundle with a preserved original publication time and
//! an `Arc` snapshot swap on reload. See `README.md` for the exact behaviour
//! and limits, including what is deliberately not claimed.
//!
//! API paths used here (Hickory 0.26.4), recorded to avoid rediscovery:
//!   `hickory_server::server::{Server, Request, RequestHandler, ResponseHandler, ResponseInfo}`
//!   `hickory_server::zone_handler::{Catalog, MessageResponse, MessageResponseBuilder}`
//!   `hickory_server::store::{in_memory::InMemoryZoneHandler, forwarder::ForwardZoneHandler}`
//!   `hickory_server::proto::rr::{Name, Record, RecordSet, RrKey, RData, RecordType}`

mod admission;
pub mod bundle;
pub mod bundle_convert;
pub mod compile;
pub mod config;
pub mod controller;
pub mod diagnostics;
pub mod dot;
pub mod endpoint;
pub mod events;
pub mod filter;
pub mod filter_repair;
mod h3_listener;
pub mod handler;
pub mod managed_access;
mod managed_answers;
pub mod managed_devices;
pub mod managed_upstreams;
pub mod management;
pub mod management_dto;
pub mod management_worker;
pub mod observe;
pub mod policy;
pub(crate) mod private_reverse;
pub mod private_reverse_recovery;
pub(crate) mod private_reverse_runtime;
mod renewal;
pub mod runtime;
pub(crate) mod safe_search;
pub(crate) mod safe_search_catalog;
pub mod server;
mod service_credential;
mod service_transport;
pub(crate) mod sinkhole_page;
pub mod subscription;
mod tls_runtime;
pub mod upstream;
mod upstream_scope;
pub mod verification;

pub use bundle::{Bundle, BundleStore, BundleValidator};
pub use compile::{compile, CompileError};
pub use config::{
    read_bounded, AdmissionConfig, BindConfig, CacheConfig, Config, DenyConfig, DeviceConfig,
    DohListenerConfig, DotListenerConfig, EncryptedUpstreamSpec, FilterConfig, FilterSourceSpec,
    ListFormatSpec, MatchSpec, RecordSpec, RuleSpec, SafeSearchConfig, ScheduleSpec,
    ServiceCatalogSpec, ServiceDomainSpec, ServiceSpec, SinkholePageListenerConfig, SourceOrigin,
    SubscriptionSettings, SubscriptionSourceSpec, MAX_ADMISSION_BURST, MAX_ADMISSION_IDLE_SECS,
    MAX_ADMISSION_KEYS, MAX_ADMISSION_QPS, MAX_BOGUS_NXDOMAIN_IPS, MAX_CACHE_ENTRIES,
    MAX_CA_PEM_BYTES, MAX_CONFIG_BYTES, MAX_DOH_HOSTNAME_LEN, MAX_DOH_PATH_LEN, MAX_TLS_PATH_LEN,
};
pub use controller::{
    policy_digest, sync_once, ControllerClient, ControllerError, ControllerOptions,
    ControllerPoller, PolicyReadResponse, SyncCapability, CONTROLLER_AUDIENCE, CONTROLLER_COMMAND,
    CONTROLLER_KIND, CONTROLLER_POLICY_SCHEMA_VERSION, READ_PATH,
};
pub use endpoint::{
    build_actual_endpoints, report_labels, validate_endpoints, ActualEndpoint, EndpointError,
    EndpointReportBody, EndpointReportReceipt, Transport, ENDPOINT_KIND, ENDPOINT_REPORT_COMMAND,
    ENDPOINT_REPORT_PATH, MAX_ACTUAL_ENDPOINTS, MAX_RECEIPT_LIFETIME, TRANSPORT_ORDER,
};
pub use events::{
    protocol_label, query_type_label, BatchAck, DnsEventDto, EventBatchBody, EventClient,
    EventError, EventMetrics, EventOptions, EventQueue, EventWorker, FinalDecision, FlagsDto,
    InvalidEvent, ReporterStatusAck, ReporterStatusBody, EVENT_COMMAND, EVENT_KIND, EVENT_PATH,
    EVENT_SCHEMA_VERSION, EVENT_STATUS_PATH, MAX_EVENTS_PER_BATCH,
};
pub use filter::{
    compile_from_material, empty_filter, material_identity, no_remote,
    prepare as prepare_filter_material, validate_material_shape, FilterDerivation, FilterError,
    FilterMaterial, StoredList, StoredListDerivation, StoredServiceDerivation,
    MAX_FILTER_BUNDLE_BYTES,
};
pub use management::{ManagementClient, ManagementError, ManagementOptions, ManagementState};
pub use management_dto::{
    AppliedStatusDto, CacheSettingsDto, ClearAckDto, DenySettingsDto, DownloadState, ListFormatDto,
    ManagementConfig, PendingCacheClearView, RefreshAckDto, RuntimeSettingsDto,
    SafeSearchSettingsDto, SafeSearchYouTubeDto, ServiceCatalogDto, ServiceDomainDto, ServiceDto,
    SourceMetadataDto, SourceStatusDto, SubscriptionSourceDto, WorkerReadResponse,
    WorkerStatusBody,
};
pub use management_worker::{config_digest, ManagementWorker};
pub use observe::{DecisionObservation, ObservationLog, MAX_OBSERVATIONS};
pub use server::{
    DnsServer, DnsStatus, DurableOptions, MaterialOutcome, ReloadError, ReloadOutcome,
};
pub use subscription::{
    single_source_config, AppliedStatus, FormatValidator, RuntimeDiagnostics, SourceStatus,
    SubscriptionError, SubscriptionHandle, SubscriptionRuntime, DEFAULT_TICK,
};
pub use verification::{
    controlled_txt_query, validate_delivery_shape, validate_worker_challenge, ChallengeCandidate,
    ChallengeReadBody, ChallengeReadResponse, ChallengeRegistry, LiveIdentity, PolicyBinding,
    VerificationError, WorkerChallenge, CHECK_ZONE, MAX_CHALLENGES, MAX_CHALLENGE_LIFETIME,
    NONCE_LABEL_HEX_LEN, PROOF_HEX_LEN, VERIFICATION_KIND, VERIFICATION_READ_COMMAND,
    VERIFICATION_READ_PATH,
};
// Re-exported so callers can use the same injectable pre/post-rename seam that
// the worker itself uses for durability tests.
pub use vantyr_network_runtime::WriteHooks;
