//! Actual-HTTP SQLx regressions for the authenticated policy approval surface.
//!
//! SOURCE ONLY. This file is authored against the integrating parent's wired
//! tree: the lead mounts the candidate approval / managed-disable handlers and
//! narrows authenticated publication to the transaction-bound path, while the
//! pure `build_policy` structural guards stay closed. No production code, route,
//! dependency or helper export is changed here. The parent wires
//! `#[cfg(test)] mod policy_approval_http_tests;` in `network/mod.rs`.
//!
//! Every positive starts from `policy_delivery_tests::public_fixture`, whose
//! ordinary revision 1 is saved by the real admin HTTP endpoint. The origin is
//! still a real receipt minted by `issue_grant` + `consume_grant` under the
//! trusted OIDC constructor; no positive origin pin is seeded by hand and the
//! callback crypto boundary is not exercised here. All assertions go through
//! the real router (cookie + CSRF + extractor + handler + locked service) and
//! static, bounded SQL inspection (plus an explicit expiry-shortening negative
//! fixture; no positive origin pin or expiry extension is written). This file deliberately does not repeat the
//! service/storage/wire-contract coverage: it targets the public handler,
//! authentication, body extraction and CAS boundary.

use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::policy_delivery_tests::{
    desired_revision, pin, public_fixture, read, stored, used_at, Fixture,
};
use super::{
    authz, db, enroll_service, policy_approval_payload, policy_approvals_db as ledger, policy_db,
    policy_dto, service,
};

// ─── Path / body builders ─────────────────────────────────────────────────────

fn approve_path(f: &Fixture) -> String {
    format!("/api/network/households/{}/policies/approvals", f.hid)
}

fn revoke_path(f: &Fixture, approval_id: Uuid) -> String {
    format!(
        "/api/network/households/{}/policies/approvals/{}/revoke",
        f.hid, approval_id
    )
}

fn detach_path(f: &Fixture) -> String {
    format!(
        "/api/network/households/{}/policies/approvals/detach",
        f.hid
    )
}

fn publish_path(f: &Fixture) -> String {
    format!("/api/network/households/{}/policies", f.hid)
}

fn rollback_path(f: &Fixture) -> String {
    format!("/api/network/households/{}/policies/rollback", f.hid)
}

fn disable_path(f: &Fixture) -> String {
    format!(
        "/api/network/households/{}/policies/disable-device-profiles",
        f.hid
    )
}

/// One bounded, well-typed allow rule. `HostExact` with a canonical domain is
/// accepted by both the pure validator and the structural reconstruction.
fn rule_value(id: &str) -> Value {
    json!({
        "id": id,
        "effect": "allow",
        "matcher": {"host_exact": "allowed.http.fixture.invalid"},
        "schedule": null,
        "reason": "http approval"
    })
}

/// Exact `ApproveExceptionBody` wire shape; only the origin id, revision,
/// duration and rule id vary. The scope subject is the real household device.
fn approve_body(
    f: &Fixture,
    origin: Uuid,
    expected_revision: u64,
    duration_secs: u64,
    rule_id: &str,
) -> Value {
    json!({
        "origin_session_id": origin,
        "scope": {"device": f.device_id},
        "rules": [rule_value(rule_id)],
        "duration_secs": duration_secs,
        "expected_revision": expected_revision
    })
}

/// Exact `PolicyDraft` wire shape. `exceptions` is supplied by the caller so
/// the mint/edit/drop/reorder boundary can be exercised; `managed` adds an
/// explicit `DeviceProfileAssignments` over the real household device.
fn publish_body(
    f: &Fixture,
    expected_revision: Option<u64>,
    managed: bool,
    exceptions: Value,
) -> Value {
    let mut body = json!({
        "baseline": [],
        "device_profiles": {"restricted": []},
        "person_rules": {},
        "exceptions": exceptions,
        "default_effect": "deny",
        "timezone": "Australia/Sydney",
        "stale_after_secs": 3600,
        "event_retention_secs": 86400
    });
    if let Some(revision) = expected_revision {
        body["expected_revision"] = json!(revision);
    }
    if managed {
        let by_device =
            std::collections::BTreeMap::from([(f.device_id.to_string(), "restricted".to_string())]);
        body["device_profile_assignments"] = json!({
            "by_device": by_device,
            "fallback_profile": "restricted"
        });
    }
    body
}

// ─── Read-only state helpers (static SQL only) ───────────────────────────────

/// (head revision, exact head bytes, ledger row count, desired pin, credential
/// last-used, audit count). These are the selected durable surfaces checked
/// after rejected HTTP requests; fixture authority mutations are separate.
type State = (i64, Vec<u8>, i64, u64, Option<DateTime<Utc>>, i64);

async fn state(f: &Fixture) -> State {
    let mut conn = f.pool.acquire().await.unwrap();
    let revision = policy_db::current_revision_on_conn(&mut *conn, f.hid)
        .await
        .unwrap();
    let (bytes, _, _, _) = policy_db::policy_body_on_conn(&mut *conn, f.hid, revision)
        .await
        .unwrap()
        .unwrap();
    let ledger_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM network_policy_approvals WHERE household_id = $1",
    )
    .bind(f.hid)
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    let audit_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::bigint FROM network_audit WHERE household_id = $1")
            .bind(f.hid)
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    drop(conn);
    (
        revision,
        bytes,
        ledger_count,
        desired_revision(f).await,
        used_at(f).await,
        audit_count,
    )
}

fn assert_state_unchanged(before: &State, after: &State, label: &str) {
    assert_eq!(after.0, before.0, "{label}: head revision changed");
    assert_eq!(after.1, before.1, "{label}: stored policy body changed");
    assert_eq!(after.2, before.2, "{label}: approval ledger changed");
    assert_eq!(after.3, before.3, "{label}: desired pin changed");
    assert_eq!(after.4, before.4, "{label}: credential usage changed");
    assert_eq!(after.5, before.5, "{label}: audit rows changed");
}

/// `fetch_on_conn` takes `FOR UPDATE`, so read it in a short transaction.
async fn ledger_row(f: &Fixture, id: Uuid) -> Option<ledger::ApprovalRow> {
    let mut tx = f.pool.begin().await.unwrap();
    let row = ledger::fetch_on_conn(&mut tx, f.hid, id).await.unwrap();
    tx.commit().await.unwrap();
    row
}

async fn http_approve(f: &Fixture, expected_revision: u64, rule_id: &str) -> (u16, Value) {
    f.http
        .post(
            &approve_path(f),
            approve_body(f, f.origin_session_id, expected_revision, 3600, rule_id),
        )
        .await
}

/// Insert a separate dashboard actor with a trusted OIDC cookie, returning the
/// cookie value and CSRF token for `Http::with_session`.
async fn other_oidc_client(pool: &PgPool, label: &str) -> (Uuid, String, String) {
    let actor: Uuid = sqlx::query_scalar(
        "INSERT INTO dashboard_users (username, password_hash, role) VALUES ($1, 'http-test-hash', 'admin') RETURNING id",
    )
    .bind(format!("http-neg-{label}"))
    .fetch_one(pool)
    .await
    .unwrap();
    let token = format!("http-neg-tok-{label}-{}", Uuid::new_v4());
    let csrf = format!("http-neg-csrf-{label}");
    let hash = crate::auth::secrets::sha256_hex_bytes(token.as_bytes());
    crate::auth::users::db::sessions::dashboard_oidc_session_create(
        pool,
        &hash,
        actor,
        Utc::now() + ChronoDuration::hours(1),
        None,
        &csrf,
        "https://oidc.fixture.invalid/",
        &format!("http-neg-subject-{label}-{actor}"),
    )
    .await
    .unwrap();
    (actor, token, csrf)
}

// ─── Positive: actual HTTP approve, explicit pin, real worker read ───────────

#[sqlx::test]
async fn http_approve_writes_server_owned_exception_then_explicit_pin_and_read(pool: PgPool) {
    let f = public_fixture(&pool, "http-approve-happy").await;
    assert_eq!(desired_revision(&f).await, 0);

    let (status, body) = http_approve(&f, 1, "http-happy-allow").await;
    assert_eq!(status, 200, "approve failed: {body}");
    assert_eq!(body["revision"], 2);
    assert_eq!(body["status"], "saved");
    assert_eq!(body["policy_changed"], true);
    assert_eq!(body["ledger_changed"], true);
    let id = Uuid::parse_str(body["approval_id"].as_str().unwrap()).unwrap();
    assert!(!id.is_nil());

    // Source revision is untouched; the new revision carries one server-owned
    // exception whose payload is exactly the immutable ledger row.
    let rev1 = stored(&f, 1).await;
    let rev2 = stored(&f, 2).await;
    assert!(rev1.exceptions.is_empty());
    assert_eq!(rev2.exceptions.len(), 1);
    let exception = &rev2.exceptions[0];
    assert_eq!(exception.id, id.to_string());
    assert_eq!(exception.approver, f.person_id);
    assert!(exception.expires_at > exception.approved_at);
    assert!(exception.revoked_at.is_none());

    let row = ledger_row(&f, id).await.expect("approval ledger row");
    assert_eq!(&policy_approval_payload::decode(&row).unwrap(), exception);
    assert_eq!(row.payload_sha256, policy_dto::digest(&row.payload));

    // A pin is explicit: none before, exact read after.
    assert_eq!(pin(&f, 2).await.0, 200);
    assert_eq!(desired_revision(&f).await, 2);
    let (status, read_body) = read(&f).await;
    assert_eq!(status, 200, "worker read failed: {read_body}");
    assert_eq!(read_body["revision"], 2);
    assert_eq!(
        read_body["policy"]["exceptions"].as_array().unwrap().len(),
        1
    );
    assert!(used_at(&f).await.is_some(), "worker read must mark usage");
}

// ─── Generic publication cannot touch the approval list ──────────────────────

#[sqlx::test]
async fn http_publish_cannot_mint_edit_or_drop_approvals_and_pure_builder_is_closed(pool: PgPool) {
    let f = public_fixture(&pool, "http-publish-mutations").await;
    let (status, approved) = http_approve(&f, 1, "http-mutate-allow").await;
    assert_eq!(status, 200, "{approved}");
    let before = state(&f).await;
    let exact = serde_json::to_value(&stored(&f, 2).await.exceptions[0]).unwrap();

    // The pure structural guard stays closed even for an exactly typed payload.
    let draft: policy_dto::PolicyDraft =
        serde_json::from_value(publish_body(&f, None, false, json!([exact.clone()]))).unwrap();
    assert!(policy_dto::build_policy(draft, f.hid, 1, Utc::now()).is_err());

    let mut minted = exact.clone();
    minted["id"] = json!(Uuid::new_v4().to_string());
    let mut edited = exact.clone();
    edited["rules"][0]["id"] = json!("http-mutate-edited-rule");

    for (label, exceptions) in [
        ("mint", json!([exact.clone(), minted])),
        ("edit", json!([edited])),
        ("drop", json!([])),
    ] {
        let (status, body) = f
            .http
            .post(
                &publish_path(&f),
                publish_body(&f, Some(2), false, exceptions),
            )
            .await;
        assert_eq!(status, 409, "{label}: {body}");
        assert_state_unchanged(&before, &state(&f).await, label);
    }

    // Control: carrying the exact current approval is allowed and changes no
    // approval state; the boundary is exactness, not a blanket refusal.
    let (status, body) = f
        .http
        .post(
            &publish_path(&f),
            publish_body(&f, Some(2), false, json!([exact])),
        )
        .await;
    assert_eq!(status, 200, "exact carry failed: {body}");
    assert_eq!(body["revision"], 3);
    assert_eq!(stored(&f, 3).await.exceptions.len(), 1);
}

#[sqlx::test]
async fn http_publish_cannot_reorder_two_approvals(pool: PgPool) {
    let f = public_fixture(&pool, "http-publish-reorder").await;
    assert_eq!(http_approve(&f, 1, "http-reorder-a").await.0, 200);
    assert_eq!(http_approve(&f, 2, "http-reorder-b").await.0, 200);
    let before = state(&f).await;
    let current = stored(&f, 3).await;
    let exceptions = &current.exceptions;
    assert_eq!(exceptions.len(), 2);
    let first = serde_json::to_value(&exceptions[0]).unwrap();
    let second = serde_json::to_value(&exceptions[1]).unwrap();

    let (status, body) = f
        .http
        .post(
            &publish_path(&f),
            publish_body(&f, Some(3), false, json!([second, first])),
        )
        .await;
    assert_eq!(status, 409, "reorder must conflict: {body}");
    assert_state_unchanged(&before, &state(&f).await, "reorder");
}

#[sqlx::test]
async fn http_initial_publish_cannot_mint_an_exception(pool: PgPool) {
    let f = public_fixture(&pool, "http-initial-mint").await;
    let before = state(&f).await;
    // A fully typed, server-shaped exception is still not authority on a
    // generic publication that starts from an ordinary head.
    let forged = json!({
        "id": Uuid::new_v4().to_string(),
        "approver": f.person_id,
        "approved_at": Utc::now(),
        "scope": {"device": f.device_id},
        "rules": [rule_value("http-initial-forged")],
        "expires_at": Utc::now() + ChronoDuration::hours(1),
        "revoked_at": null
    });
    let (status, body) = f
        .http
        .post(
            &publish_path(&f),
            publish_body(&f, Some(1), false, json!([forged])),
        )
        .await;
    assert_eq!(status, 409, "initial mint must conflict: {body}");
    assert_state_unchanged(&before, &state(&f).await, "initial mint");
}

// ─── Approve negatives leave every durable surface untouched ─────────────────

#[sqlx::test]
async fn http_approve_body_and_cas_negatives_preserve_all_state(pool: PgPool) {
    let f = public_fixture(&pool, "http-neg-body").await;
    let before = state(&f).await;
    let base = approve_body(&f, f.origin_session_id, 1, 3600, "http-neg-body-allow");

    let mut forged = base.clone();
    forged["approver"] = json!(f.person_id);
    let mut null_origin = base.clone();
    null_origin["origin_session_id"] = Value::Null;
    let mut null_scope = base.clone();
    null_scope["scope"] = Value::Null;
    let mut null_cas = base.clone();
    null_cas["expected_revision"] = Value::Null;
    let mut nil_scope = base.clone();
    nil_scope["scope"] = json!({"device": Uuid::nil()});
    let nil_origin = approve_body(&f, Uuid::nil(), 1, 3600, "http-neg-nil");
    let stale_cas = approve_body(&f, f.origin_session_id, 2, 3600, "http-neg-cas");
    let over_duration = approve_body(&f, f.origin_session_id, 1, 86_401, "http-neg-duration");

    for (label, body, expected_status) in [
        ("forged metadata field", forged, 400u16),
        ("null origin", null_origin, 400),
        ("null scope", null_scope, 400),
        ("null CAS", null_cas, 400),
        ("nil scope", nil_scope, 400),
        ("nil origin", nil_origin, 400),
        ("stale expected_revision", stale_cas, 409),
        ("duration over bound", over_duration, 400),
    ] {
        let (status, response) = f.http.post(&approve_path(&f), body).await;
        assert_eq!(status, expected_status, "{label}: {response}");
        assert_state_unchanged(&before, &state(&f).await, label);
    }
}

#[sqlx::test]
async fn http_approve_cookie_and_origin_negatives_preserve_all_state(pool: PgPool) {
    let f = public_fixture(&pool, "http-neg-origin").await;
    let before = state(&f).await;
    let base = approve_body(&f, f.origin_session_id, 1, 3600, "http-neg-origin-allow");

    // A real local-only dashboard session is authenticated but is not an OIDC
    // origin, so it cannot satisfy the approval authority.
    let local_token = format!("http-neg-local-{}", Uuid::new_v4());
    let local_csrf = format!("http-neg-local-csrf-{}", Uuid::new_v4());
    let local_hash = crate::auth::secrets::sha256_hex_bytes(local_token.as_bytes());
    crate::auth::users::db::sessions::dashboard_session_create(
        &f.pool,
        &local_hash,
        f.actor,
        Utc::now() + ChronoDuration::hours(1),
        None,
        &local_csrf,
    )
    .await
    .unwrap();
    let local = f.http.with_session(local_token, local_csrf);
    let (status, response) = local.post(&approve_path(&f), base.clone()).await;
    assert_eq!(status, 403, "local origin: {response}");
    assert_state_unchanged(&before, &state(&f).await, "local origin");

    // A second real OIDC cookie for the same actor does not pin this receipt.
    let other_token = format!("http-neg-oidc-{}", Uuid::new_v4());
    let other_csrf = format!("http-neg-oidc-csrf-{}", Uuid::new_v4());
    let other_hash = crate::auth::secrets::sha256_hex_bytes(other_token.as_bytes());
    crate::auth::users::db::sessions::dashboard_oidc_session_create(
        &f.pool,
        &other_hash,
        f.actor,
        Utc::now() + ChronoDuration::hours(1),
        None,
        &other_csrf,
        "https://oidc.fixture.invalid/",
        &format!("http-neg-subject-{}", f.actor),
    )
    .await
    .unwrap();
    let wrong_cookie = f.http.with_session(other_token, other_csrf);
    let (status, response) = wrong_cookie.post(&approve_path(&f), base.clone()).await;
    assert_eq!(status, 403, "wrong cookie: {response}");
    assert_state_unchanged(&before, &state(&f).await, "wrong cookie");

    // An unauthenticated request never reaches the handler.
    let anonymous = f
        .http
        .with_session("http-neg-missing".into(), "http-neg-missing".into());
    let (status, _) = anonymous.post(&approve_path(&f), base.clone()).await;
    assert_eq!(status, 401);
    assert_state_unchanged(&before, &state(&f).await, "missing cookie");

    // A caller-chosen origin id cannot substitute for the cookie-pinned one.
    let forged_origin = approve_body(&f, Uuid::new_v4(), 1, 3600, "http-neg-forged-origin");
    let (status, response) = f.http.post(&approve_path(&f), forged_origin).await;
    assert_eq!(status, 403, "forged origin id: {response}");
    assert_state_unchanged(&before, &state(&f).await, "forged origin id");
}

#[sqlx::test]
async fn http_approve_dead_and_revoked_origins_preserve_all_state(pool: PgPool) {
    // Ending the real verified session makes the exact origin dead; a later
    // login cannot stand in for it.
    {
        let f = public_fixture(&pool, "http-neg-dead-origin").await;
        let before = state(&f).await;
        assert!(
            enroll_service::end_session(&f.pool, f.hid, f.actor, f.origin_session_id,)
                .await
                .unwrap()
                .0
        );
        let (status, response) = http_approve(&f, 1, "http-neg-dead-allow").await;
        assert_eq!(status, 403, "dead origin: {response}");
        assert_state_unchanged(&before, &state(&f).await, "dead origin");
    }

    // Revoking the binding tombstones authority for the exact origin.
    {
        let f = public_fixture(&pool, "http-neg-revoked-binding").await;
        let before = state(&f).await;
        let binding_id: Uuid =
            sqlx::query_scalar("SELECT binding_id FROM network_verified_sessions WHERE id = $1")
                .bind(f.origin_session_id)
                .fetch_one(&f.pool)
                .await
                .unwrap();
        assert!(
            enroll_service::revoke_binding(&f.pool, f.hid, f.actor, binding_id)
                .await
                .unwrap()
        );
        let (status, response) = http_approve(&f, 1, "http-neg-revoked-allow").await;
        assert_eq!(status, 403, "revoked binding: {response}");
        assert_state_unchanged(&before, &state(&f).await, "revoked binding");
    }

    // An expired dashboard cookie is rejected by the session middleware.
    {
        let f = public_fixture(&pool, "http-neg-expired-cookie").await;
        let before = state(&f).await;
        sqlx::query(
            "UPDATE dashboard_sessions SET expires_at = NOW() - INTERVAL '1 second' WHERE id = $1",
        )
        .bind(f.dashboard_session_id)
        .execute(&f.pool)
        .await
        .unwrap();
        let (status, _) = http_approve(&f, 1, "http-neg-expired-allow").await;
        assert_eq!(status, 401);
        assert_state_unchanged(&before, &state(&f).await, "expired cookie");
    }
}

#[sqlx::test]
async fn http_approve_grant_and_admin_negatives_preserve_all_state(pool: PgPool) {
    // A different actor with Admin only passes the route guard but lacks the
    // Enroll grant the approval authority requires.
    {
        let f = public_fixture(&pool, "http-neg-admin-only").await;
        let before = state(&f).await;
        let (actor, token, csrf) = other_oidc_client(&f.pool, "admin-only").await;
        {
            let mut conn = f.pool.acquire().await.unwrap();
            db::insert_grant_on_conn(&mut conn, f.hid, actor, authz::NetworkGrant::Admin, actor)
                .await
                .unwrap();
        }
        let client = f.http.with_session(token, csrf);
        let (status, response) = client
            .post(
                &approve_path(&f),
                approve_body(
                    &f,
                    f.origin_session_id,
                    1,
                    3600,
                    "http-neg-admin-only-allow",
                ),
            )
            .await;
        assert_eq!(status, 403, "missing enroll grant: {response}");
        assert_state_unchanged(&before, &state(&f).await, "missing enroll grant");
    }

    // A platform admin with no household grant is rejected by the route guard.
    {
        let f = public_fixture(&pool, "http-neg-no-grant").await;
        let before = state(&f).await;
        let (_, token, csrf) = other_oidc_client(&f.pool, "no-grant").await;
        let client = f.http.with_session(token, csrf);
        let (status, response) = client
            .post(
                &approve_path(&f),
                approve_body(&f, f.origin_session_id, 1, 3600, "http-neg-no-grant-allow"),
            )
            .await;
        assert_eq!(status, 403, "missing admin grant: {response}");
        assert_state_unchanged(&before, &state(&f).await, "missing admin grant");
    }

    // Removing the exact actor's Enroll grant invalidates live authority.
    {
        let f = public_fixture(&pool, "http-neg-grant-revoked").await;
        let before = state(&f).await;
        assert!(service::revoke_grant(
            &f.pool,
            f.hid,
            f.actor,
            f.actor,
            authz::NetworkGrant::Enroll
        )
        .await
        .unwrap());
        let (status, response) = http_approve(&f, 1, "http-neg-grant-revoked-allow").await;
        assert_eq!(status, 403, "revoked enroll grant: {response}");
        assert_state_unchanged(&before, &state(&f).await, "revoked enroll grant");
    }
}

// ─── Revoke / detach / rollback boundaries ───────────────────────────────────

#[sqlx::test]
async fn http_revoke_is_idempotent_and_detach_requires_a_current_named_reference(pool: PgPool) {
    let f = public_fixture(&pool, "http-revoke-detach").await;
    let (status, approved) = http_approve(&f, 1, "http-revoke-allow").await;
    assert_eq!(status, 200, "{approved}");
    let id = Uuid::parse_str(approved["approval_id"].as_str().unwrap()).unwrap();

    let (status, revoked) = f
        .http
        .post(&revoke_path(&f, id), json!({"expected_revision": 2u64}))
        .await;
    assert_eq!(status, 200, "revoke failed: {revoked}");
    assert_eq!(revoked["revision"], 3);
    assert_eq!(revoked["policy_changed"], true);
    assert_eq!(revoked["ledger_changed"], true);
    assert!(stored(&f, 3).await.exceptions.is_empty());
    let tombstone = ledger_row(&f, id).await.expect("tombstone retained");
    let revoked_at = tombstone.revoked_at.expect("ledger tombstone");
    assert_eq!(tombstone.revoked_by, Some(f.actor));

    // Repeating the named revoke is a recorded no-op: same revision, same body,
    // same tombstone, neither change flag set.
    let (status, repeat) = f
        .http
        .post(&revoke_path(&f, id), json!({"expected_revision": 3u64}))
        .await;
    assert_eq!(status, 200, "idempotent revoke failed: {repeat}");
    assert_eq!(repeat["revision"], 3);
    assert_eq!(repeat["policy_changed"], false);
    assert_eq!(repeat["ledger_changed"], false);
    let again = ledger_row(&f, id).await.unwrap();
    assert_eq!(again.revoked_at, Some(revoked_at));
    assert_eq!(again.revoked_by, Some(f.actor));
    assert_eq!(desired_revision(&f).await, 0);

    // Detach of an already-revoked reference that is no longer in the policy is
    // refused and cannot create a second mutation.
    let before = state(&f).await;
    let (status, body) = f
        .http
        .post(
            &detach_path(&f),
            json!({"expected_revision": 3u64, "approval_ids": [id]}),
        )
        .await;
    assert_eq!(status, 409, "detach after revoke: {body}");
    assert_state_unchanged(&before, &state(&f).await, "detach after revoke");
}

#[sqlx::test]
async fn http_expired_approval_is_detached_by_explicit_named_reference(pool: PgPool) {
    let f = public_fixture(&pool, "http-expiry-detach").await;
    let body = approve_body(&f, f.origin_session_id, 1, 1, "http-expiry-allow");
    let (status, approved) = f.http.post(&approve_path(&f), body).await;
    assert_eq!(status, 200, "{approved}");
    let id = Uuid::parse_str(approved["approval_id"].as_str().unwrap()).unwrap();
    assert!(!id.is_nil());

    // Wait for the real one-second approval window to close; no date is
    // extended and no authority row is seeded.
    let expiry = ledger_row(&f, id).await.unwrap().hard_expires_at;
    let expired_at = tokio::time::timeout(StdDuration::from_secs(10), async {
        loop {
            let clock: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
                .fetch_one(&f.pool)
                .await
                .unwrap();
            if clock >= expiry {
                break clock;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("real approval expiry deadline");
    assert!(
        policy_approval_payload::usable_at(&ledger_row(&f, id).await.unwrap(), expired_at).is_err()
    );

    let (status, detached) = f
        .http
        .post(
            &detach_path(&f),
            json!({"expected_revision": 2u64, "approval_ids": [id]}),
        )
        .await;
    assert_eq!(status, 200, "detach failed: {detached}");
    assert_eq!(detached["revision"], 3);
    assert_eq!(detached["policy_changed"], true);
    assert_eq!(detached["detached_ids"][0], id.to_string());
    assert!(stored(&f, 3).await.exceptions.is_empty());
    assert_eq!(desired_revision(&f).await, 0);

    // The detached id is no longer a target, so a repeat cannot mutate again.
    let before = state(&f).await;
    let (status, _) = f
        .http
        .post(
            &detach_path(&f),
            json!({"expected_revision": 3u64, "approval_ids": [id]}),
        )
        .await;
    assert_eq!(status, 409);
    assert_state_unchanged(&before, &state(&f).await, "detach repeat");
}

#[sqlx::test]
async fn http_rollback_to_a_revoked_approval_source_is_conflict(pool: PgPool) {
    let f = public_fixture(&pool, "http-rollback-revoked").await;
    let (status, approved) = http_approve(&f, 1, "http-rollback-allow").await;
    assert_eq!(status, 200, "{approved}");
    let id = Uuid::parse_str(approved["approval_id"].as_str().unwrap()).unwrap();
    let (status, _) = f
        .http
        .post(&revoke_path(&f, id), json!({"expected_revision": 2u64}))
        .await;
    assert_eq!(status, 200);
    {
        let mut conn = f.pool.acquire().await.unwrap();
        assert_eq!(
            policy_db::current_revision_on_conn(&mut *conn, f.hid)
                .await
                .unwrap(),
            3
        );
    }
    let before = state(&f).await;

    // Revision 2 still physically contains the approval, but its ledger row is
    // revoked: a historical rollback must refuse to resurrect it.
    let (status, body) = f
        .http
        .post(
            &rollback_path(&f),
            json!({"source_revision": 2u64, "expected_revision": 3u64}),
        )
        .await;
    assert_eq!(status, 409, "revoked ledger source must conflict: {body}");
    assert_state_unchanged(&before, &state(&f).await, "rollback revoked source");
}

// ─── Managed device-profile disable ──────────────────────────────────────────

/// Publish a managed revision 2 over the ordinary revision 1 with a distinguishing
/// baseline marker, so a full-source choice can be told apart from a map-only edit.
async fn publish_managed_revision_two(f: &Fixture) {
    let mut body = publish_body(f, Some(1), true, json!([]));
    body["baseline"] = json!([{
        "id": "http-managed-marker",
        "effect": "deny",
        "matcher": {"domain_suffix": "managed.fixture.invalid"},
        "schedule": null,
        "reason": "managed marker"
    }]);
    let (status, response) = f.http.post(&publish_path(f), body).await;
    assert_eq!(status, 200, "managed publish failed: {response}");
    assert_eq!(response["revision"], 2);
    assert!(stored(f, 2).await.device_profile_assignments.is_some());
}

#[sqlx::test]
async fn http_disable_head_source_clears_only_assignment_map_and_keeps_pins(pool: PgPool) {
    let f = public_fixture(&pool, "http-disable-head").await;
    publish_managed_revision_two(&f).await;
    assert_eq!(pin(&f, 2).await.0, 200);
    assert_eq!(desired_revision(&f).await, 2);
    let managed = stored(&f, 2).await;
    let gid = f.gid.to_string();

    let (status, body) = f
        .http
        .post(
            &disable_path(&f),
            json!({
                "expected_revision": 2u64,
                "source_revision": 2u64,
                "intent": "disable_managed_device_profile_selection"
            }),
        )
        .await;
    assert_eq!(status, 200, "disable failed: {body}");
    assert_eq!(body["revision"], 3);
    assert_eq!(body["source_revision"], 2);
    assert_eq!(body["operation"], "disable_current");
    assert_eq!(body["status"], "saved");
    assert_eq!(
        body["changed_fields"],
        json!(["device_profile_assignments"])
    );
    assert!(body["gateways_still_pinned_to_managed"]
        .as_array()
        .unwrap()
        .iter()
        .any(|value| value.as_str() == Some(gid.as_str())));

    let after = stored(&f, 3).await;
    assert!(after.device_profile_assignments.is_none());
    assert_eq!(after.baseline, managed.baseline);
    assert_eq!(after.device_profiles, managed.device_profiles);
    assert_eq!(after.person_rules, managed.person_rules);
    assert_eq!(after.exceptions, managed.exceptions);
    let mut expected = managed.clone();
    expected.device_profile_assignments = None;
    expected.revision = after.revision;
    expected.published_at = after.published_at;
    assert_eq!(after, expected, "head-source disable changes only the map");

    // No automatic re-pin: the old managed revision is still selected.
    assert_eq!(desired_revision(&f).await, 2);
    let (status, read_body) = read(&f).await;
    assert_eq!(status, 200);
    assert_eq!(read_body["revision"], 2);
}

#[sqlx::test]
async fn http_disable_historical_legacy_source_preserves_full_chosen_body(pool: PgPool) {
    let f = public_fixture(&pool, "http-disable-history").await;
    publish_managed_revision_two(&f).await;
    let rev1 = stored(&f, 1).await;
    assert!(rev1.device_profile_assignments.is_none());

    let (status, body) = f
        .http
        .post(
            &disable_path(&f),
            json!({
                "expected_revision": 2u64,
                "source_revision": 1u64,
                "intent": "disable_managed_device_profile_selection"
            }),
        )
        .await;
    assert_eq!(status, 200, "historical disable failed: {body}");
    assert_eq!(body["revision"], 3);
    assert_eq!(body["source_revision"], 1);
    assert_eq!(body["operation"], "rollback_legacy");
    assert_eq!(body["status"], "saved");

    // The chosen legacy source is preserved whole, not the head with only its
    // map cleared: the managed baseline marker must be absent.
    let after = stored(&f, 3).await;
    assert!(after.device_profile_assignments.is_none());
    assert_eq!(after.baseline, rev1.baseline);
    assert!(after.baseline.is_empty());
    assert_eq!(after.device_profiles, rev1.device_profiles);
    assert_eq!(after.person_rules, rev1.person_rules);
    assert_eq!(after.exceptions, rev1.exceptions);
    let mut expected = rev1.clone();
    expected.revision = after.revision;
    expected.published_at = after.published_at;
    assert_eq!(
        after, expected,
        "historical disable preserves the whole source"
    );

    // Still no pin, so a worker read remains unavailable.
    assert_eq!(desired_revision(&f).await, 0);
    let (status, _) = read(&f).await;
    assert_eq!(status, 404);
}

#[sqlx::test]
async fn http_approve_rejects_unknown_nested_fields_without_changing_exact_state(pool: PgPool) {
    let f = public_fixture(&pool, "approval-closed-nested").await;
    assert_eq!(http_approve(&f, 1, "approval-nested-control").await.0, 200);
    assert_eq!(pin(&f, 2).await.0, 200);
    assert_eq!(read(&f).await.0, 200);
    let before = super::policy_delivery_tests::protected_write_snapshot(&f).await;
    let full = approve_body(&f, f.origin_session_id, 2, 3600, "approval-nested-new");
    let mut cases = Vec::new();
    let mut body = full.clone();
    body["rules"][0]["priority"] = json!(1);
    cases.push(("rule", body));
    let mut body = full.clone();
    body["rules"][0]["matcher"] = json!({"http_path_exact": {
        "host": "api.example.test", "path": "/a", "method": "GET"}});
    cases.push(("exact matcher", body));
    let mut body = full.clone();
    body["rules"][0]["matcher"] = json!({"http_path_prefix": {
        "host": "api.example.test", "path": "/a", "methods": ["GET"]}});
    cases.push(("prefix matcher", body));
    let mut body = full.clone();
    body["rules"][0]["schedule"] = json!({"weekdays": [0],
        "start_minute": 0, "end_minute": 1440, "timezone": "Australia/Sydney",
        "utc_offset": 600});
    cases.push(("schedule", body));
    let mut body = full.clone();
    body["scope"] = json!({"device_action": {
        "device_id": f.device_id, "action": "http", "person_id": f.person_id}});
    cases.push(("scope", body));
    for (label, body) in cases {
        let (status, response) = f.http.post(&approve_path(&f), body).await;
        assert_eq!(status, 400, "unknown nested approval {label}: {response}");
        assert_eq!(
            super::policy_delivery_tests::protected_write_snapshot(&f).await,
            before,
            "unknown nested approval {label} changed retained bytes/metadata"
        );
    }
}
