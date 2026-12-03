//! Settings: every option of the emulator in one menu - general
//! behaviour, performance, display, the system image, network, input,
//! audio, keyboard shortcuts, key mapping and diagnostics. Changes
//! apply at once and are saved when the menu closes or a value changes.

use crate::app::EngineApp;
use crate::config::{self, ForwardEntry, ShortcutsCfg, RESOLUTIONS};
use crate::runtime::ToastKind;
use crate::shortcuts::{self, Action};
use crate::theme::{self, Icon};
use egui::{Color32, Ui};
use engine_core::SmokeStep;

/// The pages of the settings menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    General,
    Performance,
    Display,
    Image,
    Network,
    Input,
    Audio,
    Shortcuts,
    Keymap,
    About,
}

impl Section {
    /// Every page, in menu order.
    pub const ALL: [Section; 10] = [
        Section::General,
        Section::Performance,
        Section::Display,
        Section::Image,
        Section::Network,
        Section::Input,
        Section::Audio,
        Section::Shortcuts,
        Section::Keymap,
        Section::About,
    ];

    fn parts(self) -> (Icon, &'static str) {
        match self {
            Section::General => (Icon::Sliders, "General"),
            Section::Performance => (Icon::Cpu, "Performance"),
            Section::Display => (Icon::Monitor, "Display"),
            Section::Image => (Icon::HardDrive, "System image"),
            Section::Network => (Icon::Wifi, "Network"),
            Section::Input => (Icon::Keyboard, "Input"),
            Section::Audio => (Icon::VolumeUp, "Audio"),
            Section::Shortcuts => (Icon::Keycap, "Shortcuts"),
            Section::Keymap => (Icon::Joystick, "Key mapping"),
            Section::About => (Icon::Info, "About & diagnostics"),
        }
    }
}

/// Settings menu state.
pub struct SettingsView {
    /// The open page.
    pub section: Section,
    /// The shortcut waiting for a new key.
    pub rebinding: Option<Action>,
    new_host_port: String,
    new_guest_port: String,
    self_test: Option<Vec<SmokeStep>>,
}

impl SettingsView {
    /// New menu, opening on the first page.
    pub fn new() -> SettingsView {
        SettingsView {
            section: Section::General,
            rebinding: None,
            new_host_port: String::new(),
            new_guest_port: String::new(),
            self_test: None,
        }
    }

    /// Render the menu.
    pub fn show(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        let before = serde_json::to_string(&app.cfg).unwrap_or_default();
        let height = ui.available_height();
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(196.0, height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(188.0);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for section in Section::ALL {
                        let (icon, title) = section.parts();
                        if page_row(ui, icon, title, self.section == section) {
                            self.section = section;
                            self.rebinding = None;
                        }
                    }
                },
            );
            ui.add_space(6.0);
            // a full-height hairline between the section list and the page;
            // a plain separator here would be a horizontal line that takes
            // the whole remaining width of the row, leaving the page none
            let (line, _) = ui.allocate_exact_size(egui::vec2(1.0, height), egui::Sense::hover());
            ui.painter().vline(
                line.left(),
                line.y_range(),
                egui::Stroke::new(1.0_f32, theme::BORDER),
            );
            ui.add_space(5.0);
            egui::ScrollArea::vertical()
                .id_salt("settings-body")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // the scroll area inherits this row's horizontal
                    // layout unless the page says otherwise
                    ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                        let section = self.section;
                        match section {
                            Section::General => self.general(ui, app),
                            Section::Performance => self.performance(ui, app),
                            Section::Display => self.display(ui, app),
                            Section::Image => {
                                let mut v = std::mem::take(&mut app.images_view);
                                v.show(ui, app);
                                app.images_view = v;
                            }
                            Section::Network => self.network(ui, app),
                            Section::Input => self.input(ui, app),
                            Section::Audio => self.audio(ui, app),
                            Section::Shortcuts => self.shortcuts_page(ui, app),
                            Section::Keymap => self.keymap_page(ui, app),
                            Section::About => self.about(ui, app),
                        }
                    });
                });
        });

        // any change is saved at once and pushed to the running device
        if serde_json::to_string(&app.cfg).unwrap_or_default() != before {
            app.cfg.save();
            let (sensitivity, deadzone) = (app.cfg.input.sensitivity, app.cfg.input.deadzone);
            if let Some(input) = app.rt.input.as_mut() {
                input.set_sensitivity(sensitivity);
                input.deadzone = deadzone;
            }
        }
    }

    fn general(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        page(ui, |ui| {
            theme::section_header(ui, "Start and window");
            row(
                ui,
                "Start Android when the window opens",
                "The emulator boots straight into Android, like a console.",
                |ui| {
                    theme::toggle(ui, &mut app.cfg.general.auto_start, "Enabled");
                },
            );
            row(
                ui,
                "Pause when the window is in the background",
                "Saves processor time while you work in another program.",
                |ui| {
                    theme::toggle(ui, &mut app.cfg.general.pause_on_focus_loss, "Enabled");
                },
            );
        });
        page(ui, |ui| {
            theme::section_header(ui, "Day to day");
            theme::hint(ui, "The strip beside the Android screen holds Back, Home, Recent apps, the volume keys, shake, rotate, screenshot and fullscreen. Click the Android screen once to give it the keyboard; Esc always frees the mouse and closes menus.");
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Open the key-mapping editor").color(theme::TEXT));
                theme::key_cap(
                    ui,
                    &shortcuts::Action::Keymap
                        .shortcut(&app.cfg.shortcuts)
                        .display(),
                );
                ui.label(egui::RichText::new("Settings").color(theme::TEXT));
                theme::key_cap(
                    ui,
                    &shortcuts::Action::OpenSettings
                        .shortcut(&app.cfg.shortcuts)
                        .display(),
                );
            });
        });
    }

    fn performance(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        let mut inst = app.cfg.active_instance().cloned();
        let host = &app.host.current;
        let host_cpus = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        page(ui, |ui| {
            theme::section_header(ui, "Device");
            theme::hint(ui, "Values apply the next time the device starts.");
            ui.add_space(6.0);
            if let Some(inst) = inst.as_mut() {
                row(
                    ui,
                    "Memory",
                    "RAM of the Android device. 2 GiB runs most games.",
                    |ui| {
                        egui::ComboBox::from_id_salt("perf-mem")
                            .selected_text(format!("{} MiB", inst.mem_mb))
                            .show_ui(ui, |ui| {
                                for m in [1024, 2048, 3072, 4096, 6144, 8192] {
                                    ui.selectable_value(&mut inst.mem_mb, m, format!("{m} MiB"));
                                }
                            });
                    },
                );
                row(
                    ui,
                    "Processor cores",
                    &format!("The host has {host_cpus}."),
                    |ui| {
                        egui::ComboBox::from_id_salt("perf-cpu")
                            .selected_text(inst.vcpus.to_string())
                            .show_ui(ui, |ui| {
                                for c in 1..=(host_cpus as u32).clamp(1, 8) {
                                    ui.selectable_value(&mut inst.vcpus, c, c.to_string());
                                }
                            });
                    },
                );
                row(
                    ui,
                    "Storage",
                    "Space for apps and files. Only written blocks take room on the host.",
                    |ui| {
                        ui.add(
                            egui::DragValue::new(&mut inst.data_mb)
                                .range(2048..=65536)
                                .speed(256.0)
                                .suffix(" MiB"),
                        );
                    },
                );
            } else {
                theme::hint(
                    ui,
                    "No device yet. Import the system image under System image to create one.",
                );
            }
        });
        page(ui, |ui| {
            theme::section_header(ui, "Host");
            let used = host.mem_total_kib.saturating_sub(host.mem_avail_kib);
            ui.horizontal(|ui| {
                theme::stat_block(
                    ui,
                    "Processor load",
                    &format!("{:.0}%", host.cpu_frac * 100.0),
                );
                ui.add_space(20.0);
                theme::stat_block(
                    ui,
                    "Memory in use",
                    &format!(
                        "{:.1} of {:.1} GiB",
                        used as f32 / 1_048_576.0,
                        host.mem_total_kib as f32 / 1_048_576.0
                    ),
                );
                ui.add_space(20.0);
                theme::stat_block(ui, "Load average", &format!("{:.2}", host.load1));
            });
            ui.add_space(8.0);
            theme::gauge(ui, "Processor", host.cpu_frac, theme::ACCENT);
            ui.add_space(4.0);
            theme::gauge(
                ui,
                "Memory",
                used as f32 / host.mem_total_kib.max(1) as f32,
                theme::ACCENT2,
            );
        });
        if let Some(new) = inst {
            if let Some(old) = app.cfg.instances.iter_mut().find(|i| i.id == new.id) {
                *old = new;
            }
        }
    }

    fn display(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        let mut inst = app.cfg.active_instance().cloned();
        page(ui, |ui| {
            theme::section_header(ui, "Window");
            row(
                ui,
                "Frame rate limit",
                "How often the Android screen is redrawn.",
                |ui| {
                    egui::ComboBox::from_id_salt("display-fps")
                        .selected_text(format!("{} frames per second", app.cfg.display.fps))
                        .show_ui(ui, |ui| {
                            for fps in [30, 60, 90, 120] {
                                ui.selectable_value(
                                    &mut app.cfg.display.fps,
                                    fps,
                                    format!("{fps} frames per second"),
                                );
                            }
                        });
                },
            );
            row(
                ui,
                "Smooth scaling",
                "Blur the Android screen slightly when it is enlarged. Off keeps sharp pixels.",
                |ui| {
                    theme::toggle(ui, &mut app.cfg.display.smooth_scaling, "Smooth");
                },
            );
            row(
                ui,
                "Show the frame rate",
                "Displayed in the strip above the Android screen.",
                |ui| {
                    theme::toggle(ui, &mut app.cfg.display.show_fps, "Shown");
                },
            );
            row(
                ui,
                "Fullscreen",
                "Switch with the shortcut or the toolbar button.",
                |ui| {
                    theme::key_cap(
                        ui,
                        &shortcuts::Action::Fullscreen
                            .shortcut(&app.cfg.shortcuts)
                            .display(),
                    );
                },
            );
        });
        page(ui, |ui| {
            theme::section_header(ui, "Android screen size");
            theme::hint(ui, "The size Android renders at. A portrait size suits phone apps; games usually want landscape. Applies the next time the device starts. The Rotate button turns the screen without changing its size.");
            ui.add_space(6.0);
            if let Some(inst) = inst.as_mut() {
                row(
                    ui,
                    "Resolution",
                    "Width x height of the guest screen.",
                    |ui| {
                        egui::ComboBox::from_id_salt("display-res")
                            .selected_text(inst.resolution())
                            .show_ui(ui, |ui| {
                                for (w, h) in RESOLUTIONS {
                                    let label = format!(
                                        "{w} x {h}{}",
                                        if h > w { " (portrait)" } else { "" }
                                    );
                                    if ui
                                        .selectable_label(
                                            inst.screen_w == w && inst.screen_h == h,
                                            &label,
                                        )
                                        .clicked()
                                    {
                                        inst.screen_w = w;
                                        inst.screen_h = h;
                                    }
                                }
                            });
                    },
                );
            } else {
                theme::hint(ui, "No device yet.");
            }
        });
        if let Some(new) = inst {
            if let Some(old) = app.cfg.instances.iter_mut().find(|i| i.id == new.id) {
                *old = new;
            }
        }
    }

    fn network(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        page(ui, |ui| {
            theme::section_header(ui, "Connection");
            row(ui, "Built-in network address translation", "The Android device reaches the network through the emulator; no administrator rights needed.", |ui| {
                theme::toggle(ui, &mut app.cfg.network.nat, "Enabled");
            });
            row(
                ui,
                "ADB port",
                "Port on this computer that tools such as adb connect to.",
                |ui| {
                    ui.add(
                        egui::DragValue::new(&mut app.cfg.network.adb_host_port)
                            .range(1024..=65535),
                    );
                },
            );
            row(
                ui,
                "DNS server",
                "Resolves names for the Android device.",
                |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut app.cfg.network.dns).desired_width(180.0),
                    );
                },
            );
            ui.add_space(4.0);
            theme::hint(ui, "The current EngineOS image ships no network driver, so tools on the computer cannot reach Android over TCP yet. Touches, keys and commands travel over the serial link instead.");
        });
        page(ui, |ui| {
            theme::section_header(ui, "Port forwarding");
            theme::hint(
                ui,
                "Make a port of the Android device available on this computer.",
            );
            ui.add_space(6.0);
            let mut remove = None;
            for (i, f) in app.cfg.network.extra_forwards.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut f.host_port).range(1024..=65535));
                    ui.label(
                        egui::RichText::new("on this computer")
                            .size(12.5)
                            .color(theme::DIM),
                    );
                    ui.add(egui::DragValue::new(&mut f.guest_port).range(1..=65535));
                    ui.label(
                        egui::RichText::new("on the device")
                            .size(12.5)
                            .color(theme::DIM),
                    );
                    if theme::icon_button(ui, Icon::Trash, 24.0, false, true, "Remove") {
                        remove = Some(i);
                    }
                });
            }
            if let Some(i) = remove {
                app.cfg.network.extra_forwards.remove(i);
            }
            if app.cfg.network.extra_forwards.is_empty() {
                theme::caption(ui, "No extra forwards.");
            }
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_host_port)
                        .desired_width(70.0)
                        .hint_text("host port"),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_guest_port)
                        .desired_width(70.0)
                        .hint_text("device port"),
                );
                let ready = self
                    .new_host_port
                    .parse::<u16>()
                    .ok()
                    .zip(self.new_guest_port.parse::<u16>().ok());
                if ui
                    .add_enabled(ready.is_some(), egui::Button::new("Add"))
                    .clicked()
                {
                    if let Some((host_port, guest_port)) = ready {
                        app.cfg.network.extra_forwards.push(ForwardEntry {
                            host_port,
                            guest_port,
                        });
                        self.new_host_port.clear();
                        self.new_guest_port.clear();
                    }
                }
            });
        });
    }

    fn input(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        page(ui, |ui| {
            theme::section_header(ui, "Keyboard and mouse");
            row(ui, "Send keyboard and mouse to Android", "Keys reach the key-map controls and the Android device while no text field is being edited.", |ui| {
                theme::toggle(ui, &mut app.cfg.input.capture_keyboard, "Enabled");
            });
            row(
                ui,
                "Show the key-map controls",
                "Draws the controls of the active key map over the Android screen.",
                |ui| {
                    theme::toggle(ui, &mut app.cfg.input.show_overlay, "Shown");
                },
            );
            row(
                ui,
                "Capture or free the mouse",
                "Captured, the mouse looks around in games; free, it is the Android pointer.",
                |ui| {
                    theme::key_cap(
                        ui,
                        &shortcuts::Action::ToggleCursor
                            .shortcut(&app.cfg.shortcuts)
                            .display(),
                    );
                },
            );
        });
        page(ui, |ui| {
            theme::section_header(ui, "Precision");
            ui.add(
                egui::Slider::new(&mut app.cfg.input.sensitivity, 0.1..=5.0)
                    .text("Mouse look sensitivity"),
            );
            ui.add(
                egui::Slider::new(&mut app.cfg.input.deadzone, 0.0..=0.6)
                    .text("Joystick dead zone"),
            );
            ui.add_space(8.0);
            theme::section_header(ui, "Link to Android");
            let state = if !app.rt.is_running() {
                ("The device is not running", theme::DIM)
            } else if app.rt.helper_connected {
                (
                    "Input service connected - touches and keys are live",
                    theme::OK,
                )
            } else {
                ("Waiting for Android to finish starting", theme::WARN)
            };
            theme::pill(ui, state.0, state.1);
            ui.add_space(6.0);
            theme::hint(ui, "Touches, keys and commands reach Android through a service inside the guest that listens on a serial port. It starts once Android has booted; presses made earlier are queued.");
        });
    }

    fn audio(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        page(ui, |ui| {
            theme::section_header(ui, "Device volume");
            row(
                ui,
                "Volume keys",
                "The same as the volume buttons of a phone.",
                |ui| {
                    let running = app.rt.is_running();
                    if theme::ghost_icon_button(ui, Icon::VolumeUp, "Louder").clicked() && running {
                        tap(app, engine_keymap::AndroidKey::VolumeUp);
                    }
                    if theme::ghost_icon_button(ui, Icon::VolumeDown, "Quieter").clicked()
                        && running
                    {
                        tap(app, engine_keymap::AndroidKey::VolumeDown);
                    }
                    if theme::ghost_icon_button(ui, Icon::VolumeMute, "Mute").clicked() && running {
                        tap(app, engine_keymap::AndroidKey::Mute);
                    }
                },
            );
            if !app.rt.is_running() {
                theme::hint(ui, "Start the device to change its volume.");
            }
            ui.add_space(6.0);
            theme::hint(ui, "Android's own volume buttons are sent, so the on-screen volume panel appears as on a phone. Sound playback through the emulator's audio hardware is not available in this build.");
        });
    }

    fn shortcuts_page(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        page(ui, |ui| {
            theme::section_header(ui, "Keyboard shortcuts");
            theme::hint(ui, "Click Change, then press the key combination. Esc cancels. A combination with Ctrl, Alt, Shift or Win always works; a plain key only when no key-map control uses it.");
            ui.add_space(6.0);
            let mut reset = false;
            for action in Action::ALL {
                let waiting = self.rebinding == Some(action);
                let label = action.label();
                row(ui, label, "", |ui| {
                    if waiting {
                        let r = ui.add(
                            egui::Button::new(
                                egui::RichText::new("Press a key - Esc cancels")
                                    .color(theme::ACCENT),
                            )
                            .fill(theme::ACCENT.gamma_multiply(0.16)),
                        );
                        if r.clicked() {
                            self.rebinding = None;
                        }
                    } else {
                        theme::key_cap(ui, &action.shortcut(&app.cfg.shortcuts).display());
                        if ui.add(egui::Button::new("Change")).clicked() {
                            self.rebinding = Some(action);
                        }
                    }
                });
            }
            ui.horizontal(|ui| {
                if ui
                    .add(egui::Button::new("Restore default shortcuts"))
                    .clicked()
                {
                    reset = true;
                }
            });
            if reset {
                app.cfg.shortcuts = ShortcutsCfg::default();
                self.rebinding = None;
                app.rt.toast("Default shortcuts restored", ToastKind::Info);
            }
            // two actions on the same key: say so
            let mut clashes = String::new();
            for (i, a) in Action::ALL.iter().enumerate() {
                for b in Action::ALL.iter().skip(i + 1) {
                    if a.shortcut(&app.cfg.shortcuts) == b.shortcut(&app.cfg.shortcuts) {
                        clashes.push_str(&format!("{} and {} share a key. ", a.label(), b.label()));
                    }
                }
            }
            if !clashes.is_empty() {
                ui.add_space(6.0);
                ui.label(egui::RichText::new(clashes).size(12.5).color(theme::WARN));
            }
        });
    }

    fn keymap_page(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        let active = app
            .rt
            .profile
            .as_ref()
            .map(|p| (p.name.clone(), p.buttons.len()));
        page(ui, |ui| {
            theme::section_header(ui, "Key mapping");
            match active {
                Some((name, count)) => {
                    ui.label(egui::RichText::new(name).size(14.0).color(theme::TEXT));
                    theme::caption(ui, &format!("{count} controls"));
                }
                None => theme::hint(
                    ui,
                    "No key map is active: the pointer and the keyboard go straight to Android.",
                ),
            }
            ui.add_space(6.0);
            let mut load_template = false;
            ui.horizontal(|ui| {
                if theme::accent_icon_button(ui, Icon::Keyboard, "Open the key-mapping editor")
                    .clicked()
                {
                    app.settings_open = false;
                    app.open_keymap();
                }
                egui::ComboBox::from_id_salt("keymap-template-setting")
                    .selected_text("Load a ready-made key map")
                    .show_ui(ui, |ui| {
                        for t in engine_keymap::templates::all() {
                            if ui.selectable_label(false, &t.name).clicked() {
                                app.keymap_view.load(Some(t));
                                load_template = true;
                            }
                        }
                    });
            });
            if load_template {
                app.keymap_view.apply(&mut app.rt, &mut app.cfg);
            }
            ui.add_space(10.0);
            theme::hint(ui, "The editor shows the Android screen with its controls. Drag a control to where the game places its button, then click it to bind a key. Every key of the keyboard and the three mouse buttons can be bound, including a key that toggles the mouse cursor and keys that move the view along the horizontal or vertical axis.");
            ui.add_space(8.0);
            row(ui, "Show the controls over the screen", "", |ui| {
                theme::toggle(ui, &mut app.cfg.input.show_overlay, "Shown");
            });
            let mut reapply: Option<engine_keymap::KeymapProfile> = None;
            if let Some(p) = app.rt.profile.as_mut() {
                let (s, o) = (p.sensitivity, p.opacity);
                ui.add(
                    egui::Slider::new(&mut p.sensitivity, 0.1..=5.0).text("Mouse look sensitivity"),
                );
                ui.add(egui::Slider::new(&mut p.opacity, 0.15..=1.0).text("Overlay opacity"));
                if (p.sensitivity, p.opacity) != (s, o) {
                    reapply = Some(p.clone());
                }
            }
            if let Some(p) = reapply {
                app.rt.set_profile(p);
            }
        });
    }

    fn about(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        page(ui, |ui| {
            theme::section_header(ui, "Engine01");
            ui.label(
                egui::RichText::new(format!("Version {}", theme::VERSION))
                    .size(14.5)
                    .color(theme::TEXT),
            );
            ui.add_space(4.0);
            theme::hint(ui, "An Android emulator built in Rust: its own hypervisor on KVM and WHPX, its own device model and network stack, and a small service inside Android that turns the emulator's touches and keys into real phone input.");
            ui.add_space(4.0);
            theme::caption(
                ui,
                "Android base: EngineOS 9.0-r2, built from the android-x86 project.",
            );
            ui.hyperlink_to(
                "github.com/salo725/Engine01",
                "https://github.com/salo725/Engine01",
            );
        });
        page(ui, |ui| {
            theme::section_header(ui, "Virtualization");
            let hv = &app.hypervisor;
            ui.horizontal(|ui| {
                theme::caption(ui, "Backend");
                ui.label(
                    egui::RichText::new(hv.backend)
                        .size(13.5)
                        .color(theme::TEXT),
                );
                theme::pill(
                    ui,
                    if hv.available {
                        "Available"
                    } else {
                        "Not available"
                    },
                    if hv.available {
                        theme::OK
                    } else {
                        theme::DANGER
                    },
                );
            });
            ui.add_space(4.0);
            ui.label(egui::RichText::new(&hv.detail).size(12.5).color(theme::DIM));
            if let Some(hint) = &hv.hint {
                ui.add_space(4.0);
                ui.label(egui::RichText::new(hint).size(12.5).color(theme::WARN));
            }
            ui.add_space(8.0);
            if theme::ghost_icon_button(ui, Icon::Play, "Run a self-test").clicked() {
                self.self_test = Some(engine_core::hypervisor_smoke_test());
            }
            if let Some(steps) = &self.self_test {
                ui.add_space(6.0);
                for step in steps {
                    let (mark, color) = match &step.result {
                        Ok(()) => ("Passed", theme::OK),
                        Err(e) => (e.as_str(), theme::DANGER),
                    };
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(step.name).size(13.0).color(theme::TEXT));
                        ui.label(egui::RichText::new(mark).size(12.5).color(color));
                    });
                }
            }
        });
        page(ui, |ui| {
            theme::section_header(ui, "Files");
            let log = config::log_path();
            ui.label(
                egui::RichText::new("Log file")
                    .size(13.5)
                    .color(theme::TEXT),
            );
            theme::caption(ui, &log.display().to_string());
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if theme::ghost_icon_button(ui, Icon::Folder, "Open the log folder").clicked() {
                    open_folder(&log);
                }
                if theme::ghost_icon_button(ui, Icon::HardDrive, "Manage the system image")
                    .clicked()
                {
                    self.section = Section::Image;
                }
            });
            if let Some(inst) = app.cfg.active_instance() {
                ui.add_space(8.0);
                ui.label(egui::RichText::new("Device").size(13.5).color(theme::TEXT));
                theme::caption(ui, &inst.name);
                theme::caption(
                    ui,
                    &format!(
                        "{}  ·  {} MiB RAM  ·  {} cores",
                        inst.resolution(),
                        inst.mem_mb,
                        inst.vcpus
                    ),
                );
                theme::caption(ui, &inst.image_dir);
                if let Some(p) = app.rt.profile.as_ref() {
                    theme::caption(ui, &format!("Key map: {}", p.name));
                }
            }
        });
    }
}

impl Default for SettingsView {
    fn default() -> Self {
        SettingsView::new()
    }
}

fn tap(app: &mut EngineApp, key: engine_keymap::AndroidKey) {
    app.rt.android_key(key, true);
    app.rt.android_key(key, false);
}

/// A card filling the width; several make a page.
fn page(ui: &mut Ui, body: impl FnOnce(&mut Ui)) {
    let width = ui.available_width();
    theme::card().show(ui, |ui| {
        ui.set_min_width((width - 28.0).max(0.0));
        body(ui);
    });
    ui.add_space(10.0);
}

/// One setting: title and explanation on the left, control on the right.
fn row(ui: &mut Ui, title: &str, hint: &str, control: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        let text_w = (ui.available_width() * 0.5).max(200.0);
        ui.allocate_ui_with_layout(
            egui::vec2(text_w, 10.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(text_w);
                ui.label(egui::RichText::new(title).size(13.5).color(theme::TEXT));
                if !hint.is_empty() {
                    theme::hint(ui, hint);
                }
            },
        );
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), control);
    });
    ui.add_space(8.0);
}

/// One entry of the page list.
fn page_row(ui: &mut Ui, icon: Icon, title: &str, selected: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(184.0, 36.0), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if selected {
            theme::ACCENT.gamma_multiply(0.16)
        } else if resp.hovered() {
            theme::WIDGET_HOVER
        } else {
            Color32::TRANSPARENT
        };
        ui.painter()
            .rect_filled(rect, egui::Rounding::same(8.0), fill);
        if selected {
            let bar = egui::Rect::from_min_size(
                rect.left_top() + egui::vec2(0.0, 8.0),
                egui::vec2(3.0, 20.0),
            );
            ui.painter()
                .rect_filled(bar, egui::Rounding::same(1.5), theme::ACCENT);
        }
        let color = if selected { theme::ACCENT } else { theme::DIM };
        crate::icons::paint(
            ui.painter(),
            icon,
            egui::Rect::from_center_size(
                egui::pos2(rect.left() + 21.0, rect.center().y),
                egui::vec2(18.0, 18.0),
            ),
            color,
        );
        ui.painter().text(
            egui::pos2(rect.left() + 40.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            title,
            egui::FontId::proportional(13.5),
            if selected { theme::TEXT } else { theme::DIM },
        );
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

/// Show a folder in the desktop's file manager.
fn open_folder(path: &std::path::Path) {
    let dir = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or(path)
    };
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(dir).spawn();
    #[cfg(not(windows))]
    let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
}
