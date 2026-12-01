//! Managed device-profile assignment carry and validation.
//!
//! These tests exercise only the DNS worker's lossless typed carry, its
//! inventory validation and the one shared evaluator. DNS has no verified
//! person, so person rules and person-scoped exceptions are carried and kept
//! by the evaluator but never selected here. This is source and focused-test
//! evidence, not a claim of household deployment or feature acceptance.

mod support;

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
    DeviceKind, DeviceProfileAssignments, Effect, EvaluationContext, Exception, ExceptionScope,
    Policy, Rule, RuleMatcher,
};

use support::{addresses, assert_code, assert_flags, tcp_query, test_config, udp_query, HOUSEHOLD};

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
fn omitted_carries_preserve_config_bytes() {
    // Old bytes: no assignment/person/exception keys, and none appear again
    // after a parse/serialize cycle.
    let config = base();
    assert!(config.device_profile_assignments.is_none());
    assert!(config.person_rules.is_empty());
    assert!(config.exceptions.is_empty());
    let bytes = serde_json::to_vec(&config).unwrap();
    let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert!(value.get("device_profile_assignments").is_none());
    assert!(value.get("person_rules").is_none());
    assert!(value.get("exceptions").is_none());
    let again = Config::parse(&bytes).unwrap();
    assert_eq!(serde_json::to_vec(&again).unwrap(), bytes);

    // Actual old-worker live/durable refusal is proven separately against
    // exact pre-field source; a reduced mock reader is not that evidence.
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

#[test]
fn full_typed_policy_roundtrips_and_dns_never_selects_a_verified_person() {
    let base = base();
    let person = Uuid::new_v4();
    let approver = Uuid::new_v4();
    let mut policy = policy_with(Some(assignments(
        BTreeMap::from([(mapped_device(), "adult".to_owned())]),
        "restricted",
    )));
    policy.revision = 12;
    policy.person_rules.insert(
        person,
        vec![Rule {
            id: "person-allow".into(),
            effect: Effect::Allow,
            matcher: RuleMatcher::DomainSuffix("example".into()),
            schedule: None,
            reason: "verified person only".into(),
        }],
    );
    policy.exceptions.push(Exception {
        id: "authorized-exception".into(),
        approver,
        approved_at: policy.published_at,
        scope: ExceptionScope::Person(person),
        rules: vec![Rule {
            id: "exception-http".into(),
            effect: Effect::Allow,
            matcher: RuleMatcher::HttpPathExact {
                host: "social.example".into(),
                path: "/feed/recent".into(),
            },
            schedule: None,
            reason: "temporary HTTP access".into(),
        }],
        expires_at: policy.published_at + ChronoDuration::hours(1),
        revoked_at: None,
    });
    if let Some(rules) = policy.device_profiles.get_mut("adult") {
        rules.push(Rule {
            id: "http-prefix".into(),
            effect: Effect::Deny,
            matcher: RuleMatcher::HttpPathPrefix {
                host: "social.example".into(),
                path: "/feed".into(),
            },
            schedule: None,
            reason: "http only".into(),
        });
    }

    let compiled = compile(&base, &policy).unwrap();
    assert_eq!(
        compiled.policy_at(policy.published_at),
        policy,
        "the whole controller policy must survive compilation exactly"
    );
    let roundtripped = compiled.policy_at(compiled.policy_published_at.unwrap());
    assert_eq!(roundtripped, policy);

    // DNS supplies no session, so neither the person rule nor the person-scoped
    // exception can be selected. HTTP-only matchers never match a DNS action.
    let decision = dns_decision(&roundtripped, mapped_device(), "www.lab.example.");
    assert!(decision.allow);
    assert_eq!(
        decision.source,
        vantyr_network_policy::DecisionSource::DeviceDefault
    );
    assert!(
        !matches!(
            decision.effective_identity,
            vantyr_network_policy::EffectiveIdentity::VerifiedPerson(_)
        ),
        "a source IP must never become a verified person"
    );
    assert_ne!(decision.reason_code, "verified_person_allow");
    assert_ne!(decision.reason_code, "exception_allow");
    // The carried exception remains in the policy for workers that do have a
    // verified identity; nothing was dropped to make DNS evaluation simpler.
    assert_eq!(roundtripped.exceptions.len(), 1);
    assert_eq!(roundtripped.exceptions[0].approver, approver);
    assert_eq!(roundtripped.person_rules.len(), 1);
    assert_eq!(
        roundtripped.exceptions[0].rules[0].matcher,
        RuleMatcher::HttpPathExact {
            host: "social.example".into(),
            path: "/feed/recent".into(),
        }
    );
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
    fs::write(&config_path, test_config(0, &extra).as_bytes()).unwrap();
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

#[test]
fn household_map_accepts_devices_outside_the_local_subset_without_creating_identity() {
    let base = base();
    let foreign_to_worker = Uuid::new_v4();
    let policy = policy_with(Some(assignments(
        BTreeMap::from([(foreign_to_worker, "adult".to_owned())]),
        "restricted",
    )));
    let candidate = compile(&base, &policy).unwrap();
    assert_eq!(candidate.devices.len(), base.devices.len());
    assert!(candidate
        .devices
        .iter()
        .all(|device| device.id != foreign_to_worker.to_string()));
    assert_eq!(candidate.policy_at(policy.published_at), policy);
    assert!(!dns_decision(&policy, Uuid::nil(), "www.lab.example.").allow);
    assert!(!dns_decision(&policy, mapped_device(), "www.lab.example.").allow);
}

#[test]
fn new_bundle_requires_assignment_on_both_policy_and_config() {
    let policy = policy_with(Some(assignments(BTreeMap::new(), "restricted")));
    let mut config = compile(&base(), &policy).unwrap();
    assert!(vantyr_network_dns::Bundle::new(config.clone(), policy.clone()).is_ok());
    config
        .published_policy
        .as_mut()
        .unwrap()
        .device_profile_assignments = None;
    assert!(vantyr_network_dns::Bundle::new(config, policy).is_err());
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
