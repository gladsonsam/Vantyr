//! Storage regressions for the durable network policy approval ledger.
//!
//! Every test uses a fresh database from `#[sqlx::test]`, the real ledger
//! helpers and the migration's SQL constraints. Stored ids are treated as
//! opaque coordinates: these tests seed no authentication origin and make no
//! claim that a stored row was authorized or enforced.
//!
//! Assumptions the parent wires outside this file (it is source only):
//!   * `super::policy_approvals_db` is declared in `network/mod.rs`.
//!   * migration 0090 (`network_policy_approvals`) is in the migrated set.
//!   * migration 0092 (dashboard session origin guard) is in the migrated set.

use chrono::{DateTime, Timelike, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use super::policy_approvals_db::{
    count_unexpired_on_conn, fetch_on_conn, insert_on_conn, peek_origin_on_conn,
    revoke_for_actor_on_conn, revoke_for_binding_on_conn, revoke_on_conn, sweep_expired_on_conn,
    NewApproval,
};

const DIGEST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

/// Whole-second timestamps round-trip through `timestamptz` exactly, so
/// equality assertions on stored times are stable.
fn stable_now() -> DateTime<Utc> {
    Utc::now().with_nanosecond(0).unwrap()
}

async fn insert_user(pool: &PgPool, username: &str) -> Uuid {
    sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO dashboard_users (username, password_hash, role) VALUES ($1, 'storage-test-hash', 'admin') RETURNING id",
    )
    .bind(username)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn insert_household(pool: &PgPool, name: &str) -> Uuid {
    sqlx::query_scalar::<_, Uuid>("INSERT INTO network_households (name) VALUES ($1) RETURNING id")
        .bind(name)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A real dashboard session through the maintained local-origin helper. The
/// helper writes `authentication_method = 'local'`; no OIDC label is seeded.
async fn insert_session(pool: &PgPool, user_id: Uuid) -> i64 {
    let token = format!("approval-storage-{}", Uuid::new_v4());
    let hash = crate::auth::secrets::sha256_hex_bytes(token.as_bytes());
    crate::auth::users::db::sessions::dashboard_session_create(
        pool,
        &hash,
        user_id,
        Utc::now() + chrono::Duration::hours(1),
        None,
        "storage-csrf",
    )
    .await
    .unwrap();
    sqlx::query_scalar::<_, i64>("SELECT id FROM dashboard_sessions WHERE token_sha256_hex = $1")
        .bind(hash)
        .fetch_one(pool)
        .await
        .unwrap()
}

fn approval(
    household_id: Uuid,
    id: Uuid,
    session_id: i64,
    actor: Uuid,
    now: DateTime<Utc>,
) -> NewApproval {
    NewApproval {
        id,
        household_id,
        payload: b"canonical-approved-exception".to_vec(),
        payload_sha256: DIGEST.to_string(),
        approver_person_id: Uuid::new_v4(),
        actor_dashboard_user_id: actor,
        dashboard_session_id: session_id,
        origin_session_id: Uuid::new_v4(),
        binding_id: Uuid::new_v4(),
        binding_generation: 1,
        device_enrollment_id: Uuid::new_v4(),
        origin_device_id: Uuid::new_v4(),
        approved_at: now - chrono::Duration::minutes(5),
        hard_expires_at: now + chrono::Duration::hours(1),
    }
}

async fn store(pool: &PgPool, value: &NewApproval) {
    let mut conn = pool.acquire().await.unwrap();
    insert_on_conn(&mut conn, value).await.unwrap();
}

async fn unexpired(pool: &PgPool, household_id: Uuid, now: DateTime<Utc>) -> i64 {
    let mut conn = pool.acquire().await.unwrap();
    count_unexpired_on_conn(&mut conn, household_id, now)
        .await
        .unwrap()
}

async fn row_count(pool: &PgPool, household_id: Uuid) -> i64 {
    sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*)::bigint FROM network_policy_approvals WHERE household_id = $1",
    )
    .bind(household_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test]
async fn immutable_payload_and_origin_fields_cannot_be_changed(pool: PgPool) {
    let now = stable_now();
    let hid = insert_household(&pool, "immutable-home").await;
    let actor = insert_user(&pool, "immutable-actor").await;
    let sid = insert_session(&pool, actor).await;
    let created = approval(hid, Uuid::new_v4(), sid, actor, now);
    let id = created.id;
    store(&pool, &created).await;

    assert!(sqlx::query(
        "UPDATE network_policy_approvals SET payload = $1 WHERE household_id = $2 AND id = $3"
    )
    .bind(&b"tampered"[..])
    .bind(hid)
    .bind(id)
    .execute(&pool)
    .await
    .is_err());

    assert!(sqlx::query(
        "UPDATE network_policy_approvals SET payload_sha256 = $1 WHERE household_id = $2 AND id = $3"
    )
    .bind("b".repeat(64))
    .bind(hid)
    .bind(id)
    .execute(&pool)
    .await
    .is_err());

    assert!(sqlx::query(
        "UPDATE network_policy_approvals SET dashboard_session_id = $1 WHERE household_id = $2 AND id = $3"
    )
    .bind(sid + 1)
    .bind(hid)
    .bind(id)
    .execute(&pool)
    .await
    .is_err());

    assert!(sqlx::query(
        "UPDATE network_policy_approvals SET binding_generation = $1 WHERE household_id = $2 AND id = $3"
    )
    .bind(2i64)
    .bind(hid)
    .bind(id)
    .execute(&pool)
    .await
    .is_err());

    assert!(sqlx::query(
        "UPDATE network_policy_approvals SET origin_session_id = $1 WHERE household_id = $2 AND id = $3"
    )
    .bind(Uuid::new_v4())
    .bind(hid)
    .bind(id)
    .execute(&pool)
    .await
    .is_err());

    assert!(sqlx::query(
        "UPDATE network_policy_approvals SET approved_at = $1 WHERE household_id = $2 AND id = $3"
    )
    .bind(now)
    .bind(hid)
    .bind(id)
    .execute(&pool)
    .await
    .is_err());

    let mut conn = pool.acquire().await.unwrap();
    let row = fetch_on_conn(&mut conn, hid, id).await.unwrap().unwrap();
    assert_eq!(row.payload, created.payload);
    assert_eq!(row.payload_sha256, created.payload_sha256);
    assert_eq!(row.dashboard_session_id, created.dashboard_session_id);
    assert_eq!(row.binding_generation, created.binding_generation);
    assert_eq!(row.origin_session_id, created.origin_session_id);
    assert_eq!(row.approved_at, created.approved_at);
    assert_eq!(row.actor_dashboard_user_id, created.actor_dashboard_user_id);
    assert!(row.revoked_at.is_none());
    assert!(row.revoked_by.is_none());
}

#[sqlx::test]
async fn unchanged_row_update_is_a_harmless_noop(pool: PgPool) {
    let now = stable_now();
    let hid = insert_household(&pool, "noop-home").await;
    let actor = insert_user(&pool, "noop-actor").await;
    let sid = insert_session(&pool, actor).await;
    let created = approval(hid, Uuid::new_v4(), sid, actor, now);
    let id = created.id;
    store(&pool, &created).await;

    let affected = sqlx::query(
        "UPDATE network_policy_approvals SET payload = payload WHERE household_id = $1 AND id = $2",
    )
    .bind(hid)
    .bind(id)
    .execute(&pool)
    .await
    .unwrap()
    .rows_affected();
    assert_eq!(affected, 1, "an unchanged row must pass the guard");

    let mut conn = pool.acquire().await.unwrap();
    let row = fetch_on_conn(&mut conn, hid, id).await.unwrap().unwrap();
    assert_eq!(row.payload, created.payload);
    assert!(row.revoked_at.is_none());
}

#[sqlx::test]
async fn first_revocation_is_paired_and_the_only_write(pool: PgPool) {
    let now = stable_now();
    let hid = insert_household(&pool, "revoke-home").await;
    let actor = insert_user(&pool, "revoke-actor").await;
    let sid = insert_session(&pool, actor).await;
    let created = approval(hid, Uuid::new_v4(), sid, actor, now);
    let id = created.id;
    store(&pool, &created).await;

    let revoked_at = now + chrono::Duration::minutes(1);
    let revoker = Uuid::new_v4();
    let mut conn = pool.acquire().await.unwrap();
    assert!(revoke_on_conn(&mut conn, hid, id, revoker, revoked_at)
        .await
        .unwrap());
    let row = fetch_on_conn(&mut conn, hid, id).await.unwrap().unwrap();
    assert_eq!(row.revoked_at, Some(revoked_at));
    assert_eq!(row.revoked_by, Some(revoker));
    assert_eq!(row.payload, created.payload);
    assert_eq!(row.dashboard_session_id, created.dashboard_session_id);

    let later = now + chrono::Duration::minutes(2);
    let other = Uuid::new_v4();
    assert!(!revoke_on_conn(&mut conn, hid, id, other, later)
        .await
        .unwrap());
    let row = fetch_on_conn(&mut conn, hid, id).await.unwrap().unwrap();
    assert_eq!(row.revoked_at, Some(revoked_at));
    assert_eq!(row.revoked_by, Some(revoker));

    assert!(sqlx::query(
        "UPDATE network_policy_approvals SET revoked_at = NULL, revoked_by = NULL WHERE household_id = $1 AND id = $2"
    )
    .bind(hid)
    .bind(id)
    .execute(&pool)
    .await
    .is_err());

    assert!(sqlx::query(
        "UPDATE network_policy_approvals SET revoked_by = $1 WHERE household_id = $2 AND id = $3"
    )
    .bind(other)
    .bind(hid)
    .bind(id)
    .execute(&pool)
    .await
    .is_err());

    let second = approval(hid, Uuid::new_v4(), sid, actor, now);
    store(&pool, &second).await;
    assert!(sqlx::query(
        "UPDATE network_policy_approvals SET revoked_at = $1 WHERE household_id = $2 AND id = $3"
    )
    .bind(now)
    .bind(hid)
    .bind(second.id)
    .execute(&pool)
    .await
    .is_err());
    let untouched = fetch_on_conn(&mut conn, hid, second.id)
        .await
        .unwrap()
        .unwrap();
    assert!(untouched.revoked_at.is_none());
    assert!(untouched.revoked_by.is_none());
}

#[sqlx::test]
async fn count_unexpired_includes_revoked_and_excludes_hard_expired(pool: PgPool) {
    let now = stable_now();
    let hid = insert_household(&pool, "count-home").await;
    let other = insert_household(&pool, "count-other").await;
    let actor = insert_user(&pool, "count-actor").await;
    let sid = insert_session(&pool, actor).await;

    store(&pool, &approval(hid, Uuid::new_v4(), sid, actor, now)).await;
    let revoked = approval(hid, Uuid::new_v4(), sid, actor, now);
    store(&pool, &revoked).await;
    let mut conn = pool.acquire().await.unwrap();
    assert!(revoke_on_conn(&mut conn, hid, revoked.id, actor, now)
        .await
        .unwrap());

    let mut expired = approval(hid, Uuid::new_v4(), sid, actor, now);
    expired.approved_at = now - chrono::Duration::hours(2);
    expired.hard_expires_at = now - chrono::Duration::minutes(30);
    store(&pool, &expired).await;

    store(&pool, &approval(other, Uuid::new_v4(), sid, actor, now)).await;

    // Occupancy counts the revoked-but-live row and ignores the hard-expired
    // one, which is exactly the snapshot an insert cap must compare against.
    assert_eq!(unexpired(&pool, hid, now).await, 2);
    assert_eq!(unexpired(&pool, other, now).await, 1);
}

#[sqlx::test]
async fn sweep_deletes_only_hard_expired_rows_and_keeps_revoked_unexpired(pool: PgPool) {
    let now = stable_now();
    let hid = insert_household(&pool, "sweep-home").await;
    let other = insert_household(&pool, "sweep-other").await;
    let actor = insert_user(&pool, "sweep-actor").await;
    let sid = insert_session(&pool, actor).await;

    let mut expired = approval(hid, Uuid::new_v4(), sid, actor, now);
    expired.approved_at = now - chrono::Duration::hours(2);
    expired.hard_expires_at = now - chrono::Duration::minutes(30);
    store(&pool, &expired).await;

    let mut expired_revoked = approval(hid, Uuid::new_v4(), sid, actor, now);
    expired_revoked.approved_at = now - chrono::Duration::hours(2);
    expired_revoked.hard_expires_at = now - chrono::Duration::minutes(30);
    store(&pool, &expired_revoked).await;
    let mut conn = pool.acquire().await.unwrap();
    assert!(
        revoke_on_conn(&mut conn, hid, expired_revoked.id, actor, now)
            .await
            .unwrap()
    );

    let revoked_live = approval(hid, Uuid::new_v4(), sid, actor, now);
    store(&pool, &revoked_live).await;
    assert!(revoke_on_conn(&mut conn, hid, revoked_live.id, actor, now)
        .await
        .unwrap());

    let live = approval(hid, Uuid::new_v4(), sid, actor, now);
    store(&pool, &live).await;

    let mut foreign_expired = approval(other, Uuid::new_v4(), sid, actor, now);
    foreign_expired.approved_at = now - chrono::Duration::hours(2);
    foreign_expired.hard_expires_at = now - chrono::Duration::minutes(30);
    store(&pool, &foreign_expired).await;

    let removed = sweep_expired_on_conn(&mut conn, hid, now).await.unwrap();
    assert_eq!(removed, 2, "both hard-expired rows in this household go");
    assert_eq!(row_count(&pool, hid).await, 2);
    assert_eq!(row_count(&pool, other).await, 1);

    assert!(fetch_on_conn(&mut conn, hid, expired.id)
        .await
        .unwrap()
        .is_none());
    assert!(fetch_on_conn(&mut conn, hid, expired_revoked.id)
        .await
        .unwrap()
        .is_none());
    let kept_revoked = fetch_on_conn(&mut conn, hid, revoked_live.id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        kept_revoked.revoked_at.is_some(),
        "revocation survives sweep"
    );
    assert!(fetch_on_conn(&mut conn, hid, live.id)
        .await
        .unwrap()
        .is_some());
    assert!(fetch_on_conn(&mut conn, other, foreign_expired.id)
        .await
        .unwrap()
        .is_some());
}

#[sqlx::test]
async fn sweep_removes_at_most_256_rows_per_call(pool: PgPool) {
    let now = stable_now();
    let hid = insert_household(&pool, "sweep-cap-home").await;
    let actor = insert_user(&pool, "sweep-cap-actor").await;
    let sid = insert_session(&pool, actor).await;

    for _ in 0..257 {
        let mut expired = approval(hid, Uuid::new_v4(), sid, actor, now);
        expired.approved_at = now - chrono::Duration::hours(2);
        expired.hard_expires_at = now - chrono::Duration::minutes(30);
        store(&pool, &expired).await;
    }

    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(
        sweep_expired_on_conn(&mut conn, hid, now).await.unwrap(),
        256
    );
    assert_eq!(sweep_expired_on_conn(&mut conn, hid, now).await.unwrap(), 1);
    assert_eq!(row_count(&pool, hid).await, 0);
}

#[sqlx::test]
async fn ledger_rows_are_scoped_to_their_household(pool: PgPool) {
    let now = stable_now();
    let first = insert_household(&pool, "scope-first").await;
    let second = insert_household(&pool, "scope-second").await;
    let actor = insert_user(&pool, "scope-actor").await;
    let sid = insert_session(&pool, actor).await;

    // The primary key is (household_id, id): the same id may exist in two
    // households and each read must stay inside its own scope.
    let id = Uuid::new_v4();
    let in_first = approval(first, id, sid, actor, now);
    let mut in_second = approval(second, id, sid + 1, actor, now);
    in_second.payload = b"second-household-payload".to_vec();
    store(&pool, &in_first).await;
    store(&pool, &in_second).await;

    let mut conn = pool.acquire().await.unwrap();
    let a = fetch_on_conn(&mut conn, first, id).await.unwrap().unwrap();
    assert_eq!(a.payload, in_first.payload);
    assert_eq!(a.dashboard_session_id, sid);
    let b = fetch_on_conn(&mut conn, second, id).await.unwrap().unwrap();
    assert_eq!(b.payload, in_second.payload);
    assert_eq!(b.dashboard_session_id, sid + 1);

    assert!(fetch_on_conn(&mut conn, first, Uuid::new_v4())
        .await
        .unwrap()
        .is_none());
    assert!(peek_origin_on_conn(&mut conn, first, Uuid::new_v4())
        .await
        .unwrap()
        .is_none());

    let first_only = Uuid::new_v4();
    store(&pool, &approval(first, first_only, sid, actor, now)).await;
    assert!(!revoke_on_conn(&mut conn, second, first_only, actor, now)
        .await
        .unwrap());
    assert!(fetch_on_conn(&mut conn, first, first_only)
        .await
        .unwrap()
        .unwrap()
        .revoked_at
        .is_none());
    assert!(revoke_on_conn(&mut conn, first, first_only, actor, now)
        .await
        .unwrap());

    assert_eq!(unexpired(&pool, first, now).await, 2);
    assert_eq!(unexpired(&pool, second, now).await, 1);

    let later = now + chrono::Duration::hours(2);
    assert_eq!(
        sweep_expired_on_conn(&mut conn, first, later)
            .await
            .unwrap(),
        2
    );
    assert_eq!(row_count(&pool, first).await, 0);
    assert_eq!(row_count(&pool, second).await, 1);
}

#[sqlx::test]
async fn duplicate_id_cannot_overwrite_an_existing_row(pool: PgPool) {
    let now = stable_now();
    let first_household = insert_household(&pool, "dup-first").await;
    let second_household = insert_household(&pool, "dup-second").await;
    let actor = insert_user(&pool, "dup-actor").await;
    let sid = insert_session(&pool, actor).await;

    let id = Uuid::new_v4();
    let original = approval(first_household, id, sid, actor, now);
    store(&pool, &original).await;

    let mut clash = approval(first_household, id, sid, actor, now);
    clash.payload = b"overwrite-attempt".to_vec();
    clash.payload_sha256 = "c".repeat(64);
    let mut conn = pool.acquire().await.unwrap();
    assert!(
        insert_on_conn(&mut conn, &clash).await.is_err(),
        "primary key must block an overwrite"
    );
    let row = fetch_on_conn(&mut conn, first_household, id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.payload, original.payload);
    assert_eq!(row.payload_sha256, original.payload_sha256);

    let other = approval(second_household, id, sid, actor, now);
    insert_on_conn(&mut conn, &other).await.unwrap();
    assert_eq!(row_count(&pool, first_household).await, 1);
    assert_eq!(row_count(&pool, second_household).await, 1);
}

#[sqlx::test]
async fn schema_constraints_reject_malformed_rows(pool: PgPool) {
    let now = stable_now();
    let hid = insert_household(&pool, "constraint-home").await;
    let actor = insert_user(&pool, "constraint-actor").await;
    let sid = insert_session(&pool, actor).await;
    let mut conn = pool.acquire().await.unwrap();

    let mut empty_payload = approval(hid, Uuid::new_v4(), sid, actor, now);
    empty_payload.payload = Vec::new();
    assert!(insert_on_conn(&mut conn, &empty_payload).await.is_err());

    let mut oversized = approval(hid, Uuid::new_v4(), sid, actor, now);
    oversized.payload = vec![7u8; 65537];
    assert!(insert_on_conn(&mut conn, &oversized).await.is_err());

    let mut bad_digest = approval(hid, Uuid::new_v4(), sid, actor, now);
    bad_digest.payload_sha256 = "not-a-digest".to_string();
    assert!(insert_on_conn(&mut conn, &bad_digest).await.is_err());

    let mut closed_window = approval(hid, Uuid::new_v4(), sid, actor, now);
    closed_window.hard_expires_at = closed_window.approved_at;
    assert!(insert_on_conn(&mut conn, &closed_window).await.is_err());

    let mut long_window = approval(hid, Uuid::new_v4(), sid, actor, now);
    long_window.hard_expires_at = long_window.approved_at + chrono::Duration::hours(25);
    assert!(insert_on_conn(&mut conn, &long_window).await.is_err());

    let mut zero_session = approval(hid, Uuid::new_v4(), sid, actor, now);
    zero_session.dashboard_session_id = 0;
    assert!(insert_on_conn(&mut conn, &zero_session).await.is_err());

    let mut zero_generation = approval(hid, Uuid::new_v4(), sid, actor, now);
    zero_generation.binding_generation = 0;
    assert!(insert_on_conn(&mut conn, &zero_generation).await.is_err());

    assert_eq!(row_count(&pool, hid).await, 0);
}

#[sqlx::test]
async fn approval_migration_does_not_weaken_unrelated_origin_guard(pool: PgPool) {
    let user_id = insert_user(&pool, "origin-guard-user").await;
    let hid = insert_household(&pool, "origin-guard-home").await;

    let token = format!("origin-guard-{}", Uuid::new_v4());
    let hash = crate::auth::secrets::sha256_hex_bytes(token.as_bytes());
    crate::auth::users::db::sessions::dashboard_session_create(
        &pool,
        &hash,
        user_id,
        Utc::now() + chrono::Duration::hours(1),
        None,
        "origin-guard-csrf",
    )
    .await
    .unwrap();
    let session_id: i64 =
        sqlx::query_scalar("SELECT id FROM dashboard_sessions WHERE token_sha256_hex = $1")
            .bind(&hash)
            .fetch_one(&pool)
            .await
            .unwrap();
    let original_expiry: DateTime<Utc> =
        sqlx::query_scalar("SELECT expires_at FROM dashboard_sessions WHERE id = $1")
            .bind(session_id)
            .fetch_one(&pool)
            .await
            .unwrap();

    assert!(
        sqlx::query("UPDATE dashboard_sessions SET expires_at = $1 WHERE id = $2")
            .bind(original_expiry + chrono::Duration::hours(1))
            .bind(session_id)
            .execute(&pool)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("UPDATE dashboard_sessions SET user_id = $1 WHERE id = $2")
            .bind(Uuid::new_v4())
            .bind(session_id)
            .execute(&pool)
            .await
            .is_err()
    );

    let still: DateTime<Utc> =
        sqlx::query_scalar("SELECT expires_at FROM dashboard_sessions WHERE id = $1")
            .bind(session_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(still, original_expiry);

    // Ordinary unrelated updates remain possible; the new guard is local.
    sqlx::query("UPDATE network_households SET name = $1 WHERE id = $2")
        .bind("renamed-home")
        .bind(hid)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE dashboard_users SET role = $1 WHERE id = $2")
        .bind("viewer")
        .bind(user_id)
        .execute(&pool)
        .await
        .unwrap();
}

#[sqlx::test]
async fn binding_and_actor_revocations_only_touch_unrevoked_rows_in_one_household(pool: PgPool) {
    let now = stable_now();
    let hid = insert_household(&pool, "bulk-revoke-home").await;
    let other = insert_household(&pool, "bulk-revoke-other").await;
    let actor = insert_user(&pool, "bulk-revoke-actor").await;
    let sid = insert_session(&pool, actor).await;

    let binding = Uuid::new_v4();
    let target_actor = Uuid::new_v4();

    let mut binding_one = approval(hid, Uuid::new_v4(), sid, actor, now);
    binding_one.binding_id = binding;
    let mut binding_two = approval(hid, Uuid::new_v4(), sid, actor, now);
    binding_two.binding_id = binding;
    let mut other_binding = approval(hid, Uuid::new_v4(), sid, actor, now);
    other_binding.binding_id = Uuid::new_v4();
    let actor_one = approval(hid, Uuid::new_v4(), sid, target_actor, now);
    let actor_two = approval(hid, Uuid::new_v4(), sid, target_actor, now);
    let mut foreign = approval(other, Uuid::new_v4(), sid, actor, now);
    foreign.binding_id = binding;
    foreign.actor_dashboard_user_id = target_actor;

    for value in [
        &binding_one,
        &binding_two,
        &other_binding,
        &actor_one,
        &actor_two,
        &foreign,
    ] {
        store(&pool, value).await;
    }

    let mut conn = pool.acquire().await.unwrap();
    assert!(revoke_on_conn(&mut conn, hid, binding_two.id, actor, now)
        .await
        .unwrap());
    let revoker = Uuid::new_v4();
    assert_eq!(
        revoke_for_binding_on_conn(&mut conn, hid, binding, revoker, now)
            .await
            .unwrap(),
        1
    );
    let touched = fetch_on_conn(&mut conn, hid, binding_one.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(touched.revoked_by, Some(revoker));
    let skipped = fetch_on_conn(&mut conn, hid, other_binding.id)
        .await
        .unwrap()
        .unwrap();
    assert!(skipped.revoked_at.is_none());

    assert!(revoke_on_conn(&mut conn, hid, actor_two.id, actor, now)
        .await
        .unwrap());
    assert_eq!(
        revoke_for_actor_on_conn(&mut conn, hid, target_actor, revoker, now)
            .await
            .unwrap(),
        1
    );
    let touched = fetch_on_conn(&mut conn, hid, actor_one.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(touched.revoked_by, Some(revoker));

    let untouched = fetch_on_conn(&mut conn, other, foreign.id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        untouched.revoked_at.is_none(),
        "the other household must be untouched"
    );
}

#[sqlx::test]
async fn revocation_timestamp_cannot_predate_approval_or_post_wait_database_clock(pool: PgPool) {
    let now = stable_now();
    let hid = insert_household(&pool, "revocation-clock-home").await;
    let actor = insert_user(&pool, "revocation-clock-actor").await;
    let sid = insert_session(&pool, actor).await;
    let value = approval(hid, Uuid::new_v4(), sid, actor, now);
    store(&pool, &value).await;
    assert!(sqlx::query(
        "UPDATE network_policy_approvals SET revoked_at=approved_at-interval '1 second', revoked_by=$3 WHERE household_id=$1 AND id=$2",
    ).bind(hid).bind(value.id).bind(actor).execute(&pool).await.is_err());
    let database_before: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&pool)
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    assert!(revoke_on_conn(
        &mut conn,
        hid,
        value.id,
        actor,
        now - chrono::Duration::hours(1)
    )
    .await
    .unwrap());
    let row = fetch_on_conn(&mut conn, hid, value.id)
        .await
        .unwrap()
        .unwrap();
    assert!(row.revoked_at.unwrap() >= database_before);
    assert!(row.revoked_at.unwrap() >= value.approved_at);
}
