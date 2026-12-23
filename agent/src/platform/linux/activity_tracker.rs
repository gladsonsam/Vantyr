//! Linux active-window tracking.
//!
//! Today only Hyprland is supported (`activewindow` on its control socket). Other
//! Wayland compositors report no window until a backend is added — the
//! capability block in `system_info` reflects this honestly.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;

pub use crate::platform::types::WindowEvent;

#[derive(Default)]
pub struct WindowTracker {
    generation: Option<crate::permissions::Generation>,
    last_key: String,
}

impl WindowTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `Some(WindowEvent)` only when the focused window changed since the
    /// last call; `None` otherwise.
    pub fn poll(&mut self) -> Option<WindowEvent> {
        let generation = crate::permissions::Generation::capture_cached(
            crate::permissions::Module::WindowActivity,
        );
        if generation.is_none() {
            return None;
        }
        if generation != self.generation {
            self.generation = generation;
            self.last_key.clear();
        }
        let ev = current_window()?;
        let key = format!("{}\n{}\n{}", ev.hwnd, ev.title, ev.app_path);
        if key == self.last_key {
            return None;
        }
        self.last_key = key;
        Some(ev)
    }
}

/// Current focused window without de-duplication (used for keystroke attribution
/// at flush time). Hyprland only for now.
pub fn current_window() -> Option<WindowEvent> {
    if !crate::permissions::allowed(crate::permissions::Module::WindowActivity) {
        return None;
    }
    let instance = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    window_from_json(&active_window_json(&instance)?)
}

/// Ask Hyprland directly, as `hyprctl` does: this runs several times a second, too often to
/// start a program each time. `hyprctl` remains for setups with the socket elsewhere.
fn active_window_json(instance: &std::ffi::OsStr) -> Option<Vec<u8>> {
    let reply = std::env::var_os("XDG_RUNTIME_DIR").and_then(|dir| {
        let socket = PathBuf::from(dir)
            .join("hypr")
            .join(instance)
            .join(".socket.sock");
        request(&socket, b"j/activewindow").ok()
    });
    if reply.is_some() {
        return reply;
    }
    let output = std::process::Command::new("hyprctl")
        .args(["-j", "activewindow"])
        .output()
        .ok()?;
    output.status.success().then_some(output.stdout)
}

/// One request on Hyprland's control socket; it answers and closes the connection.
fn request(socket: &std::path::Path, command: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut stream = std::os::unix::net::UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(Duration::from_millis(500)))?;
    stream.set_write_timeout(Some(Duration::from_millis(500)))?;
    stream.write_all(command)?;
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply)?;
    Ok(reply)
}

fn window_from_json(json: &[u8]) -> Option<WindowEvent> {
    let value: Value = serde_json::from_slice(json).ok()?;
    let title = value
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let class = value
        .get("class")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let pid = value.get("pid").and_then(Value::as_u64).unwrap_or(0);
    let app_path = if pid > 0 {
        std::fs::read_link(format!("/proc/{pid}/exe"))
            .ok()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default()
    } else {
        String::new()
    };
    let app = if !app_path.is_empty() {
        app_path
            .rsplit('/')
            .next()
            .unwrap_or(class.as_str())
            .to_string()
    } else {
        class.clone()
    };
    Some(WindowEvent {
        title,
        app_display: if class.is_empty() { app.clone() } else { class },
        app,
        app_path,
        hwnd: pid as usize,
    })
}

pub fn app_icon_png_for_path(_path: &str, _size: u32) -> anyhow::Result<Vec<u8>> {
    anyhow::bail!("app icon extraction is not implemented on Linux")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_the_control_socket_and_reads_the_whole_reply() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".socket.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut command = [0u8; 64];
            let n = stream.read(&mut command).unwrap();
            stream.write_all(br#"{"class":"editor","#).unwrap();
            stream.write_all(br#""title":"notes","pid":0}"#).unwrap();
            command[..n].to_vec()
        });
        let window = window_from_json(&request(&path, b"j/activewindow").unwrap()).unwrap();
        assert_eq!(server.join().unwrap(), b"j/activewindow");
        assert_eq!(window.title, "notes");
        assert_eq!(window.app, "editor");
    }
}
