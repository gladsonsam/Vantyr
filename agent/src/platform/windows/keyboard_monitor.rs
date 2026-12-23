//! Keyboard capture with Unicode decoding, window-context buffering, and
//! AFK / active transition detection.
//!
//! ## Architecture
//!
//! ```text
//! ┌──────────────────────────────────────────────────────────────────┐
//! │ OS thread: "keyboard-hook" (sleeps in GetMessageW)              │
//! │   SetWindowsHookExW(WH_KEYBOARD_LL)                             │
//! │   → decode keystroke (GetAsyncKeyState + ToUnicodeEx)           │
//! │   → std::sync::mpsc sync_channel (cap 512)                      │
//! └──────────────────────────────────────────────────────────────────┘
//!                  │
//!                  ▼
//! ┌──────────────────────────────────────────────────────────────────┐
//! │ OS thread: "keyboard-decoder"                                   │
//! │   Buffers decoded chars grouped by (app, window title).         │
//! │   Flushes on: window switch | 200-char limit | 5-s silence      │
//! │   → tokio::sync::mpsc::UnboundedSender<InputEvent>              │
//! └──────────────────────────────────────────────────────────────────┘
//!                  │
//!                  ▼
//! ┌──────────────────────────────────────────────────────────────────┐
//! │ Tokio task: AFK watcher                                          │
//! │   Polls GetLastInputInfo every 1 s.                             │
//! │   Emits Afk / Active events on idle transitions.                │
//! │   → same UnboundedSender<InputEvent>                            │
//! └──────────────────────────────────────────────────────────────────┘
//! ```
//!
//! Both the decoder thread and the AFK watcher share the same sender so
//! the agent loop reads all key/idle events from a single receiver.
//!
//! Windows holds back every keystroke on the PC until the hook thread has answered, so that
//! thread only decodes and forwards. A supervisor thread watches the local grant and stops it.

use std::cell::Cell;
use std::cell::RefCell;
use tokio::sync::mpsc::Sender;
use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, LPARAM, LRESULT, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM,
};
use windows::Win32::Storage::FileSystem::{
    FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
    FILE_NOTIFY_CHANGE_FILE_NAME,
};
use windows::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW,
    SetThreadPriority, WaitForSingleObject, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
    THREAD_PRIORITY_HIGHEST,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, GetLastInputInfo, ToUnicodeEx, LASTINPUTINFO, VK_CAPITAL,
    VK_CONTROL, VK_MENU, VK_RMENU, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetForegroundWindow, GetMessageW, GetWindowTextW,
    GetWindowThreadProcessId, PeekMessageW, PostThreadMessageW, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, MSG, PM_NOREMOVE,
    WH_KEYBOARD_LL, WM_KEYDOWN, WM_QUIT, WM_SYSKEYDOWN,
};

// ─── Public types ─────────────────────────────────────────────────────────────

/// How long with no input before declaring the user AFK.
pub const AFK_THRESHOLD_SECS: u64 = 60;

/// Maximum buffered characters before a forced flush.
const FLUSH_CHARS: usize = 200;

/// Flush remaining buffer after this many seconds of keyboard silence.
const FLUSH_TIMEOUT_SECS: u64 = 5;

// `InputEvent` is defined once in the platform seam (`platform::types`) so the
// Windows and Linux keyboard backends share one shape. Re-exported for the
// existing call sites in this module.
pub use crate::platform::types::InputEvent;

// ─── Global hook channel ──────────────────────────────────────────────────────

// Sends decoded keystrokes from the hook callback to the decoder thread.
// Thread-local so each hook generation can replace and tear down its sender.
thread_local! {
    static HOOK_TX: RefCell<Option<std::sync::mpsc::SyncSender<String>>> = const { RefCell::new(None) };
    /// Same thread as [`SetWindowsHookExW`] / hook callback; [`HHOOK`] is not `Sync` for a `static`.
    static HOOK_TLS: Cell<Option<HHOOK>> = const { Cell::new(None) };
}

// ─── Hook callback ────────────────────────────────────────────────────────────

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // No grant check here: it can read the disk, which would delay the keystroke for the whole
    // PC. The decoder drops whatever is no longer allowed.
    if code >= 0 {
        let msg = wparam.0 as u32;
        if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
            let kbd = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            let decoded = decode_key(kbd.vkCode, kbd.scanCode);
            if !decoded.is_empty() {
                HOOK_TX.with(|cell| {
                    if let Some(tx) = cell.borrow().as_ref() {
                        // try_send: drop the event rather than block the hook (never stall input).
                        let _ = tx.try_send(decoded);
                    }
                });
            }
        }
    }
    CallNextHookEx(HOOK_TLS.with(std::cell::Cell::get), code, wparam, lparam)
}

// ─── Key decoder ──────────────────────────────────────────────────────────────

/// Translate a virtual-key code + scan code into a loggable string.
///
/// Returns an empty string for keys we deliberately skip (arrows, Fn keys,
/// pure Ctrl combos like Ctrl-C that don't produce printable output).
unsafe fn decode_key(vk: u32, scan: u32) -> String {
    // ── Special keys with explicit labels ────────────────────────────────
    match vk {
        0x0D => return "\n".into(),         // Enter — store as real newline
        0x08 => return "[⌫]".into(),        // Backspace
        0x09 => return "[⇥]".into(),        // Tab
        0x1B => return "[Esc]".into(),      // Escape
        0x2E => return "[Del]".into(),      // Delete
        0x20 => return " ".into(),          // Space
        0x5B | 0x5C => return "[⊞]".into(), // Left / Right Win
        // Keys we don't care to log
        0x25..=0x28 => return String::new(), // Arrow keys
        0x70..=0x87 => return String::new(), // F1-F24
        0x2C => return String::new(),        // Print Screen
        0x91 | 0x13 => return String::new(), // Scroll Lock, Pause
        _ => {}
    }

    // ── Suppress pure Ctrl shortcuts (Ctrl+C, Ctrl+V, etc.) ──────────────
    // AltGr is encoded as Ctrl+RightAlt; allow that through.
    let ctrl = (GetAsyncKeyState(i32::from(VK_CONTROL.0)) as u16) >> 15 != 0;
    let altgr = (GetAsyncKeyState(i32::from(VK_RMENU.0)) as u16) >> 15 != 0;
    if ctrl && !altgr {
        return String::new();
    }

    // ── Build keyboard state for ToUnicodeEx ─────────────────────────────
    let mut ks = [0u8; 256];

    // Shift
    if (GetAsyncKeyState(i32::from(VK_SHIFT.0)) as u16) >> 15 != 0 {
        ks[VK_SHIFT.0 as usize] = 0x80;
    }
    // CapsLock — toggle state lives in low bit
    if (GetAsyncKeyState(i32::from(VK_CAPITAL.0)) as u16) & 1 != 0 {
        ks[VK_CAPITAL.0 as usize] = 0x01;
    }
    // AltGr (Right Alt) = Ctrl + Alt for ToUnicode
    if altgr {
        ks[VK_CONTROL.0 as usize] = 0x80;
        ks[VK_MENU.0 as usize] = 0x80;
        ks[VK_RMENU.0 as usize] = 0x80;
    }

    let mut buf = [0u16; 4];
    let layout = GetKeyboardLayout(0);
    let n = ToUnicodeEx(vk, scan, &ks, &mut buf, 0, Some(layout));

    if n > 0 {
        let s: String = String::from_utf16_lossy(&buf[..n as usize])
            .chars()
            .filter(|c| !c.is_control()) // strip residual control chars
            .collect();
        if !s.is_empty() {
            return s;
        }
    }

    String::new()
}

// ─── Public entry point ───────────────────────────────────────────────────────

/// Install the keyboard hook and start background threads / tasks.
///
/// All [`InputEvent`]s (keystrokes + AFK transitions) are delivered on
/// `out_tx`. Hook generations stop and restart with local authorization.
pub fn start(out_tx: Sender<InputEvent>) -> anyhow::Result<()> {
    tokio::spawn(run_afk_watcher(out_tx.clone()));
    std::thread::Builder::new()
        .name("keyboard-supervisor".into())
        .spawn(move || {
            let mut watch = GrantWatch::default();
            loop {
                let Some(generation) = crate::permissions::Generation::capture(
                    crate::permissions::Module::KeyboardText,
                ) else {
                    watch.wait();
                    continue;
                };
                let lease = crate::permissions::WorkerLease::new(generation);
                let (raw_tx, raw_rx) = std::sync::mpsc::sync_channel::<String>(512);
                let (thread_id_tx, thread_id_rx) = std::sync::mpsc::channel();
                let tx = out_tx.clone();
                let decoder = std::thread::spawn(move || run_decoder(raw_rx, tx, generation));
                let hook = std::thread::Builder::new()
                    .name("keyboard-hook".into())
                    .spawn(move || run_hook(raw_tx, &thread_id_tx));
                if let Ok(hook) = hook {
                    // The sender is dropped without a value when the hook could not be set.
                    if let Ok(thread_id) = thread_id_rx.recv() {
                        while generation.valid_fresh() && !hook.is_finished() {
                            watch.wait();
                        }
                        let _ =
                            unsafe { PostThreadMessageW(thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
                    }
                    let _ = hook.join();
                }
                let _ = decoder.join();
                drop(lease);
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        })?;
    Ok(())
}

/// Hold the hook until `WM_QUIT`. The hook callback runs inside `GetMessageW`, so keys are
/// answered at once and the thread does not wake otherwise.
fn run_hook(
    raw_tx: std::sync::mpsc::SyncSender<String>,
    thread_id_tx: &std::sync::mpsc::Sender<u32>,
) {
    unsafe {
        // Typing waits for this thread, also while something else keeps every core busy.
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        let mut msg = MSG::default();
        // Creates the message queue, so a WM_QUIT posted right away is not lost.
        let _ = PeekMessageW(&raw mut msg, None, 0, 0, PM_NOREMOVE);
        HOOK_TX.with(|c| *c.borrow_mut() = Some(raw_tx));
        if let Ok(hook) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), None, 0) {
            HOOK_TLS.with(|c| c.set(Some(hook)));
            if thread_id_tx.send(GetCurrentThreadId()).is_ok() {
                // 0 is WM_QUIT, -1 an error.
                while GetMessageW(&raw mut msg, None, 0, 0).0 > 0 {
                    let _ = TranslateMessage(&raw const msg);
                    DispatchMessageW(&raw const msg);
                }
            }
            let _ = UnhookWindowsHookEx(hook);
            HOOK_TLS.with(|c| c.set(None));
        }
        HOOK_TX.with(|c| *c.borrow_mut() = None);
    }
}

/// Sleeps until the grant store may have changed. The store is replaced by a rename, which
/// signals a change notification on its directory; the timeout covers anything else.
#[derive(Default)]
struct GrantWatch(Option<HANDLE>);

impl GrantWatch {
    fn wait(&mut self) {
        const FALLBACK_MS: u32 = 1_000;
        let Some(handle) = self.0 else {
            let dir = HSTRING::from(crate::config::config_dir().as_os_str());
            self.0 =
                unsafe { FindFirstChangeNotificationW(&dir, false, FILE_NOTIFY_CHANGE_FILE_NAME) }
                    .ok();
            // Returns at once when opened: a change just before that is not signalled.
            if self.0.is_none() {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            return;
        };
        let watching = match unsafe { WaitForSingleObject(handle, FALLBACK_MS) } {
            WAIT_TIMEOUT => true,
            WAIT_OBJECT_0 => unsafe { FindNextChangeNotification(handle) }.is_ok(),
            _ => false,
        };
        if !watching {
            let _ = unsafe { FindCloseChangeNotification(handle) };
            self.0 = None;
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
}

// ─── Decoder thread ───────────────────────────────────────────────────────────

fn run_decoder(
    raw_rx: std::sync::mpsc::Receiver<String>,
    out_tx: Sender<InputEvent>,
    generation: crate::permissions::Generation,
) {
    use std::time::{Duration, Instant};

    let mut buf = String::new();
    let mut cur_app = String::new();
    let mut cur_app_display = String::new();
    let mut cur_win = String::new();
    let mut cur_context_generation = None;
    let timeout = Duration::from_secs(FLUSH_TIMEOUT_SECS);
    let mut last_key = Instant::now();

    loop {
        if !generation.valid() {
            break;
        }
        // Nothing buffered means nothing to flush: sleep until a key arrives or the hook ends.
        let next = if buf.is_empty() {
            raw_rx
                .recv()
                .map_err(|_| std::sync::mpsc::RecvTimeoutError::Disconnected)
        } else {
            raw_rx.recv_timeout(timeout)
        };
        match next {
            Ok(ch) => {
                if !crate::permissions::allowed(crate::permissions::Module::KeyboardText) {
                    buf.clear();
                    continue;
                }
                last_key = Instant::now();
                let context_generation = crate::permissions::Generation::capture_cached(
                    crate::permissions::Module::WindowActivity,
                );
                let (app, app_display, win) = foreground_window_info();

                // Window context changed → flush previous buffer first.
                if !buf.is_empty()
                    && (app != cur_app
                        || win != cur_win
                        || context_generation != cur_context_generation)
                {
                    emit(
                        &buf,
                        &cur_app,
                        &cur_app_display,
                        &cur_win,
                        &out_tx,
                        generation,
                        cur_context_generation,
                    );
                    buf.clear();
                }
                cur_context_generation = context_generation;
                cur_app = app;
                cur_app_display = app_display;
                cur_win = win;

                buf.push_str(&ch);

                // Flush when the buffer is large enough.
                if buf.len() >= FLUSH_CHARS {
                    emit(
                        &buf,
                        &cur_app,
                        &cur_app_display,
                        &cur_win,
                        &out_tx,
                        generation,
                        cur_context_generation,
                    );
                    buf.clear();
                }
            }

            // 5-second silence: flush what we have so keys appear promptly.
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if !buf.is_empty() && last_key.elapsed() >= timeout {
                    emit(
                        &buf,
                        &cur_app,
                        &cur_app_display,
                        &cur_win,
                        &out_tx,
                        generation,
                        cur_context_generation,
                    );
                    buf.clear();
                }
            }

            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn emit(
    text: &str,
    app: &str,
    app_display: &str,
    win: &str,
    tx: &Sender<InputEvent>,
    generation: crate::permissions::Generation,
    context_generation: Option<crate::permissions::Generation>,
) {
    if !crate::permissions::allowed(crate::permissions::Module::KeyboardText) {
        return;
    }
    // Best-effort: never block input threads. If the queue is full, drop the burst.
    if !generation.valid() {
        return;
    }
    let context_ok = context_generation.is_some_and(|g| g.valid());
    let _ = tx.try_send(InputEvent::Keys {
        generation,
        context_generation,
        text: text.to_owned(),
        app: if context_ok {
            app.to_owned()
        } else {
            String::new()
        },
        app_display: if context_ok {
            app_display.to_owned()
        } else {
            String::new()
        },
        window: if context_ok {
            win.to_owned()
        } else {
            String::new()
        },
        ts: unix_ts(),
    });
}

// ─── AFK watcher ─────────────────────────────────────────────────────────────

/// Polls `GetLastInputInfo` every second.
///
/// Detects idle → active and active → idle transitions without needing
/// `GetTickCount` — just compares the `dwTime` tick for changes.
async fn run_afk_watcher(out_tx: Sender<InputEvent>) {
    use std::time::Instant;
    use tokio::time::{interval, Duration, MissedTickBehavior};

    let mut ticker = interval(Duration::from_secs(1));
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);

    let mut was_afk = false;
    let mut previous_generation = None;
    let mut last_input_tick = 0u32;
    let mut last_input_mono = Instant::now();

    loop {
        ticker.tick().await;
        if !crate::permissions::allowed(crate::permissions::Module::IdleActivity) {
            was_afk = false;
            last_input_mono = Instant::now();
            continue;
        }

        let Some(generation) = crate::permissions::Generation::capture_cached(
            crate::permissions::Module::IdleActivity,
        ) else {
            continue;
        };
        if previous_generation != Some(generation) {
            was_afk = false;
            last_input_tick = 0;
            last_input_mono = Instant::now();
            previous_generation = Some(generation);
        }
        let _lease = crate::permissions::WorkerLease::new(generation);
        let dw_time = unsafe {
            let mut lii = LASTINPUTINFO {
                cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
                dwTime: 0,
            };
            let _ = GetLastInputInfo(&raw mut lii);
            lii.dwTime
        };

        if dw_time == last_input_tick {
            let idle_secs = last_input_mono.elapsed().as_secs();
            if idle_secs >= AFK_THRESHOLD_SECS && !was_afk {
                was_afk = true;
                let _ = out_tx.try_send(InputEvent::Afk {
                    idle_secs,
                    generation,
                });
            }
        } else {
            // Any input (keyboard or mouse) resets the idle clock.
            last_input_tick = dw_time;
            last_input_mono = Instant::now();

            if was_afk {
                was_afk = false;
                let _ = out_tx.try_send(InputEvent::Active { generation });
            }
        }
    }
}

// ─── Helpers ─────────────────────────────────────────────────────────────────

/// Return `(exe_basename, app_display_name, window_title)` for the current
/// foreground window.
fn foreground_window_info() -> (String, String, String) {
    if !crate::permissions::allowed(crate::permissions::Module::WindowActivity) {
        return Default::default();
    }
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return (String::new(), String::new(), String::new());
        }

        // Title
        let mut title_buf = [0u16; 512];
        let title_len = GetWindowTextW(hwnd, &mut title_buf) as usize;
        let title = String::from_utf16_lossy(&title_buf[..title_len]);

        // PID → process image name
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&raw mut pid));
        let (app, app_display) = if pid != 0 {
            match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                Ok(handle) => {
                    let mut buf = [0u16; 1024];
                    let mut size = buf.len() as u32;
                    let ok = QueryFullProcessImageNameW(
                        handle,
                        PROCESS_NAME_FORMAT(0),
                        PWSTR(buf.as_mut_ptr()),
                        &raw mut size,
                    );
                    let _ = CloseHandle(handle);
                    if ok.is_ok() {
                        let full_path = String::from_utf16_lossy(&buf[..size as usize]);
                        let app = full_path
                            .rsplit(['\\', '/'])
                            .next()
                            .unwrap_or("")
                            .to_string();
                        let app_display =
                            super::app_display::app_display_name_from_full_path(&full_path);
                        (app, app_display)
                    } else {
                        (String::new(), String::new())
                    }
                }
                Err(_) => (String::new(), String::new()),
            }
        } else {
            (String::new(), String::new())
        };

        (app, app_display, title)
    }
}

#[inline]
fn unix_ts() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
