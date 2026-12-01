//! Authenticated PUBLIC HTTP policy flow: source-only tests against the parent's
//! candidate integration.
//!
//! SOURCE ONLY. This file mounts no route, changes no production code, adds no
//! dependency and seeds no protected revision by hand. The integrating parent
//! wires `#[cfg(test)] mod policy_public_http_tests;` in `network/mod.rs`,
//! exports `policy_delivery_tests::public_fixture` and mounts the four approved
//! admin routes (`POST /policies/approvals`,
//! `POST /policies/approvals/{approval_id}/revoke`,
//! `POST /policies/approvals/detach`,
//! `POST /policies/disable-device-profiles`) under the household prefix.
//!
//! Assumptions about the lead-owned additions (documented, not verified by a
//! build here): `public_fixture(&PgPool, &str) -> Fixture` publishes an ordinary
//! unprotected REV1 through the real HTTP route with no internal protected
//! seed; `Fixture` carries the same `pub(super)` fields and `Http` helpers as
//! the existing delivery fixture, and its `pin`/`read`/`stored`/`used_at`/
//! `desired_revision` helpers stay exported.
//!
//! What is proved:
//!   * an ordinary unprotected HTTP publish (REV1) can be followed by an
//!     authenticated person + canonical HTTP rule publish (REV2) with an
//!     explicit CAS token, while the legacy pure `build_policy` still refuses
//!     the same protected layers;
//!   * an ACTUAL HTTP approval creates the immutable exception (REV3), an admin
//!     pins it and a real bearer worker HTTP read returns the whole typed
//!     Policy, which survives DNS and proxy Config parse/validate/`policy_at`
//!     with exact equality, original publication time and immutable metadata;
//!   * negative HTTP transitions (stale/missing CAS, presence and exact-exception
//!     guards, null/empty field semantics, foreign/malformed typed maps,
//!     noncanonical HTTP rules, missing grant) leave policy history, the desired
//!     pin and the household audit untouched.
//!
//! Configuration carry is the only claim made about DNS/proxy workers: there
//! is NO applied/enforced/acknowledged state and NO dynamic enforcement proof.

use chrono::{Duration as ChronoDuration, Utc};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;
use vantyr_network_policy::{Policy, RuleMatcher};

use super::policy_delivery_tests::{
    desired_revision, pin, public_fixture, read, stored, used_at, Fixture,
};
use super::{policy_approval_payload, policy_approvals_db as ledger, policy_dto};

// ─── Own helpers (never shared, never written outside this file) ─────────────

/// Ordinary, unprotected draft. `expected_revision: null` is the legacy
/// token-optional wire shape; `Some` is the explicit optimistic-concurrency
/// token. No protected layer is present in this shape.
fn ordinary_draft(expected_revision: Option<u64>) -> Value {
    let mut body = json!({
        "baseline": [{
            "id": "public-safety-malware",
            "effect": "deny",
            "matcher": { "domain_suffix": "malware.example" },
            "schedule": null,
            "reason": "safety baseline for the public flow"
        }],
        "device_profiles": {"restricted": []},
        "default_effect": "deny",
        "timezone": "Australia/Sydney",
        "stale_after_secs": 3600,
        "event_retention_secs": 86400
    });
    body["expected_revision"] = match expected_revision {
        Some(rev) => json!(rev),
        None => Value::Null,
    };
    body
}

/// Protected draft: one person-targeted rule using a canonical HTTP path.
/// `/oauth/token` remains accepted by the policy canonicalizer unchanged.
fn protected_draft(person: Uuid, expected_revision: u64) -> Value {
    let mut body = ordinary_draft(Some(expected_revision));
    let mut person_rules = Map::new();
    person_rules.insert(
        person.to_string(),
        json!([{
            "id": "public-person-oauth-allow",
            "effect": "allow",
            "matcher": {
                "http_path_exact": { "host": "api.example.test", "path": "/oauth/token" }
            },
            "schedule": null,
            "reason": "verified person may reach the canonical token path"
        }]),
    );
    body["person_rules"] = Value::Object(person_rules);
    body["exceptions"] = json!([]);
    body
}

/// Closed management intent for the HTTP approval route. All metadata is
/// server-owned; the caller supplies only a selected origin coordinate, scope,
/// rules, bounded duration and the CAS token.
fn approval_body(f: &Fixture, expected_revision: u64) -> Value {
    json!({
        "origin_session_id": f.origin_session_id,
        "scope": { "device": f.device_id },
        "rules": [{
            "id": format!("public-approval-allow-r{expected_revision}"),
            "effect": "allow",
            "matcher": { "host_exact": "allowed.example.test" },
            "schedule": null,
            "reason": "server-owned immutable public approval"
        }],
        "duration_secs": 3600,
        "expected_revision": expected_revision
    })
}

async fn insert_ungranted_user(pool: &PgPool, label: &str) -> Uuid {
    sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO dashboard_users (username, password_hash, role) VALUES ($1, 'public-http-test-hash', 'admin') RETURNING id",
    )
    .bind(format!("public-http-{label}"))
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A real dashboard session for a platform admin with NO household network
/// grant: the HTTP guard must still refuse the publish.
async fn ungranted_session(pool: &PgPool, label: &str) -> (String, String) {
    let user = insert_ungranted_user(pool, label).await;
    let token = format!("public-http-tok-{label}-{}", Uuid::new_v4());
    let csrf = format!("public-http-csrf-{label}");
    let hash = crate::auth::secrets::sha256_hex_bytes(token.as_bytes());
    crate::auth::users::db::sessions::dashboard_session_create(
        pool,
        &hash,
        user,
        Utc::now() + ChronoDuration::hours(1),
        None,
        &csrf,
    )
    .await
    .unwrap();
    (token, csrf)
}

/// Read-only snapshot used to prove that a failed request wrote nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Snapshot {
    revisions: i64,
    head_digest: String,
    desired: u64,
    audit: i64,
}

async fn snapshot(f: &Fixture) -> Snapshot {
    let revisions: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::bigint FROM network_policies WHERE household_id = $1")
            .bind(f.hid)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    let head_digest: String = sqlx::query_scalar(
        "SELECT body_sha256 FROM network_policies WHERE household_id = $1 ORDER BY revision DESC LIMIT 1",
    )
    .bind(f.hid)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    let audit: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::bigint FROM network_audit WHERE household_id = $1")
            .bind(f.hid)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    Snapshot {
        revisions,
        head_digest,
        desired: desired_revision(f).await,
        audit,
    }
}

// ─── Full positive ───────────────────────────────────────────────────────────

#[sqlx::test]
async fn public_http_publish_approve_pin_read_and_worker_config_carry_exactly(pool: PgPool) {
    let f = public_fixture(&pool, "public-http-positive").await;
    let publish_path = format!("/api/network/households/{}/policies", f.hid);

    // REV1 comes from the public fixture over actual HTTP. It is an ordinary
    // unprotected policy: no person rules, no exceptions, no HTTP path matcher.
    let base = stored(&f, 1).await;
    assert_eq!(base.revision, 1);
    assert!(base.person_rules.is_empty());
    assert!(base.exceptions.is_empty());
    assert!(!base
        .baseline
        .iter()
        .chain(base.device_profiles.values().flatten())
        .any(|rule| matches!(
            &rule.matcher,
            RuleMatcher::HttpPathExact { .. } | RuleMatcher::HttpPathPrefix { .. }
        )));
    assert_eq!(desired_revision(&f).await, 0);

    // The canonical policy path validator accepts `/oauth/token` unchanged.
    assert_eq!(
        vantyr_network_policy::http_policy::validate_canonical_http_path("/oauth/token"),
        Ok(())
    );

    // The legacy pure builder remains closed to BOTH protected layers, even
    // while the authenticated HTTP path authorizes them.
    let draft2 = protected_draft(f.person_id, 1);
    let protected_typed =
        serde_json::from_value::<policy_dto::PolicyDraft>(draft2.clone()).unwrap();
    assert!(
        policy_dto::build_policy(protected_typed, f.hid, 2, Utc::now()).is_err(),
        "legacy build_policy must keep refusing person rules"
    );
    let mut path_only = ordinary_draft(Some(1));
    let mut profiles = Map::new();
    profiles.insert(
        "restricted".into(),
        json!([{
            "id": "public-path-only",
            "effect": "deny",
            "matcher": {
                "http_path_exact": { "host": "api.example.test", "path": "/oauth/token" }
            },
            "schedule": null,
            "reason": "legacy path guard probe"
        }]),
    );
    path_only["device_profiles"] = Value::Object(profiles);
    let path_typed = serde_json::from_value::<policy_dto::PolicyDraft>(path_only).unwrap();
    assert!(
        policy_dto::build_policy(path_typed, f.hid, 2, Utc::now()).is_err(),
        "legacy build_policy must keep refusing HTTP path matchers"
    );

    // Authenticated public publish: explicit CAS=1, person rule and canonical
    // HTTP path accepted, no managed assignment map introduced.
    let (status, body) = f.http.post(&publish_path, draft2).await;
    assert_eq!(status, 200, "protected public publish failed: {body}");
    assert_eq!(body["revision"], json!(2));
    assert_eq!(body["status"], json!("saved"));
    let protected_head = stored(&f, 2).await;
    assert_eq!(protected_head.person_rules.len(), 1);
    assert!(protected_head.person_rules.contains_key(&f.person_id));
    assert!(protected_head.exceptions.is_empty());
    assert_eq!(stored(&f, 1).await, base, "REV1 stays immutable");

    // Actual HTTP approval (not a service call) adds one server-immutable
    // exception as REV3. The exact exception list is unchanged by later generic
    // publications unless a dedicated approval route is used.
    let (status, body) = f
        .http
        .post(
            &format!("/api/network/households/{}/policies/approvals", f.hid),
            approval_body(&f, 2),
        )
        .await;
    assert_eq!(status, 200, "HTTP approval failed: {body}");
    assert_eq!(body["revision"], json!(3));
    assert_eq!(body["status"], json!("saved"));
    assert_eq!(body["policy_changed"], json!(true));
    assert_eq!(body["ledger_changed"], json!(true));
    let approval_id = Uuid::parse_str(body["approval_id"].as_str().unwrap()).unwrap();
    assert!(!approval_id.is_nil());

    let saved = stored(&f, 3).await;
    assert_eq!(saved.revision, 3);
    assert_eq!(saved.baseline, protected_head.baseline);
    assert_eq!(saved.device_profiles, protected_head.device_profiles);
    assert_eq!(saved.person_rules, protected_head.person_rules);
    assert_eq!(saved.exceptions.len(), 1);

    // Immutable approval metadata decoded from the maintained ledger payload.
    let row = {
        let mut conn = f.pool.acquire().await.unwrap();
        ledger::fetch_on_conn(&mut conn, f.hid, approval_id)
            .await
            .unwrap()
            .unwrap()
    };
    let approved = policy_approval_payload::decode(&row).unwrap();
    assert_eq!(approved.id, approval_id.to_string());
    assert_eq!(approved.approver, f.person_id);
    assert_eq!(
        approved.approved_at.timestamp_micros(),
        row.approved_at.timestamp_micros()
    );
    assert_eq!(
        approved.expires_at.timestamp_micros(),
        row.hard_expires_at.timestamp_micros()
    );
    assert_eq!(saved.exceptions, vec![approved.clone()]);

    // Explicit admin pin, then a real bearer worker HTTP read. Pins stay put
    // and no applied/enforced field is ever reported.
    let (status, body) = pin(&f, 3).await;
    assert_eq!(status, 200, "explicit pin failed: {body}");
    assert_eq!(desired_revision(&f).await, 3);
    let (status, response) = read(&f).await;
    assert_eq!(status, 200, "bearer read failed: {response}");
    assert_eq!(response["revision"], json!(3));
    assert_eq!(response["gateway_id"], json!(f.gid.to_string()));
    assert!(
        response.get("applied").is_none()
            && response.get("enforced").is_none()
            && response.get("ack").is_none(),
        "a saved proposal must not claim application or enforcement"
    );
    let read_policy: Policy = serde_json::from_value(response["policy"].clone()).unwrap();
    assert_eq!(read_policy, saved);
    assert_eq!(
        chrono::DateTime::parse_from_rfc3339(response["original_published_at"].as_str().unwrap())
            .unwrap()
            .with_timezone(&Utc),
        saved.published_at
    );
    assert_eq!(read_policy.published_at, saved.published_at);
    assert_eq!(read_policy.exceptions, vec![approved.clone()]);
    assert!(
        used_at(&f).await.is_some(),
        "real read marks credential usage"
    );
    assert_eq!(
        desired_revision(&f).await,
        3,
        "reading never rewrites the pin"
    );

    let original_time = saved.published_at;
    let policy_value = serde_json::to_value(&saved).unwrap();

    // DNS worker: compile the carried authority into a minimal config, parse it
    // back and require exact policy_at equality and original publication time.
    let dns_base = vantyr_network_dns::Config::parse(
        &serde_json::to_vec(&json!({
            "household_id": f.hid,
            "policy_revision": 1,
            "bind": { "address": "127.0.0.1", "port": 5353 }
        }))
        .unwrap(),
    )
    .unwrap();
    let dns_compiled = vantyr_network_dns::compile(&dns_base, &read_policy).unwrap();
    assert_eq!(dns_compiled.published_policy.as_ref(), Some(&read_policy));
    let dns_restored =
        vantyr_network_dns::Config::parse(&serde_json::to_vec(&dns_compiled).unwrap()).unwrap();
    assert_eq!(
        dns_restored.policy_at(Utc::now() + ChronoDuration::days(30)),
        read_policy,
        "DNS policy_at must return the whole carried policy"
    );
    assert_eq!(
        dns_restored.policy_at(original_time).published_at,
        original_time,
        "original publication time is never freshened"
    );
    assert!(
        dns_restored.devices.is_empty(),
        "the global carried policy must not manufacture local devices"
    );
    assert_eq!(
        dns_restored.published_policy.as_ref().unwrap().exceptions,
        vec![approved.clone()]
    );

    // Proxy worker: conservative empty local projection, parse + validate +
    // policy_at. This is CONFIG EQUALITY ONLY, not dynamic enforcement.
    let mut proxy_wire = json!({
        "household_id": f.hid,
        "policy_revision": read_policy.revision,
        "timezone": read_policy.timezone,
        "stale_after_secs": read_policy.stale_after_secs,
        "profiles": { "restricted": [] },
        "default_device_profile": "restricted",
        "devices": [{ "id": f.device_id, "default_profile": "restricted" }],
        "clients": [{
            "id": "22222222-3333-4444-5555-666666666666",
            "token": "vantyr-proxy-bootstrap-token-0001",
            "device_id": f.device_id
        }]
    });
    proxy_wire["published_policy"] = policy_value.clone();
    let proxy =
        vantyr_network_proxy::Config::parse(&serde_json::to_vec(&proxy_wire).unwrap()).unwrap();
    assert_eq!(proxy.published_policy.as_ref(), Some(&read_policy));
    proxy.validate().unwrap();
    let carried = proxy.policy_at(Utc::now() + ChronoDuration::days(30));
    assert_eq!(carried, read_policy, "proxy policy_at must be exact");
    assert_eq!(carried.published_at, original_time);
    assert_eq!(carried.exceptions, vec![approved]);
    assert_eq!(serde_json::to_value(&carried).unwrap(), policy_value);
    assert_eq!(
        serde_json::to_vec(&carried).unwrap(),
        serde_json::to_vec(&read_policy).unwrap()
    );
}

// ─── Bounded HTTP negatives ──────────────────────────────────────────────────

#[sqlx::test]
async fn public_http_negative_transitions_preserve_history_pins_and_audit(pool: PgPool) {
    let f = public_fixture(&pool, "public-http-negative").await;
    let publish_path = format!("/api/network/households/{}/policies", f.hid);

    // Protected head REV2, one immutable exception at REV3, explicit pin REV3.
    let (status, body) = f
        .http
        .post(&publish_path, protected_draft(f.person_id, 1))
        .await;
    assert_eq!(status, 200, "setup protected publish failed: {body}");
    let (status, body) = f
        .http
        .post(
            &format!("/api/network/households/{}/policies/approvals", f.hid),
            approval_body(&f, 2),
        )
        .await;
    assert_eq!(status, 200, "setup approval failed: {body}");
    let approval_id = Uuid::parse_str(body["approval_id"].as_str().unwrap()).unwrap();
    let (status, body) = pin(&f, 3).await;
    assert_eq!(status, 200, "setup pin failed: {body}");

    let head = stored(&f, 3).await;
    let before = snapshot(&f).await;
    let exceptions = serde_json::to_value(&head).unwrap()["exceptions"].clone();
    let person_key = f.person_id.to_string();

    // A full, otherwise-valid candidate that carries the exact exception list.
    let mut full = protected_draft(f.person_id, 3);
    full["exceptions"] = exceptions.clone();

    // Stale CAS token (head is REV3).
    let mut stale = full.clone();
    stale["expected_revision"] = json!(2);
    let (status, body) = f.http.post(&publish_path, stale).await;
    assert_eq!(status, 409, "stale CAS must fail: {body}");

    // Missing / null CAS token on a protected head.
    let mut missing = full.clone();
    missing["expected_revision"] = Value::Null;
    let (status, body) = f.http.post(&publish_path, missing).await;
    assert_eq!(status, 409, "missing CAS must fail: {body}");
    let mut omitted = full.clone();
    omitted.as_object_mut().unwrap().remove("expected_revision");
    let (status, body) = f.http.post(&publish_path, omitted).await;
    assert_eq!(status, 409, "omitted CAS must fail: {body}");

    // Presence guards: person rules and exceptions must be explicitly carried.
    let mut no_person = full.clone();
    no_person.as_object_mut().unwrap().remove("person_rules");
    let (status, body) = f.http.post(&publish_path, no_person).await;
    assert_eq!(status, 409, "omitted person_rules must fail: {body}");
    let mut no_exceptions = full.clone();
    no_exceptions.as_object_mut().unwrap().remove("exceptions");
    let (status, body) = f.http.post(&publish_path, no_exceptions).await;
    assert_eq!(status, 409, "omitted exceptions must fail: {body}");

    // Exact-exception guard: generic publish cannot drop or rewrite approvals.
    let mut dropped = full.clone();
    dropped["exceptions"] = json!([]);
    let (status, body) = f.http.post(&publish_path, dropped).await;
    assert_eq!(status, 409, "dropping an approval must fail: {body}");
    let mut rewritten = full.clone();
    rewritten["exceptions"][0]["rules"][0]["reason"] = json!("tampered by a generic publish");
    let (status, body) = f.http.post(&publish_path, rewritten).await;
    assert_eq!(status, 409, "rewriting an approval must fail: {body}");

    // Typed-field semantics: a present JSON null is a 400, never a downgrade.
    let mut null_person = full.clone();
    null_person["person_rules"] = Value::Null;
    let (status, body) = f.http.post(&publish_path, null_person).await;
    assert_eq!(status, 400, "null person_rules must fail: {body}");
    let mut null_exceptions = full.clone();
    null_exceptions["exceptions"] = Value::Null;
    let (status, body) = f.http.post(&publish_path, null_exceptions).await;
    assert_eq!(status, 400, "null exceptions must fail: {body}");

    // Inventory and typed-map integrity at the HTTP boundary.
    let mut foreign = full.clone();
    let mut foreign_rules = Map::new();
    foreign_rules.insert(
        Uuid::new_v4().to_string(),
        json!([{
            "id": "public-foreign-person",
            "effect": "allow",
            "matcher": { "domain_suffix": "foreign.example" },
            "schedule": null,
            "reason": "person outside household inventory"
        }]),
    );
    foreign["person_rules"] = Value::Object(foreign_rules);
    let (status, body) = f.http.post(&publish_path, foreign).await;
    assert_eq!(status, 400, "foreign person must fail: {body}");
    let mut malformed = full.clone();
    let mut malformed_rules = Map::new();
    malformed_rules.insert("not-a-uuid".into(), json!([]));
    malformed["person_rules"] = Value::Object(malformed_rules);
    let (status, body) = f.http.post(&publish_path, malformed).await;
    assert_eq!(status, 400, "malformed typed person map must fail: {body}");

    // Raw JSON must reach the maintained typed-map deserializer unchanged:
    // a Value map would erase the duplicate before the HTTP boundary.
    let original = format!(
        "\"person_rules\":{}",
        serde_json::to_string(&full["person_rules"]).unwrap()
    );
    let duplicate = format!(
        "\"person_rules\":{{{}:{},{}:[]}}",
        serde_json::to_string(&person_key).unwrap(),
        serde_json::to_string(&full["person_rules"][person_key.as_str()]).unwrap(),
        serde_json::to_string(&f.person_id.simple().to_string()).unwrap(),
    );
    let raw = serde_json::to_string(&full).unwrap();
    assert_eq!(raw.matches(&original).count(), 1);
    let (status, body) = f
        .http
        .post_raw(&publish_path, raw.replacen(&original, &duplicate, 1))
        .await;
    assert_eq!(
        status, 400,
        "duplicate typed UUID aliases must fail: {body}"
    );
    let mut bad_profile = full.clone();
    let mut bad_profiles = Map::new();
    bad_profiles.insert(
        "bad profile!".into(),
        json!([{
            "id": "public-bad-profile-rule",
            "effect": "deny",
            "matcher": { "domain_suffix": "bad.example" },
            "schedule": null,
            "reason": "profile id outside its grammar"
        }]),
    );
    bad_profile["device_profiles"] = Value::Object(bad_profiles);
    let (status, body) = f.http.post(&publish_path, bad_profile).await;
    assert_eq!(status, 400, "malformed typed profile map must fail: {body}");

    // Canonical HTTP rule negatives. Aliases, dot segments, encoded delimiters,
    // authority-shaped paths, queries and noncanonical hosts are refused; the
    // accepted `/oauth/token` above is a policy rule, not an export path.
    for bad_path in ["/a/./b", "/%61", "/a%2Fb", "//other", "/?token=secret"] {
        let mut candidate = full.clone();
        candidate["person_rules"][person_key.as_str()][0]["matcher"]["http_path_exact"]["path"] =
            json!(bad_path);
        let (status, body) = f.http.post(&publish_path, candidate).await;
        assert_eq!(
            status, 400,
            "noncanonical path {bad_path} must fail: {body}"
        );
    }
    let mut bad_host = full.clone();
    bad_host["person_rules"][person_key.as_str()][0]["matcher"]["http_path_exact"]["host"] =
        json!("EXAMPLE.test");
    let (status, body) = f.http.post(&publish_path, bad_host).await;
    assert_eq!(status, 400, "noncanonical host must fail: {body}");

    // Missing household network grant: a real platform-admin session with no
    // grant is still forbidden by the HTTP guard before any database work.
    let (token, csrf) = ungranted_session(&pool, "no-grant").await;
    let stranger = f.http.with_session(token, csrf);
    let (status, body) = stranger.post(&publish_path, full.clone()).await;
    assert_eq!(status, 403, "missing admin grant must fail: {body}");

    // Not a single negative changed history, the head digest, the explicit pin
    // or the household audit trail. The immutable approval stays in place.
    let after = snapshot(&f).await;
    assert_eq!(after, before, "negatives must not write anything");
    assert_eq!(stored(&f, 3).await, head, "head policy stays immutable");
    assert_eq!(stored(&f, 1).await.revision, 1);
    assert_eq!(stored(&f, 2).await.person_rules.len(), 1);
    let row = {
        let mut conn = f.pool.acquire().await.unwrap();
        ledger::fetch_on_conn(&mut conn, f.hid, approval_id)
            .await
            .unwrap()
            .unwrap()
    };
    assert_eq!(row.id, approval_id);
    assert_eq!(
        policy_approval_payload::decode(&row).unwrap(),
        head.exceptions[0]
    );
}

/// Explicit empty permanent rules may clear the person layer; immutable
/// approval carry and desired pins remain separate management decisions.
#[sqlx::test]
async fn public_http_explicit_person_clear_and_exact_approval_carry_use_cas(pool: PgPool) {
    let f = public_fixture(&pool, "public-explicit-clear").await;
    let path = format!("/api/network/households/{}/policies", f.hid);
    let (status, body) = f.http.post(&path, protected_draft(f.person_id, 1)).await;
    assert_eq!(status, 200, "protected publish failed: {body}");
    let mut clear = ordinary_draft(Some(2));
    clear["person_rules"] = json!({});
    clear["exceptions"] = json!([]);
    let (status, body) = f.http.post(&path, clear.clone()).await;
    assert_eq!(status, 200, "explicit empty layers must clear: {body}");
    assert_eq!(body["revision"], 3);
    assert!(stored(&f, 3).await.person_rules.is_empty());
    assert_eq!(desired_revision(&f).await, 0);

    let (status, body) = f.http.post(&path, protected_draft(f.person_id, 3)).await;
    assert_eq!(status, 200, "restore permanent rules failed: {body}");
    let (status, body) = f
        .http
        .post(&format!("{path}/approvals"), approval_body(&f, 4))
        .await;
    assert_eq!(status, 200, "real HTTP approval failed: {body}");
    let approved = stored(&f, 5).await;
    assert_eq!(pin(&f, 5).await.0, 200);
    clear["expected_revision"] = json!(5);
    clear["exceptions"] = serde_json::to_value(&approved.exceptions).unwrap();
    let before = snapshot(&f).await;
    let mut stale = clear.clone();
    stale["expected_revision"] = json!(4);
    assert_eq!(f.http.post(&path, stale).await.0, 409);
    assert_eq!(snapshot(&f).await, before);
    let (status, body) = f.http.post(&path, clear).await;
    assert_eq!(
        status, 200,
        "exact approval carry with person clear failed: {body}"
    );
    assert_eq!(body["revision"], 6);
    let cleared = stored(&f, 6).await;
    assert!(cleared.person_rules.is_empty());
    assert_eq!(cleared.exceptions, approved.exceptions);
    assert_eq!(
        stored(&f, 5).await,
        approved,
        "selected history is immutable"
    );
    assert_eq!(
        desired_revision(&f).await,
        5,
        "saved changes never advance pins"
    );
}

#[sqlx::test]
async fn public_http_rejects_unknown_nested_fields_without_changing_exact_state(pool: PgPool) {
    let f = public_fixture(&pool, "public-closed-nested").await;
    let path = format!("/api/network/households/{}/policies", f.hid);
    assert_eq!(
        f.http.post(&path, protected_draft(f.person_id, 1)).await.0,
        200
    );
    assert_eq!(
        f.http
            .post(&format!("{path}/approvals"), approval_body(&f, 2))
            .await
            .0,
        200
    );
    assert_eq!(pin(&f, 3).await.0, 200);
    assert_eq!(read(&f).await.0, 200);
    let current = stored(&f, 3).await;
    let mut full = protected_draft(f.person_id, 3);
    full["exceptions"] = serde_json::to_value(&current.exceptions).unwrap();
    let person = f.person_id.to_string();
    let before = super::policy_delivery_tests::protected_write_snapshot(&f).await;
    let schedule = json!({"weekdays": [0], "start_minute": 0,
        "end_minute": 1440, "timezone": "Australia/Sydney", "utc_offset": 600});
    let mut cases = Vec::new();
    let mut body = full.clone();
    body["baseline"][0]["priority"] = json!(1);
    cases.push(("baseline rule", body));
    let mut body = full.clone();
    body["baseline"][0]["matcher"] = json!({"http_path_exact": {
        "host": "api.example.test", "path": "/a", "method": "GET"}});
    cases.push(("baseline matcher", body));
    let mut body = full.clone();
    body["baseline"][0]["schedule"] = schedule.clone();
    cases.push(("baseline schedule", body));
    let mut body = full.clone();
    body["device_profiles"]["restricted"] = json!([{
        "id": "nested-profile-rule", "effect": "deny",
        "matcher": {"domain_suffix": "example.test"},
        "reason": "closed profile", "schedule": null, "priority": 1}]);
    cases.push(("profile rule", body));
    let mut body = full.clone();
    body["person_rules"][person.as_str()][0]["allow_unverified"] = json!(true);
    cases.push(("person rule", body));
    let mut body = full.clone();
    body["person_rules"][person.as_str()][0]["matcher"]["http_path_exact"]["method"] = json!("GET");
    cases.push(("person exact matcher", body));
    let mut body = full.clone();
    body["person_rules"][person.as_str()][0]["matcher"] = json!({"http_path_prefix": {
        "host": "api.example.test", "path": "/a", "methods": ["GET"]}});
    cases.push(("person prefix matcher", body));
    let mut body = full.clone();
    body["person_rules"][person.as_str()][0]["schedule"] = schedule.clone();
    cases.push(("person schedule", body));
    let mut body = full.clone();
    body["exceptions"][0]["signed_by"] = json!("caller");
    cases.push(("exception metadata", body));
    let mut body = full.clone();
    body["exceptions"][0]["scope"] = json!({"device_action": {
        "device_id": f.device_id, "action": "dns", "person_id": f.person_id}});
    cases.push(("exception scope", body));
    let mut body = full.clone();
    body["exceptions"][0]["rules"][0]["priority"] = json!(1);
    cases.push(("exception rule", body));
    let mut body = full.clone();
    body["exceptions"][0]["rules"][0]["schedule"] = schedule;
    cases.push(("exception schedule", body));
    let mut body = full.clone();
    body["exceptions"][0]["rules"][0]["matcher"] = json!({"http_path_exact": {
        "host": "api.example.test", "path": "/a", "method": "GET"}});
    cases.push(("exception matcher", body));
    let mut body = full.clone();
    body["device_profile_assignments"] = json!({
        "by_device": {}, "fallback_profile": "restricted", "auto_assign": true});
    cases.push(("managed assignments", body));
    for (label, body) in cases {
        let (status, response) = f.http.post(&path, body).await;
        assert_eq!(status, 400, "unknown nested {label}: {response}");
        assert_eq!(
            super::policy_delivery_tests::protected_write_snapshot(&f).await,
            before,
            "unknown nested {label} changed retained bytes/metadata"
        );
    }
}
