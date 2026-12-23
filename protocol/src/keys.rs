//! Physical keyboard keys: the names browsers use (`KeyboardEvent.code`) and
//! the hardware codes both agents inject. The server accepts exactly these names.

/// One key on the keyboard, whatever its layout prints on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhysicalKey {
    /// `KeyboardEvent.code`, e.g. `KeyA`.
    pub code: &'static str,
    /// PC scan code (set 1); extended keys carry their `0xE0` prefix in the high
    /// byte. `Pause` alone has an `0xE1` sequence and no plain scan code.
    pub scan: u16,
    /// Linux input event code (`KEY_*`); an X11 keycode is this plus 8.
    pub evdev: u16,
}

/// The key a browser calls `code`.
pub fn physical_key(code: &str) -> Option<PhysicalKey> {
    KEYS.iter().copied().find(|key| key.code == code)
}

const fn key(code: &'static str, scan: u16, evdev: u16) -> PhysicalKey {
    PhysicalKey { code, scan, evdev }
}

#[rustfmt::skip]
const KEYS: &[PhysicalKey] = &[
    key("Escape", 0x01, 1),
    key("Digit1", 0x02, 2),
    key("Digit2", 0x03, 3),
    key("Digit3", 0x04, 4),
    key("Digit4", 0x05, 5),
    key("Digit5", 0x06, 6),
    key("Digit6", 0x07, 7),
    key("Digit7", 0x08, 8),
    key("Digit8", 0x09, 9),
    key("Digit9", 0x0A, 10),
    key("Digit0", 0x0B, 11),
    key("Minus", 0x0C, 12),
    key("Equal", 0x0D, 13),
    key("Backspace", 0x0E, 14),
    key("Tab", 0x0F, 15),
    key("KeyQ", 0x10, 16),
    key("KeyW", 0x11, 17),
    key("KeyE", 0x12, 18),
    key("KeyR", 0x13, 19),
    key("KeyT", 0x14, 20),
    key("KeyY", 0x15, 21),
    key("KeyU", 0x16, 22),
    key("KeyI", 0x17, 23),
    key("KeyO", 0x18, 24),
    key("KeyP", 0x19, 25),
    key("BracketLeft", 0x1A, 26),
    key("BracketRight", 0x1B, 27),
    key("Enter", 0x1C, 28),
    key("ControlLeft", 0x1D, 29),
    key("KeyA", 0x1E, 30),
    key("KeyS", 0x1F, 31),
    key("KeyD", 0x20, 32),
    key("KeyF", 0x21, 33),
    key("KeyG", 0x22, 34),
    key("KeyH", 0x23, 35),
    key("KeyJ", 0x24, 36),
    key("KeyK", 0x25, 37),
    key("KeyL", 0x26, 38),
    key("Semicolon", 0x27, 39),
    key("Quote", 0x28, 40),
    key("Backquote", 0x29, 41),
    key("ShiftLeft", 0x2A, 42),
    key("Backslash", 0x2B, 43),
    key("KeyZ", 0x2C, 44),
    key("KeyX", 0x2D, 45),
    key("KeyC", 0x2E, 46),
    key("KeyV", 0x2F, 47),
    key("KeyB", 0x30, 48),
    key("KeyN", 0x31, 49),
    key("KeyM", 0x32, 50),
    key("Comma", 0x33, 51),
    key("Period", 0x34, 52),
    key("Slash", 0x35, 53),
    key("ShiftRight", 0x36, 54),
    key("NumpadMultiply", 0x37, 55),
    key("AltLeft", 0x38, 56),
    key("Space", 0x39, 57),
    key("CapsLock", 0x3A, 58),
    key("F1", 0x3B, 59),
    key("F2", 0x3C, 60),
    key("F3", 0x3D, 61),
    key("F4", 0x3E, 62),
    key("F5", 0x3F, 63),
    key("F6", 0x40, 64),
    key("F7", 0x41, 65),
    key("F8", 0x42, 66),
    key("F9", 0x43, 67),
    key("F10", 0x44, 68),
    key("NumLock", 0x45, 69),
    key("ScrollLock", 0x46, 70),
    key("Numpad7", 0x47, 71),
    key("Numpad8", 0x48, 72),
    key("Numpad9", 0x49, 73),
    key("NumpadSubtract", 0x4A, 74),
    key("Numpad4", 0x4B, 75),
    key("Numpad5", 0x4C, 76),
    key("Numpad6", 0x4D, 77),
    key("NumpadAdd", 0x4E, 78),
    key("Numpad1", 0x4F, 79),
    key("Numpad2", 0x50, 80),
    key("Numpad3", 0x51, 81),
    key("Numpad0", 0x52, 82),
    key("NumpadDecimal", 0x53, 83),
    key("IntlBackslash", 0x56, 86),
    key("F11", 0x57, 87),
    key("F12", 0x58, 88),
    key("NumpadEqual", 0x59, 117),
    key("F13", 0x64, 183),
    key("F14", 0x65, 184),
    key("F15", 0x66, 185),
    key("F16", 0x67, 186),
    key("F17", 0x68, 187),
    key("F18", 0x69, 188),
    key("F19", 0x6A, 189),
    key("F20", 0x6B, 190),
    key("F21", 0x6C, 191),
    key("F22", 0x6D, 192),
    key("F23", 0x6E, 193),
    key("F24", 0x76, 194),
    key("KanaMode", 0x70, 93),
    key("IntlRo", 0x73, 89),
    key("Convert", 0x79, 92),
    key("NonConvert", 0x7B, 94),
    key("IntlYen", 0x7D, 124),
    key("MediaTrackPrevious", 0xE010, 165),
    key("MediaTrackNext", 0xE019, 163),
    key("NumpadEnter", 0xE01C, 96),
    key("ControlRight", 0xE01D, 97),
    key("AudioVolumeMute", 0xE020, 113),
    key("MediaPlayPause", 0xE022, 164),
    key("MediaStop", 0xE024, 166),
    key("AudioVolumeDown", 0xE02E, 114),
    key("AudioVolumeUp", 0xE030, 115),
    key("NumpadDivide", 0xE035, 98),
    key("PrintScreen", 0xE037, 99),
    key("AltRight", 0xE038, 100),
    key("Home", 0xE047, 102),
    key("ArrowUp", 0xE048, 103),
    key("PageUp", 0xE049, 104),
    key("ArrowLeft", 0xE04B, 105),
    key("ArrowRight", 0xE04D, 106),
    key("End", 0xE04F, 107),
    key("ArrowDown", 0xE050, 108),
    key("PageDown", 0xE051, 109),
    key("Insert", 0xE052, 110),
    key("Delete", 0xE053, 111),
    key("MetaLeft", 0xE05B, 125),
    key("MetaRight", 0xE05C, 126),
    key("ContextMenu", 0xE05D, 127),
    key("Pause", 0xE11D, 119),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_unique_and_found_by_name() {
        for (i, a) in KEYS.iter().enumerate() {
            for b in &KEYS[i + 1..] {
                assert!(
                    a.code != b.code && a.scan != b.scan && a.evdev != b.evdev,
                    "{a:?} {b:?}"
                );
            }
            assert_eq!(physical_key(a.code), Some(*a));
        }
        assert_eq!(physical_key("KeyC").unwrap().scan, 0x2E);
        assert_eq!(physical_key("KeyC").unwrap().evdev, 46);
        assert_eq!(physical_key("keyc"), None);
    }
}
