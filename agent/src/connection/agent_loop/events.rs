//! The session's outbound events: the hello frames, window-focus and app-icon events,
//! and flushing the queued telemetry (batched) to the writer.

use std::collections::HashSet;

use anyhow::Result;
use base64::Engine;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use crate::outbound::{self, telemetry};
use crate::permissions::Generation;
use crate::platform::types::WindowEvent;

/// The error when the writer task behind `out_tx` has gone.
pub(super) const CLOSED_OUTBOUND: &str =
    "Outbound channel closed; writer task exited unexpectedly.";

/// Send the queued telemetry events, batched when there is more than one.
/// Events whose module grant has gone are dropped first.
pub(super) async fn flush_events(
    out_tx: &mpsc::Sender<Message>,
    pending: &mut Vec<serde_json::Value>,
) -> Result<()> {
    crate::permissions::retain_outbound_allowed(pending);
    if pending.is_empty() {
        return Ok(());
    }
    if pending.len() == 1 {
        if let Some(one) = pending.pop() {
            let s = one.to_string();
            if out_tx.send(Message::text(s)).await.is_err() {
                anyhow::bail!(CLOSED_OUTBOUND);
            }
        }
        return Ok(());
    }
    // Prefer batching; fall back to individual sends if the batch is too large.
    let batch = outbound::to_text(&telemetry::Batch { events: pending });
    if batch.len() <= 250_000 {
        pending.clear();
        if out_tx.send(Message::text(batch)).await.is_err() {
            anyhow::bail!(CLOSED_OUTBOUND);
        }
        return Ok(());
    }
    // Too large: send individually in order.
    let mut items = std::mem::take(pending);
    for v in items.drain(..) {
        let s = v.to_string();
        if out_tx.send(Message::text(s)).await.is_err() {
            anyhow::bail!(CLOSED_OUTBOUND);
        }
    }
    Ok(())
}

/// Announce the session: current module grants and system info. Returns the
/// grant report sent, so later changes can be detected.
pub(super) async fn send_session_hello(out_tx: &mpsc::Sender<Message>) -> serde_json::Value {
    let permission_report = crate::permissions::load().unwrap_or_default().wire();
    let _ = out_tx
        .send(Message::text(permission_report.to_string()))
        .await;
    // Send system info once per session.
    if let Some(info) = crate::inventory::system_info::collect_agent_info_async().await {
        let _ = out_tx.send(Message::text(info.to_string())).await;
    }
    permission_report
}

/// Queue a `window_focus` event.
pub(super) fn push_window_focus(
    event: &WindowEvent,
    generation: Option<Generation>,
    active_user: Option<&str>,
    pending_events: &mut Vec<serde_json::Value>,
) {
    pending_events.push(outbound::stamped(
        &telemetry::WindowFocus {
            title: &event.title,
            app: &event.app,
            app_display: &event.app_display,
            app_path: &event.app_path,
            hwnd: event.hwnd,
            ts: crate::unix_timestamp_secs(),
            user: active_user,
        },
        generation,
    ));
}

/// Send an app's icon to `icon_tx` the first time this session sees its executable.
/// Reading it means loading the executable, so it happens off the session loop.
pub(super) fn send_app_icon_once(
    event: &WindowEvent,
    generation: Option<Generation>,
    sent_app_icons: &mut HashSet<String>,
    icon_tx: &mpsc::UnboundedSender<serde_json::Value>,
) {
    let Some(exe_name) = new_app(event, sent_app_icons) else {
        return;
    };
    let path = event.app_path.clone();
    let icon_tx = icon_tx.clone();
    tokio::task::spawn_blocking(move || {
        if let Ok(png) = crate::platform::activity_tracker::app_icon_png_for_path(&path, 64) {
            let _ = icon_tx.send(outbound::stamped(
                &telemetry::AppIcon {
                    exe_name: &exe_name,
                    png_base64: &base64::engine::general_purpose::STANDARD.encode(png),
                    ts: crate::unix_timestamp_secs(),
                },
                generation,
            ));
        }
    });
}

/// The event's executable name, when it was not in `seen` yet. It is added even if no
/// icon can be read later, so such an executable is not tried again and again.
fn new_app(event: &WindowEvent, seen: &mut HashSet<String>) -> Option<String> {
    let exe_name = event.app.trim().to_lowercase();
    if exe_name.is_empty() || event.app_path.trim().is_empty() || !seen.insert(exe_name.clone()) {
        return None;
    }
    Some(exe_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_app_is_new_once_and_only_with_a_path() {
        let window = |app: &str, app_path: &str| WindowEvent {
            title: String::new(),
            app: app.into(),
            app_display: String::new(),
            app_path: app_path.into(),
            hwnd: 1,
        };
        let mut seen = HashSet::new();
        assert_eq!(new_app(&window("", ""), &mut seen), None);
        assert_eq!(new_app(&window("Editor.exe", ""), &mut seen), None);
        assert_eq!(
            new_app(&window("Editor.exe", "C:\\Editor.exe"), &mut seen).as_deref(),
            Some("editor.exe")
        );
        assert_eq!(
            new_app(&window("EDITOR.EXE", "C:\\Editor.exe"), &mut seen),
            None
        );
    }
}
