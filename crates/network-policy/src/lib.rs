//! Pure network policy model and evaluator (no I/O, no runtime).
//!
//! This crate owns the shared contracts for Household / Person / Device /
//! Assignment / Session / Connection / Policy / Decision / Event. Protocol
//! workers consume it; it never consumes them.

pub mod eval;
pub mod http_policy;
pub mod model;

pub use eval::{evaluate, requires_http_inspection, EvaluationContext};
pub use model::*;

/// Longest retention of network events. Unlike other retention settings there is
/// no `0 = unlimited` here.
pub const MAX_NETWORK_EVENT_RETENTION_SECS: u64 = 30 * 24 * 60 * 60;

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};
    use std::collections::BTreeMap;
    use uuid::Uuid;

    fn ts(s: &str) -> DateTime<Utc> {
        chrono::DateTime::parse_from_rfc3339(s)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn rule(id: &str, effect: Effect, suffix: &str) -> Rule {
        Rule {
            id: id.to_owned(),
            effect,
            matcher: RuleMatcher::DomainSuffix(suffix.to_owned()),
            schedule: None,
            reason: format!("{id} applied"),
        }
    }

    struct Fixture {
        household: Household,
        parent: Person,
        pc: Device,
        tablet: Device,
        tv: Device,
        assignment: Assignment,
        dns: Connection,
        proxy: Connection,
    }

    fn fixture(now: chrono::DateTime<Utc>) -> Fixture {
        let household_id = Uuid::new_v4();
        let household = Household {
            id: household_id,
            name: "Test household".into(),
            timezone: "Australia/Sydney".into(),
        };
        let parent = Person {
            id: Uuid::new_v4(),
            household_id,
            display_name: "Parent".into(),
            login_links: vec!["oidc:parent".into()],
        };
        let pc = Device {
            id: Uuid::new_v4(),
            household_id,
            label: "Shared Windows PC".into(),
            kind: DeviceKind::PersonalComputer,
            shared: true,
            default_profile: "family".into(),
            capabilities: [
                Capability::DomainFiltering,
                Capability::UrlFiltering,
                Capability::DecryptableHttps,
            ]
            .into_iter()
            .collect(),
        };
        let tablet = Device {
            id: Uuid::new_v4(),
            household_id,
            label: "Shared tablet".into(),
            kind: DeviceKind::Tablet,
            shared: true,
            default_profile: "family".into(),
            capabilities: [Capability::DomainFiltering].into_iter().collect(),
        };
        let tv = Device {
            id: Uuid::new_v4(),
            household_id,
            label: "Lounge TV".into(),
            kind: DeviceKind::Tv,
            shared: true,
            default_profile: "household_tv".into(),
            capabilities: [Capability::DomainFiltering].into_iter().collect(),
        };
        let assignment = Assignment {
            id: Uuid::new_v4(),
            person_id: parent.id,
            device_id: pc.id,
            role: AssignmentRole::Owner,
            active: true,
        };
        let dns = Connection {
            id: Uuid::new_v4(),
            device_id: pc.id,
            kind: ConnectionKind::Dns,
            enrolled_identity: None,
            capabilities: [Capability::DomainFiltering].into_iter().collect(),
            last_seen: now,
            status: ConnectionStatus::Active,
        };
        let proxy = Connection {
            id: Uuid::new_v4(),
            device_id: pc.id,
            kind: ConnectionKind::Proxy,
            enrolled_identity: Some("proxy-credential-pc".into()),
            capabilities: [Capability::UrlFiltering, Capability::DecryptableHttps]
                .into_iter()
                .collect(),
            last_seen: now,
            status: ConnectionStatus::Active,
        };
        Fixture {
            household,
            parent,
            pc,
            tablet,
            tv,
            assignment,
            dns,
            proxy,
        }
    }

    fn policy(
        f: &Fixture,
        now: chrono::DateTime<Utc>,
        _extra: Vec<Rule>,
        exceptions: Vec<Exception>,
    ) -> Policy {
        let mut profiles = BTreeMap::new();
        profiles.insert(
            "family".to_owned(),
            vec![rule("family-deny-social", Effect::Deny, "social.example")],
        );
        profiles.insert(
            "household_tv".to_owned(),
            vec![rule("tv-deny-ads", Effect::Deny, "ads.example")],
        );
        let mut person_rules = BTreeMap::new();
        person_rules.insert(
            f.parent.id,
            vec![rule("parent-allow-social", Effect::Allow, "social.example")],
        );
        Policy {
            device_profile_assignments: None,
            household_id: f.household.id,
            revision: 1,
            baseline: vec![rule("safety-malware", Effect::Deny, "malware.example")],
            device_profiles: profiles,
            person_rules,
            exceptions,
            default_effect: Effect::Deny,
            timezone: f.household.timezone.clone(),
            stale_after_secs: 3600,
            event_retention_secs: 7 * 24 * 3600,
            published_at: now,
        }
    }

    fn session(
        f: &Fixture,
        person: Option<PersonId>,
        source: SessionSource,
        assurance: Assurance,
        now: chrono::DateTime<Utc>,
    ) -> Session {
        Session {
            id: Uuid::new_v4(),
            device_id: f.pc.id,
            verified_person: person,
            source,
            assurance,
            started_at: now - chrono::Duration::minutes(1),
            expires_at: now + chrono::Duration::minutes(15),
            revoked: false,
        }
    }

    #[test]
    fn verified_pc_session_applies_person_rules_but_assertion_does_not() {
        let now = ts("2026-11-26T10:00:00Z");
        let f = fixture(now);
        let p = policy(&f, now, vec![], vec![]);
        let verified = session(
            &f,
            Some(f.parent.id),
            SessionSource::AgentOsUser,
            Assurance::Verified,
            now,
        );
        let asserted = session(
            &f,
            Some(f.parent.id),
            SessionSource::ParentAssertion,
            Assurance::Asserted,
            now,
        );
        let action = Action::HttpRequest {
            host: "www.social.example".into(),
            path: "/feed".into(),
        };

        let ctx_verified = EvaluationContext {
            now,
            device: &f.pc,
            session: Some(&verified),
            assignments: std::slice::from_ref(&f.assignment),
            connections: &[f.dns.clone(), f.proxy.clone()],
            action: action.clone(),
            heartbeat_ttl_secs: 90,
        };
        let d = evaluate(&p, &ctx_verified);
        assert!(d.allow, "verified parent session should allow: {d:?}");
        assert_eq!(d.source, DecisionSource::VerifiedPerson);
        assert_eq!(
            d.effective_identity,
            EffectiveIdentity::VerifiedPerson(f.parent.id)
        );

        let ctx_asserted = EvaluationContext {
            now,
            device: &f.pc,
            session: Some(&asserted),
            assignments: std::slice::from_ref(&f.assignment),
            connections: &[f.dns.clone(), f.proxy.clone()],
            action: action.clone(),
            heartbeat_ttl_secs: 90,
        };
        let d = evaluate(&p, &ctx_asserted);
        assert!(
            !d.allow,
            "a profile selection/assertion must not grant person rules"
        );
        assert_eq!(d.source, DecisionSource::DeviceDefault);
        assert_eq!(d.effective_identity, EffectiveIdentity::SharedDevice);
    }

    #[test]
    fn unknown_and_shared_devices_do_not_inherit_owner_rules() {
        let now = ts("2026-11-26T10:00:00Z");
        let f = fixture(now);
        let p = policy(&f, now, vec![], vec![]);
        let personal_pc = Device {
            shared: false,
            ..f.pc.clone()
        };
        let action = Action::HttpRequest {
            host: "www.social.example".into(),
            path: "/".into(),
        };
        let ctx = EvaluationContext {
            now,
            device: &personal_pc,
            session: None,
            assignments: std::slice::from_ref(&f.assignment),
            connections: std::slice::from_ref(&f.dns),
            action,
            heartbeat_ttl_secs: 90,
        };
        let d = evaluate(&p, &ctx);
        assert!(!d.allow);
        assert_eq!(d.source, DecisionSource::DeviceDefault);
        assert_eq!(d.effective_identity, EffectiveIdentity::Unknown);
        assert!(!matches!(
            d.effective_identity,
            EffectiveIdentity::VerifiedPerson(_)
        ));
    }

    #[test]
    fn tv_has_explicit_unknown_viewer_and_no_fabricated_person() {
        let now = ts("2026-11-26T10:00:00Z");
        let f = fixture(now);
        let p = policy(&f, now, vec![], vec![]);
        let tv_dns = Connection {
            id: Uuid::new_v4(),
            device_id: f.tv.id,
            kind: ConnectionKind::Dns,
            enrolled_identity: None,
            capabilities: [Capability::DomainFiltering].into_iter().collect(),
            last_seen: now,
            status: ConnectionStatus::Active,
        };
        let ctx = EvaluationContext {
            now,
            device: &f.tv,
            session: None,
            assignments: &[],
            connections: &[tv_dns],
            action: Action::HttpRequest {
                host: "ads.example".into(),
                path: "/".into(),
            },
            heartbeat_ttl_secs: 90,
        };
        let d = evaluate(&p, &ctx);
        assert!(!d.allow);
        assert_eq!(d.effective_identity, EffectiveIdentity::SharedDevice);
        assert_eq!(
            d.enforcement.get(&Capability::DomainFiltering),
            Some(&EnforcementStatus::Enforced)
        );
        assert_eq!(
            d.enforcement.get(&Capability::DecryptableHttps),
            Some(&EnforcementStatus::Unsupported)
        );
    }

    #[test]
    fn exception_expires_and_returns_to_device_default() {
        let now = ts("2026-11-26T10:00:00Z");
        let f = fixture(now);
        let exception = Exception {
            id: "parent-scoped-exception".into(),
            approver: f.parent.id,
            approved_at: now,
            scope: ExceptionScope::DeviceAction {
                device_id: f.tablet.id,
                action: ActionKind::Http,
            },
            rules: vec![rule(
                "exception-allow-social",
                Effect::Allow,
                "social.example",
            )],
            expires_at: now + chrono::Duration::minutes(30),
            revoked_at: None,
        };
        let p = policy(&f, now, vec![], vec![exception]);
        let action = Action::HttpRequest {
            host: "social.example".into(),
            path: "/".into(),
        };
        let during = now + chrono::Duration::minutes(10);
        let after = now + chrono::Duration::minutes(31);
        let ctx_during = EvaluationContext {
            now: during,
            device: &f.tablet,
            session: None,
            assignments: &[],
            connections: &[],
            action: action.clone(),
            heartbeat_ttl_secs: 90,
        };
        let ctx_after = EvaluationContext {
            now: after,
            device: &f.tablet,
            session: None,
            assignments: &[],
            connections: &[],
            action,
            heartbeat_ttl_secs: 90,
        };
        assert_eq!(
            evaluate(&p, &ctx_during).source,
            DecisionSource::AuthorizedException
        );
        let d = evaluate(&p, &ctx_after);
        assert!(!d.allow);
        assert_eq!(d.source, DecisionSource::DeviceDefault);
    }

    #[test]
    fn overlapping_exceptions_prefer_deny_and_ignore_inapplicable_denies() {
        let now = ts("2026-11-26T10:00:00Z");
        let f = fixture(now);
        let make_exception = |id: &str, effect| Exception {
            id: id.into(),
            approver: f.parent.id,
            approved_at: now,
            scope: ExceptionScope::Device(f.tablet.id),
            rules: vec![rule(id, effect, "social.example")],
            expires_at: now + chrono::Duration::minutes(30),
            revoked_at: None,
        };
        let allow = make_exception("allow-social", Effect::Allow);
        let deny = make_exception("deny-social", Effect::Deny);
        let mut expired = deny.clone();
        expired.expires_at = now;
        let mut revoked = deny.clone();
        revoked.revoked_at = Some(now);
        let mut unscoped = deny.clone();
        unscoped.scope = ExceptionScope::Device(f.pc.id);
        let mut future = deny.clone();
        future.approved_at = now + chrono::Duration::minutes(1);
        let ctx = EvaluationContext {
            now,
            device: &f.tablet,
            session: None,
            assignments: &[],
            connections: &[],
            action: Action::DnsResolve {
                name: "social.example".into(),
            },
            heartbeat_ttl_secs: 90,
        };
        for exceptions in [vec![allow.clone(), deny.clone()], vec![deny, allow.clone()]] {
            let p = policy(&f, now, vec![], exceptions);
            let result = evaluate(&p, &ctx);
            assert!(!result.allow);
            assert_eq!(result.reason_code, "exception_deny");
            assert_eq!(result.source, DecisionSource::AuthorizedException);
            assert_eq!(result.applied_rule.as_deref(), Some("deny-social"));
        }
        let later_allow = make_exception("later-allow", Effect::Allow);
        for exceptions in [
            vec![allow.clone()],
            vec![allow.clone(), later_allow],
            vec![expired, revoked, unscoped, future, allow],
        ] {
            let p = policy(&f, now, vec![], exceptions);
            let result = evaluate(&p, &ctx);
            assert!(result.allow);
            assert_eq!(result.reason_code, "exception_allow");
            assert_eq!(result.source, DecisionSource::AuthorizedException);
            assert_eq!(result.applied_rule.as_deref(), Some("allow-social"));
        }
    }

    #[test]
    fn safety_baseline_is_non_overridable() {
        let now = ts("2026-11-26T10:00:00Z");
        let f = fixture(now);
        let exception = Exception {
            id: "bad-override".into(),
            approver: f.parent.id,
            approved_at: now,
            scope: ExceptionScope::Device(f.pc.id),
            rules: vec![rule("allow-everything", Effect::Allow, "example")],
            expires_at: now + chrono::Duration::hours(1),
            revoked_at: None,
        };
        let p = policy(&f, now, vec![], vec![exception]);
        let ctx = EvaluationContext {
            now,
            device: &f.pc,
            session: None,
            assignments: &[],
            connections: &[],
            action: Action::DnsResolve {
                name: "cdn.malware.example".into(),
            },
            heartbeat_ttl_secs: 90,
        };
        let d = evaluate(&p, &ctx);
        assert!(!d.allow);
        assert_eq!(d.source, DecisionSource::SafetyBaseline);
    }

    #[test]
    fn explicit_local_configuration_does_not_expire_after_a_day() {
        let now = ts("2026-11-26T10:00:00Z");
        let f = fixture(now);
        let mut p = policy(&f, now - chrono::Duration::days(365), vec![], vec![]);
        p.default_effect = Effect::Allow;
        let ctx = EvaluationContext {
            now,
            device: &f.pc,
            session: None,
            assignments: &[],
            connections: &[],
            action: Action::DnsResolve {
                name: "example.org".into(),
            },
            heartbeat_ttl_secs: 90,
        };
        let expired = evaluate(&p, &ctx);
        assert!(!expired.allow, "positive lifetime still expires");
        assert_eq!(expired.source, DecisionSource::StalePolicyFailClosed);
        p.stale_after_secs = 0;
        assert!(
            evaluate(&p, &ctx).allow,
            "explicit local choices persist until changed"
        );
    }

    #[test]
    fn offline_connections_report_offline_instead_of_protected() {
        let now = ts("2026-11-26T10:00:00Z");
        let f = fixture(now);
        let p = policy(&f, now, vec![], vec![]);
        let offline_dns = Connection {
            last_seen: now - chrono::Duration::hours(1),
            ..f.dns.clone()
        };
        let ctx = EvaluationContext {
            now,
            device: &f.pc,
            session: None,
            assignments: &[],
            connections: &[offline_dns],
            action: Action::DnsResolve {
                name: "example.org".into(),
            },
            heartbeat_ttl_secs: 90,
        };
        let d = evaluate(&p, &ctx);
        assert_eq!(
            d.enforcement.get(&Capability::DomainFiltering),
            Some(&EnforcementStatus::Offline)
        );
    }

    fn scheduled_policy(interval: &str, timezone: &str, at: DateTime<Utc>) -> (Fixture, Policy) {
        let f = fixture(at);
        let mut p = policy(&f, at, vec![], vec![]);
        p.default_effect = Effect::Allow;
        p.device_profiles.insert(
            "family".into(),
            vec![Rule {
                id: "window".into(),
                effect: Effect::Deny,
                matcher: RuleMatcher::Any,
                schedule: Some(Schedule {
                    weekdays: vec![0, 1, 2, 3, 4, 5, 6],
                    start_minute: interval.parse::<u32>().unwrap(),
                    end_minute: interval.parse::<u32>().unwrap() + 60,
                    timezone: timezone.into(),
                }),
                reason: "scheduled deny".into(),
            }],
        );
        (f, p)
    }

    #[test]
    fn overnight_schedule_uses_the_local_start_day() {
        // Use local weekdays in Perth, including Monday morning while it is
        // still Sunday in UTC. Exercise deny and allow rules at either edge.
        for effect in [Effect::Deny, Effect::Allow] {
            for (instant, active) in [
                ("2026-11-22T17:00:00Z", false), // Monday 01:00
                ("2026-11-23T13:59:59Z", false), // Monday 21:59:59
                ("2026-11-23T14:00:00Z", true),  // Monday 22:00
                ("2026-11-23T17:00:00Z", true),  // Tuesday 01:00
                ("2026-11-23T21:59:59Z", true),  // Tuesday 05:59:59
                ("2026-11-23T22:00:00Z", false), // Tuesday 06:00
                ("2026-11-24T14:00:00Z", false), // Tuesday 22:00
            ] {
                let at = ts(instant);
                let (f, mut p) = scheduled_policy("1320", "Australia/Perth", at);
                p.default_effect = if effect == Effect::Deny {
                    Effect::Allow
                } else {
                    Effect::Deny
                };
                let rule = &mut p.device_profiles.get_mut("family").unwrap()[0];
                rule.effect = effect;
                let schedule = rule.schedule.as_mut().unwrap();
                schedule.weekdays = vec![0];
                schedule.end_minute = 360;
                let ctx = EvaluationContext {
                    now: at,
                    device: &f.pc,
                    session: None,
                    assignments: &[],
                    connections: &[],
                    action: Action::DnsResolve {
                        name: "example.org".into(),
                    },
                    heartbeat_ttl_secs: 90,
                };
                let result = evaluate(&p, &ctx);
                assert_eq!(
                    result.allow,
                    if active {
                        effect == Effect::Allow
                    } else {
                        p.default_effect == Effect::Allow
                    },
                    "{effect:?} at {instant}"
                );
                assert_eq!(result.applied_rule.as_deref(), active.then_some("window"));
            }
        }
    }

    #[test]
    fn fold_window_covers_both_occurrences_and_gap_window_is_inactive() {
        // Sydney falls back at 03:00 DST -> 02:00 AEST on 2026-04-05.
        // The 02:00-03:00 window covers BOTH 15:30Z and 16:30Z: the more
        // restrictive interpretation, so no accidental permissive hour.
        for instant in ["2026-04-04T15:30:00Z", "2026-04-04T16:30:00Z"] {
            let at = ts(instant);
            let (f, p) = scheduled_policy("120", "Australia/Sydney", at);
            let ctx = EvaluationContext {
                now: at,
                device: &f.pc,
                session: None,
                assignments: &[],
                connections: &[],
                action: Action::DnsResolve {
                    name: "example.org".into(),
                },
                heartbeat_ttl_secs: 90,
            };
            assert!(
                !evaluate(&p, &ctx).allow,
                "fold instant {instant} must stay denied"
            );
        }
        let at = ts("2026-04-04T17:30:00Z");
        let (f, p) = scheduled_policy("120", "Australia/Sydney", at);
        let ctx = EvaluationContext {
            now: at,
            device: &f.pc,
            session: None,
            assignments: &[],
            connections: &[],
            action: Action::DnsResolve {
                name: "example.org".into(),
            },
            heartbeat_ttl_secs: 90,
        };
        assert!(
            evaluate(&p, &ctx).allow,
            "outside the fold window must be allowed"
        );

        // Sydney springs forward 02:00 -> 03:00 on 2026-10-04; 02:30 does not
        // exist, so start resolves to 03:00 and the window collapses to zero.
        let at = ts("2026-10-03T16:30:00Z");
        let (f, p) = scheduled_policy("120", "Australia/Sydney", at);
        let ctx = EvaluationContext {
            now: at,
            device: &f.pc,
            session: None,
            assignments: &[],
            connections: &[],
            action: Action::DnsResolve {
                name: "example.org".into(),
            },
            heartbeat_ttl_secs: 90,
        };
        assert!(evaluate(&p, &ctx).allow, "gap window must not deny");

        let at = ts("2026-11-26T10:00:00Z");
        let (f, p) = scheduled_policy("120", "Mars/Olympus", at);
        let ctx = EvaluationContext {
            now: at,
            device: &f.pc,
            session: None,
            assignments: &[],
            connections: &[],
            action: Action::DnsResolve {
                name: "example.org".into(),
            },
            heartbeat_ttl_secs: 90,
        };
        assert!(
            evaluate(&p, &ctx).allow,
            "invalid timezone must make schedule inactive"
        );
    }

    #[test]
    fn cross_household_policy_never_allows() {
        let now = ts("2026-11-26T10:00:00Z");
        let f = fixture(now);
        let mut p = policy(&f, now, vec![], vec![]);
        p.default_effect = Effect::Allow;
        p.household_id = Uuid::new_v4();
        let ctx = EvaluationContext {
            now,
            device: &f.pc,
            session: None,
            assignments: &[],
            connections: &[],
            action: Action::DnsResolve {
                name: "example.org".into(),
            },
            heartbeat_ttl_secs: 90,
        };
        let d = evaluate(&p, &ctx);
        assert!(!d.allow);
        assert_eq!(d.reason_code, "household_mismatch");
    }

    fn path_rule(id: &str, effect: Effect, host: &str, path: &str, prefix: bool) -> Rule {
        Rule {
            id: id.to_owned(),
            effect,
            matcher: if prefix {
                RuleMatcher::HttpPathPrefix {
                    host: host.to_owned(),
                    path: path.to_owned(),
                }
            } else {
                RuleMatcher::HttpPathExact {
                    host: host.to_owned(),
                    path: path.to_owned(),
                }
            },
            schedule: None,
            reason: format!("{id} applied"),
        }
    }

    fn http_action(host: &str, path: &str) -> Action {
        Action::HttpRequest {
            host: host.to_owned(),
            path: path.to_owned(),
        }
    }

    fn http_ctx(f: &Fixture, now: DateTime<Utc>, action: Action) -> EvaluationContext<'_> {
        EvaluationContext {
            now,
            device: &f.pc,
            session: None,
            assignments: &[],
            connections: &[],
            action,
            heartbeat_ttl_secs: 90,
        }
    }

    #[test]
    fn http_path_exact_is_byte_exact_case_sensitive_and_host_scoped() {
        let exact = RuleMatcher::HttpPathExact {
            host: "social.example".into(),
            path: "/feed".into(),
        };
        assert!(exact.matches(&http_action("social.example", "/feed")));
        // Host canonicalisation matches the existing domain semantics: ASCII
        // case and one trailing dot are ignored.
        assert!(exact.matches(&http_action("SOCIAL.EXAMPLE.", "/feed")));
        // Path bytes are compared exactly and case-sensitively; no decoding,
        // slash folding or trailing-slash tolerance happens in the matcher.
        assert!(!exact.matches(&http_action("social.example", "/Feed")));
        assert!(!exact.matches(&http_action("social.example", "/feed/")));
        assert!(!exact.matches(&http_action("social.example", "/feed/x")));
        // A different host never matches, even with identical path bytes.
        assert!(!exact.matches(&http_action("other.example", "/feed")));
        // The matcher does not parse a query: the adapter supplies a canonical
        // path with the query already removed. A query-bearing string is just
        // different bytes and does not match.
        assert!(!exact.matches(&http_action("social.example", "/feed?x=1")));

        // Reserved escapes stay encoded bytes; they are never decoded here.
        let escaped = RuleMatcher::HttpPathExact {
            host: "social.example".into(),
            path: "/a%2Fb".into(),
        };
        assert!(escaped.matches(&http_action("social.example", "/a%2Fb")));
        assert!(!escaped.matches(&http_action("social.example", "/a/b")));
    }

    #[test]
    fn http_path_prefix_matches_only_on_segment_boundaries() {
        let root = RuleMatcher::HttpPathPrefix {
            host: "social.example".into(),
            path: "/".into(),
        };
        assert!(root.matches(&http_action("social.example", "/")));
        assert!(root.matches(&http_action("social.example", "/feed/x")));
        assert!(!root.matches(&http_action("social.example", "feed")));
        let prefix = RuleMatcher::HttpPathPrefix {
            host: "social.example".into(),
            path: "/feed".into(),
        };
        for path in ["/feed", "/feed/", "/feed/x", "/feed/x/y"] {
            assert!(
                prefix.matches(&http_action("social.example", path)),
                "{path}"
            );
        }
        for path in ["/feedback", "/feedX", "/fee", "/", "/feed-x"] {
            assert!(
                !prefix.matches(&http_action("social.example", path)),
                "{path} must not match"
            );
        }
        assert!(!prefix.matches(&http_action("other.example", "/feed/x")));
        assert!(!prefix.matches(&http_action("social.example", "/Feed/x")));

        // A trailing slash on the configured prefix is ignored, so a deny
        // rule cannot silently under-match a real child path.
        let prefix_slash = RuleMatcher::HttpPathPrefix {
            host: "social.example".into(),
            path: "/feed/".into(),
        };
        assert!(prefix_slash.matches(&http_action("social.example", "/feed")));
        assert!(prefix_slash.matches(&http_action("social.example", "/feed/x")));
        assert!(!prefix_slash.matches(&http_action("social.example", "/feedback")));
    }

    #[test]
    fn http_path_matchers_never_match_dns_app_or_screentime() {
        let matchers = [
            RuleMatcher::HttpPathExact {
                host: "social.example".into(),
                path: "/feed".into(),
            },
            RuleMatcher::HttpPathPrefix {
                host: "social.example".into(),
                path: "/feed".into(),
            },
        ];
        let non_http = [
            Action::DnsResolve {
                name: "social.example".into(),
            },
            Action::AppLaunch {
                exe: "/usr/bin/social".into(),
            },
            Action::ScreenTime,
        ];
        for matcher in &matchers {
            for action in &non_http {
                assert!(!matcher.matches(action), "{matcher:?} matched {action:?}");
            }
        }
        // Existing domain semantics are untouched by the new variants.
        assert!(RuleMatcher::HostExact("social.example".into()).matches(&non_http[0]));
        assert!(RuleMatcher::DomainSuffix("example".into()).matches(&non_http[0]));
        assert!(RuleMatcher::Any.matches(&non_http[2]));
    }

    #[test]
    fn path_rules_obey_same_layer_deny_precedence_and_non_overridable_baseline() {
        let now = ts("2026-11-26T10:00:00Z");
        let f = fixture(now);
        let action = http_action("social.example", "/feed/x");

        // Within one layer a matching deny wins over a matching allow, in
        // either declaration order.
        for reversed in [false, true] {
            let mut p = policy(&f, now, vec![], vec![]);
            let mut rules = vec![
                path_rule("path-allow", Effect::Allow, "social.example", "/feed", true),
                path_rule(
                    "path-deny",
                    Effect::Deny,
                    "social.example",
                    "/feed/x",
                    false,
                ),
            ];
            if reversed {
                rules.reverse();
            }
            p.device_profiles.insert("family".into(), rules);
            let d = evaluate(&p, &http_ctx(&f, now, action.clone()));
            assert!(!d.allow);
            assert_eq!(d.applied_rule.as_deref(), Some("path-deny"));
        }

        // An inapplicable deny (different host) must not block the allow.
        let mut p = policy(&f, now, vec![], vec![]);
        p.device_profiles.insert(
            "family".into(),
            vec![
                path_rule("path-allow", Effect::Allow, "social.example", "/feed", true),
                path_rule(
                    "path-deny-elsewhere",
                    Effect::Deny,
                    "other.example",
                    "/feed",
                    true,
                ),
            ],
        );
        let d = evaluate(&p, &http_ctx(&f, now, action.clone()));
        assert!(d.allow);
        assert_eq!(d.applied_rule.as_deref(), Some("path-allow"));

        // A safety-baseline path deny is not overridden by an exception allow.
        let mut exception = Exception {
            id: "path-exception".into(),
            approver: f.parent.id,
            approved_at: now,
            scope: ExceptionScope::Device(f.pc.id),
            rules: vec![path_rule(
                "exception-allow",
                Effect::Allow,
                "social.example",
                "/feed",
                true,
            )],
            expires_at: now + chrono::Duration::hours(1),
            revoked_at: None,
        };
        let mut p = policy(&f, now, vec![], vec![exception.clone()]);
        p.baseline = vec![path_rule(
            "baseline-deny",
            Effect::Deny,
            "social.example",
            "/feed",
            true,
        )];
        let d = evaluate(&p, &http_ctx(&f, now, action.clone()));
        assert!(!d.allow);
        assert_eq!(d.source, DecisionSource::SafetyBaseline);
        assert_eq!(d.applied_rule.as_deref(), Some("baseline-deny"));

        // The same exception allow applies once the conflicting baseline is
        // removed, and stays out when its device scope does not match.
        let mut p = policy(&f, now, vec![], vec![exception.clone()]);
        p.baseline = vec![];
        p.device_profiles.insert(
            "family".into(),
            vec![path_rule(
                "device-deny",
                Effect::Deny,
                "social.example",
                "/feed",
                true,
            )],
        );
        let d = evaluate(&p, &http_ctx(&f, now, action.clone()));
        assert!(d.allow);
        assert_eq!(d.source, DecisionSource::AuthorizedException);
        assert_eq!(d.applied_rule.as_deref(), Some("exception-allow"));

        exception.scope = ExceptionScope::Device(f.tablet.id);
        let p = policy(&f, now, vec![], vec![exception]);
        let d = evaluate(&p, &http_ctx(&f, now, action));
        assert!(!d.allow);
        assert_eq!(d.source, DecisionSource::DeviceDefault);
    }
    #[test]
    fn homepage_path_denial_does_not_fabricate_a_connect_path() {
        let now = ts("2026-11-26T10:00:00Z");
        let f = fixture(now);
        let mut p = policy(&f, now, vec![], vec![]);
        p.device_profiles.insert(
            f.pc.default_profile.clone(),
            vec![
                rule("domain-allow", Effect::Allow, "social.example"),
                Rule {
                    id: "homepage-deny".into(),
                    effect: Effect::Deny,
                    matcher: RuleMatcher::HttpPathExact {
                        host: "social.example".into(),
                        path: "/".into(),
                    },
                    schedule: None,
                    reason: "homepage".into(),
                },
            ],
        );
        let connect = http_ctx(
            &f,
            now,
            Action::HttpConnect {
                host: "social.example".into(),
            },
        );
        assert!(evaluate(&p, &connect).allow);
        assert!(requires_http_inspection(&p, &connect));
        assert!(!evaluate(&p, &http_ctx(&f, now, http_action("social.example", "/"))).allow);
        assert!(
            evaluate(
                &p,
                &http_ctx(&f, now, http_action("social.example", "/feed"))
            )
            .allow
        );
        assert!(!requires_http_inspection(
            &p,
            &http_ctx(
                &f,
                now,
                Action::DnsResolve {
                    name: "social.example".into()
                }
            )
        ));
        p.baseline
            .push(rule("domain-deny", Effect::Deny, "social.example"));
        assert!(!evaluate(&p, &connect).allow);
    }

    fn managed_policy(f: &Fixture, now: DateTime<Utc>) -> Policy {
        let mut p = policy(f, now, vec![], vec![]);
        p.device_profiles.insert(
            "family".into(),
            vec![rule("old-local-open", Effect::Allow, "games.example")],
        );
        p.device_profiles.insert(
            "limited".into(),
            vec![
                rule("fallback-games", Effect::Deny, "games.example"),
                rule("fallback-social", Effect::Deny, "social.example"),
            ],
        );
        p.device_profiles.insert(
            "school".into(),
            vec![rule("managed-open", Effect::Allow, "games.example")],
        );
        p.device_profile_assignments = Some(DeviceProfileAssignments {
            by_device: BTreeMap::new(),
            fallback_profile: "limited".into(),
        });
        p
    }

    #[test]
    fn managed_selection_and_unassignment_never_return_to_local_allow() {
        let now = ts("2026-11-26T10:00:00Z");
        let f = fixture(now);
        let mut p = managed_policy(&f, now);
        let ctx = http_ctx(&f, now, http_action("games.example", "/"));
        assert!(p.validate_device_profile_assignments().is_ok());
        assert!(!evaluate(&p, &ctx).allow);
        p.device_profile_assignments
            .as_mut()
            .unwrap()
            .by_device
            .insert(f.pc.id, "school".into());
        let assigned = evaluate(&p, &ctx);
        assert!(assigned.allow);
        assert_eq!(assigned.effective_identity, EffectiveIdentity::SharedDevice);
        p.device_profile_assignments
            .as_mut()
            .unwrap()
            .by_device
            .remove(&f.pc.id);
        assert!(!evaluate(&p, &ctx).allow);
        p.device_profile_assignments = None;
        assert!(
            evaluate(&p, &ctx).allow,
            "None retains legacy local selection"
        );
    }

    #[test]
    fn managed_unknown_and_nil_devices_keep_explicit_fallback_and_identity() {
        let now = ts("2026-11-26T10:00:00Z");
        let f = fixture(now);
        let p = managed_policy(&f, now);
        for id in [Uuid::nil(), Uuid::new_v4()] {
            let mut device = f.pc.clone();
            device.id = id;
            device.shared = false;
            let mut ctx = http_ctx(&f, now, http_action("games.example", "/"));
            ctx.device = &device;
            let result = evaluate(&p, &ctx);
            assert!(!result.allow);
            assert_eq!(result.effective_identity, EffectiveIdentity::Unknown);
        }
    }

    #[test]
    fn invalid_managed_references_reject_even_unused_entries_and_exception_allows() {
        let now = ts("2026-11-26T10:00:00Z");
        let f = fixture(now);
        let original = managed_policy(&f, now);
        let mut variants = Vec::new();
        let mut p = original.clone();
        p.device_profile_assignments
            .as_mut()
            .unwrap()
            .fallback_profile = "absent".into();
        variants.push(p);
        let mut p = original.clone();
        p.device_profile_assignments
            .as_mut()
            .unwrap()
            .by_device
            .insert(Uuid::new_v4(), "absent".into());
        variants.push(p);
        let mut p = original.clone();
        p.device_profile_assignments
            .as_mut()
            .unwrap()
            .by_device
            .insert(Uuid::nil(), "school".into());
        variants.push(p);
        let mut p = original.clone();
        p.default_effect = Effect::Allow;
        variants.push(p);
        let mut p = original;
        p.device_profile_assignments
            .as_mut()
            .unwrap()
            .fallback_profile = "school".into();
        variants.push(p);
        for mut p in variants {
            p.exceptions.push(Exception {
                id: "exception".into(),
                approver: f.parent.id,
                approved_at: now,
                scope: ExceptionScope::Device(f.pc.id),
                rules: vec![rule("allow", Effect::Allow, "games.example")],
                expires_at: now + chrono::Duration::minutes(5),
                revoked_at: None,
            });
            assert!(p.validate_device_profile_assignments().is_err());
            assert_eq!(
                evaluate(&p, &http_ctx(&f, now, http_action("games.example", "/"))).reason_code,
                "invalid_managed_device_profiles"
            );
        }
    }

    #[test]
    fn managed_map_cap_is_checked_without_unbounded_selection() {
        let now = ts("2026-11-26T10:00:00Z");
        let f = fixture(now);
        let mut p = managed_policy(&f, now);
        let map = &mut p.device_profile_assignments.as_mut().unwrap().by_device;
        for n in 1..=MAX_DEVICE_PROFILE_ASSIGNMENTS {
            map.insert(Uuid::from_u128(n as u128), "school".into());
        }
        assert!(p.validate_device_profile_assignments().is_ok());
        p.device_profile_assignments
            .as_mut()
            .unwrap()
            .by_device
            .insert(Uuid::from_u128(257), "school".into());
        assert!(p.validate_device_profile_assignments().is_err());
    }

    #[test]
    fn managed_fallback_keeps_verified_person_precedence_but_not_assertions() {
        let now = ts("2026-11-26T10:00:00Z");
        let f = fixture(now);
        let p = managed_policy(&f, now);
        let verified = session(
            &f,
            Some(f.parent.id),
            SessionSource::AgentOsUser,
            Assurance::Verified,
            now,
        );
        let asserted = Session {
            assurance: Assurance::Asserted,
            ..verified.clone()
        };
        let mismatched = Session {
            device_id: f.tablet.id,
            ..verified.clone()
        };
        let mut ctx = http_ctx(&f, now, http_action("social.example", "/"));
        ctx.assignments = std::slice::from_ref(&f.assignment);
        ctx.session = Some(&verified);
        assert_eq!(evaluate(&p, &ctx).source, DecisionSource::VerifiedPerson);
        assert!(evaluate(&p, &ctx).allow);
        ctx.session = Some(&asserted);
        let result = evaluate(&p, &ctx);
        assert!(!result.allow);
        assert_eq!(result.effective_identity, EffectiveIdentity::SharedDevice);
        ctx.session = Some(&mismatched);
        assert!(!evaluate(&p, &ctx).allow);
    }

    #[test]
    fn managed_fallback_keeps_exception_baseline_and_stale_precedence() {
        let now = ts("2026-11-26T10:00:00Z");
        let f = fixture(now);
        let mut p = managed_policy(&f, now);
        p.exceptions.push(Exception {
            id: "exception".into(),
            approver: f.parent.id,
            approved_at: now,
            scope: ExceptionScope::Device(f.pc.id),
            rules: vec![rule("temporary-open", Effect::Allow, "games.example")],
            expires_at: now + chrono::Duration::minutes(30),
            revoked_at: None,
        });
        let ctx = http_ctx(&f, now, http_action("games.example", "/"));
        assert_eq!(
            evaluate(&p, &ctx).source,
            DecisionSource::AuthorizedException
        );
        p.baseline
            .push(rule("final-deny", Effect::Deny, "games.example"));
        assert_eq!(evaluate(&p, &ctx).source, DecisionSource::SafetyBaseline);
        p.baseline.pop();
        for mode in 0..3 {
            let mut candidate = p.clone();
            if mode == 0 {
                candidate.exceptions[0].revoked_at = Some(now);
            }
            if mode == 1 {
                candidate.exceptions[0].expires_at = now;
            }
            if mode == 2 {
                candidate.exceptions[0].scope = ExceptionScope::Device(f.tablet.id);
            }
            assert!(!evaluate(&candidate, &ctx).allow);
        }
        let later = http_ctx(
            &f,
            now + chrono::Duration::seconds(3601),
            http_action("games.example", "/"),
        );
        assert_eq!(
            evaluate(&p, &later).source,
            DecisionSource::StalePolicyFailClosed
        );
    }

    #[test]
    fn managed_scheduled_fallback_deny_stays_closed_outside_windows_and_dst_fold() {
        let now = ts("2026-11-01T05:00:00Z");
        let f = fixture(now);
        let mut p = managed_policy(&f, now);
        p.stale_after_secs = 86400;
        p.device_profiles.get_mut("limited").unwrap()[0].schedule = Some(Schedule {
            weekdays: vec![6],
            start_minute: 60,
            end_minute: 120,
            timezone: "America/New_York".into(),
        });
        for instant in ["2026-11-01T05:30:00Z", "2026-11-01T06:30:00Z"] {
            let result = evaluate(
                &p,
                &http_ctx(&f, ts(instant), http_action("games.example", "/")),
            );
            assert!(!result.allow);
            assert_eq!(result.source, DecisionSource::DeviceDefault);
        }
        let result = evaluate(
            &p,
            &http_ctx(
                &f,
                ts("2026-11-01T07:30:00Z"),
                http_action("games.example", "/"),
            ),
        );
        assert!(!result.allow);
        assert_eq!(result.source, DecisionSource::HouseholdDefault);
    }

    #[test]
    fn managed_http_inspection_preflight_uses_same_profile_as_evaluation() {
        let now = ts("2026-11-26T10:00:00Z");
        let f = fixture(now);
        let mut p = managed_policy(&f, now);
        p.device_profiles.get_mut("school").unwrap().push(path_rule(
            "path-deny",
            Effect::Deny,
            "games.example",
            "/restricted",
            true,
        ));
        let ctx = http_ctx(
            &f,
            now,
            Action::HttpConnect {
                host: "games.example".into(),
            },
        );
        assert!(!requires_http_inspection(&p, &ctx));
        p.device_profile_assignments
            .as_mut()
            .unwrap()
            .by_device
            .insert(f.pc.id, "school".into());
        assert!(requires_http_inspection(&p, &ctx));
        assert!(evaluate(&p, &ctx).allow);
        assert!(
            !evaluate(
                &p,
                &http_ctx(&f, now, http_action("games.example", "/restricted/child"))
            )
            .allow
        );
    }

    #[test]
    fn managed_name_bounds_and_invalid_inspection_are_fail_closed() {
        let now = ts("2026-11-26T10:00:00Z");
        let f = fixture(now);
        for name in [
            String::new(),
            "x".repeat(65),
            "has space".to_owned(),
            "control\n".to_owned(),
            "non-ascii-é".to_owned(),
        ] {
            let mut p = managed_policy(&f, now);
            p.device_profiles.insert(name.clone(), Vec::new());
            p.device_profile_assignments
                .as_mut()
                .unwrap()
                .fallback_profile = name;
            assert!(p.validate_device_profile_assignments().is_err());
            assert!(!evaluate(&p, &http_ctx(&f, now, http_action("games.example", "/"))).allow);
            assert!(requires_http_inspection(
                &p,
                &http_ctx(
                    &f,
                    now,
                    Action::HttpConnect {
                        host: "games.example".into()
                    }
                )
            ));
            assert!(!requires_http_inspection(
                &p,
                &http_ctx(
                    &f,
                    now,
                    Action::DnsResolve {
                        name: "games.example".into()
                    }
                )
            ));
        }
    }
}
