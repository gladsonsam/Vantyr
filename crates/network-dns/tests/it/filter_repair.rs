//! Focused tests for the explicit stopped-writer filter-derivation repair.
//! Every bundle is built by booting a real durable worker once; the stale
//! derivation is a small mutation of those exact bytes, never a copied harness.
//! No source is fetched and no host network setting is touched.

use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::support::{self, test_config};
use chrono::{DateTime, Utc};
use hickory_server::proto::op::ResponseCode;
use hickory_server::proto::rr::{RData, RecordType};
use serde_json::{json, Value};
use vantyr_network_dns::filter_repair::{apply_file, check_file};
use vantyr_network_dns::{
    no_remote, prepare_filter_material, DnsServer, DurableOptions, FilterConfig,
};

const WORKER: &str = "dns-filter-repair-worker";
// Real queries use the wall clock; preserve one publication instant per
// test process without allowing a fixed fixture date to become stale.
fn policy_stamp() -> &'static str {
    static STAMP: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    STAMP
        .get_or_init(|| chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true))
        .as_str()
}
const HOSTS: &str = "www.lab.example\nstable.history.example\n";
static COUNTER: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    dir: PathBuf,
    config: PathBuf,
    state: PathBuf,
    hosts: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Fixture {
    fn new(name: &str) -> Self {
        let serial = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "vantyr-dns-filter-repair-{}-{name}-{serial}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        Self {
            config: dir.join("dns.json"),
            state: dir.join("state.json"),
            hosts: dir.join("hosts.txt"),
            dir,
        }
    }

    fn backup(&self) -> PathBuf {
        self.state.with_extension("bak")
    }

    fn options(&self) -> DurableOptions {
        DurableOptions {
            state_path: self.state.clone(),
            worker_id: WORKER.to_owned(),
            config_path: Some(self.config.clone()),
            now: policy_stamp().parse::<DateTime<Utc>>().unwrap(),
            hooks: None,
        }
    }

    /// Boot one clean worker from the local source, then stop it. The persisted
    /// bytes are a valid current bundle with a derivation the current compiler
    /// reproduced exactly.
    async fn current_state(&self) -> Vec<u8> {
        fs::write(&self.hosts, HOSTS).unwrap();
        let extra = format!(
            r#", "filter": {{ "sources": [{{"id":"hosts-local","format":"hosts","path":"{}"}}] }}"#,
            self.hosts.display()
        );
        fs::write(&self.config, test_config(0, &extra)).unwrap();
        let server = DnsServer::start_durable(self.options()).await.unwrap();
        server.stop().await;
        fs::read(&self.state).unwrap()
    }

    fn write_state(&self, bytes: &[u8]) {
        vantyr_network_runtime::write_private_atomic(&self.state, bytes).unwrap();
    }
}

/// A plausible stale derivation: the exact bytes and shape are preserved, but
/// the recorded rule counts disagree with a fresh compile of those bytes.
fn stale(current: &[u8]) -> Vec<u8> {
    let mut value: Value = serde_json::from_slice(current).unwrap();
    value["policy"]["filter"]["derivation"]["lists"][0]["accepted_rules"] = json!(1);
    value["policy"]["filter"]["derivation"]["total_rules"] = json!(1);
    serde_json::to_vec(&value).unwrap()
}

fn mutate(current: &[u8], edit: impl FnOnce(&mut Value)) -> Vec<u8> {
    let mut value: Value = serde_json::from_slice(current).unwrap();
    edit(&mut value);
    serde_json::to_vec(&value).unwrap()
}

/// Remove exactly the four fields a repair is allowed to change, so the rest of
/// the two JSON documents can be compared as a whole.
fn strip_repair_paths(value: &mut Value) {
    value.as_object_mut().unwrap().remove("highwater");
    let policy = value["policy"].as_object_mut().unwrap();
    policy.remove("generation");
    policy.remove("filter_generation");
    policy["filter"]
        .as_object_mut()
        .unwrap()
        .remove("derivation");
}

fn mapped() -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2))
}

#[tokio::test]
async fn check_is_read_only_and_no_op_writes_nothing() {
    let st = Fixture::new("check-noop");
    let current = st.current_state().await;
    let stale = stale(&current);
    st.write_state(&stale);

    let summary = check_file(&st.state).unwrap();
    assert!(summary.changed);
    assert_eq!(summary.next_generation, summary.generation + 1);
    assert_eq!(
        summary.next_filter_generation,
        summary.filter_generation + 1
    );
    assert_eq!(fs::read(&st.state).unwrap(), stale, "check must not write");
    assert!(!st.backup().exists(), "check must not create a backup");

    // A current derivation is a truthful no-op in both modes.
    st.write_state(&current);
    for run in [false, true] {
        let summary = if run {
            apply_file(&st.state).unwrap()
        } else {
            check_file(&st.state).unwrap()
        };
        assert!(!summary.changed);
        assert_eq!(summary.next_generation, summary.generation);
        assert_eq!(summary.next_filter_generation, summary.filter_generation);
        assert_eq!(fs::read(&st.state).unwrap(), current);
        assert!(!st.backup().exists());
    }
}

#[tokio::test]
async fn apply_changes_only_derivation_and_counters_and_keeps_a_private_backup() {
    let st = Fixture::new("apply-preserve");
    let current = st.current_state().await;
    // Exercise nonempty managed state, not just preservation of a null field.
    let mut managed: Value = serde_json::from_slice(&current).unwrap();
    let desired: vantyr_network_dns::ManagementConfig = serde_json::from_value(json!({
        "sources": [], "catalog": null, "selected_services": [],
        "runtime": {
            "cache": {"enabled": true, "max_entries": 128},
            "deny": {"mode": "refused"},
            "safe_search": {"enabled": true, "google": true, "bing": false, "youtube": "strict"}
        }
    }))
    .unwrap();
    let material: vantyr_network_dns::FilterMaterial =
        serde_json::from_value(managed["policy"]["filter"].clone()).unwrap();
    managed["policy"]["config"]["cache"]["max_entries"] = json!(128);
    managed["policy"]["config"]["deny"] = json!({"mode": "refused"});
    managed["policy"]["config"]["safe_search"] =
        serde_json::to_value(&desired.runtime.safe_search).unwrap();
    managed["policy"]["management"] = json!({
        "config_version": 9,
        "digest": vantyr_network_dns::config_digest(&desired),
        "config": desired,
        "filter_identity": vantyr_network_dns::filter::material_identity(Some(&material)),
        "receipts": [
            {"source_id": "prior-a", "refresh_seq": 2, "config_version": 8},
            {"source_id": "prior-b", "refresh_seq": 3, "config_version": 9}
        ],
        "receipt_expiry": {"prior-a:2:8": policy_stamp(), "prior-b:3:9": policy_stamp()},
        "applied_at": policy_stamp(),
        "last_error": null,
        "captured_local_safe_search": {"enabled": false, "google": false, "bing": true, "youtube": "moderate"}
    });
    let current = serde_json::to_vec(&managed).unwrap();
    let stale = stale(&current);
    st.write_state(&stale);

    let summary = apply_file(&st.state).unwrap();
    assert!(summary.changed);
    assert_eq!(summary.next_generation, summary.generation + 1);
    assert_eq!(
        summary.next_filter_generation,
        summary.filter_generation + 1
    );

    let repaired = fs::read(&st.state).unwrap();
    assert_eq!(
        fs::read(st.backup()).unwrap(),
        stale,
        "backup is byte exact"
    );
    assert_ne!(repaired, stale);

    let before: Value = serde_json::from_slice(&stale).unwrap();
    let after: Value = serde_json::from_slice(&repaired).unwrap();
    assert_eq!(
        after["highwater"],
        json!(before["highwater"].as_u64().unwrap() + 1)
    );
    assert_eq!(
        after["policy"]["generation"],
        json!(before["policy"]["generation"].as_u64().unwrap() + 1)
    );
    assert_eq!(
        after["policy"]["filter_generation"],
        json!(before["policy"]["filter_generation"].as_u64().unwrap() + 1)
    );

    // The new derivation is the one the current compiler actually produces.
    let config: Value = serde_json::from_slice(&fs::read(&st.config).unwrap()).unwrap();
    let filter_config: FilterConfig = serde_json::from_value(config["filter"].clone()).unwrap();
    let (material, _) = prepare_filter_material(&filter_config, 7, &no_remote)
        .unwrap()
        .unwrap();
    assert_eq!(
        after["policy"]["filter"]["derivation"],
        serde_json::to_value(&material.derivation).unwrap()
    );
    assert_eq!(
        after["policy"]["filter"]["derivation"]["total_rules"],
        json!(2)
    );
    assert_eq!(
        after["policy"]["filter"]["lists"][0]["sha256_hex"],
        before["policy"]["filter"]["lists"][0]["sha256_hex"]
    );

    // Nothing else moved: config, policy, history, management, saved_at and
    // every source field are identical once the four allowed paths are removed.
    let mut left = before.clone();
    let mut right = after.clone();
    strip_repair_paths(&mut left);
    strip_repair_paths(&mut right);
    assert_eq!(left, right);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for path in [&st.state, &st.backup()] {
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
}

#[tokio::test]
async fn repaired_bundle_restarts_and_enforces_the_filter() {
    let st = Fixture::new("restart-query");
    let current = st.current_state().await;
    st.write_state(&stale(&current));

    // The strict worker still refuses the stale derivation before repair.
    assert!(DnsServer::start_durable(st.options()).await.is_err());
    assert_eq!(fs::read(&st.state).unwrap(), stale(&current));

    apply_file(&st.state).unwrap();
    let server = DnsServer::start_durable(st.options()).await.unwrap();
    let denied = support::udp_query(
        mapped(),
        server.bind_addr(),
        "www.lab.example.",
        RecordType::A,
    )
    .await;
    assert_eq!(denied.response_code, ResponseCode::NXDomain);
    // Every other local name in this template is either listed itself or an
    // alias of the listed owner, so the denied answer is the query evidence.
    server.stop().await;
}

#[tokio::test]
async fn corrupt_drifted_and_overflowing_bundles_are_refused_without_writes() {
    let st = Fixture::new("reject-input");
    let current = st.current_state().await;

    let cases = vec![
        // A source hash no longer agrees with the exact persisted bytes.
        mutate(&current, |value| {
            value["policy"]["filter"]["lists"][0]["sha256_hex"] = json!("0".repeat(64));
        }),
        // Local filter settings drifted away from the persisted material.
        mutate(&current, |value| {
            value["policy"]["config"]["filter"]["sources"][0]["id"] = json!("drifted");
        }),
        // A required generation counter is missing.
        mutate(&current, |value| {
            value["policy"]["generation"] = Value::Null;
        }),
        // Advancing the generation would overflow.
        mutate(&stale(&current), |value| {
            value["policy"]["generation"] = json!(u64::MAX);
            value["highwater"] = json!(u64::MAX);
            value["policy"]["filter_generation"] = json!(1);
        }),
        // An unknown envelope field is a strict-shape violation.
        mutate(&current, |value| {
            value["future_field"] = json!(1);
        }),
    ];
    for bad in cases {
        st.write_state(&bad);
        assert!(check_file(&st.state).is_err());
        assert!(apply_file(&st.state).is_err());
        assert_eq!(fs::read(&st.state).unwrap(), bad);
        assert!(!st.backup().exists());
    }
}

#[tokio::test]
async fn custody_and_existing_backup_refusals_leave_the_state_untouched() {
    let st = Fixture::new("refusals");
    let current = st.current_state().await;
    let stale = stale(&current);

    st.write_state(&stale);
    fs::write(st.backup(), b"pre-existing backup").unwrap();
    assert!(apply_file(&st.state).is_err());
    assert_eq!(fs::read(&st.state).unwrap(), stale);
    fs::remove_file(st.backup()).unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        st.write_state(&stale);
        fs::set_permissions(&st.state, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(apply_file(&st.state).is_err());
        assert_eq!(fs::read(&st.state).unwrap(), stale);
        assert!(!st.backup().exists());
        fs::set_permissions(&st.state, fs::Permissions::from_mode(0o600)).unwrap();

        let target = st.dir.join("hidden.json");
        fs::write(&target, &stale).unwrap();
        let link = st.dir.join("linked.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(apply_file(&link).is_err());
        assert_eq!(fs::read(&target).unwrap(), stale);
        assert!(!link.with_extension("bak").exists());
    }
}

#[tokio::test]
async fn historical_saturated_material_repairs_from_persisted_bytes_and_restarts() {
    let st = Fixture::new("historical");
    let hosts: String = (1..=64)
        .map(|index| format!("0.0.0.0 h{index:02}.history.example\n"))
        .collect();
    let abp =
        "||a.history.example^$dnsrewrite=192.0.2.7\n||nx.history.example^$dnsrewrite=NXDOMAIN\n";
    let abp_path = st.dir.join("rules.txt");
    fs::write(&st.hosts, hosts).unwrap();
    fs::write(&abp_path, abp).unwrap();
    let extra = format!(
        r#", "filter": {{ "sources": [{{"id":"abp-hist","format":"abp","path":"{}"}},{{"id":"hosts-hist","format":"hosts","path":"{}"}}] }}"#,
        abp_path.display(),
        st.hosts.display()
    );
    fs::write(&st.config, test_config(0, &extra)).unwrap();
    let server = DnsServer::start_durable(st.options()).await.unwrap();
    server.stop().await;
    let mut historical: Value = serde_json::from_slice(&fs::read(&st.state).unwrap()).unwrap();
    historical["policy"]["filter"]["derivation"]["lists"][0]["accepted_rules"] = json!(1);
    historical["policy"]["filter"]["derivation"]["total_rules"] = json!(65);
    let derivation = &historical["policy"]["filter"]["derivation"];
    assert_eq!(derivation["diagnostic_notes"], json!(64));
    assert_eq!(derivation["total_bytes"], json!(1876));
    // These counts and exact source bytes were produced by old compiler
    // 98b3229b in the independent e264eccd test checkpoint.
    let original = serde_json::to_vec(&historical).unwrap();
    st.write_state(&original);
    fs::remove_file(&st.hosts).unwrap();
    fs::remove_file(&abp_path).unwrap();
    let summary = apply_file(&st.state).unwrap();
    assert!(summary.changed);
    assert_eq!(fs::read(st.backup()).unwrap(), original);
    let repaired: Value = serde_json::from_slice(&fs::read(&st.state).unwrap()).unwrap();
    assert_eq!(
        repaired["policy"]["filter"]["derivation"]["total_rules"],
        json!(66)
    );
    let server = DnsServer::start_durable(st.options()).await.unwrap();
    let denied = support::udp_query(
        mapped(),
        server.bind_addr(),
        "nx.history.example.",
        RecordType::A,
    )
    .await;
    assert_eq!(denied.response_code, ResponseCode::NXDomain);
    let allowed = support::udp_query(
        mapped(),
        server.bind_addr(),
        "a.history.example.",
        RecordType::A,
    )
    .await;
    assert_eq!(allowed.response_code, ResponseCode::NoError);
    assert_eq!(allowed.answers.len(), 1);
    server.stop().await;
}

#[tokio::test]
async fn formerly_unsupported_txt_corpus_repairs_after_sources_removed() {
    let st = Fixture::new("historical-txt");
    // 64 hosts entries emit 64 informational notes. At the old compiler that
    // saturated MAX_DIAGNOSTICS, so the Unsupported diagnostic for the TXT
    // rewrite was dropped and the candidate was accepted with only the A rule.
    // `git show 98b3229b` confirms TXT was rejected there; the e264eccd
    // checkpoint proves the same saturation mechanism for a dropped fatal.
    let hosts: String = (1..=64)
        .map(|index| format!("0.0.0.0 h{index:02}.history.example\n"))
        .collect();
    let abp = "\
||a.history.example^$dnsrewrite=192.0.2.7
||txt.history.example^$dnsrewrite=NOERROR;TXT;persisted-text
";
    let abp_path = st.dir.join("rules.txt");
    fs::write(&st.hosts, &hosts).unwrap();
    fs::write(&abp_path, abp).unwrap();
    let extra = format!(
        r#", "filter": {{ "sources": [{{"id":"abp-hist","format":"abp","path":"{}"}},{{"id":"hosts-hist","format":"hosts","path":"{}"}}] }}"#,
        abp_path.display(),
        st.hosts.display()
    );
    fs::write(&st.config, test_config(0, &extra)).unwrap();
    let server = DnsServer::start_durable(st.options()).await.unwrap();
    server.stop().await;

    let current: Value = serde_json::from_slice(&fs::read(&st.state).unwrap()).unwrap();
    let derivation = &current["policy"]["filter"]["derivation"];
    assert_eq!(derivation["diagnostic_notes"], json!(64));
    assert_eq!(derivation["total_rules"], json!(66));
    assert_eq!(
        derivation["total_bytes"],
        json!(hosts.len() + abp.len()),
        "derivation counts the exact source bytes"
    );

    // Mutate only the derivation: one A rewrite instead of A + TXT, and the
    // old total of 65. This is the shape the old compiler could persist.
    let mut historical = current.clone();
    let lists = historical["policy"]["filter"]["derivation"]["lists"]
        .as_array_mut()
        .unwrap();
    let entry = lists
        .iter_mut()
        .find(|item| item["id"] == json!("abp-hist"))
        .unwrap();
    assert_eq!(entry["accepted_rules"], json!(2));
    entry["accepted_rules"] = json!(1);
    historical["policy"]["filter"]["derivation"]["total_rules"] = json!(65);
    let original = serde_json::to_vec(&historical).unwrap();
    st.write_state(&original);

    // Sources are gone; every later decision uses only the persisted bytes.
    fs::remove_file(&st.hosts).unwrap();
    fs::remove_file(&abp_path).unwrap();
    assert!(DnsServer::start_durable(st.options()).await.is_err());
    assert_eq!(fs::read(&st.state).unwrap(), original);

    let summary = apply_file(&st.state).unwrap();
    assert!(summary.changed);
    assert_eq!(summary.next_generation, summary.generation + 1);
    assert_eq!(
        summary.next_filter_generation,
        summary.filter_generation + 1
    );
    assert_eq!(fs::read(st.backup()).unwrap(), original);

    let before: Value = serde_json::from_slice(&original).unwrap();
    let after: Value = serde_json::from_slice(&fs::read(&st.state).unwrap()).unwrap();
    assert_eq!(
        after["policy"]["filter"]["derivation"]["total_rules"],
        json!(66)
    );
    assert_eq!(
        after["highwater"],
        json!(before["highwater"].as_u64().unwrap() + 1)
    );
    assert_eq!(
        after["policy"]["generation"],
        json!(before["policy"]["generation"].as_u64().unwrap() + 1)
    );
    assert_eq!(
        after["policy"]["filter_generation"],
        json!(before["policy"]["filter_generation"].as_u64().unwrap() + 1)
    );
    let mut left = before.clone();
    let mut right = after.clone();
    strip_repair_paths(&mut left);
    strip_repair_paths(&mut right);
    assert_eq!(left, right, "only the four allowed paths may change");

    let server = DnsServer::start_durable(st.options()).await.unwrap();
    let answer = support::udp_query(
        mapped(),
        server.bind_addr(),
        "txt.history.example.",
        RecordType::TXT,
    )
    .await;
    assert_eq!(answer.response_code, ResponseCode::NoError);
    assert_eq!(answer.answers.len(), 1);
    let record = &answer.answers[0];
    assert_eq!(record.ttl, 60, "list rewrites keep the fixed TTL");
    assert_eq!(
        record.name.to_string().to_ascii_lowercase(),
        "txt.history.example."
    );
    match &record.data {
        RData::TXT(txt) => {
            assert_eq!(txt.txt_data.len(), 1);
            assert_eq!(&txt.txt_data[0][..], &b"persisted-text"[..]);
        }
        other => panic!("expected a TXT answer, got {other:?}"),
    }
    server.stop().await;
}
