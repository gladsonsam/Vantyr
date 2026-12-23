//! Interactive terminal (ConPTY on Windows, PTY on Linux); gated server-side.

use std::time::Duration;

use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TrySendError;
use tokio_tungstenite::tungstenite::Message;

use super::protocol::{TerminalInput, TerminalSession, TerminalSize};
use crate::permissions::Generation;

pub(super) fn start(
    cmd: TerminalSize,
    generation: Option<Generation>,
    out_tx: mpsc::Sender<Message>,
) {
    let Some(command_generation) = generation else {
        return;
    };
    if let Some(sid) = cmd.session_id {
        let cols = cmd.cols.unwrap_or(80).clamp(2, 500) as u16;
        let rows = cmd.rows.unwrap_or(24).clamp(1, 200) as u16;
        crate::platform::terminal::start(sid, cols, rows, out_tx, command_generation);
    }
}

pub(super) fn input(cmd: TerminalInput) {
    if let Some(sid) = cmd.session_id {
        if let Some(data) = cmd.data {
            crate::platform::terminal::input(sid, &data);
        }
    }
}

pub(super) fn resize(cmd: TerminalSize) {
    if let Some(sid) = cmd.session_id {
        let cols = cmd.cols.unwrap_or(80).clamp(2, 500) as u16;
        let rows = cmd.rows.unwrap_or(24).clamp(1, 200) as u16;
        crate::platform::terminal::resize(sid, cols, rows);
    }
}

pub(super) fn close(cmd: TerminalSession) {
    if let Some(sid) = cmd.session_id {
        crate::platform::terminal::close(sid);
    }
}

/// Queue a frame from a terminal's reader thread, waiting for room while `open` holds:
/// a burst of output slows the shell down instead of ending the terminal. False when
/// the frame could not be sent. Never blocks past `open`, so closing always gets through.
pub(crate) fn send_waiting(
    out: &mpsc::Sender<Message>,
    mut frame: Message,
    open: impl Fn() -> bool,
) -> bool {
    loop {
        match out.try_send(frame) {
            Ok(()) => return true,
            Err(TrySendError::Full(unsent)) if open() => frame = unsent,
            Err(_) => return false,
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_waits_for_room_and_stops_when_the_terminal_closes() {
        let (out, mut queue) = mpsc::channel(1);
        assert!(send_waiting(&out, Message::text("1"), || false));
        assert!(!send_waiting(&out, Message::text("lost"), || false));

        let sender = out.clone();
        let burst = std::thread::spawn(move || {
            (2..20).all(|n| send_waiting(&sender, Message::text(n.to_string()), || true))
        });
        for n in 1..20 {
            assert_eq!(queue.blocking_recv(), Some(Message::text(n.to_string())));
        }
        assert!(burst.join().unwrap());

        drop(queue);
        assert!(!send_waiting(&out, Message::text("x"), || true));
    }
}
