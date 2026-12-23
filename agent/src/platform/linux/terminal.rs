//! Linux interactive terminal backend (PTY via `portable-pty`).
//!
//! Implements the same server terminal WebSocket contract as Windows ConPTY:
//! base64 `terminal_output` frames and a `terminal_exit` frame on close, keyed
//! per session id. Server-side `ALLOW_REMOTE_SCRIPT_EXECUTION` gating is
//! unchanged.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine;
use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;
use vantyr_protocol::agent_message::{TerminalExit, TerminalOutput};
use vantyr_protocol::AgentMessage;

use crate::commands::terminal::send_waiting;

struct Session {
    master: Box<dyn MasterPty + Send>,
    /// Keystrokes for the writer thread. A program that does not read its input makes
    /// the pty write block, which must not stop the caller or hold the registry.
    keys: std::sync::mpsc::Sender<String>,
    closed: Arc<AtomicBool>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    generation: crate::permissions::Generation,
    tree: super::process_tree::ProcessTree,
    _lease: crate::permissions::WorkerLease,
}

fn registry() -> &'static Mutex<HashMap<Uuid, Session>> {
    static REGISTRY: OnceLock<Mutex<HashMap<Uuid, Session>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn exit_frame(session_id: Uuid) -> Message {
    Message::text(
        AgentMessage::TerminalExit(TerminalExit::new(session_id))
            .to_value()
            .to_string(),
    )
}

pub fn start(
    session_id: Uuid,
    _cols: u16,
    _rows: u16,
    out_tx: mpsc::Sender<Message>,
    generation: crate::permissions::Generation,
) {
    let Ok(_startup_lease) =
        crate::permissions::command_worker(generation, crate::permissions::Module::Terminal)
    else {
        return;
    };

    let pty_system = native_pty_system();
    let size = PtySize {
        rows: _rows.max(1),
        cols: _cols.max(2),
        pixel_width: 0,
        pixel_height: 0,
    };
    let pair = match pty_system.openpty(size) {
        Ok(pair) => pair,
        Err(e) => {
            tracing::warn!("terminal: openpty failed: {e}");
            let _ = out_tx.try_send(exit_frame(session_id));
            return;
        }
    };
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "/bin/sh".into());
    let cmd = CommandBuilder::new(shell);
    let child = match pair.slave.spawn_command(cmd) {
        Ok(child) => child,
        Err(e) => {
            tracing::warn!("terminal: spawn shell failed: {e}");
            let _ = out_tx.try_send(exit_frame(session_id));
            return;
        }
    };
    let Some(pid) = child.process_id() else {
        return;
    };
    let tree = match super::process_tree::ProcessTree::attach_session(pid) {
        Ok(tree) => tree,
        Err(_) => return,
    };
    drop(pair.slave);
    let mut reader = match pair.master.try_clone_reader() {
        Ok(reader) => reader,
        Err(e) => {
            tracing::warn!("terminal: clone reader failed: {e}");
            let _ = out_tx.try_send(exit_frame(session_id));
            return;
        }
    };
    let mut writer = match pair.master.take_writer() {
        Ok(writer) => writer,
        Err(e) => {
            tracing::warn!("terminal: take writer failed: {e}");
            let _ = out_tx.try_send(exit_frame(session_id));
            return;
        }
    };

    let (keys, typed) = std::sync::mpsc::channel::<String>();
    let closed = Arc::new(AtomicBool::new(false));
    registry().lock().unwrap_or_else(|e| e.into_inner()).insert(
        session_id,
        Session {
            master: pair.master,
            keys,
            closed: closed.clone(),
            child,
            generation,
            tree,
            _lease: crate::permissions::WorkerLease::new(generation),
        },
    );

    let writer_lease = crate::permissions::WorkerLease::new(generation);
    std::thread::spawn(move || {
        let _lease = writer_lease;
        // Runs until the session is dropped: dropping the writer presses Enter, which
        // must never reach a shell that is still alive.
        for data in typed {
            if generation.valid() {
                let _ = writer.write_all(data.as_bytes());
                let _ = writer.flush();
            }
        }
    });
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(100));
        if !generation.valid() {
            close_generation(session_id, generation);
            break;
        }
        if !registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&session_id)
        {
            break;
        }
    });
    let reader_lease = crate::permissions::WorkerLease::new(generation);
    std::thread::spawn(move || {
        let _lease = reader_lease;
        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let data_b64 = base64::engine::general_purpose::STANDARD.encode(&buf[..n]);
                    let frame = crate::permissions::stamp(
                        AgentMessage::TerminalOutput(TerminalOutput::new(session_id, data_b64))
                            .to_value(),
                        Some(generation),
                    );
                    let open = || !closed.load(Ordering::Relaxed) && generation.valid();
                    if !send_waiting(&out_tx, Message::text(frame.to_string()), open) {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        close_generation(session_id, generation);
        let deadline = Instant::now() + Duration::from_secs(1);
        send_waiting(&out_tx, exit_frame(session_id), || {
            Instant::now() < deadline
        });
    });
}

pub fn input(session_id: Uuid, data: &str) {
    if !crate::permissions::allowed(crate::permissions::Module::Terminal) {
        close(session_id);
        return;
    }
    if let Some(session) = registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&session_id)
    {
        if session.generation.valid() {
            let _ = session.keys.send(data.to_string());
        }
    }
}

pub fn resize(session_id: Uuid, cols: u16, rows: u16) {
    if let Some(session) = registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&session_id)
    {
        let size = PtySize {
            rows: rows.max(1),
            cols: cols.max(2),
            pixel_width: 0,
            pixel_height: 0,
        };
        if let Err(e) = session.master.resize(size) {
            tracing::warn!("terminal: resize failed for {session_id}: {e}");
        }
    }
}

pub fn close(session_id: Uuid) {
    close_matching(session_id, None);
}
fn close_generation(session_id: Uuid, generation: crate::permissions::Generation) {
    close_matching(session_id, Some(generation));
}
fn close_matching(session_id: Uuid, generation: Option<crate::permissions::Generation>) {
    let mut map = registry().lock().unwrap_or_else(|e| e.into_inner());
    if generation.is_some_and(|g| map.get(&session_id).is_some_and(|s| s.generation != g)) {
        return;
    }
    let session = map.remove(&session_id);
    drop(map);
    if let Some(mut session) = session {
        session.closed.store(true, Ordering::Relaxed);
        drop(session.tree);
        let _ = session.child.kill();
        let _ = session.child.wait();
    }
}

#[cfg(test)]
pub(crate) fn has_session_for_test(id: Uuid) -> bool {
    registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&id)
}
