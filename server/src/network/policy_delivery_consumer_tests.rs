//! Configuration projection of an actually retrieved protected policy.
//!
//! This uses existing DNS public APIs and existing server dev dependencies.
//! It proves typed configuration carry only: no DNS listener, proxy dynamic
//! delivery, device assurance or enforcement claim is made by this test.

use chrono::{Duration, Utc};
use serde_json::json;
use sqlx::PgPool;
use vantyr_network_policy::Policy;

use super::policy_delivery_tests::{approve, fixture, pin, read};

#[sqlx::test]
async fn retrieved_protected_policy_survives_dns_config_compile_and_parse_exactly(pool: PgPool) {
    let f = fixture(&pool, "dns-policy-carry").await;
    let approved = approve(&f, 3600, 1).await;
    assert_eq!(approved.revision, 2);
    assert_eq!(pin(&f, approved.revision).await.0, 200);
    let (status, response) = read(&f).await;
    assert_eq!(status, 200);
    let policy: Policy = serde_json::from_value(response["policy"].clone()).unwrap();
    assert!(!policy.person_rules.is_empty());
    assert!(!policy.device_profiles.is_empty());
    assert!(policy.device_profile_assignments.is_some());
    assert_eq!(policy.exceptions.len(), 1);
    let original_time = policy.published_at;
    let base = vantyr_network_dns::Config::parse(
        &serde_json::to_vec(&json!({
            "household_id": f.hid,
            "policy_revision": 1,
            "bind": {"address": "127.0.0.1", "port": 5353}
        }))
        .unwrap(),
    )
    .unwrap();
    let compiled = vantyr_network_dns::compile(&base, &policy).unwrap();
    assert_eq!(compiled.published_policy.as_ref(), Some(&policy));
    let encoded = serde_json::to_vec(&compiled).unwrap();
    let restored = vantyr_network_dns::Config::parse(&encoded).unwrap();
    assert_eq!(restored.policy_at(Utc::now() + Duration::days(30)), policy);
    assert_eq!(
        restored.policy_at(original_time).published_at,
        original_time
    );
    assert!(
        restored.devices.is_empty(),
        "global map must not manufacture local devices"
    );
    assert_eq!(
        restored.published_policy.as_ref().unwrap().exceptions,
        policy.exceptions
    );
}
