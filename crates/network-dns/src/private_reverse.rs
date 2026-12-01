//! Reviewed snapshot of the IANA locally-served reverse zones.
//!
//! Source of record: the IPv4 and IPv6 subregistries of the IANA
//! Locally-Served DNS Zones registry, last updated 2025-06-16. The snapshot is
//! compiled into the worker: there is no runtime fetch, no second parser, no
//! second suffix walk and no local cache implementation. Forward special-use
//! names and the transport-independent locally-served zones are deliberately
//! not part of this reverse-only table.
//!
//! The checked-in string table below is the single source of truth. Parsed
//! names and derived reverse networks are obtained from it with the maintained
//! Hickory `Name` parser, so they cannot drift into a second list.

use std::collections::BTreeMap;
use std::str::FromStr;
use std::sync::OnceLock;

use anyhow::Result;
use hickory_server::net::runtime::TokioRuntimeProvider;
use hickory_server::proto::rr::rdata::{NS as NsData, SOA};
use hickory_server::proto::rr::{Name, RData, Record, RecordSet, RecordType, RrKey};
use hickory_server::store::in_memory::InMemoryZoneHandler;
use hickory_server::zone_handler::{AxfrPolicy, ZoneType};

/// The 97 reviewed reverse origins of the registry snapshot, in the order
/// published by the registry. Keys are canonical lower-case FQDNs; comparison
/// is case-insensitive and label-based, so an operator may spell them in any
/// case without changing which origin is selected.
pub(crate) const ORIGINS: &[&str] = &[
    "10.in-addr.arpa.",
    "16.172.in-addr.arpa.",
    "17.172.in-addr.arpa.",
    "18.172.in-addr.arpa.",
    "19.172.in-addr.arpa.",
    "20.172.in-addr.arpa.",
    "21.172.in-addr.arpa.",
    "22.172.in-addr.arpa.",
    "23.172.in-addr.arpa.",
    "24.172.in-addr.arpa.",
    "25.172.in-addr.arpa.",
    "26.172.in-addr.arpa.",
    "27.172.in-addr.arpa.",
    "28.172.in-addr.arpa.",
    "29.172.in-addr.arpa.",
    "30.172.in-addr.arpa.",
    "31.172.in-addr.arpa.",
    "168.192.in-addr.arpa.",
    "0.in-addr.arpa.",
    "127.in-addr.arpa.",
    "254.169.in-addr.arpa.",
    "2.0.192.in-addr.arpa.",
    "100.51.198.in-addr.arpa.",
    "113.0.203.in-addr.arpa.",
    "255.255.255.255.in-addr.arpa.",
    "64.100.in-addr.arpa.",
    "65.100.in-addr.arpa.",
    "66.100.in-addr.arpa.",
    "67.100.in-addr.arpa.",
    "68.100.in-addr.arpa.",
    "69.100.in-addr.arpa.",
    "70.100.in-addr.arpa.",
    "71.100.in-addr.arpa.",
    "72.100.in-addr.arpa.",
    "73.100.in-addr.arpa.",
    "74.100.in-addr.arpa.",
    "75.100.in-addr.arpa.",
    "76.100.in-addr.arpa.",
    "77.100.in-addr.arpa.",
    "78.100.in-addr.arpa.",
    "79.100.in-addr.arpa.",
    "80.100.in-addr.arpa.",
    "81.100.in-addr.arpa.",
    "82.100.in-addr.arpa.",
    "83.100.in-addr.arpa.",
    "84.100.in-addr.arpa.",
    "85.100.in-addr.arpa.",
    "86.100.in-addr.arpa.",
    "87.100.in-addr.arpa.",
    "88.100.in-addr.arpa.",
    "89.100.in-addr.arpa.",
    "90.100.in-addr.arpa.",
    "91.100.in-addr.arpa.",
    "92.100.in-addr.arpa.",
    "93.100.in-addr.arpa.",
    "94.100.in-addr.arpa.",
    "95.100.in-addr.arpa.",
    "96.100.in-addr.arpa.",
    "97.100.in-addr.arpa.",
    "98.100.in-addr.arpa.",
    "99.100.in-addr.arpa.",
    "100.100.in-addr.arpa.",
    "101.100.in-addr.arpa.",
    "102.100.in-addr.arpa.",
    "103.100.in-addr.arpa.",
    "104.100.in-addr.arpa.",
    "105.100.in-addr.arpa.",
    "106.100.in-addr.arpa.",
    "107.100.in-addr.arpa.",
    "108.100.in-addr.arpa.",
    "109.100.in-addr.arpa.",
    "110.100.in-addr.arpa.",
    "111.100.in-addr.arpa.",
    "112.100.in-addr.arpa.",
    "113.100.in-addr.arpa.",
    "114.100.in-addr.arpa.",
    "115.100.in-addr.arpa.",
    "116.100.in-addr.arpa.",
    "117.100.in-addr.arpa.",
    "118.100.in-addr.arpa.",
    "119.100.in-addr.arpa.",
    "120.100.in-addr.arpa.",
    "121.100.in-addr.arpa.",
    "122.100.in-addr.arpa.",
    "123.100.in-addr.arpa.",
    "124.100.in-addr.arpa.",
    "125.100.in-addr.arpa.",
    "126.100.in-addr.arpa.",
    "127.100.in-addr.arpa.",
    "0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.ip6.arpa.",
    "1.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.ip6.arpa.",
    "d.f.ip6.arpa.",
    "8.e.f.ip6.arpa.",
    "9.e.f.ip6.arpa.",
    "a.e.f.ip6.arpa.",
    "b.e.f.ip6.arpa.",
    "8.b.d.0.1.0.0.2.ip6.arpa.",
];

/// The same table parsed once with the maintained name parser. Construction
/// fails loud on a malformed checked-in entry; a unit test covers every row.
fn parsed_origins() -> &'static [Name] {
    static PARSED: OnceLock<Vec<Name>> = OnceLock::new();
    PARSED.get_or_init(|| {
        ORIGINS
            .iter()
            .map(|origin| Name::from_str(origin).expect("checked-in origin must parse"))
            .collect()
    })
}

/// All reviewed guarded origins as parsed names. Each call returns a fresh
/// vector so a caller can register or inspect them without mutating shared
/// state.
pub(crate) fn origins() -> Vec<Name> {
    parsed_origins().to_vec()
}

/// True when `name` is exactly one of the checked-in origins. Comparison is
/// label-based and case-insensitive (the maintained `Name` equality), and a
/// relative name never matches an absolute origin.
pub(crate) fn is_guarded_origin(name: &Name) -> bool {
    name.is_fqdn() && parsed_origins().iter().any(|origin| origin == name)
}

/// True when `name` is one of the checked-in origins or falls at or below one
/// of them. Config validation applies this predicate to an ordinary route only
/// while the guard is active; an explicit `enabled: false` is the deliberate
/// privacy opt-out that restores ordinary routing. An *ancestor* such as
/// `arpa.` or `in-addr.arpa.` is deliberately false, so it can still carry an
/// ordinary domain route while the more-specific guard wins longest-suffix
/// selection. The maintained `Name::zone_of` performs the label walk.
pub(crate) fn contains_guarded_name(name: &Name) -> bool {
    parsed_origins().iter().any(|origin| origin.zone_of(name))
}

/// RFC 6303 section 3 empty-zone shape: SOA and NS only, no address glue.
/// MNAME and the NS target are the zone apex, RNAME is `nobody.invalid.`, and
/// the record TTL and negative TTL match at 10800 seconds. The existing
/// operator-zone helper and its SOA are untouched; this is a separate builder.
const EMPTY_ZONE_TTL: u32 = 10_800;

pub(crate) fn empty_zone(origin: &Name) -> Result<InMemoryZoneHandler<TokioRuntimeProvider>> {
    let mut map: BTreeMap<RrKey, RecordSet> = BTreeMap::new();
    let apex = RrKey::new(origin.clone().into(), RecordType::SOA);
    let soa = Record::from_rdata(
        origin.clone(),
        EMPTY_ZONE_TTL,
        RData::SOA(SOA::new(
            origin.clone(),
            Name::from_str("nobody.invalid.")?,
            1,
            3600,
            1200,
            604_800,
            EMPTY_ZONE_TTL,
        )),
    );
    map.insert(apex, soa.into());
    map.insert(
        RrKey::new(origin.clone().into(), RecordType::NS),
        Record::from_rdata(
            origin.clone(),
            EMPTY_ZONE_TTL,
            RData::NS(NsData(origin.clone())),
        )
        .into(),
    );
    InMemoryZoneHandler::<TokioRuntimeProvider>::new(
        origin.clone(),
        map,
        ZoneType::Primary,
        AxfrPolicy::Deny,
    )
    .map_err(anyhow::Error::msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn reviewed_table_has_the_expected_count_and_no_case_folded_duplicates() {
        assert_eq!(ORIGINS.len(), 97);
        let mut seen = BTreeSet::new();
        for origin in ORIGINS {
            assert!(origin.ends_with('.'), "origin is not an FQDN: {origin}");
            assert!(origin.is_ascii(), "origin is not ASCII: {origin}");
            assert!(!origin.contains('*'), "origin is a wildcard: {origin}");
            assert!(
                seen.insert(origin.to_ascii_lowercase()),
                "duplicate origin after folding: {origin}"
            );
        }
    }

    #[test]
    fn every_origin_parses_and_derives_a_maintained_reverse_network() {
        for origin in origins() {
            assert!(origin.is_fqdn());
            assert!(is_guarded_origin(&origin));
            assert!(contains_guarded_name(&origin));
            origin
                .parse_arpa_name()
                .expect("checked-in origin must parse as an arpa network");
        }
    }

    #[test]
    fn containment_is_label_based_case_insensitive_and_never_matches_ancestors() {
        let inside = Name::from_str("1.0.10.IN-ADDR.ARPA.").unwrap();
        assert!(contains_guarded_name(&inside));
        assert!(
            !is_guarded_origin(&inside),
            "a name under an origin is not the origin"
        );
        for outside in [
            "arpa.",
            "in-addr.arpa.",
            "11.in-addr.arpa.",
            "not10.in-addr.arpa.",
            "10.in-addr.arpa.example.",
        ] {
            let name = Name::from_str(outside).unwrap();
            assert!(
                !contains_guarded_name(&name),
                "unexpected containment for {outside}"
            );
            assert!(!is_guarded_origin(&name));
        }
        let v6 = Name::from_str(
            "1.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.ip6.arpa.",
        )
        .unwrap();
        assert!(contains_guarded_name(&v6));
        let loopback = Name::from_str(
            "2.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.ip6.arpa.",
        )
        .unwrap();
        assert!(!contains_guarded_name(&loopback));
    }

    #[test]
    fn every_guarded_origin_builds_an_empty_authoritative_zone() {
        for origin in origins() {
            empty_zone(&origin).expect("RFC 6303 empty zone must build");
        }
    }
}
