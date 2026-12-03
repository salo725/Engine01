//! The EngineApp: navigation rail, the three tabs, the settings and
//! key-mapping dialogs, global keyboard / mouse routing and the
//! screenshot hook used by the automated design review.

use crate::config::AppConfig;
use crate::hoststat::HostSampler;
use crate::runtime::{ToastKind, VmRuntime};
use crate::shortcuts::{self, Action};
use crate::theme::{self, Icon};
use crate::views;
use eframe::App;
use egui::{Context, Key, PointerButton};
use engine_core::HypervisorInfo;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::Duration;

/// The tabs of the navigation rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Emulator,
    Library,
    Instances,
}

/// Lifecycle of the Android device, as the title strip shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmState {
    /// No machine exists.
    Stopped,
    /// The machine runs but the guest input service has not said hello.
    Booting,
    Running,
    Paused,
    /// The machine reported an error (or could not be created).
    Failed,
}

impl VmState {
    pub fn label(self) -> &'static str {
        match self {
            VmState::Stopped => "Stopped",
            VmState::Booting => "Starting Android",
            VmState::Running => "Running",
            VmState::Paused => "Paused",
            VmState::Failed => "Error",
        }
    }

    pub fn color(self) -> egui::Color32 {
        match self {
            VmState::Stopped => theme::DIM,
            VmState::Booting => theme::WARN,
            VmState::Running => theme::OK,
            VmState::Paused => theme::WARN,
            VmState::Failed => theme::DANGER,
        }
    }
}

/// What a held key was routed to, so its release goes to the same place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    Profile,
    Guest,
}

/// Screenshot sequence for the automated design review
/// (`ENGINE01_SMOKE_DIR`): every screen is captured a few frames after it
/// is prepared, then the app closes.
struct Smoke {
    dir: PathBuf,
    shots: Vec<String>,
    index: usize,
    prepared_at: u64,
    waiting: bool,
}

const SMOKE_SHOTS: [&str; 11] = [
    "emulator",
    "overlay",
    "settings",
    "settings-performance",
    "settings-input",
    "settings-shortcuts",
    "settings-diagnostics",
    "keymap",
    "library",
    "instances",
    "stopped",
];

/// The application.
pub struct EngineApp {
    pub cfg: AppConfig,
    pub tab: Tab,
    pub rt: VmRuntime,
    pub host: HostSampler,
    pub hypervisor: HypervisorInfo,
    pub tick: u64,
    pub emulator: views::emulator::EmulatorView,
    pub keymap_view: views::keymap::KeymapView,
    pub library_view: views::library::LibraryView,
    pub instances_view: views::instances::InstancesView,
    pub settings_view: views::settings::SettingsView,
    pub images_view: views::images::ImagesView,
    /// The settings dialog is open.
    pub settings_open: bool,
    /// The key-mapping editor is open.
    pub keymap_open: bool,
    /// The guest screen was clicked last: mouse buttons and the wheel go
    /// to it until something else is clicked.
    pub stage_focus: bool,
    /// A drawn stand-in replaces the guest screen when no VM can run
    /// (`ENGINE01_DEMO=1`, design review only).
    pub demo: bool,
    /// What the environment asked for; the design review turns the
    /// stand-in off for the shot of the stopped state.
    demo_env: bool,
    first_run_import: Option<Receiver<Result<PathBuf, String>>>,
    held: HashMap<Key, Route>,
    cursor_grabbed: bool,
    smoke: Option<Smoke>,
    fps_accum: f32,
    fps_frames: u32,
    /// Frames per second of the last half second (shown in the title strip).
    pub fps: f32,
}

impl EngineApp {
    /// Create the app.
    pub fn new(cc: &eframe::CreationContext<'_>) -> EngineApp {
        theme::install(&cc.egui_ctx);
        // Headless (Xvfb) environments can misdetect the display scale and
        // render zoomed; ENGINE01_SCALE overrides it (1.0 = pixel-perfect).
        let detected = cc.egui_ctx.pixels_per_point();
        let scale = std::env::var("ENGINE01_SCALE")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(detected);
        if (scale - detected).abs() > f32::EPSILON {
            cc.egui_ctx.set_pixels_per_point(scale);
            crate::log_line(&format!(
                "pixels_per_point {detected} -> {scale} (ENGINE01_SCALE)"
            ));
        }

        let cfg = AppConfig::load();
        let hypervisor = engine_core::hypervisor_info();
        crate::log_line(&format!(
            "hypervisor {} available={} {}",
            hypervisor.backend, hypervisor.available, hypervisor.detail
        ));

        // First run with a distribution bundle next to the executable:
        // import it in the background; the update loop creates the default
        // instance and starts it when the extraction finishes.
        let first_run_import = if cfg.instances.is_empty() {
            match views::images::ImagesView::find_bundle_archive() {
                Some(archive) => {
                    crate::log_line(&format!("first run - importing {}", archive.display()));
                    let (tx, rx) = std::sync::mpsc::channel();
                    std::thread::spawn(move || {
                        let r = engine_image::bundle::extract_bundle(
                            &archive,
                            &views::images::ImagesView::images_dir(),
                        )
                        .and_then(|dir| engine_image::bundle::verify_sums(&dir).map(|_| dir));
                        let _ = tx.send(r);
                    });
                    Some(rx)
                }
                None => None,
            }
        } else {
            None
        };

        // The saved keymap, or the default controls (WASD joystick, D-pad,
        // mouse capture).
        let profile = cfg
            .active_keymap
            .as_deref()
            .and_then(views::keymap::KeymapView::load_saved)
            .unwrap_or_else(engine_keymap::templates::essentials);
        let mut rt = VmRuntime::new(cfg.network.adb_host_port);
        rt.set_profile(profile);

        let smoke = Smoke::from_env();
        let mut app = EngineApp {
            cfg,
            tab: Tab::Emulator,
            rt,
            host: HostSampler::new(),
            hypervisor,
            tick: 0,
            emulator: views::emulator::EmulatorView::new(),
            keymap_view: views::keymap::KeymapView::new(),
            library_view: views::library::LibraryView::new(),
            instances_view: views::instances::InstancesView::new(),
            settings_view: views::settings::SettingsView::new(),
            images_view: views::images::ImagesView::new(),
            settings_open: false,
            keymap_open: false,
            stage_focus: false,
            demo: std::env::var_os("ENGINE01_DEMO").is_some(),
            demo_env: std::env::var_os("ENGINE01_DEMO").is_some(),
            first_run_import,
            held: HashMap::new(),
            cursor_grabbed: false,
            smoke,
            fps_accum: 0.0,
            fps_frames: 0,
            fps: 0.0,
        };
        if app.cfg.general.auto_start {
            app.auto_start();
        }
        app
    }

    /// Boot straight into Android: the active instance when there is one
    /// (the first-run import starts itself when its extraction lands).
    fn auto_start(&mut self) {
        if let Some(inst) = self.cfg.active_instance().cloned() {
            self.start_instance(inst);
        }
    }

    /// Start an instance and show it. A failure to create the machine
    /// (no hypervisor, missing image) lands in the stopped card with the
    /// reason, not in a crash.
    pub fn start_instance(&mut self, inst: crate::config::Instance) {
        match self.rt.start(&self.cfg, &inst) {
            Ok(()) => {
                self.tab = Tab::Emulator;
                crate::log_line(&format!("instance {} starting", inst.name));
            }
            Err(e) => {
                crate::log_line(&format!("instance {} failed to start: {e}", inst.name));
                self.rt.failure = Some(e);
                self.tab = Tab::Emulator;
            }
        }
    }

    /// Start the active instance (title strip button).
    pub fn start_active(&mut self) {
        match self.cfg.active_instance().cloned() {
            Some(inst) => self.start_instance(inst),
            None => self.rt.toast(
                "No Android image yet: open Settings > System image to import one",
                ToastKind::Warn,
            ),
        }
    }

    /// The device lifecycle shown in the title strip.
    pub fn vm_state(&self) -> VmState {
        if self.rt.failure.is_some() {
            return VmState::Failed;
        }
        match self.rt.machine.as_ref().map(|m| m.status()) {
            Some(engine_core::VmStatus::Running) => {
                if self.rt.helper_connected {
                    VmState::Running
                } else {
                    VmState::Booting
                }
            }
            Some(engine_core::VmStatus::Paused) => VmState::Paused,
            Some(_) => VmState::Stopped,
            None => VmState::Stopped,
        }
    }

    /// Whether keyboard and mouse reach the Android device right now.
    fn input_live(&self) -> bool {
        self.tab == Tab::Emulator && !self.settings_open && !self.keymap_open
    }

    pub fn open_settings(&mut self) {
        self.settings_open = true;
        self.rt.release_all();
        self.held.clear();
    }

    pub fn open_keymap(&mut self) {
        self.keymap_view.load(self.rt.profile.clone());
        self.keymap_open = true;
        self.rt.release_all();
        self.held.clear();
    }

    /// The first-run bundle import result: create the default instance
    /// and boot it (the "open it and Android starts" experience).
    fn poll_first_run_import(&mut self) {
        let Some(rx) = self.first_run_import.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(dir)) => {
                crate::log_line(&format!("first run - imported {}", dir.display()));
                self.cfg.ensure_instance(dir.display().to_string());
                self.cfg.save();
                if self.cfg.general.auto_start {
                    if let Some(inst) = self.cfg.instances.first().cloned() {
                        self.start_instance(inst);
                    }
                }
            }
            Ok(Err(e)) => {
                self.rt.toast(
                    format!("The bundled Android image could not be imported: {e}"),
                    ToastKind::Error,
                );
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                // still extracting - keep waiting
                self.first_run_import = Some(rx);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
        }
    }

    /// True while the first-run import is still extracting.
    pub fn first_run_importing(&self) -> bool {
        self.first_run_import.is_some()
    }

    // ------------------------------------------------------------------
    // input routing
    // ------------------------------------------------------------------

    fn route_input(&mut self, ctx: &Context) {
        let events: Vec<egui::Event> = ctx.input(|i| i.events.clone());
        for ev in events {
            match ev {
                egui::Event::Key {
                    key,
                    pressed,
                    repeat,
                    modifiers,
                    ..
                } => self.key_route(ctx, key, pressed, repeat, modifiers),
                egui::Event::PointerButton {
                    button,
                    pressed,
                    pos,
                    ..
                } => self.pointer_button(button, pressed, pos),
                // raw motion: only the captured mouse feeds the guest
                egui::Event::MouseMoved(delta) => {
                    if self.rt.look_captured() {
                        self.rt.mouse_move(delta.x as i32, delta.y as i32);
                    }
                }
                egui::Event::MouseWheel { unit, delta, .. } => {
                    if self.input_live() && self.stage_focus && self.rt.is_running() {
                        let up = match unit {
                            egui::MouseWheelUnit::Line | egui::MouseWheelUnit::Page => {
                                delta.y > 0.0
                            }
                            egui::MouseWheelUnit::Point => delta.y > 0.0,
                        };
                        self.rt.mouse_wheel(up);
                    }
                }
                egui::Event::WindowFocused(focused) => {
                    if !focused {
                        self.focus_lost();
                    }
                }
                egui::Event::Screenshot { image, .. } => self.save_smoke(ctx, &image),
                _ => {}
            }
        }
        // the OS cursor follows the capture state: hidden and confined
        // while the mouse looks around, visible again when released
        let captured = self.rt.look_captured();
        if captured != self.cursor_grabbed {
            self.cursor_grabbed = captured;
            let grab = if captured {
                egui::viewport::CursorGrab::Confined
            } else {
                egui::viewport::CursorGrab::None
            };
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(grab));
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorVisible(!captured));
        }
    }

    fn key_route(
        &mut self,
        ctx: &Context,
        key: Key,
        pressed: bool,
        repeat: bool,
        mods: egui::Modifiers,
    ) {
        if !pressed {
            match self.held.remove(&key) {
                Some(Route::Profile) => {
                    if let Some(k) = shortcuts::key_name(key) {
                        self.rt.key_event(k, false);
                    }
                }
                Some(Route::Guest) => {
                    if let Some(k) = shortcuts::key_name(key) {
                        self.rt.guest_key(k, false);
                    }
                }
                _ => {}
            }
            return;
        }
        if repeat {
            // the guest repeats keys on its own
            return;
        }
        // 1. a binding is being captured (key-mapping editor or the
        //    shortcut editor): the next key press becomes the binding
        if self.take_binding(key, mods) {
            return;
        }
        // 2. Escape: free the mouse, close the open dialog
        if key == Key::Escape {
            if self.rt.look_captured() {
                self.rt.release_cursor();
                return;
            }
            if self.settings_open {
                self.settings_open = false;
                return;
            }
            if self.keymap_open {
                self.keymap_open = false;
                self.rt.release_all();
                return;
            }
        }
        // 3. a text field has the keyboard
        if ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        // 4. shortcuts with a modifier always work
        if let Some(action) = shortcuts::find(&self.cfg.shortcuts, key, &mods, true) {
            self.run_action(ctx, action);
            return;
        }
        // 5. an open dialog keeps the keyboard away from the guest
        if !self.input_live() || !self.cfg.input.capture_keyboard {
            return;
        }
        let Some(logical) = shortcuts::key_name(key) else {
            return;
        };
        // 6. a keymap control bound to this key (the runtime also forwards
        //    an unmapped key to the guest, so ask before calling it)
        if self.rt.maps_key(logical) {
            self.rt.key_event(logical, true);
            self.held.insert(key, Route::Profile);
            return;
        }
        // 7. a plain-key shortcut (Escape = Back ...)
        if let Some(action) = shortcuts::find(&self.cfg.shortcuts, key, &mods, false) {
            self.run_action(ctx, action);
            return;
        }
        // 8. the guest keyboard
        self.rt.guest_key(logical, true);
        self.held.insert(key, Route::Guest);
    }

    /// Hand a key press to whichever editor waits for a binding.
    fn take_binding(&mut self, key: Key, mods: egui::Modifiers) -> bool {
        if self.settings_open {
            if let Some(action) = self.settings_view.rebinding {
                if key != Key::Escape {
                    if let Some(sc) = binding_from_press(key, mods) {
                        action.set_binding(&mut self.cfg.shortcuts, &sc.binding());
                        self.cfg.save();
                    }
                }
                self.settings_view.rebinding = None;
                return true;
            }
        }
        if self.keymap_open && self.keymap_view.bind_waiting.is_some() {
            if let Some(logical) = shortcuts::key_name(key) {
                self.keymap_view.bind_pressed(logical);
            } else {
                self.keymap_view.bind_cancelled();
            }
            return true;
        }
        false
    }

    fn pointer_button(&mut self, button: PointerButton, pressed: bool, pos: egui::Pos2) {
        if !self.input_live() || !self.stage_focus || !self.cfg.input.capture_keyboard {
            return;
        }
        if !self.emulator.stage_contains(pos) {
            return;
        }
        let logical = match button {
            PointerButton::Primary => "MouseLeft",
            PointerButton::Secondary => "MouseRight",
            PointerButton::Middle => "MouseMiddle",
            _ => return,
        };
        // A keymap control bound to this mouse button takes it; the
        // stage turns the same click into a touch of its own.
        if self.rt.maps_key(logical) {
            self.rt.key_event(logical, pressed);
        }
    }

    fn focus_lost(&mut self) {
        self.held.clear();
        self.rt.release_all();
        self.rt.release_cursor();
        if self.cfg.general.pause_on_focus_loss {
            if let Some(m) = self.rt.machine.as_ref() {
                if matches!(m.status(), engine_core::VmStatus::Running) {
                    self.rt.pause();
                }
            }
        }
    }

    /// The shake button and its shortcut share one message: the only
    /// sensor in this Android image is a keyboard-controlled orientation
    /// sensor, there is no accelerometer, so apps cannot feel a shake.
    /// Say so instead of pretending.
    pub(crate) fn shake_with_notice(&mut self) {
        if !self.rt.is_running() {
            self.rt
                .toast("Start the Android device first", ToastKind::Warn);
            return;
        }
        self.rt.shake();
        self.rt.toast(
            "Shake sent, but this Android image only has a keyboard-controlled \
             orientation sensor - no accelerometer for apps to feel a shake",
            ToastKind::Warn,
        );
    }

    fn run_action(&mut self, ctx: &Context, action: Action) {
        match action {
            Action::Fullscreen => {
                let on = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!on));
            }
            Action::Pause => {
                self.rt.pause();
            }
            Action::Screenshot => views::emulator::screenshot(self),
            Action::OpenSettings => self.open_settings(),
            Action::Keymap => self.open_keymap(),
            Action::ToggleCursor => {
                if self.rt.is_running() {
                    self.rt.toggle_cursor();
                } else {
                    self.rt
                        .toast("Start the Android device first", ToastKind::Warn);
                }
            }
            Action::Shake => self.shake_with_notice(),
            Action::Rotate => {
                if self.rt.is_running() {
                    self.rt.rotate();
                }
            }
            Action::Back
            | Action::Home
            | Action::Recents
            | Action::VolumeUp
            | Action::VolumeDown
            | Action::VolumeMute => {
                let k = match action {
                    Action::Back => engine_keymap::AndroidKey::Back,
                    Action::Home => engine_keymap::AndroidKey::Home,
                    Action::Recents => engine_keymap::AndroidKey::AppSwitch,
                    Action::VolumeUp => engine_keymap::AndroidKey::VolumeUp,
                    Action::VolumeDown => engine_keymap::AndroidKey::VolumeDown,
                    _ => engine_keymap::AndroidKey::Mute,
                };
                self.rt.android_key(k, true);
                self.rt.android_key(k, false);
            }
        }
    }

    // ------------------------------------------------------------------
    // automated design review
    // ------------------------------------------------------------------

    /// Put the interface into the state a screenshot shows.
    fn prepare_smoke_shot(&mut self, name: &str) {
        self.settings_open = false;
        self.keymap_open = false;
        self.cfg.input.show_overlay = false;
        // the stopped state shows its own card, not the drawn stand-in screen
        self.demo = self.demo_env && name != "stopped";
        match name {
            "emulator" | "stopped" => self.tab = Tab::Emulator,
            "overlay" => {
                self.tab = Tab::Emulator;
                self.cfg.input.show_overlay = true;
            }
            "keymap" => {
                self.tab = Tab::Emulator;
                self.open_keymap();
            }
            "library" => self.tab = Tab::Library,
            "instances" => self.tab = Tab::Instances,
            _ if name.starts_with("settings") => {
                self.tab = Tab::Emulator;
                self.open_settings();
                self.settings_view.section = match name.trim_start_matches("settings-") {
                    "performance" => views::settings::Section::Performance,
                    "display" => views::settings::Section::Display,
                    "image" => views::settings::Section::Image,
                    "network" => views::settings::Section::Network,
                    "input" => views::settings::Section::Input,
                    "audio" => views::settings::Section::Audio,
                    "shortcuts" => views::settings::Section::Shortcuts,
                    "keymap" => views::settings::Section::Keymap,
                    "diagnostics" => views::settings::Section::About,
                    _ => views::settings::Section::General,
                };
            }
            _ => {}
        }
    }

    fn smoke_step(&mut self, ctx: &Context) {
        let (index, waiting, prepared_at) = match &self.smoke {
            Some(s) => (s.index, s.waiting, s.prepared_at),
            None => return,
        };
        if waiting {
            return;
        }
        if prepared_at == 0 {
            let Some(name) = self
                .smoke
                .as_ref()
                .and_then(|s| s.shots.get(index))
                .cloned()
            else {
                return;
            };
            self.prepare_smoke_shot(&name);
            if let Some(s) = self.smoke.as_mut() {
                s.prepared_at = self.tick;
            }
        } else if self.tick >= prepared_at + 8 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot);
            if let Some(s) = self.smoke.as_mut() {
                s.waiting = true;
            }
        }
    }

    fn save_smoke(&mut self, ctx: &Context, image: &egui::ColorImage) {
        let Some(s) = self.smoke.as_mut() else {
            return;
        };
        let name = s.shots[s.index].clone();
        let path = s.dir.join(format!("{:02}-{name}.png", s.index + 1));
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let mut rgb = Vec::with_capacity(image.pixels.len() * 3);
        for c in &image.pixels {
            let c = c.to_opaque();
            rgb.extend_from_slice(&[c.r(), c.g(), c.b()]);
        }
        if std::fs::write(
            &path,
            crate::png::encode(image.size[0], image.size[1], &rgb),
        )
        .is_ok()
        {
            crate::log_line(&format!("smoke screenshot {}", path.display()));
        } else {
            crate::log_line(&format!(
                "smoke screenshot {} could not be written",
                path.display()
            ));
        }
        s.index += 1;
        s.waiting = false;
        s.prepared_at = 0;
        if s.index >= s.shots.len() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    // ------------------------------------------------------------------
    // drawing
    // ------------------------------------------------------------------

    fn draw(&mut self, ctx: &Context) {
        self.draw_nav(ctx);

        egui::CentralPanel::default()
            .frame(egui::Frame::default().fill(theme::BG))
            .show(ctx, |ui| match self.tab {
                Tab::Emulator => {
                    let mut v = std::mem::take(&mut self.emulator);
                    v.show(ui, self);
                    self.emulator = v;
                }
                Tab::Library => {
                    let mut v = std::mem::take(&mut self.library_view);
                    v.show(ui, self);
                    self.library_view = v;
                }
                Tab::Instances => {
                    let mut v = std::mem::take(&mut self.instances_view);
                    v.show(ui, self);
                    self.instances_view = v;
                }
            });

        self.draw_status_bar(ctx);
        self.draw_toasts(ctx);

        if self.settings_open {
            Self::modal(
                ctx,
                "settings-dialog",
                "Settings",
                "Everything the emulator does, in one place",
                egui::vec2(940.0, 640.0),
                self,
                |app| app.settings_open = false,
                |ui, app| {
                    let mut v = std::mem::take(&mut app.settings_view);
                    v.show(ui, app);
                    app.settings_view = v;
                },
            );
        }
        if self.keymap_open {
            Self::modal(
                ctx,
                "keymap-dialog",
                "Key mapping",
                "Drag controls onto the game screen, then bind keys to them",
                egui::vec2(1180.0, 720.0),
                self,
                |app| {
                    app.keymap_open = false;
                    app.rt.release_all();
                },
                |ui, app| {
                    let mut v = std::mem::take(&mut app.keymap_view);
                    v.show(ui, app);
                    app.keymap_view = v;
                },
            );
        }
    }

    fn draw_nav(&mut self, ctx: &Context) {
        egui::SidePanel::left("nav")
            .resizable(false)
            .exact_width(88.0)
            .frame(
                egui::Frame::default()
                    .fill(theme::PANEL)
                    .inner_margin(egui::Margin::symmetric(8.0, 14.0)),
            )
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    theme::draw_icon(ui, Icon::Android, 32.0, theme::ACCENT);
                });
                ui.add_space(6.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        egui::RichText::new("ENGINE")
                            .strong()
                            .size(11.5)
                            .color(theme::TEXT),
                    );
                    ui.label(
                        egui::RichText::new("01")
                            .strong()
                            .size(11.5)
                            .color(theme::ACCENT),
                    );
                });
                ui.add_space(18.0);
                ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
                    for (tab, icon, label) in [
                        (Tab::Emulator, Icon::Monitor, "Emulator"),
                        (Tab::Library, Icon::Gamepad, "Library"),
                        (Tab::Instances, Icon::Smartphone, "Instances"),
                    ] {
                        if nav_item(ui, icon, label, self.tab == tab) {
                            self.tab = tab;
                            self.stage_focus = false;
                            surrender_keyboard_focus(ui);
                        }
                        ui.add_space(4.0);
                    }
                });
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                    ui.add_space(4.0);
                    if nav_item(ui, Icon::Keyboard, "Key map", self.keymap_open) {
                        self.open_keymap();
                    }
                    if nav_item(ui, Icon::Settings, "Settings", self.settings_open) {
                        self.open_settings();
                    }
                });
            });
    }

    fn draw_status_bar(&mut self, ctx: &Context) {
        egui::TopBottomPanel::bottom("statusbar")
            .frame(
                egui::Frame::default()
                    .fill(theme::PANEL)
                    .inner_margin(egui::Margin::symmetric(12.0, 5.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    let h = &self.host.current;
                    let used = h.mem_total_kib.saturating_sub(h.mem_avail_kib);
                    theme::caption(
                        ui,
                        &format!(
                            "Host  CPU {:.0}%  RAM {:.1}/{:.1} GiB",
                            h.cpu_frac * 100.0,
                            used as f32 / 1_048_576.0,
                            h.mem_total_kib as f32 / 1_048_576.0
                        ),
                    );
                    if let Some(m) = &self.rt.machine {
                        let s = m.metrics_snapshot();
                        theme::caption(
                            ui,
                            &format!(
                                "Device  {} vCPU  up {} s  disk {}/{}  net {}",
                                m.cfg.vcpu_count,
                                s.uptime_ms / 1000,
                                s.blk_reads,
                                s.blk_writes,
                                s.net_rx + s.net_tx
                            ),
                        );
                    }
                    if let Some(g) = &self.rt.guest_stats {
                        theme::caption(
                            ui,
                            &format!(
                                "Android {}  {:.0} MiB free",
                                g.android,
                                g.mem_free_kib as f32 / 1024.0
                            ),
                        );
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        theme::caption(ui, &format!("Engine01 {}", theme::VERSION));
                    });
                });
            });
    }

    fn draw_toasts(&mut self, ctx: &Context) {
        if self.rt.toasts.is_empty() {
            return;
        }
        egui::Area::new(egui::Id::new("toasts"))
            .anchor(egui::Align2::RIGHT_TOP, [-12.0, 60.0])
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::default()
                    .fill(theme::CARD)
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                    .rounding(egui::Rounding::same(8.0))
                    .inner_margin(egui::Margin::symmetric(12.0, 8.0))
                    .show(ui, |ui| {
                        ui.set_max_width(420.0);
                        for t in &self.rt.toasts {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let color = match t.kind {
                                    ToastKind::Info => theme::ACCENT,
                                    ToastKind::Ok => theme::OK,
                                    ToastKind::Warn => theme::WARN,
                                    ToastKind::Error => theme::DANGER,
                                };
                                ui.painter().circle_filled(
                                    ui.cursor().left_top() + egui::vec2(4.0, 8.0),
                                    3.5,
                                    color,
                                );
                                ui.add_space(8.0);
                                ui.label(egui::RichText::new(&t.msg).size(12.5).color(theme::TEXT));
                            });
                        }
                    });
            });
    }

    /// A centered dialog over a scrim that swallows clicks outside it.
    #[allow(clippy::too_many_arguments)] // a dialog is its id, title, subtitle, size, app, close hook and body
    fn modal(
        ctx: &Context,
        id: &'static str,
        title: &'static str,
        subtitle: &str,
        size: egui::Vec2,
        app: &mut EngineApp,
        on_close: fn(&mut EngineApp),
        body: fn(&mut egui::Ui, &mut EngineApp),
    ) {
        let screen = ctx.screen_rect();
        // the scrim and the dialog are two areas: each needs its own id,
        // or they overwrite each other's remembered position and size
        let area_id = egui::Id::new(id);
        egui::Area::new(area_id.with("scrim"))
            .order(egui::Order::Middle)
            .show(ctx, |ui| {
                ui.painter().rect_filled(screen, 0.0, theme::SCRIM);
                ui.interact(screen, egui::Id::new("dialog-scrim"), egui::Sense::click());
            });
        let size = egui::vec2(
            size.x.min(screen.width() - 24.0),
            size.y.min(screen.height() - 24.0),
        );
        egui::Area::new(area_id)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .order(egui::Order::Foreground)
            .movable(false)
            .show(ctx, |ui| {
                egui::Frame::default()
                    .fill(theme::PANEL)
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                    .rounding(egui::Rounding::same(12.0))
                    .inner_margin(egui::Margin::same(18.0))
                    .shadow(egui::epaint::Shadow {
                        offset: egui::vec2(0.0, 16.0),
                        blur: 48.0,
                        spread: 0.0,
                        color: egui::Color32::from_black_alpha(140),
                    })
                    .show(ui, |ui| {
                        ui.set_width(size.x);
                        ui.set_max_height(size.y);
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(
                                    egui::RichText::new(title)
                                        .strong()
                                        .size(19.0)
                                        .color(theme::TEXT),
                                );
                                ui.add_space(2.0);
                                theme::caption(ui, subtitle);
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if theme::icon_button(
                                        ui,
                                        Icon::Close,
                                        16.0,
                                        false,
                                        true,
                                        "Close (Esc)",
                                    ) {
                                        on_close(app);
                                    }
                                },
                            );
                        });
                        ui.add_space(10.0);
                        ui.separator();
                        ui.add_space(8.0);
                        body(ui, app);
                    });
            });
    }
}

/// Give the keyboard back to the game: whatever text field had it
/// surrenders its focus.
pub fn surrender_keyboard_focus(ui: &mut egui::Ui) {
    let focused = ui.ctx().memory(|m| m.focused());
    if let Some(id) = focused {
        ui.ctx().memory_mut(|m| m.surrender_focus(id));
    }
}

/// One navigation-rail entry: icon over a short label.
fn nav_item(ui: &mut egui::Ui, icon: Icon, label: &str, selected: bool) -> bool {
    let desired = egui::vec2(70.0, 58.0);
    let (rect, resp) = ui.allocate_exact_size(desired, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if selected {
            theme::ACCENT.gamma_multiply(0.16)
        } else if resp.hovered() {
            theme::WIDGET_HOVER
        } else {
            egui::Color32::TRANSPARENT
        };
        ui.painter()
            .rect_filled(rect, egui::Rounding::same(10.0), fill);
        let color = if selected { theme::ACCENT } else { theme::DIM };
        crate::icons::paint(
            ui.painter(),
            icon,
            egui::Rect::from_center_size(
                rect.center() - egui::vec2(0.0, 9.0),
                egui::vec2(24.0, 24.0),
            ),
            color,
        );
        ui.painter().text(
            rect.center() + egui::vec2(0.0, 17.0),
            egui::Align2::CENTER_CENTER,
            label,
            egui::FontId::proportional(11.5),
            if selected { theme::TEXT } else { theme::DIM },
        );
    }
    resp.clicked()
}

/// The stored binding for a pressed key.
fn binding_from_press(key: Key, m: egui::Modifiers) -> Option<shortcuts::Shortcut> {
    Some(shortcuts::Shortcut {
        key,
        ctrl: m.ctrl,
        alt: m.alt,
        shift: m.shift,
        win: m.mac_cmd,
    })
}

impl Smoke {
    fn from_env() -> Option<Smoke> {
        let dir = PathBuf::from(std::env::var_os("ENGINE01_SMOKE_DIR")?);
        let shots: Vec<String> = std::env::var("ENGINE01_SMOKE_SHOTS")
            .unwrap_or_else(|_| SMOKE_SHOTS.join(","))
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if shots.is_empty() {
            return None;
        }
        Some(Smoke {
            dir,
            shots,
            index: 0,
            prepared_at: 0,
            waiting: false,
        })
    }
}

impl App for EngineApp {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.tick = self.tick.wrapping_add(1);
        let dt = ctx.input(|i| i.stable_dt).min(0.1);
        self.fps_accum += dt;
        self.fps_frames += 1;
        if self.fps_accum >= 0.5 {
            self.fps = self.fps_frames as f32 / self.fps_accum;
            self.fps_accum = 0.0;
            self.fps_frames = 0;
        }
        self.route_input(ctx);
        self.poll_first_run_import();
        self.rt.poll(dt);
        if self.tick.is_multiple_of(30) {
            self.host.sample();
        }

        self.draw(ctx);
        self.smoke_step(ctx);

        // the frame limit; the display refreshes need ~60 fps
        let fps = self.cfg.display.fps.clamp(15, 144);
        ctx.request_repaint_after(Duration::from_millis(u64::from(1000 / fps)));
    }

    fn save(&mut self, _storage: &mut dyn eframe::Storage) {
        self.cfg.save();
    }
}

impl Drop for EngineApp {
    fn drop(&mut self) {
        self.cfg.save();
        crate::log_line("Engine01 closed");
    }
}
