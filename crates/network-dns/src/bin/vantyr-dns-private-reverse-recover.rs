//! Explicit stopped-writer recovery of one historical private-reverse opt-out.
//!
//!   vantyr-dns-private-reverse-recover (--check | --apply) <state-file> \
//!       --expected-sha256 HASH --stopped-writer
//!
//! Stop the writer first. Both modes require a lowercase SHA-256 matching the
//! exact bytes on disk and an explicit stopped-writer assertion. `--check` is
//! read-only. `--apply` writes only after the full strict validation and the
//! startup filter compile pass on the bytes that would be written, keeping the
//! exact original bytes in a sibling private backup. A no-op writes nothing.
//! There is no runtime recovery and no source fetch. This is a hand-run tool,
//! never invoked by the worker.

use std::path::PathBuf;
use std::process::ExitCode;

use vantyr_network_dns::private_reverse_recovery::{apply_file, check_file};

const USAGE: &str = "usage: vantyr-dns-private-reverse-recover (--check | --apply) <state-file> --expected-sha256 HASH --stopped-writer";

fn usage() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let mode = match args.next().as_deref().and_then(|value| value.to_str()) {
        Some("--check") => "--check",
        Some("--apply") => "--apply",
        _ => return usage(),
    };

    let mut path: Option<PathBuf> = None;
    let mut hash: Option<String> = None;
    let mut stopped = false;
    while let Some(arg) = args.next() {
        let flag = arg.to_str().map(str::to_owned);
        match flag.as_deref() {
            Some("--expected-sha256") => {
                if hash.is_some() {
                    return usage();
                }
                match args
                    .next()
                    .and_then(|value| value.to_str().map(str::to_owned))
                {
                    Some(value) => hash = Some(value),
                    None => return usage(),
                }
            }
            Some("--stopped-writer") => {
                if stopped {
                    return usage();
                }
                stopped = true;
            }
            Some(value) if !value.starts_with("--") => {
                if path.is_some() {
                    return usage();
                }
                path = Some(PathBuf::from(arg));
            }
            _ => return usage(),
        }
    }
    let (Some(path), Some(hash)) = (path, hash) else {
        return usage();
    };
    if !stopped {
        return usage();
    }

    let result = if mode == "--check" {
        check_file(&path, &hash, stopped)
    } else {
        apply_file(&path, &hash, stopped)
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
                    "{mode}: changed (generation {} -> {}, highwater {} -> {}); {action}",
                    summary.generation,
                    summary.next_generation,
                    summary.highwater,
                    summary.next_highwater
                );
            } else {
                println!(
                    "{mode}: no-op (generation {}, highwater {}); no files written",
                    summary.generation, summary.highwater
                );
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("private reverse recovery refused: {error}");
            ExitCode::FAILURE
        }
    }
}
