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
//! The router owns the virtual joystick, the keyboard-driven look
//! axes, the mouse-look drag and the held-button touches. Every one of
//! them has its own multi-touch slot, so a game sees separate fingers:
//! the joystick keeps moving while the player looks around and fires.

use crate::adb::AdbClient;
use crate::helper::{Command, HelperClient, HelperEvent};
use engine_keymap::scancode;
use std::collections::HashMap;

/// A direct guest-injection sink (the UI attaches one that drives the
/// Machine's serial helper route).
pub type MachineSink = Box<dyn FnMut(HelperEvent) + Send>;

/// Touch slot of the user's pointer on the guest screen.
pub const SLOT_POINTER: u8 = 0;
/// Touch slot of the virtual joystick.
pub const SLOT_STICK: u8 = 1;
/// Touch slot of the mouse-look drag.
pub const SLOT_LOOK: u8 = 2;
/// First touch slot for held controls: mapped buttons and the D-pad
/// directions take 3..=9, each as its own finger.
pub const SLOT_HOLD_BASE: u8 = 3;
/// Highest touch slot the guest helper offers (10 fingers in all).
pub const SLOT_MAX: u8 = 9;

/// Look speed of the keyboard look axes, in guest pixels per second.
pub const AXIS_LOOK_SPEED: f32 = 900.0;

/// Android keycode for the evdev codes the toolbar sends (the ADB
/// fallback has no key layout to consult).
fn adb_keycode(code: u16) -> Option<u16> {
    Some(match code {
        158 => 4,   // BACK
        172 => 3,   // HOME
        580 => 187, // APP_SWITCH
        139 => 82,  // MENU
        115 => 24,  // VOLUME_UP
        114 => 25,  // VOLUME_DOWN
        113 => 164, // VOLUME_MUTE
        28 => 66,   // ENTER
        103 => 19,  // DPAD_UP
        108 => 20,  // DPAD_DOWN
        105 => 21,  // DPAD_LEFT
        106 => 22,  // DPAD_RIGHT
        _ => return None,
    })
}

/// Router state.
pub struct InputRouter {
    machine_sink: Option<MachineSink>,
    helper: Option<HelperClient>,
    adb_port: u16,
    screen_w: i32,
    screen_h: i32,
    /// Normalized key state (logical key -> pressed).
    keys: HashMap<String, bool>,
    stick: Stick,
    look: Look,
    /// Held buttons: button id -> the touch slot it holds.
    held: Vec<(String, u8)>,
    /// Keyboard look axes: x and y direction (-1, 0, 1).
    axis: [i32; 2],
    /// Which axis direction keys are held: [axis][0 = negative, 1 = positive].
    axis_held: [[bool; 2]; 2],
    /// Virtual stick deadzone (0.0..=1.0 of radius).
    pub deadzone: f32,
}

/// The virtual joystick.
struct Stick {
    /// Center in pixels.
    center: (i32, i32),
    /// Radius in pixels.
    radius: i32,
    /// Direction keys (up, down, left, right), logical names.
    keys: [String; 4],
    /// Whether the joystick finger is down.
    touching: bool,
}

/// The mouse-look drag.
struct Look {
    /// Whether the host pointer drives the look (the "cursor toggle").
    captured: bool,
    /// Where the look finger goes down (pixels).
    origin: (i32, i32),
    /// Current look finger position.
    pos: (i32, i32),
    /// How far the finger may travel before it re-centers.
    radius: i32,
    touching: bool,
    sensitivity: f32,
    /// Sub-pixel rest of the last motion.
    acc: (f32, f32),
}

impl InputRouter {
    /// New router for a guest screen of `screen_w` x `screen_h`.
    pub fn new(screen_w: u32, screen_h: u32, adb_port: u16) -> InputRouter {
        let w = screen_w as i32;
        let h = screen_h as i32;
        InputRouter {
            machine_sink: None,
            helper: None,
            adb_port,
            screen_w: w,
            screen_h: h,
            keys: HashMap::new(),
            stick: Stick {
                center: (w / 5, h * 4 / 5),
                radius: h / 8,
                keys: ["KeyW".into(), "KeyS".into(), "KeyA".into(), "KeyD".into()],
                touching: false,
            },
            look: Look {
                captured: false,
                origin: (w * 3 / 4, h * 2 / 5),
                pos: (0, 0),
                radius: h / 6,
                touching: false,
                sensitivity: 1.0,
                acc: (0.0, 0.0),
            },
            held: Vec::new(),
            axis: [0, 0],
            axis_held: [[false; 2]; 2],
            deadzone: 0.15,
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
        let (sw, sh) = (self.screen_w, self.screen_h);
        let scale = |v: i32, from: i32, to: i32| (v as f32 * to as f32 / from.max(1) as f32) as i32;
        self.screen_w = w as i32;
        self.screen_h = h as i32;
        self.stick.center.0 = scale(self.stick.center.0, sw, self.screen_w);
        self.stick.center.1 = scale(self.stick.center.1, sh, self.screen_h);
        self.stick.radius = scale(self.stick.radius, sh, self.screen_h);
        self.look.origin.0 = scale(self.look.origin.0, sw, self.screen_w);
        self.look.origin.1 = scale(self.look.origin.1, sh, self.screen_h);
        self.look.radius = scale(self.look.radius, sh, self.screen_h);
    }

    /// Configure the virtual joystick zone (normalized coordinates).
    pub fn set_stick_zone(&mut self, x: f32, y: f32, size: f32) {
        self.stick.center = (
            (x * self.screen_w as f32) as i32,
            (y * self.screen_h as f32) as i32,
        );
        self.stick.radius = ((size * self.screen_h as f32) / 2.0).max(8.0) as i32;
    }

    /// Bind the joystick's direction keys (up, down, left, right).
    pub fn set_stick_keys(&mut self, up: &str, down: &str, left: &str, right: &str) {
        self.stick.keys = [up.into(), down.into(), left.into(), right.into()];
    }

    /// Put the mouse-look origin on a normalized screen position.
    pub fn set_look_origin(&mut self, x: f32, y: f32) {
        self.look.origin = (
            (x * self.screen_w as f32) as i32,
            (y * self.screen_h as f32) as i32,
        );
    }

    /// Set look sensitivity multiplier.
    pub fn set_sensitivity(&mut self, s: f32) {
        self.look.sensitivity = s.clamp(0.1, 10.0);
    }

    /// The guest screen size in pixels.
    pub fn screen(&self) -> (u32, u32) {
        (self.screen_w.max(0) as u32, self.screen_h.max(0) as u32)
    }

    /// Convert normalized guest coords to pixels.
    pub fn to_pixels(&self, x: f32, y: f32) -> (i32, i32) {
        (
            (x * self.screen_w as f32) as i32,
            (y * self.screen_h as f32) as i32,
        )
    }

    fn send(&mut self, ev: HelperEvent) {
        if let Some(sink) = self.machine_sink.as_mut() {
            sink(ev);
            return;
        }
        if let Some(h) = self.helper.as_mut() {
            let _ = h.send(ev);
        }
    }

    /// A tap (down+up) at normalized guest coordinates.
    pub fn tap(&mut self, x: f32, y: f32) {
        let (px, py) = self.to_pixels(x, y);
        self.touch_slot(SLOT_POINTER, px, py, true);
        self.touch_slot(SLOT_POINTER, px, py, false);
    }

    /// Absolute pointer down/up at pixel coordinates (the user's
    /// pointer on the guest screen, slot 0).
    pub fn touch_pixel(&mut self, x: i32, y: i32, down: bool) {
        self.touch_slot(SLOT_POINTER, x, y, down);
    }

    /// Pointer down/up on a multi-touch slot.
    pub fn touch_slot(&mut self, slot: u8, x: i32, y: i32, down: bool) {
        if slot == SLOT_POINTER && self.machine_sink.is_none() && self.helper.is_none() {
            // ADB fallback: a tap is the only gesture it can express.
            if down {
                if let Ok(mut adb) = AdbClient::connect(self.adb_port) {
                    let _ = adb.shell(&format!("input tap {x} {y}"));
                }
            }
            return;
        }
        let x = x.clamp(0, self.screen_w.max(1));
        let y = y.clamp(0, self.screen_h.max(1));
        self.send(if down {
            HelperEvent::TouchDown { slot, x, y }
        } else {
            HelperEvent::TouchUp { slot }
        });
    }

    /// Pointer move on slot 0.
    pub fn touch_move(&mut self, x: i32, y: i32) {
        self.move_slot(SLOT_POINTER, x, y);
    }

    /// Pointer move on a multi-touch slot.
    pub fn move_slot(&mut self, slot: u8, x: i32, y: i32) {
        if slot == SLOT_POINTER && self.machine_sink.is_none() && self.helper.is_none() {
            return;
        }
        let x = x.clamp(0, self.screen_w.max(1));
        let y = y.clamp(0, self.screen_h.max(1));
        self.send(HelperEvent::TouchMove { slot, x, y });
    }

    /// Set a logical key's state. Returns true when the key belongs to
    /// the joystick (the joystick moved or lifted).
    pub fn set_key(&mut self, logical: &str, pressed: bool) -> bool {
        self.keys.insert(logical.to_string(), pressed);
        if self.stick.keys.iter().any(|k| k == logical) {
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

    /// Forget every held key (the window lost focus): lifts the
    /// joystick and the look drag too.
    pub fn release_all(&mut self) {
        self.keys.clear();
        self.axis = [0, 0];
        self.axis_held = [[false; 2]; 2];
        if self.stick.touching {
            self.stick.touching = false;
            self.touch_slot(SLOT_STICK, self.stick.center.0, self.stick.center.1, false);
        }
        if self.look.touching {
            self.look.touching = false;
            self.touch_slot(SLOT_LOOK, self.look.origin.0, self.look.origin.1, false);
        }
        let slots: Vec<u8> = self.held.drain(..).map(|(_, slot)| slot).collect();
        for slot in slots {
            self.touch_slot(slot, 0, 0, false);
        }
    }

    fn update_stick(&mut self) {
        let held = |s: &Self, i: usize| s.key_state(&s.stick.keys[i]);
        let up = held(self, 0);
        let down = held(self, 1);
        let left = held(self, 2);
        let right = held(self, 3);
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
        let (cx, cy) = self.stick.center;
        let r = self.stick.radius.max(1);
        let mag = (dx * dx + dy * dy).sqrt();
        if mag <= f32::EPSILON {
            if self.stick.touching {
                self.stick.touching = false;
                self.touch_slot(SLOT_STICK, cx, cy, false);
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
        if m < self.deadzone {
            // inside deadzone: hold the center
            if !self.stick.touching {
                self.stick.touching = true;
                self.touch_slot(SLOT_STICK, cx, cy, true);
            }
            self.move_slot(SLOT_STICK, cx, cy);
            return;
        }
        let px = cx + (dx * r as f32) as i32;
        let py = cy + (dy * r as f32) as i32;
        if !self.stick.touching {
            self.stick.touching = true;
            self.touch_slot(SLOT_STICK, cx, cy, true);
        }
        self.move_slot(SLOT_STICK, px, py);
    }

    /// Hold a button down or lift it (a held key keeps its own finger
    /// on the screen). `id` identifies the button.
    pub fn hold(&mut self, id: &str, x: i32, y: i32, down: bool) {
        if down {
            if self.held.iter().any(|(h, _)| h == id) {
                return;
            }
            let used: Vec<u8> = self.held.iter().map(|(_, s)| *s).collect();
            let slot = (SLOT_HOLD_BASE..=SLOT_MAX).find(|s| !used.contains(s));
            let Some(slot) = slot else { return };
            self.held.push((id.to_string(), slot));
            self.touch_slot(slot, x, y, true);
        } else if let Some(i) = self.held.iter().position(|(h, _)| h == id) {
            let (_, slot) = self.held.remove(i);
            self.touch_slot(slot, x, y, false);
        }
    }

    /// Whether the pointer drives the look.
    pub fn look_captured(&self) -> bool {
        self.look.captured
    }

    /// Capture or free the pointer for mouse-look.
    pub fn look_capture(&mut self, on: bool) {
        if on == self.look.captured {
            return;
        }
        self.look.captured = on;
        if !on && self.look.touching {
            self.look.touching = false;
            self.touch_slot(SLOT_LOOK, self.look.origin.0, self.look.origin.1, false);
        }
    }

    /// Toggle the pointer capture.
    pub fn look_toggle(&mut self) -> bool {
        let on = !self.look.captured;
        self.look_capture(on);
        on
    }

    /// Host pointer motion while captured: drags the look finger,
    /// re-centering it when it runs out of travel.
    pub fn look_delta(&mut self, dx: i32, dy: i32) {
        if self.look.captured {
            self.look_move(dx, dy);
        }
    }

    /// Drag the look finger regardless of the capture state (the
    /// keyboard look axes and the captured pointer both land here).
    /// The finger re-lands on the origin whenever it runs out of travel,
    /// so a long drag never stalls at the edge.
    fn look_move(&mut self, dx: i32, dy: i32) {
        let s = 0.6 * self.look.sensitivity;
        let (ox, oy) = self.look.origin;
        let r = self.look.radius.max(8);
        // sub-pixel motion adds up instead of being rounded away
        let fx = self.look.acc.0 + dx as f32 * s;
        let fy = self.look.acc.1 + dy as f32 * s;
        let step_x = fx.trunc() as i32;
        let step_y = fy.trunc() as i32;
        self.look.acc = (fx - fx.trunc(), fy - fy.trunc());
        if !self.look.touching {
            self.look.touching = true;
            self.look.pos = (ox, oy);
            self.touch_slot(SLOT_LOOK, ox, oy, true);
        }
        let (px, py) = self.look.pos;
        let (nx, ny) = (px + step_x, py + step_y);
        let (ddx, ddy) = (nx - ox, ny - oy);
        if ddx * ddx + ddy * ddy > r * r {
            // out of travel: lift the finger and put it back on the origin
            self.touch_slot(SLOT_LOOK, ox, oy, false);
            self.look.pos = (ox, oy);
            self.look.acc = (0.0, 0.0);
            self.touch_slot(SLOT_LOOK, ox, oy, true);
            return;
        }
        if (nx, ny) != (px, py) {
            self.look.pos = (nx, ny);
            self.move_slot(SLOT_LOOK, nx, ny);
        }
    }

    /// A direction key of a look axis was pressed or released. `sign` is
    /// -1 for the negative direction (left, up) and 1 for the positive
    /// one (right, down); both held cancel out.
    pub fn axis_key(&mut self, axis: usize, sign: i32, pressed: bool) {
        if axis >= 2 {
            return;
        }
        self.axis_held[axis][(sign > 0) as usize] = pressed;
        self.axis[axis] = match (self.axis_held[axis][0], self.axis_held[axis][1]) {
            (true, false) => -1,
            (false, true) => 1,
            _ => 0,
        };
    }

    /// The current look-axis directions (x, y).
    pub fn axes(&self) -> [i32; 2] {
        self.axis
    }

    /// Apply the keyboard look axes for a frame of `dt` seconds.
    /// Returns true while an axis is engaged.
    pub fn tick_axes(&mut self, dt: f32) -> bool {
        let (ax, ay) = (self.axis[0], self.axis[1]);
        if ax == 0 && ay == 0 {
            return false;
        }
        let step = AXIS_LOOK_SPEED * dt;
        if ax != 0 {
            self.look_move((step * ax as f32) as i32, 0);
        }
        if ay != 0 {
            self.look_move(0, (step * ay as f32) as i32);
        }
        true
    }

    /// A guest command (shake, rotate, accelerometer).
    pub fn command(&mut self, cmd: Command) {
        if self.machine_sink.is_some() || self.helper.is_some() {
            self.send(HelperEvent::Command(cmd));
        }
    }

    /// Inject a guest keyboard event by logical key name (machine sink or
    /// helper with the EVDEV code; falls back to `input keyevent`).
    pub fn guest_key(&mut self, logical: &str, down: bool) {
        if let Some(code) = scancode::evdev_code(logical) {
            if self.machine_sink.is_some() || self.helper.is_some() {
                self.send(HelperEvent::Key { code, down });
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

    /// A guest key by Linux evdev code (helper keyboard; ADB falls
    /// back to a small Android keycode table).
    pub fn key_code(&mut self, code: u16, pressed: bool) {
        if self.machine_sink.is_some() || self.helper.is_some() {
            self.send(HelperEvent::Key {
                code,
                down: pressed,
            });
            return;
        }
        let Some(keycode) = adb_keycode(code) else {
            return;
        };
        if pressed {
            if let Ok(mut adb) = AdbClient::connect(self.adb_port) {
                let _ = adb.key_event(keycode);
            }
        }
    }

    /// Check helper liveness (used by the UI status bar).
    pub fn ping_helper(&mut self) -> bool {
        match self.helper.as_mut() {
            Some(h) => h.ping(0x5049_4E47).is_ok(),
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    type Log = Arc<Mutex<Vec<HelperEvent>>>;

    /// A router whose events land in a shared log.
    fn recorder() -> (InputRouter, Log) {
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let sink_log = log.clone();
        let mut r = InputRouter::new(1280, 720, 5555);
        r.attach_machine_sink(Box::new(move |ev| sink_log.lock().unwrap().push(ev)));
        (r, log)
    }

    #[test]
    fn stick_coords() {
        let mut r = InputRouter::new(1280, 720, 5555);
        r.set_stick_zone(0.18, 0.76, 0.30);
        let (x, y) = r.to_pixels(0.5, 0.5);
        assert_eq!((x, y), (640, 360));
        assert_eq!(
            r.stick.center,
            ((0.18 * 1280.0) as i32, (0.76 * 720.0) as i32)
        );
        assert_eq!(r.stick.radius, ((0.30 * 720.0) / 2.0) as i32);
    }

    #[test]
    fn key_states() {
        let mut r = InputRouter::new(1280, 720, 5555);
        assert!(!r.key_state("KeyW"));
        assert!(r.set_key("KeyW", true));
        assert!(r.key_state("KeyW"));
        assert!(r.set_key("KeyW", false));
        assert!(!r.key_state("KeyW"));
        assert!(!r.set_key("KeyR", true)); // not a move key
    }

    #[test]
    fn joystick_rides_its_own_slot() {
        let (mut r, log) = recorder();
        r.set_stick_zone(0.2, 0.8, 0.2);
        r.set_key("KeyD", true);
        r.set_key("KeyD", false);
        let log = log.lock().unwrap();
        assert!(matches!(
            log[0],
            HelperEvent::TouchDown {
                slot: SLOT_STICK,
                ..
            }
        ));
        assert!(matches!(
            log[1],
            HelperEvent::TouchMove {
                slot: SLOT_STICK,
                ..
            }
        ));
        // full deflection to the right of the center
        if let HelperEvent::TouchMove { x, .. } = log[1] {
            assert_eq!(x, r.stick.center.0 + r.stick.radius);
        }
        assert!(matches!(log[2], HelperEvent::TouchUp { slot: SLOT_STICK }));
        assert_eq!(log.len(), 3);
    }

    #[test]
    fn rebindable_stick_keys() {
        let (mut r, log) = recorder();
        r.set_stick_keys("ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight");
        assert!(r.set_key("ArrowLeft", true));
        assert!(!r.set_key("KeyA", true));
        assert_eq!(log.lock().unwrap().len(), 2); // the arrow key touched down + moved
    }

    #[test]
    fn held_buttons_get_separate_slots() {
        let (mut r, log) = recorder();
        r.hold("fire", 100, 100, true);
        r.hold("crouch", 200, 200, true);
        r.hold("fire", 100, 100, false);
        let log = log.lock().unwrap();
        assert!(matches!(log[0], HelperEvent::TouchDown { slot: 3, .. }));
        assert!(matches!(log[1], HelperEvent::TouchDown { slot: 4, .. }));
        assert!(matches!(log[2], HelperEvent::TouchUp { slot: 3 }));
    }

    #[test]
    fn look_drag_recentres_when_out_of_travel() {
        let (mut r, log) = recorder();
        r.look_capture(true);
        assert!(r.look_captured());
        r.look_delta(5, 0);
        r.look_delta(10_000, 0); // far out of travel: lift + re-touch
        let log = log.lock().unwrap();
        assert!(matches!(
            log[0],
            HelperEvent::TouchDown {
                slot: SLOT_LOOK,
                ..
            }
        ));
        assert!(matches!(
            log[1],
            HelperEvent::TouchMove {
                slot: SLOT_LOOK,
                ..
            }
        ));
        assert!(matches!(log[2], HelperEvent::TouchUp { slot: SLOT_LOOK }));
        assert!(matches!(
            log[3],
            HelperEvent::TouchDown {
                slot: SLOT_LOOK,
                ..
            }
        ));
        assert_eq!(log.len(), 4);
    }

    #[test]
    fn free_pointer_ignores_look_motion() {
        let (mut r, log) = recorder();
        r.look_delta(50, 50);
        assert!(log.lock().unwrap().is_empty());
        assert!(r.look_toggle()); // captured now
        r.look_delta(5, 5);
        assert_eq!(log.lock().unwrap().len(), 2); // touch down + move
        assert!(!r.look_toggle()); // freed again: the look finger lifts
        assert!(matches!(
            log.lock().unwrap()[2],
            HelperEvent::TouchUp { slot: SLOT_LOOK }
        ));
    }

    #[test]
    fn release_all_lifts_every_finger() {
        let (mut r, log) = recorder();
        r.set_key("KeyW", true);
        r.hold("b", 1, 1, true);
        r.look_capture(true);
        r.look_delta(3, 3);
        r.release_all();
        let ups = log
            .lock()
            .unwrap()
            .iter()
            .filter(|e| matches!(e, HelperEvent::TouchUp { .. }))
            .count();
        assert_eq!(ups, 3);
        assert!(!r.key_state("KeyW"));
    }

    #[test]
    fn look_axes_move_by_time() {
        let (mut r, log) = recorder();
        assert!(!r.tick_axes(0.016));
        r.axis_key(0, 1, true);
        assert_eq!(r.axes(), [1, 0]);
        assert!(r.tick_axes(0.016));
        r.axis_key(0, -1, true);
        assert_eq!(r.axes(), [0, 0]); // both directions held cancel
        r.axis_key(0, 1, false);
        assert_eq!(r.axes(), [-1, 0]);
        r.axis_key(1, -1, true);
        r.axis_key(9, 1, true); // out of range: ignored
        assert_eq!(r.axes(), [-1, -1]);
        let log = log.lock().unwrap();
        assert!(matches!(
            log[0],
            HelperEvent::TouchDown {
                slot: SLOT_LOOK,
                ..
            }
        ));
        assert!(matches!(
            log[1],
            HelperEvent::TouchMove {
                slot: SLOT_LOOK,
                ..
            }
        ));
    }

    #[test]
    fn screen_change_scales_zones() {
        let mut r = InputRouter::new(1280, 720, 5555);
        r.set_stick_zone(0.5, 0.5, 0.2);
        r.set_screen(720, 1280);
        assert_eq!(r.stick.center, (360, 640));
        assert_eq!(
            r.stick.radius,
            ((0.2 * 720.0) / 2.0 * 1280.0 / 720.0) as i32
        );
    }
}
