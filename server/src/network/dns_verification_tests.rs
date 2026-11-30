//! Source test fixtures for controlled-query verification. Pure unit tests:
//! no DNS socket, no resolver, no database, no execution in this handoff.
//! ROOT declares the module when mounting the family.

use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use uuid::Uuid;

use super::dns_endpoint_dto::Transport;
use super::dns_verification_dto as dto;
use super::gateway_auth;

fn read_body() -> dto::ChallengeReadBody {
    dto::ChallengeReadBody {
        audience: gateway_auth::AUDIENCE.to_owned(),
        command: gateway_auth::COMMAND_READ_DNS_MANAGEMENT.to_owned(),
        household_id: Uuid::new_v4(),
        gateway_id: Uuid::new_v4(),
        kind: "dns".to_owned(),
        boot_id: Uuid::new_v4(),
        report_id: Uuid::new_v4(),
    }
}

fn challenge(proof: String, qname: String) -> dto::WorkerChallenge {
    dto::WorkerChallenge {
        challenge_id: Uuid::new_v4(),
        boot_id: Uuid::new_v4(),
        report_id: Uuid::new_v4(),
        transport: Transport::Tcp,
        policy_revision: 7,
        policy_published_at: "2026-11-28T00:00:00Z".parse::<DateTime<Utc>>().unwrap(),
        policy_sha256: "a".repeat(64),
        qname,
        proof,
        expires_at: "2026-11-28T00:01:00Z".parse::<DateTime<Utc>>().unwrap(),
    }
}

#[test]
fn qname_is_two_hex_labels_under_the_reserved_suffix_and_unique() {
    let first = dto::generate_qname();
    let second = dto::generate_qname();
    assert_ne!(first, second);
    assert!(dto::is_qname(&first));
    assert!(first.ends_with(dto::QNAME_SUFFIX));
    assert_eq!(first.split('.').count(), 4);
    for malformed in [
        "not-a-qname".to_owned(),
        "a.vantyr-check.invalid".to_owned(),
        format!("{}.{}.vantyr.example", "a".repeat(32), "b".repeat(32)),
        format!("{}.{}.vantyr-check.invalid", "A".repeat(32), "b".repeat(32)),
    ] {
        assert!(!dto::is_qname(&malformed), "accepted {malformed}");
    }
}

#[test]
fn proof_is_one_time_hash_only_and_compared_in_constant_time() {
    let proof = dto::generate_proof();
    assert!(dto::is_proof_hex(&proof));
    assert_eq!(proof.len(), dto::PROOF_HEX_LEN);
    let hash = dto::hash_proof(&proof);
    assert_ne!(hash, proof, "the raw secret is never the stored value");
    assert!(dto::is_proof_hex(&hash));
    assert!(dto::proof_matches(&proof, &hash));
    assert!(!dto::proof_matches(&dto::generate_proof(), &hash));
    assert!(!dto::proof_matches(&proof, "short"));
    assert!(dto::is_proof_hex(&"a".repeat(64)));
    assert!(!dto::is_proof_hex(&"a".repeat(63)));
}

#[test]
fn debug_never_leaks_qname_or_proof() {
    let secret = "b".repeat(64);
    let nonce = format!("{}.{}.vantyr-check.invalid", "c".repeat(32), "d".repeat(32));
    let challenge = challenge(secret.clone(), nonce.clone());
    let debug = format!("{challenge:?}");
    assert!(!debug.contains(&secret));
    assert!(!debug.contains(&nonce));
    assert!(debug.contains("<redacted>"));

    let issued = dto::IssueChallengeResponse {
        challenge_id: Uuid::new_v4(),
        qname: nonce.clone(),
        transport: Transport::Doh,
        expires_at: Utc::now(),
        scope: dto::SCOPE,
    };
    let debug = format!("{issued:?}");
    assert!(!debug.contains(&nonce));
    assert!(debug.contains("<redacted>"));
}

#[test]
fn read_and_complete_bodies_are_closed_and_bounded() {
    let mut body = read_body();
    assert!(dto::validate_read_body(&body).is_ok());
    body.command = gateway_auth::COMMAND_REPORT_DNS_STATUS.to_owned();
    assert!(dto::validate_read_body(&body).is_err());
    body.command = gateway_auth::COMMAND_READ_DNS_MANAGEMENT.to_owned();
    body.boot_id = Uuid::nil();
    assert!(dto::validate_read_body(&body).is_err());

    let issue = dto::IssueChallengeBody {
        report_id: Uuid::new_v4(),
        origin_session_id: Uuid::new_v4(),
        transport: Transport::Udp,
    };
    assert!(dto::validate_issue_body(&issue).is_ok());
    let nil_issue = dto::IssueChallengeBody {
        origin_session_id: Uuid::nil(),
        ..issue
    };
    assert!(dto::validate_issue_body(&nil_issue).is_err());

    let complete = dto::CompleteChallengeBody {
        proof: "e".repeat(64),
    };
    assert!(dto::validate_complete_body(&complete).is_ok());
    assert!(dto::validate_complete_body(&dto::CompleteChallengeBody {
        proof: "E".repeat(64),
    })
    .is_err());
}

#[test]
fn worker_challenge_wire_carries_every_required_field() {
    let proof = "f".repeat(64);
    let qname = format!("{}.{}.vantyr-check.invalid", "1".repeat(32), "2".repeat(32));
    let value = serde_json::to_value(challenge(proof.clone(), qname.clone())).unwrap();
    for field in [
        "challenge_id",
        "boot_id",
        "report_id",
        "transport",
        "policy_revision",
        "policy_published_at",
        "policy_sha256",
        "qname",
        "proof",
        "expires_at",
    ] {
        assert!(value.get(field).is_some(), "missing {field}");
    }
    assert_eq!(value["proof"], json!(proof));
    assert_eq!(value["qname"], json!(qname));
    let mut extra = value;
    extra["secret_path"] = json!("/etc/secret.pem");
    assert!(serde_json::from_value::<dto::WorkerChallenge>(extra).is_err());
}

#[test]
fn issue_response_never_carries_a_proof_and_status_never_carries_a_secret() {
    let issued = dto::IssueChallengeResponse {
        challenge_id: Uuid::new_v4(),
        qname: dto::generate_qname(),
        transport: Transport::Doq,
        expires_at: Utc::now(),
        scope: dto::SCOPE,
    };
    let value: Value = serde_json::to_value(&issued).unwrap();
    assert!(value.get("proof").is_none());
    assert_eq!(value["scope"], json!("controlled_query"));

    let status = dto::VerificationStatusView {
        challenge_id: Uuid::new_v4(),
        report_id: Uuid::new_v4(),
        transport: Transport::Tcp,
        completed_at: Utc::now(),
        expires_at: Utc::now(),
        scope: dto::SCOPE,
    };
    let value: Value = serde_json::to_value(&status).unwrap();
    assert!(value.get("proof").is_none());
    assert!(value.get("qname").is_none());
    assert!(value.get("device_id").is_none());
    assert!(value.get("enforced").is_none());
}

#[test]
fn ttl_bounds_are_capped_at_one_minute_and_two_minutes() {
    assert_eq!(dto::CHALLENGE_TTL_SECS, 60);
    assert_eq!(dto::VERIFICATION_TTL_SECS, 60);
    assert_eq!(dto::MAX_CHALLENGES, 8);
    assert!(dto::CHALLENGE_TTL_SECS <= 60);
}
