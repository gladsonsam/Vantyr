//! Durable on-disk spool for screen-history ("Recall") keyframes.
//!
//! Keyframes used to go straight from the capture thread onto the session's
//! outbound channel with a `try_send`, which meant every frame captured while the
//! agent was disconnected — reconnect backoff, laptop asleep, server restart,
//! VPN drop — was silently discarded. A Recall timeline with unexplained holes in
//! it is worse than no timeline, so capture now always lands here first.
//!
//! The spool is the single hand-off point between capture and the session:
//!
//! * capture thread → [`Spool::push`] (durable, survives agent restarts)
//! * session → [`Spool::pending`] → send → server ack → [`Spool::remove`]
//!
//! Frames are only removed once the server has acknowledged persisting them, so
//! an interrupted session re-sends whatever was in flight. The server dedupes on
//! the `uid` written here, which makes that retry idempotent.
//!
//! Disk use is bounded by `max_bytes`: when the spool is over budget the *oldest*
//! frames are evicted first, degrading to "we kept the most recent N hours" rather
//! than filling the user's disk.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{bail, Context as _, Result};
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

use crate::capture::history::HistoryFrame;
use crate::capture::recall_context::ContextExt;

/// Magic + version prefix so a truncated or foreign file is rejected cheaply.
const MAGIC: &[u8; 4] = b"VRF1";
/// Spool file extension.
const EXT: &str = "vrf";
/// Default disk budget for spooled keyframes (bytes).
pub const DEFAULT_MAX_BYTES: u64 = 512 * 1024 * 1024;
/// How long a listing of the spool directory is relied on.
const RELIST_AFTER: Duration = Duration::from_secs(10 * 60);

/// Metadata header stored alongside the JPEG bytes in each spool file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameHeader {
    #[serde(default)]
    pub generation: Option<crate::permissions::Generation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_duration_ms: Option<u32>,
    #[serde(
        default,
        deserialize_with = "crate::capture::recall_context::deserialize_context",
        skip_serializing_if = "Option::is_none"
    )]
    pub context: Option<crate::capture::recall_context::Context>,
    #[serde(default)]
    pub context_generations: crate::capture::recall_context::Generations,
    /// Client-generated id. Echoed by the server in its ack and used as the
    /// server-side dedup key, so a re-sent frame can never double-insert.
    pub uid: String,
    /// RFC3339 UTC. Kept as a string because it is forwarded to the server
    /// verbatim, and because the agent's `chrono` is built without `serde`.
    pub captured_at: String,
    /// Epoch-ms copy of `captured_at`, used for spool ordering without reparsing.
    pub captured_ms: i64,
    pub monitor: usize,
    pub w: u32,
    pub h: u32,
    /// u64 aHash as a decimal string (JSON numbers lose precision past 2^53).
    pub phash: String,
    pub ocr_text: Option<String>,
    /// Per-word OCR boxes (normalized 0..1). Defaulted so spool files written by an
    /// older agent still load after an upgrade instead of being discarded.
    #[serde(default)]
    pub ocr_words: Vec<crate::capture::history::OcrWord>,
}

/// A spool entry read back off disk, ready to ship.
#[derive(Debug, Clone)]
pub struct SpooledFrame {
    pub header: FrameHeader,
    pub jpeg: Vec<u8>,
}

/// What is in the spool directory: file name to size. Names are zero-padded epoch-ms,
/// so their order is chronological.
#[derive(Debug)]
struct Index {
    files: BTreeMap<String, u64>,
    bytes: u64,
    listed_at: Instant,
}

impl Index {
    fn add(&mut self, name: String, len: u64) {
        self.bytes += len;
        if let Some(replaced) = self.files.insert(name, len) {
            self.bytes -= replaced;
        }
    }

    fn remove(&mut self, name: &str) {
        if let Some(len) = self.files.remove(name) {
            self.bytes -= len;
        }
    }
}

/// A bounded, durable FIFO of keyframes awaiting server acknowledgement.
///
/// Captures, uploads and acks work from a listing kept in memory, shared by clones. It
/// is renewed now and then to adopt frames another user's agent left in the directory.
#[derive(Debug, Clone)]
pub struct Spool {
    dir: PathBuf,
    max_bytes: u64,
    index: Arc<Mutex<Index>>,
}

impl Spool {
    /// Open (creating if needed) the spool directory.
    pub fn new(dir: PathBuf, max_bytes: u64) -> Result<Self> {
        fs::create_dir_all(&dir)
            .with_context(|| format!("creating screen spool dir {}", dir.display()))?;
        let index = Arc::new(Mutex::new(list(&dir)?));
        Ok(Self {
            dir,
            max_bytes,
            index,
        })
    }

    fn index(&self) -> MutexGuard<'_, Index> {
        self.index.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Append a captured keyframe. Returns the assigned `uid`.
    ///
    /// The write is atomic (temp file + rename) so a crash mid-write can never
    /// leave a half-frame that later fails to parse. Enforcing the disk budget
    /// afterwards means a single oversized frame is accepted and then trimmed,
    /// rather than being rejected outright.
    pub fn push(&self, frame: &HistoryFrame) -> Result<String> {
        let state = if frame.context.is_some() || frame.generation.is_some() {
            crate::permissions::load().unwrap_or_default()
        } else {
            crate::permissions::State::default()
        };
        self.push_in(frame, &state)
    }

    fn push_in(&self, frame: &HistoryFrame, state: &crate::permissions::State) -> Result<String> {
        if let Some(g) = frame.generation {
            anyhow::ensure!(
                g.module == crate::permissions::Module::Recall && g.matches(state),
                "Recall generation revoked before spool write"
            );
        }
        let uid = uuid::Uuid::new_v4().to_string();
        let captured_ms = frame.captured_at.timestamp_millis();
        let mut header = FrameHeader {
            generation: frame.generation,
            capture_duration_ms: frame.capture_duration_ms,
            context: frame.context.clone(),
            context_generations: frame.context_generations,
            uid: uid.clone(),
            captured_at: frame.captured_at.to_rfc3339(),
            captured_ms,
            monitor: frame.monitor,
            w: frame.width,
            h: frame.height,
            phash: frame.phash.to_string(),
            ocr_text: frame.ocr_text.clone(),
            ocr_words: frame.ocr_words.clone(),
        };
        if let Some(c) = header.context.as_mut() {
            c.sanitize_in(state, header.context_generations);
        }
        let header_bytes = serde_json::to_vec(&header)?;

        // Filename sorts chronologically: capture order is replay order, and the
        // uid suffix keeps two frames in the same millisecond from colliding.
        let name = format!("{:013}-{uid}.{EXT}", captured_ms.max(0));
        let final_path = self.dir.join(&name);
        let tmp_path = self.dir.join(format!("{name}.tmp"));

        {
            let mut f = fs::File::create(&tmp_path)
                .with_context(|| format!("creating {}", tmp_path.display()))?;
            f.write_all(MAGIC)?;
            f.write_all(&(header_bytes.len() as u32).to_le_bytes())?;
            f.write_all(&header_bytes)?;
            f.write_all(&frame.jpeg)?;
            f.flush()?;
        }
        fs::rename(&tmp_path, &final_path).with_context(|| {
            format!(
                "renaming {} -> {}",
                tmp_path.display(),
                final_path.display()
            )
        })?;

        let len = MAGIC.len() + 4 + header_bytes.len() + frame.jpeg.len();
        self.index().add(name, len as u64);
        self.enforce_budget();
        Ok(uid)
    }

    /// Oldest-first paths of frames awaiting acknowledgement, capped at `limit`.
    pub fn pending(&self, limit: usize) -> Vec<PathBuf> {
        let mut index = self.index();
        if index.listed_at.elapsed() >= RELIST_AFTER {
            match list(&self.dir) {
                Ok(renewed) => *index = renewed,
                Err(e) => {
                    warn!("{e:#}");
                    index.listed_at = Instant::now();
                }
            }
        }
        index
            .files
            .keys()
            .take(limit)
            .map(|name| self.dir.join(name))
            .collect()
    }

    /// Number of frames currently spooled.
    ///
    /// Only the spool tests need the exact count — production code drains via
    /// [`Self::pending`] — so this is test-only rather than dead in every build.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.index().files.len()
    }

    /// Read one spool file back into a sendable frame.
    pub fn load(path: &Path) -> Result<SpooledFrame> {
        let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        if bytes.len() < MAGIC.len() + 4 || &bytes[..4] != MAGIC {
            bail!("not a spool frame (bad magic): {}", path.display());
        }
        let hlen = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
        let hstart = MAGIC.len() + 4;
        let hend = hstart
            .checked_add(hlen)
            .filter(|e| *e <= bytes.len())
            .with_context(|| format!("truncated spool frame: {}", path.display()))?;
        let header: FrameHeader = serde_json::from_slice(&bytes[hstart..hend])
            .with_context(|| format!("bad spool header: {}", path.display()))?;
        Ok(SpooledFrame {
            header,
            jpeg: bytes[hend..].to_vec(),
        })
    }

    /// Drop an acknowledged frame. Missing files are not an error — a duplicate
    /// ack (or a concurrent eviction) is a benign race, not a failure.
    pub fn remove(&self, path: &Path) {
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            self.index().remove(name);
        }
        if let Err(e) = fs::remove_file(path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                warn!("Screen spool: failed to remove {}: {e}", path.display());
            }
        }
    }

    /// Evict oldest frames until the spool fits its disk budget.
    fn enforce_budget(&self) {
        let mut evicted = 0u32;
        loop {
            let oldest = {
                let index = self.index();
                if index.bytes <= self.max_bytes {
                    break;
                }
                index.files.keys().next().map(|name| self.dir.join(name))
            };
            let Some(oldest) = oldest else { break };
            self.remove(&oldest);
            evicted += 1;
        }
        if evicted > 0 {
            debug!("Screen spool over budget: evicted {evicted} oldest keyframe(s).");
        }
    }
}

/// The spool files in `dir` with their sizes, skipping temp/foreign files.
fn list(dir: &Path) -> Result<Index> {
    let mut index = Index {
        files: BTreeMap::new(),
        bytes: 0,
        listed_at: Instant::now(),
    };
    for entry in fs::read_dir(dir)
        .with_context(|| format!("listing screen spool dir {}", dir.display()))?
        .flatten()
    {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if Path::new(&name).extension().and_then(|s| s.to_str()) != Some(EXT) {
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            index.add(name, meta.len());
        }
    }
    Ok(index)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(ms: i64) -> HistoryFrame {
        HistoryFrame {
            generation: None,
            capture_duration_ms: None,
            context: None,
            context_generations: Default::default(),
            captured_at: chrono::DateTime::from_timestamp_millis(ms).unwrap(),
            monitor: 0,
            width: 4,
            height: 3,
            jpeg: vec![7u8; 128],
            phash: u64::MAX,
            ocr_text: Some("hello".into()),
            ocr_words: vec![crate::capture::history::OcrWord {
                t: "hello".into(),
                x: 0.1,
                y: 0.2,
                w: 0.3,
                h: 0.05,
            }],
        }
    }

    #[test]
    fn old_and_future_context_spools_keep_identity_and_pixels() {
        let dir = tempfile::tempdir().unwrap();
        let spool = Spool::new(dir.path().to_owned(), DEFAULT_MAX_BYTES).unwrap();
        let uid = spool.push(&frame(1234)).unwrap();
        let path = spool.pending(1).remove(0);
        let bytes = fs::read(&path).unwrap();
        let n = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        let mut header: serde_json::Value = serde_json::from_slice(&bytes[8..8 + n]).unwrap();
        for field in ["context", "context_generations", "capture_duration_ms"] {
            header.as_object_mut().unwrap().remove(field);
        }
        for future in [false, true] {
            if future {
                header["context"] = serde_json::json!({"version":99});
            }
            let h = serde_json::to_vec(&header).unwrap();
            let mut old = MAGIC.to_vec();
            old.extend_from_slice(&(h.len() as u32).to_le_bytes());
            old.extend(h);
            old.extend_from_slice(&bytes[8 + n..]);
            fs::write(&path, old).unwrap();
            let loaded = Spool::load(&path).unwrap();
            assert!(loaded.header.context.is_none());
            assert_eq!(loaded.header.uid, uid);
            assert_eq!(loaded.header.captured_ms, 1234);
            assert_eq!(loaded.jpeg, vec![7u8; 128]);
        }
    }
    #[test]
    fn delayed_spool_retains_original_fences_and_redacts_without_resampling() {
        use crate::{
            capture::recall_context::{Context, Generations, Snapshot, Source, Status},
            permissions::{Generation, Module, State},
        };
        let mut s = State::default();
        s.local_set(Module::Recall, true).unwrap();
        s.local_set(Module::WindowActivity, true).unwrap();
        let g = Generations::from_state(&s);
        let sample = Snapshot {
            identity: "original".into(),
            app: "editor".into(),
            title: "capture title".into(),
            source: Source::Hyprland,
            title_truncated: false,
        };
        let mut f = frame(5678);
        f.generation = Generation::from_state(&s, Module::Recall);
        f.context_generations = g;
        f.context = Some(Context::around(
            Ok(sample.clone()),
            Ok(sample),
            std::time::Duration::ZERO,
            g,
        ));
        let dir = tempfile::tempdir().unwrap();
        let spool = Spool::new(dir.path().to_owned(), DEFAULT_MAX_BYTES).unwrap();
        let uid = spool.push_in(&f, &s).unwrap();
        let path = spool.pending(1).remove(0);
        let mut loaded = Spool::load(&path).unwrap();
        assert_eq!(
            loaded
                .header
                .context
                .as_ref()
                .unwrap()
                .window
                .title
                .as_deref(),
            Some("capture title")
        );
        s.local_set(Module::WindowActivity, false).unwrap();
        s.local_set(Module::WindowActivity, true).unwrap();
        loaded
            .header
            .context
            .as_mut()
            .unwrap()
            .sanitize_in(&s, loaded.header.context_generations);
        assert_eq!(
            loaded.header.context.as_ref().unwrap().window.status,
            Status::NotCollected
        );
        assert_eq!(loaded.header.uid, uid);
        assert_eq!(loaded.header.captured_ms, 5678);
        assert_eq!(
            loaded.header.context_generations.window_generation,
            g.window_generation
        );
        s.local_set(Module::Recall, false).unwrap();
        assert!(spool.push_in(&f, &s).is_err());
        assert_eq!(spool.len(), 1);
    }
    #[test]
    fn round_trips_a_frame() {
        let dir = tempdir();
        let spool = Spool::new(dir.clone(), DEFAULT_MAX_BYTES).unwrap();
        let uid = spool.push(&frame(1_700_000_000_000)).unwrap();

        let pending = spool.pending(10);
        assert_eq!(pending.len(), 1);
        let loaded = Spool::load(&pending[0]).unwrap();
        assert_eq!(loaded.header.uid, uid);
        // u64 phash must survive the string round-trip without precision loss.
        assert_eq!(loaded.header.phash, u64::MAX.to_string());
        assert_eq!(loaded.header.ocr_text.as_deref(), Some("hello"));
        // Word geometry must survive the spool, or replayed frames lose selectable text.
        assert_eq!(loaded.header.ocr_words.len(), 1);
        assert_eq!(loaded.header.ocr_words[0].t, "hello");
        assert!((loaded.header.ocr_words[0].x - 0.1).abs() < 1e-6);
        assert_eq!(loaded.jpeg, vec![7u8; 128]);

        spool.remove(&pending[0]);
        assert_eq!(spool.len(), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_is_oldest_first() {
        let dir = tempdir();
        let spool = Spool::new(dir.clone(), DEFAULT_MAX_BYTES).unwrap();
        // Push out of chronological order; ordering must come from captured_at.
        spool.push(&frame(1_700_000_002_000)).unwrap();
        spool.push(&frame(1_700_000_000_000)).unwrap();
        spool.push(&frame(1_700_000_001_000)).unwrap();

        let stamps: Vec<i64> = spool
            .pending(10)
            .iter()
            .map(|p| Spool::load(p).unwrap().header.captured_ms)
            .collect();
        assert_eq!(
            stamps,
            vec![1_700_000_000_000, 1_700_000_001_000, 1_700_000_002_000]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn evicts_oldest_when_over_budget() {
        let dir = tempdir();
        // Budget fits roughly two frames (~128B payload + header each).
        let spool = Spool::new(dir.clone(), 600).unwrap();
        for i in 0..6 {
            spool.push(&frame(1_700_000_000_000 + i * 1000)).unwrap();
        }
        let remaining: Vec<i64> = spool
            .pending(10)
            .iter()
            .map(|p| Spool::load(p).unwrap().header.captured_ms)
            .collect();
        assert!(!remaining.is_empty(), "budget must not empty the spool");
        assert!(
            remaining.len() < 6,
            "oldest frames should have been evicted"
        );
        // Whatever survived must be the newest frames, still in order.
        let mut sorted = remaining.clone();
        sorted.sort_unstable();
        assert_eq!(remaining, sorted);
        assert_eq!(*remaining.last().unwrap(), 1_700_000_005_000);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_reopened_spool_knows_what_is_on_disk_and_its_size() {
        let dir = tempfile::tempdir().unwrap();
        let open = || Spool::new(dir.path().to_owned(), DEFAULT_MAX_BYTES).unwrap();
        let spool = open();
        for ms in [3_000, 1_000, 2_000] {
            spool.push(&frame(ms)).unwrap();
        }
        fs::write(dir.path().join("half.vrf.tmp"), b"x").unwrap();

        let reopened = open();
        assert_eq!(reopened.pending(10), spool.pending(10));
        assert_eq!(reopened.pending(2).len(), 2);
        assert_eq!(reopened.index().bytes, spool.index().bytes);

        // A frame another process left behind turns up with the next listing.
        let other = dir.path().join("0000000000500-other.vrf");
        fs::copy(spool.pending(1).remove(0), &other).unwrap();
        assert_eq!(spool.len(), 3);
        if let Some(long_ago) = Instant::now().checked_sub(RELIST_AFTER) {
            spool.index().listed_at = long_ago;
            assert_eq!(spool.pending(1), std::slice::from_ref(&other));
        }
        spool.remove(&other);

        // A clone removes from the same spool; an unknown or repeated file is harmless.
        let first = spool.pending(1).remove(0);
        spool.clone().remove(&first);
        spool.remove(&first);
        assert_eq!(spool.len(), 2);
        assert!(!first.exists());
        for path in spool.pending(10) {
            spool.remove(&path);
        }
        assert_eq!(spool.index().bytes, 0);
    }

    #[test]
    fn rejects_a_corrupt_file() {
        let dir = tempdir();
        let spool = Spool::new(dir.clone(), DEFAULT_MAX_BYTES).unwrap();
        spool.push(&frame(1_700_000_000_000)).unwrap();
        let path = spool.pending(1).remove(0);
        fs::write(&path, b"JUNKjunkjunk").unwrap();
        assert!(Spool::load(&path).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    fn tempdir() -> PathBuf {
        let p = std::env::temp_dir().join(format!("vantyr-spool-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&p).unwrap();
        p
    }
}
