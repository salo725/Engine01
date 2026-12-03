//! Engine01 visual language: dark carbon surfaces, electric cyan accents,
//! violet secondary, consistent 6-8px rounding - the look of a 2026
//! gaming-grade desktop emulator. Widgets shared by every view live here
//! (switches, key caps, pills, icon buttons) so the screens stay consistent.

use crate::icons;
pub use crate::icons::Icon;
use egui::{Color32, Painter, Rect, Response, RichText, Rounding, Stroke, Ui};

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
pub const BG: Color32 = Color32::from_rgb(0x0A, 0x0D, 0x13);
/// Panel background.
pub const PANEL: Color32 = Color32::from_rgb(0x11, 0x16, 0x21);
/// Card background.
pub const CARD: Color32 = Color32::from_rgb(0x16, 0x1C, 0x2A);
/// Widget background.
pub const WIDGET: Color32 = Color32::from_rgb(0x1E, 0x26, 0x35);
/// Hovered widget background.
pub const WIDGET_HOVER: Color32 = Color32::from_rgb(0x27, 0x31, 0x43);
/// Borders.
pub const BORDER: Color32 = Color32::from_rgb(0x25, 0x2E, 0x3E);
/// Primary text.
pub const TEXT: Color32 = Color32::from_rgb(0xE8, 0xEC, 0xF4);
/// Dimmed text.
pub const DIM: Color32 = Color32::from_rgb(0x8A, 0x94, 0xA8);
/// Backdrop used behind modal dialogs.
pub const SCRIM: Color32 = Color32::from_black_alpha(170);

/// Version shown in the title bar and the About page.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Apply the Engine01 theme to a context.
pub fn install(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = CARD;
    v.window_stroke = Stroke::new(1.0_f32, BORDER);
    v.window_rounding = Rounding::same(12.0);
    v.extreme_bg_color = BG;
    v.faint_bg_color = PANEL;
    v.widgets.noninteractive.bg_fill = PANEL;
    v.widgets.inactive.bg_fill = WIDGET;
    v.widgets.hovered.bg_fill = WIDGET_HOVER;
    v.widgets.active.bg_fill = Color32::from_rgb(0x2F, 0x3B, 0x50);
    v.widgets.open.bg_fill = WIDGET;
    v.selection.bg_fill = ACCENT2.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(0x3A, 0x48, 0x60));
    v.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, DIM);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, TEXT);
    v.widgets.active.fg_stroke = Stroke::new(1.2_f32, ACCENT);

    let mut style = egui::Style {
        visuals: v,
        spacing: egui::Spacing {
            item_spacing: egui::vec2(8.0, 6.0),
            button_padding: egui::vec2(12.0, 6.0),
            interact_size: egui::vec2(40.0, 28.0),
            slider_width: 160.0,
            ..Default::default()
        },
        ..Default::default()
    };
    style
        .text_styles
        .insert(egui::TextStyle::Small, egui::FontId::proportional(12.0));
    style
        .text_styles
        .insert(egui::TextStyle::Body, egui::FontId::proportional(14.0));
    style
        .text_styles
        .insert(egui::TextStyle::Button, egui::FontId::proportional(14.0));
    style
        .text_styles
        .insert(egui::TextStyle::Heading, egui::FontId::proportional(19.0));
    style
        .text_styles
        .insert(egui::TextStyle::Monospace, egui::FontId::monospace(12.5));
    ctx.set_style(style);
}

/// A slightly brighter version of a color (hover states).
fn lighten(c: Color32) -> Color32 {
    let l = |v: u8| v.saturating_add((255 - v) / 6);
    Color32::from_rgb(l(c.r()), l(c.g()), l(c.b()))
}

/// Text in the theme's text color.
pub fn text(s: impl Into<String>) -> RichText {
    RichText::new(s.into()).color(TEXT)
}

/// A filled button with an optional icon in front of the label.
pub struct LabelButton {
    icon: Option<Icon>,
    label: String,
    fill: Color32,
    fg: Color32,
    strong: bool,
}

impl egui::Widget for LabelButton {
    fn ui(self, ui: &mut Ui) -> Response {
        let font = egui::TextStyle::Body.resolve(ui.style());
        let galley = ui.painter().layout_no_wrap(self.label, font, self.fg);
        let icon_w = if self.icon.is_some() { 18.0 + 7.0 } else { 0.0 };
        let pad = ui.spacing().button_padding;
        let size = egui::vec2(icon_w + galley.size().x, galley.size().y) + 2.0 * pad;
        let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
        if ui.is_rect_visible(rect) {
            let hovered = resp.hovered();
            let fill = if hovered {
                lighten(self.fill)
            } else {
                self.fill
            };
            ui.painter().rect_filled(rect, Rounding::same(7.0), fill);
            let mut x = rect.left() + pad.x;
            if let Some(icon) = self.icon {
                let side = (galley.size().y + 2.0).clamp(14.0, 20.0);
                let icon_rect = Rect::from_center_size(
                    egui::pos2(x + 9.0, rect.center().y),
                    egui::vec2(side, side),
                );
                icons::paint(ui.painter(), icon, icon_rect, self.fg);
                x += icon_w;
            }
            ui.painter().galley(
                egui::pos2(x, rect.center().y - galley.size().y / 2.0),
                galley,
                self.fg,
            );
            let _ = self.strong;
        }
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    }
}

/// An accent button with an icon in front of the label.
pub fn accent_icon_button(ui: &mut Ui, icon: Icon, label: &str) -> Response {
    ui.add(label_button(
        Some(icon),
        label,
        ACCENT,
        Color32::from_rgb(4, 14, 20),
    ))
}

/// A subtle secondary button.
pub fn ghost_button(ui: &mut Ui, label: &str) -> Response {
    ui.add(label_button(None, label, WIDGET, TEXT))
}

/// A secondary button with an icon in front of the label.
pub fn ghost_icon_button(ui: &mut Ui, icon: Icon, label: &str) -> Response {
    ui.add(label_button(Some(icon), label, WIDGET, TEXT))
}

/// A danger button.
pub fn danger_button(ui: &mut Ui, label: &str) -> Response {
    ui.add(label_button(None, label, DANGER, Color32::WHITE))
}

/// A danger button with an icon in front of the label.
pub fn danger_icon_button(ui: &mut Ui, icon: Icon, label: &str) -> Response {
    ui.add(label_button(Some(icon), label, DANGER, Color32::WHITE))
}

fn label_button(icon: Option<Icon>, label: &str, fill: Color32, fg: Color32) -> LabelButton {
    LabelButton {
        icon,
        label: label.to_string(),
        fill,
        fg,
        strong: true,
    }
}

/// A square icon button (the side toolbar and the title bar use these).
/// Returns true when clicked; `active` draws it in the accent color,
/// `enabled == false` dims it and ignores clicks.
pub fn icon_button(
    ui: &mut Ui,
    icon: Icon,
    size: f32,
    active: bool,
    enabled: bool,
    tooltip: &str,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = enabled && resp.hovered();
        let fill = if active {
            ACCENT.gamma_multiply(0.18)
        } else if hovered {
            WIDGET_HOVER
        } else {
            WIDGET
        };
        let stroke = if active {
            Stroke::new(1.0_f32, ACCENT.gamma_multiply(0.7))
        } else {
            Stroke::new(1.0_f32, BORDER)
        };
        ui.painter().rect_filled(rect, Rounding::same(8.0), fill);
        ui.painter().rect_stroke(rect, Rounding::same(8.0), stroke);
        let color = if !enabled {
            DIM.gamma_multiply(0.45)
        } else if active {
            ACCENT
        } else if hovered {
            Color32::WHITE
        } else {
            TEXT
        };
        let side = (size * 0.5).clamp(14.0, 22.0);
        let icon_rect = Rect::from_center_size(rect.center(), egui::vec2(side, side));
        icons::paint(ui.painter(), icon, icon_rect, color);
    }
    let resp = if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    };
    resp.on_hover_text(tooltip).clicked() && enabled
}

/// A rounded card frame.
pub fn card() -> egui::Frame {
    egui::Frame::default()
        .fill(CARD)
        .inner_margin(egui::Margin::same(14.0))
        .rounding(Rounding::same(10.0))
        .stroke(Stroke::new(1.0_f32, BORDER))
}

/// A section title with a short accent bar in front.
pub fn section_header(ui: &mut Ui, text: &str) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 20.0), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        let bar = Rect::from_min_size(
            egui::pos2(rect.left(), rect.center().y - 7.0),
            egui::vec2(3.0, 14.0),
        );
        ui.painter().rect_filled(bar, Rounding::same(1.5), ACCENT);
        let galley =
            ui.painter()
                .layout_no_wrap(text.to_string(), egui::FontId::proportional(15.0), TEXT);
        ui.painter().galley(
            egui::pos2(rect.left() + 10.0, rect.center().y - galley.size().y / 2.0),
            galley,
            TEXT,
        );
    }
    ui.add_space(4.0);
}

/// A page title (larger than a section header).
pub fn page_title(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).strong().size(20.0).color(TEXT));
}

/// A dim caption.
pub fn caption(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(12.0).color(DIM));
}

/// Dim explanatory text that wraps.
pub fn hint(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(12.5).color(DIM)).wrap());
}

/// Colored status pill with a leading dot.
pub fn pill(ui: &mut Ui, label: &str, color: Color32) {
    let galley =
        ui.painter()
            .layout_no_wrap(label.to_string(), egui::FontId::proportional(12.0), color);
    let size = egui::vec2(galley.size().x + 24.0, 22.0);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter()
            .rect_filled(rect, Rounding::same(11.0), color.gamma_multiply(0.16));
        ui.painter()
            .circle_filled(egui::pos2(rect.left() + 10.0, rect.center().y), 3.5, color);
        ui.painter().galley(
            egui::pos2(rect.left() + 18.0, rect.center().y - galley.size().y / 2.0),
            galley,
            color,
        );
    }
}

/// A modern on/off switch followed by a label. Returns `true` when toggled.
pub fn toggle(ui: &mut Ui, on: &mut bool, label: &str) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let desired = egui::vec2(38.0, 21.0);
        let (rect, resp) = ui.allocate_exact_size(desired, egui::Sense::click());
        if ui.is_rect_visible(rect) {
            let t = ui.ctx().animate_bool_responsive(resp.id, *on);
            ui.painter().rect_filled(
                rect,
                Rounding::same(rect.height() / 2.0),
                if *on { ACCENT } else { WIDGET_HOVER },
            );
            let r = rect.height() / 2.0 - 3.0;
            let x = rect.left() + 3.0 + r + t * (rect.width() - 2.0 * (3.0 + r));
            ui.painter()
                .circle_filled(egui::pos2(x, rect.center().y), r, Color32::WHITE);
        }
        if resp
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            *on = !*on;
            changed = true;
        }
        if ui
            .add(egui::Label::new(RichText::new(label).color(TEXT)).sense(egui::Sense::click()))
            .clicked()
        {
            *on = !*on;
            changed = true;
        }
    });
    changed
}

/// A keyboard key cap (shortcut hints).
pub fn key_cap(ui: &mut Ui, key: &str) {
    let galley =
        ui.painter()
            .layout_no_wrap(key.to_string(), egui::FontId::proportional(11.5), TEXT);
    let size = egui::vec2(galley.size().x + 12.0, 20.0);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, Rounding::same(4.0), WIDGET);
        ui.painter()
            .rect_stroke(rect, Rounding::same(4.0), Stroke::new(1.0_f32, BORDER));
        ui.painter().galley(
            egui::pos2(
                rect.center().x - galley.size().x / 2.0,
                rect.center().y - galley.size().y / 2.0,
            ),
            galley,
            TEXT,
        );
    }
}

/// A compact stat block.
pub fn stat_block(ui: &mut Ui, label: &str, value: &str) {
    ui.vertical(|ui| {
        ui.label(RichText::new(label).size(11.0).color(DIM));
        ui.label(RichText::new(value).strong().size(16.0).color(TEXT));
    });
}

/// Simple horizontal gauge (0.0..=1.0).
pub fn gauge(ui: &mut Ui, label: &str, frac: f32, color: Color32) {
    let frac = frac.clamp(0.0, 1.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(12.0).color(DIM));
        let (rect, _) = ui.allocate_exact_size(
            egui::vec2((ui.available_width() - 8.0).max(20.0), 8.0),
            egui::Sense::hover(),
        );
        ui.painter().rect_filled(rect, Rounding::same(4.0), WIDGET);
        let mut bar = rect;
        bar.set_width(rect.width() * frac);
        ui.painter().rect_filled(bar, Rounding::same(4.0), color);
    });
}

/// A thin horizontal rule.
pub fn divider(ui: &mut Ui) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, Rounding::ZERO, BORDER);
    }
}

/// A spinner (an animated arc) for busy states.
pub fn spinner(ui: &mut Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        let t = ui.input(|i| i.time) as f32;
        let start = (t * 300.0) % 360.0;
        let painter: &Painter = ui.painter();
        let cx = rect.center().x;
        let cy = rect.center().y;
        let r = size / 2.0 - 2.0;
        let n = 20;
        let pts: Vec<egui::Pos2> = (0..=n)
            .map(|i| {
                let a = (start + 90.0 * i as f32 / n as f32).to_radians();
                egui::pos2(cx + r * a.cos(), cy + r * a.sin())
            })
            .collect();
        painter.add(egui::Shape::line(pts, Stroke::new(2.2_f32, ACCENT)));
    }
}

/// Draw an icon standalone in a square of `size` points.
pub fn draw_icon(ui: &mut Ui, icon: Icon, size: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        icons::paint(ui.painter(), icon, rect, color);
    }
}
