//! Live screen capture (demand-driven)
//!
//! A [`source::ScreenSource`] supplies desktop pictures, [`encode::FrameEncoder`]
//! turns them into H.264 or JPEG, and [`stream`] sends them. Only changes are sent:
//! an idle desktop costs one small frame per second.
//!
//! The capture loop only runs while the server has active viewers.
//! When the server wants to start streaming it sends JSON such as
//! `{"type":"start_capture","jpeg_quality":40,"interval_ms":200}` (fields optional; defaults apply).
//! over the control WebSocket; when the last viewer disconnects it sends
//! `{"type":"stop_capture"}`.
//!
//! [`start_capture`] spawns the OS thread and returns an [`Arc<AtomicBool>`]
//! stop flag.  Setting that flag to `true` causes the thread to exit cleanly
//! after its current frame.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Condvar, Mutex, PoisonError,
};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TrySendError;
use tracing::{error, info, warn};
use xcap::Monitor;

use self::encode::{FrameEncoder, Tuning};
use self::source::{Next, ScreenSource};
use crate::commands::protocol::StartCapture;

#[cfg(windows)]
mod duplication;
mod encode;
// The backends own monitor geometry, input-desktop following (Windows) and the
// Wayland sources (Linux).
#[cfg(not(windows))]
mod linux;
mod source;
#[cfg(windows)]
mod windows;
#[cfg(not(windows))]
use self::linux as imp;
#[cfg(windows)]
use self::windows as imp;

pub use imp::list_monitors;

// One capture authority per process. The stop flag scopes tuning to its worker;
// an old loop can never consume settings intended for a replacement capture.
struct LiveTuning {
    owner: std::sync::Weak<AtomicBool>,
    generation: crate::permissions::Generation,
    quality: u8,
    interval: u64,
    /// The server needs a frame that stands alone: somebody joined, or missed one.
    keyframe: bool,
}
impl LiveTuning {
    fn update(
        &mut self,
        generation: crate::permissions::Generation,
        stop: Option<&Arc<AtomicBool>>,
        settings: &CaptureSettings,
        keyframe: bool,
        valid: bool,
    ) {
        if valid
            && self.generation == generation
            && stop.is_some_and(|s| {
                !s.load(Ordering::Relaxed) && self.owner.ptr_eq(&Arc::downgrade(s))
            })
        {
            self.quality = settings.jpeg_quality;
            self.interval = settings.interval_ms;
            self.keyframe |= keyframe;
        }
    }
    fn read(&self, stop: &Arc<AtomicBool>, valid: bool) -> Option<(u8, u64)> {
        (valid && !stop.load(Ordering::Relaxed) && self.owner.ptr_eq(&Arc::downgrade(stop)))
            .then_some((self.quality, self.interval))
    }
    fn take_keyframe(&mut self, stop: &Arc<AtomicBool>) -> bool {
        self.owner.ptr_eq(&Arc::downgrade(stop)) && std::mem::take(&mut self.keyframe)
    }
}
static LIVE: Mutex<Option<LiveTuning>> = Mutex::new(None);

pub fn tune(
    req: &StartCapture,
    generation: crate::permissions::Generation,
    stop: Option<&Arc<AtomicBool>>,
) {
    if let Some(live) = LIVE.lock().unwrap().as_mut() {
        live.update(
            generation,
            stop,
            &CaptureSettings::from_request(req),
            req.keyframe,
            generation.valid(),
        );
    }
}
fn tuning(stop: &Arc<AtomicBool>, settings: &CaptureSettings) -> Tuning {
    let (quality, interval_ms) = LIVE
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|live| live.read(stop, live.generation.valid()))
        .unwrap_or((settings.jpeg_quality, settings.interval_ms));
    Tuning {
        quality: quality.clamp(1, 100),
        interval_ms: interval_ms.max(1),
    }
}
fn keyframe_requested(stop: &Arc<AtomicBool>) -> bool {
    LIVE.lock()
        .unwrap()
        .as_mut()
        .is_some_and(|live| live.take_keyframe(stop))
}

/// When the remote mouse or keyboard was last used. A capture that is looking at a
/// still desktop now and then looks again as soon as somebody acts on it.
struct RemoteInput {
    last: Mutex<Option<Instant>>,
    arrived: Condvar,
}
impl RemoteInput {
    const fn new() -> Self {
        Self {
            last: Mutex::new(None),
            arrived: Condvar::new(),
        }
    }
    fn note(&self) {
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
        self.arrived.notify_all();
    }
    /// Sleep until `deadline` or until input arrives; not at all if some just did.
    fn wait_until(&self, deadline: Instant) {
        let last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let left = deadline.saturating_duration_since(Instant::now());
        let quiet = |last: &mut Option<Instant>| last.is_none_or(|at| at.elapsed() >= STILL_AFTER);
        drop(self.arrived.wait_timeout_while(last, left, quiet));
    }
}
static REMOTE_INPUT: RemoteInput = RemoteInput::new();

/// Remote input was just carried out on this desktop.
pub fn note_remote_input() {
    REMOTE_INPUT.note();
}

pub fn start_capture(
    tx: mpsc::Sender<Vec<u8>>,
    stop: Arc<AtomicBool>,
    settings: CaptureSettings,
    generation: crate::permissions::Generation,
) -> anyhow::Result<()> {
    *LIVE.lock().unwrap() = Some(LiveTuning {
        owner: Arc::downgrade(&stop),
        generation,
        quality: settings.jpeg_quality,
        interval: settings.interval_ms,
        keyframe: false,
    });
    imp::start_capture(tx, stop, settings, generation)
}

// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug)]
pub struct CaptureSettings {
    /// H.264 for browsers with WebCodecs; JPEG otherwise.
    pub h264: bool,
    /// The server relays every H.264 frame in order, so frames may build on the
    /// previous one. Older servers forward only the latest: each must stand alone.
    pub delta_frames: bool,
    pub jpeg_quality: u8,
    pub interval_ms: u64,
    /// Which monitor to capture (0-based index into [`list_monitors`] order).
    /// `None` captures the primary monitor.
    pub monitor: Option<usize>,
    /// When true (SYSTEM capture worker on Windows), the capture thread attaches
    /// to whichever desktop currently owns input and re-attaches when it changes
    /// (Default ↔ Winlogon), so the lock/sign-in screen is captured too. Ignored
    /// off Windows and left `false` for the ordinary user-session agent, which
    /// keeps the original single-thread behaviour.
    pub follow_input_desktop: bool,
}

impl Default for CaptureSettings {
    fn default() -> Self {
        Self {
            h264: false,
            delta_frames: false,
            jpeg_quality: 40,
            interval_ms: 200,
            monitor: None,
            follow_input_desktop: false,
        }
    }
}

impl CaptureSettings {
    /// Build [`CaptureSettings`] from a server `start_capture` command. The first
    /// alias present wins even when its value is unusable (then the default applies).
    pub fn from_request(req: &StartCapture) -> Self {
        let jpeg_quality: u8 = req
            .jpeg_quality
            .or(req.jpeg_q)
            .flatten()
            .map_or(40, |u| u as u8)
            .clamp(1, 100);

        let interval_ms: u64 = if let Some(v) = &req.interval_ms {
            if let Some(ms) = v.as_ref().and_then(serde_json::Number::as_u64) {
                ms
            } else if let Some(ms) = v.as_ref().and_then(serde_json::Number::as_f64) {
                ms as u64
            } else {
                200
            }
        } else if let Some(fps) = req.fps {
            if fps.is_finite() && fps > 0.0 {
                (1000.0 / fps).round() as u64
            } else {
                200
            }
        } else {
            200
        }
        .clamp(33, 2000);

        let monitor = req
            .monitor
            .or(req.monitor_index)
            .flatten()
            .map(|u| u as usize);

        Self {
            h264: req.codec.as_deref() == Some("h264"),
            delta_frames: req.delta_frames,
            jpeg_quality,
            interval_ms,
            monitor,
            // Server-driven starts never set this; the SYSTEM capture worker
            // enables it explicitly before calling `start_capture`.
            follow_input_desktop: false,
        }
    }
}

/// Enumerate the connected monitors (via `xcap`) for the dashboard's monitor picker.
///
/// The index in this list is the value [`CaptureSettings::monitor`] expects, so
/// enumeration and capture-selection share one ordering ([`Monitor::all`]).
/// Returns an empty list when monitors can't be enumerated (e.g. no interactive
/// desktop), in which case the dashboard simply hides the picker.
fn list_xcap_monitors() -> Vec<serde_json::Value> {
    let Ok(monitors) = Monitor::all() else {
        return Vec::new();
    };
    monitors
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let rect = imp::monitor_rect(m);
            serde_json::json!({
                "index": i,
                "x": rect.map(|r|r.x),
                "y": rect.map(|r|r.y),
                "physical_width": rect.map(|r|r.physical_width),
                "physical_height": rect.map(|r|r.physical_height),
                "geometry_available": rect.is_some(),
                "name": m.name().unwrap_or_default(),
                "width": m.width().unwrap_or(0),
                "height": m.height().unwrap_or(0),
                "primary": m.is_primary().unwrap_or(false),
            })
        })
        .collect()
}

/// Spawn the capture loop for one `xcap` monitor on a dedicated OS thread.
///
/// Setting `stop` to `true` ends the thread after the current frame; so does
/// closing `tx`.
fn start_monitor_capture(
    tx: mpsc::Sender<Vec<u8>>,
    stop: Arc<AtomicBool>,
    settings: CaptureSettings,
    generation: crate::permissions::Generation,
) -> anyhow::Result<()> {
    let lease =
        crate::permissions::command_worker(generation, crate::permissions::Module::LiveScreen)?;
    let geometry = crate::capture::geometry::CaptureSession::begin(settings.monitor.is_none());
    std::thread::Builder::new()
        .name("screen-capture".into())
        .spawn(move || {
            let _lease = lease;
            let capture = Capture {
                tx: &tx,
                stop: &stop,
                settings: &settings,
                generation,
                geometry: &geometry,
            };
            if !settings.follow_input_desktop {
                // Ordinary path (standalone / user-session agent): no desktop
                // attaching. A display that stops responding is looked up again.
                while capture.monitor_pass(None) == End::SourceFailed {
                    std::thread::sleep(Duration::from_secs(1));
                }
                return;
            }

            // SYSTEM capture worker: follow the input desktop (Windows only; the
            // other backends run one plain pass).
            imp::follow_input_desktop(&stop, generation, &geometry, |desktop| {
                capture.monitor_pass(desktop)
            });
        })
        .map_err(|e| anyhow::anyhow!("Failed to spawn capture thread: {e}"))?;

    Ok(())
}

/// Why [`Capture::stream`] returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    /// Stopped, revoked, replaced, or nobody is listening any more.
    Stopped,
    /// Another desktop owns input now (Windows lock screen, UAC).
    DesktopChanged,
    /// The source kept failing; another one, or a fresh start, may work.
    SourceFailed,
}

/// Send something at least this often, so viewers can tell a quiet desktop from
/// a dead connection.
const HEARTBEAT: Duration = Duration::from_secs(1);
/// How long a source may wait for a change before the loop looks at its flags.
const CHANGE_WAIT: Duration = Duration::from_millis(100);
/// A desktop that has been still this long is looked at less often, unless its
/// source signals changes or remote input is likely to change it.
const STILL_AFTER: Duration = Duration::from_millis(300);
const STILL_INTERVAL: Duration = Duration::from_millis(100);
/// How often to look for room in a full queue.
const QUEUE_CHECK: Duration = Duration::from_millis(5);
/// Failures in a row before giving up on a source.
const MAX_SOURCE_ERRORS: u32 = 5;

/// One running capture: where frames go and what may still end it.
struct Capture<'a> {
    tx: &'a mpsc::Sender<Vec<u8>>,
    stop: &'a Arc<AtomicBool>,
    settings: &'a CaptureSettings,
    generation: crate::permissions::Generation,
    geometry: &'a crate::capture::geometry::CaptureSession,
}

impl Capture<'_> {
    /// Resolve the selected monitor and stream it until something ends the pass.
    fn monitor_pass(&self, watch_desktop: Option<&str>) -> End {
        self.geometry.invalidate();
        #[cfg(windows)]
        self.geometry.bind_input_desktop(watch_desktop);
        let monitors = Monitor::all().unwrap_or_default();
        if self.settings.monitor.is_some_and(|i| i >= monitors.len()) {
            warn!("Selected monitor is unavailable; refusing primary fallback.");
            return End::Stopped;
        }
        // The explicit selection, else the primary monitor, else the first one.
        let index = self.settings.monitor.unwrap_or_else(|| {
            monitors
                .iter()
                .position(|m| m.is_primary().unwrap_or(false))
                .unwrap_or(0)
        });
        let Some(monitor) = monitors.into_iter().nth(index) else {
            // While following the input desktop this is transient (mid-switch);
            // the caller re-attaches rather than spinning here.
            if watch_desktop.is_none() {
                error!("Screen capture: no monitor found.");
            }
            return End::Stopped;
        };
        info!(
            "Screen capture: monitor {index}, {}×{}",
            monitor.width().unwrap_or(0),
            monitor.height().unwrap_or(0),
        );
        let mut source = imp::monitor_source(monitor, index);
        self.stream(&mut source, imp::DesktopWatch::new(watch_desktop))
    }

    /// Capture, encode and send until told to stop, the desktop changes, or the
    /// source fails for good.
    fn stream(
        &self,
        source: &mut impl ScreenSource,
        mut desktop_watch: imp::DesktopWatch<'_>,
    ) -> End {
        let mut encoder = FrameEncoder::new(self.settings.h264);
        let started = Instant::now();
        let mut errors = 0;
        // A picture is loaded; its newest version has not been sent yet.
        let (mut loaded, mut unsent) = (false, false);
        let mut keyframe = false;
        let mut sequence = 0u64;
        let mut last_sent = started;
        let mut last_change = started;
        let mut looked = started;
        let mut next_look = started;

        loop {
            std::thread::sleep(next_look.saturating_duration_since(Instant::now()));
            if !source.signals_changes() && last_change.elapsed() >= STILL_AFTER {
                REMOTE_INPUT.wait_until(looked + STILL_INTERVAL);
            }
            let tuning = tuning(self.stop, self.settings);
            let interval = Duration::from_millis(tuning.interval_ms).max(source.min_interval());
            looked = Instant::now();
            next_look = looked + interval;

            if self.stop.load(Ordering::Relaxed)
                || !self.generation.valid()
                || !self.geometry.current()
                || self.tx.is_closed()
            {
                info!("Screen capture stopped on demand.");
                return End::Stopped;
            }
            // Detect a desktop switch (Default ↔ Winlogon) so the caller re-attaches.
            if desktop_watch.changed() {
                self.geometry.invalidate();
                return End::DesktopChanged;
            }

            // The connection is busy. A picture taken now would be out of date by the
            // time there is room for it, so leave the desktop alone until then.
            if self.tx.capacity() == 0 {
                next_look = looked + QUEUE_CHECK;
                continue;
            }

            // A frame that is due already does not wait for the desktop to change.
            keyframe |= keyframe_requested(self.stop);
            let due = unsent || (loaded && keyframe);
            let wait = if due { Duration::ZERO } else { CHANGE_WAIT };
            let place = source.place();
            match source.next(wait) {
                Ok(Next::Changed(picture)) => {
                    encoder.load(picture);
                    last_change = Instant::now();
                    errors = 0;
                    (loaded, unsent) = (true, true);
                }
                Ok(Next::Unchanged) => errors = 0,
                Ok(Next::Switched) => {
                    self.geometry.invalidate();
                    (loaded, unsent) = (false, false);
                    continue;
                }
                Err(e) => {
                    self.geometry.invalidate();
                    errors += 1;
                    warn!("Screen capture failed (x{errors}): {e:#}");
                    if errors >= MAX_SOURCE_ERRORS {
                        return End::SourceFailed;
                    }
                    next_look = Instant::now() + interval.max(Duration::from_millis(200));
                    continue;
                }
            }
            // The layout changed while the picture was taken: positions in it are
            // not to be trusted, so take another one.
            if place != source.place() {
                self.geometry.invalidate();
                (loaded, unsent) = (false, false);
                source.forget();
                continue;
            }

            keyframe |= keyframe_requested(self.stop);
            if !loaded || !(unsent || keyframe || last_sent.elapsed() >= HEARTBEAT) {
                continue;
            }
            // Reserve room first. Video frames build on each other, so one must
            // never be encoded and then dropped; the picture waits instead and is
            // replaced by a newer one if the connection stays busy.
            let permit = match self.tx.try_reserve() {
                Ok(permit) => permit,
                Err(TrySendError::Full(())) => {
                    unsent = true;
                    continue;
                }
                Err(TrySendError::Closed(())) => return End::Stopped,
            };
            let frame = match encoder.encode(tuning, keyframe || !self.settings.delta_frames) {
                Ok(frame) => frame,
                Err(e) => {
                    self.geometry.invalidate();
                    errors += 1;
                    warn!("Screen encoding failed (x{errors}): {e:#}");
                    if errors >= MAX_SOURCE_ERRORS {
                        return End::SourceFailed;
                    }
                    continue;
                }
            };
            keyframe = false;
            unsent = false;
            last_sent = Instant::now();
            sequence += 1;
            let (monitor, rect) = place;
            let packet = if self.settings.h264 {
                let timing = crate::capture::geometry::VideoTiming {
                    keyframe: frame.keyframe,
                    sequence,
                    timestamp_us: started.elapsed().as_micros() as u64,
                };
                self.geometry.video_frame(
                    monitor,
                    rect,
                    frame.width,
                    frame.height,
                    timing,
                    frame.data,
                )
            } else {
                self.geometry
                    .frame(monitor, rect, frame.width, frame.height, frame.data)
            };
            // Refused when another capture has taken over.
            let Some(packet) = packet else {
                return End::Stopped;
            };
            permit.send(crate::permissions::tag_binary(
                packet,
                Some(self.generation),
            ));
        }
    }
}

#[cfg(test)]
mod live_tuning_tests {
    use super::*;

    #[test]
    fn remote_input_ends_the_pause_of_a_still_desktop() {
        const FAR: Duration = Duration::from_secs(30);
        let input = RemoteInput::new();
        let started = Instant::now();
        input.wait_until(started + Duration::from_millis(20));
        assert!(started.elapsed() >= Duration::from_millis(20));
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(20));
                input.note();
            });
            input.wait_until(started + FAR);
        });
        // The desktop is likely to change just after input, so no pause either.
        input.wait_until(started + FAR);
        assert!(started.elapsed() < FAR);
    }

    #[test]
    fn owner_generation_and_revocation_guard_updates_and_reads() {
        let generation = crate::permissions::Generation {
            module: crate::permissions::Module::LiveScreen,
            revision: 7,
        };
        let owner = Arc::new(AtomicBool::new(false));
        let replacement = Arc::new(AtomicBool::new(false));
        let mut live = LiveTuning {
            owner: Arc::downgrade(&owner),
            generation,
            quality: 40,
            interval: 200,
            keyframe: false,
        };
        let settings = CaptureSettings {
            jpeg_quality: 70,
            interval_ms: 50,
            ..Default::default()
        };
        for (epoch, stop, valid) in [
            (generation, Some(&replacement), true),
            (
                crate::permissions::Generation {
                    revision: 8,
                    ..generation
                },
                Some(&owner),
                true,
            ),
            (generation, Some(&owner), false),
            (generation, None, true),
        ] {
            live.update(epoch, stop, &settings, true, valid);
            assert!(!live.keyframe);
            assert_eq!(live.read(&owner, true), Some((40, 200)));
        }
        live.update(generation, Some(&owner), &settings, true, true);
        assert!(!live.take_keyframe(&replacement));
        live.update(generation, Some(&owner), &settings, false, true);
        assert!(
            live.take_keyframe(&owner),
            "a later retune keeps the request"
        );
        assert!(!live.take_keyframe(&owner), "a request is answered once");
        assert_eq!(live.read(&owner, true), Some((70, 50)));
        assert_eq!(live.read(&replacement, true), None);
        assert_eq!(live.read(&owner, false), None);
        owner.store(true, Ordering::Relaxed);
        live.update(
            generation,
            Some(&owner),
            &CaptureSettings::default(),
            false,
            true,
        );
        assert_eq!((live.quality, live.interval), (70, 50));
        assert_eq!(live.read(&owner, true), None);
        let mut replacement_live = LiveTuning {
            owner: Arc::downgrade(&replacement),
            generation,
            quality: 30,
            interval: 100,
            keyframe: false,
        };
        replacement_live.update(generation, Some(&owner), &settings, false, true);
        assert_eq!(replacement_live.read(&owner, true), None);
        assert_eq!(replacement_live.read(&replacement, true), Some((30, 100)));
    }
}
