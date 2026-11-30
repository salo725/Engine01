//! Host-key names to PS/2 set-1 make codes (for the i8042 path) and
//! Android evdev codes (for the enginehelper path).

/// A set-1 make code plus whether it needs the 0xE0 extended prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Set1Code {
    pub make: u8,
    pub extended: bool,
}

/// Translate a logical key name into a PS/2 set-1 make code.
///
/// Names follow the egui-style conventions the UI produces:
/// `KeyA`..`KeyZ`, `Digit0`..`Digit9`, `Space`, `Enter`, `Escape`, `Tab`,
/// `Backspace`, `ArrowLeft`.., `Home`, `End`, `PageUp`, `PageDown`,
/// `Insert`, `Delete`, `ShiftLeft`, `ShiftRight`, `ControlLeft`,
/// `ControlRight`, `AltLeft`, `AltRight`, `F1`..`F12`, punctuation names,
/// and `MouseLeft`/`MouseRight`/`MouseMiddle` (which have no scancodes and
/// return `None`).
pub fn set1_make(logical: &str) -> Option<Set1Code> {
    let (make, extended) = match logical {
        "KeyA" => (0x1E, false),
        "KeyB" => (0x30, false),
        "KeyC" => (0x2E, false),
        "KeyD" => (0x20, false),
        "KeyE" => (0x12, false),
        "KeyF" => (0x21, false),
        "KeyG" => (0x22, false),
        "KeyH" => (0x23, false),
        "KeyI" => (0x17, false),
        "KeyJ" => (0x24, false),
        "KeyK" => (0x25, false),
        "KeyL" => (0x26, false),
        "KeyM" => (0x32, false),
        "KeyN" => (0x31, false),
        "KeyO" => (0x18, false),
        "KeyP" => (0x19, false),
        "KeyQ" => (0x10, false),
        "KeyR" => (0x13, false),
        "KeyS" => (0x1F, false),
        "KeyT" => (0x14, false),
        "KeyU" => (0x15, false),
        "KeyV" => (0x16, false),
        "KeyW" => (0x2F, false),
        "KeyX" => (0x11, false),
        "KeyY" => (0x2D, false),
        "KeyZ" => (0x2C, false),
        "Digit1" => (0x02, false),
        "Digit2" => (0x03, false),
        "Digit3" => (0x04, false),
        "Digit4" => (0x05, false),
        "Digit5" => (0x06, false),
        "Digit6" => (0x07, false),
        "Digit7" => (0x08, false),
        "Digit8" => (0x09, false),
        "Digit9" => (0x0A, false),
        "Digit0" => (0x0B, false),
        "Minus" => (0x0C, false),
        "Equal" => (0x0D, false),
        "BracketLeft" => (0x1A, false),
        "BracketRight" => (0x1B, false),
        "Backslash" => (0x2B, false),
        "Semicolon" => (0x27, false),
        "Quote" => (0x28, false),
        "Backquote" => (0x29, false),
        "Comma" => (0x33, false),
        "Period" => (0x34, false),
        "Slash" => (0x35, false),
        "CapsLock" => (0x3A, false),
        "Space" => (0x39, false),
        "Enter" => (0x1C, false),
        "Escape" => (0x01, false),
        "Tab" => (0x0F, false),
        "Backspace" => (0x0E, false),
        "ShiftLeft" => (0x2A, false),
        "ShiftRight" => (0x36, false),
        "ControlLeft" => (0x1D, false),
        "ControlRight" => (0x1D, true),
        "AltLeft" => (0x38, false),
        "AltRight" => (0x38, true),
        "F1" => (0x3B, false),
        "F2" => (0x3C, false),
        "F3" => (0x3D, false),
        "F4" => (0x3E, false),
        "F5" => (0x3F, false),
        "F6" => (0x40, false),
        "F7" => (0x41, false),
        "F8" => (0x42, false),
        "F9" => (0x43, false),
        "F10" => (0x44, false),
        "F11" => (0x57, false),
        "F12" => (0x58, false),
        "ArrowLeft" => (0x4B, true),
        "ArrowRight" => (0x4D, true),
        "ArrowUp" => (0x48, true),
        "ArrowDown" => (0x50, true),
        "Home" => (0x47, true),
        "End" => (0x4F, true),
        "PageUp" => (0x49, true),
        "PageDown" => (0x51, true),
        "Insert" => (0x52, true),
        "Delete" => (0x53, true),
        "NumLock" => (0x45, false),
        _ => return None,
    };
    Some(Set1Code { make, extended })
}

/// Linux evdev codes used by the enginehelper uinput keyboard.
pub fn evdev_code(logical: &str) -> Option<u16> {
    Some(match logical {
        "KeyA" => 30,
        "KeyB" => 48,
        "KeyC" => 46,
        "KeyD" => 32,
        "KeyE" => 18,
        "KeyF" => 33,
        "KeyG" => 34,
        "KeyH" => 35,
        "KeyI" => 23,
        "KeyJ" => 36,
        "KeyK" => 37,
        "KeyL" => 38,
        "KeyM" => 50,
        "KeyN" => 49,
        "KeyO" => 24,
        "KeyP" => 25,
        "KeyQ" => 16,
        "KeyR" => 19,
        "KeyS" => 31,
        "KeyT" => 20,
        "KeyU" => 22,
        "KeyV" => 47,
        "KeyW" => 17,
        "KeyX" => 45,
        "KeyY" => 21,
        "KeyZ" => 44,
        "Digit1" => 2,
        "Digit2" => 3,
        "Digit3" => 4,
        "Digit4" => 5,
        "Digit5" => 6,
        "Digit6" => 7,
        "Digit7" => 8,
        "Digit8" => 9,
        "Digit9" => 10,
        "Digit0" => 11,
        "Minus" => 12,
        "Equal" => 13,
        "BracketLeft" => 26,
        "BracketRight" => 27,
        "Backslash" => 43,
        "Semicolon" => 39,
        "Quote" => 40,
        "Backquote" => 41,
        "Comma" => 51,
        "Period" => 52,
        "Slash" => 53,
        "CapsLock" => 58,
        "Space" => 57,
        "Enter" => 28,
        "Escape" => 1,
        "Tab" => 15,
        "Backspace" => 14,
        "ShiftLeft" => 42,
        "ShiftRight" => 54,
        "ControlLeft" => 29,
        "ControlRight" => 97,
        "AltLeft" => 56,
        "AltRight" => 100,
        "F1" => 59,
        "F2" => 60,
        "F3" => 61,
        "F4" => 62,
        "F5" => 63,
        "F6" => 64,
        "F7" => 65,
        "F8" => 66,
        "F9" => 67,
        "F10" => 68,
        "F11" => 87,
        "F12" => 88,
        "ArrowLeft" => 105,
        "ArrowRight" => 106,
        "ArrowUp" => 103,
        "ArrowDown" => 108,
        "Home" => 102,
        "End" => 107,
        "PageUp" => 104,
        "PageDown" => 109,
        "Insert" => 110,
        "Delete" => 111,
        "NumLock" => 69,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_and_modifiers() {
        assert_eq!(
            set1_make("KeyA"),
            Some(Set1Code {
                make: 0x1E,
                extended: false
            })
        );
        assert_eq!(
            set1_make("ArrowLeft"),
            Some(Set1Code {
                make: 0x4B,
                extended: true
            })
        );
        assert_eq!(set1_make("MouseLeft"), None);
        assert_eq!(set1_make("NotAKey"), None);
    }

    #[test]
    fn evdev_matches_set1_space() {
        assert_eq!(evdev_code("Space"), Some(57));
        assert_eq!(set1_make("Space").unwrap().make, 0x39);
    }
}
