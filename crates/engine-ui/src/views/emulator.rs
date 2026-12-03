//! The Emulator tab: the Android screen in the middle, the control
//! toolbar on its right (Back, Home, Recents, volume, shake, rotate,
//! screenshot, fullscreen, key-map overlay, settings) and the keymap
//! controls drawn over the screen.

use crate::app::{surrender_keyboard_focus, EngineApp, VmState};
use crate::config;
use crate::png;
use crate::runtime::ToastKind;
use crate::shortcuts;
use crate::theme::{self, Icon};
use egui::{Color32, ColorImage, Pos2, Rect, Rounding, Sense, Shape, Stroke, TextureOptions, Ui};
use engine_keymap::{AndroidKey, Button, ButtonMode, KeymapProfile};
use std::time::{SystemTime, UNIX_EPOCH};

/// The Emulator tab.
pub struct EmulatorView {
    tex: Option<egui::TextureHandle>,
    tex_size: Option<[usize; 2]>,
    stage: Option<Rect>,
    /// The pointer went down on an on-screen control: the raw touch
    /// stays suppressed until the button is released.
    overlay_held: Option<usize>,
    /// The pointer is down on the screen as a guest touch.
    touching: bool,
    pointer_was_down: bool,
}

impl EmulatorView {
    /// New view.
    pub fn new() -> EmulatorView {
        EmulatorView {
            tex: None,
            tex_size: None,
            stage: None,
            overlay_held: None,
            touching: false,
            pointer_was_down: false,
        }
    }

    /// Whether a position (screen coordinates) is on the Android screen.
    pub fn stage_contains(&self, pos: Pos2) -> bool {
        self.stage.is_some_and(|r| r.contains(pos))
    }

    /// Render the tab.
    pub fn show(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        self.stage = None;
        self.title_strip(ui, app);
        ui.add_space(8.0);
        let height = ui.available_height();
        ui.horizontal_top(|ui| {
            let rail_w = 64.0;
            let stage_w = (ui.available_width() - rail_w - 10.0).max(160.0);
            let (area, _) = ui.allocate_exact_size(egui::vec2(stage_w, height), Sense::hover());
            self.draw_stage(ui, app, area);
            ui.add_space(10.0);
            ui.allocate_ui_with_layout(
                egui::vec2(rail_w, height),
                egui::Layout::top_down(egui::Align::Center),
                |ui| self.rail(ui, app),
            );
        });
    }

    /// Device name, state and the power / screenshot buttons.
    fn title_strip(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let (name, res) = app
                .cfg
                .active_instance()
                .map(|i| (i.name.clone(), i.resolution()))
                .unwrap_or_else(|| ("No device".into(), String::new()));
            theme::draw_icon(ui, Icon::Smartphone, 22.0, theme::DIM);
            ui.label(
                egui::RichText::new(name)
                    .strong()
                    .size(15.0)
                    .color(theme::TEXT),
            );
            if !res.is_empty() {
                theme::caption(ui, &res);
            }
            let state = app.vm_state();
            theme::pill(ui, state.label(), state.color());
            if state == VmState::Booting {
                if let Some(s) = app.rt.uptime_secs() {
                    theme::caption(
                        ui,
                        &format!("{s} s - the first boot after an import takes about a minute"),
                    );
                }
            }
            if app.cfg.display.show_fps && app.fps > 0.0 {
                theme::caption(ui, &format!("{:.0} fps", app.fps));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                match state {
                    VmState::Stopped => {
                        if theme::accent_icon_button(ui, Icon::Play, "Start").clicked() {
                            app.start_active();
                        }
                    }
                    VmState::Failed => {
                        if theme::accent_icon_button(ui, Icon::Restart, "Retry").clicked() {
                            app.rt.stop();
                            app.start_active();
                        }
                    }
                    VmState::Paused => {
                        if theme::ghost_icon_button(ui, Icon::Play, "Resume").clicked() {
                            app.rt.pause();
                        }
                        if theme::ghost_icon_button(ui, Icon::Power, "Stop").clicked() {
                            app.rt.stop();
                        }
                    }
                    VmState::Running | VmState::Booting => {
                        if theme::ghost_icon_button(ui, Icon::Pause, "Pause").clicked() {
                            app.rt.pause();
                        }
                        if theme::ghost_icon_button(ui, Icon::Power, "Stop").clicked() {
                            app.rt.stop();
                        }
                    }
                }
                if theme::icon_button(
                    ui,
                    Icon::Screenshot,
                    30.0,
                    false,
                    app.rt.is_running(),
                    "Screenshot",
                ) {
                    screenshot(app);
                }
            });
        });
    }

    /// The screen area: bezel, framebuffer (or a stand-in), overlay,
    /// state chips and touch handling.
    fn draw_stage(&mut self, ui: &mut Ui, app: &mut EngineApp, area: Rect) {
        ui.painter()
            .rect_filled(area, Rounding::same(12.0), theme::PANEL);
        ui.painter().rect_stroke(
            area,
            Rounding::same(12.0),
            Stroke::new(1.0_f32, theme::BORDER),
        );
        let inner = area.shrink(14.0);
        let state = app.vm_state();
        let machine = app.rt.machine.clone();
        let live = machine.as_ref().filter(|_| state != VmState::Failed);
        let demo = app.demo && state == VmState::Stopped && !app.first_run_importing();
        if live.is_none() && !demo {
            self.stopped_card(ui, app, inner);
            return;
        }

        let (w, h, bpp) = live.map(|m| m.screen_mode()).unwrap_or((1280, 720, 32));
        let (w, h) = if w > 0 && h > 0 {
            (w as f32, h as f32)
        } else {
            (16.0, 9.0)
        };
        let bezel = 8.0;
        let scale = ((inner.width() - 2.0 * bezel) / w)
            .min((inner.height() - 2.0 * bezel) / h)
            .max(0.05);
        let size = egui::vec2(w * scale, h * scale);
        let frame = Rect::from_center_size(inner.center(), size + 2.0 * egui::vec2(bezel, bezel));
        let screen = Rect::from_center_size(inner.center(), size);
        self.stage = Some(screen);

        ui.painter()
            .rect_filled(frame, Rounding::same(7.0), theme::WIDGET);
        ui.painter().rect_stroke(
            frame,
            Rounding::same(7.0),
            Stroke::new(1.0_f32, theme::BORDER),
        );
        match (&machine, bpp) {
            (Some(m), 32) => self.paint_framebuffer(ui, m, screen),
            _ => paint_placeholder_screen(&ui.painter().clone().with_clip_rect(screen), screen),
        }

        if app.cfg.input.show_overlay {
            self.paint_overlay(ui, app, screen);
        }

        if state == VmState::Booting {
            let text = match app.rt.uptime_secs() {
                Some(s) => format!("Starting Android  ·  {s} s"),
                None => "Starting Android".into(),
            };
            chip(
                ui,
                screen.center_top() + egui::vec2(0.0, 22.0),
                &text,
                theme::WARN,
                true,
            );
        }
        if state == VmState::Paused {
            ui.painter()
                .rect_filled(screen, Rounding::ZERO, Color32::from_black_alpha(150));
            chip(
                ui,
                screen.center(),
                "Paused - press Ctrl+P or Resume",
                theme::TEXT,
                false,
            );
        }
        if app.rt.look_captured() {
            chip(
                ui,
                screen.center_bottom() - egui::vec2(0.0, 22.0),
                "Mouse captured for looking  ·  press ` or Esc to free it",
                theme::ACCENT,
                false,
            );
        }

        self.touch(ui, app, screen);
    }

    /// Upload the guest framebuffer and draw it on the screen rect.
    fn paint_framebuffer(&mut self, ui: &mut Ui, m: &engine_core::MachineHandle, screen: Rect) {
        let (w, h, bpp) = m.screen_mode();
        if bpp != 32 || w == 0 || h == 0 {
            paint_placeholder_screen(&ui.painter().clone().with_clip_rect(screen), screen);
            return;
        }
        let (w, h) = (w as usize, h as usize);
        let stride = w * 4;
        let vram = m.vram();
        let mut img = ColorImage::new([w, h], Color32::BLACK);
        for (row, dst) in img.pixels.chunks_mut(w).enumerate() {
            let Some(src) = vram.get(row * stride..row * stride + stride) else {
                break;
            };
            // guest VBE stores B, G, R, X
            let (px, _tail) = src.as_chunks::<4>();
            for (d, s) in dst.iter_mut().zip(px) {
                *d = Color32::from_rgba_unmultiplied(s[2], s[1], s[0], 255);
            }
        }
        let opts = TextureOptions::LINEAR;
        match self.tex.as_mut() {
            Some(tex) if self.tex_size == Some([w, h]) => tex.set(img, opts),
            _ => {
                self.tex = Some(ui.ctx().load_texture("guest-display", img, opts));
                self.tex_size = Some([w, h]);
            }
        }
        if let Some(tex) = &self.tex {
            let uv = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0));
            ui.painter().image(tex.id(), screen, uv, Color32::WHITE);
        }
    }

    /// The keymap controls of the active profile over the screen.
    fn paint_overlay(&mut self, ui: &mut Ui, app: &mut EngineApp, screen: Rect) {
        let Some(profile) = app.rt.profile.clone() else {
            return;
        };
        let axes = app.rt.input.as_ref().map(|i| i.axes()).unwrap_or([0, 0]);
        let alpha = profile.opacity.clamp(0.15, 1.0);
        for (i, b) in profile.buttons.iter().enumerate() {
            draw_control(
                ui.painter(),
                b,
                screen,
                alpha,
                self.overlay_held == Some(i),
                axes,
                theme::ACCENT,
            );
        }
    }

    /// Pointer on the screen: a touch, an on-screen control press, or a
    /// mouse button bound in the keymap.
    fn touch(&mut self, ui: &mut Ui, app: &mut EngineApp, screen: Rect) {
        let resp = ui.interact(screen, ui.id().with("guest-touch"), Sense::click_and_drag());
        let down = ui.input(|i| i.pointer.primary_down()) && resp.is_pointer_button_down_on();
        let pos = resp.interact_pointer_pos();
        if !app.cfg.input.capture_keyboard {
            self.pointer_was_down = down;
            return;
        }
        let send = |app: &mut EngineApp, pos: Pos2, on: bool| {
            let nx = (pos.x - screen.left()) / screen.width();
            let ny = (pos.y - screen.top()) / screen.height();
            app.rt.touch(nx.clamp(0.0, 1.0), ny.clamp(0.0, 1.0), on);
        };
        if down && !self.pointer_was_down {
            app.stage_focus = true;
            surrender_keyboard_focus(ui);
            if let Some(pos) = pos {
                // an on-screen control takes the press itself
                let hit = if app.cfg.input.show_overlay {
                    app.rt
                        .profile
                        .as_ref()
                        .and_then(|p| hit_test(p, screen, pos))
                } else {
                    None
                };
                if let Some(i) = hit {
                    self.overlay_held = Some(i);
                    app.rt.overlay_press(i, true);
                } else if !app.rt.maps_key("MouseLeft") {
                    self.touching = true;
                    send(app, pos, true);
                }
            }
        } else if down && self.touching {
            if let Some(pos) = pos {
                send(app, pos, true);
            }
        } else if !down {
            if self.touching {
                self.touching = false;
                if let Some(pos) = pos {
                    send(app, pos, false);
                } else {
                    app.rt.touch(0.5, 0.5, false);
                }
            }
            if let Some(i) = self.overlay_held.take() {
                app.rt.overlay_press(i, false);
            }
        }
        self.pointer_was_down = down;
    }

    /// The control toolbar beside the screen.
    fn rail(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        let running = app.rt.is_running();
        egui::ScrollArea::vertical().max_width(60.0).show(ui, |ui| {
            ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                if tool(ui, Icon::Back, "Back", running, false, "Android Back (Esc)") {
                    tap(app, AndroidKey::Back);
                }
                if tool(ui, Icon::Home, "Home", running, false, "Android Home") {
                    tap(app, AndroidKey::Home);
                }
                if tool(ui, Icon::Recents, "Recents", running, false, "Recent apps") {
                    tap(app, AndroidKey::AppSwitch);
                }
                gap(ui);
                if tool(ui, Icon::VolumeUp, "Vol +", running, false, "Volume up") {
                    tap(app, AndroidKey::VolumeUp);
                }
                if tool(ui, Icon::VolumeDown, "Vol -", running, false, "Volume down") {
                    tap(app, AndroidKey::VolumeDown);
                }
                if tool(ui, Icon::VolumeMute, "Mute", running, false, "Mute") {
                    tap(app, AndroidKey::Mute);
                }
                gap(ui);
                if tool(ui, Icon::Shake, "Shake", running, false, "Shake the device") {
                    // one message for the shake, kept next to the action it describes
                    app.shake_with_notice();
                }
                if tool(
                    ui,
                    Icon::Rotate,
                    "Rotate",
                    running,
                    app.rt.portrait,
                    "Rotate the screen (F10)",
                ) {
                    app.rt.rotate();
                }
                gap(ui);
                if tool(
                    ui,
                    Icon::Screenshot,
                    "Shot",
                    running,
                    false,
                    "Screenshot (Ctrl+S)",
                ) {
                    screenshot(app);
                }
                if tool(
                    ui,
                    Icon::Fullscreen,
                    "Full",
                    true,
                    false,
                    "Fullscreen (F11)",
                ) {
                    toggle_fullscreen(ui);
                }
                gap(ui);
                if tool(
                    ui,
                    Icon::Keyboard,
                    "Keys",
                    true,
                    app.keymap_open,
                    "Key mapping editor (Ctrl+K)",
                ) {
                    app.open_keymap();
                }
                if tool(
                    ui,
                    Icon::Eye,
                    "Overlay",
                    true,
                    app.cfg.input.show_overlay,
                    "Show the keymap controls over the screen",
                ) {
                    app.cfg.input.show_overlay = !app.cfg.input.show_overlay;
                    app.cfg.save();
                }
                if tool(
                    ui,
                    Icon::Settings,
                    "Settings",
                    true,
                    app.settings_open,
                    "All emulator settings",
                ) {
                    app.open_settings();
                }
            });
        });
    }

    /// The card shown while no device runs: start, retry, or the first
    /// import in progress.
    fn stopped_card(&mut self, ui: &mut Ui, app: &mut EngineApp, inner: Rect) {
        let card_w = (inner.width() - 24.0).clamp(240.0, 520.0);
        let rect = Rect::from_center_size(inner.center(), egui::vec2(card_w, 330.0));
        let mut card = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::top_down(egui::Align::Center)),
        );
        theme::card().show(&mut card, |ui| {
            ui.set_width(card_w - 28.0);
            ui.vertical_centered(|ui| {
                ui.add_space(6.0);
                if app.first_run_importing() {
                    theme::spinner(ui, 28.0);
                    ui.add_space(10.0);
                    ui.label(egui::RichText::new("Unpacking the Android system image").strong().size(16.0).color(theme::TEXT));
                    ui.add_space(4.0);
                    theme::hint(ui, "This happens once, on the first start. Android boots by itself when the files are in place.");
                    ui.add_space(6.0);
                    return;
                }
                let failure = app.rt.failure.clone();
                match failure {
                    Some(err) => {
                        theme::draw_icon(ui, Icon::Warning, 36.0, theme::DANGER);
                        ui.add_space(10.0);
                        ui.label(egui::RichText::new("Android could not start").strong().size(17.0).color(theme::TEXT));
                        ui.add_space(6.0);
                        ui.add(egui::Label::new(egui::RichText::new(&err).size(13.0).color(theme::TEXT)).wrap());
                        ui.add_space(8.0);
                        if !app.hypervisor.available {
                            if let Some(hint) = &app.hypervisor.hint {
                                theme::hint(ui, hint);
                            }
                        }
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if theme::accent_icon_button(ui, Icon::Restart, "Try again").clicked() {
                                app.rt.stop();
                                app.start_active();
                            }
                            if theme::ghost_icon_button(ui, Icon::Info, "Diagnostics").clicked() {
                                app.settings_view.section = crate::views::settings::Section::About;
                                app.open_settings();
                            }
                        });
                    }
                    None => {
                        theme::draw_icon(ui, Icon::Smartphone, 44.0, theme::DIM);
                        ui.add_space(12.0);
                        ui.label(egui::RichText::new("No Android device is running").strong().size(17.0).color(theme::TEXT));
                        ui.add_space(6.0);
                        if app.cfg.instances.is_empty() {
                            theme::hint(ui, "Import the EngineOS system image once; after that the emulator boots straight into Android.");
                            ui.add_space(10.0);
                            if theme::accent_icon_button(ui, Icon::Download, "Import system image").clicked() {
                                app.settings_view.section = crate::views::settings::Section::Image;
                                app.open_settings();
                            }
                        } else {
                            theme::hint(ui, "Start the device to boot Android. Enable 'Start Android when the window opens' in Settings to skip this step.");
                            ui.add_space(10.0);
                            if theme::accent_icon_button(ui, Icon::Play, "Start Android").clicked() {
                                app.start_active();
                            }
                        }
                    }
                }
                ui.add_space(6.0);
            });
        });
    }
}

impl Default for EmulatorView {
    fn default() -> Self {
        EmulatorView::new()
    }
}

/// Save the guest screen as a PNG in the pictures folder.
pub fn screenshot(app: &mut EngineApp) {
    let Some(m) = app.rt.machine.clone() else {
        app.rt
            .toast("Start the Android device first", ToastKind::Warn);
        return;
    };
    let (w, h, bpp) = m.screen_mode();
    if bpp != 32 || w == 0 || h == 0 {
        app.rt.toast("The screen is not ready yet", ToastKind::Warn);
        return;
    }
    let (w, h) = (w as usize, h as usize);
    let stride = w * 4;
    let vram = m.vram();
    let mut rgb = Vec::with_capacity(w * h * 3);
    for row in 0..h {
        let Some(src) = vram.get(row * stride..row * stride + stride) else {
            break;
        };
        for s in src.as_chunks::<4>().0 {
            rgb.extend_from_slice(&[s[2], s[1], s[0]]);
        }
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let path = config::screenshots_dir().join(format!("engine01-{}.png", timestamp(secs)));
    match std::fs::write(&path, png::encode(w, h, &rgb)) {
        Ok(()) => app.rt.toast(
            format!("Screenshot saved: {}", path.display()),
            ToastKind::Ok,
        ),
        Err(e) => app
            .rt
            .toast(format!("Screenshot failed: {e}"), ToastKind::Error),
    }
}

/// Press and release an Android key.
fn tap(app: &mut EngineApp, key: AndroidKey) {
    app.rt.android_key(key, true);
    app.rt.android_key(key, false);
}

fn gap(ui: &mut Ui) {
    ui.add_space(2.0);
    ui.separator();
    ui.add_space(2.0);
}

/// One toolbar entry: an icon button with a short label under it.
fn tool(ui: &mut Ui, icon: Icon, label: &str, enabled: bool, active: bool, tip: &str) -> bool {
    let mut clicked = false;
    ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
        ui.set_width(48.0);
        clicked = theme::icon_button(ui, icon, 34.0, active, enabled, tip);
        ui.add(
            egui::Label::new(egui::RichText::new(label).size(10.0).color(if enabled {
                theme::DIM
            } else {
                theme::DIM.gamma_multiply(0.45)
            }))
            .sense(Sense::hover()),
        );
    });
    clicked
}

fn toggle_fullscreen(ui: &Ui) {
    let on = ui.input(|i| i.viewport().fullscreen.unwrap_or(false));
    ui.ctx()
        .send_viewport_cmd(egui::ViewportCommand::Fullscreen(!on));
}

/// A small rounded message centred on `center`.
fn chip(ui: &Ui, center: Pos2, text: &str, color: Color32, busy: bool) {
    let font = egui::FontId::proportional(12.5);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, color);
    let w = galley.size().x + 34.0 + if busy { 22.0 } else { 0.0 };
    let rect = Rect::from_center_size(center, egui::vec2(w, 30.0));
    let fill = Color32::from_rgba_unmultiplied(10, 13, 19, 215);
    ui.painter().rect_filled(rect, Rounding::same(15.0), fill);
    ui.painter().rect_stroke(
        rect,
        Rounding::same(15.0),
        Stroke::new(1.0_f32, color.gamma_multiply(0.5)),
    );
    let mut text_pos = rect.center() - egui::vec2(galley.size().x / 2.0, galley.size().y / 2.0);
    if busy {
        text_pos.x += 11.0;
        let d = rect.center() - egui::vec2(w / 2.0 - 17.0, 0.0);
        let t = ui.input(|i| i.time) as f32;
        let a0 = (t * 260.0) % 360.0;
        let pts: Vec<Pos2> = (0..=14)
            .map(|k| {
                let a = (a0 + 100.0 * k as f32 / 14.0).to_radians();
                Pos2::new(d.x + 6.5 * a.cos(), d.y + 6.5 * a.sin())
            })
            .collect();
        ui.painter()
            .add(Shape::line(pts, Stroke::new(2.0_f32, color)));
    }
    ui.painter().galley(text_pos, galley, color);
}

/// `20261203-154500` from a Unix time (UTC).
fn timestamp(secs: u64) -> String {
    let (days, rem) = (secs / 86_400, secs % 86_400);
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let (y0, doy) = (yoe + era * 400, doe - (365 * yoe + yoe / 4 - yoe / 100));
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y0 + 1 } else { y0 };
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// The control under a screen position, if any.
fn hit_test(profile: &KeymapProfile, screen: Rect, pos: Pos2) -> Option<usize> {
    profile.buttons.iter().position(|b| {
        let center = Pos2::new(
            screen.left() + b.x * screen.width(),
            screen.top() + b.y * screen.height(),
        );
        let r = (b.size * screen.height() / 2.0).max(14.0);
        (pos - center).length() <= r
    })
}

/// Draw one keymap control on the screen.
pub(crate) fn draw_control(
    painter: &egui::Painter,
    b: &Button,
    screen: Rect,
    opacity: f32,
    pressed: bool,
    axes: [i32; 2],
    color: Color32,
) {
    let center = Pos2::new(
        screen.left() + b.x * screen.width(),
        screen.top() + b.y * screen.height(),
    );
    let r = (b.size * screen.height() / 2.0).max(14.0);
    let a = |f: f32| (255.0 * f * opacity) as u8;
    let fill = Color32::from_rgba_unmultiplied(
        color.r(),
        color.g(),
        color.b(),
        a(if pressed { 0.55 } else { 0.22 }),
    );
    let stroke = Stroke::new(
        1.6_f32,
        Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a(0.9)),
    );
    let label_color = Color32::from_rgba_unmultiplied(236, 242, 250, a(1.0));
    let label_size = (r * 0.30).clamp(10.0, 13.0);
    let badge = key_badge_text(b);

    match b.mode {
        ButtonMode::DPad => {
            let arm = r * 0.62;
            let rects = [
                Rect::from_min_max(
                    Pos2::new(center.x - arm / 2.0, center.y - r),
                    Pos2::new(center.x + arm / 2.0, center.y + r),
                ),
                Rect::from_min_max(
                    Pos2::new(center.x - r, center.y - arm / 2.0),
                    Pos2::new(center.x + r, center.y + arm / 2.0),
                ),
            ];
            for rc in rects {
                painter.rect_filled(rc, Rounding::same(5.0), fill);
                painter.rect_stroke(rc, Rounding::same(5.0), stroke);
            }
            let tri = |tip: Pos2, left: Pos2, right: Pos2| {
                painter.add(Shape::convex_polygon(
                    vec![tip, left, right],
                    label_color,
                    Stroke::NONE,
                ));
            };
            let t = r * 0.26;
            let s = r * 0.15;
            tri(
                Pos2::new(center.x, center.y - r + t),
                Pos2::new(center.x - s, center.y - r + t + s * 1.4),
                Pos2::new(center.x + s, center.y - r + t + s * 1.4),
            );
            tri(
                Pos2::new(center.x, center.y + r - t),
                Pos2::new(center.x - s, center.y + r - t - s * 1.4),
                Pos2::new(center.x + s, center.y + r - t - s * 1.4),
            );
            tri(
                Pos2::new(center.x - r + t, center.y),
                Pos2::new(center.x - r + t + s * 1.4, center.y - s),
                Pos2::new(center.x - r + t + s * 1.4, center.y + s),
            );
            tri(
                Pos2::new(center.x + r - t, center.y),
                Pos2::new(center.x + r - t - s * 1.4, center.y - s),
                Pos2::new(center.x + r - t - s * 1.4, center.y + s),
            );
            painter.text(
                center,
                egui::Align2::CENTER_CENTER,
                &b.label,
                egui::FontId::proportional(label_size),
                label_color,
            );
            badge_at(
                painter,
                center + egui::vec2(r * 0.72, r * 0.72),
                &badge,
                opacity,
            );
        }
        ButtonMode::Move => {
            painter.circle_stroke(center, r, stroke);
            painter.circle_filled(center, r, fill);
            let knob = center + egui::vec2(axes[0] as f32 * r * 0.5, axes[1] as f32 * r * 0.5);
            painter.circle_filled(
                knob,
                r * 0.38,
                Color32::from_rgba_unmultiplied(140, 92, 255, a(0.85)),
            );
            painter.circle_stroke(
                knob,
                r * 0.38,
                Stroke::new(
                    1.4_f32,
                    Color32::from_rgba_unmultiplied(200, 180, 255, a(0.9)),
                ),
            );
            painter.text(
                center + egui::vec2(0.0, r + 11.0),
                egui::Align2::CENTER_CENTER,
                &b.label,
                egui::FontId::proportional(label_size),
                label_color,
            );
            badge_at(
                painter,
                center + egui::vec2(r * 0.72, -r * 0.72),
                &badge,
                opacity,
            );
        }
        ButtonMode::AxisX | ButtonMode::AxisY => {
            let horizontal = b.mode == ButtonMode::AxisX;
            let size = if horizontal {
                egui::vec2(2.0 * r, r * 0.9)
            } else {
                egui::vec2(r * 0.9, 2.0 * r)
            };
            let rect = Rect::from_center_size(center, size);
            painter.rect_filled(rect, Rounding::same(6.0), fill);
            painter.rect_stroke(rect, Rounding::same(6.0), stroke);
            painter.text(
                center,
                egui::Align2::CENTER_CENTER,
                &b.label,
                egui::FontId::proportional(label_size),
                label_color,
            );
            badge_at(
                painter,
                center + egui::vec2(r * 0.72, r * 0.72),
                &badge,
                opacity,
            );
        }
        _ => {
            painter.circle_filled(center, r, fill);
            painter.circle_stroke(center, r, stroke);
            let text = match b.mode {
                ButtonMode::CursorToggle => "Cursor".to_string(),
                _ => b.label.clone(),
            };
            painter.text(
                center,
                egui::Align2::CENTER_CENTER,
                text,
                egui::FontId::proportional(label_size),
                label_color,
            );
            badge_at(
                painter,
                center + egui::vec2(r * 0.72, r * 0.72),
                &badge,
                opacity,
            );
        }
    }
}

/// The small key cap at the edge of a control.
fn badge_at(painter: &egui::Painter, pos: Pos2, text: &str, opacity: f32) {
    if text.is_empty() {
        return;
    }
    let font = egui::FontId::proportional(10.0);
    let galley = painter.layout_no_wrap(text.to_string(), font, Color32::WHITE);
    let size = galley.size() + 2.0 * egui::vec2(6.0, 2.5);
    let rect = Rect::from_center_size(pos, size);
    painter.rect_filled(
        rect,
        Rounding::same(4.0),
        Color32::from_rgba_unmultiplied(10, 13, 19, (200.0 * opacity) as u8),
    );
    painter.rect_stroke(
        rect,
        Rounding::same(4.0),
        Stroke::new(
            1.0_f32,
            Color32::from_rgba_unmultiplied(0, 217, 255, (170.0 * opacity) as u8),
        ),
    );
    painter.galley(rect.center() - galley.size() / 2.0, galley, Color32::WHITE);
}

/// The short key text shown on a control.
pub(crate) fn key_badge_text(b: &Button) -> String {
    match b.mode {
        ButtonMode::Move | ButtonMode::DPad | ButtonMode::AxisX | ButtonMode::AxisY => {
            let keys: Vec<String> = b
                .keys
                .as_array()
                .iter()
                .filter(|k| !k.trim().is_empty())
                .map(|k| shortcuts::key_display(k))
                .collect();
            if !keys.is_empty() && keys.iter().all(|k| k.chars().count() == 1) {
                keys.join("")
            } else {
                "Arrows".into()
            }
        }
        _ => short_key(&b.key),
    }
}

pub(crate) fn short_key(name: &str) -> String {
    match name {
        "MouseLeft" => "Mouse L".into(),
        "MouseRight" => "Mouse R".into(),
        "MouseMiddle" => "Mouse M".into(),
        _ => shortcuts::key_display(name),
    }
}

/// A stand-in for the Android screen (no framebuffer available): a
/// wallpaper, a status bar and the Android navigation bar, so the
/// stage and the key-mapping editor have something to sit controls on.
pub(crate) fn paint_placeholder_screen(painter: &egui::Painter, screen: Rect) {
    let rows = 48;
    let row_h = screen.height() / rows as f32;
    for i in 0..rows {
        let t = i as f32 / (rows - 1) as f32;
        let lerp = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t) as u8;
        let c = Color32::from_rgb(lerp(0x14, 0x07), lerp(0x25, 0x0C), lerp(0x46, 0x1C));
        let rc = Rect::from_min_size(
            Pos2::new(screen.left(), screen.top() + i as f32 * row_h),
            egui::vec2(screen.width(), row_h + 1.0),
        );
        painter.rect_filled(rc, Rounding::ZERO, c);
    }
    // soft wallpaper shapes
    let blobs = [
        (
            0.22,
            0.35,
            0.34,
            Color32::from_rgba_unmultiplied(0, 217, 255, 38),
        ),
        (
            0.78,
            0.70,
            0.42,
            Color32::from_rgba_unmultiplied(140, 92, 255, 48),
        ),
        (
            0.55,
            0.15,
            0.22,
            Color32::from_rgba_unmultiplied(0, 217, 255, 26),
        ),
    ];
    for (fx, fy, fr, color) in blobs {
        painter.circle_filled(
            Pos2::new(
                screen.left() + fx * screen.width(),
                screen.top() + fy * screen.height(),
            ),
            fr * screen.height(),
            color,
        );
    }
    // status bar
    let bar_h = (screen.height() * 0.045).clamp(16.0, 28.0);
    let bar = Rect::from_min_size(screen.min, egui::vec2(screen.width(), bar_h));
    painter.rect_filled(bar, Rounding::ZERO, Color32::from_black_alpha(70));
    painter.text(
        Pos2::new(bar.left() + bar_h * 0.8, bar.center().y),
        egui::Align2::LEFT_CENTER,
        "12:00",
        egui::FontId::proportional((bar_h * 0.5).max(11.0)),
        Color32::from_white_alpha(220),
    );
    for k in 0..3 {
        painter.rect_filled(
            Rect::from_center_size(
                Pos2::new(bar.right() - bar_h * (0.6 + 0.6 * k as f32), bar.center().y),
                egui::vec2(bar_h * 0.36, bar_h * 0.36),
            ),
            Rounding::same(2.0),
            Color32::from_white_alpha(200),
        );
    }
    // Android navigation bar
    let nav_h = (screen.height() * 0.07).clamp(24.0, 44.0);
    let nav = Rect::from_min_size(
        Pos2::new(screen.left(), screen.bottom() - nav_h),
        egui::vec2(screen.width(), nav_h),
    );
    painter.rect_filled(nav, Rounding::ZERO, Color32::from_black_alpha(90));
    let g = Color32::from_white_alpha(215);
    let cy = nav.center().y;
    let u = nav_h * 0.26;
    let (bx, hx, rx) = (
        screen.left() + screen.width() * 0.25,
        screen.left() + screen.width() * 0.5,
        screen.left() + screen.width() * 0.75,
    );
    // back: triangle
    painter.add(Shape::closed_line(
        vec![
            Pos2::new(bx + u, cy - u),
            Pos2::new(bx - u, cy),
            Pos2::new(bx + u, cy + u),
        ],
        Stroke::new(1.6_f32, g),
    ));
    // home: circle
    painter.circle_stroke(Pos2::new(hx, cy), u * 0.8, Stroke::new(1.6_f32, g));
    // recents: square
    painter.rect_stroke(
        Rect::from_center_size(Pos2::new(rx, cy), egui::vec2(u * 1.5, u * 1.5)),
        Rounding::same(2.0),
        Stroke::new(1.6_f32, g),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_are_utc_file_names() {
        // 2026-12-03 15:45:00 UTC
        assert_eq!(timestamp(1_796_312_700), "20261203-154500");
        // 1970-01-01
        assert_eq!(timestamp(0), "19700101-000000");
    }
}
