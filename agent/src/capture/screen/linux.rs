//! Linux screen capture, session-aware.
//!
//! - **X11** → the monitor's pixels straight from the X server, with `xcap`
//!   screenshots for displays in an unusual pixel format.
//! - **Wayland (wlroots: Hyprland/sway)** → native **`wlr-screencopy`** via the
//!   in-process `libwayshot` backend: one persistent Wayland connection, no
//!   per-frame process, no portal flash. If that is unavailable at runtime it
//!   falls back to spawning **`grim`** per frame.
//! - **Wayland (GNOME/KDE)** → not supported here (needs the XDG ScreenCast
//!   portal + PipeWire); reported `unsupported` in the capability block.
//!
//! Both Wayland sources follow the *focused* output (re-checked about once a
//! second via `hyprctl`) so multi-monitor setups stream the active screen rather
//! than a wide all-outputs composite.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;
use libwayshot_xcap::{output::OutputInfo, WayshotConnection};
use tokio::sync::mpsc;
use tracing::{info, warn};

use super::source::{
    changed_rows, Next, Picture, PixelOrder, Polled, Rows, ScreenSource, XcapSource,
};
use super::{Capture, CaptureSettings, End};
use crate::capture::geometry::DesktopRect;
use crate::platform::linux::session::{self, SessionKind};

/// Enumerate monitors for the dashboard's monitor picker.
///
/// Only the X11/XWayland path (shared `xcap`) supports explicit monitor
/// selection, so it's the only one that advertises a list. The Wayland native
/// path already follows the *focused* output automatically, so it returns an
/// empty list (the dashboard then hides the picker). Index order matches the
/// `xcap` capture-selection order in [`super`].
pub fn list_monitors() -> Vec<serde_json::Value> {
    match session::detect() {
        SessionKind::X11 => super::list_xcap_monitors(),
        SessionKind::Wayland | SessionKind::Headless => Vec::new(),
    }
}

/// Spawn the capture loop on a dedicated OS thread; the caller owns the `stop`
/// flag. Signature matches the Windows backend.
pub fn start_capture(
    tx: mpsc::Sender<Vec<u8>>,
    stop: Arc<AtomicBool>,
    settings: CaptureSettings,
    generation: crate::permissions::Generation,
) -> anyhow::Result<()> {
    let lease =
        crate::permissions::command_worker(generation, crate::permissions::Module::LiveScreen)?;
    match session::detect() {
        SessionKind::X11 => super::start_monitor_capture(tx, stop, settings, generation),
        SessionKind::Wayland => {
            if !session::is_wlroots() {
                anyhow::bail!(
                    "Wayland screen capture on this compositor needs the XDG ScreenCast \
                     portal + PipeWire (not implemented yet); only wlroots compositors \
                     (Hyprland/sway) are supported"
                );
            }
            // Preserve historical unstamped input when physical Wayland geometry
            // is unavailable; report null metadata rather than infer DPI.
            anyhow::ensure!(
                settings.monitor.is_none(),
                "explicit monitor selection unsupported on Wayland"
            );
            let geometry = crate::capture::geometry::CaptureSession::begin(true);
            std::thread::Builder::new()
                .name("screen-capture-wayland".into())
                .spawn(move || {
                    let _lease = lease;
                    wayland_capture_thread(tx, stop, settings, generation, geometry)
                })
                .map_err(|e| anyhow::anyhow!("failed to spawn wayland capture thread: {e}"))?;
            Ok(())
        }
        SessionKind::Headless => anyhow::bail!("no graphical session available for screen capture"),
    }
}

/// Wayland capture thread body: prefer native `wlr-screencopy` (libwayshot) and
/// fall back to `grim` when it cannot start or keeps failing.
fn wayland_capture_thread(
    tx: mpsc::Sender<Vec<u8>>,
    stop: Arc<AtomicBool>,
    settings: CaptureSettings,
    generation: crate::permissions::Generation,
    geometry: crate::capture::geometry::CaptureSession,
) {
    let capture = Capture {
        tx: &tx,
        stop: &stop,
        settings: &settings,
        generation,
        geometry: &geometry,
    };
    let native = match WayshotSource::new() {
        Ok(mut source) => capture.stream(&mut source, DesktopWatch::new(None)),
        Err(e) => {
            warn!("Native wlr-screencopy unavailable: {e:#}");
            End::SourceFailed
        }
    };
    if native != End::SourceFailed {
        return;
    }
    if !session::command_exists("grim") {
        warn!("Native wlr-screencopy unavailable and `grim` is not installed; screen capture disabled.");
        return;
    }
    info!("Screen capture: falling back to grim.");
    while capture.stream(&mut GrimSource::new(), DesktopWatch::new(None)) == End::SourceFailed {
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Resolve the focused wlroots output name via `hyprctl`, so multi-monitor setups
/// stream the active screen. Returns `None` off Hyprland or on any error (callers
/// then default to the first output / whole compositor).
fn focused_output() -> Option<String> {
    let out = std::process::Command::new("hyprctl")
        .args(["-j", "monitors"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let monitors: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    monitors
        .as_array()?
        .iter()
        .find(|m| m.get("focused").and_then(serde_json::Value::as_bool) == Some(true))
        .and_then(|m| m.get("name").and_then(serde_json::Value::as_str))
        .map(str::to_string)
}

/// Pick the `OutputInfo` matching `focused` (by connector name, e.g. `eDP-1`);
/// fall back to the first available output.
fn pick_output<'a>(outputs: &'a [OutputInfo], focused: Option<&str>) -> Option<&'a OutputInfo> {
    if let Some(name) = focused {
        if let Some(o) = outputs.iter().find(|o| o.name == name) {
            return Some(o);
        }
    }
    outputs.first()
}

/// How often the focused output is looked up (each time spawns `hyprctl`).
const FOCUS_CHECK: Duration = Duration::from_secs(1);

/// Native `wlr-screencopy` capture (libwayshot) of the focused output.
struct WayshotSource {
    connection: WayshotConnection,
    output: OutputInfo,
    focus_checked: Instant,
    /// The last grab failed; a monitor may have been (un)plugged.
    stale_outputs: bool,
    polled: Polled,
}

impl WayshotSource {
    fn new() -> anyhow::Result<Self> {
        let connection = WayshotConnection::new()?;
        let output = pick_output(connection.get_all_outputs(), focused_output().as_deref())
            .cloned()
            .context("no outputs")?;
        info!("Screen capture: wlr-screencopy, output {}", output.name);
        Ok(Self {
            connection,
            output,
            focus_checked: Instant::now(),
            stale_outputs: false,
            polled: Polled::default(),
        })
    }

    /// Follow the focused output; true when that is now another one.
    fn refocus(&mut self) -> anyhow::Result<bool> {
        if self.stale_outputs {
            self.connection.refresh_outputs()?;
            self.stale_outputs = false;
        } else if self.focus_checked.elapsed() < FOCUS_CHECK {
            return Ok(false);
        }
        self.focus_checked = Instant::now();
        let focused = focused_output();
        let output = pick_output(self.connection.get_all_outputs(), focused.as_deref())
            .context("no outputs")?;
        if *output == self.output {
            return Ok(false);
        }
        self.output = output.clone();
        Ok(true)
    }
}

impl ScreenSource for WayshotSource {
    fn next(&mut self, _wait: Duration) -> anyhow::Result<Next<'_>> {
        if self.refocus()? {
            self.forget();
            return Ok(Next::Switched);
        }
        match self
            .connection
            .screenshot_single_output(&self.output, false)
        {
            Ok(image) => Ok(self.polled.next(image.into_rgba8())),
            Err(e) => {
                self.stale_outputs = true;
                Err(e.into())
            }
        }
    }

    /// Wayland does not say where outputs sit in physical pixels.
    fn place(&self) -> (Option<usize>, Option<DesktopRect>) {
        (None, None)
    }

    fn forget(&mut self) {
        self.polled.forget();
    }

    fn min_interval(&self) -> Duration {
        Duration::from_millis(33)
    }
}

/// Fallback: one `grim` process per frame, hence the slower pace.
struct GrimSource {
    output: Option<String>,
    focus_checked: Instant,
    polled: Polled,
}

impl GrimSource {
    fn new() -> Self {
        Self {
            output: focused_output(),
            focus_checked: Instant::now(),
            polled: Polled::default(),
        }
    }
}

impl ScreenSource for GrimSource {
    fn next(&mut self, _wait: Duration) -> anyhow::Result<Next<'_>> {
        if self.focus_checked.elapsed() >= FOCUS_CHECK {
            self.focus_checked = Instant::now();
            let output = focused_output();
            if output != self.output {
                self.output = output;
                self.forget();
                return Ok(Next::Switched);
            }
        }
        let png = grim_capture_png(self.output.as_deref())?;
        Ok(self
            .polled
            .next(image::load_from_memory(&png)?.into_rgba8()))
    }

    fn place(&self) -> (Option<usize>, Option<DesktopRect>) {
        (None, None)
    }

    fn forget(&mut self) {
        self.polled.forget();
    }

    fn min_interval(&self) -> Duration {
        Duration::from_millis(200)
    }
}

/// Capture one frame as PNG bytes via `grim`. `output` selects a single wlroots
/// output; `None` captures the whole compositor.
fn grim_capture_png(output: Option<&str>) -> anyhow::Result<Vec<u8>> {
    let mut cmd = std::process::Command::new("grim");
    if let Some(name) = output {
        cmd.args(["-o", name]);
    }
    // `-t png` is always available; `-` writes to stdout.
    cmd.args(["-t", "png", "-"]);
    let out = cmd
        .output()
        .map_err(|e| anyhow::anyhow!("failed to run grim (is it installed?): {e}"))?;
    if !out.status.success() {
        anyhow::bail!(
            "grim exited with {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    if out.stdout.is_empty() {
        anyhow::bail!("grim produced no image data");
    }
    Ok(out.stdout)
}

pub(super) fn monitor_source(monitor: xcap::Monitor, index: usize) -> X11Source {
    X11Source {
        server: XServer::connect(),
        fallback: XcapSource::new(monitor, index),
        last: None,
        changed: None,
    }
}

/// A connection to the X server, kept for as long as a capture runs.
struct XServer {
    connection: xcb::Connection,
    root: xcb::x::Window,
}

impl XServer {
    fn connect() -> Option<Self> {
        let (connection, screen) = xcb::Connection::connect(None).ok()?;
        let root = connection.get_setup().roots().nth(screen as usize)?.root();
        Some(Self { connection, root })
    }

    /// Where the monitor with this RandR output sits, in raw pixels.
    fn monitor_rect(&self, output: u32) -> Option<DesktopRect> {
        use xcb::Xid;
        let reply = self
            .connection
            .wait_for_reply(self.connection.send_request(&xcb::randr::GetMonitors {
                window: self.root,
                get_active: true,
            }))
            .ok()?;
        let r = reply
            .monitors()
            .find(|r| r.outputs().iter().any(|o| o.resource_id() == output))?;
        let rect = DesktopRect {
            x: r.x().into(),
            y: r.y().into(),
            physical_width: r.width().into(),
            physical_height: r.height().into(),
        };
        rect.valid().then_some(rect)
    }

    /// The pixels at `rect`; `None` when they are not in the usual format.
    fn grab(&self, rect: DesktopRect) -> anyhow::Result<Option<Grab>> {
        let (width, height) = (rect.physical_width, rect.physical_height);
        let image = self
            .connection
            .wait_for_reply(self.connection.send_request(&xcb::x::GetImage {
                format: xcb::x::ImageFormat::ZPixmap,
                drawable: xcb::x::Drawable::Window(self.root),
                x: rect.x as i16,
                y: rect.y as i16,
                width: width as u16,
                height: height as u16,
                plane_mask: u32::MAX,
            }))
            .map_err(|e| anyhow::anyhow!("read the screen: {e}"))?;
        let setup = self.connection.get_setup();
        let bgrx = matches!(image.depth(), 24 | 32)
            && setup.image_byte_order() == xcb::x::ImageOrder::LsbFirst
            && setup
                .pixmap_formats()
                .iter()
                .any(|f| f.depth() == image.depth() && f.bits_per_pixel() == 32);
        let bytes = width as usize * height as usize * 4;
        let grab = Grab {
            image,
            width,
            height,
        };
        Ok((bgrx && grab.image.data().len() >= bytes).then_some(grab))
    }
}

/// One picture as the X server sent it: rows of 4-byte BGRX pixels without padding.
struct Grab {
    image: xcb::x::GetImageReply,
    width: u32,
    height: u32,
}

impl Grab {
    fn pixels(&self) -> &[u8] {
        &self.image.data()[..self.width as usize * self.height as usize * 4]
    }
}

/// One monitor of an X11 desktop, over a single connection and without converting
/// or copying the picture. `xcap` connects several times per screenshot and
/// converts it pixel by pixel.
pub(super) struct X11Source {
    /// `None` when only `xcap` can read this display.
    server: Option<XServer>,
    fallback: XcapSource,
    last: Option<Grab>,
    changed: Option<Rows>,
}

impl ScreenSource for X11Source {
    fn next(&mut self, wait: Duration) -> anyhow::Result<Next<'_>> {
        let Some(server) = &self.server else {
            return self.fallback.next(wait);
        };
        let rect = server
            .monitor_rect(self.fallback.monitor.id()?)
            .context("the display is gone")?;
        let Some(grab) = server.grab(rect)? else {
            info!("Screen capture: unusual X11 pixel format, using xcap.");
            self.server = None;
            return self.fallback.next(wait);
        };
        self.changed = None;
        if let Some(last) = &self.last {
            if (last.width, last.height) == (grab.width, grab.height) {
                self.changed = changed_rows(last.pixels(), grab.pixels(), grab.width as usize * 4);
                if self.changed.is_none() {
                    return Ok(Next::Unchanged);
                }
            }
        }
        let grab = self.last.insert(grab);
        Ok(Next::Changed(Picture {
            pixels: grab.pixels(),
            stride: grab.width as usize * 4,
            width: grab.width,
            height: grab.height,
            order: PixelOrder::Bgra,
            changed: self.changed.as_ref().map(std::slice::from_ref),
        }))
    }

    fn place(&self) -> (Option<usize>, Option<DesktopRect>) {
        let Some(server) = &self.server else {
            return self.fallback.place();
        };
        let output = self.fallback.monitor.id().ok();
        (
            Some(self.fallback.index),
            output.and_then(|output| server.monitor_rect(output)),
        )
    }

    fn forget(&mut self) {
        self.last = None;
        self.fallback.forget();
    }
}

/// The Linux agent never attaches to other desktops: run one plain pass.
pub(super) fn follow_input_desktop(
    _stop: &Arc<AtomicBool>,
    _generation: crate::permissions::Generation,
    _geometry: &crate::capture::geometry::CaptureSession,
    mut pass: impl FnMut(Option<&str>) -> End,
) {
    pass(None);
}

/// No secure desktops on Linux, so the input desktop never changes.
pub(super) struct DesktopWatch<'a>(std::marker::PhantomData<&'a str>);

impl<'a> DesktopWatch<'a> {
    pub(super) fn new(_expected: Option<&'a str>) -> Self {
        Self(std::marker::PhantomData)
    }

    pub(super) fn changed(&mut self) -> bool {
        false
    }
}

/// xcap on Linux exposes DPI-divided geometry; query raw RandR pixels by output ID.
pub(super) fn monitor_rect(m: &xcap::Monitor) -> Option<DesktopRect> {
    XServer::connect()?.monitor_rect(m.id().ok()?)
}
