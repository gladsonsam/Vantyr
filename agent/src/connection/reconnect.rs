//! Helpers shared by the reconnecting WebSocket loops (`agent_loop` and
//! `ws_client`).

use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use tokio::sync::watch;

use crate::config::AgentStatus;

/// Exponential reconnect backoff parameters (WAN-friendly).
const RECONNECT_BACKOFF_BASE_MS: u64 = 750;
const RECONNECT_BACKOFF_MAX_MS: u64 = 30_000;

/// Counts the changes made by [`set_status`]. Each process has one server status, so
/// whoever shows it can wait for a change instead of polling.
static STATUS_CHANGES: LazyLock<watch::Sender<u64>> = LazyLock::new(watch::Sender::default);

/// Delay before reconnect attempt `attempt` (1-based): exponential from
/// [`RECONNECT_BACKOFF_BASE_MS`] up to [`RECONNECT_BACKOFF_MAX_MS`], plus
/// 0..499ms of jitter.
pub fn reconnect_backoff_delay(attempt: u32) -> Duration {
    // No RNG dependency for the jitter.
    let jitter_ms = u64::from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .subsec_millis(),
    ) % 500; // 0..499ms
    Duration::from_millis(backoff_ms(attempt) + jitter_ms)
}

fn backoff_ms(attempt: u32) -> u64 {
    // 2^6 is already past the cap.
    let doublings = attempt.saturating_sub(1).min(6);
    (RECONNECT_BACKOFF_BASE_MS << doublings).min(RECONNECT_BACKOFF_MAX_MS)
}

/// Write to the shared status mutex, ignoring lock-poison errors.
pub fn set_status(status: &Mutex<AgentStatus>, s: AgentStatus) {
    {
        let Ok(mut guard) = status.lock() else {
            return;
        };
        if *guard == s {
            return;
        }
        *guard = s;
    }
    STATUS_CHANGES.send_modify(|n| *n = n.wrapping_add(1));
}

/// Changes whenever [`set_status`] changes this process's status.
#[cfg(any(windows, test))]
pub fn status_changes() -> watch::Receiver<u64> {
    STATUS_CHANGES.subscribe()
}

/// Wait for the next change; forever once nobody can make one, so that a `select!`
/// branch on it goes quiet instead of spinning.
pub async fn changed<T>(rx: &mut watch::Receiver<T>) {
    if rx.changed().await.is_err() {
        std::future::pending::<()>().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_backoff_doubles_from_its_base_to_its_maximum() {
        let delays: Vec<u64> = (1..=8).map(backoff_ms).collect();
        assert_eq!(
            delays,
            [750, 1500, 3000, 6000, 12_000, 24_000, 30_000, 30_000]
        );
        assert_eq!(backoff_ms(0), 750);
        assert_eq!(backoff_ms(u32::MAX), 30_000);
    }

    #[test]
    fn a_status_change_is_announced() {
        let status = Mutex::new(AgentStatus::Disconnected);
        let changes = status_changes();
        set_status(&status, AgentStatus::Connected);
        assert_eq!(*status.lock().unwrap(), AgentStatus::Connected);
        assert!(changes.has_changed().unwrap());
    }
}
