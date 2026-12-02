//! VM runtime: owns the machine, routes input, polls guest stats, tracks
//! the enginehelper handshake and keeps a toast/notification feed.

use crate::config::AppConfig;
use engine_bridge::helper::HelperEvent;
use engine_bridge::input::InputRouter;
use engine_bridge::{AdbClient, GuestStats};
use engine_core::{MachineHandle, VmStatus};
use engine_keymap::scancode;
use engine_keymap::{ButtonMode, KeymapProfile};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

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
    adb_port: u16,
    last_stats_poll: Instant,
    key_index: HashMap<String, Vec<(f32, f32, ButtonMode)>>,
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
            adb_port,
            last_stats_poll: Instant::now(),
            key_index: HashMap::new(),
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

        let mut input = InputRouter::new(screen_w, screen_h, adb_port);
        input.set_sensitivity(cfg.input.sensitivity);
        input.deadzone = cfg.input.deadzone;
        if let Some(p) = &self.profile {
            input.set_stick_zone(0.16, 0.78, 0.32);
            let _ = p;
        }
        // The machine sink: every router event drives the Machine's serial
        // helper route (COM2 -> the guest's enginehelper -> uinput), which
        // works with zero guest networking - the android-x86 9.0-r2 image
        // ships no virtio_net, so the TCP helper/ADB paths have no route
        // there, while the serial route is the CI-proven input path (run
        // 46931258404: a tap opens Gallery, BACK returns to the launcher).
        input.attach_machine_sink(Box::new(move |ev: HelperEvent| match ev {
            HelperEvent::TouchDown { x, y } => {
                machine.helper_touch_down(x.max(0) as u32, y.max(0) as u32)
            }
            HelperEvent::TouchMove { x, y } => {
                machine.helper_touch_move(x.max(0) as u32, y.max(0) as u32)
            }
            HelperEvent::TouchUp => machine.helper_touch_up(),
            HelperEvent::Key { code, down } => machine.helper_key(u32::from(code), down),
            HelperEvent::Ping { .. } => machine.helper_ping(),
        }));
        self.input = Some(input);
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

    /// Load a keymap profile as active.
    pub fn set_profile(&mut self, p: KeymapProfile) {
        let mut idx: HashMap<String, Vec<(f32, f32, ButtonMode)>> = HashMap::new();
        for b in &p.buttons {
            if let Some(v) = idx.get_mut(&b.key) {
                v.push((b.x, b.y, b.mode));
            } else {
                idx.insert(b.key.clone(), vec![(b.x, b.y, b.mode)]);
            }
        }
        self.key_index = idx;
        if let Some(input) = self.input.as_mut() {
            for b in &p.buttons {
                if b.mode == ButtonMode::Move {
                    input.set_stick_zone(b.x, b.y, b.size);
                }
            }
            input.set_sensitivity(p.sensitivity);
        }
        self.profile = Some(p);
    }

    /// Keyboard event routing (returns true if consumed by a profile button).
    pub fn key_event(&mut self, logical: &str, pressed: bool) -> bool {
        // 1) keymap buttons
        if let Some(buttons) = self.key_index.get(logical).cloned() {
            let mut consumed = false;
            for (x, y, mode) in buttons {
                match mode {
                    ButtonMode::Tap | ButtonMode::Repeat { .. } => {
                        if pressed {
                            self.tap(x, y);
                        }
                        consumed = true;
                    }
                    ButtonMode::Hold => {
                        if pressed {
                            self.touch(x, y, true);
                        } else {
                            self.touch(x, y, false);
                        }
                        consumed = true;
                    }
                    ButtonMode::Aim => {
                        if let Some(input) = self.input.as_mut() {
                            input.aim_set(pressed, Some((x, y)));
                        }
                        consumed = true;
                    }
                    ButtonMode::Move => {
                        // handled below via the router's WASD state
                    }
                }
            }
            if let Some(input) = self.input.as_mut() {
                if input.set_key(logical, pressed) {
                    consumed = true;
                }
            }
            if consumed {
                return true;
            }
        }
        // 2) default: forward as a guest key press
        self.guest_key(logical, pressed);
        false
    }

    /// Guest keyboard passthrough (helper fast path, ADB fallback).
    pub fn guest_key(&mut self, logical: &str, pressed: bool) {
        if let (Some(m), Some(sc)) = (&self.machine, scancode::set1_make(logical)) {
            m.send_key(sc.make, sc.extended, pressed);
        }
        if let Some(input) = self.input.as_mut() {
            input.guest_key(logical, pressed);
        }
    }

    /// Tap at normalized guest coordinates.
    pub fn tap(&mut self, x: f32, y: f32) {
        if let Some(input) = self.input.as_mut() {
            input.tap(x, y);
        }
    }

    /// Touch down/up at normalized coordinates.
    pub fn touch(&mut self, x: f32, y: f32, down: bool) {
        if let Some(input) = self.input.as_mut() {
            let (px, py) = input.to_pixels(x, y);
            input.touch_pixel(px, py, down);
        }
    }

    /// Relative mouse motion (host pixels).
    pub fn mouse_move(&mut self, dx: i32, dy: i32) {
        if let (Some(m), Some(input)) = (&self.machine, self.input.as_mut()) {
            if input.has_fast_path() {
                input.aim_delta(dx, dy);
            } else {
                m.mouse_move(dx, dy);
            }
        }
    }

    /// Mouse wheel.
    pub fn mouse_wheel(&mut self, up: bool) {
        if let Some(m) = &self.machine {
            m.mouse_wheel(if up { 1 } else { -1 });
        }
    }

    /// Poll: watch the serial helper handshake, refresh guest stats, reap
    /// toasts.
    pub fn poll(&mut self) {
        // The serial helper's handshake: the enginehelper inside the
        // guest says hello over COM2 when Android's boot completes and
        // the first-boot script starts it. Until then events queue in
        // the UART - nothing is lost, but the status flips here.
        if let Some(m) = &self.machine {
            let hc = m.helper_connected();
            if hc && !self.helper_connected {
                self.toast(
                    "enginehelper connected (serial ttyS1) - low-latency input active",
                    ToastKind::Ok,
                );
            }
            self.helper_connected = hc;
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
        assert!(rt.key_index.contains_key("WASD"));
        assert!(!rt.is_running());
    }
}
