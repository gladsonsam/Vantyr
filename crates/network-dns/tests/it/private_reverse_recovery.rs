//! Offline recovery of a historical private-reverse opt-out, plus a real
//! durable restart proving the recovered bundle keeps its legacy routes while
//! the startup config file is left untouched.
//!
//! Historical fixtures are built from a CURRENT, valid, explicitly disabled
//! config and bundle, then the opt-out field is removed from the serialized
//! `Value`. No current validator or freshness rule is weakened.

use crate::support;
use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, Utc};
use hickory_server::proto::op::ResponseCode;
use hickory_server::proto::rr::RecordType;
use serde_json::{json, Value};
use vantyr_network_dns::management_dto::digest;
use vantyr_network_dns::private_reverse_recovery::{apply_file, check_file};
use vantyr_network_dns::{Bundle, Config, DnsServer, DurableOptions};
use vantyr_network_policy::HouseholdId;
use vantyr_network_runtime::{write_private_atomic, TypedSnapshot, SNAPSHOT_SCHEMA};

const HOUSEHOLD: &str = "11111111-2222-3333-4444-555555555555";
const WORKER: &str = "recovery-worker";

/// One consistent wall-clock stamp per test process, so a bundle built before
/// an apply stays fresh exactly as the worker's own tests arrange it.
fn published() -> DateTime<Utc> {
    static STAMP: std::sync::OnceLock<DateTime<Utc>> = std::sync::OnceLock::new();
    *STAMP.get_or_init(Utc::now)
}

struct TestDir {
    dir: PathBuf,
}

impl TestDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let serial = SEQ.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "vantyr-dns-recovery-{tag}-{}-{serial}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        Self { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[cfg(unix)]
fn mode(path: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// Two ordinary legacy reverse routes: a return-to-root marker and a plaintext
/// route with an explicit fallback. Both are legal only with the opt-out.
fn legacy_extra(with_optout: bool) -> String {
    let optout = if with_optout {
        r#",
  "private_reverse": {"enabled": false}"#
    } else {
        ""
    };
    format!(
        r#",
  "upstreams": ["127.0.0.1:5353"],
  "upstream_routes": [
    {{ "suffix": "10.in-addr.arpa.", "target": {{ "mode": "default" }} }},
    {{ "suffix": "168.192.in-addr.arpa.", "target": {{ "mode": "plain", "upstreams": ["127.0.0.1:5353"] }}, "fallback": {{ "mode": "plain", "upstreams": ["127.0.0.1:5354"] }} }}
  ]{optout}"#
    )
}

fn config_value(extra: &str) -> Value {
    let mut value: Value = serde_json::from_str(&support::test_config(0, extra)).unwrap();
    value["policy_published_at"] = json!(published().to_rfc3339());
    value
}

/// Build a current, strict bundle and then remove the opt-out field so the
/// result has the historical shape: every check except the guard conflict
/// still passes, but a current validator rejects the ordinary reverse routes.
fn historical_bytes(config_json: &[u8], optout: bool, generation: Option<u64>) -> Vec<u8> {
    let config = Config::parse(config_json).unwrap();
    let mut bundle = Bundle::build_with_filter(&config, published(), None).unwrap();
    if let Some(generation) = generation {
        bundle.generation = Some(generation);
    }
    let envelope = TypedSnapshot {
        schema: SNAPSHOT_SCHEMA,
        household_id: HouseholdId::from_str(HOUSEHOLD).unwrap(),
        worker_id: WORKER.to_owned(),
        highwater: bundle.generation(),
        policy: bundle,
        saved_at: published(),
    };
    let mut value = serde_json::to_value(&envelope).unwrap();
    if !optout {
        value["policy"]["config"]
            .as_object_mut()
            .unwrap()
            .remove("private_reverse");
    }
    serde_json::to_vec(&value).unwrap()
}

#[test]
fn check_is_read_only_and_apply_changes_only_the_optout_and_counters() {
    let dir = TestDir::new("fidelity");
    let state = dir.path("state.json");
    let backup = dir.path("state.bak");
    let config = config_value(&legacy_extra(true));
    let config_bytes = serde_json::to_vec(&config).unwrap();
    let original = historical_bytes(&config_bytes, false, None);
    write_private_atomic(&state, &original).unwrap();
    let sha = digest(&original);

    let checked = check_file(&state, &sha, true).unwrap();
    assert!(checked.changed);
    assert_eq!(checked.next_generation, checked.generation + 1);
    assert_eq!(checked.next_highwater, checked.highwater + 1);
    assert_eq!(fs::read(&state).unwrap(), original);
    assert!(!backup.exists());

    let applied = apply_file(&state, &sha, true).unwrap();
    assert_eq!(applied, checked);
    assert_eq!(
        fs::read(&backup).unwrap(),
        original,
        "backup is not the exact source"
    );
    let written = fs::read(&state).unwrap();
    assert_ne!(written, original);

    let before: Value = serde_json::from_slice(&original).unwrap();
    let after: Value = serde_json::from_slice(&written).unwrap();
    let mut expected = before.clone();
    expected["policy"]["config"]["private_reverse"] = json!({ "enabled": false });
    expected["policy"]["generation"] = json!(before["policy"]["generation"].as_u64().unwrap() + 1);
    expected["highwater"] = json!(before["highwater"].as_u64().unwrap() + 1);
    assert_eq!(after, expected, "an unrelated field changed");

    // Explicit preservation of the fields named in the contract.
    assert_eq!(after["policy"]["policy"], before["policy"]["policy"]);
    assert_eq!(
        after["policy"]["policy_highwater"],
        before["policy"]["policy_highwater"]
    );
    assert_eq!(
        after["policy"]["filter_generation"],
        before["policy"]["filter_generation"]
    );
    assert_eq!(
        after["policy"]["config"]["upstream_routes"],
        before["policy"]["config"]["upstream_routes"]
    );
    assert_eq!(
        after["policy"]["management"],
        before["policy"]["management"]
    );
    assert_eq!(after["saved_at"], before["saved_at"]);
    assert_eq!(after["worker_id"], before["worker_id"]);
    assert_eq!(after["household_id"], before["household_id"]);

    #[cfg(unix)]
    {
        assert_eq!(mode(&state), 0o600);
        assert_eq!(mode(&backup), 0o600);
    }
}

#[test]
fn stale_digest_and_missing_stopped_writer_are_refused() {
    let dir = TestDir::new("preconditions");
    let state = dir.path("state.json");
    let backup = dir.path("state.bak");
    let config = config_value(&legacy_extra(true));
    let original = historical_bytes(&serde_json::to_vec(&config).unwrap(), false, None);
    write_private_atomic(&state, &original).unwrap();
    let sha = digest(&original);

    assert!(check_file(&state, &"0".repeat(64), true).is_err());
    assert!(apply_file(&state, &"0".repeat(64), true).is_err());
    assert!(check_file(&state, &sha.to_ascii_uppercase(), true).is_err());
    assert!(check_file(&state, &sha, false).is_err());
    assert!(apply_file(&state, &sha, false).is_err());
    assert_eq!(fs::read(&state).unwrap(), original);
    assert!(!backup.exists());
}

#[test]
fn no_conflict_and_already_disabled_are_truthful_no_ops() {
    // The opt-out is already present, even though legacy routes remain.
    let dir = TestDir::new("no-op-disabled");
    let state = dir.path("state.json");
    let backup = dir.path("state.bak");
    let config = config_value(&legacy_extra(true));
    let bytes = historical_bytes(&serde_json::to_vec(&config).unwrap(), true, None);
    write_private_atomic(&state, &bytes).unwrap();
    let sha = digest(&bytes);
    let checked = check_file(&state, &sha, true).unwrap();
    assert!(!checked.changed);
    assert_eq!(checked.next_generation, checked.generation);
    assert_eq!(checked.next_highwater, checked.highwater);
    let applied = apply_file(&state, &sha, true).unwrap();
    assert!(!applied.changed);
    assert_eq!(fs::read(&state).unwrap(), bytes);
    assert!(!backup.exists());

    // Guard active but no ordinary reverse route at or below a guarded origin.
    let dir = TestDir::new("no-op-clean");
    let state = dir.path("state.json");
    let backup = dir.path("state.bak");
    let config = config_value("");
    let bytes = historical_bytes(&serde_json::to_vec(&config).unwrap(), true, None);
    write_private_atomic(&state, &bytes).unwrap();
    let sha = digest(&bytes);
    let checked = check_file(&state, &sha, true).unwrap();
    assert!(!checked.changed);
    let applied = apply_file(&state, &sha, true).unwrap();
    assert!(!applied.changed);
    assert_eq!(fs::read(&state).unwrap(), bytes);
    assert!(!backup.exists());
}

#[test]
fn backup_never_clobbers_a_file_or_a_symlink_and_sources_must_be_regular() {
    let dir = TestDir::new("no-clobber");
    let state = dir.path("state.json");
    let backup = dir.path("state.bak");
    let config = config_value(&legacy_extra(true));
    let original = historical_bytes(&serde_json::to_vec(&config).unwrap(), false, None);
    write_private_atomic(&state, &original).unwrap();
    let sha = digest(&original);

    write_private_atomic(&backup, &b"previous backup"[..]).unwrap();
    assert!(apply_file(&state, &sha, true).is_err());
    assert_eq!(fs::read(&backup).unwrap(), b"previous backup".to_vec());
    assert_eq!(fs::read(&state).unwrap(), original);

    fs::remove_file(&backup).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("elsewhere", &backup).unwrap();
        assert!(apply_file(&state, &sha, true).is_err());
        fs::remove_file(&backup).unwrap();

        let link = dir.path("link.json");
        std::os::unix::fs::symlink(&state, &link).unwrap();
        assert!(check_file(&link, &sha, true).is_err());
        assert!(apply_file(&link, &sha, true).is_err());
    }
    assert_eq!(fs::read(&state).unwrap(), original);
    assert!(!backup.exists());
}

#[test]
fn unrelated_corruption_and_counter_overflow_are_refused_without_writes() {
    let dir = TestDir::new("reject");
    let state = dir.path("state.json");
    let backup = dir.path("state.bak");
    let config = config_value(&legacy_extra(true));
    let config_bytes = serde_json::to_vec(&config).unwrap();

    // A revision mismatch has nothing to do with the guard: the candidate
    // would still fail strict validation after the opt-out.
    let original = historical_bytes(&config_bytes, false, None);
    let mut bad: Value = serde_json::from_slice(&original).unwrap();
    let revision = bad["policy"]["policy"]["revision"].as_u64().unwrap();
    bad["policy"]["policy"]["revision"] = json!(revision + 1);
    let bad = serde_json::to_vec(&bad).unwrap();
    write_private_atomic(&state, &bad).unwrap();
    let sha = digest(&bad);
    assert!(check_file(&state, &sha, true).is_err());
    assert!(apply_file(&state, &sha, true).is_err());
    assert_eq!(fs::read(&state).unwrap(), bad);
    assert!(!backup.exists());

    // Overflow is checked before any write, on an otherwise recoverable file.
    let overflow = historical_bytes(&config_bytes, false, Some(u64::MAX));
    write_private_atomic(&state, &overflow).unwrap();
    let sha = digest(&overflow);
    assert!(check_file(&state, &sha, true).is_err());
    assert!(apply_file(&state, &sha, true).is_err());
    assert_eq!(fs::read(&state).unwrap(), overflow);
    assert!(!backup.exists());
}

struct CountedPeer {
    address: std::net::SocketAddr,
    count: std::sync::Arc<AtomicU64>,
    task: tokio::task::JoinHandle<()>,
}

impl CountedPeer {
    async fn start(target: &'static str) -> Self {
        let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        let count = std::sync::Arc::new(AtomicU64::new(0));
        let observed = count.clone();
        let task = tokio::spawn(async move {
            use hickory_server::proto::op::{Message, MessageType, Metadata, OpCode};
            use hickory_server::proto::rr::rdata::PTR;
            use hickory_server::proto::rr::{Name, RData, Record};
            let mut buffer = [0; 4096];
            while let Ok((size, peer)) = socket.recv_from(&mut buffer).await {
                let query = Message::from_vec(&buffer[..size]).unwrap();
                observed.fetch_add(1, Ordering::SeqCst);
                let mut reply =
                    Message::new(query.metadata.id, MessageType::Response, OpCode::Query);
                reply.metadata = Metadata::response_from_request(&query.metadata);
                reply.queries = query.queries.clone();
                reply.answers.push(Record::from_rdata(
                    query.queries[0].name().clone(),
                    30,
                    RData::PTR(PTR(Name::from_str(target).unwrap())),
                ));
                socket
                    .send_to(&reply.to_vec().unwrap(), peer)
                    .await
                    .unwrap();
            }
        });
        Self {
            address,
            count,
            task,
        }
    }
    async fn stop(self) {
        self.task.abort();
        let _ = self.task.await;
    }
}

#[tokio::test]
async fn recovered_bundle_restores_legacy_routing_after_explicit_startup_config_update() {
    let root = CountedPeer::start("root.legacy.example.").await;
    let primary = CountedPeer::start("primary.legacy.example.").await;
    let fallback = CountedPeer::start("fallback.legacy.example.").await;
    let dir = TestDir::new("restart");
    let config_path = dir.path("dns.json");
    let state = dir.path("state.json");
    let mut config = config_value(&legacy_extra(true));
    config["upstreams"] = json!([root.address.to_string()]);
    config["upstream_routes"][1]["target"]["upstreams"] = json!([primary.address.to_string()]);
    config["upstream_routes"][1]["fallback"]["upstreams"] = json!([fallback.address.to_string()]);
    config["profiles"]["adult"].as_array_mut().unwrap().push(json!({
        "effect":"allow","match":{"type":"suffix","value":"arpa"},"reason":"fixture reverse allow"
    }));
    let config_bytes = serde_json::to_vec(&config).unwrap();
    let historical = historical_bytes(&config_bytes, false, None);
    let mut legacy_startup = config.clone();
    legacy_startup
        .as_object_mut()
        .unwrap()
        .remove("private_reverse");
    let legacy_startup = serde_json::to_vec(&legacy_startup).unwrap();
    fs::write(&config_path, &legacy_startup).unwrap();
    write_private_atomic(&state, &historical).unwrap();
    let options = DurableOptions {
        state_path: state.clone(),
        worker_id: WORKER.into(),
        config_path: Some(config_path.clone()),
        now: published(),
        hooks: None,
    };
    assert!(DnsServer::start_durable(options.clone()).await.is_err());
    assert_eq!(fs::read(&state).unwrap(), historical);
    assert_eq!(fs::read(&config_path).unwrap(), legacy_startup);
    let summary = apply_file(&state, &digest(&historical), true).unwrap();
    let recovered = fs::read(&state).unwrap();
    // Recovery never edits external config. That old conflict must still be
    // fixed deliberately before startup can validate it.
    assert_eq!(fs::read(&config_path).unwrap(), legacy_startup);
    assert!(DnsServer::start_durable(options.clone()).await.is_err());
    assert_eq!(fs::read(&state).unwrap(), recovered);
    fs::write(&config_path, &config_bytes).unwrap();
    let server = DnsServer::start_durable(options).await.unwrap();
    for tcp in [false, true] {
        for (name, target) in [
            ("1.0.0.10.in-addr.arpa.", "root.legacy.example."),
            ("1.0.168.192.in-addr.arpa.", "primary.legacy.example."),
        ] {
            let source = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2));
            let answer = if tcp {
                support::tcp_query(source, server.bind_addr(), name, RecordType::PTR).await
            } else {
                support::udp_query(source, server.bind_addr(), name, RecordType::PTR).await
            };
            support::assert_code(&answer, ResponseCode::NoError);
            assert!(answer.answers.iter().any(|record| matches!(&record.data,
                hickory_server::proto::rr::RData::PTR(value) if value.0.to_string() == target)));
        }
    }
    assert!(root.count.load(Ordering::SeqCst) > 0);
    assert!(primary.count.load(Ordering::SeqCst) > 0);
    assert_eq!(fallback.count.load(Ordering::SeqCst), 0);
    primary.stop().await;
    server.clear_cache();
    let answer = support::udp_query(
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)),
        server.bind_addr(),
        "1.0.168.192.in-addr.arpa.",
        RecordType::PTR,
    )
    .await;
    support::assert_code(&answer, ResponseCode::NoError);
    assert!(answer.answers.iter().any(|record| matches!(&record.data,
        hickory_server::proto::rr::RData::PTR(value) if value.0.to_string() == "fallback.legacy.example.")));
    assert!(fallback.count.load(Ordering::SeqCst) > 0);
    server.stop().await;
    assert_eq!(fs::read(&config_path).unwrap(), config_bytes);
    let on_disk: Value = serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
    assert_eq!(on_disk["highwater"], json!(summary.next_highwater));
    assert_eq!(
        on_disk["policy"]["config"]["upstream_routes"],
        config["upstream_routes"]
    );
    root.stop().await;
    fallback.stop().await;
}

#[test]
fn source_drift_after_dry_run_and_oversize_are_refused() {
    let dir = TestDir::new("drift");
    let state = dir.path("state.json");
    let original = historical_bytes(
        &serde_json::to_vec(&config_value(&legacy_extra(true))).unwrap(),
        false,
        None,
    );
    write_private_atomic(&state, &original).unwrap();
    let expected = digest(&original);
    assert!(check_file(&state, &expected, true).unwrap().changed);
    let mut changed = original.clone();
    changed.push(b' ');
    write_private_atomic(&state, &changed).unwrap();
    assert!(apply_file(&state, &expected, true).is_err());
    assert_eq!(fs::read(&state).unwrap(), changed);
    assert!(!state.with_extension("bak").exists());

    let file = fs::OpenOptions::new().write(true).open(&state).unwrap();
    let oversized = vantyr_network_dns::filter::MAX_FILTER_BUNDLE_BYTES + 1;
    file.set_len(oversized).unwrap();
    assert!(check_file(&state, &expected, true).is_err());
    assert!(apply_file(&state, &expected, true).is_err());
    assert_eq!(fs::metadata(&state).unwrap().len(), oversized);
    assert!(!state.with_extension("bak").exists());
}

#[test]
fn managed_material_is_preserved_and_unrelated_derivation_corruption_rejected() {
    let dir = TestDir::new("managed");
    let state = dir.path("state.json");
    let list = dir.path("hosts.txt");
    fs::write(&list, "blocked.lab.example\nother.lab.example\n").unwrap();
    let mut value = config_value(&legacy_extra(true));
    value["filter"] = json!({"sources":[{"id":"local-test","format":"hosts","path":list}]});
    let config = Config::parse(&serde_json::to_vec(&value).unwrap()).unwrap();
    let (material, _) = vantyr_network_dns::filter::prepare(
        &config.filter,
        config.policy_revision,
        &vantyr_network_dns::filter::no_remote,
    )
    .unwrap()
    .unwrap();
    let mut bundle =
        Bundle::build_with_filter(&config, published(), Some(material.clone())).unwrap();
    let desired = vantyr_network_dns::management_dto::ManagementConfig::default();
    bundle.management = Some(vantyr_network_dns::management::ManagementState {
        config_version: 42,
        digest: digest(&vantyr_network_dns::management_dto::canonical_bytes(&desired).unwrap()),
        config: desired,
        filter_identity: vantyr_network_dns::filter::material_identity(Some(&material)),
        receipts: Vec::new(),
        receipt_expiry: Default::default(),
        applied_at: Some(published()),
        last_error: Some("prior scoped pull error".into()),
        captured_device_dns: Default::default(),
        captured_answers: None,
        captured_access: None,
        captured_upstreams: None,
        captured_local_records: None,
        captured_local_safe_search: None,
        captured_device_safe_search: Default::default(),
    });
    let envelope = TypedSnapshot {
        schema: SNAPSHOT_SCHEMA,
        household_id: HouseholdId::from_str(HOUSEHOLD).unwrap(),
        worker_id: WORKER.into(),
        highwater: bundle.generation(),
        policy: bundle,
        saved_at: published(),
    };
    let mut original = serde_json::to_value(envelope).unwrap();
    original["policy"]["config"]
        .as_object_mut()
        .unwrap()
        .remove("private_reverse");
    fs::remove_file(&list).unwrap();
    let bytes = serde_json::to_vec(&original).unwrap();
    write_private_atomic(&state, &bytes).unwrap();
    let summary = apply_file(&state, &digest(&bytes), true).unwrap();
    assert!(summary.changed);
    let after: Value = serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
    let mut expected = original.clone();
    expected["policy"]["config"]["private_reverse"] = json!({"enabled":false});
    expected["policy"]["generation"] = json!(summary.next_generation);
    expected["highwater"] = json!(summary.next_highwater);
    assert_eq!(after, expected);
    assert_eq!(fs::read(state.with_extension("bak")).unwrap(), bytes);

    for field in ["derivation", "managed_digest"] {
        let bad_state = dir.path(&format!("bad-{field}.json"));
        let mut bad = original.clone();
        if field == "derivation" {
            bad["policy"]["filter"]["derivation"]["total_rules"] = json!(1);
            bad["policy"]["filter"]["derivation"]["lists"][0]["accepted_rules"] = json!(1);
        } else {
            bad["policy"]["management"]["digest"] = json!("0".repeat(64));
        }
        let bytes = serde_json::to_vec(&bad).unwrap();
        write_private_atomic(&bad_state, &bytes).unwrap();
        assert!(apply_file(&bad_state, &digest(&bytes), true).is_err());
        assert_eq!(fs::read(&bad_state).unwrap(), bytes);
        assert!(!bad_state.with_extension("bak").exists());
    }
}

#[test]
fn recovery_cli_requires_explicit_ack_and_hash_and_dispatches_check_then_apply() {
    let dir = TestDir::new("cli");
    let state = dir.path("state.json");
    let original = historical_bytes(
        &serde_json::to_vec(&config_value(&legacy_extra(true))).unwrap(),
        false,
        None,
    );
    write_private_atomic(&state, &original).unwrap();
    let expected = digest(&original);
    let binary = env!("CARGO_BIN_EXE_vantyr-dns-private-reverse-recover");
    let refused = std::process::Command::new(binary)
        .arg("--apply")
        .arg(&state)
        .args(["--expected-sha256", &expected])
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert_eq!(fs::read(&state).unwrap(), original);
    assert!(!state.with_extension("bak").exists());
    let checked = std::process::Command::new(binary)
        .arg("--check")
        .args(["--expected-sha256", &expected, "--stopped-writer"])
        .arg(&state)
        .output()
        .unwrap();
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
    assert_eq!(fs::read(&state).unwrap(), original);
    assert!(!state.with_extension("bak").exists());
    let duplicate = std::process::Command::new(binary)
        .arg("--apply")
        .arg(&state)
        .args([
            "--expected-sha256",
            &expected,
            "--stopped-writer",
            "--stopped-writer",
        ])
        .output()
        .unwrap();
    assert!(!duplicate.status.success());
    assert_eq!(fs::read(&state).unwrap(), original);
    let applied = std::process::Command::new(binary)
        .arg("--apply")
        .arg(&state)
        .args(["--expected-sha256", &expected, "--stopped-writer"])
        .output()
        .unwrap();
    assert!(
        applied.status.success(),
        "{}",
        String::from_utf8_lossy(&applied.stderr)
    );
    assert_eq!(fs::read(state.with_extension("bak")).unwrap(), original);
    assert_ne!(fs::read(&state).unwrap(), original);
}

#[test]
fn explicit_null_is_guarded_and_only_a_real_conflict_is_recovered() {
    let dir = TestDir::new("null");
    for conflict in [false, true] {
        let state = dir.path(if conflict {
            "conflict.json"
        } else {
            "clean.json"
        });
        let extra = if conflict {
            legacy_extra(true)
        } else {
            String::new()
        };
        let config = config_value(&extra);
        let bytes = historical_bytes(&serde_json::to_vec(&config).unwrap(), false, None);
        let mut value: Value = serde_json::from_slice(&bytes).unwrap();
        value["policy"]["config"]["private_reverse"] = Value::Null;
        let bytes = serde_json::to_vec(&value).unwrap();
        write_private_atomic(&state, &bytes).unwrap();
        let summary = apply_file(&state, &digest(&bytes), true).unwrap();
        assert_eq!(summary.changed, conflict);
        if conflict {
            assert_eq!(fs::read(state.with_extension("bak")).unwrap(), bytes);
            let written: Value = serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
            assert_eq!(
                written["policy"]["config"]["private_reverse"],
                json!({"enabled": false})
            );
        } else {
            assert_eq!(fs::read(&state).unwrap(), bytes);
            assert!(!state.with_extension("bak").exists());
        }
    }
}

#[test]
fn malformed_envelope_missing_counters_and_public_permissions_are_rejected() {
    let dir = TestDir::new("malformed");
    let state = dir.path("state.json");
    let bytes = historical_bytes(
        &serde_json::to_vec(&config_value(&legacy_extra(true))).unwrap(),
        false,
        None,
    );
    let original: Value = serde_json::from_slice(&bytes).unwrap();
    let mut cases = vec![b"{".to_vec()];
    for key in ["unknown", "generation", "filter_generation"] {
        let mut value = original.clone();
        if key == "unknown" {
            value["unknown"] = json!(true);
        } else {
            value["policy"].as_object_mut().unwrap().remove(key);
        }
        cases.push(serde_json::to_vec(&value).unwrap());
    }
    for bytes in cases {
        write_private_atomic(&state, &bytes).unwrap();
        assert!(check_file(&state, &digest(&bytes), true).is_err());
        assert!(apply_file(&state, &digest(&bytes), true).is_err());
        assert_eq!(fs::read(&state).unwrap(), bytes);
        assert!(!state.with_extension("bak").exists());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        write_private_atomic(&state, &bytes).unwrap();
        fs::set_permissions(&state, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(apply_file(&state, &digest(&bytes), true).is_err());
        assert_eq!(fs::read(&state).unwrap(), bytes);
        assert!(!state.with_extension("bak").exists());
    }
}
