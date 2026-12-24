//! Real socket tests for global and per-device SafeSearch policies.
//!
//! Providers use only the hostnames named by their official support documents:
//! the checked-in `www.<supported Google domain>` catalog (including
//! www.google.com.au and www.google.co.nz) -> forcesafesearch.google.com,
//! www.bing.com / edgeservices.bing.com -> strict.bing.com, and the five exact
//! YouTube aliases -> restrict.youtube.com (strict) or
//! restrictmoderate.youtube.com (moderate). The document's do-not-CNAME names
//! are never rewritten. No provider IP is configured: the worker follows the
//! CNAME through its configured upstream with the maintained Hickory resolver
//! and returns usable A/AAAA glue.
//!
//! Every upstream here is a second in-process Vantyr server with authoritative
//! local zones for the target names. No test sends traffic to a public
//! resolver, touches the host resolver, edits hosts files or opens a socket
//! outside loopback.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use crate::support::{addresses, assert_code, cname_targets, tcp_query, udp_query};
use hickory_server::proto::op::{Message, ResponseCode};
use hickory_server::proto::rr::{RData, RecordType};
use serde_json::{json, Value};
use vantyr_network_dns::{Config, DnsServer};

const HOUSEHOLD: &str = "11111111-2222-3333-4444-555555555555";
const DEVICE: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
const GOOGLE_TARGET: &str = "forcesafesearch.google.com.";
const BING_TARGET: &str = "strict.bing.com.";
const YOUTUBE_STRICT_TARGET: &str = "restrict.youtube.com.";
const YOUTUBE_MODERATE_TARGET: &str = "restrictmoderate.youtube.com.";

const GOOGLE_ONLY: &str = r#"{"enabled":true,"google":true,"bing":false}"#;
const BING_ONLY: &str = r#"{"enabled":true,"google":false,"bing":true}"#;
const DISABLED_BUT_REQUESTED: &str = r#"{"enabled":false,"google":true,"bing":true}"#;
const YOUTUBE_STRICT: &str = r#"{"enabled":true,"google":false,"bing":false,"youtube":"strict"}"#;
const YOUTUBE_MODERATE: &str =
    r#"{"enabled":true,"google":false,"bing":false,"youtube":"moderate"}"#;
const YOUTUBE_OFF: &str = r#"{"enabled":true,"google":false,"bing":false,"youtube":"off"}"#;

/// The five exact aliases named by the YouTube DNS instruction.
const YOUTUBE_ALIASES: &[&str] = &[
    "www.youtube.com.",
    "m.youtube.com.",
    "youtubei.googleapis.com.",
    "youtube.googleapis.com.",
    "www.youtube-nocookie.com.",
];

fn source() -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2))
}

fn source_at(last: u8) -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(127, 0, 0, last))
}

fn v4(value: u8) -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(192, 0, 2, value))
}

/// Authoritative loopback upstream. The official target names resolve only
/// here, from in-memory zones, so an answer proves resolution through the
/// configured upstream rather than a remembered provider address.
fn upstream_config(port: u16) -> String {
    format!(
        r#"{{
  "household_id": "{HOUSEHOLD}",
  "policy_revision": 3,
  "bind": {{ "address": "127.0.0.1", "port": {port} }},
  "local_zones": {{
    "forcesafesearch.google.com.": [
      {{ "type": "a", "name": "forcesafesearch.google.com.", "ttl": 60, "addr": "192.0.2.120" }},
      {{ "type": "aaaa", "name": "forcesafesearch.google.com.", "ttl": 60, "addr": "2001:db8::120" }}
    ],
    "strict.bing.com.": [
      {{ "type": "a", "name": "strict.bing.com.", "ttl": 60, "addr": "192.0.2.220" }},
      {{ "type": "aaaa", "name": "strict.bing.com.", "ttl": 60, "addr": "2001:db8::220" }}
    ],
    "www.google.com.": [
      {{ "type": "a", "name": "www.google.com.", "ttl": 30, "addr": "192.0.2.10" }}
    ],
    "www.google.com.au.": [
      {{ "type": "a", "name": "www.google.com.au.", "ttl": 30, "addr": "192.0.2.30" }}
    ],
    "www.google.co.nz.": [
      {{ "type": "a", "name": "www.google.co.nz.", "ttl": 30, "addr": "192.0.2.31" }}
    ],
    "mail.google.com.": [
      {{ "type": "a", "name": "mail.google.com.", "ttl": 30, "addr": "192.0.2.32" }}
    ],
    "www.bing.com.": [
      {{ "type": "a", "name": "www.bing.com.", "ttl": 30, "addr": "192.0.2.20" }}
    ],
    "unrelated.test.": [
      {{ "type": "a", "name": "unrelated.test.", "ttl": 30, "addr": "192.0.2.50" }}
    ],
    "restrict.youtube.com.": [
      {{ "type": "a", "name": "restrict.youtube.com.", "ttl": 60, "addr": "192.0.2.140" }},
      {{ "type": "aaaa", "name": "restrict.youtube.com.", "ttl": 60, "addr": "2001:db8::140" }}
    ],
    "restrictmoderate.youtube.com.": [
      {{ "type": "a", "name": "restrictmoderate.youtube.com.", "ttl": 60, "addr": "192.0.2.150" }},
      {{ "type": "aaaa", "name": "restrictmoderate.youtube.com.", "ttl": 60, "addr": "2001:db8::150" }}
    ],
    "www.youtube.com.": [
      {{ "type": "a", "name": "www.youtube.com.", "ttl": 30, "addr": "192.0.2.60" }}
    ],
    "m.youtube.com.": [
      {{ "type": "a", "name": "m.youtube.com.", "ttl": 30, "addr": "192.0.2.61" }}
    ],
    "youtubei.googleapis.com.": [
      {{ "type": "a", "name": "youtubei.googleapis.com.", "ttl": 30, "addr": "192.0.2.62" }}
    ],
    "youtube.googleapis.com.": [
      {{ "type": "a", "name": "youtube.googleapis.com.", "ttl": 30, "addr": "192.0.2.63" }}
    ],
    "www.youtube-nocookie.com.": [
      {{ "type": "a", "name": "www.youtube-nocookie.com.", "ttl": 30, "addr": "192.0.2.64" }}
    ],
    "youtube.com.": [
      {{ "type": "a", "name": "youtube.com.", "ttl": 30, "addr": "192.0.2.65" }}
    ],
    "s.ytimg.com.": [
      {{ "type": "a", "name": "s.ytimg.com.", "ttl": 30, "addr": "192.0.2.66" }}
    ],
    "youtu.be.": [
      {{ "type": "a", "name": "youtu.be.", "ttl": 30, "addr": "192.0.2.67" }}
    ],
    "googleapis.com.": [
      {{ "type": "a", "name": "googleapis.com.", "ttl": 30, "addr": "192.0.2.68" }}
    ],
    "youtubeeducation.com.": [
      {{ "type": "a", "name": "youtubeeducation.com.", "ttl": 30, "addr": "192.0.2.69" }}
    ]
  }},
  "profiles": {{
    "adult": [
      {{ "effect": "allow", "match": {{ "type": "suffix", "value": "google.com" }}, "reason": "upstream google" }},
      {{ "effect": "allow", "match": {{ "type": "suffix", "value": "google.com.au" }}, "reason": "upstream google au" }},
      {{ "effect": "allow", "match": {{ "type": "suffix", "value": "google.co.nz" }}, "reason": "upstream google nz" }},
      {{ "effect": "allow", "match": {{ "type": "suffix", "value": "bing.com" }}, "reason": "upstream bing" }},
      {{ "effect": "allow", "match": {{ "type": "suffix", "value": "youtube.com" }}, "reason": "upstream youtube" }},
      {{ "effect": "allow", "match": {{ "type": "suffix", "value": "googleapis.com" }}, "reason": "upstream googleapis" }},
      {{ "effect": "allow", "match": {{ "type": "suffix", "value": "youtube-nocookie.com" }}, "reason": "upstream nocookie" }},
      {{ "effect": "allow", "match": {{ "type": "suffix", "value": "ytimg.com" }}, "reason": "upstream ytimg" }},
      {{ "effect": "allow", "match": {{ "type": "exact", "value": "youtu.be" }}, "reason": "upstream youtu.be" }},
      {{ "effect": "allow", "match": {{ "type": "suffix", "value": "youtubeeducation.com" }}, "reason": "upstream youtubeeducation" }},
      {{ "effect": "allow", "match": {{ "type": "suffix", "value": "test" }}, "reason": "upstream test" }}
    ],
    "restricted": [
      {{ "effect": "deny", "match": {{ "type": "suffix", "value": "test" }}, "reason": "upstream deny" }}
    ]
  }},
  "default_device_profile": "restricted",
  "devices": [{{
    "id": "{DEVICE}",
    "default_profile": "adult",
    "source_ips": ["127.0.0.1", "127.0.0.2"]
  }}]
}}"#
    )
}

const DEFAULT_WORKER_DEVICES: &str = r#"[{
    "id": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
    "default_profile": "adult",
    "source_ips": ["127.0.0.2"]
  }]"#;

/// `extra_rules` is inserted before the allow rules so a test can add a
/// deny-before-rewrite guard without changing the rest of the profile. Device
/// overrides and the non-overridable baseline are explicit test inputs so the
/// same template serves both global and per-device tests.
fn worker_config_with(
    upstream: SocketAddr,
    safe_search: &str,
    extra_rules: &str,
    devices: &str,
    baseline: &str,
) -> String {
    format!(
        r#"{{
  "household_id": "{HOUSEHOLD}",
  "policy_revision": 7,
  "bind": {{ "address": "127.0.0.1", "port": 0 }},
  "upstreams": ["{upstream}"],
  "safe_search": {safe_search},
  "baseline": [{baseline}],
  "profiles": {{
    "adult": [
      {extra_rules}
      {{ "effect": "allow", "match": {{ "type": "suffix", "value": "google.com" }}, "reason": "google" }},
      {{ "effect": "allow", "match": {{ "type": "suffix", "value": "google.com.au" }}, "reason": "google au" }},
      {{ "effect": "allow", "match": {{ "type": "suffix", "value": "google.co.nz" }}, "reason": "google nz" }},
      {{ "effect": "allow", "match": {{ "type": "suffix", "value": "bing.com" }}, "reason": "bing" }},
      {{ "effect": "allow", "match": {{ "type": "suffix", "value": "youtube.com" }}, "reason": "youtube" }},
      {{ "effect": "allow", "match": {{ "type": "suffix", "value": "googleapis.com" }}, "reason": "googleapis" }},
      {{ "effect": "allow", "match": {{ "type": "suffix", "value": "youtube-nocookie.com" }}, "reason": "nocookie" }},
      {{ "effect": "allow", "match": {{ "type": "suffix", "value": "ytimg.com" }}, "reason": "ytimg" }},
      {{ "effect": "allow", "match": {{ "type": "exact", "value": "youtu.be" }}, "reason": "youtu.be" }},
      {{ "effect": "allow", "match": {{ "type": "suffix", "value": "youtubeeducation.com" }}, "reason": "youtubeeducation" }},
      {{ "effect": "allow", "match": {{ "type": "suffix", "value": "test" }}, "reason": "test" }}
    ],
    "restricted": [
      {{ "effect": "deny", "match": {{ "type": "suffix", "value": "google.com" }}, "reason": "restricted google" }},
      {{ "effect": "deny", "match": {{ "type": "suffix", "value": "google.com.au" }}, "reason": "restricted google au" }},
      {{ "effect": "deny", "match": {{ "type": "suffix", "value": "google.co.nz" }}, "reason": "restricted google nz" }},
      {{ "effect": "deny", "match": {{ "type": "suffix", "value": "bing.com" }}, "reason": "restricted bing" }},
      {{ "effect": "deny", "match": {{ "type": "suffix", "value": "test" }}, "reason": "restricted test" }}
    ]
  }},
  "default_device_profile": "restricted",
  "devices": {devices}
}}"#
    )
}

fn worker_config(upstream: SocketAddr, safe_search: &str, extra_rules: &str) -> String {
    worker_config_with(
        upstream,
        safe_search,
        extra_rules,
        DEFAULT_WORKER_DEVICES,
        "",
    )
}

async fn start_worker_with(
    safe_search: &str,
    extra_rules: &str,
    devices: &str,
    baseline: &str,
) -> (DnsServer, DnsServer) {
    let upstream = DnsServer::start(Config::parse(upstream_config(0).as_bytes()).unwrap())
        .await
        .unwrap();
    let worker = DnsServer::start(
        Config::parse(
            worker_config_with(
                upstream.bind_addr(),
                safe_search,
                extra_rules,
                devices,
                baseline,
            )
            .as_bytes(),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    (worker, upstream)
}

async fn start_worker(safe_search: &str, extra_rules: &str) -> (DnsServer, DnsServer) {
    start_worker_with(safe_search, extra_rules, DEFAULT_WORKER_DEVICES, "").await
}

/// Address records must belong to the canonical target, not to the original
/// question name. This is what proves the CNAME was actually followed.
fn addresses_owned_by(message: &Message, target: &str) -> bool {
    message.answers.iter().any(|record| {
        matches!(&record.data, RData::A(_) | RData::AAAA(_))
            && record.name.to_string().eq_ignore_ascii_case(target)
    })
}

#[tokio::test]
async fn each_provider_rewrites_its_exact_owners_and_resolves_the_target() {
    let google = ["www.google.com.", "www.google.com.au.", "www.google.co.nz."];
    let bing = ["www.bing.com.", "edgeservices.bing.com."];
    for (safe_search, owners, target, last_v4, v6) in [
        (
            GOOGLE_ONLY,
            &google[..],
            GOOGLE_TARGET,
            120,
            "2001:db8::120",
        ),
        (BING_ONLY, &bing[..], BING_TARGET, 220, "2001:db8::220"),
        (
            YOUTUBE_STRICT,
            YOUTUBE_ALIASES,
            YOUTUBE_STRICT_TARGET,
            140,
            "2001:db8::140",
        ),
        (
            YOUTUBE_MODERATE,
            YOUTUBE_ALIASES,
            YOUTUBE_MODERATE_TARGET,
            150,
            "2001:db8::150",
        ),
    ] {
        let (worker, upstream) = start_worker(safe_search, "").await;
        for owner in owners {
            for (kind, glue) in [
                (RecordType::A, v4(last_v4)),
                (RecordType::AAAA, v6.parse().unwrap()),
            ] {
                let answer = udp_query(source(), worker.bind_addr(), owner, kind).await;
                assert_code(&answer, ResponseCode::NoError);
                assert!(
                    cname_targets(&answer).contains(&target.to_owned()),
                    "missing CNAME for {owner} {kind}: {:?}",
                    answer.answers
                );
                assert!(
                    addresses(&answer).contains(&glue),
                    "no usable glue for {owner} {kind}: {:?}",
                    answer.answers
                );
                assert!(addresses_owned_by(&answer, target));
            }
        }
        worker.stop().await;
        upstream.stop().await;
    }
}

/// Only the exact catalog owners are rewritten: neighbours that match the same
/// allow rules, YouTube's do-not-CNAME names, the targets themselves and every
/// owner of a switched-off provider keep their normal answer.
#[tokio::test]
async fn other_names_and_disabled_providers_keep_their_normal_answer() {
    let all_on = r#"{"enabled":true,"google":true,"bing":true,"youtube":"strict"}"#;
    for (safe_search, names) in [
        (
            all_on,
            &[
                ("mail.google.com.", 32),
                ("unrelated.test.", 50),
                ("youtube.com.", 65),
                ("s.ytimg.com.", 66),
                ("youtu.be.", 67),
                ("googleapis.com.", 68),
                ("youtubeeducation.com.", 69),
                (GOOGLE_TARGET, 120),
                (YOUTUBE_STRICT_TARGET, 140),
                (YOUTUBE_MODERATE_TARGET, 150),
            ][..],
        ),
        (
            DISABLED_BUT_REQUESTED,
            &[
                ("www.google.com.", 10),
                ("www.google.com.au.", 30),
                ("www.google.co.nz.", 31),
                ("www.bing.com.", 20),
            ][..],
        ),
        (
            YOUTUBE_OFF,
            &[
                ("www.youtube.com.", 60),
                ("m.youtube.com.", 61),
                ("youtubei.googleapis.com.", 62),
                ("youtube.googleapis.com.", 63),
                ("www.youtube-nocookie.com.", 64),
            ][..],
        ),
    ] {
        let (worker, upstream) = start_worker(safe_search, "").await;
        for (name, last) in names {
            let answer = udp_query(source(), worker.bind_addr(), name, RecordType::A).await;
            assert_code(&answer, ResponseCode::NoError);
            assert!(
                cname_targets(&answer).is_empty(),
                "{name} was rewritten under {safe_search}"
            );
            assert!(
                addresses(&answer).contains(&v4(*last)),
                "{name} did not keep its normal answer: {:?}",
                answer.answers
            );
        }
        worker.stop().await;
        upstream.stop().await;
    }
}

#[tokio::test]
async fn denied_canonical_target_blocks_the_rewritten_answer() {
    for (safe_search, owner, target) in [
        (GOOGLE_ONLY, "www.google.com.", "forcesafesearch.google.com"),
        (YOUTUBE_STRICT, "www.youtube.com.", "restrict.youtube.com"),
    ] {
        let deny = format!(
            r#"{{ "effect": "deny", "match": {{"type": "exact", "value": "{target}"}}, "reason": "target deny" }},"#
        );
        let (worker, upstream) = start_worker(safe_search, &deny).await;
        let answer = udp_query(source(), worker.bind_addr(), owner, RecordType::A).await;
        assert_code(&answer, ResponseCode::NXDomain);
        assert!(cname_targets(&answer).is_empty());
        assert!(addresses(&answer).is_empty());
        worker.stop().await;
        upstream.stop().await;
    }
}

/// Two configured devices carry different full policies while the global
/// default is off. Any rewrite therefore proves a per-device override rather
/// than a leaked global setting, and the same query takes different provider
/// paths from different sources over real UDP and TCP sockets.
#[tokio::test]
async fn per_device_overrides_select_distinct_providers_over_udp_and_tcp() {
    let devices = r#"[
      {"id":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee","default_profile":"adult","source_ips":["127.0.0.2"],"safe_search":{"enabled":true,"google":true,"bing":false,"youtube":"off"}},
      {"id":"bbbbbbbb-cccc-dddd-eeee-ffffffffffff","default_profile":"adult","source_ips":["127.0.0.3"],"safe_search":{"enabled":true,"google":false,"bing":true,"youtube":"strict"}}
    ]"#;
    let (worker, upstream) = start_worker_with(DISABLED_BUT_REQUESTED, "", devices, "").await;
    let addr = worker.bind_addr();

    // UDP, device A: Google override is active and resolves through upstream.
    let a = udp_query(source(), addr, "www.google.com.", RecordType::A).await;
    assert_code(&a, ResponseCode::NoError);
    assert!(
        cname_targets(&a).contains(&GOOGLE_TARGET.to_owned()),
        "device A did not use its Google override: {:?}",
        a.answers
    );
    assert!(addresses(&a).contains(&v4(120)));
    assert!(addresses_owned_by(&a, GOOGLE_TARGET));

    // TCP, device B: the other device's Google switch must not leak in.
    let b = tcp_query(source_at(3), addr, "www.google.com.", RecordType::A).await;
    assert_code(&b, ResponseCode::NoError);
    assert!(
        cname_targets(&b).is_empty(),
        "device B inherited device A's Google switch: {:?}",
        b.answers
    );
    assert!(addresses(&b).contains(&v4(10)));

    // TCP, device B: its own Bing override is active.
    let bing = tcp_query(source_at(3), addr, "www.bing.com.", RecordType::A).await;
    assert_code(&bing, ResponseCode::NoError);
    assert!(
        cname_targets(&bing).contains(&BING_TARGET.to_owned()),
        "device B did not use its Bing override: {:?}",
        bing.answers
    );
    assert!(addresses(&bing).contains(&v4(220)));
    assert!(addresses_owned_by(&bing, BING_TARGET));

    // UDP, device B: YouTube strict is independent of Google and Bing.
    let yt = udp_query(source_at(3), addr, "www.youtube.com.", RecordType::A).await;
    assert_code(&yt, ResponseCode::NoError);
    assert!(
        cname_targets(&yt).contains(&YOUTUBE_STRICT_TARGET.to_owned()),
        "device B did not use its YouTube override: {:?}",
        yt.answers
    );
    assert!(addresses(&yt).contains(&v4(140)));
    assert!(addresses_owned_by(&yt, YOUTUBE_STRICT_TARGET));

    worker.stop().await;
    upstream.stop().await;
}

/// A device with no override inherits the global default; an explicit
/// `enabled: false` override switches one device off while global is on; and
/// an unknown source keeps the restrictive profile even with global enabled.
#[tokio::test]
async fn inherited_device_and_unknown_source_keep_their_baseline_behaviour() {
    let devices = r#"[
      {"id":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee","default_profile":"adult","source_ips":["127.0.0.2"]},
      {"id":"bbbbbbbb-cccc-dddd-eeee-ffffffffffff","default_profile":"adult","source_ips":["127.0.0.3"],"safe_search":{"enabled":false,"google":true}}
    ]"#;
    let (worker, upstream) = start_worker_with(GOOGLE_ONLY, "", devices, "").await;
    let addr = worker.bind_addr();

    let inherited = udp_query(source(), addr, "www.google.com.", RecordType::A).await;
    assert_code(&inherited, ResponseCode::NoError);
    assert!(cname_targets(&inherited).contains(&GOOGLE_TARGET.to_owned()));
    assert!(addresses(&inherited).contains(&v4(120)));

    let disabled = udp_query(source_at(3), addr, "www.google.com.", RecordType::A).await;
    assert_code(&disabled, ResponseCode::NoError);
    assert!(
        cname_targets(&disabled).is_empty(),
        "explicit disabled override did not beat the enabled global default"
    );
    assert!(addresses(&disabled).contains(&v4(10)));

    let unknown = udp_query(source_at(99), addr, "www.google.com.", RecordType::A).await;
    assert_eq!(
        unknown.response_code,
        ResponseCode::NXDomain,
        "unknown source must stay on the restrictive deny profile"
    );
    assert!(cname_targets(&unknown).is_empty());
    assert!(addresses(&unknown).is_empty());

    worker.stop().await;
    upstream.stop().await;
}

/// The exact override wins over a broader CIDR, and the longest-prefix CIDR
/// wins among ranges. Both derived values (device identity and SafeSearch)
/// come from one selection helper, so the same client cannot see a different
/// provider policy from the device its query is attributed to.
#[tokio::test]
async fn device_override_uses_exact_ip_then_longest_cidr_priority() {
    let devices = r#"[
      {"id":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee","default_profile":"adult","source_ips":["127.0.0.2"],"safe_search":{"enabled":true,"google":true}},
      {"id":"bbbbbbbb-cccc-dddd-eeee-ffffffffffff","default_profile":"adult","source_ranges":["127.0.0.0/24"],"safe_search":{"enabled":true,"google":false,"bing":true}},
      {"id":"cccccccc-dddd-eeee-ffff-000000000000","default_profile":"adult","source_ranges":["127.0.0.16/28"],"safe_search":{"enabled":true,"youtube":"moderate"}}
    ]"#;
    let (worker, upstream) = start_worker_with(r#"{"enabled":false}"#, "", devices, "").await;
    let addr = worker.bind_addr();

    // Exact IP beats both ranges, including the narrower /28.
    let exact = udp_query(source(), addr, "www.google.com.", RecordType::A).await;
    assert_code(&exact, ResponseCode::NoError);
    assert!(cname_targets(&exact).contains(&GOOGLE_TARGET.to_owned()));
    assert!(addresses(&exact).contains(&v4(120)));

    // The /28 beats the /24 for both the policy and the device attribution.
    let specific = tcp_query(source_at(17), addr, "www.youtube.com.", RecordType::A).await;
    assert_code(&specific, ResponseCode::NoError);
    assert!(
        cname_targets(&specific).contains(&YOUTUBE_MODERATE_TARGET.to_owned()),
        "longest-prefix override was not selected: {:?}",
        specific.answers
    );
    assert!(addresses(&specific).contains(&v4(150)));

    // Other clients fall back to the /24 override, not the exact one.
    let broad = udp_query(source_at(40), addr, "www.google.com.", RecordType::A).await;
    assert_code(&broad, ResponseCode::NoError);
    assert!(cname_targets(&broad).is_empty());
    assert!(addresses(&broad).contains(&v4(10)));
    let broad_bing = udp_query(source_at(40), addr, "www.bing.com.", RecordType::A).await;
    assert_code(&broad_bing, ResponseCode::NoError);
    assert!(cname_targets(&broad_bing).contains(&BING_TARGET.to_owned()));
    assert!(addresses(&broad_bing).contains(&v4(220)));

    worker.stop().await;
    upstream.stop().await;
}

/// A device override never grants an allow privilege. The non-overridable
/// safety baseline and an explicit question deny still answer NXDOMAIN.
#[tokio::test]
async fn baseline_and_question_denies_precede_device_overrides() {
    let devices = r#"[
      {"id":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee","default_profile":"adult","source_ips":["127.0.0.2"],"safe_search":{"enabled":true,"google":true}},
      {"id":"bbbbbbbb-cccc-dddd-eeee-ffffffffffff","default_profile":"adult","source_ips":["127.0.0.3"],"safe_search":{"enabled":true,"bing":true}}
    ]"#;
    let baseline = r#"{"effect":"deny","match":{"type":"exact","value":"www.google.com"},"reason":"baseline deny"}"#;
    let question = r#"{ "effect": "deny", "match": {"type":"exact","value":"www.bing.com"}, "reason":"question deny" },"#;
    let (worker, upstream) =
        start_worker_with(r#"{"enabled":false}"#, question, devices, baseline).await;
    let addr = worker.bind_addr();

    let baseline_denied = udp_query(source(), addr, "www.google.com.", RecordType::A).await;
    assert_code(&baseline_denied, ResponseCode::NXDomain);
    assert!(cname_targets(&baseline_denied).is_empty());
    assert!(addresses(&baseline_denied).is_empty());

    let question_denied = udp_query(source_at(3), addr, "www.bing.com.", RecordType::A).await;
    assert_code(&question_denied, ResponseCode::NXDomain);
    assert!(cname_targets(&question_denied).is_empty());
    assert!(addresses(&question_denied).is_empty());

    worker.stop().await;
    upstream.stop().await;
}

/// Inject operator-local settings into a generated worker config without
/// changing the shared template.
fn with_settings(config: &str, settings: Value) -> String {
    let mut value: Value = serde_json::from_str(config).unwrap();
    for (key, field) in settings.as_object().unwrap() {
        value[key.clone()] = field.clone();
    }
    serde_json::to_string(&value).unwrap()
}

/// The canonical target is followed through its OWN route, not the pool that
/// answered the original question name. Stopping that route fails closed: the
/// root pool's conflicting glue is never used as a fallback.
#[tokio::test]
async fn canonical_target_glue_uses_target_name_route_and_fails_closed() {
    let root = DnsServer::start(Config::parse(upstream_config(0).as_bytes()).unwrap())
        .await
        .unwrap();
    let private = DnsServer::start(
        Config::parse(
            upstream_config(0)
                .replace("192.0.2.120", "192.0.2.121")
                .as_bytes(),
        )
        .unwrap(),
    )
    .await
    .unwrap();

    let settings = json!({
        "upstream_routes": [{
            "suffix": GOOGLE_TARGET,
            "target": {"mode": "plain", "upstreams": [private.bind_addr().to_string()]}
        }],
        // No warm cache may hide the stopped route on the second query.
        "cache": {"max_entries": 0}
    });
    let config = with_settings(&worker_config(root.bind_addr(), GOOGLE_ONLY, ""), settings);
    let worker = DnsServer::start(Config::parse(config.as_bytes()).unwrap())
        .await
        .unwrap();
    let addr = worker.bind_addr();

    let answer = udp_query(source(), addr, "www.google.com.", RecordType::A).await;
    assert_code(&answer, ResponseCode::NoError);
    assert!(cname_targets(&answer).contains(&GOOGLE_TARGET.to_owned()));
    assert!(
        addresses(&answer).contains(&v4(121)),
        "target glue did not come from the route: {:?}",
        answer.answers
    );
    assert!(addresses_owned_by(&answer, GOOGLE_TARGET));

    private.stop().await;
    let failed = udp_query(source(), addr, "www.google.com.", RecordType::A).await;
    assert_code(&failed, ResponseCode::ServFail);
    assert!(
        cname_targets(&failed).is_empty(),
        "a bare CNAME escaped on failure"
    );
    assert!(
        addresses(&failed).is_empty(),
        "target lookup fell back to the root pool"
    );

    worker.stop().await;
    root.stop().await;
}

/// An authoritative local zone for the canonical target is honoured by the
/// selected ZoneHandler itself: the glue resolves even with no upstream alive,
/// because the local handler never egresses.
#[tokio::test]
async fn canonical_target_in_a_local_zone_needs_no_upstream() {
    let root = DnsServer::start(Config::parse(upstream_config(0).as_bytes()).unwrap())
        .await
        .unwrap();
    let settings = json!({
        "local_zones": {
            (GOOGLE_TARGET): [{
                "type": "a", "name": GOOGLE_TARGET, "ttl": 60, "addr": "192.0.2.122"
            }]
        }
    });
    let config = with_settings(&worker_config(root.bind_addr(), GOOGLE_ONLY, ""), settings);
    let worker = DnsServer::start(Config::parse(config.as_bytes()).unwrap())
        .await
        .unwrap();
    let addr = worker.bind_addr();

    let answer = tcp_query(source(), addr, "www.google.com.", RecordType::A).await;
    assert_code(&answer, ResponseCode::NoError);
    assert!(cname_targets(&answer).contains(&GOOGLE_TARGET.to_owned()));
    assert!(addresses(&answer).contains(&v4(122)));
    assert!(addresses_owned_by(&answer, GOOGLE_TARGET));

    root.stop().await;
    let still = udp_query(source(), addr, "www.google.com.", RecordType::A).await;
    assert_code(&still, ResponseCode::NoError);
    assert!(addresses(&still).contains(&v4(122)));
    worker.stop().await;
}
