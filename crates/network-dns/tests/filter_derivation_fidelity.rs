//! Fidelity checks for a constructed historical persisted-filter derivation.
//!
//! This fixture was constructed from source, then independently matched byte for
//! byte by a real old-compiler run (test-only checkpoint `e264eccd`). Its fields are
//! substantiated from the old compiler source tree at `98b3229b`:
//!
//! * `hosts.rs::build` emits one informational `Note` ("address-prefixed hosts
//!   entry normalised to a bare domain") for each `0.0.0.0 host` line and
//!   increments `accepted` per canonical host; `snapshot.rs` reports
//!   `inner.entry_count()` as `accepted_rules`. 64 distinct lines give 64
//!   notes and 64 accepted hosts.
//! * `dns_rewrite.rs::parse_shorthand` treated every all-uppercase response-code
//!   keyword (including `NXDOMAIN`) as `Unsupported`; `abp::validate_rewrite`
//!   routed that error to the bounded diagnostic helper. At that commit the
//!   helper dropped entries once `MAX_DIAGNOSTICS` (64, `limits.rs`) was full.
//!   The 64 hosts notes fill that capacity before ABP is compiled, so the
//!   `NXDOMAIN` diagnostic was lost and the old compiler accepted the candidate.
//!   Only the `A` rewrite was counted: ABP `accepted_rules = 1`.
//! * `snapshot.rs` counted `rejected_rules` from retained non-Note diagnostics;
//!   with the `Unsupported` entry dropped, ABP `rejected_rules = 0`.
//! * `diagnostic_notes = 64` and `total_rules = 64 + 1 = 65` follow directly.
//! * `total_bytes` is the exact byte length of the two fixture sources.
//!
//! The repaired compiler (`2430da83`) keeps a fatal flag outside the bounded
//! list, and suppression was accepted in `260ce389`; recompiling the same bytes
//! therefore yields different derivation bytes. Nothing here repairs material
//! on load: the strict path only rejects.

mod support;

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use support::HOUSEHOLD;
use vantyr_network_dns::{
    compile_from_material, no_remote, prepare_filter_material, validate_material_shape, DnsServer,
    DurableOptions, FilterConfig, FilterDerivation, FilterError, FilterMaterial, ListFormatSpec,
    StoredList, StoredListDerivation,
};
use vantyr_network_filter::DiagnosticKind;

const WORKER: &str = "dns-fidelity-worker";
const STAMP: &str = "2026-11-26T10:00:00Z";
static COUNTER: AtomicU64 = AtomicU64::new(0);

/// One accepted `A` rewrite plus the historically unsupported `NXDOMAIN` form.
const ABP_HISTORICAL: &str = "\
||a.history.example^$dnsrewrite=192.0.2.7
||nx.history.example^$dnsrewrite=NXDOMAIN
";
/// `SERVFAIL` is unsupported both at `98b3229b` and now, so it exercises the
/// "direct unsupported source" rejection without relying on changed syntax.
const ABP_UNSUPPORTED: &str = "\
||a.history.example^$dnsrewrite=192.0.2.7
||nx.history.example^$dnsrewrite=SERVFAIL
";
const HOSTS_STABLE: &str = "\
stable-a.history.example
stable-b.history.example
";
const ABP_STABLE: &str = "||stable-rw.history.example^$dnsrewrite=192.0.2.7\n";

/// Exact historical derivation bytes, hand-derived from the old source above.
const HISTORICAL_DERIVATION_BYTES: &str = r#"{"revision":7,"selected_services":[],"catalog_version":"","lists":[{"id":"abp-hist","accepted_rules":1,"rejected_rules":0},{"id":"hosts-hist","accepted_rules":64,"rejected_rules":0}],"services":[],"total_rules":65,"total_bytes":1876,"diagnostic_notes":64}"#;
/// The current compiler counts the suppression as a second accepted rewrite.
const CURRENT_DERIVATION_BYTES: &str = r#"{"revision":7,"selected_services":[],"catalog_version":"","lists":[{"id":"abp-hist","accepted_rules":2,"rejected_rules":0},{"id":"hosts-hist","accepted_rules":64,"rejected_rules":0}],"services":[],"total_rules":66,"total_bytes":1876,"diagnostic_notes":64}"#;
const STABLE_DERIVATION_BYTES: &str = r#"{"revision":7,"selected_services":[],"catalog_version":"","lists":[{"id":"abp-hist","accepted_rules":1,"rejected_rules":0},{"id":"hosts-hist","accepted_rules":2,"rejected_rules":0}],"services":[],"total_rules":3,"total_bytes":100,"diagnostic_notes":0}"#;

fn saturated_hosts() -> String {
    (1..=64)
        .map(|index| format!("0.0.0.0 h{index:02}.history.example\n"))
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Encode source bytes exactly as `prepare` does; no parser is duplicated here.
fn stored_list(id: &str, format: ListFormatSpec, bytes: &[u8]) -> StoredList {
    StoredList {
        id: id.to_owned(),
        format,
        origin: Default::default(),
        bytes_b64: base64::engine::general_purpose::STANDARD.encode(bytes),
        sha256_hex: hex(&Sha256::digest(bytes)),
        byte_len: bytes.len(),
        source_url: None,
        unavailable: false,
    }
}

fn historical_derivation(total_bytes: usize) -> FilterDerivation {
    FilterDerivation {
        revision: 7,
        selected_services: Vec::new(),
        catalog_version: String::new(),
        lists: vec![
            StoredListDerivation {
                id: "abp-hist".to_owned(),
                accepted_rules: 1,
                rejected_rules: 0,
            },
            StoredListDerivation {
                id: "hosts-hist".to_owned(),
                accepted_rules: 64,
                rejected_rules: 0,
            },
        ],
        services: Vec::new(),
        total_rules: 65,
        total_bytes,
        diagnostic_notes: 64,
    }
}

fn historical_material(hosts: &str) -> FilterMaterial {
    FilterMaterial {
        lists: vec![
            stored_list("abp-hist", ListFormatSpec::Abp, ABP_HISTORICAL.as_bytes()),
            stored_list("hosts-hist", ListFormatSpec::Hosts, hosts.as_bytes()),
        ],
        derivation: historical_derivation(hosts.len() + ABP_HISTORICAL.len()),
    }
}

struct Fixture {
    dir: PathBuf,
    hosts: PathBuf,
    abp: PathBuf,
    config: PathBuf,
    state: PathBuf,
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
            "vantyr-dns-fidelity-{}-{name}-{serial}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        Self {
            hosts: dir.join("hosts.txt"),
            abp: dir.join("ads.txt"),
            config: dir.join("dns.json"),
            state: dir.join("state.json"),
            dir,
        }
    }

    fn filter_config(&self) -> FilterConfig {
        serde_json::from_value(json!({
            "sources": [
                {"id": "abp-hist", "format": "abp", "path": self.abp.to_str().unwrap()},
                {"id": "hosts-hist", "format": "hosts", "path": self.hosts.to_str().unwrap()}
            ]
        }))
        .unwrap()
    }

    fn durable_config(&self) -> String {
        format!(
            r#"{{
  "household_id": "{HOUSEHOLD}",
  "policy_published_at": "{STAMP}",
  "policy_revision": 7,
  "bind": {{ "address": "127.0.0.1", "port": 0 }},
  "deny": {{ "mode": "nxdomain" }},
  "profiles": {{
    "adult": [{{ "effect": "allow", "match": {{ "type": "suffix", "value": "history.example" }}, "reason": "adult" }}],
    "restricted": [{{ "effect": "deny", "match": {{ "type": "suffix", "value": "example" }}, "reason": "restricted" }}]
  }},
  "default_device_profile": "restricted",
  "devices": [{{
    "id": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
    "default_profile": "adult",
    "source_ips": ["127.0.0.2"]
  }}],
  "filter": {{
    "sources": [
      {{"id":"abp-hist","format":"abp","path":"{}"}},
      {{"id":"hosts-hist","format":"hosts","path":"{}"}}
    ]
  }}
}}"#,
            self.abp.display(),
            self.hosts.display()
        )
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

    fn disk(&self) -> Vec<u8> {
        fs::read(&self.state).unwrap()
    }
}

#[test]
fn historical_derivation_differs_from_current_in_exact_bytes() {
    let st = Fixture::new("historical-bytes");
    let hosts = saturated_hosts();
    fs::write(&st.hosts, &hosts).unwrap();
    fs::write(&st.abp, ABP_HISTORICAL).unwrap();
    assert_eq!(hosts.len(), 1792);
    assert_eq!(ABP_HISTORICAL.len(), 84);

    let historical = historical_material(&hosts);
    assert!(validate_material_shape(&historical).is_ok());
    assert_eq!(
        serde_json::to_string(&historical.derivation).unwrap(),
        HISTORICAL_DERIVATION_BYTES
    );

    let (current, snapshot) = prepare_filter_material(&st.filter_config(), 7, &no_remote)
        .unwrap()
        .unwrap();
    assert_eq!(
        current.lists, historical.lists,
        "only the derivation differs"
    );
    assert_eq!(snapshot.diagnostics().len(), 64);
    assert!(snapshot
        .diagnostics()
        .iter()
        .all(|diagnostic| diagnostic.kind == DiagnosticKind::Note));
    assert_eq!(
        serde_json::to_string(&current.derivation).unwrap(),
        CURRENT_DERIVATION_BYTES
    );
    assert_ne!(
        serde_json::to_vec(&historical.derivation).unwrap(),
        serde_json::to_vec(&current.derivation).unwrap()
    );
}

#[test]
fn current_compile_from_material_rejects_historical_derivation() {
    let st = Fixture::new("historical-reject");
    let hosts = saturated_hosts();
    fs::write(&st.hosts, &hosts).unwrap();
    fs::write(&st.abp, ABP_HISTORICAL).unwrap();
    let config = st.filter_config();
    let historical = historical_material(&hosts);
    let (current, _) = prepare_filter_material(&config, 7, &no_remote)
        .unwrap()
        .unwrap();

    // No file IO and no listener: rejection is decided from persisted bytes.
    fs::remove_file(&st.hosts).unwrap();
    fs::remove_file(&st.abp).unwrap();
    let error = match compile_from_material(Some(&historical), &config) {
        Ok(_) => panic!("a historical derivation must be rejected"),
        Err(error) => error,
    };
    assert!(
        matches!(&error, FilterError::Invalid(detail) if detail.contains("recompiled filter does not match the persisted derivation")),
        "{error:?}"
    );
    assert!(compile_from_material(Some(&current), &config).is_ok());
}

#[test]
fn unsupported_source_has_no_persistable_material() {
    let st = Fixture::new("unsupported");
    let config = st.filter_config();

    // Direct rejection without saturation: the response code is unsupported at
    // 98b3229b and still unsupported, so the old compiler could not persist a
    // candidate whose unsupported diagnostic was retained.
    fs::write(&st.hosts, "one.history.example\n").unwrap();
    fs::write(&st.abp, ABP_UNSUPPORTED).unwrap();
    let direct = prepare_filter_material(&config, 7, &no_remote).err();
    assert!(
        matches!(direct, Some(FilterError::Filter(_))),
        "a direct unsupported source must not produce material"
    );

    // The repaired compiler also rejects at saturation: fatal disposition is
    // independent of how many earlier Notes filled the bounded list.
    fs::write(&st.hosts, saturated_hosts()).unwrap();
    let saturated = prepare_filter_material(&config, 7, &no_remote).err();
    assert!(
        matches!(saturated, Some(FilterError::Filter(_))),
        "a saturated unsupported source must not produce material"
    );
}

#[test]
fn stable_corpus_compiles_unchanged_from_persisted_bytes() {
    let st = Fixture::new("stable");
    fs::write(&st.hosts, HOSTS_STABLE).unwrap();
    fs::write(&st.abp, ABP_STABLE).unwrap();
    let config = st.filter_config();
    let (material, _) = prepare_filter_material(&config, 7, &no_remote)
        .unwrap()
        .unwrap();
    assert_eq!(HOSTS_STABLE.len(), 50);
    assert_eq!(ABP_STABLE.len(), 50);
    assert_eq!(
        serde_json::to_string(&material.derivation).unwrap(),
        STABLE_DERIVATION_BYTES
    );

    fs::remove_file(&st.hosts).unwrap();
    fs::remove_file(&st.abp).unwrap();
    assert!(compile_from_material(Some(&material), &config).is_ok());
}

#[tokio::test]
async fn historical_derivation_is_rejected_before_a_listener_exists() {
    let st = Fixture::new("durable-historical");
    let hosts = saturated_hosts();
    fs::write(&st.hosts, &hosts).unwrap();
    fs::write(&st.abp, ABP_HISTORICAL).unwrap();
    fs::write(&st.config, st.durable_config()).unwrap();
    let first = DnsServer::start_durable(st.options()).await.unwrap();
    first.stop().await;

    let committed = st.disk();
    let mut value: Value = serde_json::from_slice(&committed).unwrap();
    value["policy"]["filter"]["derivation"]["lists"][0]["accepted_rules"] = json!(1);
    value["policy"]["filter"]["derivation"]["total_rules"] = json!(65);
    let mutated = serde_json::to_vec(&value).unwrap();
    fs::write(&st.state, &mutated).unwrap();

    let error = match DnsServer::start_durable(st.options()).await {
        Ok(server) => {
            server.stop().await;
            panic!("historical derivation unexpectedly started");
        }
        Err(error) => error,
    };
    assert!(
        error
            .to_string()
            .contains("recompiled filter does not match the persisted derivation"),
        "unexpected durable startup failure: {error}"
    );
    assert_eq!(
        st.disk(),
        mutated,
        "a rejected historical derivation must not be repaired on disk"
    );
}
