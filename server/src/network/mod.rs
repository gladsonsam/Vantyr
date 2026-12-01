//! Vantyr Network — household inventory and explicit, household-scoped grants.
//!
//! Scope: PostgreSQL inventory (households, persons, household-owned devices,
//! assignments, connections), explicit agent enrollment and grant management,
//! the audited one-time bootstrap and a household-scoped audit trail. Routes
//! are mounted under `/api` by `app::api_routes()`, inheriting session + CSRF.
//! Platform roles never imply a network grant: `authz` is the sole source of
//! inventory access, and every object id is checked against the household from
//! the URL path. A canonical key is unique per household, never globally.
//!
//! Connections carry a required household-owned device id; assignment and
//! verified enrollment are optional, so an agentless device can own a DNS
//! connection with no person. Reported status/capabilities are facts, not
//! enforcement. No DHCP server or router management exists here; router DHCP
//! stays outside Vantyr (DNS/Proxy only).
//!
//! In scope now: household-owned DNS/Proxy gateways with one-time scoped worker
//! credentials and a bearer-authenticated heartbeat that records unverified
//! observations only. Reports are retention-bounded (age + count) and never
//! carry enforcement or canary state. Durable, versioned policy rows and an
//! explicit desired assignment are SAVED PROPOSALS; a scoped `read_policy`
//! bearer credential may retrieve its own gateway's assigned policy. Retrieval
//! is not application: there is no applied/enforced flag and no ack endpoint.
//!
//! Out of scope (later slices): real worker apply/ack/canary integration,
//! receipt/verification, session verification APIs, events ingestion, and
//! router lease hints (read-only, never an identity claim).

use std::sync::Arc;

use axum::routing::{delete, get, patch, post, put};
use axum::Router;

use crate::state::AppState;

mod api;
mod authz;
mod controller_access;
mod controller_api;
mod controller_creation;
pub(crate) mod controller_custody;
pub(crate) mod controller_db;
mod controller_dto;
mod controller_enterprise;
pub(crate) mod controller_enterprise_runtime;
mod controller_enterprise_setup;
mod controller_portal;
mod controller_service;
mod controller_setup;
mod controller_setup_api;
#[cfg(test)]
mod controller_tests;
mod db;
mod device_links;
mod device_people;
mod device_visibility;
mod dns_blocking_catalog;
mod dns_client_names;
mod dns_diagnostics;
mod dns_endpoint_api;
mod dns_endpoint_db;
mod dns_endpoint_dto;
mod dns_endpoint_service;
mod dns_events_api;
mod dns_events_db;
mod dns_events_dto;
mod dns_events_reporter_api;
mod dns_events_reporter_db;
mod dns_events_reporter_dto;
mod dns_events_reporter_service;
mod dns_events_retention;
mod dns_events_service;
mod dns_management_api;
mod dns_management_db;
mod dns_management_dto;
mod dns_management_service;
mod dns_privacy;
mod dns_verification_api;
mod dns_verification_db;
mod dns_verification_dto;
mod dns_verification_service;
mod dto;
mod enroll_api;
mod enroll_auth;
mod enroll_db;
mod enroll_dto;
mod enroll_retention;
mod enroll_service;
mod family_device_setup;
mod family_guest_entry;
mod family_portal;
mod family_wifi_access;
mod family_wifi_access_db;
mod gateway_api;
mod gateway_auth;
mod gateway_db;
mod gateway_dto;
mod gateway_renewal;
mod gateway_retention;
mod gateway_service;
pub(crate) mod home_entry;
pub(crate) mod local_appliance;
mod mutation_api;
mod mutation_db;
mod mutation_dto;
mod mutation_service;
mod network_alert_api;
mod network_alert_api_dto;
mod network_alert_application;
mod network_alert_catalog;
mod network_alert_db;
mod network_alert_dto;
#[cfg(test)]
mod network_alert_http_tests;
mod network_alert_intake;
#[cfg(test)]
mod network_alert_intake_tests;
#[cfg(test)]
mod network_alert_lifecycle_tests;
mod network_alert_match;
#[cfg(test)]
mod network_alert_match_tests;
mod network_alert_observation;
pub(crate) mod network_alert_push;
mod network_alert_retention;
#[cfg(test)]
mod network_alert_retention_tests;
mod network_alert_service;
#[cfg(test)]
mod network_alert_store_tests;
mod parent_session;
mod people_directory;
mod policy_api;
mod policy_approval_authority;
mod policy_approval_payload;
mod policy_approvals_api;
mod policy_approvals_db;
mod policy_approvals_dto;
mod policy_approvals_service;
mod policy_db;
mod policy_dto;
mod policy_http_input;
mod policy_service;
mod policy_stored;
pub(crate) mod router_observations;
pub use family_guest_entry::is_bootstrap_path as is_guest_bootstrap_path;
pub use family_portal::public_routes as family_routes;
mod home_categories;
mod home_network_scope;
mod home_proxy;
#[cfg(target_os = "linux")]
mod home_proxy_activity;
mod home_proxy_api;
#[cfg(target_os = "linux")]
mod home_proxy_pki;
#[cfg(target_os = "linux")]
pub(crate) mod home_proxy_runtime;
#[cfg(target_os = "linux")]
pub(crate) mod home_proxy_setup;
mod home_proxy_state;
mod proxy_api;
mod proxy_auth;
mod proxy_db;
mod proxy_dto;
mod proxy_events_api;
mod proxy_events_db;
mod proxy_events_dto;
mod proxy_events_service;
mod proxy_service;
mod read_api;
mod read_db;
mod read_dto;
mod service;

#[cfg(test)]
mod dns_endpoint_tests;
#[cfg(test)]
mod dns_endpoint_verification_http_tests;
#[cfg(test)]
mod dns_events_tests;
#[cfg(test)]
mod dns_events_worker_e2e_tests;
#[cfg(test)]
mod dns_management_e2e_tests;
#[cfg(test)]
mod dns_management_tests;
#[cfg(test)]
mod dns_verification_tests;
#[cfg(test)]
mod enroll_tests;
#[cfg(test)]
mod frontend_contract_tests;
#[cfg(test)]
mod frontend_proxy_history_contract_tests;
#[cfg(test)]
mod gateway_retention_tests;
#[cfg(test)]
mod gateway_tests;
#[cfg(test)]
mod mutation_tests;
#[cfg(test)]
mod policy_tests;
#[cfg(test)]
mod proxy_e2e_tests;
#[cfg(test)]
pub(crate) use proxy_e2e_tests::run_on_thread as run_owned_proxy_case;
#[cfg(test)]
mod proxy_events_tests;
#[cfg(test)]
mod proxy_origin_tests;
#[cfg(test)]
mod proxy_tests;
#[cfg(test)]
mod read_tests;
#[cfg(test)]
mod tests;

// Kept public for the periodic retention task / tests; this slice enforces the
// same bounds on every write, so no core plumbing change is needed yet.
#[allow(unused_imports)]
pub use dns_events_retention::prune_dns_events;
pub use enroll_retention::{prune_enrollment_attempts, prune_enrollment_records};
pub use gateway_api::worker_routes;
pub use gateway_retention::prune_gateway_reports;
pub use home_proxy_api::device_routes;
pub use proxy_api::worker_routes as proxy_worker_routes;
pub use proxy_events_service::prune_proxy_events;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .merge(controller_api::routes())
        .merge(router_observations::routes())
        .merge(device_links::routes())
        .merge(device_visibility::routes())
        .merge(device_people::routes())
        .merge(people_directory::routes())
        .merge(controller_setup_api::routes())
        .merge(controller_portal::routes())
        .merge(controller_creation::routes())
        .merge(controller_access::routes())
        .merge(controller_enterprise::routes())
        .merge(controller_enterprise_setup::routes())
        .merge(controller_enterprise_runtime::parent_routes())
        .merge(family_wifi_access::parent_routes())
        // One-time, admin-only bootstrap and household provisioning.
        .route("/network/bootstrap", post(api::bootstrap))
        .route(
            "/network/households/{hid}/setup/local",
            get(local_appliance::status).post(local_appliance::setup),
        )
        .route(
            "/network/households",
            get(api::households_list).post(api::household_create),
        )
        // Household configuration edit (name / timezone only).
        .route(
            "/network/households/{hid}",
            patch(mutation_api::household_patch),
        )
        // Persons.
        .route(
            "/network/households/{hid}/persons",
            get(api::persons_list).post(api::person_create),
        )
        .route(
            "/network/households/{hid}/persons/{pid}",
            patch(api::person_patch).delete(mutation_api::person_delete),
        )
        // Household-owned devices.
        .route(
            "/network/households/{hid}/devices",
            get(api::devices_list).post(api::device_create),
        )
        .route(
            "/network/households/{hid}/devices/{did}",
            patch(api::device_patch).delete(mutation_api::device_delete),
        )
        // Person-to-device assignments.
        .route(
            "/network/households/{hid}/assignments",
            get(api::assignments_list).post(api::assignment_create),
        )
        .route(
            "/network/households/{hid}/assignments/{aid}",
            patch(api::assignment_patch).delete(mutation_api::assignment_delete),
        )
        // Connections with separate kind / provenance / capabilities / status.
        .route(
            "/network/households/{hid}/connections",
            get(api::connections_list).post(api::connection_create),
        )
        .route(
            "/network/households/{hid}/connections/{cid}",
            patch(api::connection_patch).delete(mutation_api::connection_delete),
        )
        // Explicit enrollment of an existing agent into a household.
        .route(
            "/network/households/{hid}/agent-enrollments",
            get(api::enrollments_list).post(api::enrollment_create),
        )
        // Household-scoped audit and grants.
        .route("/network/households/{hid}/audit", get(api::audit_list))
        .route(
            "/network/households/{hid}/grants",
            get(api::grants_list).post(api::grant_create),
        )
        .route(
            "/network/households/{hid}/grants/{uid}/{grant}",
            axum::routing::delete(api::grant_delete),
        )
        // Vantyr Network gateways (DNS/Proxy) and their scoped worker credentials.
        .route(
            "/network/households/{hid}/gateways",
            get(gateway_api::gateways_list).post(gateway_api::gateway_create),
        )
        .route(
            "/network/households/{hid}/gateways/{gid}",
            patch(mutation_api::gateway_patch).delete(gateway_api::gateway_revoke),
        )
        .route(
            "/network/households/{hid}/gateways/{gid}/credentials",
            get(gateway_api::credentials_list).post(gateway_api::credential_issue),
        )
        .route(
            "/network/households/{hid}/gateways/{gid}/credentials/{cid}",
            axum::routing::delete(gateway_api::credential_revoke),
        )
        .route(
            "/network/households/{hid}/gateways/{gid}/credentials/{cid}/rotate",
            post(gateway_api::credential_rotate),
        )
        .route(
            "/network/households/{hid}/gateways/{gid}/reports",
            get(gateway_api::reports_list),
        )
        .merge(enroll_routes())
        .merge(policy_routes())
        .merge(proxy_api::routes())
        .merge(home_proxy_api::routes())
        .merge(family_portal::parent_routes())
        .merge(home_network_scope::routes())
        .merge(home_categories::routes())
        .merge(dns_management_routes())
        .merge(network_alert_routes())
        .merge(dns_endpoint_routes())
}

/// Bounded DNS endpoint/verification admin routes. They inherit the dashboard
/// session cookie + CSRF middleware from `app::api_routes()` and every handler
/// rechecks the exact household admin grant; no worker Bearer is accepted here.
/// Bodies are strict and capped. Reported/verified facets stay separate and no
/// universal readiness badge is stored.
fn dns_endpoint_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/network/households/{hid}/gateways/{gid}/dns/endpoints",
            get(dns_endpoint_api::endpoints),
        )
        .route(
            "/network/households/{hid}/gateways/{gid}/dns/advertised-intent",
            put(dns_endpoint_api::put_intent),
        )
        .route(
            "/network/households/{hid}/gateways/{gid}/dns/status",
            get(dns_endpoint_api::status),
        )
        .route(
            "/network/households/{hid}/gateways/{gid}/dns/verifications",
            post(dns_verification_api::issue_challenge),
        )
        .route(
            "/network/households/{hid}/gateways/{gid}/dns/verifications/{challenge_id}/complete",
            post(dns_verification_api::complete_challenge),
        )
        .layer(axum::extract::DefaultBodyLimit::max(32 * 1024))
}

/// Bounded DNS management admin routes. No policy route is touched: a saved
/// management config is desire only until a Stage B worker reports it.
fn dns_management_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/network/households/{hid}/dns/blocking/catalog",
            get(dns_blocking_catalog::get_catalog),
        )
        .route(
            "/network/households/{hid}/dns/management",
            get(dns_management_api::management_get).patch(dns_management_api::management_patch),
        )
        .route(
            "/network/households/{hid}/dns/lists/{source_id}/refresh",
            post(dns_management_api::refresh),
        )
        .route(
            "/network/households/{hid}/dns/privacy",
            get(dns_privacy::get).post(dns_privacy::save),
        )
        .route(
            "/network/households/{hid}/dns/diagnostics",
            post(dns_diagnostics::create),
        )
        .route(
            "/network/households/{hid}/dns/diagnostics/{id}",
            get(dns_diagnostics::get),
        )
        .route(
            "/network/households/{hid}/dns/cache/clear",
            post(dns_management_api::cache_clear),
        )
        .route(
            "/network/households/{hid}/dns/status",
            get(dns_management_api::status_get),
        )
        .merge(dns_events_routes())
        .merge(proxy_events_routes())
        .layer(axum::extract::DefaultBodyLimit::max(
            dns_management_dto::MAX_REQUEST_BYTES,
        ))
}

/// Bounded DNS query-log reads. GET only, so CSRF is not required; the session
/// cookie and an explicit household grant are. No worker Bearer is accepted.
/// The worker ingest route is registered separately on the cookie-free router.
fn proxy_events_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/network/households/{hid}/proxy/events",
            get(proxy_events_api::events_search),
        )
        .route(
            "/network/households/{hid}/proxy/stats",
            get(proxy_events_api::events_stats),
        )
}

fn dns_events_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/network/households/{hid}/dns/events",
            get(dns_events_api::events_search),
        )
        .route(
            "/network/households/{hid}/dns/stats",
            get(dns_events_api::events_stats),
        )
        .route(
            "/network/households/{hid}/dns/reporters",
            get(dns_events_reporter_api::reporters_list),
        )
}

/// BYOD enrollment routes inherit session + CSRF from `app::api_routes()`.
/// Bodies are tiny; a small cap keeps hostile payloads out of deserialization.
fn enroll_routes() -> Router<Arc<AppState>> {
    Router::new()
        // Self-service discovery of the CALLER's own enrollment contexts only.
        // Must not become an administrative household-discovery route.
        .route(
            "/network/enrollment-contexts",
            get(read_api::enrollment_contexts),
        )
        // Admin-only: explicit binding of a real dashboard user to a person.
        .route(
            "/network/households/{hid}/bindings",
            get(enroll_api::bindings_list).post(enroll_api::binding_create),
        )
        .route(
            "/network/households/{hid}/bindings/{bid}",
            delete(enroll_api::binding_delete),
        )
        .route(
            "/network/households/{hid}/bindings/{bid}/device-authorizations",
            get(enroll_api::device_authorizations_list)
                .post(enroll_api::device_authorization_create),
        )
        // Self-service: only the caller's own enrollments/grants/sessions.
        .route(
            "/network/households/{hid}/enroll/devices",
            get(enroll_api::own_devices_list).post(enroll_api::device_register),
        )
        .route(
            "/network/households/{hid}/enroll/devices/{did}",
            delete(enroll_api::device_enrollment_end),
        )
        .route(
            "/network/households/{hid}/enroll/grants",
            get(enroll_api::own_grants_list).post(enroll_api::grant_request),
        )
        .route(
            "/network/households/{hid}/enroll/grants/consume",
            post(enroll_api::grant_consume),
        )
        .route(
            "/network/households/{hid}/enroll/sessions",
            get(enroll_api::own_sessions_list).delete(enroll_api::sessions_end_all),
        )
        .route(
            "/network/households/{hid}/enroll/sessions/{sid}",
            delete(enroll_api::session_end),
        )
        .layer(axum::extract::DefaultBodyLimit::max(16 * 1024))
}

/// Policy admin routes share a small request-body cap: the stored canonical
/// policy is bounded to 64 KiB, so a larger request is refused before any
/// deserialization or database work. Desired assignment bodies are smaller
/// still and use the same cap.
fn policy_routes() -> Router<Arc<AppState>> {
    Router::new()
        // Durable, versioned policy: publish/list/rollback (saved proposals only).
        .route(
            "/network/households/{hid}/policies",
            get(policy_api::policies_list).post(policy_api::policies_publish),
        )
        // Read contracts. The literal segments are registered before the
        // `{revision}` catch-all so they can never be parsed as a revision.
        .route(
            "/network/households/{hid}/policies/current",
            get(read_api::policy_current),
        )
        .route(
            "/network/households/{hid}/policies/diff",
            get(read_api::policy_diff),
        )
        // Candidate authenticated policy management: literal segments precede
        // the revision catch-all. All handlers reuse household admin + CSRF,
        // and their services recheck locked authority and exact CAS intent.
        .route(
            "/network/households/{hid}/policies/approvals",
            post(policy_approvals_api::approve),
        )
        .route(
            "/network/households/{hid}/policies/approvals/detach",
            post(policy_approvals_api::detach),
        )
        .route(
            "/network/households/{hid}/policies/approvals/{approval_id}/revoke",
            post(policy_approvals_api::revoke),
        )
        .route(
            "/network/households/{hid}/policies/disable-device-profiles",
            post(policy_api::disable_device_profiles),
        )
        .route(
            "/network/households/{hid}/policies/{revision}",
            get(read_api::policy_revision),
        )
        .route(
            "/network/households/{hid}/policies/rollback",
            post(policy_api::policies_rollback),
        )
        // Explicit desired assignment: saved/proposed, never applied/enforced.
        .route(
            "/network/households/{hid}/gateways/{gid}/desired-policy",
            get(policy_api::desired_get).put(policy_api::desired_set),
        )
        .layer(axum::extract::DefaultBodyLimit::max(128 * 1024))
}

#[cfg(test)]
mod policy_approvals_contract_tests;

#[cfg(test)]
mod policy_approvals_storage_tests;

#[cfg(test)]
mod policy_approvals_service_tests;

#[cfg(test)]
mod policy_publication_transition_tests;

#[cfg(test)]
mod policy_inventory_authority_tests;

#[cfg(test)]
mod policy_delivery_tests;

#[cfg(test)]
mod policy_delivery_lifecycle_tests;

#[cfg(test)]
mod policy_delivery_consumer_tests;

#[cfg(test)]
mod policy_publisher_service_tests;

#[cfg(test)]
mod policy_delivery_proxy_consumer_tests;

#[cfg(test)]
mod policy_delivery_account_invalidation_tests;

#[cfg(test)]
mod policy_public_http_tests;

#[cfg(test)]
mod policy_runtime_pin_tests;

#[cfg(test)]
mod policy_approval_http_tests;

#[cfg(test)]
mod frontend_policy_authoring_contract_tests;

/// Household-scoped network alert admin/history routes. Inherits the real
/// `/api` session + CSRF middleware from `app::api_routes()`. No agent route,
/// no global broadcast, no provider fanout and no caller-supplied provenance.
/// Crate-visible so root fixtures can mount the family in isolation.
pub(crate) fn network_alert_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/network/households/{hid}/alert-self",
            get(network_alert_api::self_binding),
        )
        .route(
            "/network/households/{hid}/alert-browser",
            post(network_alert_api::register_browser),
        )
        .route(
            "/network/households/{hid}/alert-deliveries/{job_id}",
            get(network_alert_api::delivery),
        )
        .route(
            "/network/households/{hid}/alert-categories",
            get(network_alert_api::categories),
        )
        .route(
            "/network/households/{hid}/alert-rules",
            get(network_alert_api::rules).post(network_alert_api::create),
        )
        .route(
            "/network/households/{hid}/alert-rules/{rule_id}",
            get(network_alert_api::rule)
                .put(network_alert_api::update)
                .delete(network_alert_api::delete),
        )
        .route(
            "/network/households/{hid}/alert-history",
            get(network_alert_api::history),
        )
        .route(
            "/network/households/{hid}/alert-bindings",
            get(network_alert_api::bindings).post(network_alert_api::create_binding),
        )
        .route(
            "/network/households/{hid}/alert-bindings/{binding_id}/disable",
            post(network_alert_api::disable_binding),
        )
        .route(
            "/network/households/{hid}/alert-capabilities",
            get(network_alert_api::capabilities),
        )
        .layer(axum::extract::DefaultBodyLimit::max(
            network_alert_dto::MAX_RULE_BODY_BYTES,
        ))
}
