//! Source-only, cross-consumer regressions for account lifecycle invalidation
//! of an already-delivered protected policy.
//!
//! This file is authored against the parent's validated V8 sources. It makes NO
//! production change, mounts NO route or public guard, adds NO dependency and
//! writes NO fixture authority by hand. The integrating parent wires
//! `#[cfg(test)] mod policy_delivery_account_invalidation_tests;` in
//! `network/mod.rs`.
//!
//! This composes account lifecycle operations with the existing protected
//! delivery HTTP boundary, beyond the direct service regressions:
//!   * the REAL account lifecycle services `create_user_as_admin`, `delete_user`
//!     and `set_role` (they revoke approvals, proxy credentials, evidence,
//!     verified sessions and dashboard sessions), followed by
//!   * the REAL bearer worker HTTP read of the still-pinned protected revision,
//!     and the REAL admin HTTP history/diff/desired reads through a separately
//!     issued surviving admin session.
//!
//! Authority setup stays on maintained entry points: a second platform admin is
//! created by the maintained admin service, its household `network_admin` grant
//! is set over the mounted admin HTTP route, and its cookie is issued by the
//! trusted session constructor (test-only, NOT a password/OIDC crypto proof).
//! The initial revision-1 fixture remains an INTERNAL structural SOURCE FIXTURE,
//! explicitly NOT a public publication. Real OIDC provisioning/session helpers
//! used in the final regression are trusted lifecycle constructors, explicitly
//! NOT callback token/nonce crypto proof.
//!
//! Honest scope: a scoped gateway worker credential is NOT a dashboard session
//! and this account lifecycle does not revoke `network_gateway_credentials`.
//! The refused read is therefore an invalid-approval (409) denial, and the
//! tests assert that concrete source category rather than claiming a 401.
//! Every SQL statement below is a static literal.

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::policy_delivery_tests::{
    approve, desired_revision, fixture, pin, read, stored, used_at, Fixture, Http,
};
use crate::auth::secrets;
use crate::auth::users::db::sessions;
use crate::auth::users::service as users_service;

/// Concrete category from `policy_approvals_service::unavailable()`:
/// `ApiError::conflict("policy approval is unavailable; explicitly detach
/// unusable references")`. The worker read maps that to HTTP 409.
const UNAVAILABLE_APPROVAL: &str = "policy approval is unavailable";

// ─── Maintained-setup helpers ─────────────────────────────────────────────────

struct Survivor {
    id: Uuid,
    http: Http,
}

/// Create a legitimate second platform/household admin BEFORE any delete or
/// demotion, so the last-admin and network-admin-orphan invariants are met by
/// real authority rather than by patched rows.
async fn surviving_admin(f: &Fixture, label: &str) -> Survivor {
    let id = users_service::create_user_as_admin(
        &f.pool,
        f.actor,
        &format!("survivor-{label}"),
        "survivor-password-123",
        "admin",
        "Surviving Admin",
    )
    .await
    .unwrap();

    let (status, body) = f
        .http
        .post(
            &format!("/api/network/households/{}/grants", f.hid),
            json!({ "user_id": id, "grant": "network_admin" }),
        )
        .await;
    assert_eq!(status, 200, "admin HTTP grant failed: {body}");

    // Trusted test-only session constructor, NOT a real login or crypto proof.
    // It issues an independent cookie for the already-authorised survivor.
    let token = format!("survivor-token-{label}-{}", Uuid::new_v4());
    let csrf = format!("survivor-csrf-{label}");
    let hash = secrets::sha256_hex_bytes(token.as_bytes());
    sessions::dashboard_session_create(
        &f.pool,
        &hash,
        id,
        Utc::now() + ChronoDuration::hours(24),
        None,
        &csrf,
    )
    .await
    .unwrap();

    Survivor {
        id,
        http: f.http.with_session(token, csrf),
    }
}

// ─── Read-only inspection helpers (static SQL) ────────────────────────────────

fn history_path(hid: Uuid, revision: u64) -> String {
    format!("/api/network/households/{hid}/policies/{revision}")
}

fn diff_path(hid: Uuid, from: u64, to: u64) -> String {
    format!("/api/network/households/{hid}/policies/diff?from_revision={from}&to_revision={to}")
}

fn desired_path(hid: Uuid, gid: Uuid) -> String {
    format!("/api/network/households/{hid}/gateways/{gid}/desired-policy")
}

fn sha(bytes: &[u8]) -> String {
    secrets::sha256_hex_bytes(bytes)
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

async fn ledger_count(pool: &PgPool, hid: Uuid) -> i64 {
    sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*)::bigint FROM network_policy_approvals WHERE household_id = $1",
    )
    .bind(hid)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Immutable approval origin/metadata. The lifecycle may only add the
/// revoked_at/revoked_by tombstone; every field here must round-trip exactly.
#[derive(Debug, PartialEq, Eq)]
struct ApprovalCore {
    household_id: Uuid,
    id: Uuid,
    payload: Vec<u8>,
    payload_sha256: String,
    approver_person_id: Uuid,
    actor_dashboard_user_id: Uuid,
    dashboard_session_id: i64,
    origin_session_id: Uuid,
    binding_id: Uuid,
    binding_generation: i64,
    device_enrollment_id: Uuid,
    origin_device_id: Uuid,
    approved_at: DateTime<Utc>,
    hard_expires_at: DateTime<Utc>,
}

async fn approval_core(pool: &PgPool, hid: Uuid, id: Uuid) -> ApprovalCore {
    let row = sqlx::query(
        "SELECT household_id, id, payload, payload_sha256, approver_person_id, \
                actor_dashboard_user_id, dashboard_session_id, origin_session_id, \
                binding_id, binding_generation, device_enrollment_id, origin_device_id, \
                approved_at, hard_expires_at \
         FROM network_policy_approvals WHERE household_id = $1 AND id = $2",
    )
    .bind(hid)
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap();
    ApprovalCore {
        household_id: row.get("household_id"),
        id: row.get("id"),
        payload: row.get("payload"),
        payload_sha256: row.get("payload_sha256"),
        approver_person_id: row.get("approver_person_id"),
        actor_dashboard_user_id: row.get("actor_dashboard_user_id"),
        dashboard_session_id: row.get("dashboard_session_id"),
        origin_session_id: row.get("origin_session_id"),
        binding_id: row.get("binding_id"),
        binding_generation: row.get("binding_generation"),
        device_enrollment_id: row.get("device_enrollment_id"),
        origin_device_id: row.get("origin_device_id"),
        approved_at: row.get("approved_at"),
        hard_expires_at: row.get("hard_expires_at"),
    }
}

async fn approval_tombstone(
    pool: &PgPool,
    hid: Uuid,
    id: Uuid,
) -> (Option<DateTime<Utc>>, Option<Uuid>) {
    let row = sqlx::query(
        "SELECT revoked_at, revoked_by FROM network_policy_approvals \
         WHERE household_id = $1 AND id = $2",
    )
    .bind(hid)
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap();
    (row.get("revoked_at"), row.get("revoked_by"))
}

async fn dashboard_user_exists(pool: &PgPool, id: Uuid) -> bool {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM dashboard_users WHERE id = $1)")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn dashboard_session_exists(pool: &PgPool, id: i64) -> bool {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM dashboard_sessions WHERE id = $1)")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn gateway_credential_revoked(pool: &PgPool, id: Uuid) -> bool {
    sqlx::query_scalar::<_, Option<DateTime<Utc>>>(
        "SELECT revoked_at FROM network_gateway_credentials WHERE id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
    .is_some()
}

fn assert_invalid_approval(status: u16, body: &Value) {
    assert_eq!(
        status, 409,
        "an invalidated protected approval must fail delivery: {body}"
    );
    let message = body["error"].as_str().unwrap_or_default();
    assert!(
        message.contains(UNAVAILABLE_APPROVAL),
        "expected the concrete invalid-approval source category, got {message:?}"
    );
}

/// Positive composition shared by all regressions: protected source revision
/// 1 (INTERNAL source fixture, NOT a public publication) -> real approval
/// service revision 2 -> explicit admin pin -> real bearer read of the whole
/// typed policy. No positive origin row is seeded by hand.
async fn positive_delivery(f: &Fixture) -> super::policy_approvals_dto::ApprovalChangeResponse {
    let change = approve(f, 3600, 1).await;
    assert_eq!(change.status, "saved");
    assert_eq!(change.revision, 2);
    assert_eq!(pin(f, 2).await.0, 200);
    let (status, _) = read(f).await;
    assert_eq!(status, 200, "precondition positive worker delivery");
    assert!(used_at(f).await.is_some());
    change
}

// ─── Regressions ──────────────────────────────────────────────────────────────

#[sqlx::test]
async fn account_delete_service_leaves_old_protected_pin_refused_and_history_intact(pool: PgPool) {
    let f = fixture(&pool, "invalidate-delete").await;
    let change = positive_delivery(&f).await;

    // The fixture actor owns the approval, the OIDC origin and the publish
    // attribution. Revision 1 is the INTERNAL source fixture, NOT a public
    // publication; the public guard is asserted closed inside `fixture`.
    let approval_id = change.approval_id;
    let saved = stored(&f, 2).await;
    let core_before = approval_core(&f.pool, f.hid, approval_id).await;
    let used_before = used_at(&f).await;

    let survivor = surviving_admin(&f, "delete").await;
    let summary = users_service::delete_user(&f.pool, survivor.id, f.actor)
        .await
        .unwrap();
    assert!(
        summary.approvals_revoked >= 1,
        "account lifecycle must revoke the approval"
    );
    assert!(
        summary.sessions_revoked >= 1,
        "account lifecycle must revoke dashboard sessions"
    );

    // Real service effects, inspected with static SQL.
    assert!(!dashboard_user_exists(&f.pool, f.actor).await);
    assert!(!dashboard_session_exists(&f.pool, f.dashboard_session_id).await);
    let tombstone = approval_tombstone(&f.pool, f.hid, approval_id).await;
    assert!(tombstone.0.is_some());
    assert_eq!(tombstone.1, Some(survivor.id));
    assert_eq!(
        approval_core(&f.pool, f.hid, approval_id).await,
        core_before,
        "delete writes only the tombstone; old approval metadata is not rewritten"
    );
    assert_eq!(ledger_count(&f.pool, f.hid).await, 1);

    // Honest credential claim: a scoped gateway worker bearer is not a
    // dashboard origin. This lifecycle does not revoke it; the denial below is
    // an invalid approval, never a revoked bearer (401).
    assert!(
        !gateway_credential_revoked(&f.pool, f.credential_id).await,
        "assert the real 409 category, not a false 401 claim"
    );

    // No manual pin replacement: the old desired revision survives untouched.
    assert_eq!(desired_revision(&f).await, 2);
    let (status, body) = survivor.http.get(&desired_path(f.hid, f.gid)).await;
    assert_eq!(status, 200, "surviving admin must read the pin: {body}");
    assert_eq!(body["desired"]["revision"], json!(2));

    let (status, body) = read(&f).await;
    assert_invalid_approval(status, &body);
    assert_eq!(
        used_at(&f).await,
        used_before,
        "failed delivery must not touch last_used_at"
    );
    assert_eq!(desired_revision(&f).await, 2, "pins never auto-apply");

    // History, body and digest stay inspectable through the surviving session.
    let (status, body) = survivor.http.get(&history_path(f.hid, 2)).await;
    assert_eq!(status, 200, "history must survive account deletion: {body}");
    assert_eq!(body["policy"]["revision"], json!(2));
    assert_eq!(
        body["policy"]["body_sha256"].as_str().unwrap(),
        change.body_sha256.as_str()
    );
    let exceptions = body["policy"]["policy"]["exceptions"].as_array().unwrap();
    assert_eq!(exceptions.len(), 1);
    assert_eq!(exceptions[0]["id"], approval_id.to_string());
    assert_eq!(exceptions[0]["approver"], f.person_id.to_string());
    assert_eq!(
        sha(&policy_body_bytes(&f.pool, f.hid, 2).await),
        change.body_sha256,
        "historical body bytes and digest survive unchanged"
    );
    assert_eq!(stored(&f, 2).await, saved);

    let (status, body) = survivor.http.get(&diff_path(f.hid, 1, 2)).await;
    assert_eq!(status, 200, "diff must survive account deletion: {body}");
    assert_eq!(body["diff"]["from"]["revision"], json!(1));
    assert_eq!(body["diff"]["to"]["revision"], json!(2));
}

#[sqlx::test]
async fn role_invalidation_service_leaves_old_protected_pin_refused_and_history_intact(
    pool: PgPool,
) {
    let f = fixture(&pool, "invalidate-role").await;
    let change = positive_delivery(&f).await;
    let approval_id = change.approval_id;

    let saved = stored(&f, 2).await;
    let core_before = approval_core(&f.pool, f.hid, approval_id).await;
    let used_before = used_at(&f).await;

    let survivor = surviving_admin(&f, "role").await;
    // Demote through the maintained role service. A second admin already
    // exists, so the last-admin invariant is satisfied by real authority.
    let summary = users_service::set_role(&f.pool, survivor.id, f.actor, "viewer")
        .await
        .unwrap();
    assert!(summary.approvals_revoked >= 1);
    assert!(summary.sessions_revoked >= 1);

    let role: String = sqlx::query_scalar("SELECT role FROM dashboard_users WHERE id = $1")
        .bind(f.actor)
        .fetch_one(&f.pool)
        .await
        .unwrap();
    assert_eq!(role, "viewer");
    assert!(dashboard_user_exists(&f.pool, f.actor).await);
    assert!(!dashboard_session_exists(&f.pool, f.dashboard_session_id).await);
    let tombstone = approval_tombstone(&f.pool, f.hid, approval_id).await;
    assert!(tombstone.0.is_some());
    assert_eq!(tombstone.1, Some(survivor.id));
    assert_eq!(
        approval_core(&f.pool, f.hid, approval_id).await,
        core_before
    );
    assert_eq!(ledger_count(&f.pool, f.hid).await, 1);
    assert!(!gateway_credential_revoked(&f.pool, f.credential_id).await);

    assert_eq!(desired_revision(&f).await, 2);
    let (status, body) = survivor.http.get(&desired_path(f.hid, f.gid)).await;
    assert_eq!(status, 200, "surviving admin must read the pin: {body}");
    assert_eq!(body["desired"]["revision"], json!(2));

    let (status, body) = read(&f).await;
    assert_invalid_approval(status, &body);
    assert_eq!(used_at(&f).await, used_before);
    assert_eq!(
        desired_revision(&f).await,
        2,
        "demotion never rewrites a pin"
    );

    let (status, body) = survivor.http.get(&history_path(f.hid, 2)).await;
    assert_eq!(
        status, 200,
        "history must survive role invalidation: {body}"
    );
    assert_eq!(
        body["policy"]["body_sha256"].as_str().unwrap(),
        change.body_sha256.as_str()
    );
    assert_eq!(
        body["policy"]["policy"]["exceptions"][0]["id"],
        approval_id.to_string()
    );
    assert_eq!(stored(&f, 2).await, saved);

    let (status, body) = survivor.http.get(&diff_path(f.hid, 1, 2)).await;
    assert_eq!(status, 200, "diff must survive role invalidation: {body}");
    assert_eq!(body["diff"]["from"]["revision"], json!(1));
    assert_eq!(body["diff"]["to"]["revision"], json!(2));
}

#[sqlx::test]
async fn new_oidc_account_gets_new_uuid_and_real_issue_consume_cannot_revive_old_pin(pool: PgPool) {
    let label = "invalidate-oidc";
    let f = fixture(&pool, label).await;
    let change = positive_delivery(&f).await;
    let approval_id = change.approval_id;

    let issuer = "https://oidc.fixture.invalid/";
    let subject = format!("delivery-subject-{label}-{}", f.actor);
    let core_before = approval_core(&f.pool, f.hid, approval_id).await;
    let used_before = used_at(&f).await;

    // Link the fixture's OIDC label to the real actor through the maintained
    // identity-link helper (the one the admin API calls). This is NOT callback
    // crypto proof; it only makes the account-revival check meaningful.
    crate::auth::users::db::identities::dashboard_identity_link(&f.pool, issuer, &subject, f.actor)
        .await
        .unwrap();
    assert_eq!(
        users_service::provision_oidc_user(
            &f.pool,
            issuer,
            &subject,
            "same-oidc-login",
            "oidc-password-123",
            "admin",
            None,
            None,
            None,
        )
        .await
        .unwrap(),
        f.actor,
        "an existing OIDC login resolves to the same account before deletion"
    );

    let survivor = surviving_admin(&f, "oidc").await;
    users_service::delete_user(&f.pool, survivor.id, f.actor)
        .await
        .unwrap();

    // Maintained auth lifecycle provisioning, explicitly NOT a verified
    // callback. The old identity row was cascade-removed, so the same issuer +
    // subject must map to a NEW UUID, never to the deleted actor.
    let new_user = users_service::provision_oidc_user(
        &f.pool,
        issuer,
        &subject,
        "reborn-oidc-user",
        "reborn-password-123",
        "viewer",
        Some("reborn"),
        Some("reborn@oidc.fixture.invalid"),
        Some("Reborn"),
    )
    .await
    .unwrap();
    assert_ne!(new_user, f.actor, "a new OIDC account gets a NEW UUID");
    assert!(!dashboard_user_exists(&f.pool, f.actor).await);

    // Trusted test-only OIDC session constructor for the NEW account; NOT
    // token/nonce crypto proof. Real issue/consume below binds to this session.
    let token = format!("reborn-token-{label}-{}", Uuid::new_v4());
    let csrf = format!("reborn-csrf-{label}");
    let hash = secrets::sha256_hex_bytes(token.as_bytes());
    sessions::dashboard_oidc_session_create(
        &f.pool,
        &hash,
        new_user,
        Utc::now() + ChronoDuration::hours(24),
        None,
        &csrf,
        issuer,
        &subject,
    )
    .await
    .unwrap();
    let new_session_id = sqlx::query_scalar::<_, i64>(
        "SELECT id FROM dashboard_sessions WHERE token_sha256_hex = $1",
    )
    .bind(&hash)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_ne!(new_session_id, f.dashboard_session_id);

    // Real authority for enrollment: admin HTTP grant, maintained binding and
    // device services. No origin or approval row is patched by hand.
    let (status, body) = survivor
        .http
        .post(
            &format!("/api/network/households/{}/grants", f.hid),
            json!({ "user_id": new_user, "grant": "network_enroll" }),
        )
        .await;
    assert_eq!(
        status, 200,
        "enroll grant for the new account failed: {body}"
    );
    let person = super::db::insert_person(&f.pool, f.hid, "reborn-person", None, false)
        .await
        .unwrap();
    super::enroll_service::map_binding(&f.pool, f.hid, survivor.id, person, new_user)
        .await
        .unwrap();
    let device = super::enroll_service::self_register_device(
        &f.pool,
        f.hid,
        new_user,
        "reborn-device",
        "computer",
        false,
    )
    .await
    .unwrap();
    let issued = super::enroll_service::issue_grant(
        &f.pool,
        f.hid,
        new_user,
        Some(new_session_id),
        device,
        super::enroll_auth::PURPOSE_PROXY_SETUP,
        super::enroll_auth::MAX_GRANT_SECS,
    )
    .await
    .unwrap();
    let receipt = super::enroll_service::consume_grant(
        &f.pool,
        f.hid,
        new_user,
        Some(new_session_id),
        issued.grant_id,
        issued.secret,
        super::enroll_auth::PURPOSE_PROXY_SETUP,
        device,
    )
    .await
    .unwrap();
    assert_ne!(
        receipt.session_id, f.origin_session_id,
        "a fresh real origin is a new UUID, not the deleted origin"
    );

    // Nothing about the new account revives the old approval, origin or read.
    assert!(!dashboard_session_exists(&f.pool, f.dashboard_session_id).await);
    assert_eq!(
        approval_core(&f.pool, f.hid, approval_id).await,
        core_before
    );
    let tombstone = approval_tombstone(&f.pool, f.hid, approval_id).await;
    assert!(tombstone.0.is_some());
    let approvals_for_new: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM network_policy_approvals \
         WHERE household_id = $1 AND actor_dashboard_user_id = $2",
    )
    .bind(f.hid)
    .bind(new_user)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(
        approvals_for_new, 0,
        "no approval is revived for the new UUID"
    );

    let (status, body) = survivor.http.get(&desired_path(f.hid, f.gid)).await;
    assert_eq!(
        status, 200,
        "surviving admin must still read the pin: {body}"
    );
    assert_eq!(body["desired"]["revision"], json!(2));
    let (status, body) = read(&f).await;
    assert_invalid_approval(status, &body);
    assert_eq!(used_at(&f).await, used_before);
    assert_eq!(
        desired_revision(&f).await,
        2,
        "the old pin is never auto-applied"
    );

    let (status, body) = survivor.http.get(&history_path(f.hid, 2)).await;
    assert_eq!(
        status, 200,
        "history stays readable after OIDC re-provision: {body}"
    );
    assert_eq!(
        body["policy"]["policy"]["exceptions"][0]["id"],
        approval_id.to_string()
    );
}
