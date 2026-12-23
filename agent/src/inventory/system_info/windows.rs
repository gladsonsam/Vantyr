//! Windows system facts: the signed-in user, machine identity from CIM through
//! PowerShell, `ipconfig` adapters.

use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::OnceLock;

use serde_json::json;
use windows::core::PWSTR;
use windows::Win32::System::RemoteDesktop::{
    WTSDomainName, WTSFreeMemory, WTSGetActiveConsoleSessionId, WTSQuerySessionInformationW,
    WTSUserName, WTS_INFO_CLASS,
};

use super::{cim, HardwareIdentity};

pub(super) const OS_NAME: &str = "Windows";

const CREATE_NO_WINDOW: u32 = 0x08000000;

/// Windows-only: the Linux adapter enumeration reads MACs already formatted
/// from `/sys`, so only the `ipconfig`-style Windows path needs this.
fn format_mac(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// Who is signed in at the machine itself, as `DOMAIN\User`. Asked every few seconds.
pub(super) fn active_console_user() -> Option<String> {
    let session = unsafe { WTSGetActiveConsoleSessionId() };
    // No session is attached to the console right now.
    if session == u32::MAX {
        return None;
    }
    let user = session_text(session, WTSUserName)?;
    Some(match session_text(session, WTSDomainName) {
        Some(domain) => format!("{domain}\\{user}"),
        None => user,
    })
}

fn session_text(session: u32, info: WTS_INFO_CLASS) -> Option<String> {
    let mut text = PWSTR::null();
    let mut bytes = 0u32;
    unsafe { WTSQuerySessionInformationW(None, session, info, &raw mut text, &raw mut bytes) }
        .ok()?;
    if text.is_null() {
        return None;
    }
    let value = unsafe { text.to_string() }.ok();
    unsafe { WTSFreeMemory(text.0.cast()) };
    value.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

/// SMBIOS identity and hostname. Neither changes without a restart, so one complete
/// answer is kept.
pub(super) fn hardware_identity() -> HardwareIdentity {
    static KNOWN: OnceLock<HardwareIdentity> = OnceLock::new();
    if let Some(known) = KNOWN.get() {
        return known.clone();
    }
    let answer = Command::new("powershell")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-NoProfile", "-Command", cim::SCRIPT])
        .output()
        .ok()
        .and_then(|out| cim::parse(&out.stdout));
    let Some((identity, complete)) = answer else {
        return HardwareIdentity::default();
    };
    if complete {
        return KNOWN.get_or_init(|| identity).clone();
    }
    identity
}

pub(super) fn network_adapters() -> Vec<serde_json::Value> {
    ipconfig::get_adapters()
        .ok()
        .map(|list| {
            list.into_iter()
                .map(|a| {
                    let ips: Vec<String> = a
                        .ip_addresses()
                        .iter()
                        .map(std::string::ToString::to_string)
                        .collect();
                    let gateways: Vec<String> = a
                        .gateways()
                        .iter()
                        .map(std::string::ToString::to_string)
                        .collect();
                    let dns: Vec<String> = a
                        .dns_servers()
                        .iter()
                        .map(std::string::ToString::to_string)
                        .collect();
                    let mac = a.physical_address().map(format_mac).unwrap_or_default();

                    json!({
                        "name": a.friendly_name(),
                        "description": a.description(),
                        "mac": mac,
                        "ips": ips,
                        "gateways": gateways,
                        "dns": dns,
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
}

pub(super) fn machine_config_path() -> String {
    crate::config::machine_config_path()
        .to_string_lossy()
        .to_string()
}

pub(super) fn capabilities() -> serde_json::Value {
    json!({
        "clipboard": if crate::input::clipboard::available() { "supported" } else { "unavailable" },
        "platform": "windows",
        "session_type": "desktop",
        "desktop": "windows",
        "screen_capture": "supported",
        "screen_live_tuning": "supported",
        "screen_h264": "supported",
        "audio_capture": "supported",
        "remote_keyboard": "supported",
        "block_input": "supported",
        "clipboard_sync": "supported",
        "desktop_upload": "supported",
        "remote_input": "supported",
        "keyboard_monitor": "supported",
        "url_tracking": "supported",
        "active_window": "supported",
        "software_inventory": "supported",
        "terminal": "supported",
        "script_execution": "supported",
        "app_blocking": "supported",
        "network_blocking": "supported",
        "system_control": "supported",
    })
}
