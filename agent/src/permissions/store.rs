//! The on-disk grant store: [`State`], locked read/write transactions and the
//! short-lived in-process cache.

use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

use super::modules::{Module, MODULES};
use crate::outbound::replies::{ModuleDisableAck, ModuleDisableFailed, ModuleState, ModuleStates};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Grant {
    pub enabled: bool,
    pub revision: u64,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct State {
    pub revision: u64,
    pub modules: BTreeMap<Module, Grant>,
    pub(super) receipts: BTreeMap<String, Receipt>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Receipt {
    module: Module,
    expected_revision: u64,
    revision: u64,
}
#[derive(Debug, PartialEq, Eq)]
pub enum DisableResult {
    Disabled,
    Duplicate,
    Stale,
    Conflict,
}
impl State {
    pub fn enabled(&self, m: Module) -> bool {
        self.modules.get(&m).is_some_and(|g| g.enabled)
    }
    pub fn local_set(&mut self, m: Module, enabled: bool) -> anyhow::Result<()> {
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("revision exhausted"))?;
        self.modules.insert(
            m,
            Grant {
                enabled,
                revision: self.revision,
            },
        );
        Ok(())
    }
    pub fn disable(&mut self, m: Module, expected: u64, id: &str) -> anyhow::Result<DisableResult> {
        anyhow::ensure!(!id.is_empty() && id.len() <= 128, "invalid command_id");
        if let Some(r) = self.receipts.get(id) {
            return Ok(if r.module == m && r.expected_revision == expected {
                DisableResult::Duplicate
            } else {
                DisableResult::Conflict
            });
        }
        if self.modules.get(&m).map_or(0, |g| g.revision) != expected {
            return Ok(DisableResult::Stale);
        }
        // Never evict IDs: a forgotten replay could disable a later local grant.
        anyhow::ensure!(self.receipts.len() < 100_000, "receipt capacity reached");
        self.local_set(m, false)?;
        self.receipts.insert(
            id.to_owned(),
            Receipt {
                module: m,
                expected_revision: expected,
                revision: self.revision,
            },
        );
        Ok(DisableResult::Disabled)
    }
    pub fn wire(&self) -> serde_json::Value {
        let modules = MODULES
            .iter()
            .map(|m| {
                let g = self.modules.get(m).cloned().unwrap_or_default();
                ModuleState {
                    module: *m,
                    available: available(*m),
                    enabled: g.enabled && available(*m),
                    revision: g.revision,
                    authorization_required: !g.enabled,
                }
            })
            .collect();
        crate::outbound::to_value(&ModuleStates {
            schema_version: 1,
            revision: self.revision,
            modules,
        })
    }
}
#[cfg(test)]
thread_local! {
    static TEST_STORE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}
#[cfg(test)]
pub fn with_test_store<T>(state: &State, f: impl FnOnce() -> T) -> T {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("permissions.json");
    std::fs::write(&p, serde_json::to_vec(state).unwrap()).unwrap();
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_STORE.with(|s| *s.borrow_mut() = None);
        }
    }
    TEST_STORE.with(|s| {
        assert!(s.borrow().is_none());
        *s.borrow_mut() = Some(p);
    });
    let _reset = Reset;
    f()
}
fn path() -> PathBuf {
    #[cfg(test)]
    if let Some(p) = TEST_STORE.with(|s| s.borrow().clone()) {
        return p;
    }
    crate::config::config_path().with_file_name("module-permissions.json")
}
pub(super) fn read(p: &Path) -> anyhow::Result<State> {
    match std::fs::read(p) {
        Ok(b) => Ok(serde_json::from_slice(&b)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(State::default()),
        Err(e) => Err(e.into()),
    }
}
/// Reads use the same cross-process lock as writes (including on Windows rename).
pub fn load() -> anyhow::Result<State> {
    load_shared().map(|s| State::clone(&s))
}
/// [`load`] without the copy. An unchanged store returns the same allocation, so
/// `Arc::ptr_eq` is a cheap "nothing changed" (the reverse does not hold).
pub fn load_shared() -> anyhow::Result<Arc<State>> {
    load_shared_at(&SNAPSHOT, &path())
}

/// A file changed this recently is parsed again on every read: two writes within one
/// timestamp tick would otherwise look like one.
const SETTLED_AFTER: Duration = Duration::from_secs(2);
/// The file is parsed at least this often even when its stamp never moves.
const REPARSE_AFTER: Duration = Duration::from_secs(5);

/// What identifies one written version of the store file.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: SystemTime,
    #[cfg(unix)]
    inode: u64,
}
impl Stamp {
    /// `None` when the file is too fresh (or its time too odd) to be told apart by stamp.
    fn settled(meta: &std::fs::Metadata, now: SystemTime) -> Option<Self> {
        let modified = meta.modified().ok()?;
        if now.duration_since(modified).ok()? < SETTLED_AFTER {
            return None;
        }
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Some(Self {
            len: meta.len(),
            modified,
            #[cfg(unix)]
            inode: meta.ino(),
        })
    }
}

/// The last parsed store, plus the lock file handle reads keep open: background loops read
/// the grants many times a second, and each open costs a filesystem (and antivirus) round trip.
pub(super) struct Snapshot {
    path: PathBuf,
    lock: File,
    stamp: Option<Stamp>,
    parsed_at: Instant,
    state: Arc<State>,
}
static SNAPSHOT: Mutex<Option<Snapshot>> = Mutex::new(None);

pub(super) fn load_shared_at(
    snapshot: &Mutex<Option<Snapshot>>,
    p: &Path,
) -> anyhow::Result<Arc<State>> {
    let mut slot = snapshot.lock().unwrap_or_else(|e| e.into_inner());
    // Taken out, so any error below forgets the handle and the state.
    let (lock, known) = match slot.take().filter(|s| s.path == p) {
        Some(s) => (s.lock, Some((s.stamp, s.parsed_at, s.state))),
        None => (open_lock(p)?, None),
    };
    lock.lock()?;
    // Stamped before reading: an edit in between only causes one more parse.
    let stamp = std::fs::metadata(p)
        .ok()
        .and_then(|meta| Stamp::settled(&meta, SystemTime::now()));
    let (parsed_at, state) = match known {
        Some((old, parsed_at, state))
            if stamp.is_some() && old == stamp && parsed_at.elapsed() < REPARSE_AFTER =>
        {
            (parsed_at, state)
        }
        _ => (Instant::now(), Arc::new(read(p)?)),
    };
    lock.unlock()?;
    *slot = Some(Snapshot {
        path: p.to_owned(),
        lock,
        stamp,
        parsed_at,
        state: state.clone(),
    });
    Ok(state)
}
/// Open the store's lock file, creating it and its directory as needed.
fn open_lock(p: &Path) -> anyhow::Result<File> {
    let parent = p
        .parent()
        .ok_or_else(|| anyhow::anyhow!("missing parent"))?;
    std::fs::create_dir_all(parent)?;
    Ok(OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(p.with_extension("lock"))?)
}
pub(super) fn transaction<T>(
    f: impl FnOnce(&mut State) -> anyhow::Result<T>,
    write: bool,
) -> anyhow::Result<(State, T)> {
    transaction_at(&path(), f, write)
}
pub(super) fn transaction_at<T>(
    p: &Path,
    f: impl FnOnce(&mut State) -> anyhow::Result<T>,
    write: bool,
) -> anyhow::Result<(State, T)> {
    let parent = p
        .parent()
        .ok_or_else(|| anyhow::anyhow!("missing parent"))?;
    let lock = open_lock(p)?;
    lock.lock()?;
    let mut state = read(p)?;
    let result = f(&mut state)?;
    if write {
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tmp.as_file()
                .set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        serde_json::to_writer(&mut tmp, &state)?;
        tmp.as_file().sync_all()?;
        tmp.persist(p).map_err(|e| e.error)?;
        #[cfg(unix)]
        std::fs::File::open(parent)?.sync_all()?;
    }
    Ok((state, result))
}
/// Grants are cached briefly for source loops/input latency. Every process
/// refreshes under the cross-process file lock at least every 100ms. Local
/// mutations invalidate immediately. A read error replaces the cache with off.
static CACHE: Mutex<Option<(Instant, Arc<State>)>> = Mutex::new(None);
fn invalidate_cache() {
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}
pub fn available(m: Module) -> bool {
    m != Module::Clipboard || crate::input::clipboard::available()
}
pub(super) fn with_cached<T>(f: impl FnOnce(&State) -> T) -> T {
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache
        .as_ref()
        .is_none_or(|(at, _)| at.elapsed() >= Duration::from_millis(100))
    {
        *cache = Some((Instant::now(), load_shared().unwrap_or_default()));
    }
    f(&cache.as_ref().unwrap().1)
}
pub fn allowed(m: Module) -> bool {
    with_cached(|s| s.enabled(m))
}
pub fn local_set(m: Module, enabled: bool) -> anyhow::Result<State> {
    let result = transaction(|s| s.local_set(m, enabled), true).map(|(s, _)| s);
    invalidate_cache();
    result
}
/// Only remote operation: revoke. Success is returned after durable persistence.
pub fn remote_disable(v: &serde_json::Value) -> serde_json::Value {
    let result = (|| -> anyhow::Result<_> {
        let m = serde_json::from_value(v["module"].clone())?;
        let revision = v["expected_revision"]
            .as_u64()
            .ok_or_else(|| anyhow::anyhow!("expected_revision required"))?;
        let id = v["command_id"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("command_id required"))?;
        transaction(|s| s.disable(m, revision, id), true)
    })();
    invalidate_cache();
    match result {
        Ok((s, r)) => {
            let applied = matches!(r, DisableResult::Disabled | DisableResult::Duplicate);
            crate::outbound::to_value(&ModuleDisableAck {
                command_id: &v["command_id"],
                module: &v["module"],
                ok: applied,
                status: format!("{r:?}").to_lowercase(),
                persisted: applied,
                stopped: false,
                stop_status: "unconfirmed",
                state: s.wire(),
            })
        }
        Err(e) => crate::outbound::to_value(&ModuleDisableFailed {
            command_id: &v["command_id"],
            module: &v["module"],
            ok: false,
            status: "error",
            error: e.to_string(),
        }),
    }
}
