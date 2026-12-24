//! Which protected policy layers a publish or rollback may change: person
//! rules, web path rules and exceptions need an explicit field and the current
//! revision, and only the approval routes may change exceptions.

use std::collections::BTreeMap;

use chrono::{Duration, Utc};
use uuid::Uuid;
use vantyr_network_policy::{
    ActionKind, Effect, Exception, ExceptionScope, PersonId, Policy, Rule, RuleMatcher,
};

use crate::error::{ApiError, ApiResult};

use super::policy_service::{
    enforce_historical_exception_transition, enforce_protected_layer_transition,
};

// ─── Helpers ─────────────────────────────────────────────────────────────────

fn assert_ok(result: ApiResult<()>, label: &str) {
    if let Err(err) = result {
        panic!("{label}: expected Ok, got {err:?}");
    }
}

fn assert_conflict(result: ApiResult<()>, fragment: &str, label: &str) {
    match result {
        Err(ApiError::Conflict(message)) => assert!(
            message.contains(fragment),
            "{label}: expected 409 containing {fragment:?}, got {message:?}"
        ),
        other => panic!("{label}: expected ApiError::Conflict, got {other:?}"),
    }
}

fn assert_bad_request(result: ApiResult<()>, fragment: &str, label: &str) {
    match result {
        Err(ApiError::BadRequest(message)) => assert!(
            message.contains(fragment),
            "{label}: expected 400 containing {fragment:?}, got {message:?}"
        ),
        other => panic!("{label}: expected ApiError::BadRequest, got {other:?}"),
    }
}

fn rule(id: &str, effect: Effect, matcher: RuleMatcher) -> Rule {
    Rule {
        id: id.to_owned(),
        effect,
        matcher,
        schedule: None,
        reason: String::new(),
    }
}

fn domain_rule(id: &str, effect: Effect, suffix: &str) -> Rule {
    rule(id, effect, RuleMatcher::DomainSuffix(suffix.to_owned()))
}

fn path_rule(id: &str, prefix: bool) -> Rule {
    let matcher = if prefix {
        RuleMatcher::HttpPathPrefix {
            host: "social.example".into(),
            path: "/feed".into(),
        }
    } else {
        RuleMatcher::HttpPathExact {
            host: "social.example".into(),
            path: "/feed".into(),
        }
    };
    rule(id, Effect::Deny, matcher)
}

fn exception(id: &str, approver: PersonId, device: Uuid) -> Exception {
    let now = Utc::now();
    Exception {
        id: id.to_owned(),
        approver,
        approved_at: now - Duration::minutes(1),
        scope: ExceptionScope::DeviceAction {
            device_id: device,
            action: ActionKind::Http,
        },
        rules: vec![domain_rule(
            &format!("{id}-rule"),
            Effect::Allow,
            "allow.example",
        )],
        expires_at: now + Duration::hours(1),
        revoked_at: None,
    }
}

/// A shared typed Policy with no protected content. A fresh timestamp is used
/// on every construction; revision is the only caller-chosen provenance.
fn base_policy(revision: u64) -> Policy {
    Policy {
        household_id: Uuid::new_v4(),
        revision,
        baseline: vec![domain_rule(
            "safety-malware",
            Effect::Deny,
            "malware.example",
        )],
        device_profiles: BTreeMap::new(),
        person_rules: BTreeMap::new(),
        exceptions: Vec::new(),
        default_effect: Effect::Deny,
        timezone: "Australia/Sydney".into(),
        stale_after_secs: 3600,
        event_retention_secs: 86400,
        published_at: Utc::now(),
        device_profile_assignments: None,
    }
}

fn with_exceptions(mut policy: Policy, exceptions: Vec<Exception>) -> Policy {
    policy.exceptions = exceptions;
    policy
}

// ─── Field presence on a protected current head ────────────────────────────

#[test]
fn exact_current_exceptions_require_explicit_field_and_matching_cas() {
    let grant = exception("grant-1", Uuid::new_v4(), Uuid::new_v4());
    let current = with_exceptions(base_policy(4), vec![grant.clone()]);
    let candidate = with_exceptions(base_policy(5), vec![grant]);

    assert_ok(
        enforce_protected_layer_transition(Some(&current), &candidate, false, true, Some(4)),
        "exact exception carry with explicit field and matching CAS",
    );
    assert_conflict(
        enforce_protected_layer_transition(Some(&current), &candidate, false, true, None),
        "expected_revision is required for protected policy layers",
        "exact exception carry without CAS",
    );
    assert_conflict(
        enforce_protected_layer_transition(Some(&current), &candidate, false, true, Some(3)),
        "expected revision is stale",
        "exact exception carry with stale CAS",
    );
    assert_conflict(
        enforce_protected_layer_transition(Some(&current), &candidate, false, false, Some(4)),
        "exceptions must carry the exact current approvals",
        "exact exception carry with omitted field",
    );
}

#[test]
fn explicit_empty_exceptions_allowed_only_when_current_is_empty() {
    let current = base_policy(2);
    let candidate = base_policy(3);
    assert_ok(
        enforce_protected_layer_transition(Some(&current), &candidate, false, true, None),
        "explicit [] on a head with no exceptions",
    );

    let minted = with_exceptions(
        base_policy(3),
        vec![exception("grant-1", Uuid::new_v4(), Uuid::new_v4())],
    );
    assert_conflict(
        enforce_protected_layer_transition(Some(&current), &minted, false, true, Some(2)),
        "generic publication cannot change exceptions",
        "explicit exceptions mint on an empty head",
    );
    assert_conflict(
        enforce_protected_layer_transition(None, &minted, false, true, None),
        "generic publication cannot change exceptions",
        "exceptions in the first policy",
    );

    let protected = with_exceptions(
        base_policy(2),
        vec![exception("grant-1", Uuid::new_v4(), Uuid::new_v4())],
    );
    assert_conflict(
        enforce_protected_layer_transition(Some(&protected), &candidate, false, true, Some(2)),
        "generic publication cannot change exceptions",
        "explicit [] cannot clear current exceptions",
    );
}

#[test]
fn generic_publication_rejects_exception_id_payload_add_remove_reorder_and_rewrite() {
    let person = Uuid::new_v4();
    let device = Uuid::new_v4();
    let first = exception("grant-a", person, device);
    let second = exception("grant-b", person, device);
    let current = with_exceptions(base_policy(5), vec![first.clone(), second.clone()]);
    let cas = Some(5);

    let attempt = |exceptions: Vec<Exception>, label: &str| {
        let candidate = with_exceptions(base_policy(6), exceptions);
        assert_conflict(
            enforce_protected_layer_transition(Some(&current), &candidate, false, true, cas),
            "generic publication cannot change exceptions",
            label,
        );
    };

    let mut rewritten_id = first.clone();
    rewritten_id.id = "grant-a-rewritten".into();
    attempt(vec![rewritten_id, second.clone()], "raw id rewrite");

    let mut rewritten_approver = first.clone();
    rewritten_approver.approver = Uuid::new_v4();
    attempt(vec![rewritten_approver, second.clone()], "approver rewrite");

    let mut rewritten_scope = first.clone();
    rewritten_scope.scope = ExceptionScope::Person(person);
    attempt(vec![rewritten_scope, second.clone()], "scope rewrite");

    let mut rewritten_rules = first.clone();
    rewritten_rules
        .rules
        .push(domain_rule("extra-rule", Effect::Deny, "extra.example"));
    attempt(
        vec![rewritten_rules, second.clone()],
        "payload rules rewrite",
    );

    let mut rewritten_expiry = first.clone();
    rewritten_expiry.expires_at += Duration::hours(1);
    attempt(vec![rewritten_expiry, second.clone()], "expiry rewrite");

    let mut rewritten_revocation = first.clone();
    rewritten_revocation.revoked_at = Some(Utc::now());
    attempt(
        vec![rewritten_revocation, second.clone()],
        "revocation rewrite",
    );

    attempt(vec![first.clone()], "raw id removal");
    attempt(
        vec![
            first.clone(),
            second.clone(),
            exception("grant-c", person, device),
        ],
        "raw id addition",
    );
    attempt(vec![second.clone(), first.clone()], "raw id reorder");

    // The unchanged order/carry is the only accepted form.
    let exact = with_exceptions(base_policy(6), vec![first, second]);
    assert_ok(
        enforce_protected_layer_transition(Some(&current), &exact, false, true, cas),
        "unchanged exceptions with explicit field and CAS",
    );
}

#[test]
fn person_rules_empty_map_clears_only_with_matching_cas() {
    let person = Uuid::new_v4();
    let mut current = base_policy(9);
    current.person_rules.insert(
        person,
        vec![domain_rule("person-allow", Effect::Allow, "allow.example")],
    );
    let candidate = base_policy(10);

    assert_ok(
        enforce_protected_layer_transition(Some(&current), &candidate, true, false, Some(9)),
        "explicit person {} clear with matching CAS",
    );
    assert_conflict(
        enforce_protected_layer_transition(Some(&current), &candidate, true, false, None),
        "expected_revision is required for protected policy layers",
        "explicit person {} clear without CAS",
    );
    assert_conflict(
        enforce_protected_layer_transition(Some(&current), &candidate, true, false, Some(8)),
        "expected revision is stale",
        "explicit person {} clear with stale CAS",
    );
    assert_conflict(
        enforce_protected_layer_transition(Some(&current), &candidate, false, false, Some(9)),
        "person_rules must be explicitly carried or cleared",
        "omitted person_rules on protected head",
    );
}

#[test]
fn legacy_head_without_protected_layers_keeps_cas_optional() {
    let current = base_policy(6);
    let candidate = base_policy(7);

    assert_ok(
        enforce_protected_layer_transition(Some(&current), &candidate, false, false, None),
        "legacy head with no CAS",
    );
    assert_ok(
        enforce_protected_layer_transition(Some(&current), &candidate, false, false, Some(6)),
        "legacy head with matching CAS",
    );
    assert_conflict(
        enforce_protected_layer_transition(Some(&current), &candidate, false, false, Some(5)),
        "expected revision is stale",
        "legacy head with stale CAS",
    );
    assert_ok(
        enforce_protected_layer_transition(None, &candidate, false, false, None),
        "no head and no CAS",
    );
    assert_conflict(
        enforce_protected_layer_transition(None, &candidate, false, false, Some(1)),
        "expected revision is stale",
        "token against an empty head",
    );
}

#[test]
fn http_path_rules_anywhere_require_cas_with_empty_person_and_exception_layers() {
    let current = base_policy(12);
    let cas = Some(12);
    let person = Uuid::new_v4();

    let mut baseline_candidate = base_policy(13);
    baseline_candidate
        .baseline
        .push(path_rule("path-baseline", false));

    let mut profile_candidate = base_policy(13);
    profile_candidate
        .device_profiles
        .insert("family".into(), vec![path_rule("path-profile", true)]);

    let mut person_candidate = base_policy(13);
    person_candidate
        .person_rules
        .insert(person, vec![path_rule("path-person", false)]);

    for (label, candidate, person_present) in [
        ("http_path_exact in baseline", baseline_candidate, false),
        (
            "http_path_prefix in device profile",
            profile_candidate,
            false,
        ),
        ("http_path_exact in person rules", person_candidate, true),
    ] {
        assert!(candidate.exceptions.is_empty(), "{label}: test premise");
        assert_conflict(
            enforce_protected_layer_transition(
                Some(&current),
                &candidate,
                person_present,
                false,
                None,
            ),
            "expected_revision is required for protected policy layers",
            label,
        );
        assert_ok(
            enforce_protected_layer_transition(
                Some(&current),
                &candidate,
                person_present,
                false,
                cas,
            ),
            label,
        );
    }

    // A path rule inside an exception is protected too. Carrying that
    // exception unchanged isolates the CAS gate from the exception-mint gate.
    let mut path_grant = exception("grant-path", Uuid::new_v4(), Uuid::new_v4());
    path_grant.rules = vec![path_rule("path-in-exception", false)];
    let path_current = with_exceptions(base_policy(12), vec![path_grant.clone()]);
    let path_candidate = with_exceptions(base_policy(13), vec![path_grant]);
    assert_conflict(
        enforce_protected_layer_transition(Some(&path_current), &path_candidate, false, true, None),
        "expected_revision is required for protected policy layers",
        "http_path_exact inside exception without CAS",
    );
    assert_ok(
        enforce_protected_layer_transition(
            Some(&path_current),
            &path_candidate,
            false,
            true,
            Some(12),
        ),
        "http_path_exact inside exception with CAS",
    );

    // A protected current head also forces CAS when the candidate has dropped
    // every protected layer.
    let mut protected_current = base_policy(12);
    protected_current
        .baseline
        .push(path_rule("path-current", true));
    let plain = base_policy(13);
    assert_conflict(
        enforce_protected_layer_transition(Some(&protected_current), &plain, false, false, None),
        "expected_revision is required for protected policy layers",
        "current path rule without CAS",
    );
    assert_ok(
        enforce_protected_layer_transition(
            Some(&protected_current),
            &plain,
            false,
            false,
            Some(12),
        ),
        "current path rule with CAS",
    );
}

#[test]
fn out_of_range_expected_revision_is_bad_request_before_transition() {
    let current = base_policy(4);
    let candidate = base_policy(5);
    for bad in [Some(0u64), Some(i64::MAX as u64 + 1)] {
        assert_bad_request(
            enforce_protected_layer_transition(Some(&current), &candidate, false, false, bad),
            "expected_revision is outside its bound",
            "generic transition out-of-range CAS",
        );
        assert_bad_request(
            enforce_historical_exception_transition(&current, &candidate, bad),
            "expected_revision is outside its bound",
            "historical transition out-of-range CAS",
        );
    }
}

// ─── Historical source transitions ─────────────────────────────────────────

#[test]
fn historical_source_must_contain_every_current_exception_exactly() {
    let person = Uuid::new_v4();
    let device = Uuid::new_v4();
    let first = exception("grant-a", person, device);
    let second = exception("grant-b", person, device);
    let current = with_exceptions(base_policy(20), vec![first.clone(), second.clone()]);
    let cas = Some(20);

    let exact = with_exceptions(base_policy(3), vec![first.clone(), second.clone()]);
    assert_ok(
        enforce_historical_exception_transition(&current, &exact, cas),
        "historical source carrying every current exception",
    );

    // Containment is by value, not by position: reordering a historical source
    // still preserves every current approval.
    let reordered = with_exceptions(base_policy(3), vec![second.clone(), first.clone()]);
    assert_ok(
        enforce_historical_exception_transition(&current, &reordered, cas),
        "historical source with reordered but intact current exceptions",
    );

    // An extra approval passes here; the ledger check decides if it is valid.
    let extended = with_exceptions(
        base_policy(3),
        vec![
            first.clone(),
            second.clone(),
            exception("grant-c", person, device),
        ],
    );
    assert_ok(
        enforce_historical_exception_transition(&current, &extended, cas),
        "historical source with an extra exception",
    );

    let dropped = with_exceptions(base_policy(3), vec![first.clone()]);
    assert_conflict(
        enforce_historical_exception_transition(&current, &dropped, cas),
        "selected source drops current exception approvals",
        "historical source dropping a current exception",
    );

    let mut rewritten = first.clone();
    rewritten.expires_at += Duration::minutes(1);
    let rewritten_source = with_exceptions(base_policy(3), vec![rewritten, second.clone()]);
    assert_conflict(
        enforce_historical_exception_transition(&current, &rewritten_source, cas),
        "selected source drops current exception approvals",
        "historical source rewriting a current exception payload",
    );
}

#[test]
fn historical_exception_transition_requires_matching_cas_when_current_is_protected() {
    let grant = exception("grant-1", Uuid::new_v4(), Uuid::new_v4());
    let current = with_exceptions(base_policy(20), vec![grant.clone()]);
    let source = with_exceptions(base_policy(3), vec![grant]);

    assert_conflict(
        enforce_historical_exception_transition(&current, &source, None),
        "expected_revision is required for protected policy layers",
        "historical selection without CAS",
    );
    assert_conflict(
        enforce_historical_exception_transition(&current, &source, Some(19)),
        "expected revision is stale",
        "historical selection with stale CAS",
    );
    assert_ok(
        enforce_historical_exception_transition(&current, &source, Some(20)),
        "historical selection with matching CAS",
    );
}
