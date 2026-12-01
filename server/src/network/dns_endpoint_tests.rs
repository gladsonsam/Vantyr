//! Source test fixtures for the closed DNS endpoint wire and its validation.
//! These are pure unit tests: no sockets, no database, no execution in this
//! source-only handoff. ROOT declares the module when mounting the family.

use std::net::SocketAddr;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde_json::{json, Value};
use uuid::Uuid;

use super::dns_endpoint_dto as dto;
use super::gateway_auth;

fn endpoint(
    transport: dto::Transport,
    addr: &str,
    name: Option<&str>,
    path: Option<&str>,
) -> dto::ActualEndpoint {
    dto::ActualEndpoint {
        transport,
        local_addr: addr.parse::<SocketAddr>().unwrap(),
        server_name: name.map(str::to_owned),
        path: path.map(str::to_owned),
    }
}

fn report(
    endpoints: Vec<dto::ActualEndpoint>,
    observed_at: DateTime<Utc>,
) -> dto::EndpointReportBody {
    dto::EndpointReportBody {
        audience: gateway_auth::AUDIENCE.to_owned(),
        command: gateway_auth::COMMAND_REPORT_DNS_STATUS.to_owned(),
        household_id: Uuid::new_v4(),
        gateway_id: Uuid::new_v4(),
        kind: "dns".to_owned(),
        boot_id: Uuid::new_v4(),
        observed_at,
        policy_revision: 7,
        policy_published_at: observed_at - ChronoDuration::seconds(90),
        policy_sha256: "a".repeat(64),
        endpoints,
    }
}

#[test]
fn transport_is_a_closed_snake_case_set_with_fixed_order() {
    assert_eq!(dto::Transport::ALL.len(), 6);
    for (index, transport) in dto::Transport::ALL.iter().enumerate() {
        assert_eq!(transport.order() as usize, index);
        assert_eq!(dto::Transport::parse(transport.as_str()), Some(*transport));
        assert_eq!(
            serde_json::to_value(transport).unwrap(),
            json!(transport.as_str())
        );
    }
    assert_eq!(dto::Transport::parse("http"), None);
    assert_eq!(dto::Transport::parse("UDP"), None);
    assert!(dto::Transport::Doh.is_encrypted());
    assert!(!dto::Transport::Udp.is_encrypted());
}

#[test]
fn endpoint_shape_enforces_encrypted_names_and_doh_paths() {
    let plain = endpoint(dto::Transport::Udp, "127.0.0.1:53", None, None);
    assert!(
        dto::validate_endpoint(&plain).is_ok(),
        "loopback is reported honestly"
    );
    let wildcard = endpoint(dto::Transport::Tcp, "0.0.0.0:53", None, None);
    assert!(
        dto::validate_endpoint(&wildcard).is_ok(),
        "wildcard is reported honestly"
    );
    assert!(dto::validate_endpoint(&endpoint(
        dto::Transport::Tcp,
        "127.0.0.1:53",
        Some("dns.example.com"),
        None,
    ))
    .is_err());
    assert!(
        dto::validate_endpoint(&endpoint(dto::Transport::Dot, "127.0.0.1:853", None, None,))
            .is_ok()
    );
    assert!(dto::validate_endpoint(&endpoint(
        dto::Transport::Dot,
        "127.0.0.1:853",
        Some("dns.example.com"),
        None,
    ))
    .is_err());
    assert!(
        dto::validate_endpoint(&endpoint(dto::Transport::Doh, "127.0.0.1:443", None, None,))
            .is_err()
    );
    assert!(dto::validate_endpoint(&endpoint(
        dto::Transport::Doh,
        "127.0.0.1:443",
        Some("dns.example.com"),
        Some("/dns-query"),
    ))
    .is_ok());
    assert!(
        dto::validate_endpoint(&endpoint(
            dto::Transport::Doh,
            "127.0.0.1:443",
            None,
            Some("dns-query"),
        ))
        .is_err(),
        "path must be absolute"
    );
    // A valid path alone is not enough: the worker binds DoH only from a
    // validated config with exactly one hostname, and the server mirrors it.
    assert!(
        dto::validate_endpoint(&endpoint(
            dto::Transport::Doh,
            "127.0.0.1:443",
            None,
            Some("/dns-query"),
        ))
        .is_err(),
        "DoH requires its configured server name"
    );
}

#[test]
fn endpoint_cap_duplicate_transport_and_canonical_sort() {
    let udp = endpoint(dto::Transport::Udp, "127.0.0.1:53", None, None);
    let tcp = endpoint(dto::Transport::Tcp, "127.0.0.1:53", None, None);
    let dot = endpoint(dto::Transport::Dot, "127.0.0.1:853", None, None);
    let doh = endpoint(
        dto::Transport::Doh,
        "127.0.0.1:443",
        Some("dns.example.com"),
        Some("/dns-query"),
    );
    let doq = endpoint(dto::Transport::Doq, "127.0.0.1:784", None, None);
    let h3 = endpoint(
        dto::Transport::H3,
        "127.0.0.1:443",
        Some("dns.example.com"),
        Some("/dns-query"),
    );
    let mut reversed = vec![h3, doq, doh.clone(), dot, tcp, udp.clone()];
    dto::canonicalize_endpoints(&mut reversed).unwrap();
    assert_eq!(
        reversed.iter().map(|e| e.transport).collect::<Vec<_>>(),
        vec![
            dto::Transport::Udp,
            dto::Transport::Tcp,
            dto::Transport::Dot,
            dto::Transport::Doh,
            dto::Transport::Doq,
            dto::Transport::H3,
        ]
    );
    assert!(dto::canonicalize_endpoints(&mut vec![udp.clone(), udp.clone()]).is_err());
    reversed.push(udp);
    assert!(
        dto::canonicalize_endpoints(&mut reversed).is_err(),
        "cap is six"
    );
}

#[test]
fn report_identity_is_order_independent_and_tracks_boot_and_policy() {
    let now = "2026-11-28T00:00:00Z".parse::<DateTime<Utc>>().unwrap();
    let udp = endpoint(dto::Transport::Udp, "127.0.0.1:53", None, None);
    let tcp = endpoint(dto::Transport::Tcp, "127.0.0.1:53", None, None);
    let mut first = report(vec![tcp.clone(), udp.clone()], now);
    let second = report(vec![udp, tcp], now);
    // Same report coordinates, opposite endpoint order.
    first.household_id = second.household_id;
    first.gateway_id = second.gateway_id;
    first.boot_id = second.boot_id;
    assert_eq!(
        dto::report_identity_sha256(&first).unwrap(),
        dto::report_identity_sha256(&second).unwrap()
    );
    first.boot_id = Uuid::new_v4();
    assert_ne!(
        dto::report_identity_sha256(&first).unwrap(),
        dto::report_identity_sha256(&second).unwrap()
    );
    first.boot_id = second.boot_id;
    first.policy_revision += 1;
    assert_ne!(
        dto::report_identity_sha256(&first).unwrap(),
        dto::report_identity_sha256(&second).unwrap()
    );
}

#[test]
fn report_validation_bounds_envelope_time_and_digest() {
    let now = "2026-11-28T00:00:00Z".parse::<DateTime<Utc>>().unwrap();
    let mut body = report(
        vec![endpoint(dto::Transport::Udp, "127.0.0.1:53", None, None)],
        now,
    );
    assert!(dto::validate_report_body(&body, now).is_ok());

    body.observed_at = now - dto::MAX_OBSERVED_AGE - ChronoDuration::seconds(1);
    assert!(
        dto::validate_report_body(&body, now).is_err(),
        "stale observation"
    );
    body.observed_at = now + dto::MAX_FUTURE_SKEW + ChronoDuration::seconds(1);
    assert!(
        dto::validate_report_body(&body, now).is_err(),
        "future observation"
    );
    body.observed_at = now;

    body.command = "read_dns_management".into();
    assert!(dto::validate_report_body(&body, now).is_err());
    body.command = gateway_auth::COMMAND_REPORT_DNS_STATUS.to_owned();
    body.audience = "other-worker".into();
    assert!(dto::validate_report_body(&body, now).is_err());
    body.audience = gateway_auth::AUDIENCE.to_owned();
    body.kind = "proxy".into();
    assert!(dto::validate_report_body(&body, now).is_err());
    body.kind = "dns".into();

    body.policy_sha256 = "A".repeat(64);
    assert!(
        dto::validate_report_body(&body, now).is_err(),
        "digest must be lower hex"
    );
    body.policy_sha256 = "a".repeat(64);
    body.policy_revision = 0;
    assert!(dto::validate_report_body(&body, now).is_err());
}

#[test]
fn advertised_intent_is_bound_and_never_a_reachability_claim() {
    let intent = dto::AdvertisedIntent {
        transport: dto::Transport::Doh,
        target: "dns.example.com".into(),
        note: Some("operator declared only".into()),
    };
    assert!(dto::validate_intent(&intent).is_ok());
    let mut bad_target = intent.clone();
    bad_target.target = "  dns.example.com  ".into();
    assert!(dto::validate_intent(&bad_target).is_err());
    let mut bad_note = intent;
    bad_note.note = Some(String::new());
    assert!(dto::validate_intent(&bad_note).is_err());
}

#[test]
fn wire_objects_require_all_fields_and_reject_unknown_fields() {
    let value: Value = json!({
        "transport": "udp",
        "local_addr": "127.0.0.1:53",
        "server_name": null,
        "path": null,
    });
    let parsed: dto::ActualEndpoint = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(&parsed).unwrap(), value);

    let mut extra = value;
    extra["cert_path"] = json!("/etc/secret.pem");
    assert!(serde_json::from_value::<dto::ActualEndpoint>(extra).is_err());

    let unknown_intent = json!({
        "expected_version": 1,
        "intent": {"transport":"udp","target":"example.com","note":null,"fetched":true},
    });
    assert!(serde_json::from_value::<dto::PutAdvertisedIntentBody>(unknown_intent).is_err());
    assert!(dto::is_digest(&"a".repeat(64)));
    assert!(!dto::is_digest(&"a".repeat(63)));
}
