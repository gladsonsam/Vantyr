//! Process role.
//!
//! The agent binary has three process roles:
//!
//! * [`AgentRole::Standalone`] — the whole Linux agent in one process.
//!   Captures + injects input in-process.
//! * [`AgentRole::Companion`] — launched by the Session 0 service into the
//!   interactive **user** session (`--service-managed`), or opened manually on
//!   Windows and attached to the same service transport. Owns user-context
//!   telemetry (keystrokes, URLs, window focus, screen history) but **not** live
//!   screen capture or remote input: those belong to the capture worker, which
//!   can also reach the secure/lock-screen desktop. Suppressing them here avoids
//!   two processes capturing the same monitor.
//! * [`AgentRole::CaptureWorker`] — launched by the service as **SYSTEM** into
//!   the active console session (`--capture-worker`). Does live capture + remote
//!   input only, re-attaching to whichever desktop currently owns input
//!   (`Default` when signed in, `Winlogon` at the lock screen). See
//!   [`crate::capture::worker`].
//!
//! On Linux only [`AgentRole::Standalone`] is ever used.

use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentRole {
    Standalone = 0,
    Companion = 1,
    CaptureWorker = 2,
}

static ROLE: AtomicU8 = AtomicU8::new(AgentRole::Standalone as u8);

/// Windows-only: the companion and capture-worker roles are set from the
/// service-managed launch paths, which do not exist on Linux. Linux therefore
/// keeps the [`AgentRole::Standalone`] default that [`role`] reads.
#[cfg(windows)]
pub fn set_role(role: AgentRole) {
    ROLE.store(role as u8, Ordering::Relaxed);
}

pub fn role() -> AgentRole {
    match ROLE.load(Ordering::Relaxed) {
        1 => AgentRole::Companion,
        2 => AgentRole::CaptureWorker,
        _ => AgentRole::Standalone,
    }
}

/// True when this process must NOT run live screen capture or remote input,
/// because a sibling capture worker owns them. Only the [`AgentRole::Companion`]
/// suppresses them; standalone and the worker itself run them normally.
pub fn suppresses_capture_and_input() -> bool {
    role() == AgentRole::Companion
}
