//! The key-mapping editor: the game screen with its controls on top.
//! Controls are dragged into place, resized, bound to keyboard or mouse
//! keys and given a behaviour (tap, hold, auto-fire, joystick, D-pad,
//! look axes, aim, cursor toggle, Android keys, shake, rotate).

use crate::app::EngineApp;
use crate::config;
use crate::runtime::ToastKind;
use crate::theme::{self, Icon};
use crate::views::emulator::{draw_control, key_badge_text, paint_placeholder_screen, short_key};
use egui::{Pos2, Rect, Sense, Stroke, Ui};
use engine_keymap::{AndroidKey, Button, ButtonMode, KeymapProfile, WidgetKeys};

/// What the next key press binds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindTarget {
    /// The single key of a control.
    Key(usize),
    /// Direction `d` (0 up, 1 down, 2 left, 3 right) of a control.
    Direction(usize, usize),
}

/// The behaviours a control can have, as the editor lists them.
const MODES: [(&str, ButtonMode); 12] = [
    ("Tap - one touch per press", ButtonMode::Tap),
    ("Hold - touch stays while pressed", ButtonMode::Hold),
    (
        "Auto-fire - repeats while pressed",
        ButtonMode::Repeat { interval_ms: 90 },
    ),
    ("Joystick - four keys move", ButtonMode::Move),
    ("D-pad - four directions", ButtonMode::DPad),
    (
        "Look - horizontal axis (left / right keys)",
        ButtonMode::AxisX,
    ),
    ("Look - vertical axis (up / down keys)", ButtonMode::AxisY),
    ("Aim - look while the key is held", ButtonMode::Aim),
    (
        "Cursor toggle - capture or free the mouse",
        ButtonMode::CursorToggle,
    ),
    (
        "Android key - Back, Home, volume ...",
        ButtonMode::Android(AndroidKey::Back),
    ),
    ("Shake the device", ButtonMode::Shake),
    ("Rotate the screen", ButtonMode::Rotate),
];

/// Keys handed to new controls when their usual default is taken.
const KEY_POOL: [&str; 20] = [
    "KeyQ", "KeyE", "KeyF", "KeyG", "KeyH", "KeyJ", "KeyK", "KeyL", "KeyN", "KeyP", "KeyR", "KeyT",
    "KeyU", "KeyV", "KeyX", "KeyY", "KeyZ", "F1", "F2", "F3",
];

/// Key-mapping editor state.
pub struct KeymapView {
    /// The profile being edited.
    pub profile: KeymapProfile,
    /// The selected control.
    pub selected: Option<usize>,
    /// The control (or direction) waiting for a key press.
    pub bind_waiting: Option<BindTarget>,
    dragging: Option<usize>,
    drag_offset: egui::Vec2,
    resizing: bool,
    pointer_was_down: bool,
}

impl KeymapView {
    /// New editor with the default controls.
    pub fn new() -> KeymapView {
        KeymapView {
            profile: engine_keymap::templates::essentials(),
            selected: None,
            bind_waiting: None,
            dragging: None,
            drag_offset: egui::Vec2::ZERO,
            resizing: false,
            pointer_was_down: false,
        }
    }

    /// Load a profile into the editor (the default controls when
    /// `None`).
    pub fn load(&mut self, profile: Option<KeymapProfile>) {
        self.profile = profile.unwrap_or_else(engine_keymap::templates::essentials);
        self.selected = None;
        self.bind_waiting = None;
        self.dragging = None;
    }

    /// A profile saved earlier under `~/.engine01/keymaps/<id>.json`.
    pub fn load_saved(id: &str) -> Option<KeymapProfile> {
        let text =
            std::fs::read_to_string(config::keymaps_dir().join(format!("{id}.json"))).ok()?;
        KeymapProfile::from_json(&text).ok()
    }

    /// The key press that was waited for.
    pub fn bind_pressed(&mut self, logical: &str) {
        let Some(target) = self.bind_waiting.take() else {
            return;
        };
        let buttons = &mut self.profile.buttons;
        match target {
            BindTarget::Key(i) => {
                if let Some(b) = buttons.get_mut(i) {
                    b.key = logical.to_string();
                }
            }
            BindTarget::Direction(i, d) => {
                if let Some(b) = buttons.get_mut(i) {
                    let slot = match d {
                        0 => &mut b.keys.up,
                        1 => &mut b.keys.down,
                        2 => &mut b.keys.left,
                        _ => &mut b.keys.right,
                    };
                    *slot = logical.to_string();
                }
            }
        }
    }

    /// The binding capture was cancelled (Escape).
    pub fn bind_cancelled(&mut self) {
        self.bind_waiting = None;
    }

    fn save_to_disk(&self) -> Result<std::path::PathBuf, String> {
        let json = self.profile.to_json()?;
        let path = config::keymaps_dir().join(format!("{}.json", self.profile.id));
        std::fs::write(&path, json).map_err(|e| e.to_string())?;
        Ok(path)
    }

    /// Validate, save and make the profile the active one.
    pub(crate) fn apply(
        &mut self,
        rt: &mut crate::runtime::VmRuntime,
        cfg: &mut crate::config::AppConfig,
    ) {
        if let Err(e) = self.profile.validate() {
            rt.toast(format!("Key map not applied: {e}"), ToastKind::Error);
            return;
        }
        match self.save_to_disk() {
            Ok(path) => {
                cfg.active_keymap = Some(self.profile.id.clone());
                cfg.save();
                rt.set_profile(self.profile.clone());
                cfg.input.show_overlay = true;
                rt.toast(
                    format!("Key map applied and saved to {}", path.display()),
                    ToastKind::Ok,
                );
            }
            Err(e) => {
                rt.set_profile(self.profile.clone());
                rt.toast(
                    format!("Key map applied, but saving it failed: {e}"),
                    ToastKind::Warn,
                );
            }
        }
    }

    /// A control with an id no other control uses.
    fn add_control(&mut self, mode: ButtonMode, x: f32, y: f32) -> usize {
        let mut n = self.profile.buttons.len() + 1;
        while self
            .profile
            .buttons
            .iter()
            .any(|b| b.id == format!("btn{n}"))
        {
            n += 1;
        }
        let (label, key): (&str, String) = match mode {
            ButtonMode::Move => ("Move", String::new()),
            ButtonMode::DPad => ("D-pad", String::new()),
            ButtonMode::AxisX => ("Look X", String::new()),
            ButtonMode::AxisY => ("Look Y", String::new()),
            ButtonMode::Aim => ("Aim", self.key_or_free("MouseRight").to_string()),
            ButtonMode::CursorToggle => ("Cursor", self.key_or_free("Backquote").to_string()),
            ButtonMode::Android(k) => (k.label(), self.free_key().to_string()),
            ButtonMode::Shake => ("Shake", self.key_or_free("F9").to_string()),
            ButtonMode::Rotate => ("Rotate", self.key_or_free("F10").to_string()),
            ButtonMode::Repeat { .. } => ("Fire", self.key_or_free("MouseLeft").to_string()),
            _ => ("Tap", self.free_key().to_string()),
        };
        let mut b = Button {
            id: format!("btn{n}"),
            label: label.into(),
            x,
            y,
            size: if matches!(mode, ButtonMode::Move | ButtonMode::DPad) {
                0.28
            } else {
                0.11
            },
            key,
            mode,
            color: None,
            keys: WidgetKeys::default(),
        };
        if b.uses_direction_keys() {
            b.keys = default_direction_keys(&b.mode);
        }
        self.profile.buttons.push(b);
        self.profile.buttons.len() - 1
    }

    /// A preferred default key, or the first free reserve key when
    /// another control already uses it.
    fn key_or_free(&self, preferred: &'static str) -> &'static str {
        if self.key_taken(preferred) {
            self.free_key()
        } else {
            preferred
        }
    }

    /// The first key of the reserve pool that no control uses yet.
    fn free_key(&self) -> &'static str {
        KEY_POOL
            .iter()
            .find(|k| !self.key_taken(k))
            .copied()
            .unwrap_or("KeyE")
    }

    /// Whether a key (or one of the four direction keys) is bound already.
    fn key_taken(&self, key: &str) -> bool {
        self.profile
            .buttons
            .iter()
            .any(|b| b.key == key || b.keys.as_array().contains(&key))
    }

    /// Render the editor.
    pub fn show(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        self.toolbar(ui, app);
        ui.add_space(8.0);
        let inspector_w = 320.0;
        let height = ui.available_height() - 4.0;
        ui.horizontal_top(|ui| {
            let canvas_w = (ui.available_width() - inspector_w - 12.0).max(240.0);
            let (area, resp) =
                ui.allocate_exact_size(egui::vec2(canvas_w, height), Sense::click_and_drag());
            self.canvas(ui, area, resp);
            ui.add_space(12.0);
            ui.allocate_ui_with_layout(
                egui::vec2(inspector_w, height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| self.inspector(ui),
            );
        });
    }

    fn toolbar(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        ui.horizontal(|ui| {
            ui.label("Template");
            let current = self.profile.game.clone();
            egui::ComboBox::from_id_salt("keymap-template")
                .selected_text(current)
                .show_ui(ui, |ui| {
                    for t in engine_keymap::templates::all() {
                        if ui
                            .selectable_label(t.id == self.profile.id, &t.name)
                            .clicked()
                        {
                            self.load(Some(t));
                        }
                    }
                });
            ui.label("Name");
            ui.add(
                egui::TextEdit::singleline(&mut self.profile.name)
                    .desired_width(240.0)
                    .hint_text("Name of this key map"),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::accent_icon_button(ui, Icon::Check, "Apply to device").clicked() {
                    self.apply(&mut app.rt, &mut app.cfg);
                }
                if theme::ghost_icon_button(ui, Icon::Save, "Save").clicked() {
                    match self.save_to_disk() {
                        Ok(path) => app.rt.toast(
                            format!("Key map saved to {}", path.display()),
                            ToastKind::Ok,
                        ),
                        Err(e) => app
                            .rt
                            .toast(format!("Saving the key map failed: {e}"), ToastKind::Error),
                    }
                }
                egui::ComboBox::from_id_salt("add-control")
                    .selected_text("+ Add control")
                    .show_ui(ui, |ui| {
                        for (label, mode) in MODES {
                            if ui.selectable_label(false, label).clicked() {
                                let i = self.add_control(mode, 0.5, 0.5);
                                self.selected = Some(i);
                                self.bind_waiting = None;
                            }
                        }
                    });
            });
        });
    }

    /// The screen with the controls; drag to move, the side handle
    /// resizes, a double-click on empty space adds a tap control.
    fn canvas(&mut self, ui: &mut Ui, area: Rect, resp: egui::Response) {
        ui.painter()
            .rect_filled(area, egui::Rounding::same(10.0), theme::CARD);
        let inner = area.shrink(12.0);
        let scale = (inner.width() / 16.0).min(inner.height() / 9.0);
        let screen = Rect::from_center_size(inner.center(), egui::vec2(16.0 * scale, 9.0 * scale));
        let painter = ui.painter().with_clip_rect(area);
        paint_placeholder_screen(&painter, screen);
        ui.painter().rect_stroke(
            screen,
            egui::Rounding::ZERO,
            Stroke::new(1.0_f32, theme::BORDER),
        );

        let sel = self.selected;
        for (i, b) in self.profile.buttons.iter().enumerate() {
            draw_control(
                &painter,
                b,
                screen,
                1.0,
                false,
                [0, 0],
                if sel == Some(i) {
                    theme::ACCENT
                } else {
                    theme::ACCENT2
                },
            );
        }
        if let Some(i) = sel {
            if let Some(b) = self.profile.buttons.get(i) {
                let center = control_center(b, screen);
                let r = control_radius(b, screen);
                let ring = Stroke::new(1.5_f32, theme::ACCENT.gamma_multiply(0.8));
                ui.painter().circle_stroke(center, r + 5.0, ring);
                let handle = resize_handle(center, r);
                ui.painter()
                    .rect_filled(handle, egui::Rounding::same(3.0), theme::ACCENT);
                ui.painter().rect_stroke(
                    handle,
                    egui::Rounding::same(3.0),
                    Stroke::new(1.0_f32, theme::TEXT),
                );
                ui.painter().text(
                    center - egui::vec2(0.0, r + 16.0),
                    egui::Align2::CENTER_CENTER,
                    format!("{} - {}", b.label, b.mode_label()),
                    egui::FontId::proportional(11.5),
                    theme::ACCENT,
                );
            }
        }

        // interaction
        let down = resp.is_pointer_button_down_on();
        let pos = resp.interact_pointer_pos();
        if down && !self.pointer_was_down {
            if let Some(pos) = pos.filter(|p| area.contains(*p)) {
                let on_handle = sel
                    .and_then(|i| self.profile.buttons.get(i))
                    .is_some_and(|b| {
                        resize_handle(control_center(b, screen), control_radius(b, screen))
                            .contains(pos)
                    });
                if on_handle {
                    self.resizing = true;
                } else {
                    match self.hit(screen, pos) {
                        Some(i) => {
                            self.selected = Some(i);
                            self.dragging = Some(i);
                            self.drag_offset =
                                control_center(&self.profile.buttons[i], screen) - pos;
                        }
                        None => self.selected = None,
                    }
                }
                self.bind_waiting = None;
                crate::app::surrender_keyboard_focus(ui);
            }
        }
        if let Some(pos) = pos.filter(|p| down && area.contains(*p)) {
            if self.resizing {
                if let Some(i) = sel {
                    if let Some(b) = self.profile.buttons.get_mut(i) {
                        let d = (pos - control_center(b, screen)).length();
                        b.size = (2.0 * d / screen.height()).clamp(0.05, 0.7);
                    }
                }
            } else if let Some(i) = self.dragging {
                if let Some(b) = self.profile.buttons.get_mut(i) {
                    let target = pos + self.drag_offset;
                    b.x = ((target.x - screen.left()) / screen.width()).clamp(0.02, 0.98);
                    b.y = ((target.y - screen.top()) / screen.height()).clamp(0.02, 0.98);
                }
            }
        }
        if !down {
            self.dragging = None;
            self.resizing = false;
        }
        if let Some(pos) = pos.filter(|_| resp.double_clicked()) {
            if self.hit(screen, pos).is_none() && screen.contains(pos) {
                let x = (pos.x - screen.left()) / screen.width();
                let y = (pos.y - screen.top()) / screen.height();
                let i = self.add_control(ButtonMode::Tap, x, y);
                self.selected = Some(i);
            }
        }
        self.pointer_was_down = down;
    }

    fn hit(&self, screen: Rect, pos: Pos2) -> Option<usize> {
        self.profile
            .buttons
            .iter()
            .position(|b| (pos - control_center(b, screen)).length() <= control_radius(b, screen))
    }

    /// The selected control's settings, or the list of controls.
    fn inspector(&mut self, ui: &mut Ui) {
        egui::ScrollArea::vertical()
            .id_salt("keymap-inspector")
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let sel = self.selected.filter(|i| *i < self.profile.buttons.len());
                self.selected = sel;
                let mut delete = false;
                let mut duplicate = false;
                let mut bind = self.bind_waiting;
                match sel {
                    Some(i) => {
                        theme::section_header(ui, "Selected control");
                        let b = &mut self.profile.buttons[i];
                        ui.add(egui::TextEdit::singleline(&mut b.label).hint_text("Label").desired_width(f32::INFINITY));
                        ui.add_space(4.0);
                        let before = b.mode;
                        let mode_label = MODES.iter().find(|(_, m)| *m == b.mode).map(|(l, _)| *l).unwrap_or("Custom");
                        egui::ComboBox::from_id_salt("control-mode")
                            .selected_text(mode_label)
                            .show_ui(ui, |ui| {
                                for (label, mode) in MODES {
                                    ui.selectable_value(&mut b.mode, mode, label);
                                }
                            });
                        if b.mode != before
                            && b.uses_direction_keys() && b.keys.as_array().iter().all(|k| k.trim().is_empty()) {
                                b.keys = default_direction_keys(&b.mode);
                            }
                        let b = &mut self.profile.buttons[i];
                        if b.uses_direction_keys() {
                            ui.add_space(4.0);
                            theme::caption(ui, "Keys for the four directions");
                            for (d, name) in ["Up", "Down", "Left", "Right"].iter().enumerate() {
                                ui.horizontal(|ui| {
                                    ui.label(egui::RichText::new(*name).color(theme::TEXT).size(13.0));
                                    let key = b.keys.as_array()[d].to_string();
                                    if key_button(ui, &short_key(&key), bind == Some(BindTarget::Direction(i, d))) {
                                        bind = Some(BindTarget::Direction(i, d));
                                    }
                                });
                            }
                        } else if let ButtonMode::Android(_) = b.mode {
                            ui.add_space(4.0);
                            theme::caption(ui, "Android key");
                            let mut mode = b.mode;
                            let current = match mode {
                                ButtonMode::Android(k) => k.label().to_string(),
                                _ => String::new(),
                            };
                            egui::ComboBox::from_id_salt("android-key")
                                .selected_text(current)
                                .show_ui(ui, |ui| {
                                    for k in AndroidKey::ALL {
                                        ui.selectable_value(&mut mode, ButtonMode::Android(k), k.label());
                                    }
                                });
                            b.mode = mode;
                        } else {
                            ui.add_space(4.0);
                            theme::caption(ui, "Key");
                            ui.horizontal(|ui| {
                                if key_button(ui, &short_key(&b.key), bind == Some(BindTarget::Key(i))) {
                                    bind = Some(BindTarget::Key(i));
                                }
                                for (label, name) in [("L", "MouseLeft"), ("R", "MouseRight"), ("M", "MouseMiddle")] {
                                    if ui.add(egui::Button::new(egui::RichText::new(label).size(12.0)).small()).on_hover_text(format!("{name} mouse button")).clicked() {
                                        b.key = name.into();
                                        bind = None;
                                    }
                                }
                            });
                        }
                        if let ButtonMode::Repeat { interval_ms } = &mut self.profile.buttons[i].mode {
                            ui.add(egui::Slider::new(interval_ms, 30..=500).text("Fire interval (ms)"));
                        }
                        let b = &mut self.profile.buttons[i];
                        ui.add(egui::Slider::new(&mut b.size, 0.05..=0.70).text("Size"));
                        ui.add(egui::Slider::new(&mut b.x, 0.02..=0.98).text("Position, horizontal"));
                        ui.add(egui::Slider::new(&mut b.y, 0.02..=0.98).text("Position, vertical"));
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            if theme::ghost_icon_button(ui, Icon::Plus, "Duplicate").clicked() {
                                duplicate = true;
                            }
                            if theme::danger_icon_button(ui, Icon::Trash, "Delete").clicked() {
                                delete = true;
                            }
                        });
                    }
                    None => {
                        theme::section_header(ui, "Controls");
                        theme::hint(ui, "Select a control on the screen to change its key and behaviour. Drag it to move it; the square handle on its right resizes it. Double-click an empty spot to add a tap control.");
                        ui.add_space(6.0);
                        let mut pick: Option<usize> = None;
                        for (i, b) in self.profile.buttons.iter().enumerate() {
                            let text = format!("{}   ·   {}   ·   {}", b.label, b.mode_label(), key_badge_text(b));
                            if ui.selectable_label(false, egui::RichText::new(text).size(13.0)).clicked() {
                                pick = Some(i);
                            }
                        }
                        if let Some(i) = pick {
                            self.selected = Some(i);
                        }
                    }
                }
                self.bind_waiting = bind;
                if let Some(i) = sel.filter(|_| duplicate) {
                    if let Some(mut c) = self.profile.buttons.get(i).cloned() {
                        let mut n = 2;
                        while self.profile.buttons.iter().any(|b| b.id == format!("{}-{n}", c.id)) {
                            n += 1;
                        }
                        c.id = format!("{}-{n}", c.id);
                        c.x = (c.x + 0.04).min(0.95);
                        c.y = (c.y + 0.04).min(0.95);
                        c.label = format!("{} copy", c.label);
                        self.profile.buttons.push(c);
                        self.selected = Some(self.profile.buttons.len() - 1);
                    }
                }
                if let Some(i) = sel.filter(|_| delete) {
                    self.profile.buttons.remove(i);
                    self.selected = None;
                    self.bind_waiting = None;
                }
                ui.add_space(10.0);
                theme::section_header(ui, "Whole key map");
                ui.add(egui::Slider::new(&mut self.profile.sensitivity, 0.1..=5.0).text("Mouse look sensitivity"));
                ui.add(egui::Slider::new(&mut self.profile.opacity, 0.15..=1.0).text("Overlay opacity"));
                ui.add_space(6.0);
                theme::hint(
                    ui,
                    "Tap and Hold touch the game where the control sits. Auto-fire repeats. The joystick and D-pad follow their four keys; \
                     the look axes move the view with the keyboard. Aim holds the look while the key is down; the cursor toggle switches \
                     the mouse between the Android cursor and looking around. Android keys, shake and rotate act like the toolbar buttons.",
                );
                ui.add_space(6.0);
                theme::hint(
                    ui,
                    "A key used by two controls fires both. Escape always frees the mouse and closes this editor; rebind the other \
                     shortcuts in Settings > Shortcuts.",
                );
            });
    }
}

impl Default for KeymapView {
    fn default() -> Self {
        KeymapView::new()
    }
}

/// A button showing a binding; `waiting` shows the capture state.
fn key_button(ui: &mut Ui, label: &str, waiting: bool) -> bool {
    let text = if waiting {
        "Press a key - Esc cancels".to_string()
    } else {
        label.to_string()
    };
    let fill = if waiting {
        theme::ACCENT.gamma_multiply(0.18)
    } else {
        theme::WIDGET
    };
    let color = if waiting { theme::ACCENT } else { theme::TEXT };
    let width = (ui.available_width() - 8.0).max(90.0);
    ui.add(
        egui::Button::new(egui::RichText::new(text).color(color))
            .fill(fill)
            .min_size(egui::vec2(width, 26.0)),
    )
    .on_hover_text("Click, then press the key (or mouse button) to bind")
    .clicked()
}

/// Direction keys for a freshly created joystick, D-pad or axis control.
fn default_direction_keys(mode: &ButtonMode) -> WidgetKeys {
    match mode {
        ButtonMode::DPad => WidgetKeys {
            up: "ArrowUp".into(),
            down: "ArrowDown".into(),
            left: "ArrowLeft".into(),
            right: "ArrowRight".into(),
        },
        ButtonMode::AxisX => WidgetKeys {
            up: String::new(),
            down: String::new(),
            left: "KeyQ".into(),
            right: "KeyE".into(),
        },
        ButtonMode::AxisY => WidgetKeys {
            up: "KeyR".into(),
            down: "KeyF".into(),
            left: String::new(),
            right: String::new(),
        },
        _ => WidgetKeys {
            up: "KeyW".into(),
            down: "KeyS".into(),
            left: "KeyA".into(),
            right: "KeyD".into(),
        },
    }
}

fn control_center(b: &Button, screen: Rect) -> Pos2 {
    Pos2::new(
        screen.left() + b.x * screen.width(),
        screen.top() + b.y * screen.height(),
    )
}

fn control_radius(b: &Button, screen: Rect) -> f32 {
    (b.size * screen.height() / 2.0).max(14.0)
}

fn resize_handle(center: Pos2, r: f32) -> Rect {
    Rect::from_center_size(center + egui::vec2(r + 5.0, 0.0), egui::vec2(10.0, 10.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_mode_has_defaults_that_validate() {
        for (label, mode) in MODES {
            let mut v = KeymapView::new();
            let i = v.add_control(mode, 0.5, 0.5);
            assert!(v.profile.validate().is_ok(), "{label}");
            let b = &v.profile.buttons[i];
            if b.uses_direction_keys() {
                assert!(
                    b.keys.as_array().iter().any(|k| !k.trim().is_empty()),
                    "{label}: direction keys"
                );
            } else if !matches!(b.mode, ButtonMode::Android(_)) {
                assert!(!b.key.trim().is_empty(), "{label}: key");
            }
        }
    }

    #[test]
    fn binding_capture_writes_key_or_direction() {
        let mut v = KeymapView::new();
        v.bind_waiting = Some(BindTarget::Key(0));
        v.bind_pressed("KeyI");
        assert_eq!(v.profile.buttons[0].key, "KeyI");
        // control 0 is the joystick: its direction keys
        v.bind_waiting = Some(BindTarget::Direction(0, 2));
        v.bind_pressed("KeyJ");
        assert_eq!(v.profile.buttons[0].keys.left, "KeyJ");
        assert_eq!(v.profile.buttons[0].keys.up, "KeyW");
        assert!(v.bind_waiting.is_none());
    }
}
