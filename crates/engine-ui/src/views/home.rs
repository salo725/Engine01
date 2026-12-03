//! Home: dashboard with instance control, quick stats and the console feed.

use crate::app::EngineApp;
use crate::theme;
use egui::Ui;

/// Home screen state.
pub struct HomeView {
    pub console_auto_scroll: bool,
}

impl HomeView {
    /// New view state.
    pub fn new() -> HomeView {
        HomeView {
            console_auto_scroll: true,
        }
    }

    /// Render.
    pub fn show(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        ui.add_space(4.0);
        ui.vertical(|ui| {
            ui.label(
                egui::RichText::new("Welcome to Engine01")
                    .strong()
                    .size(26.0)
                    .color(theme::TEXT),
            );
            ui.label(
                egui::RichText::new(
                    "The 2026 Android gaming engine - Rust-native, featherweight, KVM-accelerated.",
                )
                .size(13.5)
                .color(theme::DIM),
            );
        });
        ui.add_space(14.0);

        let running = app.rt.is_running();
        egui::Grid::new("home-grid")
            .num_columns(3)
            .spacing([12.0, 12.0])
            .show(ui, |ui| {
                // ---- instance control card ----
                theme::card().show(ui, |ui| {
                    ui.set_min_size(egui::vec2(280.0, 150.0));
                    ui.vertical(|ui| {
                        theme::section_header(ui, "Instance");
                        let inst_name = app
                            .cfg
                            .active_instance()
                            .map(|i| i.name.clone())
                            .unwrap_or_else(|| "No EngineOS image".into());
                        ui.label(
                            egui::RichText::new(inst_name)
                                .strong()
                                .size(17.0)
                                .color(theme::TEXT),
                        );
                        theme::caption(
                            ui,
                            &app.cfg
                                .active_instance()
                                .map(|i| format!("{} MiB / {} vCPU", i.mem_mb, i.vcpus))
                                .unwrap_or_else(|| "import an image first".into()),
                        );
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if running {
                                if theme::accent_button(ui, "Open Display").clicked() {
                                    app.screen = crate::app::Screen::Display;
                                }
                                if theme::ghost_button(ui, "Pause").clicked() {
                                    app.rt.pause();
                                }
                                if theme::danger_button(ui, "Stop").clicked() {
                                    app.rt.stop();
                                }
                            } else {
                                let can_start = app.cfg.active_instance().is_some();
                                let started = ui.add_enabled(
                                    can_start,
                                    egui::Button::new(
                                        egui::RichText::new("▶  Start Instance")
                                            .strong()
                                            .color(egui::Color32::BLACK),
                                    )
                                    .fill(theme::ACCENT)
                                    .rounding(egui::Rounding::same(7.0_f32)),
                                );
                                if started.clicked() {
                                    let inst = app.cfg.active_instance().cloned();
                                    if let Some(inst) = inst {
                                        match app.rt.start(&app.cfg, &inst) {
                                            Ok(()) => {
                                                app.screen = crate::app::Screen::Display;
                                            }
                                            Err(e) => {
                                                app.rt.toast(e, crate::runtime::ToastKind::Error)
                                            }
                                        }
                                    }
                                }
                            }
                        });
                    });
                });
                ui.end_row();

                // ---- quick stats ----
                theme::card().show(ui, |ui| {
                    ui.set_min_size(egui::vec2(280.0, 150.0));
                    ui.vertical(|ui| {
                        theme::section_header(ui, "Live Metrics");
                        if let Some(m) = &app.rt.machine {
                            let s = m.metrics_snapshot();
                            theme::stat_block(ui, "Uptime", &format!("{}s", s.uptime_ms / 1000));
                            ui.add_space(6.0);
                            theme::stat_block(ui, "I/O exits", &format!("{}", s.total_exits));
                            ui.add_space(6.0);
                            theme::stat_block(
                                ui,
                                "Disk",
                                &format!("{} R / {} W", s.blk_reads, s.blk_writes),
                            );
                            ui.add_space(6.0);
                            theme::stat_block(
                                ui,
                                "Net",
                                &format!("{} in / {} out", s.net_rx, s.net_tx),
                            );
                        } else {
                            theme::caption(ui, "Start the instance to see live metrics.");
                            ui.add_space(10.0);
                            let h = &app.host.current;
                            let used = h.mem_total_kib.saturating_sub(h.mem_avail_kib);
                            theme::gauge(
                                ui,
                                &format!(
                                    "Host RAM {:.1} GiB of {:.1} GiB",
                                    used as f32 / 1_048_576.0,
                                    h.mem_total_kib as f32 / 1_048_576.0
                                ),
                                used as f32 / h.mem_total_kib.max(1) as f32,
                                theme::ACCENT2,
                            );
                            ui.add_space(4.0);
                            theme::gauge(ui, "Host CPU", h.cpu_frac, theme::ACCENT);
                        }
                    });
                });
                ui.end_row();

                // ---- quick links ----
                theme::card().show(ui, |ui| {
                    ui.set_min_size(egui::vec2(280.0, 150.0));
                    ui.vertical(|ui| {
                        theme::section_header(ui, "Quick Setup");
                        ui.set_min_height(100.0);
                        if app.first_run_importing() {
                            // The distribution bundle next to the executable is
                            // being extracted; the instance starts itself when
                            // it lands (first-run auto-boot).
                            theme::caption(
                                ui,
                                "Importing the bundled EngineOS image - the instance starts itself in a moment...",
                            );
                            ui.add_space(6.0);
                            ui.spinner();
                        } else {
                            if theme::ghost_button(ui, "1.  Get EngineOS image").clicked() {
                                app.screen = crate::app::Screen::Images;
                            }
                            if theme::ghost_button(ui, "2.  Map your keys").clicked() {
                                app.screen = crate::app::Screen::Keymap;
                            }
                            if theme::ghost_button(ui, "3.  Install games (APK)").clicked() {
                                app.screen = crate::app::Screen::Library;
                            }
                        }
                    });
                });
                ui.end_row();
            });

        ui.add_space(14.0);

        // ---- console ----
        theme::card().show(ui, |ui| {
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    theme::section_header(ui, "Guest Console (serial)");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.checkbox(&mut self.console_auto_scroll, "auto-scroll");
                        if ui.button("clear").clicked() {
                            // console lives in the machine; clearing is visual only
                        }
                    });
                });
                let style = egui::TextStyle::Monospace.resolve(ui.style());
                let _ = ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 170.0),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        ui.style_mut()
                            .text_styles
                            .insert(egui::TextStyle::Monospace, style)
                    },
                );
                let text = app
                    .rt
                    .machine
                    .as_ref()
                    .map(|m| m.console_tail(6000))
                    .unwrap_or_else(|| "instance not running".to_string());
                ui.add(
                    egui::TextEdit::multiline(&mut text.as_str())
                        .font(egui::TextStyle::Monospace)
                        .desired_rows(8)
                        .desired_width(f32::INFINITY)
                        .interactive(false),
                );
            });
        });
    }
}

impl Default for HomeView {
    fn default() -> Self {
        HomeView::new()
    }
}
