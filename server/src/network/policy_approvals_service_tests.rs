//! Direct-service regressions for the network policy approval ledger.
//!
//! These tests call the real approval/enrollment/policy services against a
//! fresh migrated PostgreSQL database from `#[sqlx::test]`. No HTTP router,
//! no mocked extractor and no seeded `verification_method` label is involved:
//! the receipt is minted by a real `issue_grant` + `consume_grant` pair under
//! the exact OIDC dashboard cookie that the trusted constructor created.
//!
//! Scope note: the fixture uses `dashboard_oidc_session_create`, the maintained
//! dedicated constructor used by the callback. That is a *trusted fixture*
//! origin for consumer tests, NOT a signed-provider/callback proof. The
//! protocol boundary has its own root-owned acceptance gate.
//!
//! Static assumptions the parent wires outside this file (it is source only):
//!   * `network/mod.rs` declares `policy_approval_authority`,
//!     `policy_approval_payload`, `policy_approvals_dto`,
//!     `policy_approvals_service` and this test module.
//!   * migration 0090 (`network_policy_approvals`) is in the migrated set;
//!     migration 0092 (dashboard authentication origin) is already committed.
//!   * the staged service/authority modules are declared and their source-level
//!     call sites are reconciled by the parent before these tests are wired.

use std::collections::BTreeMap;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use sqlx::PgPool;
use tokio::sync::oneshot;
use uuid::Uuid;
use vantyr_network_policy::{Effect, ExceptionScope, Policy, Rule, RuleMatcher};

use crate::error::ApiError;

use super::{
    authz, db, enroll_auth, enroll_db, enroll_service, policy_approval_payload,
    policy_approvals_db as ledger, policy_approvals_dto as dto,
    policy_approvals_service as approvals, policy_db, policy_dto, policy_service, service,
};

// ─── Fixture ──────────────────────────────────────────────────────────────────

/// One verified receipt. `dashboard_session_id` is the exact cookie origin that
/// issued and consumed the grant; `origin_session_id` is the server-issued
/// receipt id returned by `consume_grant` (never a caller-chosen label).
struct Origin {
    dashboard_session_id: i64,
    dashboard_expires_at: DateTime<Utc>,
    origin_session_id: Uuid,
    device_id: Uuid,
    enrollment_id: Uuid,
}

struct Fixture {
    hid: Uuid,
    actor: Uuid,
    person_id: Uuid,
    binding_id: Uuid,
    origin: Origin,
}

async fn insert_user(pool: &PgPool, label: &str) -> Uuid {
    sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO dashboard_users (username, password_hash, role) VALUES ($1, 'approval-service-test-hash', 'admin') RETURNING id",
    )
    .bind(format!("approvals-{label}"))
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn insert_household(pool: &PgPool, label: &str, actor: Uuid) -> Uuid {
    let mut conn = pool.acquire().await.unwrap();
    db::insert_household_on_conn(
        &mut conn,
        &format!("{label}-home"),
        "Australia/Sydney",
        actor,
    )
    .await
    .unwrap()
}

async fn grant(pool: &PgPool, hid: Uuid, actor: Uuid, user: Uuid, kind: authz::NetworkGrant) {
    let mut conn = pool.acquire().await.unwrap();
    db::insert_grant_on_conn(&mut conn, hid, user, kind, actor)
        .await
        .unwrap();
}

/// Trusted, dedicated OIDC-origin constructor. This is a fixture cookie, not
/// callback proof: no identity token, nonce or provider signature is asserted.
async fn oidc_session(pool: &PgPool, actor: Uuid, label: &str) -> (i64, DateTime<Utc>) {
    let token = format!("approval-origin-{label}-{}", Uuid::new_v4());
    let hash = crate::auth::secrets::sha256_hex_bytes(token.as_bytes());
    let csrf = format!("approval-csrf-{label}");
    let expires_at = Utc::now() + ChronoDuration::hours(1);
    crate::auth::users::db::sessions::dashboard_oidc_session_create(
        pool,
        &hash,
        actor,
        expires_at,
        None,
        &csrf,
        "https://oidc.fixture.invalid/",
        &format!("fixture-subject-{label}-{actor}"),
    )
    .await
    .unwrap();
    let id = sqlx::query_scalar::<_, i64>(
        "SELECT id FROM dashboard_sessions WHERE token_sha256_hex = $1",
    )
    .bind(hash)
    .fetch_one(pool)
    .await
    .unwrap();
    (id, expires_at)
}

/// Local-origin cookie. It is deliberately not an OIDC authentication origin.
async fn local_session(pool: &PgPool, actor: Uuid, label: &str) -> i64 {
    let token = format!("approval-local-{label}-{}", Uuid::new_v4());
    let hash = crate::auth::secrets::sha256_hex_bytes(token.as_bytes());
    crate::auth::users::db::sessions::dashboard_session_create(
        pool,
        &hash,
        actor,
        Utc::now() + ChronoDuration::hours(1),
        None,
        &format!("local-csrf-{label}"),
    )
    .await
    .unwrap();
    sqlx::query_scalar::<_, i64>("SELECT id FROM dashboard_sessions WHERE token_sha256_hex = $1")
        .bind(hash)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Self-register a device, bind it to the same person under an active
/// assignment, then mint a verified receipt with the exact cookie origin.
/// Nothing here inserts a `network_verified_sessions` row directly: the
/// `oidc_session` verification label is written only by `consume_grant`.
async fn enroll_origin(
    pool: &PgPool,
    hid: Uuid,
    actor: Uuid,
    person_id: Uuid,
    binding_id: Uuid,
    dashboard: (i64, DateTime<Utc>),
    label: &str,
) -> Origin {
    let (dashboard_session_id, dashboard_expires_at) = dashboard;
    let device_id = enroll_service::self_register_device(
        pool,
        hid,
        actor,
        &format!("device-{label}"),
        "computer",
        false,
    )
    .await
    .unwrap();
    db::insert_assignment(pool, hid, person_id, device_id, None, "owner", true, None)
        .await
        .unwrap();
    let issued = enroll_service::issue_grant(
        pool,
        hid,
        actor,
        Some(dashboard_session_id),
        device_id,
        enroll_auth::PURPOSE_PROXY_SETUP,
        enroll_auth::MAX_GRANT_SECS,
    )
    .await
    .unwrap();
    let receipt = enroll_service::consume_grant(
        pool,
        hid,
        actor,
        Some(dashboard_session_id),
        issued.grant_id,
        issued.secret,
        enroll_auth::PURPOSE_PROXY_SETUP,
        device_id,
    )
    .await
    .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let enrollment = enroll_db::device_enrollment_on_conn(&mut conn, hid, device_id, binding_id)
        .await
        .unwrap()
        .unwrap();
    Origin {
        dashboard_session_id,
        dashboard_expires_at,
        origin_session_id: receipt.session_id,
        device_id,
        enrollment_id: enrollment.id,
    }
}

/// A legacy draft: no person rules, no exceptions, no managed assignments.
/// The first policy is always published through the normal service publish.
fn legacy_draft() -> policy_dto::PolicyDraft {
    policy_dto::PolicyDraft {
        baseline: Vec::new(),
        device_profiles: BTreeMap::new(),
        person_rules: policy_dto::PolicyField::default(),
        exceptions: policy_dto::PolicyField::default(),
        default_effect: Effect::Deny,
        timezone: "UTC".into(),
        stale_after_secs: 3600,
        event_retention_secs: 86400,
        expected_revision: None,
        device_profile_assignments: None,
    }
}

async fn setup(pool: &PgPool, label: &str) -> Fixture {
    let actor = insert_user(pool, label).await;
    let hid = insert_household(pool, label, actor).await;
    grant(pool, hid, actor, actor, authz::NetworkGrant::Admin).await;
    grant(pool, hid, actor, actor, authz::NetworkGrant::Enroll).await;
    let person_id = db::insert_person(pool, hid, "Approver", None, false)
        .await
        .unwrap();
    let (dashboard_session_id, dashboard_expires_at) = oidc_session(pool, actor, label).await;
    let binding_id = enroll_service::map_binding(pool, hid, actor, person_id, actor)
        .await
        .unwrap();
    let origin = enroll_origin(
        pool,
        hid,
        actor,
        person_id,
        binding_id,
        (dashboard_session_id, dashboard_expires_at),
        label,
    )
    .await;
    let published = policy_service::publish(pool, actor, hid, legacy_draft(), Utc::now())
        .await
        .unwrap();
    assert_eq!(published.revision, 1, "legacy publish creates revision 1");
    Fixture {
        hid,
        actor,
        person_id,
        binding_id,
        origin,
    }
}

fn host_rule(id: &str, host: &str) -> Rule {
    Rule {
        id: id.to_owned(),
        effect: Effect::Allow,
        matcher: RuleMatcher::HostExact(host.to_owned()),
        schedule: None,
        reason: "fixture host exception".to_owned(),
    }
}

fn approval_body(origin: &Origin, revision: u64, rule_id: &str) -> dto::ApproveExceptionBody {
    dto::ApproveExceptionBody {
        origin_session_id: origin.origin_session_id,
        scope: ExceptionScope::Device(origin.device_id),
        rules: vec![host_rule(rule_id, "allowed.example")],
        duration_secs: 3600,
        expected_revision: revision,
    }
}

async fn approve(
    pool: &PgPool,
    f: &Fixture,
    origin: &Origin,
    revision: u64,
    rule_id: &str,
) -> dto::ApprovalChangeResponse {
    approvals::approve(
        pool,
        f.actor,
        Some(origin.dashboard_session_id),
        f.hid,
        approval_body(origin, revision, rule_id),
        Utc::now(),
    )
    .await
    .unwrap()
}

async fn ledger_row(pool: &PgPool, hid: Uuid, id: Uuid) -> Option<ledger::ApprovalRow> {
    let mut conn = pool.acquire().await.unwrap();
    ledger::fetch_on_conn(&mut conn, hid, id).await.unwrap()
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

async fn policy_revision(pool: &PgPool, hid: Uuid) -> i64 {
    let mut conn = pool.acquire().await.unwrap();
    policy_db::current_revision_on_conn(&mut conn, hid)
        .await
        .unwrap()
}

async fn current_policy(pool: &PgPool, hid: Uuid) -> Policy {
    let mut conn = pool.acquire().await.unwrap();
    let revision = policy_db::current_revision_on_conn(&mut conn, hid)
        .await
        .unwrap();
    let (bytes, schema, published_at, checksum) =
        policy_db::policy_body_on_conn(&mut conn, hid, revision)
            .await
            .unwrap()
            .unwrap();
    super::policy_stored::decode_stored_policy(
        &bytes,
        schema,
        published_at,
        &checksum,
        hid,
        revision,
    )
    .unwrap()
}

// ─── Regressions ──────────────────────────────────────────────────────────────

#[sqlx::test]
async fn approve_writes_canonical_server_metadata_and_origin_bounded_expiry(pool: PgPool) {
    let f = setup(&pool, "canonical").await;
    let before = Utc::now();
    let response = approve(&pool, &f, &f.origin, 1, "canonical-host").await;
    let after = Utc::now();

    assert_eq!(response.status, "saved");
    assert!(response.policy_changed && response.ledger_changed);
    assert_eq!(response.revision, 2);
    assert!(!response.approval_id.is_nil());

    let row = ledger_row(&pool, f.hid, response.approval_id)
        .await
        .expect("approval row must exist");
    assert_eq!(row.household_id, f.hid);
    assert_eq!(row.id, response.approval_id);
    assert_eq!(row.approver_person_id, f.person_id);
    assert_eq!(row.actor_dashboard_user_id, f.actor);
    assert_eq!(row.dashboard_session_id, f.origin.dashboard_session_id);
    assert_eq!(row.origin_session_id, f.origin.origin_session_id);
    assert_eq!(row.binding_id, f.binding_id);
    assert!(row.binding_generation > 0);
    assert_eq!(row.device_enrollment_id, f.origin.enrollment_id);
    assert_eq!(row.origin_device_id, f.origin.device_id);
    // PostgreSQL stores microseconds; allow that much slack around the wall
    // clock readings while still proving the timestamp is server-generated.
    assert!(row.approved_at >= before - ChronoDuration::milliseconds(1));
    assert!(row.approved_at <= after + ChronoDuration::milliseconds(1));
    assert!(row.hard_expires_at > row.approved_at);
    assert!(row.revoked_at.is_none() && row.revoked_by.is_none());

    let approved = policy_approval_payload::decode(&row).unwrap();
    assert_eq!(approved.id, response.approval_id.to_string());
    assert_eq!(approved.approver, f.person_id);
    assert_eq!(approved.scope, ExceptionScope::Device(f.origin.device_id));
    assert_eq!(
        approved.rules,
        vec![host_rule("canonical-host", "allowed.example")]
    );
    assert_eq!(
        approved.approved_at.timestamp_micros(),
        row.approved_at.timestamp_micros()
    );
    assert_eq!(
        approved.expires_at.timestamp_micros(),
        row.hard_expires_at.timestamp_micros()
    );
    assert!(approved.expires_at <= f.origin.dashboard_expires_at);
    assert!(approved.expires_at - approved.approved_at <= ChronoDuration::hours(24));

    let policy = current_policy(&pool, f.hid).await;
    assert_eq!(policy.revision, 2);
    assert_eq!(policy.exceptions.len(), 1);
    assert_eq!(policy.exceptions[0].id, response.approval_id.to_string());
    assert_eq!(policy.exceptions[0], approved);
    assert_eq!(
        policy_dto::digest(&policy_dto::canonical_bytes(&policy).unwrap()),
        response.body_sha256
    );
}

#[sqlx::test]
async fn approve_denies_local_unknown_and_mismatched_cookie_origins_without_writes(pool: PgPool) {
    let f = setup(&pool, "origin-denial").await;
    let initial_revision = policy_revision(&pool, f.hid).await;
    let (other_sid, _) = oidc_session(&pool, f.actor, "second-cookie").await;
    let local_sid = local_session(&pool, f.actor, "local-cookie").await;

    let cases: Vec<(Option<i64>, &str)> = vec![
        (None, "no cookie origin"),
        (Some(i64::MAX), "unknown cookie origin"),
        (Some(local_sid), "local-only cookie origin"),
        (Some(other_sid), "cookie origin does not pin this receipt"),
    ];
    for (cookie, label) in cases {
        let result = approvals::approve(
            &pool,
            f.actor,
            cookie,
            f.hid,
            approval_body(&f.origin, initial_revision as u64, "denied-host"),
            Utc::now(),
        )
        .await;
        assert!(
            matches!(result, Err(ApiError::Forbidden(_))),
            "{label}: {result:?}"
        );
        assert_eq!(
            policy_revision(&pool, f.hid).await,
            initial_revision,
            "{label}"
        );
        assert_eq!(ledger_count(&pool, f.hid).await, 0, "{label}");
        assert!(
            current_policy(&pool, f.hid).await.exceptions.is_empty(),
            "{label}"
        );
    }
}

#[sqlx::test]
async fn revoke_tombstones_and_detaches_atomically_then_repeats_as_noop(pool: PgPool) {
    let f = setup(&pool, "revoke").await;
    let first = approve(&pool, &f, &f.origin, 1, "revoke-host").await;
    let id = first.approval_id;

    let revoked = approvals::revoke(
        &pool,
        f.actor,
        f.hid,
        id,
        dto::RevokeApprovalBody {
            expected_revision: first.revision,
        },
        Utc::now(),
    )
    .await
    .unwrap();
    assert!(revoked.policy_changed && revoked.ledger_changed);
    assert_eq!(revoked.revision, first.revision + 1);

    let row = ledger_row(&pool, f.hid, id).await.unwrap();
    let tombstone_at = row.revoked_at.expect("ledger row must be tombstoned");
    assert_eq!(row.revoked_by, Some(f.actor));
    assert!(tombstone_at >= row.approved_at);
    // Revocation never rewrites the approved payload.
    assert_eq!(
        policy_approval_payload::decode(&row).unwrap().revoked_at,
        None
    );
    assert_eq!(
        ledger_row(&pool, f.hid, id).await.unwrap().payload,
        row.payload
    );

    let policy = current_policy(&pool, f.hid).await;
    assert_eq!(policy.revision, revoked.revision);
    assert!(
        policy.exceptions.is_empty(),
        "revoke detaches the named exception"
    );

    let repeat = approvals::revoke(
        &pool,
        f.actor,
        f.hid,
        id,
        dto::RevokeApprovalBody {
            expected_revision: revoked.revision,
        },
        Utc::now(),
    )
    .await
    .unwrap();
    assert!(!repeat.policy_changed && !repeat.ledger_changed);
    assert_eq!(repeat.revision, revoked.revision);
    assert_eq!(policy_revision(&pool, f.hid).await, revoked.revision as i64);

    let again = ledger_row(&pool, f.hid, id).await.unwrap();
    assert_eq!(again.revoked_at, Some(tombstone_at));
    assert_eq!(again.revoked_by, Some(f.actor));
    assert_eq!(again.payload, row.payload);
}

#[sqlx::test]
async fn binding_revocation_invalidates_ledger_and_regrant_cannot_revive_old_id(pool: PgPool) {
    let f = setup(&pool, "binding-revoke").await;
    let first = approve(&pool, &f, &f.origin, 1, "binding-host").await;
    let old_id = first.approval_id;

    assert!(
        enroll_service::revoke_binding(&pool, f.hid, f.actor, f.binding_id)
            .await
            .unwrap()
    );
    let old_row = ledger_row(&pool, f.hid, old_id).await.unwrap();
    assert!(old_row.revoked_at.is_some());
    assert_eq!(old_row.revoked_by, Some(f.actor));

    // The saved policy still names the dead reference; every write must fail
    // until it is explicitly detached.
    let blocked = approvals::approve(
        &pool,
        f.actor,
        Some(f.origin.dashboard_session_id),
        f.hid,
        approval_body(&f.origin, first.revision, "blocked-host"),
        Utc::now(),
    )
    .await;
    assert!(matches!(blocked, Err(ApiError::Conflict(_))), "{blocked:?}");
    assert_eq!(ledger_count(&pool, f.hid).await, 1);
    assert_eq!(policy_revision(&pool, f.hid).await, first.revision as i64);

    let detached = approvals::detach(
        &pool,
        f.actor,
        f.hid,
        dto::DetachApprovalsBody {
            expected_revision: first.revision,
            approval_ids: vec![old_id],
        },
        Utc::now(),
    )
    .await
    .unwrap();
    assert!(detached.policy_changed);
    assert!(current_policy(&pool, f.hid).await.exceptions.is_empty());

    // Re-mapping reuses the binding id but bumps its generation, so a fresh
    // verified receipt under the new generation cannot revive the tombstone.
    let old_generation = {
        let mut conn = pool.acquire().await.unwrap();
        enroll_db::binding_by_id_on_conn(&mut conn, f.hid, f.binding_id)
            .await
            .unwrap()
            .unwrap()
            .generation
    };
    let new_binding = enroll_service::map_binding(&pool, f.hid, f.actor, f.person_id, f.actor)
        .await
        .unwrap();
    assert_eq!(
        new_binding, f.binding_id,
        "re-map updates the existing binding row"
    );
    let new_generation = {
        let mut conn = pool.acquire().await.unwrap();
        enroll_db::active_binding_on_conn(&mut conn, f.hid, f.actor)
            .await
            .unwrap()
            .unwrap()
            .generation
    };
    assert!(new_generation > old_generation);
    let (new_sid, new_expiry) = oidc_session(&pool, f.actor, "regranted-cookie").await;
    let new_origin = enroll_origin(
        &pool,
        f.hid,
        f.actor,
        f.person_id,
        new_binding,
        (new_sid, new_expiry),
        "regranted",
    )
    .await;
    let second = approvals::approve(
        &pool,
        f.actor,
        Some(new_origin.dashboard_session_id),
        f.hid,
        approval_body(&new_origin, detached.revision, "regranted-host"),
        Utc::now(),
    )
    .await
    .unwrap();
    assert_ne!(second.approval_id, old_id);

    let old_again = ledger_row(&pool, f.hid, old_id).await.unwrap();
    assert!(old_again.revoked_at.is_some());
    assert_eq!(old_again.id, old_id);
    assert_eq!(old_again.binding_id, f.binding_id);
    let new_row = ledger_row(&pool, f.hid, second.approval_id).await.unwrap();
    assert!(new_row.revoked_at.is_none());
    assert_eq!(new_row.binding_id, old_again.binding_id);
    assert!(new_row.binding_generation > old_again.binding_generation);
    assert_ne!(new_row.origin_session_id, old_again.origin_session_id);
    assert_eq!(ledger_count(&pool, f.hid).await, 2);
}

#[sqlx::test]
async fn enroll_grant_revocation_invalidates_ledger_and_regrant_cannot_revive_old_id(pool: PgPool) {
    let f = setup(&pool, "grant-revoke").await;
    let first = approve(&pool, &f, &f.origin, 1, "grant-host").await;
    let old_id = first.approval_id;

    assert!(
        service::revoke_grant(&pool, f.hid, f.actor, f.actor, authz::NetworkGrant::Enroll)
            .await
            .unwrap()
    );
    assert!(
        !authz::has_grant(&pool, f.actor, f.hid, authz::NetworkGrant::Enroll)
            .await
            .unwrap()
    );
    let old_row = ledger_row(&pool, f.hid, old_id).await.unwrap();
    assert!(old_row.revoked_at.is_some());
    assert_eq!(old_row.revoked_by, Some(f.actor));

    let blocked = approvals::approve(
        &pool,
        f.actor,
        Some(f.origin.dashboard_session_id),
        f.hid,
        approval_body(&f.origin, first.revision, "blocked-host"),
        Utc::now(),
    )
    .await;
    assert!(matches!(blocked, Err(ApiError::Conflict(_))), "{blocked:?}");

    let detached = approvals::detach(
        &pool,
        f.actor,
        f.hid,
        dto::DetachApprovalsBody {
            expected_revision: first.revision,
            approval_ids: vec![old_id],
        },
        Utc::now(),
    )
    .await
    .unwrap();

    // Re-grant the same actor: the original verified receipt is still live, but
    // a new approval still receives a new server-generated id.
    let mut conn = pool.acquire().await.unwrap();
    db::insert_grant_on_conn(
        &mut conn,
        f.hid,
        f.actor,
        authz::NetworkGrant::Enroll,
        f.actor,
    )
    .await
    .unwrap();
    drop(conn);
    let second = approve(&pool, &f, &f.origin, detached.revision, "regranted-host").await;
    assert_ne!(second.approval_id, old_id);
    assert!(ledger_row(&pool, f.hid, old_id)
        .await
        .unwrap()
        .revoked_at
        .is_some());
    assert!(ledger_row(&pool, f.hid, second.approval_id)
        .await
        .unwrap()
        .revoked_at
        .is_none());
}

#[sqlx::test]
async fn stale_detach_removes_only_named_refs_and_live_detach_conflicts(pool: PgPool) {
    let f = setup(&pool, "stale-detach").await;
    let (second_sid, second_expiry) = oidc_session(&pool, f.actor, "second-cookie").await;
    let second_origin = enroll_origin(
        &pool,
        f.hid,
        f.actor,
        f.person_id,
        f.binding_id,
        (second_sid, second_expiry),
        "second-device",
    )
    .await;
    let first = approve(&pool, &f, &f.origin, 1, "first-host").await;
    let second = approve(&pool, &f, &second_origin, first.revision, "second-host").await;

    // Tombstone only the first row out of band; its policy ref becomes a
    // stale reference while the second approval remains live.
    let mut conn = pool.acquire().await.unwrap();
    let changed = ledger::revoke_on_conn(&mut conn, f.hid, first.approval_id, f.actor, Utc::now())
        .await
        .unwrap();
    assert!(changed);
    drop(conn);
    assert!(ledger_row(&pool, f.hid, first.approval_id)
        .await
        .unwrap()
        .revoked_at
        .is_some());
    assert!(ledger_row(&pool, f.hid, second.approval_id)
        .await
        .unwrap()
        .revoked_at
        .is_none());

    let live_attempt = approvals::detach(
        &pool,
        f.actor,
        f.hid,
        dto::DetachApprovalsBody {
            expected_revision: second.revision,
            approval_ids: vec![second.approval_id],
        },
        Utc::now(),
    )
    .await;
    assert!(
        matches!(live_attempt, Err(ApiError::Conflict(_))),
        "{live_attempt:?}"
    );

    let detached = approvals::detach(
        &pool,
        f.actor,
        f.hid,
        dto::DetachApprovalsBody {
            expected_revision: second.revision,
            approval_ids: vec![first.approval_id],
        },
        Utc::now(),
    )
    .await
    .unwrap();
    assert_eq!(detached.detached_ids, vec![first.approval_id]);
    let policy = current_policy(&pool, f.hid).await;
    assert_eq!(policy.revision, detached.revision);
    assert_eq!(policy.exceptions.len(), 1);
    assert_eq!(policy.exceptions[0].id, second.approval_id.to_string());
    assert_eq!(
        ledger_count(&pool, f.hid).await,
        2,
        "detach never deletes ledger history"
    );

    let missing = approvals::detach(
        &pool,
        f.actor,
        f.hid,
        dto::DetachApprovalsBody {
            expected_revision: detached.revision,
            approval_ids: vec![first.approval_id],
        },
        Utc::now(),
    )
    .await;
    assert!(matches!(missing, Err(ApiError::Conflict(_))), "{missing:?}");
}

async fn wait_for_probe_lock_wait(pool: &PgPool) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE application_name = 'approval-prelock-probe' AND wait_event_type = 'Lock' AND pid <> pg_backend_pid())",
            ).fetch_one(pool).await.unwrap();
            if waiting { break; }
            tokio::task::yield_now().await;
        }
    }).await.expect("prelock probe never reached its row lock");
}

#[sqlx::test]
async fn reverse_order_origin_plan_locks_lower_cookie_before_higher(pool: PgPool) {
    let f = setup(&pool, "prelock").await;
    let (higher_sid, higher_expiry) = oidc_session(&pool, f.actor, "higher-cookie").await;
    let higher_origin = enroll_origin(
        &pool,
        f.hid,
        f.actor,
        f.person_id,
        f.binding_id,
        (higher_sid, higher_expiry),
        "higher-device",
    )
    .await;
    assert!(
        f.origin.dashboard_session_id < higher_sid,
        "fixture cookies must be strictly ascending"
    );
    let first = approve(&pool, &f, &f.origin, 1, "lower-host").await;
    let second = approve(&pool, &f, &higher_origin, first.revision, "higher-host").await;
    assert_eq!(ledger_count(&pool, f.hid).await, 2);
    let policy = current_policy(&pool, f.hid).await;
    assert_eq!(policy.exceptions.len(), 2);
    assert_eq!(second.revision, first.revision + 1);

    // An unrelated transaction holds the LOWER cookie with NOWAIT. The plan is
    // deliberately given the HIGHER cookie as its extra origin; it must still
    // sort ledger origins by id and wait on the lower one first.
    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM dashboard_sessions WHERE id = $1 FOR UPDATE NOWAIT")
        .bind(f.origin.dashboard_session_id)
        .execute(&mut *blocker)
        .await
        .unwrap();

    let mut probe = pool.begin().await.unwrap();
    db::lock_household(&mut probe, f.hid).await.unwrap();
    sqlx::query("SET LOCAL application_name = 'approval-prelock-probe'")
        .execute(&mut *probe)
        .await
        .unwrap();
    let (send, recv) = oneshot::channel::<bool>();
    let hid = f.hid;
    let actor = f.actor;
    let now = Utc::now();
    let handle = tokio::spawn(async move {
        let policies = [&policy];
        let result = approvals::lock_transaction_origins_on_conn(
            &mut probe,
            hid,
            &policies,
            Some((higher_sid, actor)),
            now,
        )
        .await;
        let _ = send.send(result.is_ok());
    });

    wait_for_probe_lock_wait(&pool).await;

    // If the plan had locked the higher cookie before the lower one, this
    // NOWAIT acquisition would fail with lock_not_available. Ascending order
    // leaves the higher cookie free, so this is a deterministic discriminator
    // with no sleeps.
    let mut third = pool.begin().await.unwrap();
    let higher_probe =
        sqlx::query("SELECT id FROM dashboard_sessions WHERE id = $1 FOR UPDATE NOWAIT")
            .bind(higher_sid)
            .execute(&mut *third)
            .await;
    assert!(
        higher_probe.is_ok(),
        "higher cookie was locked before lower cookie: {higher_probe:?}"
    );
    third.rollback().await.unwrap();

    blocker.rollback().await.unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(5), recv)
            .await
            .unwrap()
            .unwrap(),
        "prelock must succeed once the lower origin is released"
    );
    handle.await.unwrap();
    assert_eq!(
        ledger_count(&pool, f.hid).await,
        2,
        "prelock writes nothing"
    );
    assert_eq!(current_policy(&pool, f.hid).await.revision, second.revision);
}

#[sqlx::test]
async fn approval_origin_plan_rejects_autocommit_even_with_no_exception_refs(pool: PgPool) {
    let f = setup(&pool, "autocommit-plan").await;
    let mut conn = pool.acquire().await.unwrap();
    let result = approvals::TransactionOriginPlan::new(&mut conn, f.hid, None).await;
    assert!(matches!(result, Err(ApiError::Conflict(_))));
}

#[sqlx::test]
async fn approval_origin_token_cannot_authorize_a_different_transaction(pool: PgPool) {
    let f = setup(&pool, "transaction-token").await;
    let policy = current_policy(&pool, f.hid).await;
    let mut first = pool.begin().await.unwrap();
    db::lock_household(&mut first, f.hid).await.unwrap();
    let locks = approvals::lock_transaction_origins_on_conn(
        &mut first,
        f.hid,
        &[&policy],
        None,
        Utc::now(),
    )
    .await
    .unwrap();
    first.commit().await.unwrap();
    let mut second = pool.begin().await.unwrap();
    db::lock_household(&mut second, f.hid).await.unwrap();
    let result =
        approvals::validate_references_on_conn(&mut second, &policy, &locks, Utc::now()).await;
    match result {
        Err(ApiError::Conflict(message)) => assert!(message.contains("different transaction")),
        other => panic!("cross-transaction token unexpectedly accepted: {other:?}"),
    }
    second.rollback().await.unwrap();
}
