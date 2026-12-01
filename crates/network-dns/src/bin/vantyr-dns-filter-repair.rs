//! Explicit stopped-writer repair of one stale persisted filter derivation.
//!
//!   vantyr-dns-filter-repair --check <state-file>
//!   vantyr-dns-filter-repair --apply <state-file>
//!
//! Stop the writer first. `--check` is a read-only dry run. `--apply` writes
//! only after every strict current-bundle check, recompilation and the strict
//! post-serialize compile check pass, keeping the exact original bytes in a
//! sibling private backup. A no-op derivation writes nothing. There is no
//! runtime repair and no source fetch.

use std::path::PathBuf;
use std::process::ExitCode;

use vantyr_network_dns::filter_repair::{apply_file, check_file};

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next();
    let path = args.next();
    let extra = args.next();

    let mode = match mode.as_deref().and_then(|value| value.to_str()) {
        Some("--check") => "--check",
        Some("--apply") => "--apply",
        _ => {
            eprintln!("usage: vantyr-dns-filter-repair (--check | --apply) <state-file>");
            return ExitCode::from(2);
        }
    };
    let Some(path) = path else {
        eprintln!("usage: vantyr-dns-filter-repair (--check | --apply) <state-file>");
        return ExitCode::from(2);
    };
    if extra.is_some() {
        eprintln!("usage: vantyr-dns-filter-repair (--check | --apply) <state-file>");
        return ExitCode::from(2);
    }

    let path = PathBuf::from(path);
    let result = if mode == "--check" {
        check_file(&path)
    } else {
        apply_file(&path)
    };
    match result {
        Ok(summary) => {
            if summary.changed {
                let action = if mode == "--check" {
                    "no files written"
                } else {
                    "backup kept, state replaced"
                };
                println!(
                    "{mode}: changed (generation {} -> {}, filter_generation {} -> {}); {action}",
                    summary.generation,
                    summary.next_generation,
                    summary.filter_generation,
                    summary.next_filter_generation
                );
            } else {
                println!(
                    "{mode}: no-op (generation {}, filter_generation {}); no files written",
                    summary.generation, summary.filter_generation
                );
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("filter repair refused: {error}");
            ExitCode::FAILURE
        }
    }
}
