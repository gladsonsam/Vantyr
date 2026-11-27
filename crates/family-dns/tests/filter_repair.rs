//! Focused tests for the explicit stopped-writer filter-derivation repair.
//! Every bundle is built by booting a real durable worker once; the stale
//! derivation is a small mutation of those exact bytes, never a copied harness.
//! No source is fetched and no host network setting is touched.

mod support;

use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, Utc};
use family_dns::filter_repair::{apply_file, check_file};
use family_dns::{no_remote, prepare_filter_material, DnsServer, DurableOptions, FilterConfig};
use hickory_server::proto::op::ResponseCode;
use hickory_server::proto::rr::RecordType;
use serde_json::{json, Value};
use support::test_config;

const WORKER: &str = "dns-filter-repair-worker";
const STAMP: &str = "2026-11-26T10:00:00Z";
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
            now: STAMP.parse::<DateTime<Utc>>().unwrap(),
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
