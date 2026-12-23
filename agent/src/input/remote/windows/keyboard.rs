//! Typing on Windows with real key presses.
//!
//! A key goes in by its scan code, exactly as from a keyboard, so games, the
//! sign-in screen and UAC prompts all take it. What a key prints depends on the
//! device's layout, which may differ from the viewer's: the viewer also sends the
//! character it saw, and when the device would print something else that character
//! is typed instead.

use anyhow::{ensure, Result};
use enigo::Enigo;
use vantyr_protocol::keys::PhysicalKey;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, GetKeyboardLayout, MapVirtualKeyExW, SendInput, ToUnicodeEx,
    VkKeyScanExW, HKL, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, KEYEVENTF_UNICODE,
    MAPVK_VK_TO_VSC_EX, MAPVK_VSC_TO_VK_EX, VIRTUAL_KEY, VK_CAPITAL, VK_CONTROL, VK_LCONTROL,
    VK_LMENU, VK_LWIN, VK_MENU, VK_NUMLOCK, VK_PAUSE, VK_RCONTROL, VK_RMENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

const SCAN_ENTER: u16 = 0x1C;
const SCAN_TAB: u16 = 0x0F;
const SCAN_SHIFT: u16 = 0x2A;
const SCAN_CONTROL: u16 = 0x1D;
const SCAN_ALT_GR: u16 = 0xE038;
/// `Pause` has no plain scan code; it is sent by its virtual key.
const SCAN_PAUSE: u16 = 0xE11D;

/// Keys held on the device, and what each one is there.
#[derive(Default)]
pub struct Keyboard {
    /// `None`: the character was typed at once, so there is nothing to release.
    held: Vec<(PhysicalKey, Option<u16>)>,
}

impl Keyboard {
    /// Press `key`, on which the viewer saw `printed` (`altgr`: with AltGr). A
    /// repeat presses it again.
    pub fn press(
        &mut self,
        _enigo: &mut Enigo,
        key: PhysicalKey,
        printed: Option<char>,
        altgr: bool,
    ) -> Result<()> {
        let scan = match printed {
            Some(c) => Layout::current().resolve(key.scan, c, altgr),
            None => Some(key.scan),
        };
        match (scan, printed) {
            (Some(scan), _) => send(&[scan_event(scan, true)])?,
            (None, Some(c)) => type_char(&Layout::current(), c)?,
            (None, None) => {}
        }
        self.held.retain(|(held, _)| *held != key);
        self.held.push((key, scan));
        Ok(())
    }

    pub fn release(&mut self, _enigo: &mut Enigo, key: PhysicalKey) -> Result<()> {
        // A key this session never pressed is still released: the viewer may have
        // taken over from another one.
        let scan = match self.held.iter().find(|(held, _)| *held == key) {
            Some((_, scan)) => *scan,
            None => Some(key.scan),
        };
        if let Some(scan) = scan {
            send(&[scan_event(scan, false)])?;
        }
        self.held.retain(|(held, _)| *held != key);
        Ok(())
    }

    /// Release everything; keys whose release failed stay for another try.
    pub fn release_all(&mut self, _enigo: &mut Enigo) {
        self.held
            .retain(|(_, scan)| scan.is_some_and(|scan| send(&[scan_event(scan, false)]).is_err()));
    }

    pub fn is_idle(&self) -> bool {
        self.held.is_empty()
    }
}

/// Type `text` as key presses where the layout has them, else as characters.
pub fn type_text(text: &str) -> Result<()> {
    let layout = Layout::current();
    for c in text.replace("\r\n", "\n").chars() {
        match c {
            '\n' | '\r' => tap(SCAN_ENTER, &[])?,
            '\t' => tap(SCAN_TAB, &[])?,
            c => type_char(&layout, c)?,
        }
    }
    Ok(())
}

fn type_char(layout: &Layout, c: char) -> Result<()> {
    // Held modifiers would turn the character into a shortcut.
    if !layout.shift && layout.commands.is_empty() {
        if let Some((scan, mods)) = layout.keys_for(c) {
            return tap(scan, mods);
        }
    }
    let held = &layout.commands;
    let mut events: Vec<INPUT> = held.iter().map(|&m| scan_event(m, false)).collect();
    for unit in c.encode_utf16(&mut [0; 2]) {
        events.push(event(0, *unit, KEYEVENTF_UNICODE));
        events.push(event(0, *unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
    }
    events.extend(held.iter().map(|&m| scan_event(m, true)));
    send(&events)
}

fn tap(scan: u16, mods: &[u16]) -> Result<()> {
    let mut events: Vec<INPUT> = mods.iter().map(|&m| scan_event(m, true)).collect();
    events.push(scan_event(scan, true));
    events.push(scan_event(scan, false));
    events.extend(mods.iter().rev().map(|&m| scan_event(m, false)));
    send(&events)
}

/// Keys that make a shortcut of any other, with their scan codes.
const COMMAND_KEYS: [(VIRTUAL_KEY, u16); 6] = [
    (VK_LCONTROL, SCAN_CONTROL),
    (VK_RCONTROL, 0xE01D),
    (VK_LMENU, 0x38),
    (VK_RMENU, SCAN_ALT_GR),
    (VK_LWIN, 0xE05B),
    (VK_RWIN, 0xE05C),
];

/// The keyboard as the window being typed into has it: layout and key state.
struct Layout {
    hkl: HKL,
    shift: bool,
    /// Scan codes of the [`COMMAND_KEYS`] that are down.
    commands: Vec<u16>,
    caps: bool,
    num: bool,
}

impl Layout {
    fn current() -> Self {
        let down = |vk: VIRTUAL_KEY| unsafe { GetAsyncKeyState(i32::from(vk.0)) } < 0;
        let toggled = |vk: VIRTUAL_KEY| unsafe { GetKeyState(i32::from(vk.0)) } & 1 != 0;
        Self {
            hkl: unsafe {
                GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), None))
            },
            shift: down(VK_SHIFT),
            commands: COMMAND_KEYS
                .into_iter()
                .filter_map(|(vk, scan)| down(vk).then_some(scan))
                .collect(),
            caps: toggled(VK_CAPITAL),
            num: toggled(VK_NUMLOCK),
        }
    }

    /// The scan code to press so that a key the viewer saw as `c` does the same
    /// here, or `None` when no single key does and `c` must be typed.
    fn resolve(&self, scan: u16, c: char, altgr: bool) -> Option<u16> {
        if !self.commands.is_empty() && !altgr {
            // Ctrl+C is the key that prints C on this layout, wherever it is.
            return Some(self.keys_for(c).map_or(scan, |(scan, _)| scan));
        }
        (self.printed(scan, self.shift, altgr) == Some(c)).then_some(scan)
    }

    /// What `scan` prints with these modifiers, dead keys aside.
    fn printed(&self, scan: u16, shift: bool, altgr: bool) -> Option<char> {
        let vk = unsafe { MapVirtualKeyExW(u32::from(scan), MAPVK_VSC_TO_VK_EX, Some(self.hkl)) };
        if vk == 0 {
            return None;
        }
        let mut state = [0u8; 256];
        for (vk, down) in [(VK_SHIFT, shift), (VK_CONTROL, altgr), (VK_MENU, altgr)] {
            state[usize::from(vk.0)] = if down { 0x80 } else { 0 };
        }
        state[usize::from(VK_CAPITAL.0)] = u8::from(self.caps);
        state[usize::from(VK_NUMLOCK.0)] = u8::from(self.num);
        let mut out = [0u16; 8];
        // Flag 4: do not disturb a dead key the person at the device just pressed.
        let n = unsafe { ToUnicodeEx(vk, u32::from(scan), &state, &mut out, 4, Some(self.hkl)) };
        let printed = out.get(..usize::try_from(n).ok()?)?;
        let mut chars = char::decode_utf16(printed.iter().copied());
        let first = chars.next()?.ok()?;
        chars.next().is_none().then_some(first)
    }

    /// The key, and the modifiers to hold with it, that print `c`.
    fn keys_for(&self, c: char) -> Option<(u16, &'static [u16])> {
        let mut units = [0; 2];
        let [unit] = *c.encode_utf16(&mut units) else {
            return None;
        };
        let vk = unsafe { VkKeyScanExW(unit, self.hkl) };
        if vk == -1 {
            return None;
        }
        let vk = u32::from(vk as u16 & 0xFF);
        let scan = unsafe { MapVirtualKeyExW(vk, MAPVK_VK_TO_VSC_EX, Some(self.hkl)) } as u16;
        const COMBINATIONS: [(bool, bool, &[u16]); 4] = [
            (false, false, &[]),
            (true, false, &[SCAN_SHIFT]),
            (false, true, &[SCAN_CONTROL, SCAN_ALT_GR]),
            (true, true, &[SCAN_SHIFT, SCAN_CONTROL, SCAN_ALT_GR]),
        ];
        COMBINATIONS
            .into_iter()
            .find(|&(shift, altgr, _)| self.printed(scan, shift, altgr) == Some(c))
            .map(|(_, _, mods)| (scan, mods))
    }
}

fn scan_event(scan: u16, down: bool) -> INPUT {
    let up = if down {
        KEYBD_EVENT_FLAGS(0)
    } else {
        KEYEVENTF_KEYUP
    };
    if scan == SCAN_PAUSE {
        return event(VK_PAUSE.0, 0, up);
    }
    let extended = if scan & 0xFF00 == 0xE000 {
        KEYEVENTF_EXTENDEDKEY
    } else {
        KEYBD_EVENT_FLAGS(0)
    };
    event(0, scan & 0xFF, KEYEVENTF_SCANCODE | extended | up)
}

fn event(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send(events: &[INPUT]) -> Result<()> {
    let sent = unsafe { SendInput(events, std::mem::size_of::<INPUT>() as i32) };
    ensure!(
        sent as usize == events.len(),
        "Windows refused the input: {}",
        windows::core::Error::from_thread()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use vantyr_protocol::keys::physical_key;

    /// The layout of the machine running the tests, with no modifiers down.
    fn layout() -> Layout {
        Layout {
            hkl: unsafe { GetKeyboardLayout(0) },
            shift: false,
            commands: Vec::new(),
            caps: false,
            num: true,
        }
    }

    #[test]
    fn every_typed_character_maps_back_to_itself() {
        let layout = layout();
        for c in "aZ5 !/".chars() {
            let (scan, mods) = layout.keys_for(c).unwrap_or_else(|| panic!("{c}"));
            let shift = mods.contains(&SCAN_SHIFT);
            assert_eq!(layout.printed(scan, shift, mods.len() > 1), Some(c));
        }
        assert_eq!(layout.keys_for('漢'), None);
        assert_eq!(layout.keys_for('😀'), None);
    }

    #[test]
    fn caps_lock_flips_the_shift_a_letter_needs() {
        let layout = Layout {
            caps: true,
            ..layout()
        };
        assert_eq!(layout.keys_for('a').unwrap().1, [SCAN_SHIFT]);
        assert_eq!(layout.keys_for('A').unwrap().1, [] as [u16; 0]);
    }

    #[test]
    fn a_character_the_key_does_not_print_is_typed_instead() {
        let layout = layout();
        let a = layout.keys_for('a').unwrap().0;
        assert_eq!(layout.resolve(a, 'a', false), Some(a));
        assert_eq!(layout.resolve(a, 'é', false), None);
        // The browser believes Caps Lock is on, the device disagrees.
        assert_eq!(layout.resolve(a, 'A', false), None);
        let ctrl = Layout {
            commands: vec![SCAN_CONTROL],
            ..layout
        };
        let q = physical_key("KeyQ").unwrap().scan;
        assert_eq!(ctrl.resolve(q, 'a', false), Some(a));
        assert_eq!(ctrl.resolve(q, '√', false), Some(q));
    }
}
