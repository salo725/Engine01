//! Settings: performance (RAM/CPU), network (NAT, forwards, DNS), input,
//! audio, shortcuts, about.

use crate::app::EngineApp;
use crate::theme;
use egui::Ui;

/// Settings view state.
pub struct SettingsView {
    pub section: Section,
    pub new_host_port: String,
    pub new_guest_port: String,
}

/// Settings sections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Performance,
    Network,
    Input,
    Audio,
    Shortcuts,
    About,
}

impl Section {
    fn title(self) -> &'static str {
        match self {
            Section::Performance => "Performance",
            Section::Network => "Network",
            Section::Input => "Input",
            Section::Audio => "Audio",
            Section::Shortcuts => "Keyboard Shortcuts",
            Section::About => "About",
        }
    }
}

const SECTIONS: [Section; 6] = [
    Section::Performance,
    Section::Network,
    Section::Input,
    Section::Audio,
    Section::Shortcuts,
    Section::About,
];

impl SettingsView {
    /// New view.
    pub fn new() -> SettingsView {
        SettingsView {
            section: Section::Performance,
            new_host_port: String::new(),
            new_guest_port: String::new(),
        }
    }

    /// Render.
    pub fn show(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        ui.label(
            egui::RichText::new("Settings")
                .strong()
                .size(22.0)
                .color(theme::TEXT),
        );
        ui.add_space(8.0);

        ui.columns(2, |cols| {
            // section list
            let ui = &mut cols[0];
            theme::card().show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.set_min_width(180.0);
                    for s in SECTIONS {
                        let sel = self.section == s;
                        let btn = if sel {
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
                            self.section = s;
                        }
                    }
                });
            });

            // section body
            let ui = &mut cols[1];
            egui::ScrollArea::vertical().show(ui, |ui| match self.section {
                Section::Performance => self.performance(ui, app),
                Section::Network => self.network(ui, app),
                Section::Input => self.input(ui, app),
                Section::Audio => self.audio(ui, app),
                Section::Shortcuts => self.shortcuts(ui, app),
                Section::About => self.about(ui),
            });
        });
    }

    fn performance(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        theme::card().show(ui, |ui| {
            ui.vertical(|ui| {
                theme::section_header(ui, "Performance");
                theme::caption(
                    ui,
                    "Applies to the active instance; restart it to take effect.",
                );
                ui.add_space(6.0);
                if let Some(inst) = app.cfg.instances.first_mut() {
                    ui.add(egui::Slider::new(&mut inst.mem_mb, 512..=8192).text("Memory (MiB)"));
                    ui.add(egui::Slider::new(&mut inst.vcpus, 1..=8).text("Processor cores"));
                    // Sparse on the host: only written blocks occupy space.
                    // Applied at the next first boot of the instance's data
                    // disk; an existing disk keeps its grown size (the
                    // guest's resize2fs re-syncs it on every boot).
                    ui.add(
                        egui::Slider::new(&mut inst.data_mb, 256..=65536)
                            .text("Data disk (MiB, sparse)"),
                    );
                } else {
                    theme::caption(ui, "no instance configured - create one in Instances");
                }
                let h = &app.host.current;
                ui.separator();
                theme::caption(
                    ui,
                    &format!(
                        "host: {} MiB RAM total, {} MiB free, {} CPUs",
                        h.mem_total_kib / 1024,
                        h.mem_avail_kib / 1024,
                        std::thread::available_parallelism()
                            .map(|n| n.get())
                            .unwrap_or(1)
                    ),
                );
                ui.separator();
                theme::caption(
                    ui,
                    "Engine01 targets low-end hardware: 2 vCPU / 2 GiB RAM runs Free Fire-class \
                     games; the engine itself uses < 200 MiB host RAM.",
                );
                if ui.button("Save").clicked() {
                    app.cfg.save();
                    app.rt
                        .toast("settings saved", crate::runtime::ToastKind::Ok);
                }
            });
        });
    }

    fn network(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        theme::card().show(ui, |ui| {
            ui.vertical(|ui| {
                theme::section_header(ui, "Network");
                ui.checkbox(
                    &mut app.cfg.network.nat,
                    "In-process NAT (user-mode, no root)",
                )
                .on_hover_text(
                    "Guest gets 10.0.2.15/24; ARP, DHCP, ICMP, DNS and TCP proxying in-engine",
                );
                ui.horizontal(|ui| {
                    ui.label("ADB host port:");
                    ui.add(
                        egui::DragValue::new(&mut app.cfg.network.adb_host_port)
                            .range(1024..=65535),
                    );
                });
                ui.horizontal(|ui| {
                    ui.label("Upstream DNS:");
                    ui.text_edit_singleline(&mut app.cfg.network.dns);
                });
                ui.separator();
                theme::section_header(ui, "Port Forwards (host → guest)");
                let mut remove: Option<usize> = None;
                for (i, f) in app.cfg.network.extra_forwards.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut f.host_port).range(1024..=65535));
                        ui.label("→");
                        ui.add(egui::DragValue::new(&mut f.guest_port).range(1..=65535));
                        if ui.button("✕").clicked() {
                            remove = Some(i);
                        }
                    });
                }
                if let Some(i) = remove {
                    app.cfg.network.extra_forwards.remove(i);
                }
                ui.horizontal(|ui| {
                    ui.text_edit_singleline(&mut self.new_host_port);
                    ui.label("→");
                    ui.text_edit_singleline(&mut self.new_guest_port);
                    if ui.button("＋ Add").clicked() {
                        let (Ok(hp), Ok(gp)) = (
                            self.new_host_port.parse::<u16>(),
                            self.new_guest_port.parse::<u16>(),
                        ) else {
                            app.rt
                                .toast("invalid ports", crate::runtime::ToastKind::Error);
                            return;
                        };
                        app.cfg
                            .network
                            .extra_forwards
                            .push(crate::config::ForwardEntry {
                                host_port: hp,
                                guest_port: gp,
                            });
                        self.new_host_port.clear();
                        self.new_guest_port.clear();
                    }
                });
                ui.separator();
                if ui.button("Save").clicked() {
                    app.cfg.save();
                    app.rt
                        .toast("network settings saved", crate::runtime::ToastKind::Ok);
                }
            });
        });
    }

    fn input(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        theme::card().show(ui, |ui| {
            ui.vertical(|ui| {
                theme::section_header(ui, "Input");
                ui.checkbox(
                    &mut app.cfg.input.capture_keyboard,
                    "Capture keyboard & mouse for the guest",
                )
                .on_hover_text("When enabled, key presses route to the keymap/guest while focused");
                ui.add(
                    egui::Slider::new(&mut app.cfg.input.sensitivity, 0.1..=5.0)
                        .text("Aim sensitivity"),
                );
                ui.add(
                    egui::Slider::new(&mut app.cfg.input.deadzone, 0.0..=0.6)
                        .text("Joystick deadzone"),
                );
                ui.separator();
                theme::caption(
                    ui,
                    "The serial helper route (a second UART, ttyS1) delivers taps and keys \
                     through the guest's enginehelper with zero guest networking; the TCP \
                     helper serves networked guests, ADB is the fallback.",
                );
                if app.rt.is_running() {
                    // the machine's serial helper is the live route - the
                    // enginehelper inside the guest handshakes over COM2
                    let connected = app.rt.helper_connected;
                    ui.label(
                        egui::RichText::new(if connected {
                            "enginehelper: connected (serial ttyS1, low-latency mode)"
                        } else {
                            "enginehelper: waiting for the guest service (boots with Android)"
                        })
                        .color(if connected {
                            theme::OK
                        } else {
                            theme::WARN
                        }),
                    );
                }
                if ui.button("Save").clicked() {
                    if let Some(input) = app.rt.input.as_mut() {
                        input.set_sensitivity(app.cfg.input.sensitivity);
                        input.deadzone = app.cfg.input.deadzone;
                    }
                    app.cfg.save();
                    app.rt
                        .toast("input settings saved", crate::runtime::ToastKind::Ok);
                }
            });
        });
    }

    fn audio(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        theme::card().show(ui, |ui| {
            ui.vertical(|ui| {
                theme::section_header(ui, "Audio");
                ui.add(egui::Slider::new(&mut app.cfg.audio.volume, 0..=15).text("Media volume"));
                ui.checkbox(&mut app.cfg.audio.mute, "Mute");
                if ui.button("Apply to Instance").clicked() {
                    let v = if app.cfg.audio.mute {
                        0
                    } else {
                        app.cfg.audio.volume
                    };
                    let port = app.cfg.network.adb_host_port;
                    let running = app.rt.is_running();
                    if running {
                        std::thread::spawn(move || {
                            if let Ok(mut adb) = engine_bridge::AdbClient::connect(port) {
                                let _ = adb.set_volume(v);
                            }
                        });
                        app.rt
                            .toast("volume applied", crate::runtime::ToastKind::Ok);
                    } else {
                        app.rt
                            .toast("instance not running", crate::runtime::ToastKind::Warn);
                    }
                    app.cfg.save();
                }
                ui.separator();
                theme::caption(
                    ui,
                    "Guest audio output (HDA passthrough) is on the roadmap; today volume \
                     controls and the Android audio stack are managed over the bridge.",
                );
            });
        });
    }

    fn shortcuts(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        theme::card().show(ui, |ui| {
            ui.vertical(|ui| {
                theme::section_header(ui, "Keyboard Shortcuts");
                for (label, val) in [
                    ("Toggle fullscreen (F11)", &app.cfg.shortcuts.fullscreen),
                    ("Pause / resume instance (Ctrl+P)", &app.cfg.shortcuts.pause),
                    ("Screenshot (Ctrl+S)", &app.cfg.shortcuts.screenshot),
                    ("Open settings (Ctrl+,)", &app.cfg.shortcuts.open_settings),
                ] {
                    ui.horizontal(|ui| {
                        ui.label(label);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                egui::RichText::new(val.as_str())
                                    .strong()
                                    .color(theme::ACCENT),
                            );
                        });
                    });
                }
            });
        });
    }

    fn about(&mut self, ui: &mut Ui) {
        theme::card().show(ui, |ui| {
            ui.vertical(|ui| {
                theme::section_header(ui, "About Engine01");
                ui.label(
                    egui::RichText::new("Engine01 v0.1.0")
                        .strong()
                        .size(17.0)
                        .color(theme::TEXT),
                );
                theme::caption(
                    ui,
                    "A Rust-native Android gaming engine for 2026: KVM/WHPX virtualization, \
                     a from-scratch device model (virtio, PS/2, VBE), an in-process NAT, and an \
                     ADB/uinput bridge - no heavyweight emulator stack underneath.",
                );
                ui.separator();
                theme::caption(
                    ui,
                    "EngineOS base: android-x86 9.0-r2 (100% free, Apache-2.0/Android).",
                );
                theme::caption(ui, "License: MIT. https://github.com/salo725/Engine01");
            });
        });
    }
}

impl Default for SettingsView {
    fn default() -> Self {
        SettingsView::new()
    }
}
