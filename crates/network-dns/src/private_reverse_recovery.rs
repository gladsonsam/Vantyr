//! Explicit stopped-writer recovery of one historical private-reverse opt-out.
//!
//! This is a hand-run offline tool, never a runtime path. The worker stays
//! strict: while the guard is active it rejects an ordinary upstream route at
//! or below a checked-in locally-served reverse origin. A bundle written before
//! that guard existed can carry such a route and is therefore refused at
//! startup. The only repair this module performs is restoring the deliberate
//! opt-out (`private_reverse.enabled = false`), which is the same explicit
//! setting a current config may use to keep those legacy routes. Nothing else
//! is repaired: there is no general corruption path.
//!
//! Procedural precondition: the writer must be stopped before either mode is
//! run. Both modes require a lowercase SHA-256 that matches the exact bytes on
//! disk, and both require an explicit stopped-writer assertion. Before any
//! write, the candidate is checked by the exact same strict bundle validation
//! and startup filter compile the worker uses. The check is read-only; apply
//! keeps the exact original bytes in a sibling 0600 no-clobber backup and then
//! replaces the state atomically, with a fresh source read immediately before
//! the replacement. This is a fence, not a lock or compare-and-swap: a writer
//! that resumes after the fence is outside this tool's contract.
//!
//! Unrelated JSON fields are carried through as `Value`s, never rebuilt from
//! typed structs. Only the opt-out and the two visible counters change.

use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use hickory_server::proto::rr::Name;
use serde_json::Value;
use vantyr_network_runtime::{write_private_atomic, TypedSnapshot};

use crate::bundle::Bundle;
use crate::bundle_convert::{check_exact_keys, validate_current, ENVELOPE_KEYS};
use crate::config::{Config, FilterConfig};
use crate::controller::read_private_file;
use crate::filter::{compile_from_material, MAX_FILTER_BUNDLE_BYTES};
use crate::management_dto::{canonical_bytes, digest, is_digest};
use crate::management_worker::merge_config;

/// Fixed-category failure detail. Never contains bundle bytes, digests, URLs,
/// connection data or the expected hash.
#[derive(Clone, Debug)]
pub struct RecoveryError(String);

impl RecoveryError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for RecoveryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RecoveryError {}

/// Non-sensitive outcome for the thin CLI. `changed` is false when the bundle
/// needs no recovery, in which case nothing was or would be written.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RecoverySummary {
    pub changed: bool,
    pub generation: u64,
    pub next_generation: u64,
    pub highwater: u64,
    pub next_highwater: u64,
    /// Carried through unchanged; reported so a caller can see it was not
    /// touched by the opt-out.
    pub filter_generation: u64,
}

struct Prepared {
    summary: RecoverySummary,
    updated: Option<Vec<u8>>,
}

fn backup_path(path: &Path) -> PathBuf {
    path.with_extension("bak")
}

fn read_bundle(path: &Path) -> Result<Vec<u8>, RecoveryError> {
    read_private_file(path, MAX_FILTER_BUNDLE_BYTES as usize)
        .map_err(|_| RecoveryError::new("state file is missing, not owner-private, or unreadable"))
}

fn check_preconditions(expected_sha256: &str, stopped_writer: bool) -> Result<(), RecoveryError> {
    if !stopped_writer {
        return Err(RecoveryError::new(
            "stopped-writer assertion is required before recovery",
        ));
    }
    if !is_digest(expected_sha256) {
        return Err(RecoveryError::new(
            "expected digest must be a lowercase SHA-256 value",
        ));
    }
    Ok(())
}

fn ensure_digest(bytes: &[u8], expected_sha256: &str) -> Result<(), RecoveryError> {
    if digest(bytes) != expected_sha256 {
        return Err(RecoveryError::new(
            "state file does not match the expected digest",
        ));
    }
    Ok(())
}

/// The exact effective filter settings startup uses. A managed bundle merges
/// its desired sources/catalog into the local settings; an unmanaged bundle
/// uses local settings directly.
fn effective_filter(bundle: &Bundle) -> Result<FilterConfig, RecoveryError> {
    match &bundle.management {
        Some(management) => merge_config(&bundle.config, &management.config).map_err(|_| {
            RecoveryError::new("effective filter cannot be derived from persisted settings")
        }),
        None => Ok(bundle.config.filter.clone()),
    }
}

/// Every strict check the worker applies to a current bundle, plus the exact
/// startup filter compile. This is the proof that a candidate is actionable.
fn startup_check(envelope: &TypedSnapshot<Bundle>) -> Result<(), RecoveryError> {
    validate_current(envelope)
        .map_err(|_| RecoveryError::new("persisted bundle failed strict validation"))?;
    if let Some(management) = &envelope.policy.management {
        let bytes = canonical_bytes(&management.config)
            .map_err(|_| RecoveryError::new("managed config cannot be serialized"))?;
        if digest(&bytes) != management.digest {
            return Err(RecoveryError::new("managed config digest is inconsistent"));
        }
    }
    let filter = effective_filter(&envelope.policy)?;
    compile_from_material(envelope.policy.filter.as_ref(), &filter)
        .map_err(|_| RecoveryError::new("persisted bundle fails the startup compile check"))?;
    Ok(())
}

/// True only for the one recoverable condition: the guard is active and an
/// ordinary upstream route sits at or below a checked-in reverse origin. An
/// absent block is guarded; an explicit `enabled = false` is the opt-out that
/// permits legacy routes. The maintained name parser and `zone_of` walk are
/// the whole decision; no suffix string comparison and no other repair.
fn has_guard_conflict(config: &Config) -> bool {
    let guard_active = match &config.private_reverse {
        None => true,
        Some(block) => block.enabled,
    };
    if !guard_active {
        return false;
    }
    config.upstream_routes.iter().any(|route| {
        Name::from_str(&route.suffix)
            .map(|name| crate::private_reverse::contains_guarded_name(&name))
            .unwrap_or(false)
    })
}

fn set_opt_out(value: &mut Value) -> Result<(), RecoveryError> {
    let config = value["policy"]["config"]
        .as_object_mut()
        .ok_or_else(|| RecoveryError::new("persisted bundle has no config object"))?;
    let block = config
        .entry("private_reverse".to_owned())
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    // Serde treats an explicit null Option exactly like an omitted block.
    if block.is_null() {
        *block = Value::Object(serde_json::Map::new());
    }
    let block = block
        .as_object_mut()
        .ok_or_else(|| RecoveryError::new("private_reverse field is not an object"))?;
    block.insert("enabled".to_owned(), Value::Bool(false));
    Ok(())
}

fn parse_source(original: &[u8]) -> Result<(Value, TypedSnapshot<Bundle>), RecoveryError> {
    let value: Value = serde_json::from_slice(original)
        .map_err(|_| RecoveryError::new("state file is not valid JSON"))?;
    check_exact_keys(&value, ENVELOPE_KEYS)
        .map_err(|_| RecoveryError::new("state file is not a strict current envelope"))?;
    let envelope: TypedSnapshot<Bundle> = serde_json::from_slice(original)
        .map_err(|_| RecoveryError::new("state file is not a strict current bundle"))?;
    Ok((value, envelope))
}

/// Serialize the changed `Value`, then prove the exact bytes that would be
/// written round-trip through the strict current types and the startup compile.
fn serialize_checked(value: &Value) -> Result<Vec<u8>, RecoveryError> {
    let bytes = serde_json::to_vec(value)
        .map_err(|_| RecoveryError::new("recovered bundle cannot be serialized"))?;
    if bytes.len() as u64 > MAX_FILTER_BUNDLE_BYTES {
        return Err(RecoveryError::new(
            "recovered bundle exceeds the byte limit",
        ));
    }
    let reparsed: Value = serde_json::from_slice(&bytes)
        .map_err(|_| RecoveryError::new("recovered bundle is not valid JSON"))?;
    check_exact_keys(&reparsed, ENVELOPE_KEYS).map_err(|_| {
        RecoveryError::new("recovered bundle has missing or unknown envelope fields")
    })?;
    let envelope: TypedSnapshot<Bundle> = serde_json::from_slice(&bytes)
        .map_err(|_| RecoveryError::new("recovered bundle is not a strict current shape"))?;
    startup_check(&envelope)?;
    if envelope
        .policy
        .config
        .private_reverse
        .as_ref()
        .is_none_or(|block| block.enabled)
    {
        return Err(RecoveryError::new(
            "recovered bundle did not retain the privacy opt-out",
        ));
    }
    Ok(bytes)
}

/// Analyze one bundle entirely in memory. No file is created, replaced or
/// removed. The original with a known conflict cannot pass strict validation,
/// so the opt-out is staged in a cloned `Value` and that candidate is checked
/// with the full current validator and startup filter compile. This proves
/// every other check already passes and only the guard stands in the way.
fn analyze(original: &[u8]) -> Result<Prepared, RecoveryError> {
    let (value, envelope) = parse_source(original)?;
    let generation = envelope
        .policy
        .generation
        .ok_or_else(|| RecoveryError::new("bundle generation counter is missing"))?;
    let highwater = envelope.highwater;
    let filter_generation = envelope
        .policy
        .filter_generation
        .ok_or_else(|| RecoveryError::new("bundle filter generation counter is missing"))?;

    if !has_guard_conflict(&envelope.policy.config) {
        // No conflict, or the opt-out is already present. Prove the full
        // current bundle and startup filter are valid, then do nothing.
        startup_check(&envelope)?;
        return Ok(Prepared {
            summary: RecoverySummary {
                changed: false,
                generation,
                next_generation: generation,
                highwater,
                next_highwater: highwater,
                filter_generation,
            },
            updated: None,
        });
    }

    // Stage ONLY the opt-out in a cloned Value. Every other field, including
    // unknown-to-the-typed-model JSON, stays exactly as it was read.
    let mut candidate = value.clone();
    set_opt_out(&mut candidate)?;
    let candidate: TypedSnapshot<Bundle> = serde_json::from_value(candidate)
        .map_err(|_| RecoveryError::new("recovery candidate is not a strict current bundle"))?;
    startup_check(&candidate)?;

    let next_generation = generation
        .checked_add(1)
        .ok_or_else(|| RecoveryError::new("bundle generation counter overflow"))?;
    let next_highwater = highwater
        .checked_add(1)
        .ok_or_else(|| RecoveryError::new("envelope high-water counter overflow"))?;

    // Change only the opt-out and the two visible counters on the original
    // Value. Routes, default/fallback forms, policy revision and publication,
    // management digest, filter generation, worker/household/saved_at and all
    // unrelated fields are deliberately left alone.
    let mut updated = value;
    set_opt_out(&mut updated)?;
    updated["policy"]["generation"] = Value::from(next_generation);
    updated["highwater"] = Value::from(next_highwater);
    let updated = serialize_checked(&updated)?;

    Ok(Prepared {
        summary: RecoverySummary {
            changed: true,
            generation,
            next_generation,
            highwater,
            next_highwater,
            filter_generation,
        },
        updated: Some(updated),
    })
}

/// Read-only dry run. Never creates, replaces or removes any file.
pub fn check_file(
    path: &Path,
    expected_sha256: &str,
    stopped_writer: bool,
) -> Result<RecoverySummary, RecoveryError> {
    check_preconditions(expected_sha256, stopped_writer)?;
    let original = read_bundle(path)?;
    ensure_digest(&original, expected_sha256)?;
    Ok(analyze(&original)?.summary)
}

/// A no-clobber, owner-private backup: `create_new` refuses an existing file
/// (including a symlink) and the mode is set exactly before any byte is written.
fn write_backup_no_clobber(path: &Path, bytes: &[u8]) -> Result<(), RecoveryError> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|_| RecoveryError::new("backup could not be created"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|_| RecoveryError::new("backup permissions could not be set"))?;
    }
    file.write_all(bytes)
        .map_err(|_| RecoveryError::new("backup write failed"))?;
    file.sync_all()
        .map_err(|_| RecoveryError::new("backup write failed"))?;
    Ok(())
}

/// Explicit stopped-writer apply. All parsing, digest checks, validation and
/// the strict post-serialization compile finish before any write. A no-op
/// bundle writes nothing. A changed bundle keeps the exact original bytes in a
/// sibling private backup and replaces the state atomically, with a fresh
/// source read fenced immediately before the replacement.
pub fn apply_file(
    path: &Path,
    expected_sha256: &str,
    stopped_writer: bool,
) -> Result<RecoverySummary, RecoveryError> {
    check_preconditions(expected_sha256, stopped_writer)?;
    let original = read_bundle(path)?;
    ensure_digest(&original, expected_sha256)?;
    let prepared = analyze(&original)?;
    let Some(updated) = prepared.updated else {
        return Ok(prepared.summary);
    };

    let backup = backup_path(path);
    match fs::symlink_metadata(&backup) {
        Ok(_) => {
            return Err(RecoveryError::new(
                "a prior backup already exists; refusing to overwrite it",
            ))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(RecoveryError::new("backup path cannot be inspected")),
    }

    // Fence before the backup: the bytes retained must be the exact source.
    let before_backup = read_bundle(path)?;
    ensure_digest(&before_backup, expected_sha256)?;
    if before_backup != original {
        return Err(RecoveryError::new("state file changed during recovery"));
    }
    write_backup_no_clobber(&backup, &before_backup)?;

    // Fence immediately before the replacement. This is a procedural check,
    // not a lock or atomic compare-and-swap with a live writer.
    let before_replace = read_bundle(path)?;
    ensure_digest(&before_replace, expected_sha256)?;
    if before_replace != original {
        return Err(RecoveryError::new("state file changed during recovery"));
    }
    write_private_atomic(path, &updated)
        .map_err(|_| RecoveryError::new("recovered state write failed"))?;
    Ok(prepared.summary)
}
