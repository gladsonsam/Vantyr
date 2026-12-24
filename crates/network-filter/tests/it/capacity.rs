//! Memory and compile time at the documented rule bound. Ignored by default:
//! run one case per process, since the peak is a process-wide high-water mark.
//!
//! `RULES=1000000 FORMAT=abp cargo test --release -p vantyr-network-filter \
//!  --test it capacity -- --ignored --nocapture`

use std::fmt::Write;
use std::time::Instant;

use hickory_server::proto::rr::{Name, RecordType};
use vantyr_network_filter::{compile, FilterOutcome, ListFormat, ListSource, MAX_RULES};

#[cfg(target_os = "linux")]
fn status_mib(field: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix(field))
        .and_then(|value| value.trim().trim_end_matches(" kB").parse::<u64>().ok())
        .unwrap()
        / 1024
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "capacity measurement; see the module comment"]
fn large_list_memory_and_compile_time() {
    let rules: usize = std::env::var("RULES").map_or(MAX_RULES, |value| value.parse().unwrap());
    let abp = std::env::var("FORMAT").map_or(true, |value| value == "abp");
    let mut text = String::new();
    for index in 0..rules {
        // Close to the ~20 byte average of real adult/gambling lists.
        let host = format!("{:07x}-site{}.example", index * 7919, index % 97);
        if abp {
            writeln!(text, "||{host}^").unwrap();
        } else {
            writeln!(text, "{host}").unwrap();
        }
    }
    let before = status_mib("VmRSS:");
    let started = Instant::now();
    let snapshot = compile(
        1,
        &[ListSource {
            id: "large".to_owned(),
            format: if abp {
                ListFormat::Abp
            } else {
                ListFormat::Hosts
            },
            bytes: text.as_bytes(),
            source_url: None,
        }],
        None,
        &[],
    )
    .unwrap();
    println!(
        "{rules} rules, {} source bytes, abp={abp}: compile {:?}, held {} MiB, peak {} MiB over the source",
        text.len(),
        started.elapsed(),
        status_mib("VmRSS:").saturating_sub(before),
        status_mib("VmHWM:").saturating_sub(before),
    );
    assert_eq!(snapshot.total_rules(), rules);
    let name = Name::from_ascii("0000000-site0.example.").unwrap();
    let started = Instant::now();
    for _ in 0..1000 {
        assert!(matches!(
            snapshot.evaluate(&name, RecordType::A),
            FilterOutcome::Block { .. }
        ));
    }
    println!("lookup {:?}", started.elapsed() / 1000);
}
