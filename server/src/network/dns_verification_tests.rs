//! Source test fixtures for controlled-query verification. Pure unit tests:
//! no DNS socket, no resolver, no database, no execution in this handoff.
//! ROOT declares the module when mounting the family.

use chrono::{DateTime, Utc};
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
