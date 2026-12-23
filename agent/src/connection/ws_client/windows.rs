//! Windows: notices when the network comes and goes, so that a reconnect does not sit
//! out its backoff and a connection that died with the old network is found early.

use std::ffi::c_void;
use std::sync::{LazyLock, Once};

use tokio::sync::watch;
use tracing::warn;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::NetworkManagement::IpHelper::{
    MibParameterNotification, NotifyUnicastIpAddressChange, MIB_NOTIFICATION_TYPE,
    MIB_UNICASTIPADDRESS_ROW,
};
use windows::Win32::Networking::WinSock::AF_UNSPEC;

static CHANGES: LazyLock<watch::Sender<u64>> = LazyLock::new(watch::Sender::default);

/// Changes whenever this device gains or loses an IP address.
pub(super) fn network_changes() -> watch::Receiver<u64> {
    static REGISTERED: Once = Once::new();
    REGISTERED.call_once(|| {
        // Never cancelled: it is wanted for as long as the process runs.
        let mut registration = HANDLE::default();
        let result = unsafe {
            NotifyUnicastIpAddressChange(
                AF_UNSPEC,
                Some(address_changed),
                None,
                false,
                &raw mut registration,
            )
        };
        if result.is_err() {
            warn!("Network changes are not reported: {result:?}");
        }
    });
    CHANGES.subscribe()
}

unsafe extern "system" fn address_changed(
    _context: *const c_void,
    _row: *const MIB_UNICASTIPADDRESS_ROW,
    kind: MIB_NOTIFICATION_TYPE,
) {
    // A mere renewal of an address comes with every IPv6 router announcement.
    if kind != MibParameterNotification {
        CHANGES.send_modify(|n| *n = n.wrapping_add(1));
    }
}
