//! Real-socket tests for operator-local source admission.
//!
//! Every query stays on loopback against in-process listeners. The upstream
//! in the QPS test records actual queries so admission refusals can prove
//! they never forwarded a question.

mod support;

use std::net::{IpAddr, Ipv4Addr};

use chrono::Utc;
use hickory_server::proto::op::ResponseCode;
use hickory_server::proto::rr::RecordType;
use serde_json::json;
use std::sync::Arc;
use support::{addresses, assert_code, assert_flags, tcp_query, test_config, udp_query};
use vantyr_network_dns::{events::EventQueue, Config, DnsServer, ReloadError};

fn source(last: u8) -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(127, 0, 0, last))
}

#[tokio::test]
async fn qps_cap_is_shared_across_udp_tcp_and_whitelist_never_grants_policy() {
    let extra = r#",
  "admission": {
    "enabled": true,
    "queries_per_second": 1,
    "burst": 1,
    "prefix_v4": 32,
    "whitelist": ["127.0.0.3/32"]
  }"#;
    let upstream = DnsServer::start(Config::parse(test_config(0, "").as_bytes()).unwrap())
        .await
        .unwrap();
    let mut config: serde_json::Value = serde_json::from_str(&test_config(0, extra)).unwrap();
    config["upstreams"] = json!([upstream.bind_addr().to_string()]);
    let events = Arc::new(EventQueue::new(16));
    let server = DnsServer::start_with_events(
        Config::parse(&serde_json::to_vec(&config).unwrap()).unwrap(),
        events.clone(),
    )
    .await
    .unwrap();
    let addr = server.bind_addr();

    // The mapped device has an adult profile and consumes the single token.
    let allowed = udp_query(source(2), addr, "www.lab.example.", RecordType::A).await;
    assert_code(&allowed, ResponseCode::NoError);
    assert_flags(&allowed);

    // TCP from the same /32 shares the bucket. This nonlocal name would
    // reach the observed upstream without admission.
    let refused = tcp_query(source(2), addr, "remote.example.", RecordType::A).await;
    assert_code(&refused, ResponseCode::Refused);
    assert_flags(&refused);
    assert!(refused.answers.is_empty());
    assert!(refused.authorities.is_empty());
    assert!(refused.additionals.is_empty());

    // A whitelisted but unmapped source bypasses admission only: the restricted
    // unknown-device profile still denies the same name.
    let denied = udp_query(source(3), addr, "www.lab.example.", RecordType::A).await;
    assert_code(&denied, ResponseCode::NXDomain);
    assert_flags(&denied);
    assert!(
        upstream.observations().is_empty(),
        "admission forwarded a question"
    );
    let recorded = events.drain(16);
    assert_eq!(recorded.len(), 3);
    let refused = recorded
        .iter()
        .find(|event| event.reason_code == "admission_limited")
        .expect("admission refusal must emit its own final event");
    assert_eq!(refused.allow, Some(false));
    assert!(refused.policy_revision.is_none());
    assert!(refused.device_id.is_none());
    assert!(refused.applied_rule.is_none());
    assert!(!refused.filter_blocked);
    assert!(refused.filter_source_id.is_none());
    server.stop().await;
    upstream.stop().await;
}

#[tokio::test]
async fn reload_preserves_buckets_and_rejects_admission_changes() {
    let extra = r#",
  "admission": {
    "enabled": true,
    "queries_per_second": 1,
    "burst": 1,
    "prefix_v4": 32
  }"#;
    let original = test_config(0, extra);
    let server = DnsServer::start(Config::parse(original.as_bytes()).unwrap())
        .await
        .unwrap();
    let addr = server.bind_addr();

    let first = udp_query(source(2), addr, "www.lab.example.", RecordType::A).await;
    assert_code(&first, ResponseCode::NoError);

    // A newer policy with identical admission settings reloads normally; the
    // already-consumed bucket is not reset by the snapshot swap.
    let mut same: serde_json::Value = serde_json::from_str(&original).unwrap();
    same["policy_revision"] = json!(8);
    server
        .reload(serde_json::to_string(&same).unwrap().as_bytes(), Utc::now())
        .expect("a same-admission reload must succeed");
    let after = udp_query(source(2), addr, "www.lab.example.", RecordType::A).await;
    assert_code(&after, ResponseCode::Refused);

    // Changing the fixed settings is rejected before any snapshot is published.
    let mut changed: serde_json::Value = serde_json::from_str(&original).unwrap();
    changed["policy_revision"] = json!(9);
    changed["admission"]["burst"] = json!(2);
    let error = server
        .reload(
            serde_json::to_string(&changed).unwrap().as_bytes(),
            Utc::now(),
        )
        .expect_err("admission settings cannot change without restart");
    assert!(matches!(error, ReloadError::AdmissionChange(_)));
    let still = udp_query(source(2), addr, "www.lab.example.", RecordType::A).await;
    assert_code(&still, ResponseCode::Refused);
    server.stop().await;
}

#[tokio::test]
async fn any_guard_preserves_operator_rewrite_policy_denial_and_catalog_refusal() {
    let extra = r#",
  "admission": { "any_guard": true },
  "rewrites": [
    { "type": "a", "name": "override.example.", "ttl": 45, "addr": "192.0.2.40" }
  ]"#;
    let mut config: serde_json::Value = serde_json::from_str(&test_config(0, extra)).unwrap();
    config["safe_search"] = json!({"enabled": true, "google": true});
    config["profiles"]["adult"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "effect": "allow", "match": {"type": "suffix", "value": "google.com"},
            "reason": "SafeSearch fixture query and canonical target"
        }));
    config["local_zones"]["forcesafesearch.google.com."] = json!([
        {"type": "a", "name": "forcesafesearch.google.com.", "ttl": 60, "addr": "192.0.2.80"},
        {"type": "aaaa", "name": "forcesafesearch.google.com.", "ttl": 60, "addr": "2001:db8::80"}
    ]);
    let server = DnsServer::start(Config::parse(&serde_json::to_vec(&config).unwrap()).unwrap())
        .await
        .unwrap();
    let addr = server.bind_addr();

    // Operator exact rewrite is answered before the guard is consulted.
    let rewritten = udp_query(source(2), addr, "override.example.", RecordType::ANY).await;
    assert_code(&rewritten, ResponseCode::NoError);
    assert_eq!(
        addresses(&rewritten),
        vec![IpAddr::V4(Ipv4Addr::new(192, 0, 2, 40))]
    );

    let safe = tcp_query(source(2), addr, "www.google.com.", RecordType::ANY).await;
    assert_code(&safe, ResponseCode::NoError);
    assert_eq!(
        safe.answers.len(),
        3,
        "SafeSearch keeps its CNAME and address glue"
    );
    assert_eq!(
        addresses(&safe),
        vec![
            "192.0.2.80".parse::<IpAddr>().unwrap(),
            "2001:db8::80".parse().unwrap()
        ]
    );

    // A policy denial also wins before the guard.
    let denied = udp_query(source(2), addr, "blocked.lab.example.", RecordType::ANY).await;
    assert_code(&denied, ResponseCode::NXDomain);

    // Only the catalog/upstream fallback is refused.
    let refused = udp_query(source(2), addr, "www.lab.example.", RecordType::ANY).await;
    assert_code(&refused, ResponseCode::Refused);
    assert!(refused.answers.is_empty());
    server.stop().await;
}

#[tokio::test]
async fn any_guard_preserves_sinkhole_denial() {
    let extra = r#",
  "deny": { "mode": "sinkhole", "ipv4": "192.0.2.253", "ipv6": "2001:db8::253", "ttl": 30 },
  "admission": { "any_guard": true }"#;
    let server = DnsServer::start(Config::parse(test_config(0, extra).as_bytes()).unwrap())
        .await
        .unwrap();
    let addr = server.bind_addr();

    // An unmapped source gets the restrictive profile; its ANY denial is the
    // configured sinkhole answer, not the operator's catalog ANY guard.
    let denied = udp_query(source(3), addr, "www.lab.example.", RecordType::ANY).await;
    assert_code(&denied, ResponseCode::NoError);
    assert_eq!(
        addresses(&denied),
        vec![
            IpAddr::V4(Ipv4Addr::new(192, 0, 2, 253)),
            IpAddr::V6("2001:db8::253".parse().unwrap()),
        ]
    );
    server.stop().await;
}
