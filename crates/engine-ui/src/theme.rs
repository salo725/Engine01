//! Engine01 visual language: dark carbon surfaces, electric cyan accents,
//! violet secondary, consistent 6-8px rounding - the look of a 2026
//! gaming-grade desktop emulator.

use egui::{Color32, Rounding, Stroke, Visuals};

/// Primary accent (electric cyan).
pub const ACCENT: Color32 = Color32::from_rgb(0x00, 0xD9, 0xFF);
/// Secondary accent (violet).
pub const ACCENT2: Color32 = Color32::from_rgb(0x8C, 0x5C, 0xFF);
/// Success.
pub const OK: Color32 = Color32::from_rgb(0x3D, 0xD6, 0x8C);
/// Danger / stop.
pub const DANGER: Color32 = Color32::from_rgb(0xFF, 0x4D, 0x5E);
/// Warning.
pub const WARN: Color32 = Color32::from_rgb(0xFF, 0xB4, 0x2E);

/// App background.
pub const BG: Color32 = Color32::from_rgb(0x0B, 0x0E, 0x14);
/// Panel background.
pub const PANEL: Color32 = Color32::from_rgb(0x11, 0x15, 0x1D);
/// Card background.
pub const CARD: Color32 = Color32::from_rgb(0x16, 0x1C, 0x26);
/// Widget background.
pub const WIDGET: Color32 = Color32::from_rgb(0x1D, 0x24, 0x30);
/// Primary text.
pub const TEXT: Color32 = Color32::from_rgb(0xE6, 0xEA, 0xF2);
/// Dimmed text.
pub const DIM: Color32 = Color32::from_rgb(0x8B, 0x93, 0xA7);

/// Apply the Engine01 theme to a context.
pub fn install(ctx: &egui::Context) {
    let mut v = Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = CARD;
    v.extreme_bg_color = BG;
    v.faint_bg_color = PANEL;
    v.widgets.noninteractive.bg_fill = PANEL;
    v.widgets.inactive.bg_fill = WIDGET;
    v.widgets.hovered.bg_fill = Color32::from_rgb(0x24, 0x2D, 0x3B);
    v.widgets.active.bg_fill = Color32::from_rgb(0x2B, 0x36, 0x47);
    v.widgets.open.bg_fill = WIDGET;
    v.selection.bg_fill = ACCENT2.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    v.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, DIM);
    v.widgets.inactive.fg_stroke = egui::Stroke::new(1.0_f32, TEXT);
    v.widgets.hovered.fg_stroke = egui::Stroke::new(1.2_f32, TEXT);
    v.widgets.active.fg_stroke = egui::Stroke::new(1.4_f32, ACCENT);
    ctx.set_visuals(v);
}

/// A big glowing accent button.
pub fn accent_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let btn = egui::Button::new(egui::RichText::new(label).strong().color(Color32::BLACK))
        .fill(ACCENT)
        .rounding(Rounding::same(7.0_f32));
    ui.add(btn)
}

/// A subtle secondary button.
pub fn ghost_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let btn = egui::Button::new(egui::RichText::new(label).color(TEXT))
        .fill(WIDGET)
        .rounding(Rounding::same(7.0_f32));
    ui.add(btn)
}

/// A danger button.
pub fn danger_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let btn = egui::Button::new(egui::RichText::new(label).strong().color(Color32::WHITE))
        .fill(DANGER)
        .rounding(Rounding::same(7.0_f32));
    ui.add(btn)
}

/// A rounded card frame.
pub fn card() -> egui::Frame {
    egui::Frame::default()
        .fill(CARD)
        .inner_margin(egui::Margin::same(14.0_f32))
        .rounding(Rounding::same(10.0_f32))
        .stroke(egui::Stroke::new(
            1.0_f32,
            Color32::from_rgb(0x22, 0x2A, 0x38),
        ))
}

/// A subtle header label.
pub fn section_header(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).strong().size(15.0).color(TEXT));
    ui.add_space(6.0);
}

/// A dim caption.
pub fn caption(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).size(12.0).color(DIM));
}

/// A compact stat block.
pub fn stat_block(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.vertical(|ui| {
        ui.label(egui::RichText::new(label).size(11.0).color(DIM));
        ui.label(egui::RichText::new(value).strong().size(16.0).color(TEXT));
    });
}

/// Simple horizontal gauge (0.0..=1.0).
pub fn gauge(ui: &mut egui::Ui, label: &str, frac: f32, color: Color32) {
    let frac = frac.clamp(0.0, 1.0);
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(label).size(12.0).color(DIM));
        let (rect, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width() - 8.0, 8.0),
            egui::Sense::hover(),
        );
        let bg = WIDGET;
        ui.painter().rect_filled(rect, Rounding::same(4.0_f32), bg);
        let mut bar = rect;
        bar.set_width(rect.width() * frac);
        ui.painter()
            .rect_filled(bar, Rounding::same(4.0_f32), color);
    });
}
