//! Linux keyboard / AFK monitor via raw `/dev/input/event*` (evdev).
//!
//! Wayland deliberately blocks global keystroke capture through portals, so on
//! Wayland the only way to observe keys is the kernel evdev interface. We read
//! the raw `input_event` records directly (no crate — the struct is a stable
//! kernel ABI), which works identically on Wayland and X11.
//!
//! **Permissions:** `/dev/input/event*` is readable by root or members of the
//! `input` group. Without access the monitor degrades to a no-op and the
//! capability block reports `keyboard_monitor: "needs_privilege"`. Add the agent
//! user to `input` (or run elevated) to enable it.
//!
//! **Caveats / first-version scope:** reading evdev gives global keystrokes with
//! no compositor-provided window attribution, so we attribute each flushed burst
//! to the active window sampled at flush time (Hyprland only for now). The keymap
//! is a fixed US QWERTY layout with shift/caps-lock; non-US layouts and dead keys
//! are not yet translated. `input_event` is assumed 64-bit (24-byte records),
//! which covers x86_64/aarch64.

use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::mpsc::Sender;
use tracing::{info, warn};

pub use crate::platform::types::InputEvent;

/// `EV_KEY` event type from `linux/input-event-codes.h`.
const EV_KEY: u16 = 1;
/// Size of `struct input_event` on 64-bit Linux (timeval(16) + type(2) + code(2) + value(4)).
const EVENT_SIZE: usize = 24;

const AFK_THRESHOLD_SECS: u64 = 60;
const FLUSH_CHARS: usize = 200;
const FLUSH_SILENCE_MS: u64 = 3_000;

// Modifier / special keycodes.
const KEY_BACKSPACE: u16 = 14;
const KEY_TAB: u16 = 15;
const KEY_ENTER: u16 = 28;
const KEY_LEFTSHIFT: u16 = 42;
const KEY_RIGHTSHIFT: u16 = 54;
const KEY_CAPSLOCK: u16 = 58;
const KEY_SPACE: u16 = 57;

#[derive(Default)]
struct Shared {
    buffer: Mutex<String>,
    shift: AtomicBool,
    caps: AtomicBool,
    last_activity_ms: AtomicU64,
    stop: AtomicBool,
    keyboard_generation: Option<crate::permissions::Generation>,
    idle_generation: Option<crate::permissions::Generation>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

enum KeyAction {
    Text(char),
    Backspace,
    Newline,
    Ignore,
}

/// US QWERTY keycode → character, applying shift / caps-lock.
fn decode(code: u16, shift: bool, caps: bool) -> KeyAction {
    let letter = |lo: char, up: char| {
        if shift ^ caps {
            KeyAction::Text(up)
        } else {
            KeyAction::Text(lo)
        }
    };
    let sym = |lo: char, hi: char| {
        if shift {
            KeyAction::Text(hi)
        } else {
            KeyAction::Text(lo)
        }
    };
    match code {
        2 => sym('1', '!'),
        3 => sym('2', '@'),
        4 => sym('3', '#'),
        5 => sym('4', '$'),
        6 => sym('5', '%'),
        7 => sym('6', '^'),
        8 => sym('7', '&'),
        9 => sym('8', '*'),
        10 => sym('9', '('),
        11 => sym('0', ')'),
        12 => sym('-', '_'),
        13 => sym('=', '+'),
        KEY_BACKSPACE => KeyAction::Backspace,
        KEY_TAB => KeyAction::Text('\t'),
        16 => letter('q', 'Q'),
        17 => letter('w', 'W'),
        18 => letter('e', 'E'),
        19 => letter('r', 'R'),
        20 => letter('t', 'T'),
        21 => letter('y', 'Y'),
        22 => letter('u', 'U'),
        23 => letter('i', 'I'),
        24 => letter('o', 'O'),
        25 => letter('p', 'P'),
        26 => sym('[', '{'),
        27 => sym(']', '}'),
        KEY_ENTER => KeyAction::Newline,
        30 => letter('a', 'A'),
        31 => letter('s', 'S'),
        32 => letter('d', 'D'),
        33 => letter('f', 'F'),
        34 => letter('g', 'G'),
        35 => letter('h', 'H'),
        36 => letter('j', 'J'),
        37 => letter('k', 'K'),
        38 => letter('l', 'L'),
        39 => sym(';', ':'),
        40 => sym('\'', '"'),
        41 => sym('`', '~'),
        43 => sym('\\', '|'),
        44 => letter('z', 'Z'),
        45 => letter('x', 'X'),
        46 => letter('c', 'C'),
        47 => letter('v', 'V'),
        48 => letter('b', 'B'),
        49 => letter('n', 'N'),
        50 => letter('m', 'M'),
        51 => sym(',', '<'),
        52 => sym('.', '>'),
        53 => sym('/', '?'),
        KEY_SPACE => KeyAction::Text(' '),
        _ => KeyAction::Ignore,
    }
}

/// Whether at least one `/dev/input/event*` device can be opened for reading.
/// Used to report the keyboard capability honestly.
pub fn can_read_input_devices() -> bool {
    let Ok(entries) = std::fs::read_dir("/dev/input") else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("event") && std::fs::File::open(entry.path()).is_ok() {
            return true;
        }
    }
    false
}

/// How often a reader with no input checks whether it must stop.
const READER_CHECK_MS: libc::c_int = 250;
/// Pause after each burst of input: a moving mouse alone reports up to 1000 times a second,
/// and the kernel queues events meanwhile.
const READER_PAUSE: Duration = Duration::from_millis(50);

/// Read every device on one thread that sleeps in `poll` until there is input.
fn spawn_reader(mut devices: Vec<std::fs::File>, shared: Arc<Shared>) {
    let leases: Vec<_> = [shared.keyboard_generation, shared.idle_generation]
        .into_iter()
        .flatten()
        .map(crate::permissions::WorkerLease::new)
        .collect();
    std::thread::spawn(move || {
        let _leases = leases;
        while !devices.is_empty()
            && !shared.stop.load(Ordering::Relaxed)
            && (shared.keyboard_generation.is_some_and(|g| g.valid())
                || shared.idle_generation.is_some_and(|g| g.valid()))
        {
            match wait_readable(&devices, READER_CHECK_MS) {
                Ok(false) => continue,
                Ok(true) => {}
                Err(e) => {
                    warn!("Keyboard capture stopped: poll failed: {e}");
                    break;
                }
            }
            devices.retain_mut(|device| drain_device(device, |event| on_event(&shared, event)));
            std::thread::sleep(READER_PAUSE);
        }
    });
}

/// Wait until a device has input (or has gone away); `false` on timeout.
fn wait_readable(devices: &[std::fs::File], timeout_ms: libc::c_int) -> std::io::Result<bool> {
    use std::os::fd::AsRawFd;
    let mut fds: Vec<libc::pollfd> = devices
        .iter()
        .map(|device| libc::pollfd {
            fd: device.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        })
        .collect();
    // SAFETY: `fds` is a valid array of its own length for the duration of the call.
    let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms) };
    if ready >= 0 {
        return Ok(ready > 0);
    }
    let e = std::io::Error::last_os_error();
    if e.kind() == std::io::ErrorKind::Interrupted {
        Ok(false)
    } else {
        Err(e)
    }
}

/// Hand on every queued event of a non-blocking device; `false` once the device is gone.
fn drain_device(device: &mut impl Read, mut on_event: impl FnMut(&[u8; EVENT_SIZE])) -> bool {
    let mut event = [0u8; EVENT_SIZE];
    loop {
        match device.read_exact(&mut event) {
            Ok(()) => on_event(&event),
            Err(e) => return e.kind() == std::io::ErrorKind::WouldBlock,
        }
    }
}

fn on_event(shared: &Shared, buf: &[u8; EVENT_SIZE]) {
    let etype = u16::from_ne_bytes([buf[16], buf[17]]);
    let code = u16::from_ne_bytes([buf[18], buf[19]]);
    let value = i32::from_ne_bytes([buf[20], buf[21], buf[22], buf[23]]);
    if etype != EV_KEY {
        return;
    }
    if !shared.keyboard_generation.is_some_and(|g| g.valid())
        && !crate::permissions::allowed(crate::permissions::Module::IdleActivity)
    {
        return;
    }
    match code {
        KEY_LEFTSHIFT | KEY_RIGHTSHIFT => {
            shared.shift.store(value != 0, Ordering::Relaxed);
        }
        KEY_CAPSLOCK => {
            if value == 1 {
                shared.caps.fetch_xor(true, Ordering::Relaxed);
            }
        }
        _ => {
            // value: 0=release, 1=press, 2=autorepeat.
            if value == 1 || value == 2 {
                shared.last_activity_ms.store(now_ms(), Ordering::Relaxed);
                if !shared.keyboard_generation.is_some_and(|g| g.valid()) {
                    return;
                }
                let action = decode(
                    code,
                    shared.shift.load(Ordering::Relaxed),
                    shared.caps.load(Ordering::Relaxed),
                );
                let mut b = shared.buffer.lock().unwrap_or_else(|e| e.into_inner());
                match action {
                    KeyAction::Text(c) => b.push(c),
                    KeyAction::Newline => b.push('\n'),
                    KeyAction::Backspace => {
                        b.pop();
                    }
                    KeyAction::Ignore => {}
                }
            }
        }
    }
}

fn flush_buffer(shared: &Shared, tx: &Sender<InputEvent>) {
    if !crate::permissions::allowed(crate::permissions::Module::KeyboardText) {
        shared
            .buffer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        return;
    }
    let text = {
        let mut b = shared.buffer.lock().unwrap_or_else(|e| e.into_inner());
        if b.is_empty() {
            return;
        }
        std::mem::take(&mut *b)
    };
    let context_generation =
        crate::permissions::Generation::capture_cached(crate::permissions::Module::WindowActivity);
    let win = if crate::permissions::allowed(crate::permissions::Module::WindowActivity) {
        super::activity_tracker::current_window()
    } else {
        None
    };
    let (app, app_display, window) = win
        .map(|w| (w.app, w.app_display, w.title))
        .unwrap_or_default();
    let Some(generation) = shared.keyboard_generation.filter(|g| g.valid()) else {
        return;
    };
    let _ = tx.try_send(InputEvent::Keys {
        generation,
        context_generation,
        text,
        app,
        app_display,
        window,
        ts: crate::unix_timestamp_secs(),
    });
}

fn start_generation(out_tx: Sender<InputEvent>, shared: Arc<Shared>) -> anyhow::Result<()> {
    shared.last_activity_ms.store(now_ms(), Ordering::Relaxed);

    // Open every readable evdev device. Non-keyboard devices only emit keycodes we
    // don't map (mouse BTN_*, etc.), so they're harmless to read.
    let mut devices = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/dev/input") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !name.to_string_lossy().starts_with("event") {
                continue;
            }
            use std::os::unix::fs::OpenOptionsExt;
            match std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(0x800)
                .open(entry.path())
            {
                Ok(file) => devices.push(file),
                Err(e) => {
                    tracing::debug!("keyboard_monitor: cannot open {:?}: {e}", entry.path());
                }
            }
        }
    }

    if devices.is_empty() {
        warn!(
            "Keyboard capture unavailable: no readable /dev/input/event* devices. \
             Add the agent user to the 'input' group or run elevated."
        );
        return Ok(());
    }
    info!(
        "Keyboard capture started (evdev): reading {} input device(s).",
        devices.len()
    );
    spawn_reader(devices, shared.clone());

    // Flusher: emit buffered keystrokes on size/silence thresholds.
    let flush_shared = shared.clone();
    let flush_tx = out_tx.clone();
    let flush_lease = flush_shared
        .keyboard_generation
        .map(crate::permissions::WorkerLease::new);
    std::thread::spawn(move || {
        let _lease = flush_lease;
        loop {
            std::thread::sleep(Duration::from_secs(1));
            if flush_shared.stop.load(Ordering::Relaxed) {
                break;
            }
            if !crate::permissions::allowed(crate::permissions::Module::KeyboardText) {
                flush_shared
                    .buffer
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clear();
                continue;
            }
            let now = now_ms();
            let last = flush_shared.last_activity_ms.load(Ordering::Relaxed);
            let len = flush_shared
                .buffer
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .len();
            if len > 0 && (len >= FLUSH_CHARS || now.saturating_sub(last) >= FLUSH_SILENCE_MS) {
                flush_buffer(&flush_shared, &flush_tx);
            }
        }
    });

    // AFK watcher: emit Afk / Active transitions.
    let afk_shared = shared;
    let afk_tx = out_tx;
    let idle_lease = afk_shared
        .idle_generation
        .map(crate::permissions::WorkerLease::new);
    std::thread::spawn(move || {
        let _lease = idle_lease;
        let mut is_afk = false;
        loop {
            std::thread::sleep(Duration::from_secs(1));
            if afk_shared.stop.load(Ordering::Relaxed) {
                break;
            }
            let Some(generation) = afk_shared.idle_generation.filter(|g| g.valid()) else {
                is_afk = false;
                continue;
            };
            if !generation.valid() {
                is_afk = false;
                continue;
            }
            let idle_secs =
                now_ms().saturating_sub(afk_shared.last_activity_ms.load(Ordering::Relaxed)) / 1000;
            if !is_afk && idle_secs >= AFK_THRESHOLD_SECS {
                is_afk = true;
                flush_buffer(&afk_shared, &afk_tx); // flush before going idle
                let _ = afk_tx.try_send(InputEvent::Afk {
                    idle_secs,
                    generation,
                });
            } else if is_afk && idle_secs < AFK_THRESHOLD_SECS {
                is_afk = false;
                let _ = afk_tx.try_send(InputEvent::Active { generation });
            }
        }
    });

    Ok(())
}

/// Re-open evdev only after a local grant; drop descriptors and buffers on revoke.
pub fn start(out_tx: Sender<InputEvent>) -> anyhow::Result<()> {
    std::thread::Builder::new()
        .name("input-supervisor".into())
        .spawn(move || loop {
            while !crate::permissions::allowed(crate::permissions::Module::KeyboardText)
                && !crate::permissions::allowed(crate::permissions::Module::IdleActivity)
            {
                std::thread::sleep(Duration::from_millis(250));
            }
            let shared = Arc::new(Shared {
                keyboard_generation: crate::permissions::Generation::capture_cached(
                    crate::permissions::Module::KeyboardText,
                ),
                idle_generation: crate::permissions::Generation::capture_cached(
                    crate::permissions::Module::IdleActivity,
                ),
                ..Shared::default()
            });
            let _ = start_generation(out_tx.clone(), shared.clone());
            while crate::permissions::Generation::capture_cached(
                crate::permissions::Module::KeyboardText,
            ) == shared.keyboard_generation
                && crate::permissions::Generation::capture_cached(
                    crate::permissions::Module::IdleActivity,
                ) == shared.idle_generation
            {
                std::thread::sleep(Duration::from_millis(250));
            }
            shared.stop.store(true, Ordering::Relaxed);
            shared
                .buffer
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;

    fn key_event(code: u16, value: i32) -> [u8; EVENT_SIZE] {
        let mut event = [0u8; EVENT_SIZE];
        event[16..18].copy_from_slice(&EV_KEY.to_ne_bytes());
        event[18..20].copy_from_slice(&code.to_ne_bytes());
        event[20..].copy_from_slice(&value.to_ne_bytes());
        event
    }

    #[test]
    fn a_device_is_drained_in_order_and_dropped_when_unplugged() {
        use std::io::Write;
        let (mut keyboard, device) = UnixStream::pair().unwrap();
        device.set_nonblocking(true).unwrap();
        let mut devices = vec![std::fs::File::from(OwnedFd::from(device))];
        assert!(!wait_readable(&devices, 0).unwrap());

        for code in [30, 48] {
            keyboard.write_all(&key_event(code, 1)).unwrap();
        }
        assert!(wait_readable(&devices, 1_000).unwrap());
        let mut codes = Vec::new();
        let mut take = |event: &[u8; EVENT_SIZE]| {
            codes.push(u16::from_ne_bytes([event[18], event[19]]));
        };
        assert!(drain_device(&mut devices[0], &mut take));
        assert_eq!(codes, [30, 48]);

        drop(keyboard);
        assert!(wait_readable(&devices, 1_000).unwrap());
        assert!(!drain_device(&mut devices[0], |_| {}));
    }
}
