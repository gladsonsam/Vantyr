//! Missing publishers cannot mint a revision after the forward attribution
//! migration. These call the real six services with a nonexistent actor;
//! no account deletion or public approval route is exercised here.

use chrono::Utc;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;
use vantyr_network_policy::{Effect, ExceptionScope, Rule, RuleMatcher};

use crate::error::ApiError;

use super::{
    policy_approvals_dto as approvals_dto, policy_approvals_service as approvals,
    policy_delivery_tests::{approve, fixture, Fixture},
    policy_dto, policy_service,
};

#[derive(Clone, Copy)]
enum Writer {
    Publish,
    Rollback,
    Disable,
    Approve,
    Revoke,
    Detach,
}

async fn state(f: &Fixture) -> Value {
    sqlx::query_scalar(
        "SELECT jsonb_build_object(
          'policies', (SELECT COALESCE(jsonb_agg(to_jsonb(p) ORDER BY p.revision), '[]'::jsonb)
                       FROM network_policies p WHERE p.household_id = $1),
          'approvals', (SELECT COALESCE(jsonb_agg(to_jsonb(a) ORDER BY a.id), '[]'::jsonb)
                       FROM network_policy_approvals a WHERE a.household_id = $1),
          'desired', (SELECT COALESCE(jsonb_agg(to_jsonb(d) ORDER BY d.gateway_id), '[]'::jsonb)
                     FROM network_gateway_desired_policy d WHERE d.household_id = $1),
          'usage', (SELECT last_used_at FROM network_gateway_credentials WHERE id = $2))",
    )
    .bind(f.hid)
    .bind(f.credential_id)
    .fetch_one(&f.pool)
    .await
    .unwrap()
}

async fn rejects_missing_publisher(pool: PgPool, writer: Writer) {
    let f = fixture(&pool, "missing-publisher").await;
    let existing = approve(&f, 3600, 1).await;
    let missing = Uuid::new_v4();
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM dashboard_users WHERE id = $1)")
            .bind(missing)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!exists);
    let before = state(&f).await;
    macro_rules! denied {
        ($operation:expr) => {{
            assert!(
                matches!(($operation).await, Err(ApiError::Forbidden(_))),
                "missing publisher must receive 403 before revision/origin/downstream work"
            );
        }};
    }
    match writer {
        Writer::Publish => {
            let draft = serde_json::from_value::<policy_dto::PolicyDraft>(json!({
                "baseline": [], "device_profiles": {"limited": []},
                "person_rules": {}, "exceptions": [], "default_effect": "deny",
                "timezone": "UTC", "stale_after_secs": 3600, "event_retention_secs": 86400,
                "expected_revision": existing.revision
            }))
            .unwrap();
            denied!(policy_service::publish(
                &pool,
                missing,
                f.hid,
                draft,
                Utc::now()
            ));
        }
        Writer::Rollback => denied!(policy_service::rollback(
            &pool,
            missing,
            f.hid,
            policy_dto::RollbackBody {
                source_revision: 1,
                expected_revision: Some(existing.revision)
            },
            Utc::now()
        )),
        Writer::Disable => denied!(policy_service::disable_device_profiles(
            &pool,
            missing,
            f.hid,
            policy_dto::DisableDeviceProfilesBody {
                expected_revision: existing.revision,
                source_revision: existing.revision,
                intent:
                    policy_dto::DisableDeviceProfilesIntent::DisableManagedDeviceProfileSelection
            },
            Utc::now()
        )),
        Writer::Approve => denied!(approvals::approve(
            &pool,
            missing,
            Some(f.dashboard_session_id),
            f.hid,
            approvals_dto::ApproveExceptionBody {
                origin_session_id: f.origin_session_id,
                scope: ExceptionScope::Device(f.device_id),
                rules: vec![Rule {
                    id: "missing-publisher-allow".into(),
                    effect: Effect::Allow,
                    matcher: RuleMatcher::HostExact("allowed.fixture.invalid".into()),
                    schedule: None,
                    reason: "missing publisher regression".into()
                }],
                duration_secs: 60,
                expected_revision: existing.revision
            },
            Utc::now()
        )),
        Writer::Revoke => denied!(approvals::revoke(
            &pool,
            missing,
            f.hid,
            existing.approval_id,
            approvals_dto::RevokeApprovalBody {
                expected_revision: existing.revision
            },
            Utc::now()
        )),
        Writer::Detach => denied!(approvals::detach(
            &pool,
            missing,
            f.hid,
            approvals_dto::DetachApprovalsBody {
                expected_revision: existing.revision,
                approval_ids: vec![existing.approval_id]
            },
            Utc::now()
        )),
    }
    assert_eq!(
        state(&f).await,
        before,
        "missing actor must not change policy/ledger/pins/usage"
    );
}

#[sqlx::test]
async fn publish_rejects_missing_publisher_without_mutation(pool: PgPool) {
    rejects_missing_publisher(pool, Writer::Publish).await;
}
#[sqlx::test]
async fn rollback_rejects_missing_publisher_without_mutation(pool: PgPool) {
    rejects_missing_publisher(pool, Writer::Rollback).await;
}
#[sqlx::test]
async fn disable_rejects_missing_publisher_without_mutation(pool: PgPool) {
    rejects_missing_publisher(pool, Writer::Disable).await;
}
#[sqlx::test]
async fn approve_rejects_missing_publisher_without_mutation(pool: PgPool) {
    rejects_missing_publisher(pool, Writer::Approve).await;
}
#[sqlx::test]
async fn revoke_rejects_missing_publisher_without_mutation(pool: PgPool) {
    rejects_missing_publisher(pool, Writer::Revoke).await;
}
#[sqlx::test]
async fn detach_rejects_missing_publisher_without_mutation(pool: PgPool) {
    rejects_missing_publisher(pool, Writer::Detach).await;
}
