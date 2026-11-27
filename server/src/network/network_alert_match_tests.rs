//! Source-only unit inventory; register as a sibling test module when the lead
//! wires network_alert_dto/network_alert_match into network/mod.rs.

use super::network_alert_dto::*;
use super::network_alert_match::*;
use serde_json::{json, Value};
use uuid::Uuid;

fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn body(condition: Value) -> Value {
    json!({"family":"network", "name":"Family alert", "enabled":true,
        "scope":{"kind":"household"}, "condition":condition,
        "recipient_binding_ids":[id(9)]})
}

fn rule(condition: Value) -> ValidatedNetworkRule {
    parse_rule(&serde_json::to_vec(&body(condition)).unwrap()).unwrap()
}

fn keyword(target: &str, pattern: &str, case_insensitive: bool) -> Value {
    json!({"kind":"keyword","target":target,"pattern":pattern,
        "match_mode":"substring","case_insensitive":case_insensitive})
}

fn dns(
    device: Option<Uuid>,
    decision: ObservedDecision,
    category: CategoryEvidence,
) -> MatchObservation {
    MatchObservation::from_retained(
        NetworkSourceKey::Dns {
            household_id: id(1),
            event_id: id(2),
        },
        device,
        RetainedObservation::Dns {
            host: "news.example.test".into(),
        },
        decision,
        category,
    )
    .unwrap()
}

fn http(path: RetainedPath) -> MatchObservation {
    MatchObservation::from_retained(
        NetworkSourceKey::Proxy {
            household_id: id(1),
            gateway_id: id(3),
            event_id: id(2),
        },
        None,
        RetainedObservation::Http {
            visibility: HttpVisibility::InspectedHttps,
            host: "news.example.test".into(),
            origin: "https://news.example.test".into(),
            path,
        },
        ObservedDecision::Allowed,
        CategoryEvidence::Unknown,
    )
    .unwrap()
}

fn known(basis: CategoryBasis) -> CategoryEvidence {
    CategoryEvidence::Known {
        provenance: ServerCategoryEvidence::from_server_classifier(
            "adult".into(),
            "owned-domain-catalog".into(),
            7,
            "entry-42".into(),
            basis,
        )
        .unwrap(),
    }
}

fn outcome(rule: ValidatedNetworkRule, event: &MatchObservation) -> MatchOutcome {
    evaluate_rules(id(1), &[rule], event).unwrap()[0]
}

#[test]
fn closed_shapes_reject_unknown_fields_at_every_rule_level_and_regex() {
    let base = body(keyword("host", "example", true));
    for (level, field) in [
        ("root", "household_id"),
        ("root", "screenshots"),
        ("root", "agent_id"),
        ("root", "headers"),
        ("scope", "person_id"),
        ("condition", "query"),
        ("condition", "body"),
        ("condition", "category"),
    ] {
        let mut candidate = base.clone();
        if level == "root" {
            candidate[field] = json!("untrusted");
        } else {
            candidate[level][field] = json!("untrusted");
        }
        assert!(
            parse_rule(&serde_json::to_vec(&candidate).unwrap()).is_err(),
            "{level}/{field}"
        );
    }
    let mut regex = base.clone();
    regex["condition"]["match_mode"] = json!("regex");
    assert!(parse_rule(&serde_json::to_vec(&regex).unwrap()).is_err());
    for scope in [
        json!({"kind":"all"}),
        json!({"kind":"agent","agent_id":id(2)}),
        json!({"kind":"person","person_id":id(2)}),
    ] {
        let mut candidate = base.clone();
        candidate["scope"] = scope;
        assert!(parse_rule(&serde_json::to_vec(&candidate).unwrap()).is_err());
    }
}

#[test]
fn byte_limits_cooldown_and_binding_ids_are_bounded() {
    let base = body(keyword("host", &"x".repeat(MAX_PATTERN_BYTES), true));
    for name in ["", "   "] {
        let mut value = base.clone();
        value["name"] = json!(name);
        assert!(parse_rule(&serde_json::to_vec(&value).unwrap()).is_err());
    }
    assert_eq!(
        parse_rule(&serde_json::to_vec(&base).unwrap())
            .unwrap()
            .settings()
            .cooldown_secs,
        300
    );
    for secs in [0, MAX_COOLDOWN_SECS] {
        let mut value = base.clone();
        value["cooldown_secs"] = json!(secs);
        assert!(parse_rule(&serde_json::to_vec(&value).unwrap()).is_ok());
    }
    for secs in [json!(-1), json!(86401), json!(1.5)] {
        let mut value = base.clone();
        value["cooldown_secs"] = secs;
        assert!(parse_rule(&serde_json::to_vec(&value).unwrap()).is_err());
    }
    let mut value = base.clone();
    value["condition"]["pattern"] = json!("é".repeat(129));
    assert!(parse_rule(&serde_json::to_vec(&value).unwrap()).is_err());
    value["condition"]["pattern"] = json!("é".repeat(128));
    assert!(parse_rule(&serde_json::to_vec(&value).unwrap()).is_ok());
    value = base.clone();
    value["name"] = json!("é".repeat(41));
    assert!(parse_rule(&serde_json::to_vec(&value).unwrap()).is_err());
    for bindings in [
        json!([id(9), id(9)]),
        json!([Uuid::nil()]),
        json!(["https://notify.test"]),
        json!(vec![id(9); MAX_RECIPIENT_BINDINGS + 1]),
    ] {
        value = base.clone();
        value["recipient_binding_ids"] = bindings;
        assert!(parse_rule(&serde_json::to_vec(&value).unwrap()).is_err());
    }
    assert!(parse_rule(&vec![b' '; MAX_RULE_BODY_BYTES + 1]).is_err());
}

#[test]
fn unsafe_keywords_origins_paths_and_noncanonical_aliases_are_rejected() {
    for pattern in [
        "",
        "  ",
        "https://a.test",
        "x?auth=x",
        "x#fragment",
        "user@host",
        "cookie",
        "x\n",
    ] {
        assert!(
            parse_rule(&serde_json::to_vec(&body(keyword("host", pattern, true))).unwrap())
                .is_err(),
            "{pattern:?}"
        );
    }
    for path in [
        "/x?auth=x",
        "/x#fragment",
        "/oauth/token",
        "/a/../b",
        "/%61",
        "/x%2Fy",
        "/x%3ay",
        "//elsewhere",
    ] {
        let value = body(json!({"kind":"path","host":"example.test","path":path,"mode":"exact"}));
        assert!(
            parse_rule(&serde_json::to_vec(&value).unwrap()).is_err(),
            "{path}"
        );
    }
    for origin in [
        "https://USER@example.test",
        "https://example.test/?x=1",
        "https://example.test/path",
        "https://EXAMPLE.test",
        "https://example.test:443",
        "https://example.test#x",
    ] {
        let value = body(json!({"kind":"url","origin":origin,"path":"/feed","mode":"exact"}));
        assert!(
            parse_rule(&serde_json::to_vec(&value).unwrap()).is_err(),
            "{origin}"
        );
    }
}

#[test]
fn agentless_household_scope_and_literal_keyword_case_semantics() {
    let event = dns(None, ObservedDecision::Allowed, CategoryEvidence::Unknown);
    assert!(matches!(
        outcome(rule(keyword("host", "EXAMPLE", true)), &event),
        MatchOutcome::Matched {
            field: MatchedField::Host
        }
    ));
    assert_eq!(
        outcome(rule(keyword("host", "EXAMPLE", false)), &event),
        MatchOutcome::NotMatched
    );
    let mut scoped = body(keyword("host", "example", true));
    scoped["scope"] = json!({"kind":"device","device_id":id(5)});
    let scoped = parse_rule(&serde_json::to_vec(&scoped).unwrap()).unwrap();
    assert_eq!(outcome(scoped.clone(), &event), MatchOutcome::NotMatched);
    assert!(matches!(
        outcome(
            scoped,
            &dns(
                Some(id(5)),
                ObservedDecision::Allowed,
                CategoryEvidence::Unknown
            )
        ),
        MatchOutcome::Matched { .. }
    ));
    let mut disabled = body(keyword("host", "example", true));
    disabled["enabled"] = json!(false);
    assert_eq!(
        outcome(
            parse_rule(&serde_json::to_vec(&disabled).unwrap()).unwrap(),
            &event
        ),
        MatchOutcome::NotMatched
    );
}

#[test]
fn domain_suffix_is_label_bounded_and_exact_is_exact() {
    let event = dns(None, ObservedDecision::Unknown, CategoryEvidence::Unknown);
    for (host, mode, expected) in [
        ("example.test", "suffix", true),
        ("example.test", "exact", false),
        ("ample.test", "suffix", false),
        ("news.example.test", "exact", true),
    ] {
        assert_eq!(
            matches!(
                outcome(
                    rule(json!({"kind":"domain","host":host,"mode":mode})),
                    &event
                ),
                MatchOutcome::Matched { .. }
            ),
            expected
        );
    }
}

#[test]
fn path_prefix_preserves_segments_host_and_exact_encoded_bytes() {
    for (actual, mode, expected) in [
        ("/feed", "segment_prefix", true),
        ("/feed/x", "segment_prefix", true),
        ("/feedback", "segment_prefix", false),
        ("/feed/x", "exact", false),
        ("/feed", "exact", true),
    ] {
        let r = rule(json!({"kind":"path","host":"news.example.test","path":"/feed","mode":mode}));
        assert_eq!(
            matches!(
                outcome(r, &http(RetainedPath::Available(actual.into()))),
                MatchOutcome::Matched { .. }
            ),
            expected
        );
    }
    let event = http(RetainedPath::Available("/feed/x".into()));
    assert_eq!(
        outcome(
            rule(json!({"kind":"path","host":"other.test","path":"/feed","mode":"segment_prefix"})),
            &event
        ),
        MatchOutcome::NotMatched
    );
    let encoded = http(RetainedPath::Available("/x%3Ay".into()));
    assert_eq!(
        outcome(
            rule(json!({"kind":"path","host":"news.example.test","path":"/x:y","mode":"exact"})),
            &encoded
        ),
        MatchOutcome::NotMatched
    );
}

#[test]
fn url_requires_canonical_origin_including_scheme_and_port() {
    let event = http(RetainedPath::Available("/feed/x".into()));
    for (origin, expected) in [
        ("https://news.example.test", true),
        ("http://news.example.test", false),
        ("https://news.example.test:8443", false),
        ("https://other.test", false),
    ] {
        let r = rule(json!({"kind":"url","origin":origin,"path":"/feed","mode":"segment_prefix"}));
        assert_eq!(
            matches!(
                outcome(r, &event),
                MatchOutcome::Matched {
                    field: MatchedField::Url
                }
            ),
            expected
        );
    }
}

#[test]
fn missing_redacted_and_dns_paths_are_not_evaluable_never_fabricated() {
    let events = [
        http(RetainedPath::Redacted),
        http(RetainedPath::Unavailable),
        dns(None, ObservedDecision::Allowed, CategoryEvidence::Unknown),
    ];
    for event in events {
        for condition in [
            keyword("observable_path", "feed", true),
            json!({"kind":"path","host":"news.example.test","path":"/","mode":"segment_prefix"}),
            json!({"kind":"url","origin":"https://news.example.test","path":"/","mode":"exact"}),
        ] {
            assert_eq!(
                outcome(rule(condition), &event),
                MatchOutcome::NotEvaluable {
                    reason: UnevaluableReason::ObservablePathUnavailable
                }
            );
        }
    }
    let event = http(RetainedPath::Available("/Feed".into()));
    assert!(matches!(
        outcome(rule(keyword("observable_path", "feed", true)), &event),
        MatchOutcome::Matched {
            field: MatchedField::ObservablePath
        }
    ));
}

#[test]
fn blocked_category_requires_blocked_observation_and_server_provenance() {
    let r = rule(json!({"kind":"blocked_category","category_key":"adult"}));
    for decision in [ObservedDecision::Allowed, ObservedDecision::Unknown] {
        assert_eq!(
            outcome(
                r.clone(),
                &dns(None, decision, known(CategoryBasis::Domain))
            ),
            MatchOutcome::NotEvaluable {
                reason: UnevaluableReason::BlockedDecisionRequired
            }
        );
    }
    assert_eq!(
        outcome(
            r.clone(),
            &dns(None, ObservedDecision::Blocked, CategoryEvidence::Unknown)
        ),
        MatchOutcome::NotEvaluable {
            reason: UnevaluableReason::KnownCategoryRequired
        }
    );
    assert!(matches!(
        outcome(
            r,
            &dns(
                None,
                ObservedDecision::Blocked,
                known(CategoryBasis::Domain)
            )
        ),
        MatchOutcome::Matched {
            field: MatchedField::BlockedCategory
        }
    ));
    assert_eq!(
        outcome(
            rule(json!({"kind":"blocked_category","category_key":"gambling"})),
            &dns(
                None,
                ObservedDecision::Blocked,
                known(CategoryBasis::Domain)
            )
        ),
        MatchOutcome::NotMatched
    );
    assert!(ServerCategoryEvidence::from_server_classifier(
        "adult".into(),
        "".into(),
        1,
        "e".into(),
        CategoryBasis::Domain
    )
    .is_err());
    assert!(ServerCategoryEvidence::from_server_classifier(
        "adult".into(),
        "catalog".into(),
        0,
        "e".into(),
        CategoryBasis::Domain
    )
    .is_err());
}

#[test]
fn retained_source_boundary_rejects_wrong_kind_host_visibility_and_category_basis() {
    let key = NetworkSourceKey::Dns {
        household_id: id(1),
        event_id: id(2),
    };
    assert!(MatchObservation::from_retained(
        key.clone(),
        None,
        RetainedObservation::Dns {
            host: "news.example.test".into()
        },
        ObservedDecision::Blocked,
        known(CategoryBasis::SafeUrlPrefix)
    )
    .is_err());
    let http_value = RetainedObservation::Http {
        visibility: HttpVisibility::InspectedHttps,
        host: "other.test".into(),
        origin: "https://news.example.test".into(),
        path: RetainedPath::Unavailable,
    };
    assert!(MatchObservation::from_retained(
        key,
        None,
        http_value.clone(),
        ObservedDecision::Unknown,
        CategoryEvidence::Unknown
    )
    .is_err());
    let proxy_key = NetworkSourceKey::Proxy {
        household_id: id(1),
        gateway_id: id(3),
        event_id: id(2),
    };
    assert!(MatchObservation::from_retained(
        proxy_key.clone(),
        None,
        http_value,
        ObservedDecision::Unknown,
        CategoryEvidence::Unknown
    )
    .is_err());
    for (visibility, path, category) in [
        (
            HttpVisibility::PlainHttp,
            RetainedPath::Unavailable,
            CategoryEvidence::Unknown,
        ),
        (
            HttpVisibility::InspectedHttps,
            RetainedPath::Redacted,
            known(CategoryBasis::SafeUrlPrefix),
        ),
        (
            HttpVisibility::InspectedHttps,
            RetainedPath::Available("/x?query=1".into()),
            CategoryEvidence::Unknown,
        ),
    ] {
        assert!(MatchObservation::from_retained(
            proxy_key.clone(),
            None,
            RetainedObservation::Http {
                visibility,
                host: "news.example.test".into(),
                origin: "https://news.example.test".into(),
                path
            },
            ObservedDecision::Blocked,
            category
        )
        .is_err());
    }
}

#[test]
fn household_check_and_rule_budget_precede_matching() {
    let event = dns(None, ObservedDecision::Allowed, CategoryEvidence::Unknown);
    let r = rule(keyword("host", "example", true));
    assert!(evaluate_rules(id(99), &[r.clone()], &event).is_err());
    assert!(evaluate_rules(Uuid::nil(), &[r.clone()], &event).is_err());
    assert_eq!(evaluate_rules(id(1), &[], &event).unwrap(), vec![]);
    assert_eq!(
        evaluate_rules(id(1), &vec![r.clone(); 64], &event)
            .unwrap()
            .len(),
        64
    );
    assert!(evaluate_rules(id(1), &vec![r; 65], &event).is_err());
}

#[test]
fn source_identity_is_dns_household_event_but_proxy_includes_gateway() {
    let a = NetworkSourceKey::Dns {
        household_id: id(1),
        event_id: id(2),
    };
    let p = NetworkSourceKey::Proxy {
        household_id: id(1),
        gateway_id: id(3),
        event_id: id(2),
    };
    let q = NetworkSourceKey::Proxy {
        household_id: id(1),
        gateway_id: id(4),
        event_id: id(2),
    };
    assert_ne!(a, p);
    assert_ne!(p, q);
    assert!(MatchObservation::from_retained(
        NetworkSourceKey::Dns {
            household_id: Uuid::nil(),
            event_id: id(2)
        },
        None,
        RetainedObservation::Dns {
            host: "example.test".into()
        },
        ObservedDecision::Unknown,
        CategoryEvidence::Unknown
    )
    .is_err());
}

#[test]
fn canonical_host_and_path_byte_boundaries_are_enforced() {
    let host = format!(
        "{}.{}.{}.{}",
        "a".repeat(63),
        "b".repeat(63),
        "c".repeat(63),
        "d".repeat(61)
    );
    assert_eq!(host.len(), MAX_HOST_BYTES);
    assert!(validate_host(&host).is_ok());
    assert!(validate_host(&format!("{host}e")).is_err());
    let path = format!("/{}", "a".repeat(MAX_PATH_BYTES - 1));
    assert!(validate_path(&path).is_ok());
    assert!(validate_path(&format!("{path}a")).is_err());
    assert!(validate_origin(&format!("https://{}", "a".repeat(MAX_ORIGIN_BYTES))).is_err());
    assert_eq!(
        KeywordLimits::default().observable_path_bytes,
        MAX_PATH_BYTES
    );
    // No decoding or regex engine: punctuation is ordinary literal text.
    assert_eq!(
        outcome(
            rule(keyword("host", ".*", true)),
            &dns(None, ObservedDecision::Allowed, CategoryEvidence::Unknown)
        ),
        MatchOutcome::NotMatched
    );
}

#[test]
fn observable_http_sources_support_paths_and_owned_url_category_evidence() {
    for (visibility, origin) in [
        (HttpVisibility::PlainHttp, "http://news.example.test"),
        (HttpVisibility::InspectedHttps, "https://news.example.test"),
    ] {
        let event = MatchObservation::from_retained(
            NetworkSourceKey::Proxy {
                household_id: id(1),
                gateway_id: id(3),
                event_id: id(2),
            },
            Some(id(5)),
            RetainedObservation::Http {
                visibility,
                host: "news.example.test".into(),
                origin: origin.into(),
                path: RetainedPath::Available("/feed".into()),
            },
            ObservedDecision::Blocked,
            known(CategoryBasis::SafeUrlPrefix),
        )
        .unwrap();
        assert!(matches!(
            outcome(rule(keyword("observable_path", "feed", false)), &event),
            MatchOutcome::Matched {
                field: MatchedField::ObservablePath
            }
        ));
        assert!(matches!(
            outcome(
                rule(json!({"kind":"blocked_category","category_key":"adult"})),
                &event
            ),
            MatchOutcome::Matched {
                field: MatchedField::BlockedCategory
            }
        ));
    }
}
