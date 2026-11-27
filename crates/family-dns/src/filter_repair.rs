//! Explicit stopped-writer repair of one stale persisted filter derivation.
//!
//! This is a hand-run offline tool, never a runtime path. The worker stays
//! strict: a derivation that does not reproduce under the current compiler is
//! rejected at startup and left on disk untouched. The historical compiler
//! accepted material whose bounded diagnostic list dropped a fatal entry, so a
//! bundle written by that compiler can carry a derivation the current compiler
//! reproduces differently (the same exact source bytes yield different rule
//! counts). Such material cannot be repaired on load without fabricating a
//! filter; it needs this explicit transition instead.
//!
//! Procedural precondition: the writer must be stopped before either mode is
//! run. This tool does not take a PID lock, reserve the file or make any claim
//! about a live writer; stopping it is the operator's responsibility.
//!
//! `--check` is read-only. `--apply` keeps the exact original bytes in a
//! sibling 0600 backup and atomically replaces the state with a 0600 fsynced
//! file. Only when the current compiler derives something different does it
//! replace `policy.filter.derivation` and increment the bundle generation,
//! the filter generation and the envelope high-water mark by one. A no-op
//! derivation writes nothing at all. Every other field (config, policy,
//! history, management state, source bytes and metadata, original `saved_at`)
//! is carried through untouched. No source is fetched and no file reloaded:
//! recompilation uses only the exact bytes already in the bundle.
//!
//! The generation increment is real and visible: it is not a silent in-place
//! correction. Consumers see a new bundle generation and a new filter
//! generation, with a truthful backup of what was replaced.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use vantyr_network_runtime::{write_private_atomic, TypedSnapshot};

use crate::bundle::Bundle;
use crate::bundle_convert::{check_exact_keys, validate_current, ENVELOPE_KEYS};
use crate::config::FilterConfig;
use crate::controller::read_private_file;
use crate::filter::{compile_from_material, rederive_material, MAX_FILTER_BUNDLE_BYTES};
use crate::management_worker::merge_config;

/// Fixed-category failure detail. Never contains bundle bytes, digests, URLs or
/// connection data.
#[derive(Clone, Debug)]
pub struct RepairError(String);

impl RepairError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for RepairError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RepairError {}

/// Non-sensitive outcome for the thin CLI. Counts are the real before/after
/// values. `changed` is false only when the derivation already matches the
/// current compiler, in which case nothing was or would be written.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RepairSummary {
    pub changed: bool,
    pub generation: u64,
    pub next_generation: u64,
    pub filter_generation: u64,
    pub next_filter_generation: u64,
}

struct Prepared {
    summary: RepairSummary,
    updated: Option<Vec<u8>>,
}

fn backup_path(path: &Path) -> PathBuf {
    path.with_extension("bak")
}

fn read_bundle(path: &Path) -> Result<Vec<u8>, RepairError> {
    read_private_file(path, MAX_FILTER_BUNDLE_BYTES as usize)
        .map_err(|_| RepairError::new("state file is missing, not owner-private, or unreadable"))
}

/// The exact effective filter settings startup uses. A managed bundle merges
/// its desired sources/catalog into the local settings; an unmanaged bundle
/// uses local settings directly.
fn effective_filter(bundle: &Bundle) -> Result<FilterConfig, RepairError> {
    match &bundle.management {
        Some(management) => merge_config(&bundle.config, &management.config).map_err(|_| {
            RepairError::new("effective filter cannot be derived from persisted settings")
        }),
        None => Ok(bundle.config.filter.clone()),
    }
}

/// Analyze one bundle entirely in memory. No file is created, replaced or
/// removed. Every strict current-bundle check runs before any derivation.
fn analyze(original: &[u8]) -> Result<Prepared, RepairError> {
    let value: Value = serde_json::from_slice(original)
        .map_err(|_| RepairError::new("state file is not valid JSON"))?;
    check_exact_keys(&value, ENVELOPE_KEYS)
        .map_err(|_| RepairError::new("state file is not a strict current envelope"))?;
    let mut envelope: TypedSnapshot<Bundle> = serde_json::from_slice(original)
        .map_err(|_| RepairError::new("state file is not a strict current bundle"))?;
    validate_current(&envelope)
        .map_err(|_| RepairError::new("persisted bundle failed strict validation"))?;

    let generation = envelope.policy.generation();
    let filter_generation = envelope.policy.filter_generation();
    let filter_config = effective_filter(&envelope.policy)?;
    let material =
        envelope.policy.filter.as_ref().ok_or_else(|| {
            RepairError::new("persisted bundle has no filter material to rederive")
        })?;
    let rederived = rederive_material(material, &filter_config).map_err(|_| {
        RepairError::new("persisted filter bytes cannot be recompiled under current settings")
    })?;

    if rederived == material.derivation {
        // A truthful no-op: prove the unchanged material still passes the
        // startup compile check, without touching any counter or file.
        compile_from_material(Some(material), &filter_config)
            .map_err(|_| RepairError::new("unchanged filter fails the startup compile check"))?;
        return Ok(Prepared {
            summary: RepairSummary {
                changed: false,
                generation,
                next_generation: generation,
                filter_generation,
                next_filter_generation: filter_generation,
            },
            updated: None,
        });
    }

    let next_generation = generation
        .checked_add(1)
        .ok_or_else(|| RepairError::new("bundle generation counter overflow"))?;
    let next_filter_generation = filter_generation
        .checked_add(1)
        .ok_or_else(|| RepairError::new("filter generation counter overflow"))?;
    let next_highwater = envelope
        .highwater
        .checked_add(1)
        .ok_or_else(|| RepairError::new("envelope high-water counter overflow"))?;

    // Replace ONLY the derivation and the three counter fields. The cloned
    // typed envelope carries config, policy, history, management state, source
    // bytes and metadata and the original `saved_at` through untouched.
    envelope
        .policy
        .filter
        .as_mut()
        .expect("filter material was checked above")
        .derivation = rederived;
    envelope.policy.generation = Some(next_generation);
    envelope.policy.filter_generation = Some(next_filter_generation);
    envelope.highwater = next_highwater;

    let updated = serialize_checked(&envelope)?;
    Ok(Prepared {
        summary: RepairSummary {
            changed: true,
            generation,
            next_generation,
            filter_generation,
            next_filter_generation,
        },
        updated: Some(updated),
    })
}

/// Strict post-serialization round trip and the exact startup compile check.
/// Both must pass on the bytes that would actually be written.
fn serialize_checked(envelope: &TypedSnapshot<Bundle>) -> Result<Vec<u8>, RepairError> {
    validate_current(envelope)
        .map_err(|_| RepairError::new("repaired bundle failed strict validation"))?;
    let bytes = serde_json::to_vec(envelope)
        .map_err(|_| RepairError::new("repaired bundle cannot be serialized"))?;
    if bytes.len() as u64 > MAX_FILTER_BUNDLE_BYTES {
        return Err(RepairError::new("repaired bundle exceeds the byte limit"));
    }
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|_| RepairError::new("repaired bundle is not valid JSON"))?;
    check_exact_keys(&value, ENVELOPE_KEYS)
        .map_err(|_| RepairError::new("repaired bundle has missing or unknown envelope fields"))?;
    let roundtrip: TypedSnapshot<Bundle> = serde_json::from_slice(&bytes)
        .map_err(|_| RepairError::new("repaired bundle is not a strict current shape"))?;
    validate_current(&roundtrip)
        .map_err(|_| RepairError::new("repaired bundle failed strict round-trip validation"))?;
    let effective = match &roundtrip.policy.management {
        Some(management) => merge_config(&roundtrip.policy.config, &management.config)
            .map_err(|_| RepairError::new("repaired bundle has an unreadable effective filter"))?,
        None => roundtrip.policy.config.filter.clone(),
    };
    compile_from_material(roundtrip.policy.filter.as_ref(), &effective)
        .map_err(|_| RepairError::new("repaired bundle fails the startup compile check"))?;
    Ok(bytes)
}

/// Read-only dry run. Never creates, replaces or removes any file.
pub fn check_file(path: &Path) -> Result<RepairSummary, RepairError> {
    let original = read_bundle(path)?;
    Ok(analyze(&original)?.summary)
}

/// Explicit stopped-writer apply. All parsing, validation, recompilation and
/// the strict post-serialize compile check finish before any write. A no-op
/// derivation writes nothing. A changed derivation keeps the exact original
/// bytes in a sibling private backup and then replaces the state atomically.
pub fn apply_file(path: &Path) -> Result<RepairSummary, RepairError> {
    let original = read_bundle(path)?;
    let prepared = analyze(&original)?;
    let Some(updated) = prepared.updated else {
        return Ok(prepared.summary);
    };
    let backup = backup_path(path);
    match fs::symlink_metadata(&backup) {
        Ok(_) => {
            return Err(RepairError::new(
                "a prior backup already exists; refusing to overwrite it",
            ))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(RepairError::new("backup path cannot be inspected")),
    }
    write_private_atomic(&backup, &original)
        .map_err(|_| RepairError::new("backup write failed"))?;
    write_private_atomic(path, &updated)
        .map_err(|_| RepairError::new("repaired state write failed"))?;
    Ok(prepared.summary)
}
