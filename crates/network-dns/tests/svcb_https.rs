//! Real UDP/TCP tests for SVCB/HTTPS filtering through a test-only loopback
//! upstream. The upstream parses genuine Hickory messages and answers with
//! typed `SVCB::new`/`HTTPS` records; no DNS wire format is authored here and
//! no host resolver, firewall or privileged port is touched.

mod support;

use std::collections::HashMap;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use hickory_server::proto::op::{Message, ResponseCode};
use hickory_server::proto::rr::rdata::svcb::{
    Alpn, EchConfigList, IpHint, Mandatory, SvcParamKey, SvcParamValue, Unknown,
};
use hickory_server::proto::rr::rdata::{A as AData, AAAA as AaaaData, HTTPS, SVCB};
use hickory_server::proto::rr::{Name, RData, Record, RecordType};
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use vantyr_network_dns::{DecisionObservation, DnsEventDto, DnsServer, DurableOptions, EventQueue};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn mapped() -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2))
}
fn unknown() -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(127, 0, 0, 3))
}

struct Fixture {
    dir: PathBuf,
    config: PathBuf,
    state: PathBuf,
    hosts: PathBuf,
    abp: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn fixture(name: &str) -> Fixture {
    let serial = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "vantyr-dns-svcb-{}-{name}-{serial}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    Fixture {
        config: dir.join("dns.json"),
        state: dir.join("state.json"),
        hosts: dir.join("hosts.txt"),
        abp: dir.join("ads.txt"),
        dir,
    }
}

impl Fixture {
    fn write_lists(&self, hosts: &str, abp: &str) {
        fs::write(&self.hosts, hosts).unwrap();
        fs::write(&self.abp, abp).unwrap();
    }

    /// `extra` is appended verbatim after `filter` and must be comma-prefixed.
    fn config(&self, upstream: SocketAddr, extra: &str) -> String {
        format!(
            r#"{{
  "household_id": "{HOUSEHOLD}",
  "policy_revision": 7,
  "bind": {{ "address": "127.0.0.1", "port": 0 }},
  "deny": {{ "mode": "nxdomain" }},
  "upstreams": ["{upstream}"],
  "profiles": {{
    "adult": [
      {{ "effect": "deny", "match": {{ "type": "exact", "value": "never.filter.example" }}, "reason": "adult never" }},
      {{ "effect": "allow", "match": {{ "type": "suffix", "value": "filter.example" }}, "reason": "adult filter" }}
    ],
    "restricted": [
      {{ "effect": "deny", "match": {{ "type": "suffix", "value": "filter.example" }}, "reason": "restricted filter" }}
    ]
  }},
  "default_device_profile": "restricted",
  "devices": [{{
    "id": "{MAPPED_DEVICE}",
    "default_profile": "adult",
    "source_ips": ["127.0.0.2"]
  }}],
  "filter": {{
    "sources": [
      {{"id":"hosts-local","format":"hosts","path":"{}"}},
      {{"id":"abp-local","format":"abp","path":"{}"}}
    ],
    "catalog": {{
      "version": "v1",
      "services": [
        {{"id":"social","label":"Social","version":"1",
          "domains":[{{"type":"exact","value":"social.filter.example"}}],
          "source":"operator-provided","evidence":"operator selection"}}
      ]
    }},
    "selected_services": ["social"]
  }}{extra}
}}"#,
            self.hosts.display(),
            self.abp.display(),
        )
    }

    fn options(&self) -> DurableOptions {
        DurableOptions {
            state_path: self.state.clone(),
            worker_id: "dns-svcb-worker".to_owned(),
            config_path: Some(self.config.clone()),
            now: Utc::now(),
            hooks: None,
        }
    }
}

#[derive(Default, Clone)]
struct ResponseSpec {
    answers: Vec<Record>,
    authorities: Vec<Record>,
    additionals: Vec<Record>,
}

struct MockUpstream {
    addr: SocketAddr,
    queries: Arc<Mutex<Vec<(String, RecordType, bool)>>>,
    tasks: [tokio::task::JoinHandle<()>; 2],
}

impl Drop for MockUpstream {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

impl MockUpstream {
    fn log(&self) -> Vec<(String, RecordType, bool)> {
        self.queries.lock().unwrap().clone()
    }

    fn count_for(&self, name: &str) -> usize {
        self.queries
            .lock()
            .unwrap()
            .iter()
            .filter(|(query_name, _, _)| query_name == name)
            .count()
    }
}

fn build_response(
    query: &Message,
    queries: &Mutex<Vec<(String, RecordType, bool)>>,
    specs: &Mutex<HashMap<String, ResponseSpec>>,
    tcp: bool,
) -> Message {
    let Some(question) = query.queries.first() else {
        return query.clone().into_response();
    };
    let name = question.name().to_string().to_ascii_lowercase();
    let qtype = question.query_type();
    queries.lock().unwrap().push((name.clone(), qtype, tcp));
    let mut response = query.clone().into_response();
    if let Some(spec) = specs.lock().unwrap().get(&name) {
        response.answers.extend(spec.answers.iter().cloned());
        response
            .authorities
            .extend(spec.authorities.iter().cloned());
        response
            .additionals
            .extend(spec.additionals.iter().cloned());
    }
    response
}

/// Bind UDP and TCP on the same ephemeral loopback port. Every request is
/// parsed by Hickory and every answer is built from typed `RData` values.
async fn spawn_mock(specs: HashMap<String, ResponseSpec>) -> MockUpstream {
    // The two transport namespaces cannot be reserved atomically. Retry only
    // this fixture's ephemeral pair when TCP already occupies the UDP port.
    let mut pair = None;
    for _ in 0..32 {
        let udp = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = udp.local_addr().unwrap();
        match tokio::net::TcpListener::bind(addr).await {
            Ok(tcp) => {
                pair = Some((udp, tcp, addr));
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => continue,
            Err(error) => panic!("mock TCP bind failed: {error}"),
        }
    }
    let (udp, tcp, addr) = pair.expect("no free UDP/TCP ephemeral pair after 32 attempts");
    let queries = Arc::new(Mutex::new(Vec::new()));
    let specs = Arc::new(Mutex::new(specs));

    let udp_queries = Arc::clone(&queries);
    let udp_specs = Arc::clone(&specs);
    let udp_task = tokio::spawn(async move {
        let mut buffer = vec![0u8; 4096];
        loop {
            let Ok((len, peer)) = udp.recv_from(&mut buffer).await else {
                break;
            };
            let Ok(query) = Message::from_vec(&buffer[..len]) else {
                continue;
            };
            let response = build_response(&query, &udp_queries, &udp_specs, false);
            if let Ok(bytes) = response.to_vec() {
                let _ = udp.send_to(&bytes, peer).await;
            }
        }
    });

    let tcp_queries = Arc::clone(&queries);
    let tcp_specs = Arc::clone(&specs);
    let tcp_task = tokio::spawn(async move {
        // Dropping this owner aborts every accepted connection as well.
        let mut connections = tokio::task::JoinSet::new();
        loop {
            while connections.try_join_next().is_some() {}
            let Ok((mut stream, _)) = tcp.accept().await else {
                break;
            };
            let queries = Arc::clone(&tcp_queries);
            let specs = Arc::clone(&tcp_specs);
            connections.spawn(async move {
                loop {
                    let mut prefix = [0u8; 2];
                    if stream.read_exact(&mut prefix).await.is_err() {
                        break;
                    }
                    let mut buffer = vec![0u8; u16::from_be_bytes(prefix) as usize];
                    if stream.read_exact(&mut buffer).await.is_err() {
                        break;
                    }
                    let Ok(query) = Message::from_vec(&buffer) else {
                        break;
                    };
                    let response = build_response(&query, &queries, &specs, true);
                    let Ok(bytes) = response.to_vec() else {
                        break;
                    };
                    if stream
                        .write_all(&(bytes.len() as u16).to_be_bytes())
                        .await
                        .is_err()
                        || stream.write_all(&bytes).await.is_err()
                    {
                        break;
                    }
                }
            });
        }
    });

    MockUpstream {
        addr,
        queries,
        tasks: [udp_task, tcp_task],
    }
}

fn params(v4: &[Ipv4Addr], v6: &[Ipv6Addr]) -> Vec<(SvcParamKey, SvcParamValue)> {
    // Keys are emitted in increasing numeric order: alpn, port, ipv4hint,
    // ech, ipv6hint, private-use.
    vec![
        (
            SvcParamKey::Alpn,
            SvcParamValue::Alpn(Alpn(vec!["h2".to_owned(), "http/1.1".to_owned()])),
        ),
        (SvcParamKey::Port, SvcParamValue::Port(8443)),
        (
            SvcParamKey::Ipv4Hint,
            SvcParamValue::Ipv4Hint(IpHint(v4.iter().copied().map(AData).collect())),
        ),
        (
            SvcParamKey::EchConfigList,
            SvcParamValue::EchConfigList(EchConfigList(vec![1, 2, 3])),
        ),
        (
            SvcParamKey::Ipv6Hint,
            SvcParamValue::Ipv6Hint(IpHint(v6.iter().copied().map(AaaaData).collect())),
        ),
        (
            SvcParamKey::Key(65280),
            SvcParamValue::Unknown(Unknown(vec![9, 8, 7])),
        ),
    ]
}

/// Same clean params, with a `mandatory` list prepended (key 0 sorts first).
/// Used to exercise the mandatory/ipv6hint interaction through real responses.
fn params_with_mandatory(
    v4: &[Ipv4Addr],
    v6: &[Ipv6Addr],
    mandatory: Vec<SvcParamKey>,
) -> Vec<(SvcParamKey, SvcParamValue)> {
    let mut values = vec![(
        SvcParamKey::Mandatory,
        SvcParamValue::Mandatory(Mandatory(mandatory)),
    )];
    values.extend(params(v4, v6));
    values
}

fn svcb_record(
    owner: &str,
    priority: u16,
    target: &str,
    values: Vec<(SvcParamKey, SvcParamValue)>,
) -> Record {
    Record::from_rdata(
        Name::from_str(owner).unwrap(),
        60,
        RData::SVCB(SVCB::new(priority, Name::from_str(target).unwrap(), values)),
    )
}

fn https_record(
    owner: &str,
    priority: u16,
    target: &str,
    values: Vec<(SvcParamKey, SvcParamValue)>,
) -> Record {
    Record::from_rdata(
        Name::from_str(owner).unwrap(),
        60,
        RData::HTTPS(HTTPS(SVCB::new(
            priority,
            Name::from_str(target).unwrap(),
            values,
        ))),
    )
}

async fn query(
    server: &DnsServer,
    tcp: bool,
    name: &str,
    qtype: RecordType,
    source: IpAddr,
) -> Message {
    if tcp {
        tcp_query(source, server.bind_addr(), name, qtype).await
    } else {
        udp_query(source, server.bind_addr(), name, qtype).await
    }
}

fn assert_denied(message: &Message) {
    assert_code(message, ResponseCode::NXDomain);
    assert_flags(message);
    assert!(
        message.answers.is_empty()
            && message.authorities.is_empty()
            && message.additionals.is_empty(),
        "a shaped denial must have empty sections"
    );
}

fn assert_allowed(message: &Message) {
    assert_code(message, ResponseCode::NoError);
    assert_flags(message);
}

fn observation(server: &DnsServer, name: &str) -> DecisionObservation {
    server
        .observations()
        .into_iter()
        .rev()
        .find(|entry| entry.name == name)
        .unwrap_or_else(|| panic!("no observation for {name}"))
}

async fn final_event(queue: &EventQueue, name: &str) -> DnsEventDto {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(event) = queue
                .drain(64)
                .into_iter()
                .find(|event| event.name.as_deref() == Some(name.trim_end_matches('.')))
            {
                return event;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("final query event was not emitted")
}

#[tokio::test]
async fn direct_svcb_https_list_and_service_denials_never_reach_upstream() {
    let st = fixture("direct");
    st.write_lists("blocked.filter.example\n", "||ads.filter.example^\n");
    let upstream = spawn_mock(HashMap::new()).await;
    fs::write(&st.config, st.config(upstream.addr, "")).unwrap();
    let events = Arc::new(EventQueue::new(128));
    let server = DnsServer::start_durable_with_events(st.options(), None, events.clone())
        .await
        .unwrap();

    for qtype in [RecordType::SVCB, RecordType::HTTPS] {
        for tcp in [false, true] {
            for (name, source_id, kind) in [
                ("blocked.filter.example.", "hosts-local", "list"),
                ("ads.filter.example.", "abp-local", "list"),
                ("social.filter.example.", "social", "service"),
            ] {
                assert_denied(&query(&server, tcp, name, qtype, mapped()).await);
                let seen = observation(&server, name);
                assert!(seen.filter_blocked, "{name} must carry list evidence");
                assert_eq!(seen.filter_source_id.as_deref(), Some(source_id));
                assert_eq!(seen.filter_source_kind.as_deref(), Some(kind));
                assert_eq!(seen.query_type, qtype, "original query type is preserved");
            }
        }
    }
    assert!(
        upstream.log().is_empty(),
        "direct list/service denials must not reach the upstream: {:?}",
        upstream.log()
    );
    server.stop_shared().await;
}

#[tokio::test]
async fn household_deny_precedes_svcb_https_upstream_egress() {
    let st = fixture("household");
    st.write_lists(
        "unlisted.filter.example\n",
        "||unlisted-ads.filter.example^\n",
    );
    let upstream = spawn_mock(HashMap::new()).await;
    fs::write(&st.config, st.config(upstream.addr, "")).unwrap();
    let events = Arc::new(EventQueue::new(64));
    let server = DnsServer::start_durable_with_events(st.options(), None, events.clone())
        .await
        .unwrap();

    for qtype in [RecordType::SVCB, RecordType::HTTPS] {
        assert_denied(&query(&server, false, "ok.filter.example.", qtype, unknown()).await);
        let seen = observation(&server, "ok.filter.example.");
        assert!(!seen.allow);
        assert_eq!(seen.reason_code, "device_profile_deny");
        assert!(
            !seen.filter_blocked,
            "a household deny must not be reported as a list block"
        );
    }
    assert!(
        upstream.log().is_empty(),
        "household denials must not reach the upstream"
    );
    server.stop_shared().await;
}

#[tokio::test]
async fn svcb_https_alias_targets_are_denied_after_one_upstream_answer() {
    let st = fixture("alias");
    st.write_lists(
        "blocked.filter.example\n",
        "||unlisted-ads.filter.example^\n",
    );
    let clean = params(
        &[Ipv4Addr::new(192, 0, 2, 10)],
        &[Ipv6Addr::from_str("2001:db8::10").unwrap()],
    );
    let mut specs = HashMap::new();
    for name in [
        "alias-mode-u.filter.example.",
        "alias-mode-t.filter.example.",
    ] {
        specs.insert(
            name.to_owned(),
            ResponseSpec {
                answers: vec![svcb_record(
                    name,
                    0,
                    "blocked.filter.example.",
                    clean.clone(),
                )],
                ..ResponseSpec::default()
            },
        );
    }
    for name in [
        "service-mode-u.filter.example.",
        "service-mode-t.filter.example.",
    ] {
        specs.insert(
            name.to_owned(),
            ResponseSpec {
                answers: vec![https_record(
                    name,
                    1,
                    "blocked.filter.example.",
                    clean.clone(),
                )],
                ..ResponseSpec::default()
            },
        );
    }
    // A policy-only target is denied without any list evidence.
    specs.insert(
        "policy-target.filter.example.".to_owned(),
        ResponseSpec {
            answers: vec![svcb_record(
                "policy-target.filter.example.",
                0,
                "never.filter.example.",
                clean.clone(),
            )],
            ..ResponseSpec::default()
        },
    );
    let upstream = spawn_mock(specs).await;
    fs::write(&st.config, st.config(upstream.addr, "")).unwrap();
    let events = Arc::new(EventQueue::new(128));
    let server = DnsServer::start_durable_with_events(st.options(), None, events.clone())
        .await
        .unwrap();

    let cases = [
        (
            "alias-mode-u.filter.example.",
            RecordType::SVCB,
            false,
            "blocked.filter.example",
        ),
        (
            "alias-mode-t.filter.example.",
            RecordType::SVCB,
            true,
            "blocked.filter.example",
        ),
        (
            "service-mode-u.filter.example.",
            RecordType::HTTPS,
            false,
            "blocked.filter.example",
        ),
        (
            "service-mode-t.filter.example.",
            RecordType::HTTPS,
            true,
            "blocked.filter.example",
        ),
        (
            "policy-target.filter.example.",
            RecordType::SVCB,
            false,
            "never.filter.example",
        ),
    ];
    for (name, qtype, tcp, target) in cases {
        assert_denied(&query(&server, tcp, name, qtype, mapped()).await);
        assert_eq!(
            upstream.count_for(name),
            1,
            "the allowed owner must be resolved once before its target is denied"
        );
        let event = final_event(&events, name).await;
        assert_eq!(event.allow, Some(false));
        assert_eq!(event.denied_alias_target.as_deref(), Some(target));
        assert_eq!(event.query_type.as_deref(), Some(qtype_label(qtype)));
        if target == "blocked.filter.example" {
            assert!(event.filter_blocked);
            assert_eq!(event.filter_source_id.as_deref(), Some("hosts-local"));
        } else {
            assert_eq!(event.reason_code, "device_profile_deny");
            assert!(!event.filter_blocked);
        }
    }
    server.stop_shared().await;
}

fn qtype_label(qtype: RecordType) -> &'static str {
    match qtype {
        RecordType::SVCB => "SVCB",
        RecordType::HTTPS => "HTTPS",
        _ => panic!("unexpected query type in this test"),
    }
}

#[tokio::test]
async fn svcb_https_root_target_modes_follow_rfc_9460_semantics() {
    let st = fixture("root");
    st.write_lists(
        "blocked.filter.example\n",
        "||unlisted-ads.filter.example^\n",
    );
    let clean = params(&[Ipv4Addr::new(192, 0, 2, 11)], &[]);
    let mut specs = HashMap::new();
    // AliasMode with a root target advertises an unavailable service: no name
    // to evaluate, so the typed answer is allowed unchanged.
    specs.insert(
        "unavailable.filter.example.".to_owned(),
        ResponseSpec {
            answers: vec![svcb_record(
                "unavailable.filter.example.",
                0,
                ".",
                clean.clone(),
            )],
            ..ResponseSpec::default()
        },
    );
    // ServiceMode root target means the record owner. Here that owner is the
    // already-evaluated query name, so it must not be evaluated a second time.
    specs.insert(
        "owner-self.filter.example.".to_owned(),
        ResponseSpec {
            answers: vec![https_record(
                "owner-self.filter.example.",
                1,
                ".",
                clean.clone(),
            )],
            ..ResponseSpec::default()
        },
    );
    // The ServiceMode/root case with a different record owner is covered by a
    // handler unit test: the maintained forwarder discards answer records whose
    // owner is unrelated to the question, so it cannot deliver that shape.
    let upstream = spawn_mock(specs).await;
    fs::write(&st.config, st.config(upstream.addr, "")).unwrap();
    let events = Arc::new(EventQueue::new(64));
    let server = DnsServer::start_durable_with_events(st.options(), None, events.clone())
        .await
        .unwrap();

    for tcp in [false, true] {
        let unavailable = query(
            &server,
            tcp,
            "unavailable.filter.example.",
            RecordType::SVCB,
            mapped(),
        )
        .await;
        assert_allowed(&unavailable);
        assert_eq!(unavailable.answers.len(), 1);
        let owner_self = query(
            &server,
            tcp,
            "owner-self.filter.example.",
            RecordType::HTTPS,
            mapped(),
        )
        .await;
        assert_allowed(&owner_self);
        assert_eq!(owner_self.answers.len(), 1);
    }
    server.stop_shared().await;
}

#[tokio::test]
async fn bogus_svcb_https_hints_in_any_section_force_empty_nxdomain() {
    let st = fixture("bogus");
    st.write_lists(
        "unlisted.filter.example\n",
        "||unlisted-ads.filter.example^\n",
    );
    let bogus_v4 = Ipv4Addr::new(192, 0, 2, 66);
    let bogus_v6 = Ipv6Addr::from_str("2001:db8::66").unwrap();
    let clean_v4 = Ipv4Addr::new(192, 0, 2, 10);
    let clean_v6 = Ipv6Addr::from_str("2001:db8::10").unwrap();
    let mut specs = HashMap::new();
    // One configured bogus address among clean ones still shapes the whole
    // response, in the answer section of an HTTPS record.
    specs.insert(
        "bogus-v4.filter.example.".to_owned(),
        ResponseSpec {
            answers: vec![https_record(
                "bogus-v4.filter.example.",
                1,
                ".",
                params(&[clean_v4, bogus_v4], &[clean_v6]),
            )],
            ..ResponseSpec::default()
        },
    );
    // A bogus IPv6 hint among clean ones also shapes the whole response. The
    // authority/additional section cases are covered by the handler unit test,
    // because the maintained forwarder keeps only answer records.
    specs.insert(
        "bogus-v6.filter.example.".to_owned(),
        ResponseSpec {
            answers: vec![svcb_record(
                "bogus-v6.filter.example.",
                1,
                ".",
                params(&[clean_v4], &[clean_v6, bogus_v6]),
            )],
            ..ResponseSpec::default()
        },
    );
    // Clean IPv6 hints are stripped when IPv6 is disabled, but only after the
    // bogus-IP scan above has had a chance to deny a configured address.
    specs.insert(
        "clean-v6.filter.example.".to_owned(),
        ResponseSpec {
            answers: vec![svcb_record(
                "clean-v6.filter.example.",
                1,
                ".",
                params(&[clean_v4], &[clean_v6]),
            )],
            ..ResponseSpec::default()
        },
    );
    let upstream = spawn_mock(specs).await;
    let extra = format!(
        r#","cache": {{"bogus_nxdomain_ips": ["{bogus_v4}", "{bogus_v6}"], "disable_ipv6": true}}"#
    );
    fs::write(&st.config, st.config(upstream.addr, &extra)).unwrap();
    let events = Arc::new(EventQueue::new(64));
    let server = DnsServer::start_durable_with_events(st.options(), None, events.clone())
        .await
        .unwrap();

    for (name, qtype) in [
        ("bogus-v4.filter.example.", RecordType::HTTPS),
        ("bogus-v6.filter.example.", RecordType::SVCB),
    ] {
        for tcp in [false, true] {
            assert_denied(&query(&server, tcp, name, qtype, mapped()).await);
        }
        let event = final_event(&events, name).await;
        assert_eq!(event.allow, Some(false));
        assert_eq!(event.reason_code, "bogus_answer_ip");
        assert!(!event.filter_blocked, "shaped answers are not list denials");
    }

    let clean = query(
        &server,
        false,
        "clean-v6.filter.example.",
        RecordType::SVCB,
        mapped(),
    )
    .await;
    assert_allowed(&clean);
    let expected: Vec<_> = params(&[clean_v4], &[clean_v6])
        .into_iter()
        .filter(|(key, _)| *key != SvcParamKey::Ipv6Hint)
        .collect();
    let stripped = clean
        .answers
        .iter()
        .find_map(|record| match &record.data {
            RData::SVCB(svcb) => Some(svcb),
            _ => None,
        })
        .expect("canonical SVCB answer survived");
    assert!(
        stripped
            .svc_params
            .iter()
            .all(|(key, _)| *key != SvcParamKey::Ipv6Hint),
        "a clean IPv6 hint must be stripped when disable_ipv6 is on"
    );
    assert_eq!(
        stripped.svc_params, expected,
        "unrelated params must survive hint stripping"
    );
    server.stop_shared().await;
}

#[tokio::test]
async fn allowed_svcb_https_preserves_records_params_priority_and_sections() {
    let st = fixture("preserve");
    st.write_lists(
        "unlisted.filter.example\n",
        "||unlisted-ads.filter.example^\n",
    );
    let clean_v4 = Ipv4Addr::new(192, 0, 2, 20);
    let clean_v6 = Ipv6Addr::from_str("2001:db8::20").unwrap();
    let values = params(&[clean_v4], &[clean_v6]);
    let mut specs = HashMap::new();
    for (name, tcp_name) in [
        (
            "preserve-u.filter.example.",
            "preserve-u-extra.filter.example.",
        ),
        (
            "preserve-t.filter.example.",
            "preserve-t-extra.filter.example.",
        ),
    ] {
        specs.insert(
            name.to_owned(),
            ResponseSpec {
                answers: vec![
                    svcb_record(name, 1, "svc.filter.example.", values.clone()),
                    https_record(name, 2, "svc.filter.example.", values.clone()),
                ],
                authorities: vec![Record::from_rdata(
                    Name::from_str(name).unwrap(),
                    60,
                    RData::A(AData(Ipv4Addr::new(192, 0, 2, 21))),
                )],
                additionals: vec![Record::from_rdata(
                    Name::from_str(tcp_name).unwrap(),
                    60,
                    RData::A(AData(Ipv4Addr::new(192, 0, 2, 22))),
                )],
            },
        );
    }
    let upstream = spawn_mock(specs).await;
    fs::write(&st.config, st.config(upstream.addr, "")).unwrap();
    let server = DnsServer::start_durable(st.options()).await.unwrap();

    for (name, tcp) in [
        ("preserve-u.filter.example.", false),
        ("preserve-t.filter.example.", true),
    ] {
        let answer = query(&server, tcp, name, RecordType::SVCB, mapped()).await;
        assert_allowed(&answer);
        assert_eq!(answer.answers.len(), 2, "both typed records survive");
        let svcb = answer
            .answers
            .iter()
            .find_map(|record| match &record.data {
                RData::SVCB(svcb) => Some(svcb),
                _ => None,
            })
            .expect("SVCB answer preserved");
        let https = answer
            .answers
            .iter()
            .find_map(|record| match &record.data {
                RData::HTTPS(https) => Some(https),
                _ => None,
            })
            .expect("HTTPS answer preserved");
        assert_eq!(svcb.svc_priority, 1);
        assert_eq!(https.0.svc_priority, 2);
        assert_eq!(
            svcb.target_name,
            Name::from_str("svc.filter.example.").unwrap()
        );
        assert_eq!(svcb.svc_params, values);
        assert_eq!(https.0.svc_params, values);
        assert_eq!(answer.authorities.len(), 1);
        assert_eq!(answer.additionals.len(), 1);
        assert_eq!(upstream.count_for(name), 1);
    }
    server.stop().await;
}

#[tokio::test]
async fn disable_ipv6_strips_hints_from_typed_svcb_https_on_udp_and_tcp() {
    let v4 = Ipv4Addr::new(192, 0, 2, 30);
    let v6 = Ipv6Addr::from_str("2001:db8::30").unwrap();
    let plain = params(&[v4], &[v6]);
    let mixed = params_with_mandatory(
        &[v4],
        &[v6],
        vec![
            SvcParamKey::Alpn,
            SvcParamKey::Ipv6Hint,
            SvcParamKey::Key(65280),
        ],
    );
    let only = params_with_mandatory(&[v4], &[v6], vec![SvcParamKey::Ipv6Hint]);

    let without_hint =
        |values: &[(SvcParamKey, SvcParamValue)]| -> Vec<(SvcParamKey, SvcParamValue)> {
            values
                .iter()
                .filter(|(key, _)| *key != SvcParamKey::Ipv6Hint)
                .cloned()
                .collect()
        };
    let expected_plain = without_hint(&plain);
    let expected_mixed = without_hint(&mixed)
        .into_iter()
        .map(|(key, value)| match value {
            SvcParamValue::Mandatory(mandatory) => {
                let keys = mandatory
                    .0
                    .into_iter()
                    .filter(|item| *item != SvcParamKey::Ipv6Hint)
                    .collect();
                (key, SvcParamValue::Mandatory(Mandatory(keys)))
            }
            other => (key, other),
        })
        .collect::<Vec<_>>();
    // Mandatory listed only ipv6hint, so the whole param is dropped.
    let expected_only = expected_plain.clone();

    let mut specs = HashMap::new();
    for (name, values) in [
        ("plain.filter.example.", plain.clone()),
        ("mandatory.filter.example.", mixed.clone()),
        ("only-mandatory.filter.example.", only.clone()),
    ] {
        let owner = Name::from_str(name).unwrap();
        specs.insert(
            name.to_owned(),
            ResponseSpec {
                answers: vec![
                    svcb_record(name, 1, "svc.filter.example.", values.clone()),
                    https_record(name, 2, ".", values),
                ],
                authorities: vec![Record::from_rdata(
                    owner.clone(),
                    60,
                    RData::AAAA(AaaaData(v6)),
                )],
                additionals: vec![
                    Record::from_rdata(owner, 60, RData::AAAA(AaaaData(v6))),
                    svcb_record(name, 1, ".", plain.clone()),
                ],
            },
        );
    }
    let upstream = spawn_mock(specs).await;

    let control = fixture("ipv6-control");
    control.write_lists(
        "unlisted.filter.example\n",
        "||unlisted-ads.filter.example^\n",
    );
    fs::write(&control.config, control.config(upstream.addr, "")).unwrap();
    let control_server = DnsServer::start_durable(control.options()).await.unwrap();

    let enabled = fixture("ipv6-enabled");
    enabled.write_lists(
        "unlisted.filter.example\n",
        "||unlisted-ads.filter.example^\n",
    );
    fs::write(
        &enabled.config,
        enabled.config(upstream.addr, r#","cache": {"disable_ipv6": true}"#),
    )
    .unwrap();
    let enabled_server = DnsServer::start_durable(enabled.options()).await.unwrap();

    let cases = [
        (
            "plain.filter.example.",
            RecordType::SVCB,
            plain,
            expected_plain,
        ),
        (
            "mandatory.filter.example.",
            RecordType::HTTPS,
            mixed,
            expected_mixed,
        ),
        (
            "only-mandatory.filter.example.",
            RecordType::SVCB,
            only,
            expected_only,
        ),
    ];

    for (name, qtype, original, expected) in &cases {
        for tcp in [false, true] {
            // Control: disable_ipv6 absent, so the hint and all params survive
            // on both transports with the original query flags.
            let control_answer = query(&control_server, tcp, name, *qtype, mapped()).await;
            assert_allowed(&control_answer);
            assert_eq!(
                control_answer.answers.len(),
                2,
                "both typed records survive"
            );
            for record in &control_answer.answers {
                let svcb = match &record.data {
                    RData::SVCB(svcb) => svcb,
                    RData::HTTPS(https) => &https.0,
                    _ => panic!("unexpected record in a typed answer"),
                };
                assert_eq!(
                    &svcb.svc_params, original,
                    "disable_ipv6=false must preserve the hint and every param"
                );
            }

            // Enabled: no AAAA and no ipv6hint in ANY section, while priority,
            // target, owner, TTL, unrelated params and query flags are intact.
            let answer = query(&enabled_server, tcp, name, *qtype, mapped()).await;
            assert_allowed(&answer);
            for section in [&answer.answers, &answer.authorities, &answer.additionals] {
                assert!(
                    section
                        .iter()
                        .all(|record| !matches!(&record.data, RData::AAAA(_))),
                    "no AAAA may remain in any section"
                );
                for record in section
                    .iter()
                    .filter(|record| matches!(&record.data, RData::SVCB(_) | RData::HTTPS(_)))
                {
                    let svcb = match &record.data {
                        RData::SVCB(svcb) => svcb,
                        RData::HTTPS(https) => &https.0,
                        _ => unreachable!(),
                    };
                    assert!(
                        svcb.svc_params
                            .iter()
                            .all(|(key, _)| *key != SvcParamKey::Ipv6Hint),
                        "no ipv6hint may remain in any section"
                    );
                }
            }
            assert_eq!(answer.answers.len(), 2);
            for record in &answer.answers {
                assert_eq!(record.name, Name::from_str(name).unwrap());
                assert_eq!(record.ttl, 60);
                match &record.data {
                    RData::SVCB(svcb) => {
                        assert_eq!(svcb.svc_priority, 1);
                        assert_eq!(
                            svcb.target_name,
                            Name::from_str("svc.filter.example.").unwrap()
                        );
                        assert_eq!(&svcb.svc_params, expected);
                    }
                    RData::HTTPS(https) => {
                        assert_eq!(https.0.svc_priority, 2);
                        assert!(https.0.target_name.is_root());
                        assert_eq!(&https.0.svc_params, expected);
                    }
                    _ => panic!("unexpected record in a typed answer"),
                }
            }
            assert_eq!(observation(&enabled_server, name).query_type, *qtype);
        }
    }

    control_server.stop().await;
    enabled_server.stop().await;
}

#[tokio::test]
async fn txt_any_denials_are_unchanged_and_mx_stays_unsupported() {
    let st = fixture("txt-any");
    st.write_lists(
        "blocked.filter.example\n",
        "||unlisted-ads.filter.example^\n",
    );
    let upstream = spawn_mock(HashMap::new()).await;
    fs::write(&st.config, st.config(upstream.addr, "")).unwrap();
    let server = DnsServer::start_durable(st.options()).await.unwrap();

    for qtype in [RecordType::TXT, RecordType::ANY] {
        assert_denied(&query(&server, false, "blocked.filter.example.", qtype, mapped()).await);
    }
    assert!(
        upstream.log().is_empty(),
        "TXT/ANY list denials still precede egress"
    );

    let mx = query(
        &server,
        false,
        "blocked.filter.example.",
        RecordType::MX,
        mapped(),
    )
    .await;
    assert_flags(&mx);
    assert!(
        mx.response_code != ResponseCode::NXDomain,
        "MX remains outside the supported query types"
    );
    let observed = observation(&server, "blocked.filter.example.");
    assert_eq!(observed.query_type, RecordType::MX);
    assert!(!observed.filter_blocked);
    server.stop().await;
}
