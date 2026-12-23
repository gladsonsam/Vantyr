//! Linux: no network-change notice; the reconnect backoff alone decides.

use tokio::sync::watch;

pub(super) fn network_changes() -> watch::Receiver<u64> {
    watch::channel(0).1
}
