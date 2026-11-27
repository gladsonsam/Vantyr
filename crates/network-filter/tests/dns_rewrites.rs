//! Real-compiler tests for the bounded typed `$dnsrewrite` record-set slice.
//! All fixtures are synthetic and local: this crate builds no DNS response and
//! enforces nothing. These tests only cover the immutable typed compiler
//! contract, including owner-level record-set selection and per-query shaping.

use std::net::{Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

use hickory_server::proto::rr::{Name, RecordType};
use vantyr_network_filter::{
    compile, compile_with_limits, CompileError, DiagnosticKind, DnsRewriteRecords,
    DnsRewriteSelection, DnsRewriteValue, FilterOutcome, FilterSnapshot, Limits, ListFormat,
    ListSource, SuppressionRcode,
};

fn name(value: &str) -> Name {
    Name::from_str(value).expect("valid test name")
}

fn abp_source<'a>(id: &str, text: &'a [u8]) -> ListSource<'a> {
    ListSource {
        id: id.to_owned(),
        format: ListFormat::Abp,
        bytes: text,
        source_url: None,
    }
}

fn hosts_source<'a>(id: &str, text: &'a [u8]) -> ListSource<'a> {
    ListSource {
        id: id.to_owned(),
        format: ListFormat::Hosts,
        bytes: text,
        source_url: None,
    }
}

/// Owner-level selection (no query type). `None` means no owner matched or a
/// list-layer exception suppressed the selection.
fn selection(snapshot: &FilterSnapshot, host: &str) -> Option<DnsRewriteSelection> {
    snapshot.select_dns_rewrite(&name(host))
}

/// The one shaping result, kept intact so a test can name all three outcomes:
/// no owner (`None`), matched-empty NODATA, explicit suppression, or records.
fn shaped(snapshot: &FilterSnapshot, host: &str, qtype: RecordType) -> Option<DnsRewriteRecords> {
    Some(selection(snapshot, host)?.records_for(qtype))
}

/// Test view of record shaping. Suppression is deliberately absent here: it
/// carries no records and is asserted through `shaped` instead.
fn records_for(
    snapshot: &FilterSnapshot,
    host: &str,
    qtype: RecordType,
) -> Option<Vec<DnsRewriteValue>> {
    match shaped(snapshot, host, qtype)? {
        DnsRewriteRecords::Matched(records) => {
            Some(records.into_iter().map(|record| record.value).collect())
        }
        DnsRewriteRecords::MatchedEmpty | DnsRewriteRecords::Suppressed(_) => Some(Vec::new()),
    }
}

#[test]
fn typed_forms_shorthands_and_no_block_semantics() {
    const TEXT: &[u8] = b"\
||a.example^$dnsrewrite=NOERROR;A;192.0.2.10
||b.example^$dnsrewrite=NOERROR;AAAA;2001:db8::10
||c.example^$dnsrewrite=NOERROR;CNAME;target.example
||d.example^$dnsrewrite=192.0.2.20
||e.example^$dnsrewrite=2001:db8::20
||f.example^$dnsrewrite=target.example
";
    let snapshot = compile(1, &[abp_source("abp", TEXT)], None, &[]).unwrap();
    assert_eq!(snapshot.lists()[0].accepted_rules, 6);

    let expected = [
        (
            "a.example.",
            RecordType::A,
            DnsRewriteValue::A(Ipv4Addr::new(192, 0, 2, 10)),
        ),
        (
            "b.example.",
            RecordType::AAAA,
            DnsRewriteValue::Aaaa(Ipv6Addr::from_str("2001:db8::10").unwrap()),
        ),
        (
            "c.example.",
            RecordType::CNAME,
            DnsRewriteValue::Cname("target.example".to_owned()),
        ),
        (
            "d.example.",
            RecordType::A,
            DnsRewriteValue::A(Ipv4Addr::new(192, 0, 2, 20)),
        ),
        (
            "e.example.",
            RecordType::AAAA,
            DnsRewriteValue::Aaaa(Ipv6Addr::from_str("2001:db8::20").unwrap()),
        ),
        (
            "f.example.",
            RecordType::CNAME,
            DnsRewriteValue::Cname("target.example".to_owned()),
        ),
    ];
    for (host, qtype, value) in expected {
        assert_eq!(
            records_for(&snapshot, host, qtype),
            Some(vec![value.clone()]),
            "{host} typed value"
        );
        let selected = selection(&snapshot, host).unwrap();
        assert_eq!(selected.owner, host.trim_end_matches('.'));
        match selected.records_for(qtype) {
            DnsRewriteRecords::Matched(records) => {
                assert_eq!(records.len(), 1);
                assert_eq!(records[0].value, value);
                assert_eq!(records[0].evidence.source_id, "abp");
                assert!(records[0]
                    .evidence
                    .rule
                    .as_deref()
                    .unwrap_or_default()
                    .contains("$dnsrewrite"));
            }
            DnsRewriteRecords::MatchedEmpty | DnsRewriteRecords::Suppressed(_) => {
                panic!("{host} must have a typed record")
            }
        }
        assert_eq!(
            snapshot.evaluate(&name(host), qtype),
            FilterOutcome::NoMatch,
            "a rewrite is not a block"
        );
    }
    assert_eq!(selection(&snapshot, "none.example."), None);
}

#[test]
fn owner_suffix_label_boundaries_lookalikes_and_specificity() {
    const TEXT: &[u8] = b"\
||example.com^$dnsrewrite=192.0.2.1
||mail.example.com^$dnsrewrite=192.0.2.2
||cdn.example.net^$dnsrewrite=NOERROR;CNAME;edge.example
";
    let snapshot = compile(1, &[abp_source("abp", TEXT)], None, &[]).unwrap();

    for host in ["example.com.", "www.example.com.", "a.b.example.com."] {
        assert_eq!(
            selection(&snapshot, host).map(|selected| selected.owner),
            Some("example.com".to_owned()),
            "{host} uses the documented domain + subdomain owner"
        );
        assert_eq!(
            records_for(&snapshot, host, RecordType::A),
            Some(vec![DnsRewriteValue::A(Ipv4Addr::new(192, 0, 2, 1))]),
            "{host} inherits the least-specific matching owner's A record"
        );
    }
    for host in ["mail.example.com.", "x.mail.example.com."] {
        assert_eq!(
            selection(&snapshot, host).map(|selected| selected.owner),
            Some("mail.example.com".to_owned()),
            "{host} prefers the most specific owner"
        );
        assert_eq!(
            records_for(&snapshot, host, RecordType::A),
            Some(vec![DnsRewriteValue::A(Ipv4Addr::new(192, 0, 2, 2))])
        );
    }
    assert_eq!(
        records_for(&snapshot, "a.cdn.example.net.", RecordType::CNAME),
        Some(vec![DnsRewriteValue::Cname("edge.example".to_owned())])
    );
    for lookalike in [
        "notexample.com.",
        "example.com.evil.test.",
        "examplecom.",
        "example.org.",
        "www.example.net.",
        "cdn.example.net.evil.test.",
    ] {
        assert_eq!(
            selection(&snapshot, lookalike),
            None,
            "{lookalike} must not match a label-boundary suffix"
        );
    }
}

#[test]
fn canonical_unicode_punycode_owners_and_targets() {
    const TEXT: &str = "\
||bücher.example^$dnsrewrite=NOERROR;CNAME;ziel.example
||idn.example^$dnsrewrite=bücher.test
||xn--bcher-kva.test^$dnsrewrite=192.0.2.7
";
    let snapshot = compile(1, &[abp_source("abp", TEXT.as_bytes())], None, &[]).unwrap();
    for host in [
        "bücher.example.",
        "xn--bcher-kva.example.",
        "a.xn--bcher-kva.example.",
    ] {
        let selected = selection(&snapshot, host).unwrap_or_else(|| panic!("{host} must select"));
        assert_eq!(selected.owner, "xn--bcher-kva.example");
        assert_eq!(
            records_for(&snapshot, host, RecordType::CNAME),
            Some(vec![DnsRewriteValue::Cname("ziel.example".to_owned())])
        );
    }
    assert_eq!(
        records_for(&snapshot, "idn.example.", RecordType::CNAME),
        Some(vec![DnsRewriteValue::Cname(
            "xn--bcher-kva.test".to_owned()
        )])
    );
    // The same canonical owner written as punycode in this source is a
    // separate rule for a different owner, typed by its own value.
    assert_eq!(
        records_for(&snapshot, "xn--bcher-kva.test.", RecordType::A),
        Some(vec![DnsRewriteValue::A(Ipv4Addr::new(192, 0, 2, 7))])
    );
}

#[test]
fn multiple_distinct_a_records_are_all_preserved() {
    const TEXT: &[u8] = b"\
||multi.example^$dnsrewrite=192.0.2.2
||multi.example^$dnsrewrite=192.0.2.3
||multi.example^$dnsrewrite=192.0.2.4
";
    let snapshot = compile(1, &[abp_source("abp", TEXT)], None, &[]).unwrap();
    assert_eq!(snapshot.lists()[0].accepted_rules, 3);
    let expected = Some(vec![
        DnsRewriteValue::A(Ipv4Addr::new(192, 0, 2, 2)),
        DnsRewriteValue::A(Ipv4Addr::new(192, 0, 2, 3)),
        DnsRewriteValue::A(Ipv4Addr::new(192, 0, 2, 4)),
    ]);
    assert_eq!(
        records_for(&snapshot, "multi.example.", RecordType::A),
        expected
    );
    // A subdomain inherits the full record set of the most specific owner.
    assert_eq!(
        records_for(&snapshot, "www.multi.example.", RecordType::A),
        expected
    );
}

#[test]
fn mixed_a_and_aaaa_records_are_all_preserved_and_shaped() {
    const TEXT: &[u8] = b"\
||mixed.example^$dnsrewrite=192.0.2.1
||mixed.example^$dnsrewrite=2001:db8::1
||mixed.example^$dnsrewrite=NOERROR;A;192.0.2.2
||mixed.example^$dnsrewrite=NOERROR;AAAA;2001:db8::2
";
    let snapshot = compile(1, &[abp_source("abp", TEXT)], None, &[]).unwrap();
    assert_eq!(snapshot.lists()[0].accepted_rules, 4);
    let selected = selection(&snapshot, "mixed.example.").unwrap();
    assert_eq!(selected.owner, "mixed.example");
    assert_eq!(
        selected.records.len(),
        4,
        "all distinct values are retained"
    );
    assert_eq!(
        records_for(&snapshot, "mixed.example.", RecordType::A),
        Some(vec![
            DnsRewriteValue::A(Ipv4Addr::new(192, 0, 2, 1)),
            DnsRewriteValue::A(Ipv4Addr::new(192, 0, 2, 2)),
        ])
    );
    assert_eq!(
        records_for(&snapshot, "mixed.example.", RecordType::AAAA),
        Some(vec![
            DnsRewriteValue::Aaaa(Ipv6Addr::from_str("2001:db8::1").unwrap()),
            DnsRewriteValue::Aaaa(Ipv6Addr::from_str("2001:db8::2").unwrap()),
        ])
    );
    assert_eq!(
        records_for(&snapshot, "mixed.example.", RecordType::ANY),
        Some(vec![
            DnsRewriteValue::A(Ipv4Addr::new(192, 0, 2, 1)),
            DnsRewriteValue::Aaaa(Ipv6Addr::from_str("2001:db8::1").unwrap()),
            DnsRewriteValue::A(Ipv4Addr::new(192, 0, 2, 2)),
            DnsRewriteValue::Aaaa(Ipv6Addr::from_str("2001:db8::2").unwrap()),
        ])
    );
}

#[test]
fn each_supported_query_type_shapes_only_its_records() {
    const TEXT: &[u8] = b"\
||types.example^$dnsrewrite=192.0.2.1
||types.example^$dnsrewrite=2001:db8::1
||alias.example^$dnsrewrite=NOERROR;CNAME;target.example
";
    let snapshot = compile(1, &[abp_source("abp", TEXT)], None, &[]).unwrap();
    assert_eq!(
        records_for(&snapshot, "types.example.", RecordType::A),
        Some(vec![DnsRewriteValue::A(Ipv4Addr::new(192, 0, 2, 1))])
    );
    assert_eq!(
        records_for(&snapshot, "types.example.", RecordType::AAAA),
        Some(vec![DnsRewriteValue::Aaaa(
            Ipv6Addr::from_str("2001:db8::1").unwrap()
        )])
    );
    // The owner matched but has no CNAME: NODATA, not an unmatched owner.
    assert_eq!(
        records_for(&snapshot, "types.example.", RecordType::CNAME),
        Some(vec![])
    );
    assert_eq!(
        records_for(&snapshot, "alias.example.", RecordType::CNAME),
        Some(vec![DnsRewriteValue::Cname("target.example".to_owned())])
    );
    assert_eq!(
        records_for(&snapshot, "alias.example.", RecordType::A),
        Some(vec![])
    );
}

#[test]
fn any_query_type_returns_all_distinct_records() {
    const TEXT: &[u8] = b"\
||any.example^$dnsrewrite=192.0.2.1
||any.example^$dnsrewrite=2001:db8::1
||cname.example^$dnsrewrite=NOERROR;CNAME;target.example
";
    let snapshot = compile(1, &[abp_source("abp", TEXT)], None, &[]).unwrap();
    assert_eq!(
        records_for(&snapshot, "any.example.", RecordType::ANY),
        Some(vec![
            DnsRewriteValue::A(Ipv4Addr::new(192, 0, 2, 1)),
            DnsRewriteValue::Aaaa(Ipv6Addr::from_str("2001:db8::1").unwrap()),
        ])
    );
    assert_eq!(
        records_for(&snapshot, "cname.example.", RecordType::ANY),
        Some(vec![DnsRewriteValue::Cname("target.example".to_owned())])
    );
    assert_eq!(
        records_for(&snapshot, "none.example.", RecordType::ANY),
        None
    );
}

#[test]
fn unmatched_owner_and_matched_empty_are_distinct() {
    const TEXT: &[u8] = b"\
||only-aaaa.example^$dnsrewrite=2001:db8::1
||only-a.example^$dnsrewrite=192.0.2.1
";
    let snapshot = compile(1, &[abp_source("abp", TEXT)], None, &[]).unwrap();

    // No owner matched: ordinary fallback for every query type.
    assert_eq!(selection(&snapshot, "unrelated.example."), None);
    for qtype in [RecordType::A, RecordType::AAAA, RecordType::TXT] {
        assert_eq!(records_for(&snapshot, "unrelated.example.", qtype), None);
    }

    // Owner matched but no A record: explicit NODATA, never ordinary fallback.
    let selected = selection(&snapshot, "only-aaaa.example.").unwrap();
    assert_eq!(selected.owner, "only-aaaa.example");
    assert_eq!(
        selected.records_for(RecordType::A),
        DnsRewriteRecords::MatchedEmpty
    );
    assert_eq!(
        records_for(&snapshot, "only-aaaa.example.", RecordType::A),
        Some(vec![])
    );
    assert_eq!(
        records_for(&snapshot, "only-aaaa.example.", RecordType::AAAA),
        Some(vec![DnsRewriteValue::Aaaa(
            Ipv6Addr::from_str("2001:db8::1").unwrap()
        )])
    );

    // Unsupported query types on a matched owner are also matched-empty.
    for qtype in [RecordType::TXT, RecordType::MX, RecordType::HTTPS] {
        assert_eq!(
            selected.records_for(qtype),
            DnsRewriteRecords::MatchedEmpty,
            "unsupported qtype on a matched owner must be matched-empty"
        );
        assert_eq!(
            records_for(&snapshot, "only-a.example.", qtype),
            Some(vec![])
        );
        assert_eq!(records_for(&snapshot, "unrelated.example.", qtype), None);
    }
}

#[test]
fn explicit_suppression_forms_are_typed_for_every_query_type() {
    const TEXT: &[u8] = b"\
||nx.example^$dnsrewrite=NXDOMAIN
||refused.example^$dnsrewrite=REFUSED
||nodata.example^$dnsrewrite=NOERROR
||nx-full.example^$dnsrewrite=nxdomain;;
||refused-full.example^$dnsrewrite=REFUSED;;
||nodata-full.example^$dnsrewrite=NOERROR;;
";
    let snapshot = compile(1, &[abp_source("abp", TEXT)], None, &[]).unwrap();
    assert_eq!(snapshot.lists()[0].accepted_rules, 6);

    let expected = [
        ("nx.example.", SuppressionRcode::NxDomain),
        ("refused.example.", SuppressionRcode::Refused),
        ("nodata.example.", SuppressionRcode::NoError),
        ("nx-full.example.", SuppressionRcode::NxDomain),
        ("refused-full.example.", SuppressionRcode::Refused),
        ("nodata-full.example.", SuppressionRcode::NoError),
    ];
    for (host, code) in expected {
        let selected = selection(&snapshot, host).unwrap_or_else(|| panic!("{host} must select"));
        assert_eq!(selected.owner, host.trim_end_matches('.'));
        assert_eq!(selected.records.len(), 1);
        assert_eq!(
            selected.records[0].value,
            DnsRewriteValue::Suppression(code)
        );
        assert!(selected.records[0]
            .evidence
            .rule
            .as_deref()
            .unwrap_or_default()
            .contains("$dnsrewrite"));
        // A configured response code owns every query type, including types
        // the ordinary filter evaluator does not inspect.
        for qtype in [
            RecordType::A,
            RecordType::AAAA,
            RecordType::CNAME,
            RecordType::TXT,
            RecordType::ANY,
        ] {
            assert_eq!(
                shaped(&snapshot, host, qtype),
                Some(DnsRewriteRecords::Suppressed(code)),
                "{host} {qtype:?}"
            );
        }
        // A suppression is an answer source, never a fabricated block.
        assert_eq!(
            snapshot.evaluate(&name(host), RecordType::A),
            FilterOutcome::NoMatch
        );
    }
}

#[test]
fn no_owner_matched_empty_and_explicit_rcode_are_three_distinct_outcomes() {
    const TEXT: &[u8] = b"\
||only-a.example^$dnsrewrite=192.0.2.1
||nx.example^$dnsrewrite=NXDOMAIN
";
    let snapshot = compile(1, &[abp_source("abp", TEXT)], None, &[]).unwrap();
    assert_eq!(
        shaped(&snapshot, "unrelated.example.", RecordType::TXT),
        None
    );
    assert_eq!(
        shaped(&snapshot, "only-a.example.", RecordType::TXT),
        Some(DnsRewriteRecords::MatchedEmpty)
    );
    assert_eq!(
        shaped(&snapshot, "nx.example.", RecordType::TXT),
        Some(DnsRewriteRecords::Suppressed(SuppressionRcode::NxDomain))
    );
}

#[test]
fn mixed_suppression_and_two_rcodes_reject_the_candidate() {
    for (index, text) in [
        "||mix.example^$dnsrewrite=NXDOMAIN\n||mix.example^$dnsrewrite=192.0.2.1\n",
        "||mix.example^$dnsrewrite=REFUSED\n||mix.example^$dnsrewrite=NOERROR;CNAME;target.example\n",
        "||mix.example^$dnsrewrite=NOERROR;;\n||mix.example^$dnsrewrite=192.0.2.1\n",
        "||mix.example^$dnsrewrite=NXDOMAIN\n||mix.example^$dnsrewrite=REFUSED\n",
        "||mix.example^$dnsrewrite=nxdomain;;\n||mix.example^$dnsrewrite=NOERROR\n",
    ]
    .iter()
    .enumerate()
    {
        match compile(1, &[abp_source("abp", text.as_bytes())], None, &[]) {
            Err(CompileError::Rejected(diagnostics)) => assert!(
                diagnostics.iter().any(|d| d.detail.contains("conflicting")),
                "case {index} must name the conflict: {diagnostics:?}"
            ),
            _ => panic!("case {index} must reject combined precedence (got Ok)"),
        }
    }
}

#[test]
fn duplicate_suppression_dedups_after_the_global_cap_charge() {
    const DUPLICATES: &str = "\
||dup.example^$dnsrewrite=NXDOMAIN
||dup.example^$dnsrewrite=NXDOMAIN
||dup.example^$dnsrewrite=NXDOMAIN
";
    let limits = Limits {
        max_dns_rewrites: 3,
        ..Limits::default()
    };
    let snapshot = compile_with_limits(
        1,
        &[abp_source("abp", DUPLICATES.as_bytes())],
        None,
        &[],
        &limits,
    )
    .unwrap();
    assert_eq!(snapshot.lists()[0].accepted_rules, 3);
    let selected = selection(&snapshot, "dup.example.").unwrap();
    assert_eq!(selected.records.len(), 1, "identical suppressions collapse");
    assert_eq!(
        selected.records[0].value,
        DnsRewriteValue::Suppression(SuppressionRcode::NxDomain)
    );
    assert_eq!(
        selected.records[0].line, 1,
        "first line supplies provenance"
    );

    // The cap is charged before dedup: a third duplicate over a budget of two
    // is fatal even though only one record would be indexed.
    let tight = Limits {
        max_dns_rewrites: 2,
        max_diagnostics: 1,
        ..Limits::default()
    };
    match compile_with_limits(
        1,
        &[abp_source("abp", DUPLICATES.as_bytes())],
        None,
        &[],
        &tight,
    ) {
        Err(CompileError::Rejected(diagnostics)) => assert!(
            diagnostics
                .iter()
                .any(|d| d.kind == DiagnosticKind::Limit("dns rewrite count".to_owned())),
            "the fatal bound must survive: {diagnostics:?}"
        ),
        _ => panic!("duplicate cap overflow must be rejected (got Ok)"),
    }
}

#[test]
fn suppression_suffix_specificity_and_exceptions_are_unchanged() {
    const TEXT: &[u8] = b"\
||parent.example^$dnsrewrite=NXDOMAIN
||child.parent.example^$dnsrewrite=REFUSED
@@||except.example^
||except.example^$dnsrewrite=NXDOMAIN
||important.parent.example^$dnsrewrite=NXDOMAIN
@@||important.parent.example^$important
";
    let snapshot = compile(1, &[abp_source("abp", TEXT)], None, &[]).unwrap();
    // Label-boundary inheritance and the most-specific-owner rule still hold.
    for host in [
        "parent.example.",
        "www.parent.example.",
        "a.b.parent.example.",
    ] {
        assert_eq!(
            shaped(&snapshot, host, RecordType::A),
            Some(DnsRewriteRecords::Suppressed(SuppressionRcode::NxDomain)),
            "{host}"
        );
    }
    assert_eq!(
        shaped(&snapshot, "child.parent.example.", RecordType::A),
        Some(DnsRewriteRecords::Suppressed(SuppressionRcode::Refused))
    );
    assert_eq!(
        shaped(&snapshot, "x.child.parent.example.", RecordType::AAAA),
        Some(DnsRewriteRecords::Suppressed(SuppressionRcode::Refused))
    );
    for lookalike in ["notparent.example.", "parent.example.evil.test."] {
        assert_eq!(
            shaped(&snapshot, lookalike, RecordType::A),
            None,
            "{lookalike}"
        );
    }
    // Ordinary and important list exceptions suppress only the list-layer
    // suppression; neither becomes a household allow or a fabricated block.
    for host in ["except.example.", "important.parent.example."] {
        assert_eq!(shaped(&snapshot, host, RecordType::A), None, "{host}");
        assert!(
            !matches!(
                snapshot.evaluate(&name(host), RecordType::A),
                FilterOutcome::Block { .. }
            ),
            "{host} must not become a block"
        );
    }
}

#[test]
fn duplicates_and_cross_source_provenance_are_deterministic() {
    const DUPLICATES: &[u8] = b"\
||dup.example^$dnsrewrite=192.0.2.1
||dup.example^$dnsrewrite=192.0.2.1
";
    let snapshot = compile(1, &[abp_source("abp", DUPLICATES)], None, &[]).unwrap();
    // Both source lines count toward accepted_rules and the global cap, then
    // collapse to one record with the first line's provenance.
    assert_eq!(snapshot.lists()[0].accepted_rules, 2);
    let selected = selection(&snapshot, "dup.example.").unwrap();
    assert_eq!(selected.records.len(), 1, "exact duplicates collapse");
    assert_eq!(
        selected.records[0].value,
        DnsRewriteValue::A(Ipv4Addr::new(192, 0, 2, 1))
    );
    assert_eq!(
        selected.records[0].line, 1,
        "first line supplies provenance"
    );
    assert_eq!(selected.records[0].evidence.source_id, "abp");

    // Distinct values from two sources are both retained with their own
    // provenance; source id is the primary deterministic key in either input
    // order.
    const A: &[u8] = b"||shared.example^$dnsrewrite=192.0.2.8\n";
    const Z: &[u8] = b"||shared.example^$dnsrewrite=192.0.2.9\n";
    for sources in [
        vec![abp_source("z", Z), abp_source("a", A)],
        vec![abp_source("a", A), abp_source("z", Z)],
    ] {
        let snapshot = compile(1, &sources, None, &[]).unwrap();
        let selected = selection(&snapshot, "sub.shared.example.").unwrap();
        assert_eq!(selected.owner, "shared.example");
        assert_eq!(selected.records.len(), 2);
        assert_eq!(
            selected.records[0].value,
            DnsRewriteValue::A(Ipv4Addr::new(192, 0, 2, 8))
        );
        assert_eq!(selected.records[0].evidence.source_id, "a");
        assert_eq!(selected.records[0].line, 1);
        assert_eq!(
            selected.records[1].value,
            DnsRewriteValue::A(Ipv4Addr::new(192, 0, 2, 9))
        );
        assert_eq!(selected.records[1].evidence.source_id, "z");
        assert_eq!(selected.records[1].line, 1);
    }
}

#[test]
fn conflicting_owners_still_reject() {
    for (index, text) in [
        "||mix.example^$dnsrewrite=192.0.2.1\n||mix.example^$dnsrewrite=NOERROR;CNAME;target.example\n",
        "||mix.example^$dnsrewrite=NOERROR;CNAME;one.example\n||mix.example^$dnsrewrite=NOERROR;CNAME;two.example\n",
    ]
    .iter()
    .enumerate()
    {
        match compile(1, &[abp_source("abp", text.as_bytes())], None, &[]) {
            Err(CompileError::Rejected(diagnostics)) => assert!(
                diagnostics.iter().any(|d| d.detail.contains("conflicting")),
                "case {index} must name the conflict"
            ),
            _ => panic!("case {index} must reject conflicting owner data (got Ok)"),
        }
    }
}

#[test]
fn list_exceptions_suppress_rewrites_without_granting_household_access() {
    const TEXT: &[u8] = b"\
||example.com^$dnsrewrite=192.0.2.1
@@||example.com^
||other.example^$dnsrewrite=192.0.2.2
@@||sub.other.example^
";
    let snapshot = compile(1, &[abp_source("abp", TEXT)], None, &[]).unwrap();
    for host in [
        "example.com.",
        "a.example.com.",
        "sub.other.example.",
        "x.sub.other.example.",
    ] {
        assert_eq!(
            selection(&snapshot, host),
            None,
            "{host} rewrite is suppressed"
        );
        assert!(
            !matches!(
                snapshot.evaluate(&name(host), RecordType::A),
                FilterOutcome::Block { .. }
            ),
            "{host} must not become a block"
        );
    }
    assert_eq!(
        records_for(&snapshot, "other.example.", RecordType::A),
        Some(vec![DnsRewriteValue::A(Ipv4Addr::new(192, 0, 2, 2))])
    );

    const IMPORTANT: &[u8] = b"\
||important.example^$dnsrewrite=192.0.2.3
@@||important.example^$important
";
    let snapshot = compile(1, &[abp_source("abp", IMPORTANT)], None, &[]).unwrap();
    assert_eq!(selection(&snapshot, "important.example."), None);
}

#[test]
fn rewrites_leave_block_and_exception_decisions_unchanged() {
    const TEXT: &[u8] = b"\
||block.example^
||rewrite.example^$dnsrewrite=192.0.2.1
@@||allowed.example^
||allowed.example^
";
    let snapshot = compile(1, &[abp_source("abp", TEXT)], None, &[]).unwrap();
    assert!(matches!(
        snapshot.evaluate(&name("block.example."), RecordType::A),
        FilterOutcome::Block { .. }
    ));
    assert_eq!(selection(&snapshot, "block.example."), None);
    assert_eq!(
        snapshot.evaluate(&name("rewrite.example."), RecordType::A),
        FilterOutcome::NoMatch
    );
    assert!(selection(&snapshot, "rewrite.example.").is_some());
    assert!(matches!(
        snapshot.evaluate(&name("allowed.example."), RecordType::A),
        FilterOutcome::AllowException { .. }
    ));

    let mixed = compile(
        1,
        &[
            hosts_source("hosts", b"rewrite.example\n"),
            abp_source("abp", b"||rewrite.example^$dnsrewrite=192.0.2.1\n"),
        ],
        None,
        &[],
    )
    .unwrap();
    assert!(matches!(
        mixed.evaluate(&name("rewrite.example."), RecordType::A),
        FilterOutcome::Block { .. }
    ));
    assert!(selection(&mixed, "rewrite.example.").is_some());
}

#[test]
fn unsupported_and_malformed_rewrites_are_diagnosed_not_silently_applied() {
    const PREFIX: &str = "||clean.test^$dnsrewrite=192.0.2.1\n";
    const CASES: &[&str] = &[
        "||bad.example^$dnsrewrite=SERVFAIL\n",
        "||bad.example^$dnsrewrite=SERVFAIL;;\n",
        "||bad.example^$dnsrewrite=NOERROR;\n",
        "||bad.example^$dnsrewrite=NOERROR;A\n",
        "||bad.example^$dnsrewrite=NOERROR;;1.2.3.4\n",
        "||bad.example^$dnsrewrite=NOERROR;TXT;\u{1}hello\n",
        "||bad.example^$dnsrewrite=NOERROR;MX;10 mail.example\n",
        "||bad.example^$dnsrewrite=NOERROR;A;nope\n",
        "||bad.example^$dnsrewrite=NOERROR;AAAA;192.0.2.1\n",
        "||bad.example^$dnsrewrite=NOERROR;CNAME;*.example.com\n",
        "@@||bad.example^$dnsrewrite=192.0.2.1\n",
        "@@||bad.example^$dnsrewrite\n",
        "||bad.example^$dnsrewrite=192.0.2.1,important\n",
        "||bad.example^$dnsrewrite=192.0.2.1,client=1.2.3.4\n",
        "||bad.example^$dnsrewrite=192.0.2.1,ctag=1\n",
        "||bad.example^$dnsrewrite=192.0.2.1,dnstype=A\n",
        "||bad.example^$dnsrewrite=192.0.2.1,badfilter\n",
        "||*.example.com^$dnsrewrite=192.0.2.1\n",
        "||bad.example^$dnsrewrite=1.2.3.4;x\n",
        "||bad.example^$dnsrewrite=\n",
        "||bad.example^$dnsrewrite=NOERROR;A;1.2.3.4;extra\n",
        "||localhost^$dnsrewrite=192.0.2.1\n",
    ];
    for (index, bad) in CASES.iter().enumerate() {
        let mut bytes = PREFIX.as_bytes().to_vec();
        bytes.extend_from_slice(bad.as_bytes());
        match compile(1, &[abp_source("abp", &bytes)], None, &[]) {
            Err(CompileError::Rejected(diagnostics)) => assert!(
                diagnostics.iter().any(|d| matches!(
                    d.kind,
                    DiagnosticKind::Unsupported | DiagnosticKind::Malformed
                )),
                "case {index} must report an explicit diagnostic: {diagnostics:?}"
            ),
            _ => panic!("case {index} must be rejected (got Ok)"),
        }
    }
}

#[test]
fn global_rewrite_cap_exactly_at_and_over_budget() {
    let limits = Limits {
        max_dns_rewrites: 3,
        max_diagnostics: 1,
        ..Limits::default()
    };
    const EXACT: &str = "\
||a.test^$dnsrewrite=192.0.2.1
||b.test^$dnsrewrite=192.0.2.2
||c.test^$dnsrewrite=NOERROR;CNAME;target.example
";
    assert!(compile_with_limits(
        1,
        &[abp_source("abp", EXACT.as_bytes())],
        None,
        &[],
        &limits
    )
    .is_ok());

    let over = format!("{EXACT}||d.test^$dnsrewrite=192.0.2.4\n");
    match compile_with_limits(1, &[abp_source("abp", over.as_bytes())], None, &[], &limits) {
        Err(CompileError::Rejected(diagnostics)) => assert!(
            diagnostics
                .iter()
                .any(|d| d.kind == DiagnosticKind::Limit("dns rewrite count".to_owned())),
            "the fatal bound diagnostic must survive the bounded list: {diagnostics:?}"
        ),
        _ => panic!("overflow must be rejected (got Ok)"),
    }

    // The cap is global and charges duplicates: two sources cannot each spend
    // the full allowance.
    match compile_with_limits(
        1,
        &[
            abp_source(
                "a",
                b"||a.test^$dnsrewrite=192.0.2.1\n||b.test^$dnsrewrite=192.0.2.2\n",
            ),
            abp_source(
                "z",
                b"||c.test^$dnsrewrite=192.0.2.3\n||d.test^$dnsrewrite=192.0.2.4\n",
            ),
        ],
        None,
        &[],
        &limits,
    ) {
        Err(CompileError::Rejected(diagnostics)) => assert!(diagnostics
            .iter()
            .any(|d| d.kind == DiagnosticKind::Limit("dns rewrite count".to_owned()))),
        _ => panic!("cross-source overflow must be rejected (got Ok)"),
    }
}

#[test]
fn no_rewrite_without_a_matching_rule() {
    let snapshot = compile(
        1,
        &[
            hosts_source("hosts", b"example.com\n"),
            abp_source("abp", b"||rewrite.example^$dnsrewrite=192.0.2.1\n"),
        ],
        None,
        &[],
    )
    .unwrap();
    assert_eq!(selection(&snapshot, "example.com."), None);
}

#[test]
fn txt_values_are_distinct_verbatim_and_deduped_with_first_provenance() {
    const TEXT: &[u8] = b"\
||text.example^$dnsrewrite=NOERROR;TXT;first value
||text.example^$dnsrewrite=NOERROR;TXT;first value
||text.example^$dnsrewrite=NOERROR;TXT;second;value
||text.example^$dnsrewrite=NOERROR;TXT;
||mixed.example^$dnsrewrite=NOERROR;A;192.0.2.1
||mixed.example^$dnsrewrite=NOERROR;TXT;coexist
";
    const LATE: &[u8] = b"||text.example^$dnsrewrite=NOERROR;TXT;first value\n";
    let snapshot = compile(
        1,
        &[abp_source("a", TEXT), abp_source("z", LATE)],
        None,
        &[],
    )
    .unwrap();
    assert_eq!(snapshot.lists()[0].accepted_rules, 6);
    assert_eq!(snapshot.lists()[1].accepted_rules, 1);

    let selected = selection(&snapshot, "sub.text.example.").unwrap();
    assert_eq!(selected.owner, "text.example");
    assert_eq!(
        selected.records.len(),
        3,
        "duplicates collapse across sources"
    );
    let values: Vec<DnsRewriteValue> = selected
        .records
        .iter()
        .map(|record| record.value.clone())
        .collect();
    assert_eq!(
        values,
        vec![
            DnsRewriteValue::Txt("first value".to_owned()),
            DnsRewriteValue::Txt("second;value".to_owned()),
            DnsRewriteValue::Txt(String::new()),
        ]
    );
    assert_eq!(selected.records[0].evidence.source_id, "a");
    assert_eq!(
        selected.records[0].line, 1,
        "first line supplies provenance"
    );

    // A TXT owner can coexist with A; each query type keeps only its own
    // records, while ANY keeps the whole distinct set.
    assert_eq!(
        records_for(&snapshot, "mixed.example.", RecordType::TXT),
        Some(vec![DnsRewriteValue::Txt("coexist".to_owned())])
    );
    assert_eq!(
        records_for(&snapshot, "mixed.example.", RecordType::A),
        Some(vec![DnsRewriteValue::A(Ipv4Addr::new(192, 0, 2, 1))])
    );
    let any = shaped(&snapshot, "mixed.example.", RecordType::ANY)
        .unwrap_or_else(|| panic!("ANY must include every typed value"));
    match any {
        DnsRewriteRecords::Matched(records) => assert_eq!(records.len(), 2),
        other => panic!("ANY must shape records, got {other:?}"),
    }
}

#[test]
fn txt_type_shaping_keeps_matched_empty_and_unmatched_distinct() {
    const TEXT: &[u8] = b"\
||only-txt.example^$dnsrewrite=NOERROR;TXT;value
||a-and-txt.example^$dnsrewrite=192.0.2.5
||a-and-txt.example^$dnsrewrite=NOERROR;TXT;value
";
    let snapshot = compile(1, &[abp_source("abp", TEXT)], None, &[]).unwrap();
    assert_eq!(
        shaped(&snapshot, "unrelated.example.", RecordType::TXT),
        None,
        "no owner matched is not NODATA"
    );
    // Subdomain inheritance keeps the owner's TXT record at a label boundary.
    assert_eq!(
        records_for(&snapshot, "www.only-txt.example.", RecordType::TXT),
        Some(vec![DnsRewriteValue::Txt("value".to_owned())]),
        "a subdomain inherits the most specific matching owner"
    );
    // The generic helper collapses MatchedEmpty to an empty vector; assert
    // the real outcome here so the distinction stays visible.
    match selection(&snapshot, "only-txt.example.")
        .unwrap()
        .records_for(RecordType::A)
    {
        DnsRewriteRecords::MatchedEmpty => {}
        other => panic!("A query on a TXT-only owner must be MatchedEmpty, got {other:?}"),
    }
    match selection(&snapshot, "only-txt.example.")
        .unwrap()
        .records_for(RecordType::TXT)
    {
        DnsRewriteRecords::Matched(records) => {
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].value, DnsRewriteValue::Txt("value".to_owned()));
        }
        other => panic!("TXT query must shape the TXT record, got {other:?}"),
    }
    assert_eq!(
        snapshot.evaluate(&name("only-txt.example."), RecordType::TXT),
        FilterOutcome::NoMatch,
        "a rewrite is not a block"
    );
}

#[test]
fn txt_literal_quotes_backslashes_spaces_and_semicolons_are_content() {
    // The source line has two trailing spaces after the value; the exact
    // validated line must preserve them rather than applying the generic trim.
    let text = concat!(
        "||quoted.example^$dnsrewrite=NOERROR;TXT;\"a\\b\" c;d  \n",
        "||lead.example^$dnsrewrite=NOERROR;TXT;  leading\n",
    );
    let snapshot = compile(1, &[abp_source("abp", text.as_bytes())], None, &[]).unwrap();
    assert_eq!(
        records_for(&snapshot, "quoted.example.", RecordType::TXT),
        Some(vec![DnsRewriteValue::Txt("\"a\\b\" c;d  ".to_owned())])
    );
    assert_eq!(
        records_for(&snapshot, "lead.example.", RecordType::TXT),
        Some(vec![DnsRewriteValue::Txt("  leading".to_owned())])
    );
}

#[test]
fn txt_control_and_oversized_values_are_malformed() {
    let control = "||bad.example^$dnsrewrite=NOERROR;TXT;a\u{1}b\n";
    match compile(1, &[abp_source("abp", control.as_bytes())], None, &[]) {
        Err(CompileError::Rejected(diagnostics)) => assert!(
            diagnostics
                .iter()
                .any(|d| d.detail.contains("control character")),
            "{diagnostics:?}"
        ),
        _ => panic!("a control character in TXT must be rejected"),
    }

    // The bound includes the NOERROR;TXT; prefix: 188 payload bytes fit,
    // 189 do not. It is an option-value bound, not a whole-source-line bound.
    let maximum = 200 - "NOERROR;TXT;".len();
    let at_limit = format!(
        "||big.example^$dnsrewrite=NOERROR;TXT;{}\n",
        "x".repeat(maximum)
    );
    assert!(compile(1, &[abp_source("abp", at_limit.as_bytes())], None, &[]).is_ok());
    let oversized = format!(
        "||big.example^$dnsrewrite=NOERROR;TXT;{}\n",
        "x".repeat(maximum + 1)
    );
    match compile(1, &[abp_source("abp", oversized.as_bytes())], None, &[]) {
        Err(CompileError::Rejected(diagnostics)) => assert!(
            diagnostics
                .iter()
                .any(|d| d.detail.contains("bounded rule length")),
            "{diagnostics:?}"
        ),
        _ => panic!("an oversized TXT value must be rejected"),
    }
}

#[test]
fn txt_keeps_comma_modifier_and_owner_conflict_rejections() {
    for (index, text) in [
        "||mix.example^$dnsrewrite=NOERROR;TXT;hi,important\n",
        "||mix.example^$dnsrewrite=NOERROR;CNAME;target.example\n||mix.example^$dnsrewrite=NOERROR;TXT;hi\n",
        "||mix.example^$dnsrewrite=NXDOMAIN\n||mix.example^$dnsrewrite=NOERROR;TXT;hi\n",
        "||mix.example^$dnsrewrite=NOERROR;A;192.0.2.1;extra\n",
        "@@||mix.example^$dnsrewrite=NOERROR;TXT;hi\n",
    ]
    .iter()
    .enumerate()
    {
        match compile(1, &[abp_source("abp", text.as_bytes())], None, &[]) {
            Err(CompileError::Rejected(diagnostics)) => assert!(
                !diagnostics.is_empty(),
                "case {index} must carry a diagnostic"
            ),
            _ => panic!("case {index} must be rejected (got Ok)"),
        }
    }
}

#[test]
fn txt_content_is_not_reclassified_as_a_request_pattern() {
    for text in [
        "v=spf1 ip4:192.0.2.0/24 -all",
        "https://verify.example/path",
        "literal##marker #@# $$ dollars",
    ] {
        let source = format!("||literal.example^$dnsrewrite=NOERROR;TXT;{text}\n");
        let snapshot = compile(1, &[abp_source("abp", source.as_bytes())], None, &[]).unwrap();
        assert_eq!(
            records_for(&snapshot, "literal.example.", RecordType::TXT),
            Some(vec![DnsRewriteValue::Txt(text.to_owned())])
        );
    }
    // The carve-out is TXT-only: ordinary URL/path filters stay unsupported.
    assert!(compile(
        1,
        &[abp_source("abp", b"||literal.example/path^\n")],
        None,
        &[]
    )
    .is_err());
}
