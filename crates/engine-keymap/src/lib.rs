//! # engine-keymap
//!
//! Keyboard mapping for gaming: profiles, scancode translation and
//! ready-made game templates (Free Fire, PUBG Mobile, PUBG Flash 2026).
//!
//! A profile is a set of on-screen buttons bound to host keys. The UI
//! renders them as an overlay; the runtime (engine-bridge) translates host
//! input into guest events:
//!
//! * [`ButtonMode::Tap`] / [`ButtonMode::Hold`] / [`ButtonMode::Repeat`] -
//!   touch events at the button position,
//! * [`ButtonMode::Move`] - a virtual joystick driven by WASD,
//! * [`ButtonMode::Aim`] - mouse-look streamed while the bound key/mouse
//!   button is held.
//!
//! Everything is plain JSON (serde) so profiles are user-editable.

pub mod scancode;
pub mod templates;

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Logical host key names (`KeyW`, `Space`, `MouseLeft`, `MouseRight`, ...).
pub type LogicalKey = String;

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
    /// Virtual joystick zone (WASD-style movement).
    Move,
    /// Mouse-look zone (aim), enabled while the key/mouse button is held.
    Aim,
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
    /// Bound logical key (e.g. `MouseLeft`, `KeyE`).
    pub key: LogicalKey,
    /// Behavior.
    pub mode: ButtonMode,
    /// Optional accent color (CSS hex, e.g. `#ff5c39`).
    #[serde(default)]
    pub color: Option<String>,
}

/// A complete keymap profile.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeymapProfile {
    pub id: String,
    pub game: String,
    pub name: String,
    pub buttons: Vec<Button>,
    /// Mouse-look sensitivity multiplier (1.0 = default).
    pub sensitivity: f32,
}

impl KeymapProfile {
    /// Build a lookup from logical key to the buttons it triggers.
    pub fn key_index(&self) -> HashMap<&str, Vec<&Button>> {
        let mut map: HashMap<&str, Vec<&Button>> = HashMap::new();
        for b in &self.buttons {
            map.entry(b.key.as_str()).or_default().push(b);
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
            if b.size <= 0.0 || b.size > 0.5 {
                return Err(format!("button {} has invalid size {}", b.id, b.size));
            }
            if b.key.trim().is_empty() {
                return Err(format!("button {} has no key binding", b.id));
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
            buttons: vec![Button {
                id: "fire".into(),
                label: "Fire".into(),
                x: 0.88,
                y: 0.72,
                size: 0.12,
                key: "MouseLeft".into(),
                mode: ButtonMode::Repeat { interval_ms: 90 },
                color: Some("#ff5c39".into()),
            }],
            sensitivity: 1.0,
        };
        let j = p.to_json().unwrap();
        let p2 = KeymapProfile::from_json(&j).unwrap();
        assert_eq!(p2.game, "Free Fire");
        assert_eq!(p2.buttons[0].mode, ButtonMode::Repeat { interval_ms: 90 });
        assert!(p2.validate().is_ok());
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
            }],
            sensitivity: 1.0,
        };
        assert!(p.validate().is_err());
    }
}
