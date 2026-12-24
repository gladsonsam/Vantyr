//! Managed device-profile assignments: the carry, its inventory validation and
//! the shared evaluator. DNS never has a verified person.

use std::collections::BTreeMap;
use std::fs;
use std::net::IpAddr;
use std::str::FromStr;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use hickory_server::proto::op::ResponseCode;
use hickory_server::proto::rr::RecordType;
use uuid::Uuid;
use vantyr_network_dns::{compile, Config, DnsServer, DurableOptions};
use vantyr_network_policy::{
    Action, Capability, Connection, ConnectionKind, ConnectionStatus, Decision, Device, DeviceId,
    DeviceKind, DeviceProfileAssignments, Effect, EvaluationContext, Policy, Rule, RuleMatcher,
};

use crate::support::{
    self, addresses, assert_code, assert_flags, tcp_query, test_config, udp_query, HOUSEHOLD,
};

fn mapped() -> IpAddr {
    IpAddr::from_str("127.0.0.2").unwrap()
}

fn unknown() -> IpAddr {
    IpAddr::from_str("127.0.0.3").unwrap()
}

fn base() -> Config {
    Config::parse(test_config(0, "").as_bytes()).unwrap()
}

fn assignments(by_device: BTreeMap<DeviceId, String>, fallback: &str) -> DeviceProfileAssignments {
    DeviceProfileAssignments {
        by_device,
        fallback_profile: fallback.to_owned(),
    }
}

fn mapped_device() -> DeviceId {
    Uuid::parse_str(support::MAPPED_DEVICE).unwrap()
}

/// A policy whose profile names mirror the maintained test fixture: `adult`
/// allows `example`, `restricted` denies it and is the only deny-only fallback.
fn policy_with(managed: Option<DeviceProfileAssignments>) -> Policy {
    let mut profiles = BTreeMap::new();
    profiles.insert(
        "adult".to_owned(),
        vec![Rule {
            id: "adult-allow".into(),
            effect: Effect::Allow,
            matcher: RuleMatcher::DomainSuffix("example".into()),
            schedule: None,
            reason: "adult example".into(),
        }],
    );
    profiles.insert(
        "restricted".to_owned(),
        vec![Rule {
            id: "restricted-deny".into(),
            effect: Effect::Deny,
            matcher: RuleMatcher::DomainSuffix("example".into()),
            schedule: None,
            reason: "restricted example".into(),
        }],
    );
    Policy {
        household_id: Uuid::parse_str(HOUSEHOLD).unwrap(),
        revision: 9,
        baseline: Vec::new(),
        device_profiles: profiles,
        person_rules: BTreeMap::new(),
        exceptions: Vec::new(),
        device_profile_assignments: managed,
        default_effect: Effect::Deny,
        timezone: "UTC".into(),
        stale_after_secs: 86_400,
        event_retention_secs: 86_400,
        published_at: Utc::now(),
    }
}

fn dns_decision(policy: &Policy, device_id: DeviceId, name: &str) -> Decision {
    let device = Device {
        id: device_id,
        household_id: policy.household_id,
        label: "test device".into(),
        kind: DeviceKind::PersonalComputer,
        shared: false,
        default_profile: "adult".into(),
        capabilities: [Capability::DomainFiltering].into_iter().collect(),
    };
    let now = Utc::now();
    let connection = Connection {
        id: device_id,
        device_id,
        kind: ConnectionKind::Dns,
        enrolled_identity: None,
        capabilities: [Capability::DomainFiltering].into_iter().collect(),
        last_seen: now,
        status: ConnectionStatus::Active,
    };
    let context = EvaluationContext {
        now,
        device: &device,
        // DNS is a network observation, never a verified session.
        session: None,
        assignments: &[],
        connections: &[connection],
        action: Action::DnsResolve {
            name: name.to_owned(),
        },
        heartbeat_ttl_secs: 90,
    };
    vantyr_network_policy::evaluate(policy, &context)
}

#[test]
fn mapped_profile_deletion_fallback_and_unmapped_unknown_are_restrictive() {
    let base = base();
    let managed = assignments(
        BTreeMap::from([(mapped_device(), "adult".to_owned())]),
        "restricted",
    );
    let compiled = compile(&base, &policy_with(Some(managed.clone()))).unwrap();
    // The compiled config carries the exact shared assignment value, and
    // `policy_at` reproduces it in the shared policy.
    assert_eq!(
        compiled
            .published_policy
            .as_ref()
            .unwrap()
            .device_profile_assignments,
        Some(managed.clone())
    );
    assert_eq!(
        compiled
            .policy_at(compiled.policy_published_at.unwrap())
            .device_profile_assignments,
        Some(managed)
    );

    let policy = compiled.policy_at(compiled.policy_published_at.unwrap());
    let allowed = dns_decision(&policy, mapped_device(), "www.lab.example.");
    assert!(allowed.allow, "mapped device must use its assigned profile");
    assert_eq!(allowed.reason_code, "device_profile_allow");

    // Deleting the mapping moves the same device to the declared restrictive
    // fallback; no local adult fallthrough is allowed.
    let after_deletion = policy_with(Some(assignments(BTreeMap::new(), "restricted")));
    let compiled = compile(&base, &after_deletion).unwrap();
    let policy = compiled.policy_at(compiled.policy_published_at.unwrap());
    let denied = dns_decision(&policy, mapped_device(), "www.lab.example.");
    assert!(!denied.allow, "a deleted mapping must use the fallback");
    assert_eq!(denied.reason_code, "device_profile_deny");

    // A device absent from the inventory (including the nil id used for an
    // unrecognised source) also lands on the fallback.
    let unknown_id = Uuid::new_v4();
    let denied = dns_decision(&policy, unknown_id, "www.lab.example.");
    assert!(!denied.allow, "unmapped unknown device must be restricted");
    let denied = dns_decision(&policy, DeviceId::nil(), "www.lab.example.");
    assert!(!denied.allow, "nil/unknown source must be restricted");
}

#[test]
fn invalid_references_reject_the_whole_candidate() {
    let base = base();

    // An unused household entry still needs a valid profile reference.
    let mut policy = policy_with(Some(assignments(
        BTreeMap::from([(Uuid::new_v4(), "missing".to_owned())]),
        "restricted",
    )));
    assert!(compile(&base, &policy).is_err());

    // An undefined mapped profile.
    policy = policy_with(Some(assignments(
        BTreeMap::from([(mapped_device(), "missing".to_owned())]),
        "restricted",
    )));
    assert!(compile(&base, &policy).is_err());

    // A fallback that is undefined or contains an allow rule.
    policy = policy_with(Some(assignments(BTreeMap::new(), "missing")));
    assert!(compile(&base, &policy).is_err());
    policy = policy_with(Some(assignments(BTreeMap::new(), "adult")));
    assert!(compile(&base, &policy).is_err());

    // Config parsing rejects the same references before any compile happens.
    let bad_json = test_config(
        0,
        r#","device_profile_assignments":{"by_device":{"99999999-9999-4999-8999-999999999999":"missing"},"fallback_profile":"restricted"}"#,
    );
    assert!(Config::parse(bad_json.as_bytes()).is_err());
}

#[tokio::test]
async fn real_udp_and_tcp_queries_use_the_managed_profile() {
    let extra = format!(
        r#","device_profile_assignments":{{
          "by_device": {{ "{dev}": "adult" }},
          "fallback_profile": "restricted"
        }}"#,
        dev = support::MAPPED_DEVICE
    );
    let config = Config::parse(test_config(0, &extra).as_bytes()).unwrap();
    assert!(config.device_profile_assignments.is_some());
    let server = DnsServer::start(config).await.unwrap();
    let addr = server.bind_addr();

    for tcp in [false, true] {
        let allowed = if tcp {
            tcp_query(mapped(), addr, "www.lab.example.", RecordType::A).await
        } else {
            udp_query(mapped(), addr, "www.lab.example.", RecordType::A).await
        };
        assert_code(&allowed, ResponseCode::NoError);
        assert_flags(&allowed);
        assert!(
            !addresses(&allowed).is_empty(),
            "mapped device must be allowed"
        );

        let denied = if tcp {
            tcp_query(unknown(), addr, "www.lab.example.", RecordType::A).await
        } else {
            udp_query(unknown(), addr, "www.lab.example.", RecordType::A).await
        };
        assert_code(&denied, ResponseCode::NXDomain);
        assert_flags(&denied);
        assert!(
            addresses(&denied).is_empty(),
            "unmapped source must use the restrictive fallback"
        );
    }
    server.stop().await;
}

#[tokio::test]
async fn durable_restart_preserves_the_managed_profile_policy() {
    let extra = format!(
        r#","device_profile_assignments":{{
          "by_device": {{ "{dev}": "adult" }},
          "fallback_profile": "restricted"
        }}"#,
        dev = support::MAPPED_DEVICE
    );
    let dir = std::env::temp_dir().join(format!("vantyr-dns-managed-profiles-{}", Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    let config_path = dir.join("dns.json");
    let state_path = dir.join("state.json");
    // A port of its own, so the final check can prove it was left free.
    let port = support::free_port();
    fs::write(&config_path, test_config(port, &extra)).unwrap();
    let now: DateTime<Utc> = Utc::now();
    let options = || DurableOptions {
        state_path: state_path.clone(),
        worker_id: "dns-worker-1".to_owned(),
        config_path: Some(config_path.clone()),
        now,
        hooks: None,
    };

    let first = DnsServer::start_durable(options()).await.unwrap();
    let allowed = udp_query(
        mapped(),
        first.bind_addr(),
        "www.lab.example.",
        RecordType::A,
    )
    .await;
    assert_code(&allowed, ResponseCode::NoError);
    first.stop().await;

    let on_disk: serde_json::Value =
        serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    assert_eq!(
        on_disk["policy"]["policy"]["device_profile_assignments"]["fallback_profile"], "restricted",
        "the durable bundle must carry the assignment, not just a derived decision"
    );

    let restarted = DnsServer::start_durable(options()).await.unwrap();
    let allowed = udp_query(
        mapped(),
        restarted.bind_addr(),
        "www.lab.example.",
        RecordType::A,
    )
    .await;
    assert_code(&allowed, ResponseCode::NoError);
    let denied = udp_query(
        unknown(),
        restarted.bind_addr(),
        "www.lab.example.",
        RecordType::A,
    )
    .await;
    assert_code(&denied, ResponseCode::NXDomain);
    let last_bind = restarted.bind_addr();
    restarted.stop().await;

    // Mandatory paired carry: a writer must not persist Some only in Policy.
    // The current worker rejects it through whole-policy consistency without
    // repairing either file or publishing a listener.
    let mut broken: serde_json::Value =
        serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    broken["policy"]["config"]
        .as_object_mut()
        .unwrap()
        .remove("device_profile_assignments");
    let broken_bytes = serde_json::to_vec(&broken).unwrap();
    fs::write(&state_path, &broken_bytes).unwrap();
    let startup_before = fs::read(&config_path).unwrap();
    assert!(DnsServer::start_durable(options()).await.is_err());
    assert_eq!(fs::read(&state_path).unwrap(), broken_bytes);
    assert_eq!(fs::read(&config_path).unwrap(), startup_before);
    assert!(tokio::net::TcpListener::bind(last_bind).await.is_ok());
    assert!(tokio::net::UdpSocket::bind(last_bind).await.is_ok());

    fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn managed_local_reload_unassignment_and_invalid_candidate_preserve_durable_state() {
    let mut config = base();
    config.device_profile_assignments = Some(assignments(
        BTreeMap::from([(mapped_device(), "adult".to_owned())]),
        "restricted",
    ));
    let dir = std::env::temp_dir().join(format!("vantyr-managed-reload-{}", Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    let config_path = dir.join("dns.json");
    let state_path = dir.join("state.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    let options = || DurableOptions {
        state_path: state_path.clone(),
        worker_id: "managed-reload".into(),
        config_path: Some(config_path.clone()),
        now: Utc::now(),
        hooks: None,
    };
    let server = DnsServer::start_durable(options()).await.unwrap();
    assert_code(
        &udp_query(
            mapped(),
            server.bind_addr(),
            "www.lab.example.",
            RecordType::A,
        )
        .await,
        ResponseCode::NoError,
    );
    let now = Utc::now();
    config.policy_revision += 1;
    config.policy_published_at = Some(now);
    config
        .device_profile_assignments
        .as_mut()
        .unwrap()
        .by_device
        .clear();
    let candidate = serde_json::to_vec(&config).unwrap();
    server.reload(&candidate, now).unwrap();
    for tcp in [false, true] {
        let response = if tcp {
            tcp_query(
                mapped(),
                server.bind_addr(),
                "www.lab.example.",
                RecordType::A,
            )
            .await
        } else {
            udp_query(
                mapped(),
                server.bind_addr(),
                "www.lab.example.",
                RecordType::A,
            )
            .await
        };
        assert_code(&response, ResponseCode::NXDomain);
    }
    let committed = fs::read(&state_path).unwrap();
    config.policy_revision += 1;
    config
        .device_profile_assignments
        .as_mut()
        .unwrap()
        .fallback_profile = "missing-profile".into();
    assert!(server
        .reload(&serde_json::to_vec(&config).unwrap(), now)
        .is_err());
    assert_eq!(fs::read(&state_path).unwrap(), committed);
    assert_eq!(server.revision(), 8);
    server.stop().await;
    let restarted = DnsServer::start_durable(options()).await.unwrap();
    assert_eq!(restarted.revision(), 8);
    assert_code(
        &udp_query(
            mapped(),
            restarted.bind_addr(),
            "www.lab.example.",
            RecordType::A,
        )
        .await,
        ResponseCode::NXDomain,
    );
    assert_eq!(fs::read(&state_path).unwrap(), committed);
    restarted.stop().await;
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn already_stale_managed_snapshot_stays_stale_across_restart_without_writes() {
    let mut config = base();
    let published = Utc::now() - ChronoDuration::hours(2);
    config.policy_published_at = Some(published);
    config.stale_after_secs = 3600;
    config.device_profile_assignments = Some(assignments(
        BTreeMap::from([(mapped_device(), "adult".to_owned())]),
        "restricted",
    ));
    let dir = std::env::temp_dir().join(format!("vantyr-managed-stale-{}", Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    let config_path = dir.join("dns.json");
    let state_path = dir.join("state.json");
    let source = serde_json::to_vec(&config).unwrap();
    fs::write(&config_path, &source).unwrap();
    let options = || DurableOptions {
        state_path: state_path.clone(),
        worker_id: "managed-stale".into(),
        config_path: Some(config_path.clone()),
        now: Utc::now(),
        hooks: None,
    };
    let first = DnsServer::start_durable(options()).await.unwrap();
    assert_eq!(first.published_at(), published);
    assert_code(
        &udp_query(
            mapped(),
            first.bind_addr(),
            "www.lab.example.",
            RecordType::A,
        )
        .await,
        ResponseCode::NXDomain,
    );
    assert_eq!(
        first.observations().last().unwrap().reason_code,
        "stale_policy_fail_closed"
    );
    first.stop().await;
    let committed = fs::read(&state_path).unwrap();
    let restarted = DnsServer::start_durable(options()).await.unwrap();
    assert_eq!(restarted.published_at(), published);
    for tcp in [false, true] {
        let response = if tcp {
            tcp_query(
                mapped(),
                restarted.bind_addr(),
                "www.lab.example.",
                RecordType::A,
            )
            .await
        } else {
            udp_query(
                mapped(),
                restarted.bind_addr(),
                "www.lab.example.",
                RecordType::A,
            )
            .await
        };
        assert_code(&response, ResponseCode::NXDomain);
    }
    assert!(restarted
        .observations()
        .iter()
        .all(|entry| entry.reason_code == "stale_policy_fail_closed"));
    assert_eq!(fs::read(&state_path).unwrap(), committed);
    assert_eq!(fs::read(&config_path).unwrap(), source);
    restarted.stop().await;
    fs::remove_dir_all(dir).unwrap();
}
