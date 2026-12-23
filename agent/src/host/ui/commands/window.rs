//! Settings window chrome.

use tauri::{AppHandle, Manager};
use tracing::warn;

use crate::host::ui::settings_window;

/// Match the native window chrome (the Windows title bar with the
/// minimize/maximize/close buttons) to the theme the UI renders in. The window
/// is created with the dark theme from `tauri.conf.json` so there is no flash
/// before the UI loads; this keeps the two in step afterwards.
#[tauri::command]
pub fn set_window_theme(app: AppHandle, dark: bool) {
    let theme = if dark {
        tauri::Theme::Dark
    } else {
        tauri::Theme::Light
    };
    if let Some(win) = app.get_webview_window("main") {
        if let Err(e) = win.set_theme(Some(theme)) {
            warn!("Failed to set window theme: {e}");
        }
    }
}
#[tauri::command]
pub fn hide_window(app: AppHandle) {
    settings_window::close(&app);
}
