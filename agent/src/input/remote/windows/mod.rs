//! Windows remote input: physical cursor placement, the keyboard, blocking local
//! input and toast notifications.

use anyhow::{Context, Result};
use enigo::{Coordinate, Enigo, Mouse};
use tracing::warn;

mod keyboard;
mod toast;

pub(super) use keyboard::Keyboard;

const MAX_NOTIFY_TITLE_CHARS: usize = 64;
const MAX_NOTIFY_MESSAGE_CHARS: usize = 256;

/// Place the cursor in physical pixels, bypassing per-monitor DPI scaling.
pub(super) fn move_absolute(enigo: &mut Enigo, x: i32, y: i32) -> Result<()> {
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::SetPhysicalCursorPos(x, y)
            .context("physical cursor movement failed")?;
    }
    // Placing the cursor is not input to Windows. A move by nothing is: it wakes
    // a sleeping display and tells the window underneath.
    enigo
        .move_mouse(0, 0, Coordinate::Rel)
        .context("mouse movement failed")
}

pub(super) fn type_text(_enigo: &mut Enigo, text: &str) -> Result<()> {
    keyboard::type_text(text)
}

/// Ignore the device's own mouse and keyboard, or stop doing so. Windows ends it
/// by itself when this thread ends or somebody there presses Ctrl+Alt+Del.
pub(super) fn block_local_input(block: bool) -> Result<()> {
    unsafe { windows::Win32::UI::Input::KeyboardAndMouse::BlockInput(block) }
        .context("BlockInput failed")
}

/// Show the server's `Notify` message as a toast.
pub(super) fn notify(title: &str, message: &str) {
    let title = title.trim();
    let message = message.trim();
    if title.is_empty() && message.is_empty() {
        return;
    }
    if title.chars().count() > MAX_NOTIFY_TITLE_CHARS
        || message.chars().count() > MAX_NOTIFY_MESSAGE_CHARS
    {
        warn!("Ignoring Notify: title/message too large");
        return;
    }
    let mut t = toast::Toast::new(toast::Toast::POWERSHELL_APP_ID);
    t = t.title(if title.is_empty() { "Vantyr" } else { title });
    if !message.is_empty() {
        t = t.text1(message);
    }
    let _ = t.show();
}
