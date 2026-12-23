//! Linux clipboard: no change counter and no console sessions.

use std::hash::{DefaultHasher, Hash, Hasher};

use serde_json::Value;

pub(super) fn available() -> bool {
    ["WAYLAND_DISPLAY", "DISPLAY"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|v| !v.is_empty()))
}

/// Linux does not count changes, so the text itself stands for them. Pictures are
/// not told apart: comparing them would mean fetching one every time.
pub(super) fn revision() -> anyhow::Result<u64> {
    let text = super::with_clipboard(|clipboard| match clipboard.get_text() {
        Ok(text) => Ok(Some(text)),
        Err(arboard::Error::ContentNotAvailable) => Ok(None),
        Err(e) => Err(e.into()),
    })?;
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    // Browsers read JSON numbers exactly only up to 53 bits.
    Ok(hasher.finish() >> 11)
}

pub(super) const fn is_private() -> bool {
    false
}

pub(super) const fn can_paste() -> bool {
    true
}

pub(super) const fn execution_allowed(_value: &Value) -> bool {
    true
}

pub(super) const fn reply_session_current(_value: &Value) -> bool {
    true
}

pub(super) const fn pin_request(_value: &mut Value) {}

pub(super) const fn pin_reply(_reply: &mut Value, _value: &Value) {}
