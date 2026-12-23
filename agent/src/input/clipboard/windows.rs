//! Windows clipboard: its change counter, and pinning requests to the active
//! console session.

use serde_json::Value;
use windows::core::w;
use windows::Win32::System::DataExchange::{
    GetClipboardSequenceNumber, IsClipboardFormatAvailable, RegisterClipboardFormatW,
};

/// The service forwards commands to the desktop companion, which always has one;
/// execution additionally requires a user session.
pub(super) const fn available() -> bool {
    true
}

/// Changes whenever anybody copies something.
pub(super) fn revision() -> anyhow::Result<u64> {
    Ok(unsafe { GetClipboardSequenceNumber() }.into())
}

/// Whether the program that copied asked clipboard tools to leave this alone.
pub(super) fn is_private() -> bool {
    let format =
        unsafe { RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")) };
    unsafe { IsClipboardFormatAvailable(format) }.is_ok()
}

/// The sign-in screen and admin prompts are on a desktop of their own.
pub(super) fn can_paste() -> bool {
    crate::capture::secure_desktop::input_desktop_name().is_some_and(|name| name == "Default")
}

/// The request must still target the active console session.
pub(super) fn execution_allowed(value: &Value) -> bool {
    super::session::execution_allowed(value)
}

pub(super) fn reply_session_current(value: &Value) -> bool {
    super::session::console_current(value)
}

pub(super) fn pin_request(value: &mut Value) {
    value["__clipboard_session"] = super::session::active_console().into();
}

/// Echo the pinned console session so the service can route the reply.
pub(super) fn pin_reply(reply: &mut Value, value: &Value) {
    reply["__clipboard_session"] = value["__clipboard_session"].clone();
}
