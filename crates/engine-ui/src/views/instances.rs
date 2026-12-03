//! Instances: several Android devices, each with its own data disk, apps,
//! RAM, CPU budget and screen size. The running device is marked; any
//! other one starts with a click.

use crate::app::{EngineApp, VmState};
use crate::config::{Instance, RESOLUTIONS};
use crate::runtime::ToastKind;
use crate::theme::{self, Icon};
use egui::{Layout, Rect, Sense, Ui};
use std::path::Path;

const RAM_STEPS: [u64; 5] = [1024, 2048, 3072, 4096, 8192];
const CPU_STEPS: [u32; 4] = [1, 2, 4, 8];

/// The instance page.
pub struct InstancesView {
    creating: bool,
    new_name: String,
    new_res: usize,
    new_mem: usize,
    new_cpus: usize,
    confirm_delete: Option<usize>,
}

impl InstancesView {
    /// New page.
    pub fn new() -> InstancesView {
        InstancesView {
            creating: false,
            new_name: String::new(),
            new_res: 1,
            new_mem: 1,
            new_cpus: 1,
            confirm_delete: None,
        }
    }

    /// Draw the page.
    pub fn show(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                theme::page_title(ui, "Instances");
                theme::hint(
                    ui,
                    "Each instance is a separate Android device: its own data disk and apps, its own RAM, CPU budget and screen size.",
                );
            });
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::accent_icon_button(ui, Icon::Plus, "New instance").clicked() {
                    self.creating = !self.creating;
                    self.confirm_delete = None;
                }
            });
        });
        ui.add_space(10.0);

        if self.creating {
            self.new_instance_form(ui, app);
            ui.add_space(10.0);
        }

        if app.cfg.instances.is_empty() {
            theme::card().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    ui.add_space(8.0);
                    theme::draw_icon(ui, Icon::Smartphone, 34.0, theme::DIM);
                    ui.add_space(6.0);
                    ui.label(theme::text("No Android device yet").size(15.0));
                    ui.add_space(2.0);
                    theme::hint(ui, "Import the Android system image once; the first device is created from it.");
                    ui.add_space(8.0);
                    if theme::accent_icon_button(ui, Icon::Download, "Import system image").clicked() {
                        app.settings_view.section = crate::views::settings::Section::Image;
                        app.open_settings();
                    }
                    ui.add_space(4.0);
                });
            });
            ui.add_space(10.0);
        }

        // Cards flow left to right, about three per row.
        let gap = 12.0;
        let card_w = ((ui.available_width() - 2.0 * gap) / 3.0).clamp(280.0, 380.0);
        let mut row_start = 0usize;
        while row_start < app.cfg.instances.len() {
            let per_row =
                (((ui.available_width() + gap) / (card_w + gap)).floor() as usize).clamp(1, 3);
            let row_end = (row_start + per_row).min(app.cfg.instances.len());
            let width = (ui.available_width() - gap * (row_end - row_start - 1) as f32)
                / (row_end - row_start) as f32;
            ui.horizontal(|ui| {
                for idx in row_start..row_end {
                    ui.push_id(idx, |ui| {
                        self.instance_card(ui, app, idx, width);
                    });
                    if idx + 1 < row_end {
                        ui.add_space(gap);
                    }
                }
            });
            ui.add_space(gap);
            row_start = row_end;
        }
    }

    /// The form that adds a device.
    fn new_instance_form(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        let has_image = app.cfg.instances.iter().any(|i| !i.image_dir.is_empty());
        theme::card().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            theme::section_header(ui, "New Android device");
            if !has_image {
                theme::hint(ui, "There is no system image on this computer yet. Import it first: every device is created from it.");
                ui.add_space(6.0);
                if theme::accent_icon_button(ui, Icon::Download, "Import system image").clicked() {
                    app.settings_view.section = crate::views::settings::Section::Image;
                    self.creating = false;
                    app.open_settings();
                }
                return;
            }
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(theme::text("Name").size(12.5).color(theme::DIM));
                    let name = &mut self.new_name;
                    ui.add(
                        egui::TextEdit::singleline(name)
                            .desired_width(210.0)
                            .hint_text("Engine-2")
                            .margin(egui::vec2(8.0, 6.0)),
                    );
                });
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    ui.label(theme::text("Screen").size(12.5).color(theme::DIM));
                    combo(ui, "new-instance-resolution", &mut self.new_res, || {
                        RESOLUTIONS.iter().map(|(w, h)| format!("{w} x {h}")).collect()
                    });
                });
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    ui.label(theme::text("RAM").size(12.5).color(theme::DIM));
                    combo(ui, "new-instance-ram", &mut self.new_mem, || {
                        RAM_STEPS.iter().map(|m| ram_label(*m)).collect()
                    });
                });
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    ui.label(theme::text("Processors").size(12.5).color(theme::DIM));
                    combo(ui, "new-instance-cpus", &mut self.new_cpus, || {
                        CPU_STEPS.iter().map(|c| format!("{c} core{}", if *c == 1 { "" } else { "s" })).collect()
                    });
                });
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let name = if self.new_name.trim().is_empty() {
                    format!("Engine-{}", app.cfg.instances.len() + 1)
                } else {
                    self.new_name.trim().to_string()
                };
                if theme::accent_icon_button(ui, Icon::Check, &format!("Create {name}")).clicked() {
                    let image_dir = app
                        .cfg
                        .active_instance()
                        .or_else(|| app.cfg.instances.first())
                        .map(|i| i.image_dir.clone())
                        .unwrap_or_default();
                    let (w, h) = RESOLUTIONS[self.new_res.min(RESOLUTIONS.len() - 1)];
                    let mut n = app.cfg.instances.len() + 1;
                    let id = loop {
                        let candidate = format!("inst-{n}");
                        if app.cfg.instances.iter().all(|i| i.id != candidate) {
                            break candidate;
                        }
                        n += 1;
                    };
                    app.cfg.instances.push(Instance {
                        id: id.clone(),
                        name,
                        image_dir,
                        mem_mb: RAM_STEPS[self.new_mem.min(RAM_STEPS.len() - 1)],
                        vcpus: CPU_STEPS[self.new_cpus.min(CPU_STEPS.len() - 1)],
                        screen_w: w,
                        screen_h: h,
                        data_mb: crate::config::DEFAULT_DATA_MB,
                    });
                    app.cfg.last_instance = Some(id);
                    app.cfg.save();
                    app.rt.toast("Device created", ToastKind::Ok);
                    self.new_name.clear();
                    self.creating = false;
                }
                ui.add_space(6.0);
                if theme::ghost_button(ui, "Cancel").clicked() {
                    self.creating = false;
                }
            });
        });
    }

    /// One device card.
    fn instance_card(&mut self, ui: &mut Ui, app: &mut EngineApp, idx: usize, width: f32) {
        let running_id = running_instance_id(app);
        let mut start = false;
        let mut remove = false;
        let mut make_active = false;
        theme::card().show(ui, |ui| {
            ui.set_width(width - 28.0);
            // copies first: the rest of the card reads the app while it draws
            let inst = &app.cfg.instances[idx];
            let running = running_id.as_deref() == Some(inst.id.as_str());
            let active = app.cfg.last_instance.as_deref() == Some(inst.id.as_str())
                || (app.cfg.last_instance.is_none() && idx == 0);
            let image_ok = image_present(&inst.image_dir);
            let name = inst.name.clone();
            let (w, h) = (inst.screen_w, inst.screen_h);
            let (mem_mb, vcpus, data_mb) = (inst.mem_mb, inst.vcpus, inst.data_mb);
            let state = if running { Some(app.vm_state()) } else { None };

            // name and state
            ui.horizontal(|ui| {
                ui.add(
                    egui::Label::new(egui::RichText::new(name).strong().size(15.5).color(theme::TEXT)).truncate(),
                );
                ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(state) = state {
                        theme::pill(ui, state.label(), state.color());
                    } else if !image_ok {
                        theme::pill(ui, "Image missing", theme::DANGER);
                    } else {
                        theme::pill(ui, "Stopped", theme::DIM);
                    }
                });
            });
            ui.add_space(8.0);

            // screen preview
            let thumb_h = 108.0;
            let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), thumb_h), Sense::hover());
            let screen = fit_rect(rect, w as f32 / h as f32, 6.0);
            ui.painter().rect_filled(screen.expand(4.0), egui::Rounding::same(10.0), theme::WIDGET);
            super::emulator::paint_placeholder_screen(&ui.painter().clone().with_clip_rect(screen), screen);
            ui.add_space(8.0);

            // hardware
            let mut changed = false;
            ui.horizontal(|ui| {
                theme::caption(ui, &format!("{} x {}", w, h));
                ui.separator();
                theme::caption(ui, &ram_label(mem_mb));
                ui.separator();
                theme::caption(ui, &format!("{} core{}", vcpus, if vcpus == 1 { "" } else { "s" }));
                ui.separator();
                theme::caption(ui, &format!("{} disk", disk_label(data_mb)));
            });
            let res_index = RESOLUTIONS.iter().position(|(rw, rh)| *rw == w && *rh == h);
            let ram_index = RAM_STEPS.iter().position(|m| *m == mem_mb);
            let cpu_index = CPU_STEPS.iter().position(|c| *c == vcpus);
            let mut r = res_index.unwrap_or(1);
            let mut m = ram_index.unwrap_or(1);
            let mut c = cpu_index.unwrap_or(1);
            ui.horizontal(|ui| {
                ui.add_enabled_ui(!running, |ui| {
                    let before = (r, m, c);
                    combo(ui, &format!("inst-{idx}-resolution"), &mut r, || {
                        RESOLUTIONS.iter().map(|(rw, rh)| format!("{rw} x {rh}")).collect()
                    });
                    combo(ui, &format!("inst-{idx}-ram"), &mut m, || {
                        RAM_STEPS.iter().map(|m| ram_label(*m)).collect()
                    });
                    combo(ui, &format!("inst-{idx}-cpus"), &mut c, || {
                        CPU_STEPS.iter().map(|c| format!("{c} core{}", if *c == 1 { "" } else { "s" })).collect()
                    });
                    changed = (r, m, c) != before;
                });
            });
            if changed || res_index.is_none() || ram_index.is_none() || cpu_index.is_none() {
                let (nw, nh) = RESOLUTIONS[r.min(RESOLUTIONS.len() - 1)];
                let inst = &mut app.cfg.instances[idx];
                inst.screen_w = nw;
                inst.screen_h = nh;
                inst.mem_mb = RAM_STEPS[m.min(RAM_STEPS.len() - 1)];
                inst.vcpus = CPU_STEPS[c.min(CPU_STEPS.len() - 1)];
                app.cfg.save();
            }
            if running {
                ui.add_space(2.0);
                theme::hint(ui, "Stop the device to change its screen size, RAM or processors.");
            }

            ui.add_space(6.0);
            theme::divider(ui);
            ui.add_space(6.0);

            // actions
            ui.horizontal(|ui| {
                if running {
                    if theme::accent_icon_button(ui, Icon::Monitor, "Show").clicked() {
                        app.tab = crate::app::Tab::Emulator;
                    }
                } else if theme::accent_icon_button(ui, Icon::Play, "Start").clicked() {
                    start = true;
                }
                ui.add_space(6.0);
                if !active {
                    if theme::ghost_button(ui, "Make default").clicked() {
                        make_active = true;
                    }
                    ui.add_space(6.0);
                }
                ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                    let confirm = self.confirm_delete == Some(idx);
                    let label = if confirm { "Really delete?" } else { "Delete" };
                    if theme::danger_button(ui, label).on_hover_text("Delete this device and its data disk").clicked() {
                        if confirm || !has_data(&app.cfg.instances[idx]) {
                            remove = true;
                            self.confirm_delete = None;
                        } else {
                            self.confirm_delete = Some(idx);
                        }
                    }
                    if confirm && ui.button("Keep").clicked() {
                        self.confirm_delete = None;
                    }
                });
            });
            if self.confirm_delete == Some(idx) {
                ui.add_space(6.0);
                theme::hint(ui, "Deleting removes this device's data disk: every app and file stored inside Android.");
            }
        });

        if make_active {
            app.cfg.last_instance = Some(app.cfg.instances[idx].id.clone());
            app.cfg.save();
            app.rt.toast(
                format!("{} is now the default device", app.cfg.instances[idx].name),
                ToastKind::Info,
            );
        }
        if start {
            let inst = app.cfg.instances[idx].clone();
            app.cfg.last_instance = Some(inst.id.clone());
            app.cfg.save();
            app.start_instance(inst);
        }
        if remove {
            if let Some(inst) = app.cfg.instances.get(idx) {
                let _ =
                    std::fs::remove_dir_all(crate::config::instance_dir(&inst.image_dir, &inst.id));
            }
            let name = app.cfg.instances[idx].name.clone();
            app.cfg.instances.remove(idx);
            if app.cfg.last_instance.as_deref() == Some(&name) {
                app.cfg.last_instance = None;
            }
            self.confirm_delete = None;
            app.cfg.save();
            app.rt.toast(format!("{name} deleted"), ToastKind::Info);
        }
    }
}

impl Default for InstancesView {
    fn default() -> Self {
        InstancesView::new()
    }
}

/// The id of the instance that is running now.
fn running_instance_id(app: &EngineApp) -> Option<String> {
    if app.rt.machine.is_none() || app.vm_state() == VmState::Stopped {
        return None;
    }
    app.cfg.last_instance.clone()
}

/// Whether the system image an instance needs exists.
fn image_present(image_dir: &str) -> bool {
    !image_dir.is_empty() && Path::new(image_dir).join("system.img").exists()
}

/// Whether the data disk of an instance has been created (something is stored in it).
fn has_data(inst: &Instance) -> bool {
    inst.data_bytes() > 0
}

/// A rectangle with the given aspect ratio that fits inside `outer`.
fn fit_rect(outer: Rect, aspect: f32, inset: f32) -> Rect {
    let inner = outer.shrink(inset);
    let mut w = inner.width();
    let mut h = w / aspect;
    if h > inner.height() {
        h = inner.height();
        w = h * aspect;
    }
    Rect::from_center_size(outer.center(), egui::vec2(w, h))
}

fn ram_label(mb: u64) -> String {
    if mb >= 1024 && mb.is_multiple_of(1024) {
        format!("{} GB RAM", mb / 1024)
    } else {
        format!("{mb} MB RAM")
    }
}

fn disk_label(mb: u64) -> String {
    if mb >= 1024 && mb.is_multiple_of(1024) {
        format!("{} GB", mb / 1024)
    } else {
        format!("{mb} MB")
    }
}

/// A compact drop-down over a list of labels; `index` is the selected one.
fn combo(ui: &mut Ui, id: &str, index: &mut usize, labels: impl Fn() -> Vec<String>) {
    let items = labels();
    if *index >= items.len() {
        *index = items.len() - 1;
    }
    let selected = items[*index].clone();
    egui::ComboBox::from_id_salt(id)
        .selected_text(selected)
        .width(112.0)
        .show_ui(ui, |ui| {
            for (i, label) in items.iter().enumerate() {
                if ui.selectable_label(i == *index, label).clicked() {
                    *index = i;
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_use_units_people_read() {
        assert_eq!(ram_label(2048), "2 GB RAM");
        assert_eq!(ram_label(3072), "3 GB RAM");
        assert_eq!(ram_label(1536), "1536 MB RAM");
        assert_eq!(disk_label(8192), "8 GB");
        assert_eq!(disk_label(5120), "5 GB");
    }

    #[test]
    fn preview_keeps_the_screen_aspect_ratio() {
        // A 16:9 screen inside a wide, short box is limited by the height.
        let outer = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(300.0, 100.0));
        let r = fit_rect(outer, 16.0 / 9.0, 6.0);
        assert!((r.height() - 88.0).abs() < 0.01, "{r:?}");
        assert!((r.width() - 88.0 * 16.0 / 9.0).abs() < 0.01, "{r:?}");
        assert!(outer.contains_rect(r));
        // A tall screen inside the same box is limited by the height too:
        // it keeps its ratio instead of stretching to the box.
        let tall = fit_rect(outer, 9.0 / 16.0, 6.0);
        assert!((tall.height() - 88.0).abs() < 0.01, "{tall:?}");
        assert!((tall.width() - 88.0 * 9.0 / 16.0).abs() < 0.01, "{tall:?}");
        assert!(outer.contains_rect(tall));
    }
}
