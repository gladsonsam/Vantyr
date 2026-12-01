//! Configuration-carry proof for the HTTP-retrieved protected policy on the
//! proxy worker's validated config.
//!
//! SOURCE ONLY. This file is authored against the parent's accepted ProxyConfig
//! (root 189a0711, config sha 9b641dbc) and its V8 authority/auth/runtime
//! assembly. It mounts no route, changes no production code, adds no dependency
//! and infers no token or person assurance. The integrating parent wires
//! `#[cfg(test)] mod policy_delivery_proxy_consumer_tests;` in `network/mod.rs`.
//!
//! Fixture note: revision 1 is the INTERNAL source fixture built by
//! `build_authorized_policy`; it is NOT a public publication. The network
//! origin is the real receipt minted by `issue_grant`/`consume_grant` under the
//! trusted `dashboard_oidc_session_create` constructor, not callback crypto.
//!
//! What the test proves (configuration carry ONLY, no dynamic enforcement):
//!   * the real approval SERVICE adds one server-immutable exception as the
//!     saved revision 2;
//!   * an explicit admin pin plus a real bearer worker HTTP read returns the
//!     WHOLE typed policy;
//!   * a conservative empty-local-projection JSON carrying that exact policy is
//!     accepted by `vantyr_network_proxy::Config::parse`, re-checked by `validate`, and
//!     `policy_at` returns the whole policy verbatim (original published_at,
//!     baseline/person/profile layers, managed map and the immutable exception);
//!   * the exception is the exact immutable payload decoded from the ledger by
//!     the maintained `policy_approval_payload::decode`.

use chrono::{Duration, Utc};
use serde_json::json;
use sqlx::PgPool;
use vantyr_network_policy::Policy;
use vantyr_network_proxy::Config;

use super::policy_delivery_tests::{approve, fixture, pin, read};

#[sqlx::test]
async fn retrieved_protected_policy_survives_proxy_config_parse_validate_and_policy_at_exactly(
    pool: PgPool,
) {
    let f = fixture(&pool, "proxy-policy-carry").await;

    // Real approval SERVICE adds one server-immutable exception -> revision 2.
    let change = approve(&f, 3600, 1).await;
    assert_eq!(change.status, "saved");
    assert!(change.policy_changed && change.ledger_changed);
    assert_eq!(change.revision, 2);
    assert!(!change.approval_id.is_nil());

    // Explicit admin desired pin, then a real bearer worker HTTP read of the
    // saved proposal. Nothing is applied or enforced by these calls.
    let (status, body) = pin(&f, change.revision).await;
    assert_eq!(status, 200, "explicit pin failed: {body}");
    let (status, response) = read(&f).await;
    assert_eq!(status, 200, "worker read failed: {response}");
    assert_eq!(response["revision"].as_u64(), Some(2));

    // Whole typed policy from the real HTTP read.
    let policy: Policy = serde_json::from_value(response["policy"].clone()).unwrap();
    assert!(!policy.person_rules.is_empty());
    assert!(!policy.device_profiles.is_empty());
    assert!(policy.device_profile_assignments.is_some());
    assert_eq!(policy.exceptions.len(), 1);
    let original_time = policy.published_at;
    let policy_value = serde_json::to_value(&policy).unwrap();

    // Conservative empty-local-projection. Outer metadata matches the carried
    // authority and the single local profile has NO rules, so no local data can
    // act as a second policy authority. This is the shape the accepted
    // `published_policy_config` tests establish as valid.
    let mut value = json!({
        "household_id": f.hid,
        "policy_revision": policy.revision,
        "timezone": policy.timezone,
        "stale_after_secs": policy.stale_after_secs,
        "profiles": { "restricted": [] },
        "default_device_profile": "restricted",
        "devices": [{ "id": f.device_id, "default_profile": "restricted" }],
        "clients": [{
            "id": "22222222-3333-4444-5555-666666666666",
            "token": "vantyr-proxy-bootstrap-token-0001",
            "device_id": f.device_id
        }]
    });
    value["published_policy"] = policy_value.clone();
    let bytes = serde_json::to_vec(&value).unwrap();

    // Accepted configuration interface: parse(&[u8]), explicit re-validation,
    // then policy_at. The carried policy is the single authority.
    let config = Config::parse(&bytes).unwrap();
    assert_eq!(config.published_policy.as_ref(), Some(&policy));
    config.validate().unwrap();
    let much_later = Utc::now() + Duration::days(30);
    let carried = config.policy_at(much_later);
    assert_eq!(
        carried, policy,
        "policy_at must return the whole carried policy"
    );
    assert_eq!(
        config.policy(much_later),
        carried,
        "legacy accessor delegates to policy_at"
    );

    // Original publication time is never freshened by a restart/reload `now`.
    assert_eq!(carried.published_at, original_time);
    assert_eq!(carried.published_at, policy.published_at);

    // Every protected layer survives byte-for-byte: baseline, person rules,
    // device profiles, the managed assignment map and the immutable exception.
    assert_eq!(carried.baseline, policy.baseline);
    assert_eq!(carried.person_rules, policy.person_rules);
    assert_eq!(carried.device_profiles, policy.device_profiles);
    assert_eq!(
        carried.device_profile_assignments,
        policy.device_profile_assignments
    );
    assert_eq!(carried.exceptions, policy.exceptions);
    assert_eq!(serde_json::to_value(&carried).unwrap(), policy_value);
    assert_eq!(
        serde_json::to_vec(&carried).unwrap(),
        serde_json::to_vec(&policy).unwrap()
    );

    // Exact immutable approval metadata, decoded from the maintained ledger
    // payload. The exception in the carried policy IS that decoded payload.
    let row = {
        let mut conn = f.pool.acquire().await.unwrap();
        super::policy_approvals_db::fetch_on_conn(&mut conn, f.hid, change.approval_id)
            .await
            .unwrap()
            .unwrap()
    };
    let approved = super::policy_approval_payload::decode(&row).unwrap();
    assert_eq!(approved.id, change.approval_id.to_string());
    assert_eq!(approved.approver, f.person_id);
    assert_eq!(
        approved.approved_at.timestamp_micros(),
        row.approved_at.timestamp_micros()
    );
    assert_eq!(
        approved.expires_at.timestamp_micros(),
        row.hard_expires_at.timestamp_micros()
    );
    assert_eq!(carried.exceptions, vec![approved]);
}
