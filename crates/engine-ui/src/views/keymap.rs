//! Keymap editor: a phone-shaped canvas with draggable buttons, key
//! binding, mode selection, per-game templates, save/load as JSON.

use crate::app::EngineApp;
use crate::theme;
use egui::{Pos2, Rect, Ui};
use engine_keymap::{Button, ButtonMode, KeymapProfile};
use std::path::PathBuf;

/// Keymap editor state.
pub struct KeymapView {
    pub profile: KeymapProfile,
    pub selected: Option<usize>,
    pub dragging: Option<usize>,
    pub bind_waiting: Option<usize>,
    save_dir: PathBuf,
    load_path: String,
}

impl KeymapView {
    /// New editor loaded with the Free Fire template.
    pub fn new() -> KeymapView {
        KeymapView {
            profile: engine_keymap::templates::free_fire(),
            selected: None,
            dragging: None,
            bind_waiting: None,
            save_dir: default_keymap_dir(),
            load_path: String::new(),
        }
    }

    /// Render.
    pub fn show(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        ui.label(
            egui::RichText::new("Key Mapping")
                .strong()
                .size(22.0)
                .color(theme::TEXT),
        );
        theme::caption(
            ui,
            "Drag controls onto the screen, click a control and press a key to bind it.",
        );
        ui.add_space(10.0);

        ui.horizontal(|ui| {
            egui::ComboBox::from_label("Template")
                .selected_text(self.profile.game.clone())
                .show_ui(ui, |ui| {
                    for t in engine_keymap::templates::all() {
                        let sel = t.game == self.profile.game;
                        if ui.selectable_label(sel, &t.game).clicked() {
                            self.profile = t;
                            self.selected = None;
                        }
                    }
                });
            if ui.button("＋ Control").clicked() {
                self.profile.buttons.push(Button {
                    id: format!("btn{}", self.profile.buttons.len() + 1),
                    label: "New".into(),
                    x: 0.5,
                    y: 0.5,
                    size: 0.1,
                    key: "KeyE".into(),
                    mode: ButtonMode::Tap,
                    color: None,
                });
            }
            if theme::ghost_button(ui, "Apply to Instance").clicked() {
                if let Err(e) = self.profile.validate() {
                    app.rt.toast(e, crate::runtime::ToastKind::Error);
                } else {
                    let p = self.profile.clone();
                    app.rt.set_profile(p);
                    app.rt.toast(
                        format!("keymap '{}' applied", self.profile.name),
                        crate::runtime::ToastKind::Ok,
                    );
                }
            }
        });
        ui.add_space(8.0);

        ui.columns(2, |cols| {
            // ---- editor canvas ------------------------------------------------
            let canvas_size = cols[0].available_size();
            let ui = &mut cols[0];
            let (resp, painter) = ui.allocate_painter(canvas_size, egui::Sense::click_and_drag());
            let rect = resp.rect;
            // phone frame: 9:16 centered
            let frame_w = (rect.height() * 0.92) * 9.0 / 16.0;
            let frame_h = rect.height() * 0.92;
            let frame = Rect::from_center_size(
                Pos2::new(rect.center().x, rect.center().y),
                egui::vec2(frame_w, frame_h),
            );
            painter.rect_filled(frame, egui::Rounding::same(14.0_f32), theme::PANEL);
            painter.rect_stroke(
                frame,
                egui::Rounding::same(14.0_f32),
                egui::Stroke::new(2.0_f32, theme::ACCENT2),
            );
            // notch for realism
            painter.rect_filled(
                Rect::from_center_size(
                    Pos2::new(frame.center().x, frame.top() + 12.0),
                    egui::vec2(60.0, 4.0),
                ),
                egui::Rounding::same(2.0_f32),
                theme::DIM,
            );

            // buttons
            for (i, b) in self.profile.buttons.iter().enumerate() {
                let center = Pos2::new(
                    frame.left() + b.x * frame.width(),
                    frame.top() + b.y * frame.height(),
                );
                let r = b.size * frame.height() / 2.0;
                let selected = self.selected == Some(i);
                let color = if selected {
                    theme::ACCENT
                } else {
                    theme::ACCENT2
                };
                painter.circle_filled(center, r, color.gamma_multiply(0.25));
                painter.circle_stroke(
                    center,
                    r,
                    egui::Stroke::new(selected as i32 as f32 + 1.5, color),
                );
                painter.text(
                    center,
                    egui::Align2::CENTER_CENTER,
                    format!("{}\n{}", b.label, b.key),
                    egui::FontId::proportional(if r > 26.0 { 11.5 } else { 9.5 }),
                    theme::TEXT,
                );
            }

            // drag handling
            let pos = resp.interact_pointer_pos();
            if resp.dragged() {
                if let Some(p) = pos {
                    if frame.contains(p) {
                        if self.dragging.is_none() {
                            self.dragging =
                                self.hit_test(frame, p).map(|(i, _)| i).or(self.selected);
                        }
                        if let Some(i) = self.dragging {
                            if let Some(b) = self.profile.buttons.get_mut(i) {
                                b.x = ((p.x - frame.left()) / frame.width()).clamp(0.02, 0.98);
                                b.y = ((p.y - frame.top()) / frame.height()).clamp(0.02, 0.98);
                            }
                        }
                    }
                }
            } else {
                self.dragging = None;
            }
            if resp.clicked() {
                if let Some(p) = pos {
                    match self.hit_test(frame, p) {
                        Some((i, _)) => {
                            self.selected = Some(i);
                        }
                        None => self.selected = None,
                    }
                }
            }

            // ---- inspector ----------------------------------------------------
            let ui = &mut cols[1];
            egui::ScrollArea::vertical().show(ui, |ui| {
                theme::section_header(ui, "Controls");
                let mut delete: Option<usize> = None;
                let mut bind_waiting = self.bind_waiting;
                let mut duplicate: Option<usize> = None;
                for (i, b) in self.profile.buttons.iter_mut().enumerate() {
                    let is_sel = self.selected == Some(i);
                    let frame_col = if is_sel { theme::ACCENT } else { theme::WIDGET };
                    let mut open = true;
                    egui::collapsing_header::CollapsingHeader::new(
                        egui::RichText::new(format!("{}  ({})", b.label, b.key)).color(if is_sel {
                            theme::ACCENT
                        } else {
                            theme::TEXT
                        }),
                    )
                    .default_open(is_sel)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label("Label:");
                            ui.text_edit_singleline(&mut b.label);
                        });
                        ui.horizontal(|ui| {
                            ui.label("Key:");
                            let waiting = bind_waiting == Some(i);
                            let label = if waiting {
                                "press a key…".to_string()
                            } else {
                                b.key.clone()
                            };
                            if ui.button(label).clicked() {
                                bind_waiting = Some(i);
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label("Mode:");
                            let txt: String = match b.mode {
                                ButtonMode::Tap => "Tap".into(),
                                ButtonMode::Hold => "Hold".into(),
                                ButtonMode::Repeat { .. } => "Auto-fire".into(),
                                ButtonMode::Move => "Joystick (WASD)".into(),
                                ButtonMode::Aim => "Aim (mouse-look)".into(),
                            };
                            egui::ComboBox::from_id_salt(format!("mode-{i}"))
                                .selected_text(txt)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut b.mode, ButtonMode::Tap, "Tap");
                                    ui.selectable_value(&mut b.mode, ButtonMode::Hold, "Hold");
                                    ui.selectable_value(
                                        &mut b.mode,
                                        ButtonMode::Repeat { interval_ms: 90 },
                                        "Auto-fire",
                                    );
                                    ui.selectable_value(
                                        &mut b.mode,
                                        ButtonMode::Move,
                                        "Joystick (WASD)",
                                    );
                                    ui.selectable_value(
                                        &mut b.mode,
                                        ButtonMode::Aim,
                                        "Aim (mouse-look)",
                                    );
                                });
                        });
                        if let ButtonMode::Repeat { interval_ms } = &mut b.mode {
                            ui.add(
                                egui::Slider::new(interval_ms, 30..=500).text("fire interval (ms)"),
                            );
                        }
                        ui.add(egui::Slider::new(&mut b.size, 0.05..=0.3).text("size"));
                        ui.horizontal(|ui| {
                            if ui.button("Duplicate").clicked() {
                                duplicate = Some(i);
                            }
                            if ui.button("Delete").clicked() {
                                delete = Some(i);
                            }
                        });
                    });
                    let _ = frame_col;
                    let _ = &mut open;
                }
                if let Some(i) = delete {
                    self.profile.buttons.remove(i);
                    self.selected = None;
                }
                if let Some(i) = duplicate {
                    let mut c = self.profile.buttons[i].clone();
                    c.id = format!("{}-copy", c.id);
                    c.x = (c.x + 0.05).min(0.95);
                    c.y = (c.y + 0.05).min(0.95);
                    self.profile.buttons.push(c);
                }
                self.bind_waiting = bind_waiting;

                ui.add_space(8.0);
                theme::section_header(ui, "Global");
                ui.add(
                    egui::Slider::new(&mut self.profile.sensitivity, 0.1..=5.0)
                        .text("aim sensitivity"),
                );
                ui.add(
                    egui::Slider::new(&mut app.cfg.input.deadzone, 0.0..=0.6)
                        .text("joystick deadzone"),
                );
                if ui.button("Set joystick deadzone as default").clicked() {
                    app.cfg.save();
                }

                ui.add_space(8.0);
                theme::section_header(ui, "Save / Load");
                ui.horizontal(|ui| {
                    if theme::accent_button(ui, "Save JSON").clicked() {
                        match self.profile.to_json() {
                            Ok(s) => {
                                let p = self.save_dir.join(format!("{}.json", self.profile.id));
                                match std::fs::write(&p, s) {
                                    Ok(()) => app.rt.toast(
                                        format!("saved {}", p.display()),
                                        crate::runtime::ToastKind::Ok,
                                    ),
                                    Err(e) => app.rt.toast(
                                        format!("save failed: {e}"),
                                        crate::runtime::ToastKind::Error,
                                    ),
                                }
                            }
                            Err(e) => app.rt.toast(e, crate::runtime::ToastKind::Error),
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Load path:");
                    ui.text_edit_singleline(&mut self.load_path);
                    if ui.button("Load").clicked() {
                        match std::fs::read_to_string(&self.load_path)
                            .map_err(|e| e.to_string())
                            .and_then(|s| KeymapProfile::from_json(&s))
                        {
                            Ok(p) => {
                                self.profile = p;
                                app.rt
                                    .toast("profile loaded", crate::runtime::ToastKind::Ok);
                            }
                            Err(e) => app.rt.toast(
                                format!("load failed: {e}"),
                                crate::runtime::ToastKind::Error,
                            ),
                        }
                    }
                });
                theme::caption(ui, &format!("save dir: {}", self.save_dir.display()));
            });
        });

        // key binding capture
        if let Some(i) = self.bind_waiting {
            let evs: Vec<egui::Event> = ui.ctx().input(|i| i.events.clone());
            for e in evs {
                if let egui::Event::Key {
                    key, pressed: true, ..
                } = e
                {
                    if let Some(name) = crate::app::key_name(key) {
                        if let Some(b) = self.profile.buttons.get_mut(i) {
                            b.key = name.to_string();
                        }
                        self.bind_waiting = None;
                    } else {
                        self.bind_waiting = None;
                    }
                }
            }
        }
    }

    fn hit_test(&self, frame: Rect, p: Pos2) -> Option<(usize, f32)> {
        for (i, b) in self.profile.buttons.iter().enumerate() {
            let center = Pos2::new(
                frame.left() + b.x * frame.width(),
                frame.top() + b.y * frame.height(),
            );
            let r = b.size * frame.height() / 2.0;
            if (p - center).length() <= r.max(14.0) {
                return Some((i, r));
            }
        }
        None
    }
}

impl Default for KeymapView {
    fn default() -> Self {
        KeymapView::new()
    }
}

fn default_keymap_dir() -> PathBuf {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".into());
    let d = std::path::PathBuf::from(home)
        .join(".engine01")
        .join("keymaps");
    let _ = std::fs::create_dir_all(&d);
    d
}
