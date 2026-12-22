//! Relays an agent's H.264 frames to its viewers, in order.
//!
//! A frame may build on the one before it, so a viewer that joins late or falls
//! behind cannot simply take the latest. It skips ahead to the next keyframe, and
//! the agent is asked to make one right away.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use bytes::Bytes;
use parking_lot::Mutex;
use tokio::sync::broadcast;
use uuid::Uuid;

use super::capture_arbitration::h264_metadata;

/// About a second of motion. A viewer further behind than this skips ahead.
const BACKLOG: usize = 32;
/// How long an unanswered keyframe request stands before it is repeated.
const REPEAT_REQUEST: Duration = Duration::from_secs(2);

/// One validated frame as the agent sent it.
#[derive(Clone, Debug)]
pub(crate) struct VideoPacket {
    pub bytes: Bytes,
    pub keyframe: bool,
    capture: Uuid,
    /// Position in the capture. Older agents send none: all theirs are keyframes.
    sequence: Option<u64>,
}

impl VideoPacket {
    pub fn parse(bytes: Bytes) -> Option<Self> {
        let metadata = h264_metadata(&bytes)?;
        Some(Self {
            keyframe: metadata["keyframe"] == true,
            capture: metadata["geometry"]["capture_id"].as_str()?.parse().ok()?,
            sequence: metadata["sequence"].as_u64(),
            bytes,
        })
    }

    /// This agent may send frames that need the one before them.
    pub fn may_depend(&self) -> bool {
        self.sequence.is_some()
    }
}

/// Decides which frames one viewer can decode, given what it already has.
#[derive(Debug, Default)]
pub(crate) struct VideoGate {
    last: Option<(Uuid, u64)>,
}

impl VideoGate {
    /// False when frames are missing before this one: a keyframe is needed.
    pub fn admit(&mut self, packet: &VideoPacket) -> bool {
        let position = packet.sequence.map(|sequence| (packet.capture, sequence));
        let follows = match (self.last, position) {
            (Some((capture, last)), Some((next_capture, next))) => {
                capture == next_capture && last.checked_add(1) == Some(next)
            }
            _ => false,
        };
        let admitted = packet.keyframe || follows;
        self.last = position.filter(|_| admitted);
        admitted
    }
}

#[derive(Default)]
pub(crate) struct VideoRelay {
    agents: Mutex<HashMap<Uuid, Channel>>,
}

struct Channel {
    frames: broadcast::Sender<VideoPacket>,
    keyframe_requested: Option<Instant>,
}

impl Default for Channel {
    fn default() -> Self {
        Self {
            frames: broadcast::channel(BACKLOG).0,
            keyframe_requested: None,
        }
    }
}

impl VideoRelay {
    pub fn subscribe(&self, agent: Uuid) -> broadcast::Receiver<VideoPacket> {
        self.agents
            .lock()
            .entry(agent)
            .or_default()
            .frames
            .subscribe()
    }

    /// Hand a frame to everyone watching this agent.
    pub fn send(&self, agent: Uuid, packet: VideoPacket) {
        let mut agents = self.agents.lock();
        let Some(channel) = agents.get_mut(&agent) else {
            return;
        };
        if packet.keyframe {
            channel.keyframe_requested = None;
        }
        // Fails only when the last viewer has left.
        if channel.frames.send(packet).is_err() {
            agents.remove(&agent);
        }
    }

    /// True when the caller should ask the agent for a keyframe now; false while
    /// an earlier request is still being answered.
    pub fn begin_keyframe_request(&self, agent: Uuid) -> bool {
        let mut agents = self.agents.lock();
        let Some(channel) = agents.get_mut(&agent) else {
            return false;
        };
        if channel
            .keyframe_requested
            .is_some_and(|at| at.elapsed() < REPEAT_REQUEST)
        {
            return false;
        }
        channel.keyframe_requested = Some(Instant::now());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(capture: u128, sequence: Option<u64>, keyframe: bool) -> VideoPacket {
        VideoPacket {
            bytes: Bytes::new(),
            keyframe,
            capture: Uuid::from_u128(capture),
            sequence,
        }
    }

    #[test]
    fn a_viewer_only_gets_frames_it_can_decode() {
        let mut gate = VideoGate::default();
        assert!(!gate.admit(&packet(1, Some(7), false)), "joined midway");
        assert!(gate.admit(&packet(1, Some(8), true)));
        assert!(gate.admit(&packet(1, Some(9), false)));
        assert!(!gate.admit(&packet(1, Some(11), false)), "10 went missing");
        assert!(!gate.admit(&packet(1, Some(12), false)), "still incomplete");
        assert!(gate.admit(&packet(1, Some(13), true)));
        assert!(!gate.admit(&packet(2, Some(14), false)), "other capture");
    }

    #[test]
    fn older_agents_send_only_keyframes() {
        let mut gate = VideoGate::default();
        for _ in 0..3 {
            assert!(gate.admit(&packet(1, None, true)));
        }
        assert!(!gate.admit(&packet(1, Some(1), false)));
    }

    #[test]
    fn one_keyframe_request_at_a_time() {
        let relay = VideoRelay::default();
        let agent = Uuid::from_u128(1);
        assert!(!relay.begin_keyframe_request(agent), "nobody is watching");
        let viewer = relay.subscribe(agent);
        assert!(relay.begin_keyframe_request(agent));
        assert!(!relay.begin_keyframe_request(agent));
        relay.send(agent, packet(1, Some(1), false));
        assert!(!relay.begin_keyframe_request(agent));
        relay.send(agent, packet(1, Some(2), true));
        assert!(relay.begin_keyframe_request(agent));
        drop(viewer);
        relay.send(agent, packet(1, Some(3), true));
        assert!(relay.agents.lock().is_empty());
    }
}
