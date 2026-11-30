//! Ready-made profiles for the 2026 gaming landscape. Positions follow
//! the on-screen control layout each game ships with; sizes are normalized
//! against screen height.

use crate::{Button, ButtonMode, KeymapProfile};

fn btn(id: &str, label: &str, x: f32, y: f32, size: f32, key: &str, mode: ButtonMode) -> Button {
    Button {
        id: id.into(),
        label: label.into(),
        x,
        y,
        size,
        key: key.into(),
        mode,
        color: None,
    }
}

/// Free Fire default profile.
pub fn free_fire() -> KeymapProfile {
    KeymapProfile {
        id: "free-fire-default".into(),
        game: "Free Fire".into(),
        name: "Free Fire - Default".into(),
        sensitivity: 1.0,
        buttons: vec![
            btn("move", "Move", 0.18, 0.76, 0.30, "WASD", ButtonMode::Move),
            btn(
                "aim",
                "Aim",
                0.76,
                0.62,
                0.22,
                "MouseRight",
                ButtonMode::Aim,
            ),
            btn(
                "fire",
                "Fire",
                0.88,
                0.72,
                0.13,
                "MouseLeft",
                ButtonMode::Repeat { interval_ms: 90 },
            ),
            btn(
                "crouch",
                "Crouch",
                0.78,
                0.88,
                0.09,
                "KeyC",
                ButtonMode::Tap,
            ),
            btn("jump", "Jump", 0.93, 0.52, 0.09, "Space", ButtonMode::Tap),
            btn(
                "reload",
                "Reload",
                0.60,
                0.90,
                0.08,
                "KeyR",
                ButtonMode::Tap,
            ),
            btn("medkit", "Med", 0.55, 0.82, 0.07, "KeyF", ButtonMode::Tap),
            btn("inventory", "Bag", 0.06, 0.18, 0.07, "Tab", ButtonMode::Tap),
            btn("map", "Map", 0.94, 0.10, 0.07, "KeyM", ButtonMode::Tap),
        ],
    }
}

/// PUBG Mobile default profile.
pub fn pubg_mobile() -> KeymapProfile {
    KeymapProfile {
        id: "pubg-mobile-default".into(),
        game: "PUBG Mobile".into(),
        name: "PUBG Mobile - Default".into(),
        sensitivity: 1.0,
        buttons: vec![
            btn("move", "Move", 0.16, 0.78, 0.32, "WASD", ButtonMode::Move),
            btn(
                "aim",
                "Aim",
                0.74,
                0.60,
                0.20,
                "MouseRight",
                ButtonMode::Aim,
            ),
            btn(
                "fire",
                "Fire",
                0.87,
                0.70,
                0.13,
                "MouseLeft",
                ButtonMode::Tap,
            ),
            btn("scope", "Scope", 0.74, 0.46, 0.10, "KeyV", ButtonMode::Hold),
            btn(
                "crouch",
                "Crouch",
                0.80,
                0.87,
                0.09,
                "KeyC",
                ButtonMode::Tap,
            ),
            btn("prone", "Prone", 0.71, 0.91, 0.09, "KeyZ", ButtonMode::Tap),
            btn("jump", "Jump", 0.93, 0.52, 0.09, "Space", ButtonMode::Tap),
            btn(
                "reload",
                "Reload",
                0.94,
                0.78,
                0.09,
                "KeyR",
                ButtonMode::Tap,
            ),
            btn("door", "Action", 0.62, 0.88, 0.08, "KeyF", ButtonMode::Tap),
            btn("nade", "Nade", 0.58, 0.80, 0.07, "KeyG", ButtonMode::Tap),
            btn("slot1", "AR", 0.95, 0.30, 0.07, "Digit1", ButtonMode::Tap),
            btn("slot2", "SMG", 0.95, 0.38, 0.07, "Digit2", ButtonMode::Tap),
            btn(
                "slot3",
                "Sidearm",
                0.95,
                0.46,
                0.07,
                "Digit3",
                ButtonMode::Tap,
            ),
            btn("map", "Map", 0.06, 0.08, 0.07, "KeyM", ButtonMode::Tap),
            btn("inventory", "Bag", 0.06, 0.18, 0.07, "Tab", ButtonMode::Tap),
        ],
    }
}

/// PUBG Flash (2026) profile - Flash maps abilities to quick slots.
pub fn pubg_flash_2026() -> KeymapProfile {
    KeymapProfile {
        id: "pubg-flash-2026-default".into(),
        game: "PUBG Flash 2026".into(),
        name: "PUBG Flash 2026 - Default".into(),
        sensitivity: 1.1,
        buttons: vec![
            btn("move", "Move", 0.16, 0.78, 0.32, "WASD", ButtonMode::Move),
            btn(
                "aim",
                "Aim",
                0.74,
                0.60,
                0.20,
                "MouseRight",
                ButtonMode::Aim,
            ),
            btn(
                "fire",
                "Fire",
                0.87,
                0.70,
                0.13,
                "MouseLeft",
                ButtonMode::Repeat { interval_ms: 80 },
            ),
            btn("flash", "Flash", 0.60, 0.72, 0.09, "KeyQ", ButtonMode::Tap),
            btn(
                "ability",
                "Ability",
                0.68,
                0.68,
                0.09,
                "KeyE",
                ButtonMode::Hold,
            ),
            btn(
                "crouch",
                "Crouch",
                0.80,
                0.87,
                0.09,
                "KeyC",
                ButtonMode::Tap,
            ),
            btn("prone", "Prone", 0.71, 0.91, 0.09, "KeyZ", ButtonMode::Tap),
            btn("jump", "Jump", 0.93, 0.52, 0.09, "Space", ButtonMode::Tap),
            btn(
                "reload",
                "Reload",
                0.94,
                0.78,
                0.09,
                "KeyR",
                ButtonMode::Tap,
            ),
            btn("door", "Action", 0.62, 0.88, 0.08, "KeyF", ButtonMode::Tap),
            btn("slot1", "AR", 0.95, 0.30, 0.07, "Digit1", ButtonMode::Tap),
            btn("slot2", "SMG", 0.95, 0.38, 0.07, "Digit2", ButtonMode::Tap),
            btn(
                "slot3",
                "Sidearm",
                0.95,
                0.46,
                0.07,
                "Digit3",
                ButtonMode::Tap,
            ),
            btn("map", "Map", 0.06, 0.08, 0.07, "KeyM", ButtonMode::Tap),
            btn("inventory", "Bag", 0.06, 0.18, 0.07, "Tab", ButtonMode::Tap),
        ],
    }
}

/// Generic profile for touch-only apps.
pub fn generic() -> KeymapProfile {
    KeymapProfile {
        id: "generic-default".into(),
        game: "Generic".into(),
        name: "Generic - Default".into(),
        sensitivity: 1.0,
        buttons: vec![
            btn(
                "tap1",
                "Tap",
                0.50,
                0.50,
                0.12,
                "MouseLeft",
                ButtonMode::Tap,
            ),
            btn("back", "Back", 0.94, 0.06, 0.08, "Escape", ButtonMode::Tap),
        ],
    }
}

/// All built-in templates.
pub fn all() -> Vec<KeymapProfile> {
    vec![free_fire(), pubg_mobile(), pubg_flash_2026(), generic()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_are_valid() {
        for p in all() {
            assert!(p.validate().is_ok(), "{} failed validation", p.id);
            // every profile must be serializable
            let j = p.to_json().unwrap();
            let p2 = KeymapProfile::from_json(&j).unwrap();
            assert_eq!(p2.id, p.id);
            assert_eq!(p2.buttons.len(), p.buttons.len());
        }
    }

    #[test]
    fn pubg_flash_is_2026_ready() {
        let p = pubg_flash_2026();
        assert!(p.sensitivity > 1.0);
        assert!(p.buttons.iter().any(|b| b.id == "flash"));
        assert!(p.buttons.iter().any(|b| b.mode == ButtonMode::Move));
    }
}
