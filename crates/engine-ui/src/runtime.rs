//! VM runtime: owns the machine, routes keymap input to the guest, polls
//! guest stats, tracks the enginehelper handshake and keeps a
//! notification feed.
//!
//! Keymap routing lives here (no egui types - keeps it testable). Every
//! mapped control gets its own multi-touch finger in the guest, so a
//! game sees the joystick moving while the player looks around and
//! fires: the pointer is finger 0, the joystick 1, the look drag 2, and
//! mapped buttons and D-pad directions take 3 and up.

use crate::config::AppConfig;
use engine_bridge::helper::{Command, HelperEvent};
use engine_bridge::input::InputRouter;
use engine_bridge::{AdbClient, GuestStats};
use engine_core::{MachineHandle, VmStatus};
use engine_keymap::scancode;
use engine_keymap::{AndroidKey, ButtonMode, KeymapProfile};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a "Tap" keeps the finger down: games that sample the touch
/// state once per frame (Unity) miss a touch that goes down and up
/// inside one frame.
pub const MIN_TAP: Duration = Duration::from_millis(60);

/// One notification for the UI feed.
#[derive(Debug, Clone)]
pub struct Toast {
    pub msg: String,
    pub kind: ToastKind,
    pub at: Instant,
}

/// Toast severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Ok,
    Warn,
    Error,
}

/// Runtime state (no egui types in here - keeps it testable).
pub struct VmRuntime {
    pub machine: Option<MachineHandle>,
    pub input: Option<InputRouter>,
    pub profile: Option<KeymapProfile>,
    pub guest_stats: Option<GuestStats>,
    pub toasts: Vec<Toast>,
    /// The machine's serial helper handshake (the enginehelper inside
    /// the guest says hello over COM2 once Android boots it).
    pub helper_connected: bool,
    /// The guest screen is in portrait after a Rotate command.
    pub portrait: bool,
    /// Why the machine stopped, when it failed.
    pub failure: Option<String>,
    adb_port: u16,
    last_stats_poll: Instant,
    /// Logical key -> buttons bound through their single `key`.
    key_index: HashMap<String, Vec<usize>>,
    /// Direction key -> (button, direction 0=up 1=down 2=left 3=right).
    dir_index: HashMap<String, Vec<(usize, usize)>>,
    /// Auto-repeat timers: (button, next tap).
    repeaters: Vec<(usize, Instant)>,
    /// Taps whose finger stays down until the minimum press time.
    pending_up: Vec<(String, Instant)>,
}

impl VmRuntime {
    /// New runtime bound to an ADB port.
    pub fn new(adb_port: u16) -> VmRuntime {
        VmRuntime {
            machine: None,
            input: None,
            profile: None,
            guest_stats: None,
            toasts: Vec::new(),
            helper_connected: false,
            portrait: false,
            failure: None,
            adb_port,
            last_stats_poll: Instant::now(),
            key_index: HashMap::new(),
            dir_index: HashMap::new(),
            repeaters: Vec::new(),
            pending_up: Vec::new(),
        }
    }

    /// Post a notification.
    pub fn toast(&mut self, msg: impl Into<String>, kind: ToastKind) {
        self.toasts.push(Toast {
            msg: msg.into(),
            kind,
            at: Instant::now(),
        });
        if self.toasts.len() > 50 {
            self.toasts.remove(0);
        }
    }

    /// Whether a VM is running.
    pub fn is_running(&self) -> bool {
        self.machine.is_some()
    }

    /// Whether the host pointer currently drives the look (cursor toggle).
    pub fn look_captured(&self) -> bool {
        self.input.as_ref().is_some_and(InputRouter::look_captured)
    }

    /// Start the VM for an instance.
    pub fn start(
        &mut self,
        cfg: &AppConfig,
        instance: &crate::config::Instance,
    ) -> Result<(), String> {
        if self.machine.is_some() {
            return Err("an instance is already running".into());
        }
        let vm = cfg.vm_config(instance)?;
        let screen_w = vm.screen.width;
        let screen_h = vm.screen.height;
        let adb_port = vm
            .port_forwards
            .first()
            .map(|p| p.host_port)
            .unwrap_or(self.adb_port);

        let machine = Arc::new(engine_core::Machine::new(vm, false).map_err(|e| e.to_string())?);
        machine.start().map_err(|e| e.to_string())?;
        self.machine = Some(MachineHandle(machine.clone()));
        self.helper_connected = false;
        self.failure = None;
        self.portrait = false;
        self.repeaters.clear();
        self.pending_up.clear();

        let mut input = InputRouter::new(screen_w, screen_h, adb_port);
        input.set_sensitivity(cfg.input.sensitivity);
        input.deadzone = cfg.input.deadzone;
        // The machine sink: every router event drives the Machine's serial
        // helper route (COM2 -> the guest's enginehelper -> uinput), which
        // works with zero guest networking - the android-x86 9.0-r2 image
        // ships no virtio_net, so the TCP helper/ADB paths have no route
        // there, while the serial route is the CI-proven input path (run
        // 46931258404: a tap opens Gallery, BACK returns to the launcher).
        input.attach_machine_sink(Box::new(move |ev: HelperEvent| match ev {
            HelperEvent::TouchDown { slot, x, y } => {
                machine.helper_touch_slot(slot, x.max(0) as u32, y.max(0) as u32, Some(true))
            }
            HelperEvent::TouchMove { slot, x, y } => {
                machine.helper_touch_slot(slot, x.max(0) as u32, y.max(0) as u32, None)
            }
            HelperEvent::TouchUp { slot } => machine.helper_touch_slot(slot, 0, 0, Some(false)),
            HelperEvent::Key { code, down } => machine.helper_key(u32::from(code), down),
            HelperEvent::Ping { .. } => machine.helper_ping(),
            HelperEvent::Command(cmd) => {
                let (kind, a, b, c) = cmd.wire();
                machine.helper_event(kind, a, b, c);
            }
        }));
        self.input = Some(input);
        // the profile that was loaded before the machine existed
        if let Some(p) = self.profile.clone() {
            self.apply_profile(&p);
        }
        self.toast("instance booting", ToastKind::Info);
        Ok(())
    }

    /// Stop the VM.
    pub fn stop(&mut self) {
        if let Some(m) = self.machine.take() {
            m.shutdown();
            m.wait(5);
            self.toast("instance stopped", ToastKind::Info);
        }
        self.input = None;
        self.guest_stats = None;
        self.helper_connected = false;
        self.repeaters.clear();
        self.pending_up.clear();
    }

    /// Pause/resume.
    pub fn pause(&mut self) -> bool {
        if let Some(m) = &self.machine {
            match m.status() {
                VmStatus::Paused => {
                    m.resume();
                    self.toast("instance resumed", ToastKind::Info);
                    true
                }
                VmStatus::Running => {
                    m.pause();
                    self.toast("instance paused", ToastKind::Info);
                    false
                }
                _ => true,
            }
        } else {
            false
        }
    }

    /// Load a keymap profile as the active one.
    pub fn set_profile(&mut self, p: KeymapProfile) {
        self.apply_profile(&p);
        self.profile = Some(p);
    }

    /// Index the profile's bindings and configure the router's zones.
    fn apply_profile(&mut self, p: &KeymapProfile) {
        let mut keys: HashMap<String, Vec<usize>> = HashMap::new();
        let mut dirs: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
        for (i, b) in p.buttons.iter().enumerate() {
            if b.uses_key() {
                keys.entry(b.key.clone()).or_default().push(i);
            }
            if b.uses_direction_keys() {
                for (dir, k) in b.keys.as_array().iter().enumerate() {
                    if !k.trim().is_empty() {
                        dirs.entry((*k).to_string()).or_default().push((i, dir));
                    }
                }
            }
        }
        self.key_index = keys;
        self.dir_index = dirs;
        self.repeaters.clear();
        if let Some(input) = self.input.as_mut() {
            input.set_sensitivity(p.sensitivity);
            if let Some(stick) = p.buttons.iter().find(|b| b.mode == ButtonMode::Move) {
                input.set_stick_zone(stick.x, stick.y, stick.size);
                input.set_stick_keys(
                    &stick.keys.up,
                    &stick.keys.down,
                    &stick.keys.left,
                    &stick.keys.right,
                );
            }
            if let Some(look) = p.buttons.iter().find(|b| b.mode == ButtonMode::Aim) {
                input.set_look_origin(look.x, look.y);
            }
        }
    }

    /// Keyboard event routing. Returns true when a keymap control
    /// consumed the key (it is not passed to the guest keyboard).
    pub fn key_event(&mut self, logical: &str, pressed: bool) -> bool {
        let mut consumed = false;
        if let Some(idxs) = self.key_index.get(logical).cloned() {
            for i in idxs {
                self.fire_button(i, pressed);
            }
            consumed = true;
        }
        if let Some(uses) = self.dir_index.get(logical).cloned() {
            for (i, dir) in uses {
                self.direction_key(i, dir, logical, pressed);
            }
            consumed = true;
        }
        if consumed {
            return true;
        }
        // not mapped: a guest key press
        self.guest_key(logical, pressed);
        false
    }

    /// Whether a logical key (keyboard or mouse button) drives a
    /// control of the active profile.
    pub fn maps_key(&self, logical: &str) -> bool {
        self.key_index.contains_key(logical) || self.dir_index.contains_key(logical)
    }

    /// Press or release a keymap control by index from the on-screen
    /// overlay (the same path its keyboard binding takes).
    pub fn overlay_press(&mut self, i: usize, pressed: bool) {
        self.fire_button(i, pressed);
    }

    /// Seconds since the machine started (None when nothing runs).
    pub fn uptime_secs(&self) -> Option<u64> {
        self.machine.as_ref().map(|m| m.uptime_ms() / 1000)
    }

    /// A single-key binding was pressed or released.
    pub(crate) fn fire_button(&mut self, i: usize, pressed: bool) {
        let Some(b) = self.profile.as_ref().and_then(|p| p.buttons.get(i)) else {
            return;
        };
        let (id, x, y) = (b.id.clone(), b.x, b.y);
        match b.mode {
            ButtonMode::Tap => {
                if pressed {
                    self.touch_down(&id, x, y);
                    self.pending_up.push((id, Instant::now() + MIN_TAP));
                } else {
                    self.touch_up_soon(&id);
                }
            }
            ButtonMode::Repeat { interval_ms } => {
                if pressed {
                    self.touch_down(&id, x, y);
                    self.pending_up.push((id, Instant::now() + MIN_TAP));
                    self.repeaters.push((
                        i,
                        Instant::now() + Duration::from_millis(u64::from(interval_ms)),
                    ));
                } else {
                    self.touch_up_soon(&id);
                }
            }
            ButtonMode::Hold => {
                if pressed {
                    self.touch_down(&id, x, y);
                } else {
                    self.touch_up(&id);
                }
            }
            ButtonMode::Aim => {
                if let Some(input) = self.input.as_mut() {
                    input.look_capture(pressed);
                }
            }
            ButtonMode::CursorToggle => {
                if pressed {
                    self.toggle_cursor();
                }
            }
            ButtonMode::Android(k) => self.android_key(k, pressed),
            ButtonMode::Shake => {
                if pressed {
                    self.command(Command::Shake { count: 3 });
                }
            }
            ButtonMode::Rotate => {
                if pressed {
                    self.rotate();
                }
            }
            // driven by the direction keys (see `direction_key`)
            ButtonMode::Move | ButtonMode::DPad | ButtonMode::AxisX | ButtonMode::AxisY => {}
        }
    }

    /// A direction key of a joystick, D-pad or axis widget was pressed
    /// or released.
    fn direction_key(&mut self, i: usize, dir: usize, logical: &str, pressed: bool) {
        let Some(b) = self.profile.as_ref().and_then(|p| p.buttons.get(i)) else {
            return;
        };
        let Some(input) = self.input.as_mut() else {
            return;
        };
        match b.mode {
            ButtonMode::Move => {
                input.set_key(logical, pressed);
            }
            ButtonMode::DPad => {
                let (dx, dy) = [(0.0, -1.0), (0.0, 1.0), (-1.0, 0.0), (1.0, 0.0)][dir];
                let (w, h) = input.screen();
                let reach = b.size * h as f32 * 0.3;
                let px = b.x * w as f32 + dx * reach;
                let py = b.y * h as f32 + dy * reach;
                input.hold(&format!("{}:{dir}", b.id), px as i32, py as i32, pressed);
            }
            ButtonMode::AxisX => match dir {
                2 => input.axis_key(0, -1, pressed),
                3 => input.axis_key(0, 1, pressed),
                _ => {}
            },
            ButtonMode::AxisY => match dir {
                0 => input.axis_key(1, -1, pressed),
                1 => input.axis_key(1, 1, pressed),
                _ => {}
            },
            _ => {}
        }
    }

    fn touch_down(&mut self, id: &str, x: f32, y: f32) {
        if let Some(input) = self.input.as_mut() {
            let (px, py) = input.to_pixels(x, y);
            input.hold(id, px, py, true);
        }
    }

    fn touch_up(&mut self, id: &str) {
        if let Some(input) = self.input.as_mut() {
            input.hold(id, 0, 0, false);
        }
    }

    /// Release a tap: now, or when its minimum press time has passed
    /// (whichever is later).
    fn touch_up_soon(&mut self, id: &str) {
        self.pending_up.retain(|(k, _)| k != id);
        self.pending_up.push((id.to_string(), Instant::now()));
    }

    /// Toggle the mouse capture (the "cursor toggle").
    pub fn toggle_cursor(&mut self) -> bool {
        let Some(input) = self.input.as_mut() else {
            return false;
        };
        let on = input.look_toggle();
        self.toast(
            if on {
                "mouse captured for looking - the cursor toggle frees it"
            } else {
                "mouse cursor released"
            },
            ToastKind::Info,
        );
        on
    }

    /// Free the mouse capture.
    pub fn release_cursor(&mut self) {
        if let Some(input) = self.input.as_mut() {
            input.look_capture(false);
        }
    }

    /// An Android navigation or media key.
    pub fn android_key(&mut self, key: AndroidKey, pressed: bool) {
        self.key_code(key.evdev_code(), pressed);
    }

    /// A guest key by Linux evdev code through the helper's keyboard.
    pub fn key_code(&mut self, code: u16, pressed: bool) {
        if let Some(input) = self.input.as_mut() {
            input.key_code(code, pressed);
        }
    }

    /// A guest command (shake, rotate, accelerometer).
    pub fn command(&mut self, cmd: Command) {
        if let Some(input) = self.input.as_mut() {
            input.command(cmd);
        }
    }

    /// Rotate the guest screen: toggles between landscape and portrait.
    pub fn rotate(&mut self) -> bool {
        self.portrait = !self.portrait;
        self.command(Command::Rotate {
            portrait: self.portrait,
        });
        self.toast(
            if self.portrait {
                "rotating to portrait"
            } else {
                "rotating to landscape"
            },
            ToastKind::Info,
        );
        self.portrait
    }

    /// Shake the device.
    pub fn shake(&mut self) {
        self.command(Command::Shake { count: 3 });
    }

    /// Guest keyboard passthrough (PS/2 and helper, ADB fallback).
    pub fn guest_key(&mut self, logical: &str, pressed: bool) {
        if let (Some(m), Some(sc)) = (&self.machine, scancode::set1_make(logical)) {
            m.send_key(sc.make, sc.extended, pressed);
        }
        if let Some(input) = self.input.as_mut() {
            input.guest_key(logical, pressed);
        }
    }

    /// The user's pointer touched the guest screen (normalized
    /// coordinates).
    pub fn touch(&mut self, x: f32, y: f32, down: bool) {
        if let Some(input) = self.input.as_mut() {
            let (px, py) = input.to_pixels(x, y);
            input.touch_pixel(px, py, down);
        }
    }

    /// Relative mouse motion (host pixels): the look drag while the
    /// pointer is captured, the guest's relative mouse otherwise.
    pub fn mouse_move(&mut self, dx: i32, dy: i32) {
        if let Some(input) = self.input.as_mut() {
            if input.look_captured() {
                input.look_delta(dx, dy);
                return;
            }
        }
        if let Some(m) = &self.machine {
            m.mouse_move(dx, dy);
        }
    }

    /// Mouse wheel.
    pub fn mouse_wheel(&mut self, up: bool) {
        if let Some(m) = &self.machine {
            m.mouse_wheel(if up { 1 } else { -1 });
        }
    }

    /// Forget every held key and lift every finger (the window lost
    /// focus or the keymap editor opened).
    pub fn release_all(&mut self) {
        self.repeaters.clear();
        self.pending_up.clear();
        if let Some(input) = self.input.as_mut() {
            input.release_all();
        }
    }

    /// Poll: auto-repeat taps, minimum tap times, look axes, the helper
    /// handshake, guest stats, machine state, toast expiry.
    pub fn poll(&mut self, dt: f32) {
        let now = Instant::now();
        // taps that reached their minimum press time
        let due: Vec<String> = self
            .pending_up
            .iter()
            .filter(|(_, at)| now >= *at)
            .map(|(id, _)| id.clone())
            .collect();
        for id in due {
            self.pending_up.retain(|(k, _)| k != &id);
            self.touch_up(&id);
        }
        // auto-fire
        let due: Vec<usize> = self
            .repeaters
            .iter()
            .filter(|(_, at)| now >= *at)
            .map(|(i, _)| *i)
            .collect();
        for i in due {
            if let Some(b) = self.profile.as_ref().and_then(|p| p.buttons.get(i)) {
                let (id, x, y, interval) = match b.mode {
                    ButtonMode::Repeat { interval_ms } => (
                        b.id.clone(),
                        b.x,
                        b.y,
                        Duration::from_millis(u64::from(interval_ms.max(20))),
                    ),
                    _ => continue,
                };
                self.touch_down(&id, x, y);
                self.pending_up.push((id, now + MIN_TAP));
                if let Some(slot) = self.repeaters.iter_mut().find(|(j, _)| *j == i) {
                    slot.1 = now + interval;
                }
            }
        }
        if let Some(input) = self.input.as_mut() {
            input.tick_axes(dt);
        }

        // The serial helper's handshake: the enginehelper inside the
        // guest says hello over COM2 when Android's boot completes and
        // the first-boot script starts it. Until then events queue in
        // the UART - nothing is lost, but the status flips here.
        let mut hello = false;
        let mut failed: Option<String> = None;
        if let Some(m) = &self.machine {
            let hc = m.helper_connected();
            if hc && !self.helper_connected {
                hello = true;
            }
            self.helper_connected = hc;
            if let VmStatus::Failed(msg) = m.status() {
                if self.failure.is_none() {
                    failed = Some(msg);
                }
            }
        }
        if hello {
            self.toast(
                "Android input service connected - taps and keys are live",
                ToastKind::Ok,
            );
        }
        if let Some(msg) = failed {
            self.failure = Some(msg);
            self.release_all();
        }

        // guest stats every 2s over ADB (needs guest networking; None
        // until eth0 exists - the android-x86 image ships no virtio_net)
        if self.machine.is_some() && self.last_stats_poll.elapsed() >= Duration::from_secs(2) {
            self.last_stats_poll = Instant::now();
            match AdbClient::connect(self.adb_port) {
                Ok(mut adb) => {
                    if let Ok(s) = engine_bridge::guest_stats(&mut adb) {
                        self.guest_stats = Some(s);
                    }
                }
                Err(_) => {
                    self.guest_stats = None;
                }
            }
        }

        // drop toasts older than 6s
        self.toasts
            .retain(|t| t.at.elapsed() < Duration::from_secs(6));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    type Log = Arc<Mutex<Vec<HelperEvent>>>;

    /// A runtime whose input router records every guest event instead of
    /// sending it to a machine (no hypervisor in the test environment).
    fn runtime_with(profile: KeymapProfile) -> (VmRuntime, Log) {
        let mut rt = VmRuntime::new(5555);
        let mut input = InputRouter::new(1280, 720, 5555);
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let sink_log = log.clone();
        input.attach_machine_sink(Box::new(move |ev| sink_log.lock().unwrap().push(ev)));
        rt.input = Some(input);
        rt.set_profile(profile);
        (rt, log)
    }

    fn matching(log: &Log, pred: impl Fn(&HelperEvent) -> bool) -> Vec<HelperEvent> {
        log.lock()
            .unwrap()
            .iter()
            .filter(|e| pred(e))
            .copied()
            .collect()
    }

    #[test]
    fn toast_feed_bounded() {
        let mut rt = VmRuntime::new(5555);
        for i in 0..100 {
            rt.toast(format!("t{i}"), ToastKind::Info);
        }
        assert!(rt.toasts.len() <= 50);
    }

    #[test]
    fn profile_indexing() {
        let mut rt = VmRuntime::new(5555);
        rt.set_profile(engine_keymap::templates::free_fire());
        assert!(rt.key_index.contains_key("MouseLeft"));
        assert!(rt.dir_index.contains_key("KeyW"));
        assert!(rt.dir_index.contains_key("KeyD"));
        assert!(!rt.is_running());
    }

    #[test]
    fn every_template_indexes_its_bindings() {
        for p in engine_keymap::templates::all() {
            let mut rt = VmRuntime::new(5555);
            rt.set_profile(p);
            for b in &rt.profile.as_ref().unwrap().buttons {
                if b.uses_key() {
                    assert!(
                        rt.key_index.get(&b.key).is_some_and(|v| !v.is_empty()),
                        "{}: {} not indexed",
                        rt.profile.as_ref().unwrap().id,
                        b.key
                    );
                }
            }
        }
    }

    #[test]
    fn mapped_key_becomes_a_touch_and_unmapped_one_a_guest_key() {
        let (mut rt, log) = runtime_with(engine_keymap::templates::arcade());
        assert!(rt.key_event("KeyJ", true), "A is bound: consumed");
        let downs = matching(&log, |e| matches!(e, HelperEvent::TouchDown { .. }));
        assert_eq!(downs.len(), 1, "the A button puts a finger down");
        // the finger stays for the minimum tap time, then lifts
        std::thread::sleep(MIN_TAP + Duration::from_millis(20));
        rt.key_event("KeyJ", false);
        rt.poll(0.016);
        assert!(
            matching(&log, |e| matches!(e, HelperEvent::TouchUp { .. })).len() == 1,
            "the finger lifts after the tap"
        );
        log.lock().unwrap().clear();
        assert!(
            !rt.key_event("KeyZ", true),
            "Z is not bound: passes through"
        );
        // ... and reaches Android as a keyboard key exactly once
        assert_eq!(
            matching(&log, |e| matches!(e, HelperEvent::Key { .. })).len(),
            1,
            "the unmapped key is one guest key press"
        );
    }

    #[test]
    fn dpad_directions_touch_towards_the_arrow() {
        let (mut rt, log) = runtime_with(engine_keymap::templates::essentials());
        assert!(rt.key_event("ArrowUp", true));
        let down = matching(&log, |e| matches!(e, HelperEvent::TouchDown { .. }))
            .into_iter()
            .next()
            .expect("a finger went down");
        let HelperEvent::TouchDown { x, y, .. } = down else {
            unreachable!()
        };
        // the D-pad sits at (0.80, 0.78) of a 1280x720 screen
        let (cx, cy) = (0.80 * 1280.0, 0.78 * 720.0);
        assert!((x as f32 - cx).abs() < 2.0, "x={x} stays on the D-pad axis");
        assert!((y as f32) < cy - 20.0, "y={y} moved up from the centre");
        log.lock().unwrap().clear();
        rt.key_event("ArrowUp", false);
        assert!(matching(&log, |e| matches!(e, HelperEvent::TouchUp { .. })).len() == 1);
    }

    #[test]
    fn android_keys_cursor_toggle_and_commands_reach_the_guest() {
        let (mut rt, log) = runtime_with(engine_keymap::templates::essentials());
        rt.android_key(AndroidKey::Back, true);
        rt.android_key(AndroidKey::Back, false);
        let keys = matching(&log, |e| matches!(e, HelperEvent::Key { .. }));
        assert_eq!(keys.len(), 2);
        assert!(matches!(
            keys[0],
            HelperEvent::Key {
                code: 158,
                down: true
            }
        ));
        assert!(matches!(
            keys[1],
            HelperEvent::Key {
                code: 158,
                down: false
            }
        ));

        rt.key_event("Backquote", true);
        assert!(rt.look_captured(), "the cursor toggle captures the mouse");
        rt.release_cursor();
        assert!(!rt.look_captured());

        assert!(!rt.portrait, "the screen starts in landscape");
        assert!(rt.rotate(), "the first toggle goes to portrait");
        assert!(rt.portrait);
        assert!(
            matching(&log, |e| matches!(
                e,
                HelperEvent::Command(Command::Rotate { portrait: true })
            ))
            .len()
                == 1
        );
    }
}
