//! Instance manager: multiple Android "devices" with per-instance
//! RAM/CPU/resolution settings.

use crate::app::EngineApp;
use crate::theme;
use egui::Ui;

/// Instances view state.
pub struct InstancesView {
    pub creating: bool,
    pub new_name: String,
}

impl InstancesView {
    /// New view.
    pub fn new() -> InstancesView {
        InstancesView {
            creating: false,
            new_name: String::new(),
        }
    }

    /// Render.
    pub fn show(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        ui.label(
            egui::RichText::new("Instances")
                .strong()
                .size(22.0)
                .color(theme::TEXT),
        );
        theme::caption(
            ui,
            "Each instance is a separate Android device: its own data disk, RAM and CPU budget.",
        );
        ui.add_space(10.0);

        ui.horizontal(|ui| {
            if theme::accent_button(ui, "＋ New Instance").clicked() {
                self.creating = !self.creating;
            }
            let n = app.cfg.instances.len();
            theme::caption(ui, &format!("{n} instance(s)"));
        });
        if self.creating {
            theme::card().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Name:");
                    ui.text_edit_singleline(&mut self.new_name);
                    if ui.button("Create").clicked() {
                        let name = if self.new_name.trim().is_empty() {
                            format!("Engine-{}", app.cfg.instances.len() + 1)
                        } else {
                            self.new_name.trim().to_string()
                        };
                        let id = format!("inst-{}", app.cfg.instances.len() + 1);
                        let image_dir = app
                            .cfg
                            .active_instance()
                            .map(|i| i.image_dir.clone())
                            .unwrap_or_default();
                        app.cfg.instances.push(crate::config::Instance {
                            id,
                            name,
                            image_dir,
                            mem_mb: 2048,
                            vcpus: 2,
                            screen_w: 1280,
                            screen_h: 720,
                            data_mb: crate::config::DEFAULT_DATA_MB,
                        });
                        app.cfg.save();
                        self.creating = false;
                        self.new_name.clear();
                    }
                    if ui.button("Cancel").clicked() {
                        self.creating = false;
                    }
                });
            });
            ui.add_space(8.0);
        }

        egui::Grid::new("instances-grid")
            .num_columns(2)
            .spacing([10.0, 10.0])
            .show(ui, |ui| {
                if app.cfg.instances.is_empty() {
                    theme::caption(ui, "no instances yet");
                }
                let mut remove: Option<usize> = None;
                let mut instances = std::mem::take(&mut app.cfg.instances);
                for (idx, inst) in instances.iter_mut().enumerate() {
                    let active = app.cfg.last_instance.as_deref() == Some(&inst.id)
                        || (app.cfg.last_instance.is_none() && idx == 0);
                    theme::card().show(ui, |ui| {
                        ui.set_min_size(egui::vec2(300.0, 150.0));
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(inst.name.clone())
                                        .strong()
                                        .size(16.0)
                                        .color(if active { theme::ACCENT } else { theme::TEXT }),
                                );
                                if active {
                                    ui.label(
                                        egui::RichText::new("  ACTIVE").small().color(theme::OK),
                                    );
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if theme::danger_button(ui, "Delete").clicked() {
                                            remove = Some(idx);
                                        }
                                    },
                                );
                            });
                            ui.add(
                                egui::Slider::new(&mut inst.mem_mb, 1024..=8192).text("RAM (MiB)"),
                            );
                            ui.add(egui::Slider::new(&mut inst.vcpus, 1..=8).text("vCPUs"));
                            ui.horizontal(|ui| {
                                egui::ComboBox::from_id_salt(format!("res-{idx}"))
                                    .selected_text(format!("{}x{}", inst.screen_w, inst.screen_h))
                                    .show_ui(ui, |ui| {
                                        for (w, h) in
                                            [(960, 540), (1280, 720), (1600, 900), (1920, 1080)]
                                        {
                                            ui.selectable_value(
                                                &mut inst.screen_w,
                                                w,
                                                format!("{w}x{h}"),
                                            );
                                            ui.selectable_value(
                                                &mut inst.screen_h,
                                                h,
                                                format!("{w}x{h}"),
                                            );
                                        }
                                    });
                                theme::caption(
                                    ui,
                                    &format!("image: {}", shorten(&inst.image_dir, 28)),
                                );
                            });
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                if theme::accent_button(ui, "Set Active").clicked() {
                                    app.cfg.last_instance = Some(inst.id.clone());
                                    app.cfg.save();
                                    app.rt.toast(
                                        format!("instance '{}' is now active", inst.name),
                                        crate::runtime::ToastKind::Info,
                                    );
                                }
                                if ui.button("Boot This").clicked() {
                                    if app.rt.is_running() {
                                        app.rt.toast(
                                            "stop the current instance first",
                                            crate::runtime::ToastKind::Warn,
                                        );
                                    } else {
                                        app.cfg.last_instance = Some(inst.id.clone());
                                        app.cfg.save();
                                        match app.rt.start(&app.cfg, inst) {
                                            Ok(()) => app.screen = crate::app::Screen::Display,
                                            Err(e) => {
                                                app.rt.toast(e, crate::runtime::ToastKind::Error)
                                            }
                                        }
                                    }
                                }
                            });
                        });
                    });
                    ui.end_row();
                }
                app.cfg.instances = instances;
                if let Some(i) = remove {
                    let running_id = app.cfg.last_instance.clone().unwrap_or_default();
                    let stopped = app.cfg.instances[i].id != running_id || !app.rt.is_running();
                    if stopped {
                        app.cfg.instances.remove(i);
                        app.cfg.save();
                        app.rt
                            .toast("instance deleted", crate::runtime::ToastKind::Info);
                    } else {
                        app.rt.toast(
                            "cannot delete the running instance",
                            crate::runtime::ToastKind::Warn,
                        );
                    }
                }
            });
    }
}

impl Default for InstancesView {
    fn default() -> Self {
        InstancesView::new()
    }
}

fn shorten(s: &str, n: usize) -> String {
    if s.len() <= n {
        s.to_string()
    } else {
        format!("…{}", &s[s.len() - n..])
    }
}
