//! The settings window. It exists only while it is open, because WebView2 behind it
//! takes a lot of memory for an agent that is hardly ever looked at.

use tauri::window::Color;
use tauri::{AppHandle, Emitter, Manager, WebviewWindowBuilder};
use tracing::{error, warn};

use super::tray;

/// Its label in `tauri.conf.json`, which describes it.
const LABEL: &str = "main";
/// The page's own background (`ui-src/index.html`), so that opening does not flash white.
const BACKGROUND: Color = Color(0x08, 0x09, 0x0b, 0xff);

/// Tauri would create the window at every start, only for it to be thrown away again.
pub(super) fn create_on_demand(context: &mut tauri::Context) {
    for window in &mut context.config_mut().app.windows {
        window.create = false;
    }
}

/// Open the window, or bring it to the front. Not from an event handler: creating a
/// window there can deadlock on Windows (WebView2). See [`open_in_background`].
pub(super) fn open(app: &AppHandle) {
    let window = app.get_webview_window(LABEL).or_else(|| {
        let config = app
            .config()
            .app
            .windows
            .iter()
            .find(|w| w.label == LABEL)
            .cloned();
        let Some(config) = config else {
            error!("The settings window is missing from tauri.conf.json.");
            return None;
        };
        WebviewWindowBuilder::from_config(app, &config)
            .and_then(|builder| builder.background_color(BACKGROUND).build())
            .inspect_err(|e| warn!("Could not open the settings window: {e}"))
            .ok()
    });
    if let Some(window) = window {
        let _ = window.show();
        let _ = window.set_focus();
        tray::show_window_state(true);
    }
}

pub(super) fn open_in_background(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || open(&app));
}

pub(super) fn close(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(LABEL) {
        let _ = window.emit("lock_ui", ());
        let _ = window.destroy();
    }
}

/// What the tray item and the shortcut do.
pub(super) fn toggle(app: &AppHandle) {
    if is_visible(app) {
        close(app);
    } else {
        open_in_background(app);
    }
}

pub(super) fn is_visible(app: &AppHandle) -> bool {
    app.get_webview_window(LABEL)
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false)
}
