//! Frames waiting for a server that cannot be reached.

use std::collections::VecDeque;

use tokio_tungstenite::tungstenite::Message;
use vantyr_protocol::frames::HISTORY_FRAME_MAGIC;

/// Recall keyframes worth keeping. The sender keeps its own copy until the server
/// confirms it and repeats the few unconfirmed ones, so more would only be repeats.
const MAX_KEYFRAMES: usize = 8;
/// At this size nothing more is taken in, and the senders wait instead: dropping a chunk
/// of a file download would silently break the file.
const FULL_AT_BYTES: usize = 16 * 1024 * 1024;

/// What goes out first on the next connection.
pub(super) struct Backlog {
    frames: VecDeque<Message>,
    /// Handed to the socket, but not known to have been written.
    in_transit: Option<Message>,
    max_frames: usize,
    /// The size of `frames`.
    bytes: usize,
}

impl Backlog {
    pub(super) fn new(max_frames: usize) -> Self {
        Self {
            frames: VecDeque::new(),
            in_transit: None,
            max_frames,
            bytes: 0,
        }
    }

    pub(super) fn has_room(&self) -> bool {
        self.bytes < FULL_AT_BYTES
    }

    /// Keep a frame for later. The oldest go first when there are too many.
    pub(super) fn push(&mut self, frame: Message) {
        if !outlives_connection(&frame) {
            return;
        }
        if frame.is_binary() {
            let kept = self.frames.iter().filter(|f| f.is_binary()).count();
            if kept >= MAX_KEYFRAMES {
                if let Some(oldest) = self.frames.iter().position(Message::is_binary) {
                    self.take(oldest);
                }
            }
        }
        self.bytes += frame.len();
        self.frames.push_back(frame);
        while self.frames.len() > self.max_frames {
            self.take(0);
        }
    }

    pub(super) fn pop(&mut self) -> Option<Message> {
        self.in_transit.take().or_else(|| self.take(0))
    }

    fn take(&mut self, index: usize) -> Option<Message> {
        let frame = self.frames.remove(index)?;
        self.bytes -= frame.len();
        Some(frame)
    }

    /// Remember the frame being written, for the next connection if this one ends first.
    pub(super) fn sending(&mut self, frame: &Message) {
        // Cheap: the clone shares the frame's bytes.
        self.in_transit = outlives_connection(frame).then(|| frame.clone());
    }

    pub(super) fn sent(&mut self) {
        self.in_transit = None;
    }
}

/// Live pictures and sound are stale once the server is back, and it starts them anew.
fn outlives_connection(frame: &Message) -> bool {
    match frame {
        Message::Binary(bytes) => is_keyframe(bytes),
        _ => true,
    }
}

/// Whether this is a Recall keyframe, with or without its internal permission header
/// (`VGN1`, the header's length, the header).
fn is_keyframe(bytes: &[u8]) -> bool {
    let payload = match bytes.strip_prefix(b"VGN1") {
        Some(rest) => rest.split_first_chunk::<4>().and_then(|(len, rest)| {
            let len = usize::try_from(u32::from_le_bytes(*len)).ok()?;
            rest.get(len..)
        }),
        None => Some(bytes),
    };
    payload.is_some_and(|p| p.starts_with(HISTORY_FRAME_MAGIC))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fenced(payload: &[u8]) -> Message {
        let mut frame = b"VGN1\x02\0\0\0{}".to_vec();
        frame.extend_from_slice(payload);
        Message::binary(frame)
    }

    fn drain(backlog: &mut Backlog) -> Vec<Message> {
        std::iter::from_fn(|| backlog.pop()).collect()
    }

    #[test]
    fn text_is_kept_in_order_and_the_oldest_makes_room() {
        let mut backlog = Backlog::new(2);
        for text in ["a", "b", "c"] {
            backlog.push(Message::text(text));
        }
        assert_eq!(
            drain(&mut backlog),
            [Message::text("b"), Message::text("c")]
        );
    }

    #[test]
    fn live_frames_are_dropped_and_repeated_keyframes_do_not_pile_up() {
        let mut backlog = Backlog::new(5_000);
        backlog.push(Message::text("a"));
        backlog.push(fenced(b"H264 picture"));
        backlog.push(fenced(b"AUD\0 sound"));
        backlog.push(Message::binary(b"VGN1\xff\xff\xff\xff".to_vec()));
        for n in 0..MAX_KEYFRAMES as u8 + 3 {
            backlog.push(fenced(&[b'H', b'S', b'T', 0, n]));
        }
        backlog.push(Message::text("b"));

        let kept = drain(&mut backlog);
        assert_eq!(kept.len(), MAX_KEYFRAMES + 2);
        assert_eq!(kept[0], Message::text("a"));
        assert_eq!(kept[1], fenced(b"HST\0\x03"));
        assert_eq!(kept[MAX_KEYFRAMES + 1], Message::text("b"));
    }

    #[test]
    fn it_is_full_by_size_until_frames_leave() {
        let mut backlog = Backlog::new(5_000);
        backlog.push(Message::text("x".repeat(FULL_AT_BYTES - 1)));
        assert!(backlog.has_room());
        backlog.push(Message::text("chunk"));
        assert!(!backlog.has_room());
        backlog.pop();
        assert!(backlog.has_room());
        backlog.pop();
        assert_eq!(backlog.bytes, 0);
    }

    #[test]
    fn a_frame_cut_off_by_the_connection_goes_first_on_the_next() {
        let mut backlog = Backlog::new(10);
        backlog.push(Message::text("first"));
        backlog.push(Message::text("second"));
        let first = backlog.pop().unwrap();
        backlog.sending(&first);
        assert_eq!(drain(&mut backlog)[0], first);

        backlog.sending(&first);
        backlog.sent();
        assert_eq!(backlog.pop(), None);

        backlog.sending(&fenced(b"H264 picture"));
        assert_eq!(backlog.pop(), None);
    }
}
