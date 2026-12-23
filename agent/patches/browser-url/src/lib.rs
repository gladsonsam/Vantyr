//! # browser-url
//!
//! Which browser is focused, and the URL in its address bar. Built on `active-win-pos-rs`
//! for window detection and UI Automation for the address bar.

use active_win_pos_rs::get_active_window;
use serde::{Deserialize, Serialize};

pub mod browser_detection;
pub mod error;
pub mod platform;

pub use error::BrowserInfoError;
#[cfg(target_os = "windows")]
pub use platform::windows::UrlReader;

/// The browser that owns a window.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Browser {
    /// The program's own name, e.g. "Google Chrome".
    pub name: String,
    pub browser_type: BrowserType,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum BrowserType {
    Chrome,
    Firefox,
    Zen,
    Edge,
    Safari,
    Brave,
    Opera,
    Vivaldi,
    Unknown(String),
}

/// The browser owning the focused window, or [`BrowserInfoError::NotABrowser`].
///
/// Reads the program's version resource from disk: remember the answer per window.
pub fn active_browser() -> Result<Browser, BrowserInfoError> {
    let window = get_active_window().map_err(|_| BrowserInfoError::WindowNotFound)?;
    let browser_type = browser_detection::classify_browser(&window)?;
    Ok(Browser {
        name: window.app_name,
        browser_type,
    })
}
