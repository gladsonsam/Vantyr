//! Lifecycle regressions for v4 policy delivery through the REAL approval
//! service, the explicit admin desired pin and the scoped worker read.
//!
//! Source-only file: the parent declares `mod policy_delivery_lifecycle_tests`
//! under `#[cfg(test)]` in `network/mod.rs` and reconciles the sibling helper.
//!
//! Assumptions (parent wires these; nothing here edits production code):
//!   * `super::policy_delivery_tests` is the sibling fixture module with
//!     `Fixture { pool, hid, actor, person_id, device_id, origin_session_id,
//!     dashboard_session_id, http, worker, gid, credential_id }`,
//!     `fixture(&PgPool, &str) -> Fixture` (drop aborts its server),
//!     `approve(&Fixture, duration_secs, expected_revision) ->
//!     ApprovalChangeResponse`, `stored(&Fixture, revision) -> Policy`,
//!     `pin(&Fixture, revision) -> (u16, Value)`,
//!     `read(&Fixture) -> (u16, Value)`,
//!     `used_at(&Fixture) -> Option<DateTime<Utc>>`,
//!     `desired_revision(&Fixture) -> u64`, and `Http::get(&str)`.
//!   * `super::policy_approvals_service::{revoke, detach}`,
//!     `super::policy_approvals_dto::{RevokeApprovalBody, DetachApprovalsBody}`
//!     and migration 0090 are in the staged v4 set.
//!   * The protected fixture starts at revision 1 with no exceptions and the
//!     first real `approve` advances it to revision 2.
//!
//! Scope: no approval HTTP route and no public builder is opened; no positive
//! origin reference is seeded and no ledger row is written by hand. All SQL
//! below is static `sqlx::query*` and only reads. Expiry uses `duration_secs=1`
//! plus a bounded DB-clock poll/yield, never a mutated timestamp. Every wait
//! is bounded; there are no fixed sleeps and no unbounded loops.

use std::time::Duration as StdDuration;

use chrono::{DateTime, Utc};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::policy_approvals_dto::{DetachApprovalsBody, RevokeApprovalBody};
use super::policy_approvals_service;
use super::policy_delivery_tests::{
    approve, desired_revision, fixture, pin, read, stored, used_at,
};

// ─── Bounded helpers ──────────────────────────────────────────────────────────

fn history_path(hid: Uuid, revision: u64) -> String {
    format!("/api/network/households/{hid}/policies/{revision}")
}

fn diff_path(hid: Uuid, from: u64, to: u64) -> String {
    format!("/api/network/households/{hid}/policies/diff?from_revision={from}&to_revision={to}")
}

fn sha(bytes: &[u8]) -> String {
    crate::auth::secrets::sha256_hex_bytes(bytes)
}

struct LedgerState {
    payload: Vec<u8>,
    payload_digest: String,
    revoked_at: Option<DateTime<Utc>>,
    revoked_by: Option<Uuid>,
}

/// Read-only snapshot of the immutable approval bytes and tombstone columns.
async fn ledger_state(pool: &PgPool, hid: Uuid, id: Uuid) -> LedgerState {
    let row = sqlx::query(
        "SELECT payload, payload_sha256, revoked_at, revoked_by \
         FROM network_policy_approvals WHERE household_id = $1 AND id = $2",
    )
    .bind(hid)
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap();
    LedgerState {
        payload: row.get("payload"),
        payload_digest: row.get("payload_sha256"),
        revoked_at: row.get("revoked_at"),
        revoked_by: row.get("revoked_by"),
    }
}

async fn ledger_count(pool: &PgPool, hid: Uuid) -> i64 {
    sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*)::bigint FROM network_policy_approvals WHERE household_id = $1",
    )
    .bind(hid)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn policy_body_bytes(pool: &PgPool, hid: Uuid, revision: i64) -> Vec<u8> {
    sqlx::query_scalar(
        "SELECT body FROM network_policies WHERE household_id = $1 AND revision = $2",
    )
    .bind(hid)
    .bind(revision)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Wait for the PostgreSQL clock (never a caller date) to pass a real expiry.
/// Bounded to 10 seconds and yields between probes; no `sleep`, no date update.
async fn wait_for_db_clock_after(pool: &PgPool, deadline: DateTime<Utc>) {
    tokio::time::timeout(StdDuration::from_secs(10), async {
        loop {
            let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
                .fetch_one(pool)
                .await
                .unwrap();
            if now > deadline {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("database clock never passed the approval expiry inside 10s");
}

// ─── Regressions ──────────────────────────────────────────────────────────────

#[sqlx::test]
async fn approval_service_revision_admin_pin_worker_read_is_positive_control(pool: PgPool) {
    let f = fixture(&pool, "delivery-positive").await;
    assert!(used_at(&f).await.is_none(), "a fresh credential is unused");

    let protected = stored(&f, 1).await;
    assert!(
        protected.exceptions.is_empty(),
        "the protected first revision has no exceptions"
    );

    let change = approve(&f, 3600, 1).await;
    assert_eq!(change.status, "saved");
    assert!(change.policy_changed && change.ledger_changed);
    assert_eq!(
        change.revision, 2,
        "the real approval service advances a revision"
    );
    assert!(!change.approval_id.is_nil());

    let pinned_body = stored(&f, change.revision).await;
    assert_eq!(pinned_body.exceptions.len(), 1);
    assert_eq!(pinned_body.exceptions[0].id, change.approval_id.to_string());
    assert_eq!(pinned_body.exceptions[0].approver, f.person_id);
    assert_eq!(
        sha(&policy_body_bytes(&f.pool, f.hid, change.revision as i64).await),
        change.body_sha256
    );

    let (status, body) = pin(&f, change.revision).await;
    assert_eq!(status, 200, "explicit admin pin failed: {body}");
    assert_eq!(desired_revision(&f).await, change.revision);

    let (status, body) = read(&f).await;
    assert_eq!(status, 200, "positive worker delivery failed: {body}");
    assert_eq!(body["revision"], change.revision);
    assert_eq!(
        body["body_sha256"].as_str().unwrap(),
        change.body_sha256.as_str()
    );
    assert_eq!(
        body["policy"]["exceptions"][0]["id"],
        change.approval_id.to_string()
    );
    assert!(
        used_at(&f).await.is_some(),
        "a delivered policy must mark credential usage"
    );
}

#[sqlx::test]
async fn revoked_approval_invalid_ref_keeps_old_pin_failing_until_explicit_repin(pool: PgPool) {
    let f = fixture(&pool, "delivery-revoke").await;
    let change = approve(&f, 3600, 1).await;
    assert_eq!(pin(&f, change.revision).await.0, 200);
    assert_eq!(read(&f).await.0, 200, "precondition positive delivery");
    let used_before = used_at(&f).await;
    assert!(used_before.is_some());

    let before = ledger_state(&f.pool, f.hid, change.approval_id).await;
    assert!(before.revoked_at.is_none());
    assert_eq!(before.payload_digest, sha(&before.payload));
    let stored_before = policy_body_bytes(&f.pool, f.hid, change.revision as i64).await;

    // Explicit revoke through the real service at the current revision.
    let revoked = policy_approvals_service::revoke(
        &f.pool,
        f.actor,
        f.hid,
        change.approval_id,
        RevokeApprovalBody {
            expected_revision: change.revision,
        },
        Utc::now(),
    )
    .await
    .unwrap();
    assert!(revoked.policy_changed && revoked.ledger_changed);
    assert_eq!(revoked.revision, change.revision + 1);

    // A new head never auto-advances the gateway's desired pin.
    assert_eq!(desired_revision(&f).await, change.revision);
    let after = ledger_state(&f.pool, f.hid, change.approval_id).await;
    assert!(after.revoked_at.is_some());
    assert_eq!(after.revoked_by, Some(f.actor));
    assert_eq!(
        after.payload, before.payload,
        "revoke never rewrites the ledger bytes"
    );
    assert_eq!(after.payload_digest, before.payload_digest);
    assert_eq!(after.payload_digest, sha(&after.payload));

    assert!(stored(&f, revoked.revision).await.exceptions.is_empty());
    assert_eq!(
        stored(&f, change.revision).await.exceptions[0].id,
        change.approval_id.to_string(),
        "the old pin still points at the revoked exception"
    );
    assert_eq!(
        policy_body_bytes(&f.pool, f.hid, change.revision as i64).await,
        stored_before,
        "old revision bytes are immutable across a revoke"
    );

    let (status, body) = read(&f).await;
    assert_eq!(
        status, 409,
        "revoked approval must fail live delivery: {body}"
    );
    assert_eq!(
        used_at(&f).await,
        used_before,
        "failed delivery must not touch last_used"
    );

    let (status, body) = pin(&f, revoked.revision).await;
    assert_eq!(status, 200, "explicit admin repin failed: {body}");
    assert_eq!(desired_revision(&f).await, revoked.revision);
    let (status, body) = read(&f).await;
    assert_eq!(status, 200, "valid delivery after repin failed: {body}");
    assert_eq!(body["revision"], revoked.revision);
    let used_after = used_at(&f).await;
    assert!(used_after.is_some());
    assert!(used_after.unwrap() >= used_before.unwrap());
}

#[sqlx::test]
async fn expired_approval_invalid_ref_fails_delivery_without_touching_last_used(pool: PgPool) {
    let f = fixture(&pool, "delivery-expiry").await;
    let change = approve(&f, 1, 1).await;
    assert_eq!(change.revision, 2);
    assert_eq!(pin(&f, change.revision).await.0, 200);

    let expires_at = stored(&f, change.revision).await.exceptions[0].expires_at;
    wait_for_db_clock_after(&f.pool, expires_at).await;

    let before = ledger_state(&f.pool, f.hid, change.approval_id).await;
    assert!(
        before.revoked_at.is_none(),
        "expiry is terminal without a revoke tombstone"
    );
    assert_eq!(before.payload_digest, sha(&before.payload));

    let used_before = used_at(&f).await;
    let (status, body) = read(&f).await;
    assert_eq!(
        status, 409,
        "expired approval must fail live delivery: {body}"
    );
    assert_eq!(
        used_at(&f).await,
        used_before,
        "failed delivery must not touch last_used"
    );

    // History stays inspectable even though live delivery is refused.
    let (status, body) = f.http.get(&history_path(f.hid, change.revision)).await;
    assert_eq!(
        status, 200,
        "historical revision must remain readable: {body}"
    );
    assert_eq!(
        body["policy"]["policy"]["exceptions"][0]["id"],
        change.approval_id.to_string()
    );

    let after = ledger_state(&f.pool, f.hid, change.approval_id).await;
    assert_eq!(after.payload, before.payload);
    assert_eq!(after.payload_digest, before.payload_digest);
    assert!(after.revoked_at.is_none());
    assert_eq!(
        ledger_count(&f.pool, f.hid).await,
        1,
        "expiry keeps ledger history"
    );
}

#[sqlx::test]
async fn detach_named_expired_ref_leaves_old_pin_refusing_until_admin_repin(pool: PgPool) {
    let f = fixture(&pool, "delivery-detach").await;
    let change = approve(&f, 1, 1).await;
    assert_eq!(pin(&f, change.revision).await.0, 200);

    let expires_at = stored(&f, change.revision).await.exceptions[0].expires_at;
    wait_for_db_clock_after(&f.pool, expires_at).await;
    let used_before = used_at(&f).await;
    assert_eq!(read(&f).await.0, 409, "precondition invalid delivery");

    let before = ledger_state(&f.pool, f.hid, change.approval_id).await;
    let detached = policy_approvals_service::detach(
        &f.pool,
        f.actor,
        f.hid,
        DetachApprovalsBody {
            expected_revision: change.revision,
            approval_ids: vec![change.approval_id],
        },
        Utc::now(),
    )
    .await
    .unwrap();
    assert!(detached.policy_changed);
    assert_eq!(detached.detached_ids, vec![change.approval_id]);
    assert_eq!(detached.revision, change.revision + 1);
    assert_eq!(
        desired_revision(&f).await,
        change.revision,
        "detach must not auto-advance a gateway pin"
    );

    assert!(stored(&f, detached.revision).await.exceptions.is_empty());
    assert_eq!(
        stored(&f, change.revision).await.exceptions[0].id,
        change.approval_id.to_string(),
        "the detached reference survives only in history"
    );

    let (status, body) = read(&f).await;
    assert_eq!(
        status, 409,
        "the old pin still refuses after a new head: {body}"
    );
    assert_eq!(used_at(&f).await, used_before);

    let after = ledger_state(&f.pool, f.hid, change.approval_id).await;
    assert_eq!(
        after.payload, before.payload,
        "detach never rewrites the ledger bytes"
    );
    assert_eq!(after.payload_digest, before.payload_digest);
    assert_eq!(
        ledger_count(&f.pool, f.hid).await,
        1,
        "detach keeps ledger history"
    );

    let (status, body) = pin(&f, detached.revision).await;
    assert_eq!(status, 200, "explicit admin repin failed: {body}");
    assert_eq!(desired_revision(&f).await, detached.revision);
    let (status, body) = read(&f).await;
    assert_eq!(status, 200, "valid delivery after repin failed: {body}");
    assert_eq!(body["revision"], detached.revision);
    assert!(used_at(&f).await.is_some());
}

#[sqlx::test]
async fn historical_revision_and_diff_stay_inspectable_with_immutable_approval_bytes(pool: PgPool) {
    let f = fixture(&pool, "delivery-history").await;
    let first = approve(&f, 3600, 1).await;
    assert_eq!(pin(&f, first.revision).await.0, 200);
    assert_eq!(read(&f).await.0, 200, "precondition positive delivery");

    let before = ledger_state(&f.pool, f.hid, first.approval_id).await;
    let bytes_before = policy_body_bytes(&f.pool, f.hid, first.revision as i64).await;
    assert_eq!(sha(&bytes_before), first.body_sha256);

    let revoked = policy_approvals_service::revoke(
        &f.pool,
        f.actor,
        f.hid,
        first.approval_id,
        RevokeApprovalBody {
            expected_revision: first.revision,
        },
        Utc::now(),
    )
    .await
    .unwrap();

    // The exact historical revision remains readable after its approval is
    // revoked; it is not rewritten to hide the old exception.
    let (status, body) = f.http.get(&history_path(f.hid, first.revision)).await;
    assert_eq!(
        status, 200,
        "historical revision must stay inspectable: {body}"
    );
    assert_eq!(body["policy"]["revision"], first.revision);
    assert_eq!(
        body["policy"]["body_sha256"].as_str().unwrap(),
        first.body_sha256.as_str()
    );
    let exceptions = body["policy"]["policy"]["exceptions"].as_array().unwrap();
    assert_eq!(exceptions.len(), 1);
    assert_eq!(exceptions[0]["id"], first.approval_id.to_string());
    assert_eq!(exceptions[0]["approver"], f.person_id.to_string());
    assert_eq!(exceptions[0]["rules"].as_array().unwrap().len(), 1);

    let bytes_after = policy_body_bytes(&f.pool, f.hid, first.revision as i64).await;
    assert_eq!(
        bytes_after, bytes_before,
        "old revision bytes are immutable"
    );
    assert_eq!(sha(&bytes_after), first.body_sha256);

    let (status, body) = f
        .http
        .get(&diff_path(f.hid, first.revision, revoked.revision))
        .await;
    assert_eq!(status, 200, "historical diff must stay inspectable: {body}");
    let diff = &body["diff"];
    assert_eq!(diff["from"]["revision"], first.revision);
    assert_eq!(diff["to"]["revision"], revoked.revision);
    assert!(diff["content_changed"].as_bool().unwrap());
    let setting = diff["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["field"] == "exceptions")
        .expect("diff must report the exception removal");
    assert_eq!(setting["before"].as_array().unwrap().len(), 1);
    assert!(setting["after"].as_array().unwrap().is_empty());

    // The ledger history row is retained and its immutable bytes/digest are
    // exactly what issuance stored; only the tombstone columns changed.
    assert_eq!(ledger_count(&f.pool, f.hid).await, 1);
    let after = ledger_state(&f.pool, f.hid, first.approval_id).await;
    assert_eq!(after.payload, before.payload);
    assert_eq!(after.payload_digest, before.payload_digest);
    assert_eq!(after.payload_digest, sha(&after.payload));
    assert!(after.revoked_at.is_some());
    assert_eq!(after.revoked_by, Some(f.actor));
}
