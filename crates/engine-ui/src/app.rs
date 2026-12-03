//! The EngineApp: navigation shell, top bar, status bar, view routing and
//! global input handling.

use crate::config::AppConfig;
use crate::hoststat::HostSampler;
use crate::runtime::{ToastKind, VmRuntime};
use crate::theme;
use crate::views;
use eframe::App;
use egui::{Context, Key, PointerButton};

/// Navigation destinations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Home,
    Display,
    Library,
    Keymap,
    Images,
    Instances,
    Settings,
}

impl Screen {
    fn title(self) -> &'static str {
        match self {
            Screen::Home => "Home",
            Screen::Display => "Instance",
            Screen::Library => "Library",
            Screen::Keymap => "Key Mapping",
            Screen::Images => "EngineOS Images",
            Screen::Instances => "Instances",
            Screen::Settings => "Settings",
        }
    }
}

const NAV: [Screen; 7] = [
    Screen::Home,
    Screen::Display,
    Screen::Library,
    Screen::Keymap,
    Screen::Images,
    Screen::Instances,
    Screen::Settings,
];

/// The application.
pub struct EngineApp {
    pub cfg: AppConfig,
    pub screen: Screen,
    pub rt: VmRuntime,
    pub host: HostSampler,
    pub tick: u64,
    pub keymap_view: views::keymap::KeymapView,
    pub library_view: views::library::LibraryView,
    pub images_view: views::images::ImagesView,
    pub instances_view: views::instances::InstancesView,
    pub settings_view: views::settings::SettingsView,
    pub home_view: views::home::HomeView,
    pub display_view: views::screen::DisplayView,
    /// First-run import of the bundle shipped next to the executable (the
    /// distribution layout): a worker extracts it; the update loop takes
    /// the result, creates the default instance, and auto-starts it - the
    /// open-it-and-Android-boots experience.
    first_run_import: Option<std::sync::mpsc::Receiver<Result<std::path::PathBuf, String>>>,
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
            eprintln!("engine01: pixels_per_point {detected} -> {scale} (ENGINE01_SCALE)");
        }
        let cfg = AppConfig::load();
        let adb_port = cfg.network.adb_host_port;
        // First run with a distribution bundle next to the executable:
        // import it in the background and boot straight into Android (the
        // result is taken by the update loop, which creates the default
        // instance and starts it).
        let first_run_import = if cfg.instances.is_empty() {
            match views::images::ImagesView::find_bundle_archive() {
                Some(archive) => {
                    eprintln!("engine01: first run - importing {}", archive.display());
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
        let mut rt = VmRuntime::new(adb_port);
        rt.set_profile(engine_keymap::templates::free_fire());
        EngineApp {
            cfg,
            screen: Screen::Home,
            rt,
            host: HostSampler::new(),
            tick: 0,
            keymap_view: views::keymap::KeymapView::new(),
            library_view: views::library::LibraryView::new(),
            images_view: views::images::ImagesView::new(),
            instances_view: views::instances::InstancesView::new(),
            settings_view: views::settings::SettingsView::new(),
            home_view: views::home::HomeView::new(),
            display_view: views::screen::DisplayView::new(),
            first_run_import,
        }
    }

    /// True while the first-run bundle import (the distribution layout)
    /// is still extracting in the background.
    pub fn first_run_importing(&self) -> bool {
        self.first_run_import.is_some()
    }

    /// Take the first-run import result: on success create the default
    /// instance from the imported bundle, save the config, and start it
    /// immediately (the first launch boots into Android, like opening a
    /// shipped emulator).
    fn poll_first_run_import(&mut self) {
        let Some(rx) = self.first_run_import.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(dir)) => {
                eprintln!("engine01: first run - imported {}", dir.display());
                self.rt.toast(
                    format!("EngineOS imported: {}", dir.display()),
                    crate::runtime::ToastKind::Ok,
                );
                self.cfg.ensure_instance(dir.display().to_string());
                self.cfg.save();
                if let Some(inst) = self.cfg.instances.first().cloned() {
                    match self.rt.start(&self.cfg, &inst) {
                        Ok(()) => {
                            self.screen = Screen::Display;
                        }
                        Err(e) => {
                            self.rt.toast(
                                format!("auto-start failed: {e}"),
                                crate::runtime::ToastKind::Error,
                            );
                        }
                    }
                }
            }
            Ok(Err(e)) => {
                self.rt.toast(
                    format!("first-run import failed: {e}"),
                    crate::runtime::ToastKind::Error,
                );
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                // still extracting - keep waiting (show it on the home view)
                self.first_run_import = Some(rx);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
        }
    }

    /// Global keyboard routing (called before view rendering).
    fn route_input(&mut self, ctx: &Context) {
        let events: Vec<egui::Event> = ctx.input(|i| i.events.clone());
        let capture = self.cfg.input.capture_keyboard;
        for ev in events {
            match ev {
                egui::Event::Key {
                    key,
                    pressed,
                    repeat,
                    modifiers,
                    ..
                } => {
                    // app-level shortcuts (always active)
                    if pressed && modifiers.ctrl && !repeat {
                        match key {
                            Key::P => {
                                self.rt.pause();
                                continue;
                            }
                            Key::Comma => {
                                self.screen = Screen::Settings;
                                continue;
                            }
                            _ => {}
                        }
                    }
                    if key == Key::F11 && pressed {
                        // fullscreen toggle
                        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(
                            !ctx.input(|i| i.viewport().fullscreen.unwrap_or(false)),
                        ));
                        continue;
                    }
                    if !capture {
                        continue;
                    }
                    if !repeat {
                        if let Some(logical) = key_name(key) {
                            self.rt.key_event(logical, pressed);
                        }
                    }
                }
                egui::Event::MouseWheel { unit, delta, .. } => {
                    if self.rt.is_running() {
                        let up = match unit {
                            egui::MouseWheelUnit::Line => delta.y > 0.0,
                            egui::MouseWheelUnit::Page => delta.y > 0.0,
                            egui::MouseWheelUnit::Point => delta.y > 0.0,
                        };
                        self.rt.mouse_wheel(up);
                    }
                }
                egui::Event::PointerButton {
                    button, pressed, ..
                } => {
                    if !capture {
                        continue;
                    }
                    match button {
                        PointerButton::Primary => {
                            self.rt.key_event("MouseLeft", pressed);
                        }
                        PointerButton::Secondary => {
                            self.rt.key_event("MouseRight", pressed);
                        }
                        PointerButton::Middle => {
                            self.rt.key_event("MouseMiddle", pressed);
                        }
                        _ => {}
                    }
                }
                egui::Event::MouseMoved(delta) => {
                    // relative motion while aiming (right button held)
                    let aiming = ctx.input(|i| i.pointer.secondary_down());
                    if aiming && self.rt.is_running() {
                        self.rt.mouse_move(delta.x as i32, delta.y as i32);
                    }
                }
                _ => {}
            }
        }
    }
}

/// Map egui keys to the logical key names engine-keymap understands.
pub fn key_name(k: Key) -> Option<&'static str> {
    Some(match k {
        Key::A => "KeyA",
        Key::B => "KeyB",
        Key::C => "KeyC",
        Key::D => "KeyD",
        Key::E => "KeyE",
        Key::F => "KeyF",
        Key::G => "KeyG",
        Key::H => "KeyH",
        Key::I => "KeyI",
        Key::J => "KeyJ",
        Key::K => "KeyK",
        Key::L => "KeyL",
        Key::M => "KeyM",
        Key::N => "KeyN",
        Key::O => "KeyO",
        Key::P => "KeyP",
        Key::Q => "KeyQ",
        Key::R => "KeyR",
        Key::S => "KeyS",
        Key::T => "KeyT",
        Key::U => "KeyU",
        Key::V => "KeyV",
        Key::W => "KeyW",
        Key::X => "KeyX",
        Key::Y => "KeyY",
        Key::Z => "KeyZ",
        Key::Num0 => "Digit0",
        Key::Num1 => "Digit1",
        Key::Num2 => "Digit2",
        Key::Num3 => "Digit3",
        Key::Num4 => "Digit4",
        Key::Num5 => "Digit5",
        Key::Num6 => "Digit6",
        Key::Num7 => "Digit7",
        Key::Num8 => "Digit8",
        Key::Num9 => "Digit9",
        Key::Space => "Space",
        Key::Enter => "Enter",
        Key::Escape => "Escape",
        Key::Tab => "Tab",
        Key::Backspace => "Backspace",
        Key::ArrowLeft => "ArrowLeft",
        Key::ArrowRight => "ArrowRight",
        Key::ArrowUp => "ArrowUp",
        Key::ArrowDown => "ArrowDown",
        Key::Home => "Home",
        Key::End => "End",
        Key::PageUp => "PageUp",
        Key::PageDown => "PageDown",
        Key::Insert => "Insert",
        Key::Delete => "Delete",
        Key::F1 => "F1",
        Key::F2 => "F2",
        Key::F3 => "F3",
        Key::F4 => "F4",
        Key::F5 => "F5",
        Key::F6 => "F6",
        Key::F7 => "F7",
        Key::F8 => "F8",
        Key::F9 => "F9",
        Key::F10 => "F10",
        Key::F11 => "F11",
        Key::F12 => "F12",
        _ => return None,
    })
}

impl App for EngineApp {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.tick = self.tick.wrapping_add(1);
        self.route_input(ctx);
        self.poll_first_run_import();
        self.rt.poll();
        if self.tick.is_multiple_of(30) {
            self.host.sample();
        }

        // ---- top bar ------------------------------------------------------
        egui::TopBottomPanel::top("topbar").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                // brand
                ui.label(
                    egui::RichText::new("ENGINE")
                        .strong()
                        .size(19.0)
                        .color(theme::TEXT),
                );
                ui.label(
                    egui::RichText::new("01")
                        .strong()
                        .size(19.0)
                        .color(theme::ACCENT),
                );
                ui.separator();
                for s in NAV {
                    let selected = self.screen == s;
                    let btn = if selected {
                        egui::Button::new(
                            egui::RichText::new(s.title())
                                .strong()
                                .color(egui::Color32::BLACK),
                        )
                        .fill(theme::ACCENT)
                    } else {
                        egui::Button::new(egui::RichText::new(s.title()).color(theme::TEXT))
                    };
                    if ui.add(btn).clicked() {
                        self.screen = s;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // vm state pill
                    let (label, color) = match self.rt.machine.as_ref().map(|m| m.status()) {
                        Some(engine_core::VmStatus::Running) => ("RUNNING", theme::OK),
                        Some(engine_core::VmStatus::Paused) => ("PAUSED", theme::WARN),
                        Some(engine_core::VmStatus::Failed(_)) => ("FAILED", theme::DANGER),
                        Some(_) | None => ("STOPPED", theme::DIM),
                    };
                    let pill = egui::Frame::default()
                        .fill(color.gamma_multiply(0.18))
                        .rounding(egui::Rounding::same(6.0_f32))
                        .inner_margin(egui::Margin::symmetric(10.0, 4.0));
                    pill.show(ui, |ui| {
                        ui.label(egui::RichText::new(label).strong().size(12.0).color(color));
                    });
                });
            });
            ui.add_space(6.0);
        });

        // ---- status bar ----------------------------------------------------
        egui::TopBottomPanel::bottom("statusbar").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let h = &self.host.current;
                theme::caption(
                    ui,
                    &format!(
                        "Host: CPU {:.0}%  RAM {:.1}/{:.1} GiB  load {:.2}",
                        h.cpu_frac * 100.0,
                        (h.mem_total_kib.saturating_sub(h.mem_avail_kib)) as f32 / 1_048_576.0,
                        h.mem_total_kib as f32 / 1_048_576.0,
                        h.load1
                    ),
                );
                ui.separator();
                if let Some(m) = &self.rt.machine {
                    let s = m.metrics_snapshot();
                    theme::caption(
                        ui,
                        &format!(
                            "VM: {} vCPU  up {}/60s  io {}  net {}",
                            m.cfg.vcpu_count,
                            s.uptime_ms / 1000,
                            s.total_exits,
                            s.net_rx + s.net_tx
                        ),
                    );
                    ui.separator();
                }
                if let Some(g) = &self.rt.guest_stats {
                    theme::caption(
                        ui,
                        &format!(
                            "Guest: Android {}  free {} MiB",
                            g.android,
                            g.mem_free_kib / 1024
                        ),
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    theme::caption(ui, "Engine01 v0.1.0 - 2026 gaming engine");
                });
            });
            ui.add_space(4.0);
        });

        // ---- toasts --------------------------------------------------------
        if !self.rt.toasts.is_empty() {
            egui::Area::new(egui::Id::new("toasts"))
                .anchor(egui::Align2::RIGHT_TOP, [8.0, 44.0])
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    egui::Frame::default()
                        .fill(theme::CARD)
                        .rounding(egui::Rounding::same(8.0_f32))
                        .inner_margin(egui::Margin::same(10.0_f32))
                        .show(ui, |ui| {
                            for t in &self.rt.toasts {
                                let color = match t.kind {
                                    ToastKind::Info => theme::ACCENT,
                                    ToastKind::Ok => theme::OK,
                                    ToastKind::Warn => theme::WARN,
                                    ToastKind::Error => theme::DANGER,
                                };
                                ui.label(egui::RichText::new("• ").color(color));
                                ui.set_row_height(14.0);
                                ui.label(egui::RichText::new(&t.msg).size(12.5).color(theme::TEXT));
                            }
                        });
                });
        }

        // ---- active view ----------------------------------------------------
        egui::CentralPanel::default()
            .frame(
                egui::Frame::default()
                    .fill(theme::BG)
                    .inner_margin(egui::Margin::same(12.0_f32)),
            )
            .show(ctx, |ui| {
                // take the view out to avoid double mutable borrows
                match self.screen {
                    Screen::Home => {
                        let mut v = std::mem::take(&mut self.home_view);
                        v.show(ui, self);
                        self.home_view = v;
                    }
                    Screen::Display => {
                        let mut v = std::mem::take(&mut self.display_view);
                        v.show(ui, self);
                        self.display_view = v;
                    }
                    Screen::Library => {
                        let mut v = std::mem::take(&mut self.library_view);
                        v.show(ui, self);
                        self.library_view = v;
                    }
                    Screen::Keymap => {
                        let mut v = std::mem::take(&mut self.keymap_view);
                        v.show(ui, self);
                        self.keymap_view = v;
                    }
                    Screen::Images => {
                        let mut v = std::mem::take(&mut self.images_view);
                        v.show(ui, self);
                        self.images_view = v;
                    }
                    Screen::Instances => {
                        let mut v = std::mem::take(&mut self.instances_view);
                        v.show(ui, self);
                        self.instances_view = v;
                    }
                    Screen::Settings => {
                        let mut v = std::mem::take(&mut self.settings_view);
                        v.show(ui, self);
                        self.settings_view = v;
                    }
                }
            });

        // keep the UI at ~60fps for smooth gauges + display
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }

    fn save(&mut self, _storage: &mut dyn eframe::Storage) {
        self.cfg.save();
    }
}

impl Drop for EngineApp {
    fn drop(&mut self) {
        self.cfg.save();
    }
}
