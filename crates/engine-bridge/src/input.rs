//! Input router: host keymap actions -> guest events.
//!
//! Three delivery paths, in priority order:
//!
//! 1. **Machine sink** - the owning engine's serial helper route (a
//!    closure the UI attaches, driving the Machine's helper_* API):
//!    events cross the engine's second UART to the guest's
//!    enginehelper. Works with zero guest networking - which is how
//!    the android-x86 9.0-r2 image currently ships (no virtio_net
//!    module in the ISO at all), and what the green CI proof
//!    validated end to end (run 46931258404).
//! 2. **Fast path** - enginehelper over its socket: one 16-byte write
//!    per event, injected through uinput inside the guest. For guests
//!    with networking (TCP through the mini-NAT).
//! 3. **Fallback** - ADB `input tap`/`input keyevent` (slow; fine for
//!    UI navigation and non-time-critical controls).
//!
//! The router also owns virtual-stick state (`Move` buttons driven by
//! WASD) and streams `TouchMove` events for the joystick and aim modes.

use crate::adb::AdbClient;
use crate::helper::{HelperClient, HelperEvent};
use engine_keymap::scancode;
use std::collections::HashMap;
use std::time::Duration;

/// A direct guest-injection sink (the UI attaches one that drives the
/// Machine's serial helper route).
pub type MachineSink = Box<dyn FnMut(HelperEvent) + Send>;

/// Router state.
pub struct InputRouter {
    machine_sink: Option<MachineSink>,
    helper: Option<HelperClient>,
    adb_port: u16,
    screen_w: i32,
    screen_h: i32,
    /// Normalized key state (logical key -> pressed).
    keys: HashMap<String, bool>,
    /// Virtual stick: center in pixels + radius in pixels.
    stick_center: (i32, i32),
    stick_radius: i32,
    /// Whether the stick is currently touching.
    stick_active: bool,
    /// Deadzone (0.0..=1.0 of radius).
    pub deadzone: f32,
    /// Aim state.
    aim_active: bool,
    aim_sensitivity: f32,
}

impl InputRouter {
    /// New router for a guest screen of `screen_w` x `screen_h`.
    pub fn new(screen_w: u32, screen_h: u32, adb_port: u16) -> InputRouter {
        InputRouter {
            machine_sink: None,
            helper: None,
            adb_port,
            screen_w: screen_w as i32,
            screen_h: screen_h as i32,
            keys: HashMap::new(),
            stick_center: (0, 0),
            stick_radius: 0,
            stick_active: false,
            deadzone: 0.15,
            aim_active: false,
            aim_sensitivity: 1.0,
        }
    }

    /// Attach the owning engine's direct injection sink (the serial
    /// helper route). First priority for every event.
    pub fn attach_machine_sink(&mut self, sink: MachineSink) {
        self.machine_sink = Some(sink);
    }

    /// Attach a connected enginehelper (TCP fast path).
    pub fn attach_helper(&mut self, helper: HelperClient) {
        self.helper = Some(helper);
    }

    /// Whether a low-latency path is available (machine sink or helper).
    pub fn has_fast_path(&self) -> bool {
        self.machine_sink.is_some() || self.helper.is_some()
    }

    /// Update the guest resolution (after mode changes).
    pub fn set_screen(&mut self, w: u32, h: u32) {
        self.screen_w = w as i32;
        self.screen_h = h as i32;
    }

    /// Configure the virtual joystick zone (normalized coordinates).
    pub fn set_stick_zone(&mut self, x: f32, y: f32, size: f32) {
        self.stick_center = (
            (x * self.screen_w as f32) as i32,
            (y * self.screen_h as f32) as i32,
        );
        self.stick_radius = ((size * self.screen_h as f32) / 2.0) as i32;
    }

    /// Set aim sensitivity multiplier.
    pub fn set_sensitivity(&mut self, s: f32) {
        self.aim_sensitivity = s.clamp(0.1, 10.0);
    }

    /// Convert normalized guest coords to pixels.
    pub fn to_pixels(&self, x: f32, y: f32) -> (i32, i32) {
        (
            (x * self.screen_w as f32) as i32,
            (y * self.screen_h as f32) as i32,
        )
    }

    /// A tap (down+up) at normalized guest coordinates.
    pub fn tap(&mut self, x: f32, y: f32) {
        let (px, py) = self.to_pixels(x, y);
        self.touch_pixel(px, py, true);
        self.touch_pixel(px, py, false);
    }

    /// Absolute pointer down/move/up at pixel coordinates.
    pub fn touch_pixel(&mut self, x: i32, y: i32, down: bool) {
        if let Some(sink) = self.machine_sink.as_mut() {
            let ev = if down {
                HelperEvent::TouchDown { x, y }
            } else {
                HelperEvent::TouchUp
            };
            sink(ev);
            return;
        }
        if let Some(h) = self.helper.as_mut() {
            let ev = if down {
                HelperEvent::TouchDown { x, y }
            } else {
                HelperEvent::TouchUp
            };
            let _ = h.send(ev);
        } else if let Ok(mut adb) = AdbClient::connect(self.adb_port) {
            if down {
                let _ = adb.shell(&format!("input tap {x} {y}"));
            }
        }
    }

    /// Stream a touch move (used by the joystick and aim-look).
    pub fn touch_move(&mut self, x: i32, y: i32) {
        if let Some(sink) = self.machine_sink.as_mut() {
            sink(HelperEvent::TouchMove { x, y });
            return;
        }
        if let Some(h) = self.helper.as_mut() {
            let _ = h.send(HelperEvent::TouchMove { x, y });
        }
    }

    /// Set a logical key's state; drives the virtual stick when the key is
    /// part of WASD. Returns true if handled as movement.
    pub fn set_key(&mut self, logical: &str, pressed: bool) -> bool {
        self.keys.insert(logical.to_string(), pressed);
        let is_move = matches!(logical, "KeyW" | "KeyA" | "KeyS" | "KeyD");
        if is_move {
            self.update_stick();
            true
        } else {
            false
        }
    }

    /// Whether a logical key is currently held.
    pub fn key_state(&self, logical: &str) -> bool {
        *self.keys.get(logical).unwrap_or(&false)
    }

    fn update_stick(&mut self) {
        let up = self.key_state("KeyW");
        let down = self.key_state("KeyS");
        let left = self.key_state("KeyA");
        let right = self.key_state("KeyD");
        let (mut dx, mut dy) = (0f32, 0f32);
        if up {
            dy -= 1.0;
        }
        if down {
            dy += 1.0;
        }
        if left {
            dx -= 1.0;
        }
        if right {
            dx += 1.0;
        }
        let (cx, cy) = self.stick_center;
        let r = self.stick_radius.max(1);
        let dead = self.deadzone;
        let mag = (dx * dx + dy * dy).sqrt();
        if mag <= f32::EPSILON {
            if self.stick_active {
                self.touch_move(cx + (0.02 * r as f32) as i32, cy);
                self.touch_pixel(cx, cy, false);
                self.stick_active = false;
            }
            return;
        }
        // clamp to the unit circle
        let (dx, dy) = if mag > 1.0 {
            (dx / mag, dy / mag)
        } else {
            (dx, dy)
        };
        let m = (dx * dx + dy * dy).sqrt();
        if m < dead {
            // inside deadzone: hold the center
            if !self.stick_active {
                self.touch_pixel(cx, cy, true);
                self.stick_active = true;
            }
            self.touch_move(cx, cy);
            return;
        }
        let px = cx + (dx * r as f32) as i32;
        let py = cy + (dy * r as f32) as i32;
        if !self.stick_active {
            self.touch_pixel(cx, cy, true);
            self.stick_active = true;
        }
        self.touch_move(px, py);
    }

    /// Mouse-look delta while aiming (pixels of host mouse movement).
    pub fn aim_delta(&mut self, dx: i32, dy: i32) {
        if !self.aim_active {
            return;
        }
        // scaled relative move: injected as a small touch drag near the
        // aim zone; games interpret drag-with-second-finger as look.
        let (cx, cy) = self.stick_center;
        let px = (cx as f32 + dx as f32 * 0.75 * self.aim_sensitivity) as i32;
        let py = (cy as f32 + dy as f32 * 0.75 * self.aim_sensitivity) as i32;
        self.touch_move(px, py);
    }

    /// Toggle aim mode on.
    pub fn aim_set(&mut self, on: bool, at: Option<(f32, f32)>) {
        if on == self.aim_active {
            return;
        }
        self.aim_active = on;
        if on {
            if let Some((nx, ny)) = at {
                let (px, py) = self.to_pixels(nx, ny);
                self.stick_center = (px, py); // reuse the drag origin
            }
        }
    }

    /// Inject a guest keyboard event by logical key name (machine sink or
    /// helper with the EVDDEV code; falls back to `input keyevent`).
    pub fn guest_key(&mut self, logical: &str, down: bool) {
        if let Some(code) = scancode::evdev_code(logical) {
            if let Some(sink) = self.machine_sink.as_mut() {
                sink(HelperEvent::Key { code, down });
                return;
            }
            if let Some(h) = self.helper.as_mut() {
                let _ = h.send(HelperEvent::Key { code, down });
                return;
            }
        }
        // fallback: map a handful of keys to Android keycodes
        let keycode: u16 = match logical {
            "Escape" => 4,      // BACK
            "Enter" => 66,      // ENTER
            "Space" => 62,      // SPACE
            "Tab" => 61,        // TAB
            "ArrowLeft" => 21,  // DPAD_LEFT
            "ArrowRight" => 22, // DPAD_RIGHT
            "ArrowUp" => 19,    // DPAD_UP
            "ArrowDown" => 20,  // DPAD_DOWN
            "VolumeUp" => 24,
            "VolumeDown" => 25,
            _ => {
                return;
            }
        };
        if !down {
            return;
        }
        if let Ok(mut adb) = AdbClient::connect(self.adb_port) {
            let _ = adb.key_event(keycode);
        }
    }

    /// Check helper liveness (used by the UI status bar).
    pub fn ping_helper(&mut self) -> bool {
        match self.helper.as_mut() {
            Some(h) => h.ping(0x5049_4E47).is_ok(),
            None => false,
        }
    }

    /// Sleep hint for repeat-tap timers.
    pub const REPEAT_TICK: Duration = Duration::from_millis(16);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn router() -> InputRouter {
        let mut r = InputRouter::new(1280, 720, 5555);
        r.set_stick_zone(0.18, 0.76, 0.30);
        r
    }

    #[test]
    fn stick_coords() {
        let r = router();
        let (x, y) = r.to_pixels(0.5, 0.5);
        assert_eq!((x, y), (640, 360));
        let (x, y) = r.to_pixels(0.88, 0.72);
        assert_eq!((x, y), (1126, 518));
    }

    #[test]
    fn stick_zone_pixels() {
        let r = router();
        assert_eq!(
            r.stick_center,
            ((0.18 * 1280.0) as i32, (0.76 * 720.0) as i32)
        );
        assert_eq!(r.stick_radius, ((0.30 * 720.0) / 2.0) as i32);
    }

    #[test]
    fn key_states() {
        let mut r = router();
        assert!(!r.key_state("KeyW"));
        assert!(r.set_key("KeyW", true));
        assert!(r.key_state("KeyW"));
        assert!(r.set_key("KeyW", false));
        assert!(!r.key_state("KeyW"));
        assert!(!r.set_key("KeyR", true)); // not a move key
    }
}
