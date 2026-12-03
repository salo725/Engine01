//! Keyboard shortcuts: the rebindable list kept in the config, and the
//! logical key names the keymap profiles use (`KeyW`, `ArrowUp`,
//! `MouseLeft`...). One table drives both directions, so a binding typed
//! in the settings menu can never drift from what the keymap crate
//! expects.

use crate::config::ShortcutsCfg;
use egui::{Key, Modifiers};

/// Everything the user can bind a key to outside the keymap profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    Fullscreen,
    Pause,
    Screenshot,
    OpenSettings,
    Keymap,
    ToggleCursor,
    Shake,
    Rotate,
    Back,
    Home,
    Recents,
    VolumeUp,
    VolumeDown,
    VolumeMute,
}

impl Action {
    /// Every action, in the order the settings menu lists them.
    pub const ALL: [Action; 14] = [
        Action::Fullscreen,
        Action::Screenshot,
        Action::Pause,
        Action::ToggleCursor,
        Action::Keymap,
        Action::OpenSettings,
        Action::Back,
        Action::Home,
        Action::Recents,
        Action::VolumeUp,
        Action::VolumeDown,
        Action::VolumeMute,
        Action::Shake,
        Action::Rotate,
    ];

    /// Human name.
    pub fn label(self) -> &'static str {
        match self {
            Action::Fullscreen => "Toggle fullscreen",
            Action::Pause => "Pause / resume the Android device",
            Action::Screenshot => "Screenshot",
            Action::OpenSettings => "Open settings",
            Action::Keymap => "Open key mapping",
            Action::ToggleCursor => "Capture / release the mouse",
            Action::Shake => "Shake the device",
            Action::Rotate => "Rotate the screen",
            Action::Back => "Android Back",
            Action::Home => "Android Home",
            Action::Recents => "Recent apps",
            Action::VolumeUp => "Volume up",
            Action::VolumeDown => "Volume down",
            Action::VolumeMute => "Mute",
        }
    }

    /// The binding shipped with the emulator.
    pub fn default_binding(self) -> &'static str {
        match self {
            Action::Fullscreen => "F11",
            Action::Pause => "Ctrl+KeyP",
            Action::Screenshot => "Ctrl+KeyS",
            Action::OpenSettings => "Ctrl+Comma",
            Action::Keymap => "Ctrl+KeyK",
            Action::ToggleCursor => "Backquote",
            Action::Shake => "F9",
            Action::Rotate => "F10",
            Action::Back => "Escape",
            Action::Home => "Ctrl+KeyH",
            Action::Recents => "Ctrl+KeyR",
            Action::VolumeUp => "Ctrl+ArrowUp",
            Action::VolumeDown => "Ctrl+ArrowDown",
            Action::VolumeMute => "Ctrl+KeyM",
        }
    }

    /// Where the binding lives in the config.
    fn field(self, cfg: &ShortcutsCfg) -> &str {
        match self {
            Action::Fullscreen => &cfg.fullscreen,
            Action::Pause => &cfg.pause,
            Action::Screenshot => &cfg.screenshot,
            Action::OpenSettings => &cfg.open_settings,
            Action::Keymap => &cfg.keymap,
            Action::ToggleCursor => &cfg.toggle_cursor,
            Action::Shake => &cfg.shake,
            Action::Rotate => &cfg.rotate,
            Action::Back => &cfg.back,
            Action::Home => &cfg.home,
            Action::Recents => &cfg.recents,
            Action::VolumeUp => &cfg.volume_up,
            Action::VolumeDown => &cfg.volume_down,
            Action::VolumeMute => &cfg.volume_mute,
        }
    }

    /// Write a new binding into the config.
    pub fn set_binding(self, cfg: &mut ShortcutsCfg, binding: &str) {
        let s = match self {
            Action::Fullscreen => &mut cfg.fullscreen,
            Action::Pause => &mut cfg.pause,
            Action::Screenshot => &mut cfg.screenshot,
            Action::OpenSettings => &mut cfg.open_settings,
            Action::Keymap => &mut cfg.keymap,
            Action::ToggleCursor => &mut cfg.toggle_cursor,
            Action::Shake => &mut cfg.shake,
            Action::Rotate => &mut cfg.rotate,
            Action::Back => &mut cfg.back,
            Action::Home => &mut cfg.home,
            Action::Recents => &mut cfg.recents,
            Action::VolumeUp => &mut cfg.volume_up,
            Action::VolumeDown => &mut cfg.volume_down,
            Action::VolumeMute => &mut cfg.volume_mute,
        };
        *s = binding.to_string();
    }

    /// The configured binding, falling back to the default when the
    /// stored text does not parse (older config, hand-edited file).
    pub fn shortcut(self, cfg: &ShortcutsCfg) -> Shortcut {
        Shortcut::parse(self.field(cfg)).unwrap_or_else(|| self.default_shortcut())
    }

    fn default_shortcut(self) -> Shortcut {
        Shortcut::parse(self.default_binding())
            .expect("default bindings are written in the table below")
    }
}

/// One key combination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shortcut {
    pub key: Key,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
}

impl Shortcut {
    /// Parse `Ctrl+Shift+KeyP`, `F11`, `Escape`... (the stored form).
    pub fn parse(text: &str) -> Option<Shortcut> {
        let mut sc = Shortcut {
            key: Key::Escape,
            ctrl: false,
            alt: false,
            shift: false,
            win: false,
        };
        let mut key: Option<Key> = None;
        for token in text.split('+').map(str::trim).filter(|t| !t.is_empty()) {
            match token.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => sc.ctrl = true,
                "alt" | "option" => sc.alt = true,
                "shift" => sc.shift = true,
                "win" | "super" | "meta" | "command" | "cmd" => sc.win = true,
                _ => key = Some(key_from_name(token)?),
            }
        }
        sc.key = key?;
        Some(sc)
    }

    /// Whether this exact combination was pressed.
    pub fn matches(self, key: Key, m: &Modifiers) -> bool {
        self.key == key
            && m.ctrl == self.ctrl
            && m.alt == self.alt
            && m.shift == self.shift
            && m.mac_cmd == self.win
    }

    /// Whether any modifier is part of the combination.
    pub fn has_modifiers(self) -> bool {
        self.ctrl || self.alt || self.shift || self.win
    }

    /// The stored form (`Ctrl+Shift+KeyP`).
    pub fn binding(self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.win {
            parts.push("Win");
        }
        parts.push(key_name(self.key).unwrap_or("?"));
        parts.join("+")
    }

    /// The form shown in menus (`Ctrl + Shift + P`).
    pub fn display(self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".into());
        }
        if self.alt {
            parts.push("Alt".into());
        }
        if self.shift {
            parts.push("Shift".into());
        }
        if self.win {
            parts.push("Win".into());
        }
        parts.push(key_display(key_name(self.key).unwrap_or("?")));
        parts.join(" + ")
    }
}

/// The action bound to a key press. `modifier_only` restricts the search
/// to combinations that carry a modifier: those always work, while a
/// plain key (Escape = Back) only fires when no keymap control uses it.
pub fn find(cfg: &ShortcutsCfg, key: Key, m: &Modifiers, modifier_only: bool) -> Option<Action> {
    Action::ALL.into_iter().find(|a| {
        let sc = a.shortcut(cfg);
        (!modifier_only || sc.has_modifiers()) && sc.matches(key, m)
    })
}

macro_rules! key_table {
    ($(($key:ident, $name:literal, $label:literal)),* $(,)?) => {
        /// (egui key, logical name used by keymap profiles, label shown in menus).
        const KEYS: &[(Key, &'static str, &'static str)] = &[ $((Key::$key, $name, $label)),* ];
    };
}

key_table! {
    (A, "KeyA", "A"), (B, "KeyB", "B"), (C, "KeyC", "C"), (D, "KeyD", "D"),
    (E, "KeyE", "E"), (F, "KeyF", "F"), (G, "KeyG", "G"), (H, "KeyH", "H"),
    (I, "KeyI", "I"), (J, "KeyJ", "J"), (K, "KeyK", "K"), (L, "KeyL", "L"),
    (M, "KeyM", "M"), (N, "KeyN", "N"), (O, "KeyO", "O"), (P, "KeyP", "P"),
    (Q, "KeyQ", "Q"), (R, "KeyR", "R"), (S, "KeyS", "S"), (T, "KeyT", "T"),
    (U, "KeyU", "U"), (V, "KeyV", "V"), (W, "KeyW", "W"), (X, "KeyX", "X"),
    (Y, "KeyY", "Y"), (Z, "KeyZ", "Z"),
    (Num0, "Digit0", "0"), (Num1, "Digit1", "1"), (Num2, "Digit2", "2"),
    (Num3, "Digit3", "3"), (Num4, "Digit4", "4"), (Num5, "Digit5", "5"),
    (Num6, "Digit6", "6"), (Num7, "Digit7", "7"), (Num8, "Digit8", "8"),
    (Num9, "Digit9", "9"),
    (F1, "F1", "F1"), (F2, "F2", "F2"), (F3, "F3", "F3"), (F4, "F4", "F4"),
    (F5, "F5", "F5"), (F6, "F6", "F6"), (F7, "F7", "F7"), (F8, "F8", "F8"),
    (F9, "F9", "F9"), (F10, "F10", "F10"), (F11, "F11", "F11"), (F12, "F12", "F12"),
    (F13, "F13", "F13"), (F14, "F14", "F14"), (F15, "F15", "F15"),
    (F16, "F16", "F16"), (F17, "F17", "F17"), (F18, "F18", "F18"),
    (F19, "F19", "F19"), (F20, "F20", "F20"), (F21, "F21", "F21"),
    (F22, "F22", "F22"), (F23, "F23", "F23"), (F24, "F24", "F24"),
    (ArrowUp, "ArrowUp", "Up arrow"), (ArrowDown, "ArrowDown", "Down arrow"),
    (ArrowLeft, "ArrowLeft", "Left arrow"), (ArrowRight, "ArrowRight", "Right arrow"),
    (Space, "Space", "Space"), (Enter, "Enter", "Enter"), (Escape, "Escape", "Esc"),
    (Tab, "Tab", "Tab"), (Backspace, "Backspace", "Backspace"),
    (Home, "Home", "Home"), (End, "End", "End"), (PageUp, "PageUp", "Page up"),
    (PageDown, "PageDown", "Page down"), (Insert, "Insert", "Insert"),
    (Delete, "Delete", "Delete"),
    (Backtick, "Backquote", "`"),
    (Minus, "Minus", "-"), (Equals, "Equal", "="), (Backslash, "Backslash", "\\"),
    (OpenBracket, "BracketLeft", "["), (CloseBracket, "BracketRight", "]"),
    (Semicolon, "Semicolon", ";"), (Quote, "Quote", "'"), (Comma, "Comma", ","),
    (Period, "Period", "."), (Slash, "Slash", "/"),
}

/// The logical name of an egui key (`KeyW`, `ArrowUp`...).
pub fn key_name(k: Key) -> Option<&'static str> {
    KEYS.iter()
        .find(|(key, _, _)| *key == k)
        .map(|(_, name, _)| *name)
}

/// The egui key for a logical name.
pub fn key_from_name(name: &str) -> Option<Key> {
    KEYS.iter()
        .find(|(_, n, _)| n.eq_ignore_ascii_case(name))
        .map(|(key, _, _)| *key)
}

/// The label shown in menus for a logical key name.
pub fn key_display(name: &str) -> String {
    match name {
        "MouseLeft" => return "Left mouse".into(),
        "MouseRight" => return "Right mouse".into(),
        "MouseMiddle" => return "Middle mouse".into(),
        _ => {}
    }
    KEYS.iter()
        .find(|(_, n, _)| *n == name)
        .map(|(_, _, label)| (*label).to_string())
        .unwrap_or_else(|| name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_default_binding_parses_and_round_trips() {
        for a in Action::ALL {
            let sc = a.default_shortcut();
            assert_eq!(sc.binding(), a.default_binding(), "{}", a.label());
            assert!(!sc.display().is_empty());
        }
    }

    #[test]
    fn shortcuts_lookup() {
        let cfg = ShortcutsCfg::default();
        let none = Modifiers::NONE;
        let ctrl = Modifiers::CTRL;
        assert_eq!(find(&cfg, Key::P, &ctrl, true), Some(Action::Pause));
        // a plain binding only matches without a modifier
        assert_eq!(find(&cfg, Key::Escape, &none, false), Some(Action::Back));
        assert_eq!(find(&cfg, Key::Escape, &none, true), None);
        assert_eq!(find(&cfg, Key::Escape, &ctrl, false), None);
        assert_eq!(
            find(&cfg, Key::Backtick, &none, false),
            Some(Action::ToggleCursor)
        );
    }

    #[test]
    fn key_names_round_trip() {
        for (key, name, _) in KEYS {
            assert_eq!(key_name(*key), Some(*name));
            assert_eq!(key_from_name(name), Some(*key));
        }
        assert_eq!(key_display("KeyW"), "W");
        assert_eq!(key_display("ArrowUp"), "Up arrow");
        assert_eq!(key_display("MouseLeft"), "Left mouse");
    }

    #[test]
    fn unparseable_binding_falls_back_to_the_default() {
        let mut cfg = ShortcutsCfg::default();
        cfg.back = "nonsense".into();
        assert_eq!(
            Action::Back.shortcut(&cfg).binding(),
            Action::Back.default_binding()
        );
    }
}
