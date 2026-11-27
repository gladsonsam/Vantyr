//! Bounded, compiler-only typed DNS rewrite slice for ABP list sources.
//!
//! This module parses the documented `$dnsrewrite` slice: typed `NOERROR`
//! `A`, `AAAA`, `CNAME` and `TXT` values, the shorthand IPv4, IPv6 and
//! hostname forms, and the explicit suppression responses `NOERROR`/NODATA,
//! `NXDOMAIN` and `REFUSED`. A TXT value is one verbatim character string:
//! quotes, backslashes, spaces and semicolons inside it are content, not zone
//! syntax. It produces immutable typed values and an owner
//! index; it does NOT build DNS messages, enforce anything at runtime, or
//! claim a capability. A thin worker integration owns response construction
//! and ordering against the household policy.
//!
//! All host values are canonicalised through the existing Hickory `Name`
//! parser (ASCII/punycode, lowercase, no trailing dot, no wildcards). Owners
//! follow the documented `||host^` semantics: the owner and every subdomain at
//! a label boundary, never a lookalike such as `notexample.com`.
//!
//! The grammar uses domain anchors, the `RCODE;RRTYPE;VALUE` form and
//! shorthands. Zero delimiters select a shorthand; exactly two select the full
//! form; one delimiter is a documented syntax error. Only the TXT form keeps
//! further delimiters as part of its one character string; every other form
//! rejects them. Suppression is expressed
//! either as an all-caps response-code keyword shorthand, or as a full form
//! with empty RR type and value fields (`RCODE;;`). Keyword, IP and hostname
//! classification is explicit and bounded.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use hickory_server::proto::rr::{rdata::TXT, RecordType};

use crate::canonical;
use crate::limits::MAX_RULE_LEN;
use crate::types::{
    bounded_rule, CompileError, Diagnostic, DiagnosticCollector, DiagnosticKind, Evidence,
    SourceKind,
};

/// Truthful note attached to every accepted typed rewrite's evidence.
pub(crate) const DNS_REWRITE_NOTE: &str = "typed dnsrewrite rule from an ABP list source";

/// The response codes this slice accepts as explicit suppressions. Other
/// codes and all other RR types are diagnosed as unsupported instead of being
/// given an invented meaning.
#[derive(Clone, Copy, Debug, Eq, PartialEq, PartialOrd, Ord)]
pub enum SuppressionRcode {
    /// `NOERROR` with an empty answer (NODATA).
    NoError,
    /// `NXDOMAIN` with an empty answer.
    NxDomain,
    /// `REFUSED` with an empty answer.
    Refused,
}

impl SuppressionRcode {
    /// Shorthand keywords are all-caps by definition; anything else is left
    /// to the IP or hostname classification instead of being folded.
    fn from_keyword(raw: &str) -> Option<Self> {
        match raw {
            "NOERROR" => Some(Self::NoError),
            "NXDOMAIN" => Some(Self::NxDomain),
            "REFUSED" => Some(Self::Refused),
            _ => None,
        }
    }

    /// The full form names the response code case-insensitively.
    fn from_field(raw: &str) -> Option<Self> {
        if raw.eq_ignore_ascii_case("NOERROR") {
            Some(Self::NoError)
        } else if raw.eq_ignore_ascii_case("NXDOMAIN") {
            Some(Self::NxDomain)
        } else if raw.eq_ignore_ascii_case("REFUSED") {
            Some(Self::Refused)
        } else {
            None
        }
    }
}

/// The typed value of an accepted DNS rewrite. Address values carry an
/// implicit `NOERROR` response code; a suppression carries an explicit
/// response code and no records at all.
#[derive(Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
pub enum DnsRewriteValue {
    /// `NOERROR;A;<ipv4>` or the IPv4 shorthand.
    A(Ipv4Addr),
    /// `NOERROR;AAAA;<ipv6>` or the IPv6 shorthand.
    Aaaa(Ipv6Addr),
    /// `NOERROR;CNAME;<host>` or the hostname shorthand. The target is the
    /// canonical ASCII/punycode presentation without a trailing dot.
    Cname(String),
    /// `NOERROR;TXT;<text>`. One verbatim character string with no zone-file
    /// interpretation: embedded quotes, backslashes, spaces and semicolons
    /// are content. An empty string is a valid TXT value.
    Txt(String),
    /// An explicit suppression response (`RCODE;;` or the keyword shorthand).
    /// It owns the whole response for every query type and never falls back.
    Suppression(SuppressionRcode),
}

/// One accepted typed rewrite, with bounded provenance for the source line it
/// was derived from. `owner` is a canonical ASCII name without a trailing dot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DnsRewrite {
    pub owner: String,
    pub value: DnsRewriteValue,
    pub evidence: Evidence,
    /// 1-based line in the raw source, retained for deterministic selection.
    pub line: usize,
}

/// The distinct typed records of one matched canonical owner. This is the
/// immutable selection object: the owner is the most specific list owner that
/// matched the query name, and `records` holds every distinct typed value for
/// that owner (each with its own bounded provenance) in deterministic
/// `(source id, line)` order. Query-type shaping happens in `records_for`, not
/// in the owner selection, so no record is silently dropped by an unused
/// query-type parameter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DnsRewriteSelection {
    /// Canonical owner without a trailing dot (ASCII/punycode, lowercase).
    pub owner: String,
    /// All distinct typed rewrites for this owner, in deterministic order.
    pub records: Vec<DnsRewrite>,
}

impl DnsRewriteSelection {
    /// Shape this owner's records for one query type.
    ///
    /// A configured suppression owns the whole response for every query type:
    /// no address record is shaped and no ordinary fallback is allowed. This
    /// is a distinct outcome from a matched owner with no record of the
    /// queried type, which remains `MatchedEmpty`.
    ///
    /// Otherwise `A`, `AAAA`, `CNAME` and `TXT` keep only records of that
    /// type. `ANY` is an explicit operator-rewrite query: it keeps every
    /// distinct record of the owner. Any other query type returns
    /// `MatchedEmpty`: the owner
    /// matched, so this is a distinct NODATA outcome and never an ordinary
    /// fallback.
    pub fn records_for(&self, qtype: RecordType) -> DnsRewriteRecords {
        if let Some(code) = self.records.iter().find_map(|record| match &record.value {
            DnsRewriteValue::Suppression(code) => Some(*code),
            _ => None,
        }) {
            return DnsRewriteRecords::Suppressed(code);
        }
        let records = match qtype {
            RecordType::A => self.by_type(|value| matches!(value, DnsRewriteValue::A(_))),
            RecordType::AAAA => self.by_type(|value| matches!(value, DnsRewriteValue::Aaaa(_))),
            RecordType::CNAME => self.by_type(|value| matches!(value, DnsRewriteValue::Cname(_))),
            RecordType::TXT => self.by_type(|value| matches!(value, DnsRewriteValue::Txt(_))),
            RecordType::ANY => self.records.clone(),
            // Matched owner, unsupported query type: explicit NODATA, not a
            // fall-through to ordinary resolution.
            _ => Vec::new(),
        };
        if records.is_empty() {
            DnsRewriteRecords::MatchedEmpty
        } else {
            DnsRewriteRecords::Matched(records)
        }
    }

    fn by_type(&self, predicate: impl Fn(&DnsRewriteValue) -> bool) -> Vec<DnsRewrite> {
        self.records
            .iter()
            .filter(|rewrite| predicate(&rewrite.value))
            .cloned()
            .collect()
    }
}

/// The result of shaping one matched owner for a query type.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DnsRewriteRecords {
    /// One or more distinct typed records for this query type.
    Matched(Vec<DnsRewrite>),
    /// The owner matched the query name but has no record for this query
    /// type (NODATA), including when the query type is unsupported by this
    /// compiler slice. This is distinct from no owner matching at all.
    MatchedEmpty,
    /// The matched owner configured an explicit suppression response code.
    /// The answer, authority and additional sections are all empty; this
    /// differs from `MatchedEmpty` because the code was configured, not
    /// inferred from a missing record for the query type.
    Suppressed(SuppressionRcode),
}

/// Lexically validated rule awaiting source attribution in `abp::build`.
pub(crate) struct DnsRewritePlan {
    pub(crate) owner: String,
    pub(crate) value: DnsRewriteValue,
    pub(crate) raw: String,
}

impl DnsRewritePlan {
    pub(crate) fn into_rewrite(self, source_id: &str, line: usize) -> DnsRewrite {
        DnsRewrite {
            owner: self.owner,
            value: self.value,
            evidence: Evidence {
                source_id: source_id.to_owned(),
                source_kind: SourceKind::List,
                rule: bounded_rule(&self.raw),
                note: DNS_REWRITE_NOTE,
            },
            line,
        }
    }
}

/// Recognize the typed TXT header without interpreting its literal content.
pub(crate) fn has_txt_header(raw: &str) -> bool {
    raw.get(.."NOERROR;TXT;".len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("NOERROR;TXT;"))
}

/// Parse the value of `$dnsrewrite=...` into the first typed slice.
///
/// The documented grammar splits on `;` with a limit of three: zero
/// delimiters is a shorthand, one is a syntax error, two is the full
/// `RCODE;RRTYPE;VALUE` form. For TXT the third field is one verbatim
/// character string, so further delimiters stay inside it. Extra delimiters
/// can never be part of an A/AAAA/CNAME value or a suppression code, so those
/// forms still diagnose them here instead of silently absorbing them.
pub(crate) fn parse_value(raw: &str) -> Result<DnsRewriteValue, (DiagnosticKind, String)> {
    if raw.is_empty() {
        return Err((
            DiagnosticKind::Unsupported,
            "empty dnsrewrite value (allowlist-disable form) is not a configured suppression"
                .to_owned(),
        ));
    }
    if raw.len() > MAX_RULE_LEN {
        return Err((
            DiagnosticKind::Unsupported,
            "dnsrewrite value exceeds the bounded rule length".to_owned(),
        ));
    }
    let mut fields = raw.splitn(3, ';');
    let rcode = fields.next().unwrap_or("");
    let Some(rrtype) = fields.next() else {
        return parse_shorthand(raw);
    };
    let Some(value) = fields.next() else {
        return Err((
            DiagnosticKind::Unsupported,
            "dnsrewrite needs zero or two ; delimiters, not one".to_owned(),
        ));
    };
    // Only a full NOERROR;TXT value owns the remaining delimiters as content.
    // Every other form keeps the original extra-delimiter rejection.
    let txt_form = has_txt_header(raw);
    if !txt_form && value.contains(';') {
        return Err((
            DiagnosticKind::Unsupported,
            "dnsrewrite value has too many ; delimiters".to_owned(),
        ));
    }
    parse_full(rcode, rrtype, value)
}

fn parse_shorthand(raw: &str) -> Result<DnsRewriteValue, (DiagnosticKind, String)> {
    // An all-uppercase ASCII token is a response-code keyword: it is checked
    // before IP or hostname forms, so an uppercase hostname never silently
    // becomes a CNAME. Only the three configured codes are accepted; every
    // other keyword is reported honestly rather than becoming a rewrite.
    if raw.bytes().all(|byte| byte.is_ascii_uppercase()) {
        return match SuppressionRcode::from_keyword(raw) {
            Some(code) => Ok(DnsRewriteValue::Suppression(code)),
            None => Err((
                DiagnosticKind::Unsupported,
                format!("dnsrewrite response code {raw} is not in this slice"),
            )),
        };
    }
    match raw.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => Ok(DnsRewriteValue::A(ip)),
        Ok(IpAddr::V6(ip)) => Ok(DnsRewriteValue::Aaaa(ip)),
        Err(_) => {
            let target = canonical::canonical_list_name(raw).map_err(|reason| {
                (
                    DiagnosticKind::Malformed,
                    format!("invalid shorthand CNAME target: {reason}"),
                )
            })?;
            Ok(DnsRewriteValue::Cname(target))
        }
    }
}

fn parse_full(
    rcode: &str,
    rrtype: &str,
    value: &str,
) -> Result<DnsRewriteValue, (DiagnosticKind, String)> {
    let code = SuppressionRcode::from_field(rcode).ok_or_else(|| {
        (
            DiagnosticKind::Unsupported,
            format!("dnsrewrite response code {rcode} is not in this slice"),
        )
    })?;
    // A non-success code replaces the entire response, so the RR type and
    // value fields carry no meaning and can never become an address rewrite.
    // `NOERROR;;` is the explicit NODATA form; `NOERROR;A;...` keeps the
    // existing typed-record handling below.
    if code != SuppressionRcode::NoError || (rrtype.is_empty() && value.is_empty()) {
        return Ok(DnsRewriteValue::Suppression(code));
    }
    if rrtype.eq_ignore_ascii_case("A") {
        let ip = value.parse::<Ipv4Addr>().map_err(|_| {
            (
                DiagnosticKind::Malformed,
                "NOERROR;A needs a valid IPv4 literal".to_owned(),
            )
        })?;
        Ok(DnsRewriteValue::A(ip))
    } else if rrtype.eq_ignore_ascii_case("AAAA") {
        let ip = value.parse::<Ipv6Addr>().map_err(|_| {
            (
                DiagnosticKind::Malformed,
                "NOERROR;AAAA needs a valid IPv6 literal".to_owned(),
            )
        })?;
        Ok(DnsRewriteValue::Aaaa(ip))
    } else if rrtype.eq_ignore_ascii_case("CNAME") {
        let target = canonical::canonical_list_name(value).map_err(|reason| {
            (
                DiagnosticKind::Malformed,
                format!("invalid CNAME target: {reason}"),
            )
        })?;
        Ok(DnsRewriteValue::Cname(target))
    } else if rrtype.eq_ignore_ascii_case("TXT") {
        // A TXT value is carried verbatim into a single Hickory TXT character
        // string. Zone-file quoting, escaping and multiple segments are not
        // interpreted, so literal quotes/backslashes are ordinary content.
        // Control characters are rejected as malformed instead of being
        // silently carried onto the wire.
        if value.bytes().any(|byte| byte < 0x20 || byte == 0x7f) {
            return Err((
                DiagnosticKind::Malformed,
                "TXT value contains a control character".to_owned(),
            ));
        }
        TXT::try_from(value.to_owned()).map_err(|_| {
            (
                DiagnosticKind::Malformed,
                "TXT value is not a valid single character string".to_owned(),
            )
        })?;
        Ok(DnsRewriteValue::Txt(value.to_owned()))
    } else {
        Err((
            DiagnosticKind::Unsupported,
            format!("dnsrewrite RR type {rrtype} is not in this slice"),
        ))
    }
}

/// Owner suffixes of a canonical host, from most to least specific. Walking
/// label boundaries here means no rule is ever scanned per query: each step
/// is one bounded index lookup, and lookalikes never reach an owner key.
fn owner_suffixes(host: &str) -> impl Iterator<Item = &str> {
    std::iter::once(host).chain(host.match_indices('.').map(|(index, _)| &host[index + 1..]))
}

/// Immutable compiled rewrite index.
pub(crate) struct DnsRewriteEngine {
    /// Canonical owner -> accepted rewrites, sorted by (source id, line).
    by_owner: BTreeMap<String, Vec<DnsRewrite>>,
    /// Canonical owners of accepted `@@||host^` list exceptions. An exception
    /// suppresses rewrites for its owner and subdomains; it is never an allow
    /// against the household policy owned by the worker.
    exceptions: BTreeSet<String>,
}

/// Build the index and reject conflicting owner data before publication.
pub(crate) fn build(
    rewrites: Vec<DnsRewrite>,
    exceptions: Vec<String>,
    collector: &mut DiagnosticCollector,
) -> Result<DnsRewriteEngine, CompileError> {
    let mut by_owner: BTreeMap<String, Vec<DnsRewrite>> = BTreeMap::new();
    for rewrite in rewrites {
        by_owner
            .entry(rewrite.owner.clone())
            .or_default()
            .push(rewrite);
    }

    for (owner, rules) in by_owner.iter_mut() {
        let suppression_count = rules
            .iter()
            .filter(|rule| matches!(rule.value, DnsRewriteValue::Suppression(_)))
            .count();
        if suppression_count > 0 {
            // Combined precedence is not modelled here: a suppression owns
            // the whole response, so pairing it with address/CNAME records or
            // with a different response code has no honest ordering. Reject
            // the candidate explicitly instead of inventing one.
            if suppression_count != rules.len() {
                collector.fatal(Diagnostic::new(
                    &rules[0].evidence.source_id,
                    rules[0].line,
                    DiagnosticKind::Malformed,
                    format!("conflicting dnsrewrite targets for owner {owner}: suppression and address/CNAME rules cannot coexist"),
                ));
                return Err(CompileError::Rejected(collector.entries().to_vec()));
            }
            let distinct: BTreeSet<SuppressionRcode> = rules
                .iter()
                .filter_map(|rule| match rule.value {
                    DnsRewriteValue::Suppression(code) => Some(code),
                    _ => None,
                })
                .collect();
            if distinct.len() > 1 {
                collector.fatal(Diagnostic::new(
                    &rules[0].evidence.source_id,
                    rules[0].line,
                    DiagnosticKind::Malformed,
                    format!("conflicting dnsrewrite targets for owner {owner}: multiple suppression response codes"),
                ));
                return Err(CompileError::Rejected(collector.entries().to_vec()));
            }
        } else {
            let cname_count = rules
                .iter()
                .filter(|rule| matches!(rule.value, DnsRewriteValue::Cname(_)))
                .count();
            if cname_count > 0 && cname_count < rules.len() {
                collector.fatal(Diagnostic::new(
                    &rules[0].evidence.source_id,
                    rules[0].line,
                    DiagnosticKind::Malformed,
                    format!("conflicting dnsrewrite targets for owner {owner}: CNAME and address rules cannot coexist"),
                ));
                return Err(CompileError::Rejected(collector.entries().to_vec()));
            }
            if cname_count > 1 {
                let distinct: BTreeSet<&DnsRewriteValue> =
                    rules.iter().map(|rule| &rule.value).collect();
                if distinct.len() > 1 {
                    collector.fatal(Diagnostic::new(
                        &rules[0].evidence.source_id,
                        rules[0].line,
                        DiagnosticKind::Malformed,
                        format!(
                            "conflicting dnsrewrite targets for owner {owner}: multiple CNAMEs"
                        ),
                    ));
                    return Err(CompileError::Rejected(collector.entries().to_vec()));
                }
            }
        }
        // Deterministic selection: source id, then source line. Exact
        // duplicates collapse to one record with the first provenance; every
        // distinct typed value for the owner is retained as a record set, so
        // multiple A/AAAA values are all preserved for later query shaping.
        rules.sort_by(|left, right| {
            left.evidence
                .source_id
                .cmp(&right.evidence.source_id)
                .then(left.line.cmp(&right.line))
        });
        let mut seen: BTreeSet<DnsRewriteValue> = BTreeSet::new();
        rules.retain(|rule| seen.insert(rule.value.clone()));
    }

    Ok(DnsRewriteEngine {
        by_owner,
        exceptions: exceptions.into_iter().collect(),
    })
}

impl DnsRewriteEngine {
    /// Whether an accepted list exception covers this host or any parent at a
    /// label boundary. Callers use this to suppress a list-layer rewrite
    /// without turning the exception into a household allow.
    pub(crate) fn has_exception(&self, host: &str) -> bool {
        owner_suffixes(host).any(|owner| self.exceptions.contains(owner))
    }

    /// Select the typed record set for a canonical host. The most specific
    /// owner wins; all distinct records for that owner are retained in
    /// deterministic `(source id, line)` order. Any matching list exception
    /// suppresses the selection. Owner lookup walks only label boundaries, so
    /// there is no whole-rule scan per query.
    pub(crate) fn select(&self, host: &str) -> Option<(&str, &[DnsRewrite])> {
        if self.has_exception(host) {
            return None;
        }
        for owner in owner_suffixes(host) {
            if let Some((key, rules)) = self.by_owner.get_key_value(owner) {
                // Both the owner and the records are borrowed from the index,
                // so they share the snapshot's lifetime.
                return Some((key.as_str(), rules.as_slice()));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn parse_value_typed_and_shorthand_forms() {
        assert_eq!(
            parse_value("192.0.2.1").unwrap(),
            DnsRewriteValue::A(Ipv4Addr::new(192, 0, 2, 1))
        );
        assert_eq!(
            parse_value("NOERROR;AAAA;2001:db8::1").unwrap(),
            DnsRewriteValue::Aaaa("2001:db8::1".parse().unwrap())
        );
        assert_eq!(
            parse_value("NOERROR;CNAME;Target.Example").unwrap(),
            DnsRewriteValue::Cname("target.example".to_owned())
        );
        assert_eq!(
            parse_value("bücher.example").unwrap(),
            DnsRewriteValue::Cname("xn--bcher-kva.example".to_owned())
        );
        assert_eq!(
            parse_value("REFUSED").unwrap(),
            DnsRewriteValue::Suppression(SuppressionRcode::Refused)
        );
        assert_eq!(
            parse_value("NXDOMAIN").unwrap(),
            DnsRewriteValue::Suppression(SuppressionRcode::NxDomain)
        );
        assert_eq!(
            parse_value("NOERROR").unwrap(),
            DnsRewriteValue::Suppression(SuppressionRcode::NoError)
        );
        assert_eq!(
            parse_value("NXDOMAIN;;").unwrap(),
            DnsRewriteValue::Suppression(SuppressionRcode::NxDomain)
        );
        assert_eq!(
            parse_value("NOERROR;;").unwrap(),
            DnsRewriteValue::Suppression(SuppressionRcode::NoError)
        );
        assert_eq!(
            parse_value("NOERROR;A").unwrap_err().0,
            DiagnosticKind::Unsupported
        );
        assert_eq!(
            parse_value("SERVFAIL").unwrap_err().0,
            DiagnosticKind::Unsupported
        );
        assert_eq!(
            parse_value("NOERROR;TXT;hello").unwrap(),
            DnsRewriteValue::Txt("hello".to_owned())
        );
    }

    #[test]
    fn txt_values_are_verbatim_single_character_strings() {
        // Empty is valid, and quotes/backslashes/spaces/semicolons are content
        // rather than zone-file syntax or extra fields.
        assert_eq!(
            parse_value("NOERROR;TXT;").unwrap(),
            DnsRewriteValue::Txt(String::new())
        );
        assert_eq!(
            parse_value("NOERROR;TXT;  two  spaces").unwrap(),
            DnsRewriteValue::Txt("  two  spaces".to_owned())
        );
        assert_eq!(
            parse_value("NOERROR;TXT;\"quoted\"\\path").unwrap(),
            DnsRewriteValue::Txt("\"quoted\"\\path".to_owned())
        );
        assert_eq!(
            parse_value("noerror;txt;a;b;c").unwrap(),
            DnsRewriteValue::Txt("a;b;c".to_owned())
        );
        assert_eq!(
            parse_value("NOERROR;TXT;bad\u{7}byte").unwrap_err().0,
            DiagnosticKind::Malformed
        );
        // Non-TXT forms still reject the extra delimiter.
        assert_eq!(
            parse_value("NOERROR;A;192.0.2.1;extra").unwrap_err().0,
            DiagnosticKind::Unsupported
        );
        assert_eq!(
            parse_value("NXDOMAIN;;a;b").unwrap_err().0,
            DiagnosticKind::Unsupported
        );
    }

    #[test]
    fn owner_suffixes_stop_at_label_boundaries() {
        let suffixes: Vec<&str> = owner_suffixes("a.b.example.com").collect();
        assert_eq!(
            suffixes,
            ["a.b.example.com", "b.example.com", "example.com", "com"]
        );
    }
}
