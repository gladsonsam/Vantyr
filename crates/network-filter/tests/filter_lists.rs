//! Real-backend tests: Hickory blocklist matching, `adblock` domain rules and
//! bounded hostname regex rules. All fixtures are synthetic and local; no live
//! feed or HTTP is involved.

use std::str::FromStr;

use hickory_server::proto::rr::{Name, RecordType};
use vantyr_network_filter::{
    compile, compile_with_limits, CompileError, DiagnosticKind, FilterOutcome, Limits, ListFormat,
    ListSource, ServiceCatalog, ServiceDefinition, ServiceDomain, REGEX_RESERVATION_PER_RULE,
};

fn name(value: &str) -> Name {
    Name::from_str(value).expect("valid test name")
}

fn hosts_source<'a>(id: &str, text: &'a [u8]) -> ListSource<'a> {
    ListSource {
        id: id.to_owned(),
        format: ListFormat::Hosts,
        bytes: text,
        source_url: None,
    }
}

fn abp_source<'a>(id: &str, text: &'a [u8]) -> ListSource<'a> {
    ListSource {
        id: id.to_owned(),
        format: ListFormat::Abp,
        bytes: text,
        source_url: None,
    }
}

#[test]
fn hosts_exact_wildcard_address_prefixes_and_label_boundaries() {
    const TEXT: &[u8] = b"\
# a comment
example.com
0.0.0.0 blocked.test
127.0.0.1 hosts.test
::1 v6.test
*.wild.test
localhost
example.com
";
    let snapshot = compile(7, &[hosts_source("hosts", TEXT)], None, &[]).unwrap();
    assert_eq!(snapshot.revision(), 7);
    assert_eq!(
        snapshot.lists()[0].accepted_rules,
        5,
        "duplicates are deduplicated upstream"
    );

    for blocked in [
        "example.com.",
        "blocked.test.",
        "hosts.test.",
        "v6.test.",
        "a.wild.test.",
    ] {
        assert_eq!(
            snapshot.evaluate(&name(blocked), RecordType::A),
            FilterOutcome::Block {
                evidence: vantyr_network_filter::Evidence {
                    source_id: "hosts".to_owned(),
                    source_kind: vantyr_network_filter::SourceKind::List,
                    rule: None,
                    note: "upstream blocklist exposes no matched entry; list id is authoritative",
                }
            },
            "{blocked} must be blocked"
        );
    }
    for allowed in [
        "www.example.com.",
        "notexample.com.",
        "wild.test.",
        "a.wild.test.evil.test.",
        "localhost.",
    ] {
        assert_eq!(
            snapshot.evaluate(&name(allowed), RecordType::A),
            FilterOutcome::NoMatch,
            "{allowed} must not match a different label boundary"
        );
    }
}

#[test]
fn canonicalisation_and_explicit_query_types() {
    const TEXT: &[u8] = "bücher.example\n0.0.0.0 Mixed.Case.TEST\n".as_bytes();
    let snapshot = compile(1, &[hosts_source("idna", TEXT)], None, &[]).unwrap();
    for blocked in [
        "bücher.example.",
        "xn--bcher-kva.example.",
        "MIXED.case.test.",
    ] {
        assert!(
            matches!(
                snapshot.evaluate(&name(blocked), RecordType::A),
                FilterOutcome::Block { .. }
            ),
            "{blocked} must canonicalise to a blocked host"
        );
    }
    for qtype in [
        RecordType::A,
        RecordType::AAAA,
        RecordType::CNAME,
        RecordType::TXT,
        RecordType::SVCB,
        RecordType::HTTPS,
        RecordType::ANY,
    ] {
        assert!(matches!(
            snapshot.evaluate(&name("bücher.example."), qtype),
            FilterOutcome::Block { .. }
        ));
    }
    assert_eq!(
        snapshot.evaluate(&name("bücher.example."), RecordType::MX),
        FilterOutcome::NoMatch,
        "unsupported query types must not gain list semantics"
    );
}

#[test]
fn invalid_utf8_empty_and_malformed_candidates_are_rejected() {
    let bad_utf8 = [0x66, 0x6f, 0x6f, 0xff];
    assert!(matches!(
        compile(1, &[hosts_source("bad", &bad_utf8)], None, &[]),
        Err(CompileError::InvalidInput(_))
    ));

    assert!(matches!(
        compile(1, &[hosts_source("empty", b"\n# only comments\n")], None, &[]),
        Err(CompileError::Rejected(ref diagnostics))
            if diagnostics.iter().any(|d| d.kind == DiagnosticKind::EmptySource)
    ));

    for malformed in [b"bad..name\n".as_slice(), b"*.com\n".as_slice()] {
        match compile(1, &[hosts_source("bad", malformed)], None, &[]) {
            Err(CompileError::Rejected(diagnostics)) => assert!(
                diagnostics
                    .iter()
                    .any(|d| d.kind == DiagnosticKind::Malformed),
                "expected a malformed diagnostic for {:?}",
                std::str::from_utf8(malformed).unwrap()
            ),
            Ok(_) => panic!("candidate should be rejected"),
            Err(other) => panic!("unexpected error: {other:?}"),
        }
    }
}

#[test]
fn bounds_duplicate_ids_and_determinism() {
    const A: &[u8] = b"a.example\n";
    const B: &[u8] = b"b.example\n";
    let limited = Limits {
        max_lists: 1,
        ..Limits::default()
    };
    assert!(matches!(
        compile_with_limits(
            1,
            &[hosts_source("a", A), hosts_source("b", B)],
            None,
            &[],
            &limited
        ),
        Err(CompileError::Limit(_))
    ));

    let tiny = Limits {
        max_rules: 1,
        max_total_bytes: 64,
        ..Limits::default()
    };
    assert!(matches!(
        compile_with_limits(
            1,
            &[hosts_source("a", A), hosts_source("b", B)],
            None,
            &[],
            &tiny
        ),
        Err(CompileError::Limit(_))
    ));

    let duplicate = compile(
        1,
        &[hosts_source("same", A), hosts_source("same", B)],
        None,
        &[],
    );
    assert!(matches!(duplicate, Err(CompileError::InvalidInput(_))));

    let forward = compile(9, &[hosts_source("a", A), hosts_source("b", B)], None, &[]).unwrap();
    let reverse = compile(9, &[hosts_source("b", B), hosts_source("a", A)], None, &[]).unwrap();
    assert_eq!(forward.lists(), reverse.lists(), "metadata is sorted by id");
    for blocked in ["a.example.", "b.example."] {
        assert_eq!(
            forward.evaluate(&name(blocked), RecordType::A),
            reverse.evaluate(&name(blocked), RecordType::A)
        );
    }
}

#[test]
fn source_url_is_metadata_only() {
    let source = ListSource {
        id: "meta".to_owned(),
        format: ListFormat::Hosts,
        bytes: b"meta.test\n",
        source_url: Some("https://lists.invalid/block.txt".to_owned()),
    };
    let snapshot = compile(1, &[source], None, &[]).unwrap();
    assert_eq!(
        snapshot.lists()[0].source_url.as_deref(),
        Some("https://lists.invalid/block.txt")
    );
    assert!(matches!(
        snapshot.evaluate(&name("meta.test."), RecordType::A),
        FilterOutcome::Block { .. }
    ));
}

#[test]
fn abp_domain_rules_exception_and_upstream_important_precedence() {
    const TEXT: &[u8] = b"\
! list comment
||ads.example^
@@||ads.example^
||video.test^
||promo.test^
@@||promo.test^
||ads.example^$important
";
    let snapshot = compile(3, &[abp_source("abp", TEXT)], None, &[]).unwrap();

    let important = snapshot.evaluate(&name("ads.example."), RecordType::A);
    match important {
        FilterOutcome::Block { evidence } => {
            assert_eq!(evidence.source_id, "abp");
            assert_eq!(evidence.rule.as_deref(), Some("||ads.example^$important"));
            assert!(evidence.note.contains("important"));
        }
        other => panic!("important must win over @@: {other:?}"),
    }
    match snapshot.evaluate(&name("promo.test."), RecordType::A) {
        FilterOutcome::AllowException { evidence } => {
            assert_eq!(evidence.rule.as_deref(), Some("@@||promo.test^"));
        }
        other => panic!("exception must allow within the list layer: {other:?}"),
    }
    match snapshot.evaluate(&name("sub.video.test."), RecordType::A) {
        FilterOutcome::Block { evidence } => {
            assert_eq!(evidence.rule.as_deref(), Some("||video.test^"));
        }
        other => panic!("plain domain rule must block: {other:?}"),
    }
    for allowed in [
        "notvideo.test.",
        "video.test.evil.test.",
        "ads.example.evil.test.",
    ] {
        assert_eq!(
            snapshot.evaluate(&name(allowed), RecordType::A),
            FilterOutcome::NoMatch,
            "{allowed} is a deceptive suffix"
        );
    }
}

#[test]
fn unsupported_abp_rules_are_diagnosed_not_silently_matched() {
    const PREFIX: &[u8] = b"||clean.test^\n";
    let rejected: [&[u8]; 8] = [
        b"||ads.example^\n@@||ads.example^\n||ads.example^$third-party\n",
        b"||ads.example^$script\n",
        b"||ads.example^$image\n",
        b"||ads.example^$dns\n",
        b"||ads.example/path\n",
        b"example.com##.ad\n",
        b"||ads.example\n",
        b"ads.example\n",
    ];
    for (index, extra) in rejected.iter().enumerate() {
        let mut bytes = PREFIX.to_vec();
        bytes.extend_from_slice(extra);
        match compile(1, &[abp_source("abp", &bytes)], None, &[]) {
            Err(CompileError::Rejected(diagnostics)) => assert!(
                diagnostics
                    .iter()
                    .all(|d| d.kind == DiagnosticKind::Unsupported)
                    && !diagnostics.is_empty(),
                "case {index} must report Unsupported only"
            ),
            Ok(_) => panic!("case {index} must be rejected"),
            Err(other) => panic!("case {index}: unexpected error {other:?}"),
        }
    }
}

#[test]
fn abp_exception_does_not_weaken_a_hosts_block_into_an_allow() {
    let snapshot = compile(
        1,
        &[
            hosts_source("hosts", b"both.test\n"),
            abp_source("abp", b"||both.test^\n@@||both.test^\n||clean.test^\n"),
        ],
        None,
        &[],
    )
    .unwrap();
    let outcome = snapshot.evaluate(&name("both.test."), RecordType::A);
    assert!(
        matches!(outcome, FilterOutcome::AllowException { .. }),
        "list-layer exception stays an AllowException, never a grant against baseline"
    );
    let metadata = snapshot.lists();
    assert_eq!(metadata[0].id, "abp");
    assert_eq!(metadata[1].id, "hosts");
    assert_eq!(metadata.len(), 2);
}

#[test]
fn hostname_regex_anchors_case_trailing_dot_and_idna() {
    const TEXT: &[u8] = b"\
/^ads\\.example$/
/^xn--bcher-kva\\.example$/
/^http:\\/\\//
/^catalog\\.test\\/$/
/unanchored\\.test/
";
    let snapshot = compile(3, &[abp_source("rx", TEXT)], None, &[]).unwrap();

    match snapshot.evaluate(&name("ads.example."), RecordType::A) {
        FilterOutcome::Block { evidence } => {
            assert_eq!(evidence.source_id, "rx");
            assert_eq!(
                evidence.source_kind,
                vantyr_network_filter::SourceKind::List
            );
            assert_eq!(evidence.rule.as_deref(), Some("/^ads\\.example$/"));
            assert_eq!(evidence.note, "hostname regex rule");
        }
        other => panic!("anchored regex must block: {other:?}"),
    }
    for blocked in [
        "ADS.Example.",
        "ads.example",
        "bücher.example.",
        "XN--BCHER-KVA.EXAMPLE.",
        "foo.unanchored.test.",
        "unanchored.test.evil.test.",
    ] {
        assert!(
            matches!(
                snapshot.evaluate(&name(blocked), RecordType::A),
                FilterOutcome::Block { .. }
            ),
            "{blocked} must match a canonical hostname regex"
        );
    }
    for allowed in [
        "sub.ads.example.",
        "ads.example.evil.test.",
        "catalog.test.",
        "plain.test.",
    ] {
        assert_eq!(
            snapshot.evaluate(&name(allowed), RecordType::A),
            FilterOutcome::NoMatch,
            "{allowed} must not match an anchored regex or a URL-shaped pattern"
        );
    }
    for qtype in [
        RecordType::A,
        RecordType::AAAA,
        RecordType::CNAME,
        RecordType::TXT,
        RecordType::SVCB,
        RecordType::HTTPS,
        RecordType::ANY,
    ] {
        assert!(matches!(
            snapshot.evaluate(&name("ads.example."), qtype),
            FilterOutcome::Block { .. }
        ));
    }
    assert_eq!(
        snapshot.evaluate(&name("ads.example."), RecordType::MX),
        FilterOutcome::NoMatch,
        "regex rules must not add semantics to unsupported query types"
    );
}

#[test]
fn hostname_regex_block_exception_and_important_precedence() {
    const TEXT: &[u8] = b"\
||ads.example^
/^ads\\.example$/
@@/^rewards\\.ads\\.example$/
/^video\\.test$/$important
@@/^video\\.test$/
||news.test^$important
@@/^news\\.test$/
/^promo\\.test$/
@@/^promo\\.test$/
";
    let snapshot = compile(4, &[abp_source("abp", TEXT)], None, &[]).unwrap();

    match snapshot.evaluate(&name("ads.example."), RecordType::A) {
        FilterOutcome::Block { evidence } => {
            // On an equal rank the already-accepted domain rule wins.
            assert_eq!(evidence.rule.as_deref(), Some("||ads.example^"));
        }
        other => panic!("plain block must win with stable evidence: {other:?}"),
    }
    match snapshot.evaluate(&name("rewards.ads.example."), RecordType::A) {
        FilterOutcome::AllowException { evidence } => {
            assert_eq!(
                evidence.rule.as_deref(),
                Some("@@/^rewards\\.ads\\.example$/")
            );
        }
        other => panic!("regex exception must beat a plain domain block: {other:?}"),
    }
    match snapshot.evaluate(&name("video.test."), RecordType::A) {
        FilterOutcome::Block { evidence } => {
            assert_eq!(evidence.rule.as_deref(), Some("/^video\\.test$/$important"));
            assert!(evidence.note.contains("important"));
        }
        other => panic!("important regex block must beat an exception: {other:?}"),
    }
    match snapshot.evaluate(&name("news.test."), RecordType::A) {
        FilterOutcome::Block { evidence } => {
            assert_eq!(evidence.rule.as_deref(), Some("||news.test^$important"));
        }
        other => panic!("important domain block must beat a regex exception: {other:?}"),
    }
    match snapshot.evaluate(&name("promo.test."), RecordType::A) {
        FilterOutcome::AllowException { evidence } => {
            assert_eq!(evidence.rule.as_deref(), Some("@@/^promo\\.test$/"));
        }
        other => panic!("regex exception must beat a regex block: {other:?}"),
    }
    assert_eq!(
        snapshot.evaluate(&name("video.test.evil.test."), RecordType::A),
        FilterOutcome::NoMatch,
        "anchors stay relative to the whole hostname"
    );
}

#[test]
fn invalid_and_unbounded_regex_rules_are_diagnosed() {
    fn rejected(extra: &str, kind: DiagnosticKind, needle: &str) {
        let mut bytes = b"||ok.test^\n".to_vec();
        bytes.extend_from_slice(extra.as_bytes());
        bytes.push(b'\n');
        match compile(1, &[abp_source("abp", &bytes)], None, &[]) {
            Err(CompileError::Rejected(diagnostics)) => assert!(
                diagnostics
                    .iter()
                    .any(|d| d.kind == kind && d.detail.contains(needle)),
                "expected {kind:?} containing {needle:?}: {diagnostics:?}"
            ),
            other => match other {
                Err(error) => panic!("expected bounded rejection: {error:?}"),
                Ok(_) => panic!("expected bounded rejection: candidate unexpectedly compiled"),
            },
        }
    }

    rejected("/[/", DiagnosticKind::Malformed, "regex compile error");
    rejected("//", DiagnosticKind::Malformed, "empty");
    rejected(
        "/unterminated",
        DiagnosticKind::Malformed,
        "closing delimiter",
    );
    rejected(
        "/foo/$third-party",
        DiagnosticKind::Unsupported,
        "$third-party",
    );
    rejected(
        "@@/foo/$important",
        DiagnosticKind::Unsupported,
        "important exceptions",
    );
    rejected(
        "/foo/bar",
        DiagnosticKind::Malformed,
        "followed by modifiers",
    );
    rejected(
        &format!("/{}/", "a".repeat(201)),
        DiagnosticKind::Limit("regex pattern length".to_owned()),
        "bounded length",
    );

    let mut deep = String::from("/");
    deep.push_str(&"(".repeat(40));
    deep.push('a');
    deep.push_str(&")".repeat(40));
    deep.push('/');
    rejected(&deep, DiagnosticKind::Malformed, "regex compile error");
}

#[test]
fn regex_evidence_is_deterministic_across_source_order() {
    const A: &[u8] = b"||a.example^\n";
    const B: &[u8] = b"/^b\\.example$/\n";
    let forward = compile(1, &[abp_source("a", A), abp_source("b", B)], None, &[]).unwrap();
    let reverse = compile(1, &[abp_source("b", B), abp_source("a", A)], None, &[]).unwrap();
    for snapshot in [&forward, &reverse] {
        match snapshot.evaluate(&name("b.example."), RecordType::A) {
            FilterOutcome::Block { evidence } => {
                assert_eq!(evidence.source_id, "b");
                assert_eq!(evidence.rule.as_deref(), Some("/^b\\.example$/"));
            }
            other => panic!("regex evidence must be stable: {other:?}"),
        }
    }
    assert_eq!(forward.lists()[1].accepted_rules, 1);
}

#[test]
fn regex_exceptions_never_override_a_hard_block() {
    let snapshot = compile(
        1,
        &[
            hosts_source("hosts", b"both.test\n"),
            abp_source("abp", b"@@/^both\\.test$/\n/^other\\.test$/\n"),
        ],
        None,
        &[],
    )
    .unwrap();
    assert!(matches!(
        snapshot.evaluate(&name("both.test."), RecordType::A),
        FilterOutcome::AllowException { .. }
    ));

    let catalog = ServiceCatalog {
        version: "1".to_owned(),
        services: vec![ServiceDefinition {
            id: "svc".to_owned(),
            label: "svc".to_owned(),
            domains: vec![ServiceDomain::Suffix("served.test".to_owned())],
            version: "1".to_owned(),
            source: None,
            evidence: None,
        }],
    };
    let snapshot = compile(
        2,
        &[abp_source(
            "abp",
            b"@@/^served\\.test$/\n/^unrelated\\.test$/\n",
        )],
        Some(&catalog),
        &["svc".to_owned()],
    )
    .unwrap();
    match snapshot.evaluate(&name("served.test."), RecordType::A) {
        FilterOutcome::Block { evidence } => assert_eq!(evidence.source_id, "svc"),
        other => panic!("a service block must outrank a regex exception: {other:?}"),
    }
}

#[test]
fn domain_important_exception_beats_regex_important_block_in_both_orders() {
    // Upstream only reports an exception when a blocking rule also matched,
    // so the domain source carries an ordinary block alongside its important
    // exception. The regex source carries an independent important block.
    const DOMAIN: &[u8] = b"\
||conflict.example^
@@||conflict.example^$important
";
    const REGEX: &[u8] = b"/^conflict\\.example$/$important\n";

    let ordered = [
        [abp_source("a-domain", DOMAIN), abp_source("z-regex", REGEX)],
        [abp_source("a-regex", REGEX), abp_source("z-domain", DOMAIN)],
    ];
    for sources in ordered {
        let snapshot = compile(1, &sources, None, &[]).unwrap();
        match snapshot.evaluate(&name("conflict.example."), RecordType::A) {
            FilterOutcome::AllowException { evidence } => {
                assert_eq!(
                    evidence.rule.as_deref(),
                    Some("@@||conflict.example^$important")
                );
                assert!(evidence.note.contains("important exception"));
            }
            other => {
                panic!("domain important exception must beat a regex important block: {other:?}")
            }
        }
    }
}

#[test]
fn ordinary_exception_does_not_override_an_important_block() {
    // Domain ordinary exception against a regex important block: the block
    // wins in either source order.
    const DOMAIN: &[u8] = b"\
||plain.example^
@@||plain.example^
";
    const REGEX: &[u8] = b"/^plain\\.example$/$important\n";
    let ordered = [
        [abp_source("a", DOMAIN), abp_source("z", REGEX)],
        [abp_source("z", REGEX), abp_source("a", DOMAIN)],
    ];
    for sources in ordered {
        let snapshot = compile(2, &sources, None, &[]).unwrap();
        match snapshot.evaluate(&name("plain.example."), RecordType::A) {
            FilterOutcome::Block { evidence } => {
                assert_eq!(
                    evidence.rule.as_deref(),
                    Some("/^plain\\.example$/$important")
                );
                assert!(evidence.note.contains("important"));
            }
            other => panic!("important regex block must beat an ordinary exception: {other:?}"),
        }
    }
}

#[test]
fn regex_budget_is_global_across_sources_and_exact_budget_is_accepted() {
    let texts: Vec<String> = (0..3)
        .map(|index| format!("/^budget{index}\\.test$/\n"))
        .collect();
    let sources: Vec<ListSource<'_>> = texts
        .iter()
        .enumerate()
        .map(|(index, text)| abp_source(&format!("list-{index}"), text.as_bytes()))
        .collect();
    let work: usize = texts.iter().map(|text| text.trim().len() - 2).sum();

    // Each source is tiny on its own; only the aggregate exceeds the bound.
    let count_limited = Limits {
        max_regex_rules: 2,
        ..Limits::default()
    };
    assert!(
        matches!(
            compile_with_limits(1, &sources, None, &[], &count_limited),
            Err(CompileError::Rejected(diags))
                if diags.iter().any(|d| d.kind == DiagnosticKind::Limit("regex rule count".to_owned()))
                && diags.len() <= count_limited.max_diagnostics
        ),
        "the count budget must be global and bounded"
    );

    let work_limited = Limits {
        max_regex_rules: 3,
        max_regex_work_bytes: work - 1,
        ..Limits::default()
    };
    assert!(
        matches!(
            compile_with_limits(1, &sources, None, &[], &work_limited),
            Err(CompileError::Rejected(diags))
                if diags.iter().any(|d| d.kind == DiagnosticKind::Limit("regex work".to_owned()))
        ),
        "the work budget must be global"
    );

    let reservation_limited = Limits {
        max_regex_rules: 3,
        max_regex_work_bytes: work,
        max_regex_reservation_bytes: 2 * REGEX_RESERVATION_PER_RULE,
        ..Limits::default()
    };
    assert!(
        matches!(
            compile_with_limits(1, &sources, None, &[], &reservation_limited),
            Err(CompileError::Rejected(diags))
                if diags.iter().any(|d| d.kind == DiagnosticKind::Limit("regex reservation".to_owned()))
        ),
        "the compilation reservation budget must be global"
    );

    // Exactly at every budget the whole candidate is accepted.
    let at_budget = Limits {
        max_regex_rules: 3,
        max_regex_work_bytes: work,
        max_regex_reservation_bytes: 3 * REGEX_RESERVATION_PER_RULE,
        ..Limits::default()
    };
    let snapshot = compile_with_limits(1, &sources, None, &[], &at_budget).unwrap();
    assert_eq!(snapshot.total_rules(), 3);
    for index in 0..3 {
        assert!(matches!(
            snapshot.evaluate(&name(&format!("budget{index}.test.")), RecordType::A),
            FilterOutcome::Block { .. }
        ));
    }
}

#[test]
fn regex_bodies_may_contain_cosmetic_markers() {
    // `##`, `#@#` and `$$` are cosmetic markers only at the rule boundary.
    // Inside a delimited regex they are part of the pattern and must compile.
    const TEXT: &[u8] = b"\
/^(ads|##)\\.test$/
/^(promo|#@#)\\.test$/
/^(video|$$)\\.test$/
";
    let snapshot = compile(1, &[abp_source("abp", TEXT)], None, &[]).unwrap();
    for (host, rule) in [
        ("ads.test.", "/^(ads|##)\\.test$/"),
        ("promo.test.", "/^(promo|#@#)\\.test$/"),
        ("video.test.", "/^(video|$$)\\.test$/"),
    ] {
        match snapshot.evaluate(&name(host), RecordType::A) {
            FilterOutcome::Block { evidence } => {
                assert_eq!(evidence.rule.as_deref(), Some(rule));
            }
            other => panic!("{host} must match its regex rule: {other:?}"),
        }
    }

    // Genuine cosmetic rules are still rejected at the boundary.
    assert!(matches!(
        compile(1, &[abp_source("bad", b"example.com##.ad\n")], None, &[]),
        Err(CompileError::Rejected(_))
    ));
}

#[test]
fn unicode_and_punycode_spellings_agree_across_hosts_domain_and_regex() {
    const UNICODE_QUERY: &str = "bücher.example.";
    const PUNY_QUERY: &str = "xn--bcher-kva.example.";

    // Hosts list written with the Unicode spelling. Both query spellings must
    // canonicalise to the same Hickory name through the maintained IDNA path.
    let hosts = compile(
        1,
        &[hosts_source("hosts", "bücher.example\n".as_bytes())],
        None,
        &[],
    )
    .unwrap();
    for query in [UNICODE_QUERY, PUNY_QUERY] {
        assert!(
            matches!(
                hosts.evaluate(&name(query), RecordType::A),
                FilterOutcome::Block { .. }
            ),
            "{query} must reach the same hosts block"
        );
    }

    // Domain-anchored rules written with either spelling must both be
    // accepted (the ASCII promise) and must match both query spellings.
    for (id, text) in [
        ("domain-unicode", "||bücher.example^\n"),
        ("domain-puny", "||xn--bcher-kva.example^\n"),
    ] {
        let snapshot = compile(2, &[abp_source(id, text.as_bytes())], None, &[]).unwrap();
        for query in [UNICODE_QUERY, PUNY_QUERY] {
            match snapshot.evaluate(&name(query), RecordType::A) {
                FilterOutcome::Block { evidence } => {
                    assert_eq!(evidence.source_id, id, "evidence must name the rule source");
                    assert_eq!(evidence.rule.as_deref(), Some(text.trim()));
                }
                other => panic!("{query} must match {text:?}: {other:?}"),
            }
        }
    }

    // Hostname regex rules see the ASCII/punycode presentation, so a punycode
    // pattern matches a Unicode query exactly as it matches a punycode query.
    let regex = compile(
        3,
        &[abp_source("regex", b"/^xn--bcher-kva\\.example$/\n")],
        None,
        &[],
    )
    .unwrap();
    for query in [UNICODE_QUERY, PUNY_QUERY] {
        match regex.evaluate(&name(query), RecordType::A) {
            FilterOutcome::Block { evidence } => {
                assert_eq!(evidence.source_id, "regex");
                assert_eq!(
                    evidence.rule.as_deref(),
                    Some("/^xn--bcher-kva\\.example$/")
                );
            }
            other => panic!("{query} must match the punycode regex: {other:?}"),
        }
    }
}

#[test]
fn important_domain_exception_beats_ordinary_exception_and_regex_important_block_in_both_orders() {
    // An ordinary and an important domain exception match the same host. The
    // ordinary path also carries a block so upstream produces an exception
    // result at all. A regex important block adds a competing high rank.
    const ORDINARY: &[u8] = b"\
||conflict.example^
@@||conflict.example^
";
    const IMPORTANT: &[u8] = b"@@||conflict.example^$important\n";
    const REGEX: &[u8] = b"/^conflict\\.example$/$important\n";

    let ordered = [
        [
            abp_source("a-important", IMPORTANT),
            abp_source("m-ordinary", ORDINARY),
            abp_source("z-regex", REGEX),
        ],
        [
            abp_source("a-regex", REGEX),
            abp_source("m-ordinary", ORDINARY),
            abp_source("z-important", IMPORTANT),
        ],
    ];
    for (index, sources) in ordered.into_iter().enumerate() {
        let expected_source = if index == 0 {
            "a-important"
        } else {
            "z-important"
        };
        let snapshot = compile(1, &sources, None, &[]).unwrap();
        match snapshot.evaluate(&name("conflict.example."), RecordType::A) {
            FilterOutcome::AllowException { evidence } => {
                assert_eq!(
                    evidence.source_id, expected_source,
                    "important exception evidence must name its own source"
                );
                assert_eq!(
                    evidence.rule.as_deref(),
                    Some("@@||conflict.example^$important")
                );
                assert!(evidence.note.contains("important exception"));
            }
            other => panic!(
                "important exception must beat both the ordinary exception and the regex important block: {other:?}"
            ),
        }
    }
}

#[test]
fn important_domain_exception_beats_domain_important_block_in_both_orders() {
    // Upstream's `important` blocking flag suppresses exception lookup, so the
    // important exception is matched in its own exception-only engine instead.
    const BLOCK: &[u8] = b"||conflict.example^$important\n";
    const EXCEPTION: &[u8] = b"@@||conflict.example^$important\n";

    let ordered = [
        [
            abp_source("a-block", BLOCK),
            abp_source("z-exception", EXCEPTION),
        ],
        [
            abp_source("a-exception", EXCEPTION),
            abp_source("z-block", BLOCK),
        ],
    ];
    for (index, sources) in ordered.into_iter().enumerate() {
        let expected_source = if index == 0 {
            "z-exception"
        } else {
            "a-exception"
        };
        let snapshot = compile(2, &sources, None, &[]).unwrap();
        match snapshot.evaluate(&name("conflict.example."), RecordType::A) {
            FilterOutcome::AllowException { evidence } => {
                assert_eq!(evidence.source_id, expected_source);
                assert_eq!(
                    evidence.rule.as_deref(),
                    Some("@@||conflict.example^$important")
                );
                assert!(evidence.note.contains("important exception"));
            }
            other => panic!("important exception must beat a domain important block: {other:?}"),
        }
    }
}

#[test]
fn important_domain_block_keeps_truthful_evidence() {
    const TEXT: &[u8] = b"\
||ads.example^
@@||ads.example^
||ads.example^$important
";
    let snapshot = compile(3, &[abp_source("abp", TEXT)], None, &[]).unwrap();
    match snapshot.evaluate(&name("ads.example."), RecordType::A) {
        FilterOutcome::Block { evidence } => {
            assert_eq!(evidence.source_id, "abp");
            assert_eq!(evidence.rule.as_deref(), Some("||ads.example^$important"));
            assert!(evidence.note.contains("important"));
        }
        other => panic!("important domain block must beat ordinary exception: {other:?}"),
    }
}

// Regression helpers: rejection must be recorded independently of how many
// bounded diagnostic slots earlier Note producers consumed.
fn note_saturated_hosts_bytes(count: usize) -> Vec<u8> {
    let mut text = String::new();
    for index in 0..count {
        text.push_str(&format!("0.0.0.0 note{index}.test\n"));
    }
    text.into_bytes()
}

#[test]
fn saturated_host_notes_cannot_hide_later_abp_rejection() {
    // 70 address-prefixed entries each emit a Note, exceeding the default
    // 64-entry diagnostic bound before the ABP list is compiled. The later
    // unsupported modifier used to be dropped at capacity and silently accepted.
    let hosts = note_saturated_hosts_bytes(70);
    for modifier in ["client=192.0.2.1", "dnstype=A"] {
        let bad_abp = format!("||ok.test^\n||block.test^${modifier}\n");
        match compile(
            1,
            &[
                hosts_source("a-hosts", &hosts),
                abp_source("z-abp", bad_abp.as_bytes()),
            ],
            None,
            &[],
        ) {
            Err(CompileError::Rejected(diags)) => assert!(
                diags.len() <= Limits::default().max_diagnostics
                    && diags.iter().any(|d| d.kind == DiagnosticKind::Unsupported),
                "${modifier} must reject despite saturated notes: {diags:?}"
            ),
            _ => panic!("${modifier} candidate must be rejected (got Ok)"),
        }
    }

    let bad_abp = b"||ok.test^\n||block.test^$client=192.0.2.1\n";
    let tight = Limits {
        max_diagnostics: 1,
        ..Limits::default()
    };
    match compile_with_limits(
        1,
        &[
            hosts_source("a-hosts", &hosts),
            abp_source("z-abp", bad_abp),
        ],
        None,
        &[],
        &tight,
    ) {
        Err(CompileError::Rejected(diags)) => assert!(
            diags.len() == 1 && diags[0].kind == DiagnosticKind::Unsupported,
            "fatal must survive a one-entry list: {diags:?}"
        ),
        _ => panic!("candidate must be rejected (got Ok or a different error)"),
    }

    // Capacity zero retains no diagnostics at all, but the error still rejects.
    let zero = Limits {
        max_diagnostics: 0,
        ..Limits::default()
    };
    match compile_with_limits(
        1,
        &[
            hosts_source("a-hosts", &hosts),
            abp_source("z-abp", bad_abp),
        ],
        None,
        &[],
        &zero,
    ) {
        Err(CompileError::Rejected(diags)) => {
            assert!(diags.is_empty(), "zero capacity retains nothing: {diags:?}")
        }
        _ => panic!("candidate must be rejected (got Ok or a different error)"),
    }
}

#[test]
fn saturated_notes_cannot_hide_isolated_host_or_regex_errors() {
    // Each candidate has exactly one fatal producer. A later error must not
    // mask a missing fatal flag in the producer this case intends to exercise.
    for producer in ["hosts", "regex"] {
        let mut hosts = note_saturated_hosts_bytes(70);
        let abp: &[u8] = if producer == "hosts" {
            hosts.extend_from_slice(b"bad..name\n");
            b"||ok.test^\n"
        } else {
            b"||ok.test^\n/[/ \n"
        };
        let expected_source = if producer == "hosts" {
            "a-hosts"
        } else {
            "z-abp"
        };
        for capacity in [64, 1, 0] {
            let limits = Limits {
                max_diagnostics: capacity,
                ..Limits::default()
            };
            match compile_with_limits(
                1,
                &[hosts_source("a-hosts", &hosts), abp_source("z-abp", abp)],
                None,
                &[],
                &limits,
            ) {
                Err(CompileError::Rejected(diags)) => {
                    assert!(diags.len() <= capacity);
                    if capacity > 0 {
                        assert!(
                            diags.iter().any(|d| d.kind == DiagnosticKind::Malformed
                                && d.source_id == expected_source),
                            "{producer} at capacity {capacity}: missing producer diagnostic: {diags:?}"
                        );
                    } else {
                        assert!(diags.is_empty());
                    }
                }
                _ => panic!("{producer} at capacity {capacity}: expected rejection"),
            }
        }
    }
}

#[test]
fn saturated_notes_cannot_hide_global_regex_budget_rejection() {
    let hosts = note_saturated_hosts_bytes(70);
    let sources = [
        hosts_source("a-hosts", &hosts),
        abp_source("m-abp", b"/^a\\.test$/\n"),
        abp_source("z-abp", b"/^b\\.test$/\n"),
    ];
    for (label, limits) in [
        (
            "default",
            Limits {
                max_regex_rules: 1,
                ..Limits::default()
            },
        ),
        (
            "zero",
            Limits {
                max_regex_rules: 1,
                max_diagnostics: 0,
                ..Limits::default()
            },
        ),
    ] {
        match compile_with_limits(1, &sources, None, &[], &limits) {
            Err(CompileError::Rejected(diags)) => {
                assert!(diags.len() <= limits.max_diagnostics);
                if limits.max_diagnostics > 0 {
                    assert!(
                        diags.iter().any(|d| {
                            d.kind == DiagnosticKind::Limit("regex rule count".to_owned())
                        }),
                        "{label}: global budget error must survive: {diags:?}"
                    );
                }
            }
            _ => panic!("{label}: budget overflow must be rejected (got Ok or a different error)"),
        }
    }
}

#[test]
fn note_saturated_valid_sources_still_compile_with_accepted_rewrite() {
    let hosts = note_saturated_hosts_bytes(70);
    let rewrite = b"||rw.test^$dnsrewrite=192.0.2.1\n";
    let snapshot = compile(
        1,
        &[
            hosts_source("a-hosts", &hosts),
            abp_source("z-abp", rewrite),
        ],
        None,
        &[],
    )
    .unwrap();

    // Informational Notes never reject and never change rule counts or
    // precedence: hosts still block and the accepted rewrite is still indexed.
    assert_eq!(snapshot.lists()[0].accepted_rules, 70);
    assert_eq!(snapshot.lists()[1].accepted_rules, 1);
    assert_eq!(snapshot.total_rules(), 71);
    assert_eq!(snapshot.diagnostics().len(), 64);
    assert!(snapshot
        .diagnostics()
        .iter()
        .all(|d| d.kind == DiagnosticKind::Note));
    assert!(matches!(
        snapshot.evaluate(&name("note3.test."), RecordType::A),
        FilterOutcome::Block { .. }
    ));
    assert!(snapshot.select_dns_rewrite(&name("rw.test.")).is_some());

    // Valid input still compiles with zero retained diagnostics.
    let zero = Limits {
        max_diagnostics: 0,
        ..Limits::default()
    };
    let empty = compile_with_limits(
        1,
        &[
            hosts_source("a-hosts", &hosts),
            abp_source("z-abp", rewrite),
        ],
        None,
        &[],
        &zero,
    )
    .unwrap();
    assert!(empty.diagnostics().is_empty());
    assert_eq!(empty.total_rules(), 71);
}
