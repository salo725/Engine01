//! # engine-keymap
//!
//! Keyboard mapping for gaming: profiles, scancode translation and
//! ready-made game templates (Free Fire, PUBG Mobile, PUBG Flash 2026).
//!
//! A profile is a set of on-screen controls bound to host keys. The UI
//! renders them as an overlay on the Android screen; the runtime
//! (engine-bridge) translates host input into guest events. Every control
//! is one [`Button`] with a [`ButtonMode`]:
//!
//! * [`ButtonMode::Tap`] / [`ButtonMode::Hold`] / [`ButtonMode::Repeat`] -
//!   touch events at the button position,
//! * [`ButtonMode::Move`] - a virtual joystick driven by four direction
//!   keys ([`WidgetKeys`], WASD by default),
//! * [`ButtonMode::DPad`] - a four-way directional pad: each direction
//!   key presses its own point of the screen (up, down, left, right of
//!   the widget center),
//! * [`ButtonMode::Aim`] - mouse-look while the bound key or mouse button
//!   is held; the widget position is where the look finger lands,
//! * [`ButtonMode::AxisX`] / [`ButtonMode::AxisY`] - look movement along
//!   the screen's X or Y axis while a direction key is held,
//! * [`ButtonMode::CursorToggle`] - toggles the mouse capture (the host
//!   pointer drives the look instead of a guest cursor),
//! * [`ButtonMode::Android`] - an Android navigation or media key,
//! * [`ButtonMode::Shake`] / [`ButtonMode::Rotate`] - device simulation
//!   commands.
//!
//! Everything is plain JSON (serde) so profiles are user-editable.

pub mod scancode;
pub mod templates;

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Logical host key names (`KeyW`, `Space`, `MouseLeft`, `MouseRight`, ...).
pub type LogicalKey = String;

/// An Android navigation or media key, as the guest's key layout binds it
/// (`/system/usr/keylayout/Generic.kl` of the shipped EngineOS image,
/// read in CI run 47166510837).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AndroidKey {
    Back,
    Home,
    AppSwitch,
    Menu,
    VolumeUp,
    VolumeDown,
    Mute,
    Enter,
    DpadUp,
    DpadDown,
    DpadLeft,
    DpadRight,
}

impl AndroidKey {
    /// Every Android key a profile can bind, in toolbar order.
    pub const ALL: [AndroidKey; 12] = [
        AndroidKey::Back,
        AndroidKey::Home,
        AndroidKey::AppSwitch,
        AndroidKey::Menu,
        AndroidKey::VolumeUp,
        AndroidKey::VolumeDown,
        AndroidKey::Mute,
        AndroidKey::Enter,
        AndroidKey::DpadUp,
        AndroidKey::DpadDown,
        AndroidKey::DpadLeft,
        AndroidKey::DpadRight,
    ];

    /// Linux evdev key code - what the guest helper's uinput keyboard
    /// sends, and what Android's Generic.kl maps to the keycode.
    pub fn evdev_code(self) -> u16 {
        match self {
            AndroidKey::Back => 158,
            AndroidKey::Home => 172,
            AndroidKey::AppSwitch => 580,
            AndroidKey::Menu => 139,
            AndroidKey::VolumeUp => 115,
            AndroidKey::VolumeDown => 114,
            AndroidKey::Mute => 113,
            AndroidKey::Enter => 28,
            AndroidKey::DpadUp => 103,
            AndroidKey::DpadDown => 108,
            AndroidKey::DpadLeft => 105,
            AndroidKey::DpadRight => 106,
        }
    }

    /// Android keycode (what `input keyevent` takes).
    pub fn keycode(self) -> u8 {
        match self {
            AndroidKey::Back => 4,
            AndroidKey::Home => 3,
            AndroidKey::AppSwitch => 187,
            AndroidKey::Menu => 82,
            AndroidKey::VolumeUp => 24,
            AndroidKey::VolumeDown => 25,
            AndroidKey::Mute => 164,
            AndroidKey::Enter => 66,
            AndroidKey::DpadUp => 19,
            AndroidKey::DpadDown => 20,
            AndroidKey::DpadLeft => 21,
            AndroidKey::DpadRight => 22,
        }
    }

    /// Short display name.
    pub fn label(self) -> &'static str {
        match self {
            AndroidKey::Back => "Back",
            AndroidKey::Home => "Home",
            AndroidKey::AppSwitch => "Recents",
            AndroidKey::Menu => "Menu",
            AndroidKey::VolumeUp => "Volume up",
            AndroidKey::VolumeDown => "Volume down",
            AndroidKey::Mute => "Mute",
            AndroidKey::Enter => "Enter",
            AndroidKey::DpadUp => "D-pad up",
            AndroidKey::DpadDown => "D-pad down",
            AndroidKey::DpadLeft => "D-pad left",
            AndroidKey::DpadRight => "D-pad right",
        }
    }
}

/// How a bound key behaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ButtonMode {
    /// Touch down + up on press.
    Tap,
    /// Touch down on key down, up on key up.
    Hold,
    /// Auto-fire taps while held at `interval_ms`.
    Repeat {
        /// Milliseconds between taps.
        interval_ms: u32,
    },
    /// Virtual joystick zone, driven by the four direction keys in
    /// [`Button::keys`].
    Move,
    /// Mouse-look zone (aim), enabled while the key/mouse button is held.
    /// The widget position is where the look finger lands.
    Aim,
    /// Four-way directional pad: each direction key in [`Button::keys`]
    /// presses its own point around the widget center.
    DPad,
    /// Look movement along the screen's X axis while the left/right
    /// direction keys are held.
    AxisX,
    /// Look movement along the screen's Y axis while the up/down
    /// direction keys are held.
    AxisY,
    /// Toggle the mouse capture on key press: captured, the host pointer
    /// drives the look; free, it is the guest's cursor.
    CursorToggle,
    /// Send an Android navigation or media key on press.
    Android(AndroidKey),
    /// Shake the device on key press.
    Shake,
    /// Rotate the screen on key press (toggles landscape / portrait).
    Rotate,
}

/// The four direction keys of a joystick, D-pad or axis widget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WidgetKeys {
    pub up: LogicalKey,
    pub down: LogicalKey,
    pub left: LogicalKey,
    pub right: LogicalKey,
}

impl Default for WidgetKeys {
    fn default() -> WidgetKeys {
        WidgetKeys {
            up: "KeyW".into(),
            down: "KeyS".into(),
            left: "KeyA".into(),
            right: "KeyD".into(),
        }
    }
}

impl WidgetKeys {
    /// The keys as (up, down, left, right).
    pub fn as_array(&self) -> [&str; 4] {
        [&self.up, &self.down, &self.left, &self.right]
    }
}

/// One on-screen control.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Button {
    /// Stable identifier within the profile.
    pub id: String,
    /// Short label drawn on the control ("Fire", "Crouch").
    pub label: String,
    /// Horizontal center, normalized 0.0..=1.0.
    pub x: f32,
    /// Vertical center, normalized 0.0..=1.0.
    pub y: f32,
    /// Diameter, normalized against screen height.
    pub size: f32,
    /// Bound logical key (e.g. `MouseLeft`, `KeyE`). Not used by the
    /// joystick, D-pad and axis widgets, which bind four keys instead.
    pub key: LogicalKey,
    /// Behavior.
    pub mode: ButtonMode,
    /// Optional accent color (CSS hex, e.g. `#ff5c39`).
    #[serde(default)]
    pub color: Option<String>,
    /// Direction keys of the joystick, D-pad and axis widgets.
    #[serde(default)]
    pub keys: WidgetKeys,
}

impl Button {
    /// Whether the mode is triggered by the single `key` binding.
    pub fn uses_key(&self) -> bool {
        !matches!(
            self.mode,
            ButtonMode::Move | ButtonMode::DPad | ButtonMode::AxisX | ButtonMode::AxisY
        )
    }

    /// Whether the mode is driven by the four direction keys.
    pub fn uses_direction_keys(&self) -> bool {
        matches!(
            self.mode,
            ButtonMode::Move | ButtonMode::DPad | ButtonMode::AxisX | ButtonMode::AxisY
        )
    }

    /// Human name of the behavior.
    pub fn mode_label(&self) -> &'static str {
        match self.mode {
            ButtonMode::Tap => "Tap",
            ButtonMode::Hold => "Hold",
            ButtonMode::Repeat { .. } => "Repeat",
            ButtonMode::Move => "Joystick",
            ButtonMode::Aim => "Mouse look (hold)",
            ButtonMode::DPad => "D-pad",
            ButtonMode::AxisX => "Look X axis",
            ButtonMode::AxisY => "Look Y axis",
            ButtonMode::CursorToggle => "Cursor toggle",
            ButtonMode::Android(k) => k.label(),
            ButtonMode::Shake => "Shake",
            ButtonMode::Rotate => "Rotate",
        }
    }
}

/// A complete keymap profile.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeymapProfile {
    pub id: String,
    pub game: String,
    pub name: String,
    pub buttons: Vec<Button>,
    /// Look sensitivity multiplier (1.0 = default).
    pub sensitivity: f32,
    /// Overlay opacity, 0.1..=1.0.
    #[serde(default = "default_opacity")]
    pub opacity: f32,
}

fn default_opacity() -> f32 {
    0.6
}

impl KeymapProfile {
    /// Build a lookup from logical key to the buttons it triggers
    /// through the single `key` binding.
    pub fn key_index(&self) -> HashMap<&str, Vec<&Button>> {
        let mut map: HashMap<&str, Vec<&Button>> = HashMap::new();
        for b in &self.buttons {
            if b.uses_key() {
                map.entry(b.key.as_str()).or_default().push(b);
            }
        }
        map
    }

    /// Validate positions and bindings.
    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("profile id must not be empty".into());
        }
        for b in &self.buttons {
            if !(0.0..=1.0).contains(&b.x) || !(0.0..=1.0).contains(&b.y) {
                return Err(format!(
                    "button {} outside screen (x={}, y={})",
                    b.id, b.x, b.y
                ));
            }
            if b.size <= 0.0 || b.size > 0.9 {
                return Err(format!("button {} has invalid size {}", b.id, b.size));
            }
            if b.uses_key() && b.key.trim().is_empty() {
                return Err(format!("button {} has no key binding", b.id));
            }
            if b.uses_direction_keys() && b.keys.as_array().iter().all(|k| k.trim().is_empty()) {
                return Err(format!("button {} has no direction keys", b.id));
            }
        }
        Ok(())
    }

    /// Serialize to pretty JSON.
    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self).map_err(|e| e.to_string())
    }

    /// Serialize to compact JSON.
    pub fn to_json_compact(&self) -> Result<String, String> {
        serde_json::to_string(self).map_err(|e| e.to_string())
    }

    /// Parse from JSON.
    pub fn from_json(s: &str) -> Result<KeymapProfile, String> {
        serde_json::from_str(s).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_json() {
        let p = KeymapProfile {
            id: "ff-default".into(),
            game: "Free Fire".into(),
            name: "Free Fire - Default".into(),
            buttons: vec![
                Button {
                    id: "fire".into(),
                    label: "Fire".into(),
                    x: 0.88,
                    y: 0.72,
                    size: 0.12,
                    key: "MouseLeft".into(),
                    mode: ButtonMode::Repeat { interval_ms: 90 },
                    color: Some("#ff5c39".into()),
                    keys: WidgetKeys::default(),
                },
                Button {
                    id: "back".into(),
                    label: "Back".into(),
                    x: 0.5,
                    y: 0.5,
                    size: 0.1,
                    key: "Escape".into(),
                    mode: ButtonMode::Android(AndroidKey::Back),
                    color: None,
                    keys: WidgetKeys::default(),
                },
                Button {
                    id: "dpad".into(),
                    label: "D-pad".into(),
                    x: 0.2,
                    y: 0.75,
                    size: 0.3,
                    key: String::new(),
                    mode: ButtonMode::DPad,
                    color: None,
                    keys: WidgetKeys {
                        up: "ArrowUp".into(),
                        down: "ArrowDown".into(),
                        left: "ArrowLeft".into(),
                        right: "ArrowRight".into(),
                    },
                },
            ],
            sensitivity: 1.0,
            opacity: 0.6,
        };
        let j = p.to_json().unwrap();
        let p2 = KeymapProfile::from_json(&j).unwrap();
        assert_eq!(p2.game, "Free Fire");
        assert_eq!(p2.buttons[0].mode, ButtonMode::Repeat { interval_ms: 90 });
        assert_eq!(p2.buttons[1].mode, ButtonMode::Android(AndroidKey::Back));
        assert_eq!(p2.buttons[2].keys.left, "ArrowLeft");
        assert_eq!(p2.opacity, 0.6);
        assert!(p2.validate().is_ok());
    }

    #[test]
    fn version_1_profiles_still_load() {
        // a profile saved before direction keys and opacity existed
        let old = r#"{
          "id": "old", "game": "g", "name": "n", "sensitivity": 1.0,
          "buttons": [
            {"id":"move","label":"Move","x":0.2,"y":0.8,"size":0.3,"key":"WASD","mode":"Move"},
            {"id":"fire","label":"Fire","x":0.9,"y":0.7,"size":0.1,"key":"MouseLeft","mode":{"Repeat":{"interval_ms":80}}}
          ]
        }"#;
        let p = KeymapProfile::from_json(old).unwrap();
        assert_eq!(p.opacity, 0.6);
        assert_eq!(p.buttons[0].keys.up, "KeyW");
        assert!(p.validate().is_ok());
        // the old "WASD" key of the joystick is not a trigger
        assert!(!p.key_index().contains_key("WASD"));
        assert!(p.key_index().contains_key("MouseLeft"));
    }

    #[test]
    fn rejects_out_of_bounds() {
        let p = KeymapProfile {
            id: "x".into(),
            game: "g".into(),
            name: "n".into(),
            buttons: vec![Button {
                id: "b".into(),
                label: "l".into(),
                x: 1.5,
                y: 0.5,
                size: 0.1,
                key: "KeyQ".into(),
                mode: ButtonMode::Tap,
                color: None,
                keys: WidgetKeys::default(),
            }],
            sensitivity: 1.0,
            opacity: 0.6,
        };
        assert!(p.validate().is_err());
    }

    #[test]
    fn android_key_table_matches_the_guest_key_layout() {
        // evdev codes from Generic.kl of the shipped image
        assert_eq!(AndroidKey::Back.evdev_code(), 158);
        assert_eq!(AndroidKey::Home.evdev_code(), 172);
        assert_eq!(AndroidKey::AppSwitch.evdev_code(), 580);
        assert_eq!(AndroidKey::VolumeUp.evdev_code(), 115);
        assert_eq!(AndroidKey::VolumeDown.evdev_code(), 114);
        assert_eq!(AndroidKey::Mute.evdev_code(), 113);
        // every entry distinct
        let mut codes: Vec<u16> = AndroidKey::ALL.iter().map(|k| k.evdev_code()).collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), AndroidKey::ALL.len());
        for k in AndroidKey::ALL {
            assert!(!k.label().is_empty());
            assert!(k.keycode() > 0);
        }
    }

    #[test]
    fn key_and_direction_modes_are_exclusive() {
        let mut b = Button {
            id: "a".into(),
            label: "a".into(),
            x: 0.5,
            y: 0.5,
            size: 0.1,
            key: "KeyA".into(),
            mode: ButtonMode::Tap,
            color: None,
            keys: WidgetKeys::default(),
        };
        assert!(b.uses_key() && !b.uses_direction_keys());
        b.mode = ButtonMode::AxisX;
        b.key = String::new();
        assert!(!b.uses_key() && b.uses_direction_keys());
        b.keys = WidgetKeys {
            up: " ".into(),
            down: " ".into(),
            left: " ".into(),
            right: " ".into(),
        };
        let p = KeymapProfile {
            id: "p".into(),
            game: "g".into(),
            name: "n".into(),
            buttons: vec![b],
            sensitivity: 1.0,
            opacity: 0.6,
        };
        assert!(p.validate().is_err());
    }
}
