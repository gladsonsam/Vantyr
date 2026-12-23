//! Windows screen capture: desktop duplication with `xcap` screenshots as the
//! fallback, plus input-desktop following for the SYSTEM capture worker, so the
//! lock/sign-in screen is captured too.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tracing::{debug, info, warn};
use windows::core::PCWSTR;
use windows::Win32::Graphics::Gdi::{
    EnumDisplaySettingsW, GetMonitorInfoW, DEVMODEW, ENUM_CURRENT_SETTINGS, HMONITOR,
    MONITORINFOEXW,
};

use super::duplication::Duplication;
use super::source::{Next, ScreenSource, XcapSource};
use super::{CaptureSettings, End};
use crate::capture::geometry::DesktopRect;

/// Enumerate the connected monitors for the dashboard's monitor picker.
pub fn list_monitors() -> Vec<serde_json::Value> {
    super::list_xcap_monitors()
}

/// Spawn the capture loop on a dedicated OS thread; the caller owns `stop`.
pub fn start_capture(
    tx: mpsc::Sender<Vec<u8>>,
    stop: Arc<AtomicBool>,
    settings: CaptureSettings,
    generation: crate::permissions::Generation,
) -> anyhow::Result<()> {
    super::start_monitor_capture(tx, stop, settings, generation)
}

/// Desktop duplication, falling back to screenshots of the same monitor.
pub(super) struct MonitorSource {
    screenshots: XcapSource,
    duplication: Option<Duplication>,
    /// Openings and duplications that failed since the last good frame.
    failures: u32,
    /// Keep to screenshots until then.
    retry_at: Option<Instant>,
}

/// Failures in a row after which duplication is assumed to be unavailable here.
const MAX_DUPLICATION_FAILURES: u32 = 5;

/// How long to keep to screenshots after so many failures in a row. The first is an
/// ordinary desktop or display mode change; a few more happen while that settles.
const fn duplication_retry_delay(failures: u32) -> Duration {
    match failures {
        0..=1 => Duration::ZERO,
        2..MAX_DUPLICATION_FAILURES => Duration::from_millis(250),
        _ => Duration::from_secs(10),
    }
}

pub(super) fn monitor_source(monitor: xcap::Monitor, index: usize) -> MonitorSource {
    MonitorSource {
        screenshots: XcapSource::new(monitor, index),
        duplication: None,
        failures: 0,
        retry_at: None,
    }
}

impl MonitorSource {
    fn open_duplication(&self) -> anyhow::Result<Duplication> {
        let duplication = Duplication::open(self.screenshots.monitor.id()?)?;
        let expected = self
            .place()
            .1
            .map(|r| (r.physical_width, r.physical_height));
        anyhow::ensure!(
            expected.is_none_or(|size| size == duplication.size()),
            "the duplicated size differs from the display's"
        );
        Ok(duplication)
    }

    fn duplication_failed(&mut self, error: &anyhow::Error) {
        self.duplication = None;
        self.failures = self.failures.saturating_add(1);
        self.retry_at = Some(Instant::now() + duplication_retry_delay(self.failures));
        match self.failures {
            ..MAX_DUPLICATION_FAILURES => info!("Desktop duplication unavailable: {error:#}"),
            MAX_DUPLICATION_FAILURES => {
                warn!("Desktop duplication keeps failing; using screenshots: {error:#}");
            }
            _ => debug!("Desktop duplication still unavailable: {error:#}"),
        }
    }
}

impl ScreenSource for MonitorSource {
    fn next(&mut self, wait: Duration) -> anyhow::Result<Next<'_>> {
        if let Some(duplication) = self.duplication.as_mut() {
            match duplication.wait_for_change(wait) {
                Ok(false) => return Ok(Next::Unchanged),
                Ok(true) => {
                    self.failures = 0;
                    // A later screenshot must not be compared with one from before this.
                    self.screenshots.forget();
                }
                // Desktop or display mode changed: open again next time.
                Err(e) => self.duplication_failed(&e),
            }
            let picture = self.duplication.as_ref().and_then(Duplication::picture);
            return Ok(picture.map_or(Next::Unchanged, Next::Changed));
        }
        if self.retry_at.is_none_or(|at| Instant::now() >= at) {
            match self.open_duplication() {
                Ok(duplication) => {
                    self.duplication = Some(duplication);
                    // Duplication only reports changes from here on, so the first
                    // picture is a screenshot of the desktop as it stands.
                    self.screenshots.forget();
                }
                Err(e) => self.duplication_failed(&e),
            }
        }
        self.screenshots.next(wait)
    }

    fn place(&self) -> (Option<usize>, Option<DesktopRect>) {
        self.screenshots.place()
    }

    fn signals_changes(&self) -> bool {
        self.duplication.is_some()
    }

    fn forget(&mut self) {
        // The next picture is a full screenshot again.
        self.duplication = None;
        self.screenshots.forget();
    }
}

/// SYSTEM capture worker: follow the input desktop. Attaching must happen
/// on a thread that has not yet created any windows (`SetThreadDesktop`
/// rejects a thread that owns UI objects), and xcap builds per-desktop
/// GPU/DXGI state — so each desktop generation runs a *fresh* capture pass
/// that exits when the input desktop switches (lock/unlock/UAC), after
/// which we re-attach and start a new pass.
pub(super) fn follow_input_desktop(
    stop: &Arc<AtomicBool>,
    generation: crate::permissions::Generation,
    geometry: &crate::capture::geometry::CaptureSession,
    mut pass: impl FnMut(Option<&str>) -> End + Send,
) {
    loop {
        if stop.load(Ordering::Relaxed) || !generation.valid() || !geometry.current() {
            info!("Screen capture stopped on demand.");
            break;
        }
        // Every pass owns a fresh OS thread. DXGI/COM or hidden windows created
        // by a previous capturer must not pin the next pass to the old desktop.
        let end = std::thread::scope(|scope| {
            let pass = &mut pass;
            let worker = scope.spawn(move || {
                match crate::capture::secure_desktop::attach_current_thread_to_input_desktop() {
                    Ok(attachment) => {
                        info!("Capture attached to input desktop '{}'.", attachment.name());
                        pass(Some(attachment.name()))
                    }
                    Err(e) => {
                        geometry.invalidate();
                        warn!("Capture: cannot attach to input desktop yet: {e:#}");
                        End::SourceFailed
                    }
                }
            });
            worker.join().unwrap_or_else(|_| {
                geometry.invalidate();
                warn!("Capture desktop pass panicked; retrying.");
                End::SourceFailed
            })
        });
        // After a switch the next desktop is already there. Anything else needs time
        // to pass, unless nobody is watching any more.
        if end != End::DesktopChanged && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

/// How often to look whether another desktop has the input. This bounds how long the
/// picture stands still after a lock or an admin prompt appears.
const DESKTOP_CHECK: Duration = Duration::from_millis(100);

/// Notices when the input desktop switches away from the one a capture pass
/// attached to. Polls the input-desktop name every [`DESKTOP_CHECK`], not every
/// frame.
pub(super) struct DesktopWatch<'a> {
    expected: Option<&'a str>,
    last_check: Instant,
}

impl<'a> DesktopWatch<'a> {
    pub(super) fn new(expected: Option<&'a str>) -> Self {
        Self {
            expected,
            last_check: Instant::now(),
        }
    }

    pub(super) fn changed(&mut self) -> bool {
        let Some(expected) = self.expected else {
            return false;
        };
        if self.last_check.elapsed() >= DESKTOP_CHECK {
            self.last_check = Instant::now();
            if let Some(current) = crate::capture::secure_desktop::input_desktop_name() {
                if current != expected {
                    info!(
                        "Input desktop changed '{expected}' → '{current}'; re-attaching capture."
                    );
                    return true;
                }
            }
        }
        false
    }
}

/// Where the monitor sits, in physical pixels. The same source as `xcap`'s getters,
/// which ask Windows anew for each of the four numbers; this runs twice a frame.
pub(super) fn monitor_rect(m: &xcap::Monitor) -> Option<DesktopRect> {
    // `xcap` reports the handle cut to 32 bits, all that Windows uses of it.
    let handle = HMONITOR(m.id().ok()? as i32 as isize as *mut std::ffi::c_void);
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: both structures are live locals that state their size, and the device
    // name is NUL-terminated within one of them. Display modes fill `Anonymous2`.
    let position = unsafe {
        if !GetMonitorInfoW(handle, (&raw mut info).cast()).as_bool() {
            return None;
        }
        let device = PCWSTR(info.szDevice.as_ptr());
        if !EnumDisplaySettingsW(device, ENUM_CURRENT_SETTINGS, &raw mut mode).as_bool() {
            return None;
        }
        mode.Anonymous1.Anonymous2.dmPosition
    };
    let rect = DesktopRect {
        x: position.x,
        y: position.y,
        physical_width: mode.dmPelsWidth,
        physical_height: mode.dmPelsHeight,
    };
    rect.valid().then_some(rect)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build machines may have no display or no duplication; where there is one,
    /// it has to deliver the monitor's full picture.
    #[test]
    fn duplication_delivers_the_whole_monitor_where_available() {
        let Some(monitor) = xcap::Monitor::all().ok().and_then(|m| m.into_iter().next()) else {
            println!("no monitor");
            return;
        };
        let size = (monitor.width().unwrap(), monitor.height().unwrap());
        let mut source = monitor_source(monitor, 0);
        match source.next(Duration::from_millis(100)) {
            Ok(Next::Changed(picture)) => {
                assert_eq!((picture.width, picture.height), size);
                assert_eq!(picture.packed().len(), (size.0 * size.1 * 4) as usize);
            }
            Ok(_) => panic!("the first picture always counts as a change"),
            Err(e) => println!("no screenshot: {e:#}"),
        }
        let place = source.place().1.expect("a place on the desktop");
        assert_eq!((place.physical_width, place.physical_height), size);
        assert_eq!(place.x, source.screenshots.monitor.x().unwrap());
        assert_eq!(place.y, source.screenshots.monitor.y().unwrap());
        match source.duplication.as_mut() {
            Some(duplication) => {
                let changed = duplication.wait_for_change(Duration::from_millis(500));
                println!("duplicating {size:?}, change within 500 ms: {changed:?}");
                assert_eq!(duplication.size(), size);
                if let Some(picture) = duplication.picture() {
                    assert_eq!(picture.packed().len(), (size.0 * size.1 * 4) as usize);
                }
            }
            None => println!("no desktop duplication here; screenshots are used"),
        }
    }
}
