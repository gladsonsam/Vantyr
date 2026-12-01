//! SOURCE FIXTURE ONLY. Not executed in this change set.
//!
//! These tests exercise the callable composition end to end when a later
//! change grants execution: a real UDP/TCP bind on an OS-assigned ephemeral
//! port, the typed actual-endpoint report, one validated challenge installed
//! through the low-level API, and the exact TXT answer through the real query
//! handler. No test opens a block-page listener, contacts an external network,
//! writes durable state, or claims a device/person/universal-traffic proof.
//! All sockets are bounded and owned by the server under test.

mod support;

use std::net::{IpAddr, Ipv4Addr};
use std::str::FromStr;
use std::time::Duration;

use chrono::Utc;
use hickory_server::proto::rr::{RData, RecordType};
use support::{assert_code, tcp_query, udp_query, HOUSEHOLD};
use uuid::Uuid;
use vantyr_network_dns::endpoint::{Transport, MAX_ACTUAL_ENDPOINTS};
use vantyr_network_dns::verification::{CHECK_ZONE, MAX_CHALLENGE_LIFETIME, NONCE_LABEL_HEX_LEN};
use vantyr_network_dns::{
    Config, DnsServer, EndpointReportReceipt, Transport as ExportedTransport, WorkerChallenge,
};

const GATEWAY: &str = "22222222-3333-4444-5555-666666666666";

fn household_id() -> Uuid {
    Uuid::parse_str(HOUSEHOLD).unwrap()
}

fn gateway_id() -> Uuid {
    Uuid::parse_str(GATEWAY).unwrap()
}

fn nonce() -> String {
    format!(
        "{}.{}.{}",
        "a".repeat(NONCE_LABEL_HEX_LEN),
        "b".repeat(NONCE_LABEL_HEX_LEN),
        CHECK_ZONE
    )
}

fn challenge(
    server: &DnsServer,
    report_id: Uuid,
    qname: String,
    proof: String,
    report: &vantyr_network_dns::endpoint::EndpointReportBody,
    expires_at: chrono::DateTime<chrono::Utc>,
) -> WorkerChallenge {
    WorkerChallenge {
        challenge_id: Uuid::new_v4(),
        boot_id: server.boot_id(),
        report_id,
        transport: Transport::Udp,
        policy_revision: report.policy_revision,
        policy_published_at: report.policy_published_at,
        policy_sha256: report.policy_sha256.clone(),
        qname,
        proof,
        expires_at,
    }
}

fn receipt(report_id: Uuid) -> EndpointReportReceipt {
    let now = Utc::now();
    EndpointReportReceipt {
        report_id,
        received_at: now,
        expires_at: now + Duration::from_secs(120),
    }
}

#[tokio::test]
async fn actual_endpoints_report_real_ephemeral_udp_tcp_without_blockpage() {
    let config = Config::parse(support::test_config(0, "").as_bytes()).unwrap();
    let server = DnsServer::start(config).await.unwrap();

    let endpoints = server.actual_endpoints();
    assert_eq!(endpoints.len(), 2, "only UDP and TCP are bound here");
    assert!(endpoints.len() <= MAX_ACTUAL_ENDPOINTS);
    assert_eq!(endpoints[0].transport, Transport::Udp);
    assert_eq!(endpoints[1].transport, ExportedTransport::Tcp);
    assert_eq!(endpoints[0].local_addr, endpoints[1].local_addr);
    assert_ne!(endpoints[0].local_addr.port(), 0, "OS assigned a real port");
    assert!(
        endpoints[0].local_addr.ip().is_loopback(),
        "wildcard not promoted"
    );
    assert!(endpoints
        .iter()
        .all(|endpoint| endpoint.server_name.is_none()));
    assert!(endpoints.iter().all(|endpoint| endpoint.path.is_none()));
    assert!(
        server.sinkhole_page_bound_addr().is_none(),
        "block page is never an endpoint"
    );

    let report = server.endpoint_report(household_id(), gateway_id(), Utc::now());
    assert_eq!(report.audience, "vantyr-gateway-worker");
    assert_eq!(report.command, "report_dns_status");
    assert_eq!(report.kind, "dns");
    assert_eq!(report.household_id, household_id());
    assert_eq!(report.gateway_id, gateway_id());
    assert_eq!(report.boot_id, server.boot_id());
    assert_eq!(report.endpoints, endpoints);
    assert_eq!(report.policy_sha256, server.policy_digest());
    assert!(!server.boot_id().is_nil());

    // A receipt with a short, non-expired window binds the pull identity.
    let report_id = Uuid::new_v4();
    server
        .accept_report_receipt(receipt(report_id), Utc::now())
        .unwrap();

    server.stop().await;
}

#[tokio::test]
async fn installed_exact_txt_has_zero_ttl_and_no_upstream() {
    let config = Config::parse(support::test_config(0, "").as_bytes()).unwrap();
    let server = DnsServer::start(config).await.unwrap();
    let target = server.actual_endpoints()[0].local_addr;

    let report = server.endpoint_report(household_id(), gateway_id(), Utc::now());
    let report_id = Uuid::new_v4();
    server
        .accept_report_receipt(receipt(report_id), Utc::now())
        .unwrap();

    let name = nonce();
    let proof = "c".repeat(64);
    let now = Utc::now();
    server
        .install_validated_challenge(
            challenge(
                &server,
                report_id,
                name.clone(),
                proof.clone(),
                &report,
                now + Duration::from_secs(30),
            ),
            now,
            now,
        )
        .unwrap();
    assert_eq!(server.challenge_count(), 1);
    assert_eq!(
        vantyr_network_dns::controlled_txt_query(
            target,
            Transport::Udp,
            &name,
            Duration::from_secs(2)
        )
        .await
        .unwrap(),
        Some(proof.clone()),
        "the controlled probe must send .invalid names to the selected worker",
    );

    // Real UDP query through the maintained Hickory codec. The canary branch
    // runs before policy and upstream, so no upstream is configured or needed.
    let answer = udp_query(
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)),
        target,
        &name,
        RecordType::TXT,
    )
    .await;
    assert_code(&answer, hickory_server::proto::op::ResponseCode::NoError);
    assert_eq!(answer.answers.len(), 1);
    let record = &answer.answers[0];
    assert_eq!(record.ttl, 0);
    match &record.data {
        RData::TXT(text) => {
            assert_eq!(text.txt_data.len(), 1);
            assert_eq!(text.txt_data[0].as_ref(), proof.as_bytes());
        }
        other => panic!("expected one TXT proof, got {other:?}"),
    }

    // Same registered name, wrong type: explicit refusal, no secret.
    let wrong_type = udp_query(
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)),
        target,
        &name,
        RecordType::A,
    )
    .await;
    assert_code(
        &wrong_type,
        hickory_server::proto::op::ResponseCode::Refused,
    );
    assert!(wrong_type.answers.is_empty());

    // Same registered name on another real transport: the exact binding does
    // not match, but the recognized private namespace is refused locally rather
    // than exported to policy, events or an upstream. No proof is returned.
    let wrong_transport = tcp_query(
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)),
        target,
        &name,
        RecordType::TXT,
    )
    .await;
    assert_code(
        &wrong_transport,
        hickory_server::proto::op::ResponseCode::Refused,
    );
    assert!(wrong_transport.answers.is_empty());

    server.stop().await;
}

#[tokio::test]
async fn expired_and_reloaded_challenges_stop_answering() {
    let config = Config::parse(support::test_config(0, "").as_bytes()).unwrap();
    let server = DnsServer::start(config).await.unwrap();
    let target = server.actual_endpoints()[0].local_addr;
    let report = server.endpoint_report(household_id(), gateway_id(), Utc::now());
    let report_id = Uuid::new_v4();
    server
        .accept_report_receipt(receipt(report_id), Utc::now())
        .unwrap();

    let name = nonce();
    let now = Utc::now();
    // Short-lived but within the 60s ceiling.
    server
        .install_validated_challenge(
            challenge(
                &server,
                report_id,
                name.clone(),
                "d".repeat(64),
                &report,
                now + Duration::from_secs(1),
            ),
            now,
            now,
        )
        .unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let expired = udp_query(
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)),
        target,
        &name,
        RecordType::TXT,
    )
    .await;
    // The nonce is still recognized as private even though the binding is dead.
    assert_code(&expired, hickory_server::proto::op::ResponseCode::Refused);
    assert!(expired.answers.is_empty());

    // A newer full snapshot makes a still-unexpired challenge unusable.
    let fresh = nonce();
    let now = Utc::now();
    server
        .install_validated_challenge(
            challenge(
                &server,
                report_id,
                fresh.clone(),
                "e".repeat(64),
                &report,
                now + Duration::from_secs(30),
            ),
            now,
            now,
        )
        .unwrap();
    let candidate =
        support::test_config(0, "").replace("\"policy_revision\": 7", "\"policy_revision\": 8");
    server.reload(candidate.as_bytes(), Utc::now()).unwrap();
    let stale = udp_query(
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)),
        target,
        &fresh,
        RecordType::TXT,
    )
    .await;
    assert_code(&stale, hickory_server::proto::op::ResponseCode::Refused);
    assert!(stale.answers.is_empty());

    server.stop().await;
}

#[test]
fn delivery_binding_and_clock_negatives_are_rejected() {
    let boot = Uuid::from_u128(1);
    let report_id = Uuid::from_u128(2);
    let now = Utc::now();
    let digest = "a".repeat(64);
    let base = WorkerChallenge {
        challenge_id: Uuid::new_v4(),
        boot_id: boot,
        report_id,
        transport: Transport::Udp,
        policy_revision: 7,
        policy_published_at: now,
        policy_sha256: digest.clone(),
        qname: nonce(),
        proof: "f".repeat(64),
        expires_at: now + Duration::from_secs(10),
    };

    // Debug never reveals the secret or the private nonce.
    let rendered = format!("{base:?}");
    assert!(!rendered.contains(&"f".repeat(64)));
    assert!(!rendered.contains(CHECK_ZONE));

    // A wrong boot/report, digest, uppercase proof, over-cap lifetime and a
    // skew server clock are all refused by the low-level validator.
    let binding = vantyr_network_dns::PolicyBinding {
        boot_id: boot,
        report_id,
        policy_revision: 7,
        policy_published_at: now,
        policy_sha256: digest.clone(),
        receipt_expires_at: now + Duration::from_secs(120),
    };
    assert!(vantyr_network_dns::validate_worker_challenge(&base, &binding, now, now).is_ok());
    let mut wrong = base.clone();
    wrong.report_id = Uuid::new_v4();
    assert!(vantyr_network_dns::validate_worker_challenge(&wrong, &binding, now, now).is_err());
    let mut wrong = base.clone();
    wrong.proof = "F".repeat(64);
    assert!(vantyr_network_dns::validate_worker_challenge(&wrong, &binding, now, now).is_err());
    let mut wrong = base.clone();
    wrong.expires_at = now + MAX_CHALLENGE_LIFETIME + Duration::from_secs(1);
    assert!(vantyr_network_dns::validate_worker_challenge(&wrong, &binding, now, now).is_err());
    assert!(vantyr_network_dns::validate_worker_challenge(
        &base,
        &binding,
        now + Duration::from_secs(120),
        now
    )
    .is_err());
    assert!(vantyr_network_dns::validate_worker_challenge(
        &base,
        &binding,
        now,
        now - Duration::from_secs(120)
    )
    .is_err());

    // Malformed receipts are rejected even without a server.
    let receipt = EndpointReportReceipt {
        report_id,
        received_at: now,
        expires_at: now + Duration::from_secs(120),
    };
    assert!(receipt.check(now).is_ok());
    let over_cap = EndpointReportReceipt {
        expires_at: now + Duration::from_secs(121),
        ..receipt
    };
    assert!(over_cap.check(now).is_err());

    let _ = Uuid::from_str(HOUSEHOLD).unwrap();
}
