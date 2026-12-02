//! The embedded guest display: renders the VBE framebuffer as a texture,
//! aspect-fit, with the emulator toolbar (volume, vibration, rotate,
//! screenshot, fullscreen) and the touch overlay.

use crate::app::EngineApp;
use crate::theme;
use egui::{Color32, ColorImage, TextureOptions, Ui};

/// Display view state.
pub struct DisplayView {
    tex: Option<egui::TextureHandle>,
    screenshot_dir: std::path::PathBuf,
    overlay: bool,
}

impl DisplayView {
    /// New view.
    pub fn new() -> DisplayView {
        DisplayView {
            tex: None,
            screenshot_dir: default_screens_dir(),
            overlay: false,
        }
    }

    /// Render.
    pub fn show(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        // ---- emulator control rail (LDPlayer-style right sidebar) ------
        // The basic control overlay of the emulator interface: Android
        // navigation keys, guest volume, shake, screenshot, the keymap
        // overlay toggle and the settings shortcut, as a slim vertical
        // rail beside the display. Wired through the real input paths
        // (Android keycodes over ADB; the keymap overlay is P2's
        // transparent per-key editor on top of this rail).
        if app.rt.is_running() {
            egui::SidePanel::right("emulator-rail")
                .resizable(false)
                .exact_width(58.0)
                .frame(
                    egui::Frame::group(ui.style())
                        .inner_margin(egui::Margin::symmetric(5.0, 8.0))
                        .fill(theme::PANEL),
                )
                .show_inside(ui, |ui| {
                    ui.with_layout(
                        egui::Layout::top_down_justified(egui::Align::Center),
                        |ui| {
                            if rail_button(ui, "◀", "Back: Android BACK") {
                                android_key(app, 4);
                            }
                            if rail_button(ui, "⌂", "Home: return to the launcher") {
                                android_key(app, 3);
                            }
                            if rail_button(ui, "▦", "Recents: running apps") {
                                android_key(app, 187);
                            }
                            ui.add_space(6.0);
                            ui.separator();
                            if rail_button(ui, "＋", "Volume up") {
                                android_key(app, 24);
                            }
                            if rail_button(ui, "－", "Volume down") {
                                android_key(app, 25);
                            }
                            if rail_button(ui, "🔇", "Volume mute") {
                                android_key(app, 164);
                            }
                            ui.add_space(6.0);
                            ui.separator();
                            if rail_button(ui, "⚡", "Shake the device") {
                                shake(app);
                            }
                            if rail_button(
                                ui,
                                "▤",
                                "Keymap overlay: place keyboard\nkeys over the game (P2 editor)",
                            ) {
                                self.overlay = !self.overlay;
                            }
                            if rail_button(ui, "📷", "Screenshot of the guest display") {
                                self.screenshot(app);
                            }
                            if rail_button(ui, "⚙", "Emulator settings") {
                                app.screen = crate::app::Screen::Settings;
                            }
                        },
                    );
                });
        }

        // ---- toolbar --------------------------------------------------------
        ui.horizontal(|ui| {
            if !app.rt.is_running() {
                theme::caption(ui, "Instance not running - start it from Home.");
            } else {
                if theme::ghost_button(ui, "⏸ Pause").clicked() {
                    app.rt.pause();
                }
                if theme::danger_button(ui, "■ Stop").clicked() {
                    app.rt.stop();
                }
                ui.separator();
                if ui.button("Vol −").clicked() {
                    let v = app.cfg.audio.volume.saturating_sub(1);
                    app.cfg.audio.volume = v;
                    app.cfg.save();
                    if let Some(m) = &app.rt.machine {
                        let _ = m;
                    }
                    apply_volume(app);
                }
                if ui.button("Vol +").clicked() {
                    let v = (app.cfg.audio.volume + 1).min(15);
                    app.cfg.audio.volume = v;
                    app.cfg.save();
                    apply_volume(app);
                }
                if ui.button("Vibrate").clicked() {
                    vibrate(app);
                }
                ui.separator();
                if ui.button("Screenshot").clicked() {
                    self.screenshot(app);
                }
                ui.separator();
                ui.checkbox(&mut app.cfg.input.capture_keyboard, "Capture keyboard")
                    .on_hover_text("Route keyboard/mouse to the guest while focused");
                if app.cfg.input.capture_keyboard {
                    let s = app.rt.profile.as_ref().map(|p| p.game.clone());
                    theme::caption(
                        ui,
                        &format!("profile: {}", s.unwrap_or_else(|| "none".into())),
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.checkbox(&mut self.overlay, "Overlay")
                        .on_hover_text("Show keymap buttons over the game");
                });
            }
        });
        ui.add_space(8.0);

        let Some(m) = app.rt.machine.clone() else {
            theme::card().show(ui, |ui| {
                ui.set_min_height(ui.available_height() - 10.0);
                ui.vertical_centered(|ui| {
                    ui.add_space(60.0);
                    ui.label(
                        egui::RichText::new("No instance running")
                            .strong()
                            .size(18.0)
                            .color(theme::DIM),
                    );
                    ui.add_space(8.0);
                    if theme::accent_button(ui, "▶ Start Instance").clicked() {
                        if let Some(inst) = app.cfg.active_instance().cloned() {
                            match app.rt.start(&app.cfg, &inst) {
                                Ok(()) => {}
                                Err(e) => app.rt.toast(e, crate::runtime::ToastKind::Error),
                            }
                        }
                    }
                });
            });
            return;
        };

        // ---- framebuffer -----------------------------------------------------
        let (w, h, bpp) = m.screen_mode();
        if bpp != 32 {
            ui.label("unsupported framebuffer format");
            return;
        }
        let stride = w as usize * 4;
        let vram = m.vram();

        let tex = self.tex.get_or_insert_with(|| {
            ui.ctx().load_texture(
                "guest-display",
                ColorImage::new([w as usize, h as usize], Color32::BLACK),
                TextureOptions::LINEAR,
            )
        });
        {
            let mut img = ColorImage::new([w as usize, h as usize], Color32::BLACK);
            let pixels = img.pixels.as_mut_slice();
            for row in 0..h as usize {
                let src = &vram[row * stride..row * stride + stride];
                let dst = &mut pixels[row * w as usize..(row + 1) * w as usize];
                let mut i = 0usize;
                for d in dst.iter_mut() {
                    // guest VBE: B,G,R,X -> egui RGBA (unmultiplied)
                    *d = Color32::from_rgba_unmultiplied(src[i + 2], src[i + 1], src[i], 255);
                    i += 4;
                }
            }
            tex.set(img, TextureOptions::LINEAR);
        }

        // aspect-fit the display
        let avail = ui.available_size();
        let scale = (avail.x / w as f32).min(avail.y / h as f32);
        let size = egui::vec2(w as f32 * scale, h as f32 * scale);
        let img_rect = ui
            .allocate_exact_size(size, egui::Sense::click_and_drag())
            .0;
        ui.painter().image(
            tex.id(),
            img_rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );

        // ---- touch overlay ---------------------------------------------------
        if self.overlay {
            if let Some(p) = &app.rt.profile {
                for b in &p.buttons {
                    let center = egui::pos2(
                        img_rect.left() + b.x * img_rect.width(),
                        img_rect.top() + b.y * img_rect.height(),
                    );
                    let r = b.size * img_rect.height() / 2.0;
                    let circle = egui::Rect::from_center_size(center, egui::vec2(r * 2.0, r * 2.0));
                    let color = Color32::from_rgba_unmultiplied(0, 217, 255, 60);
                    ui.painter().circle_filled(center, r, color);
                    ui.painter().circle_stroke(
                        center,
                        r,
                        egui::Stroke::new(
                            1.5_f32,
                            Color32::from_rgba_unmultiplied(0, 217, 255, 160),
                        ),
                    );
                    ui.painter().text(
                        center,
                        egui::Align2::CENTER_CENTER,
                        format!("{}\n{}", b.label, b.key),
                        egui::FontId::proportional(11.0_f32),
                        Color32::from_rgba_unmultiplied(230, 235, 245, 220),
                    );
                    let _ = circle;
                }
            }
        }

        // ---- click-to-touch on the display ------------------------------------
        let response = ui.interact(
            img_rect,
            ui.id().with("guest-touch"),
            egui::Sense::click_and_drag(),
        );
        if app.cfg.input.capture_keyboard {
            if let Some(pos) = response.interact_pointer_pos() {
                if img_rect.contains(pos) {
                    let nx = (pos.x - img_rect.left()) / img_rect.width();
                    let ny = (pos.y - img_rect.top()) / img_rect.height();
                    if response.drag_started() || response.clicked() {
                        app.rt.touch(nx, ny, true);
                    }
                    if response.dragged() {
                        app.rt.touch(nx, ny, true);
                    }
                    if response.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
                        app.rt.touch(nx, ny, false);
                    }
                }
            }
        }
    }

    fn screenshot(&mut self, app: &mut EngineApp) {
        let Some(m) = &app.rt.machine else {
            return;
        };
        let (w, h, _bpp) = m.screen_mode();
        let stride = w as usize * 4;
        let vram = m.vram();
        let dir = &self.screenshot_dir;
        let _ = std::fs::create_dir_all(dir);
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let path = dir.join(format!("engine01-{ts}.ppm"));
        // PPM (P6) is dependency-free; PNG via ADB screencap is also available
        let mut out = Vec::with_capacity(54 + w as usize * h as usize * 3);
        out.extend_from_slice(format!("P6\n{w} {h}\n255\n").as_bytes());
        for row in 0..h as usize {
            let src = &vram[row * stride..row * stride + stride];
            let mut i = 0usize;
            while i + 3 < src.len() {
                out.extend_from_slice(&[src[i + 2], src[i + 1], src[i]]);
                i += 4;
            }
        }
        match std::fs::write(&path, out) {
            Ok(()) => app.rt.toast(
                format!("screenshot saved: {}", path.display()),
                crate::runtime::ToastKind::Ok,
            ),
            Err(e) => app.rt.toast(
                format!("screenshot failed: {e}"),
                crate::runtime::ToastKind::Error,
            ),
        }
    }
}

impl Default for DisplayView {
    fn default() -> Self {
        DisplayView::new()
    }
}

fn default_screens_dir() -> std::path::PathBuf {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".into());
    std::path::PathBuf::from(home)
        .join("Pictures")
        .join("Engine01")
}

fn apply_volume(app: &mut EngineApp) {
    let v = if app.cfg.audio.mute {
        0
    } else {
        app.cfg.audio.volume
    };
    let port = app.cfg.network.adb_host_port;
    if app.rt.is_running() {
        std::thread::spawn(move || {
            if let Ok(mut adb) = engine_bridge::AdbClient::connect(port) {
                let _ = adb.set_volume(v);
            }
        });
    }
}

fn vibrate(app: &mut EngineApp) {
    let port = app.cfg.network.adb_host_port;
    if app.rt.is_running() {
        std::thread::spawn(move || {
            if let Ok(mut adb) = engine_bridge::AdbClient::connect(port) {
                let _ = adb.vibrate(300);
            }
        });
    }
}

/// The rail's shake: a rapid three-pulse vibration burst, the emulator
/// idiom for "shake the device" (a real accelerometer emulation is a
/// later sensor item; the tactile burst is the visible response).
fn shake(app: &mut EngineApp) {
    let port = app.cfg.network.adb_host_port;
    if app.rt.is_running() {
        std::thread::spawn(move || {
            if let Ok(mut adb) = engine_bridge::AdbClient::connect(port) {
                let _ = adb.vibrate(120);
                std::thread::sleep(std::time::Duration::from_millis(120));
                let _ = adb.vibrate(120);
                std::thread::sleep(std::time::Duration::from_millis(120));
                let _ = adb.vibrate(120);
            }
        });
    }
}

/// One rail key: the machine's serial helper route (COM2 -> the guest's
/// enginehelper -> uinput keyboard) with the EVDDEV code Android's
/// Generic.kl maps for the rail's semantic key, falling back to the
/// unambiguous Android keycode over ADB when the guest service is not
/// up yet or the image has networking. Android keycodes and evdev codes
/// are different tables - BACK is Android 4 but evdev 158 (the proof run
/// initially pressed KEY_3 - evdev 4 - until this was untangled).
fn android_key(app: &mut EngineApp, keycode: u16) {
    if let Some(m) = &app.rt.machine {
        if let Some(evdev) = rail_evdev_code(keycode) {
            if m.helper_connected() {
                m.helper_key(evdev, true);
                m.helper_key(evdev, false);
                return;
            }
        }
    }
    let port = app.cfg.network.adb_host_port;
    if app.rt.is_running() {
        std::thread::spawn(move || {
            if let Ok(mut adb) = engine_bridge::AdbClient::connect(port) {
                let _ = adb.key_event(keycode);
            }
        });
    }
}

/// The rail's Android keycodes mapped to the evdev codes Android's
/// Generic.kl binds them to (the uinput keyboard speaks evdev).
const fn rail_evdev_code(keycode: u16) -> Option<u32> {
    match keycode {
        4 => Some(158),   // BACK <- KEY_BACK
        3 => Some(102),   // HOME <- KEY_HOME
        187 => Some(163), // APP_SWITCH (Recents) <- KEY_APPSELECT
        24 => Some(115),  // VOLUME_UP <- KEY_VOLUMEUP
        25 => Some(114),  // VOLUME_DOWN <- KEY_VOLUMEDOWN
        164 => Some(113), // VOLUME_MUTE <- KEY_MUTE
        _ => None,
    }
}

/// A square touch-friendly rail button.
fn rail_button(ui: &mut Ui, icon: &str, tooltip: &str) -> bool {
    let r = ui.add(
        egui::Button::new(egui::RichText::new(icon).size(16.0)).min_size(egui::vec2(44.0, 40.0)),
    );
    r.on_hover_text(tooltip).clicked()
}
