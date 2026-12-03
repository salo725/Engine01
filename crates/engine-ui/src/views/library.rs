//! Library: the apps on the Android device, APK installation with an
//! in-app file browser (no native dialogs - identical on Windows and
//! Linux) and the install results as notifications.

use crate::app::EngineApp;
use crate::theme::{self, Icon};
use egui::Ui;
use engine_bridge::AdbClient;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

/// Library state.
pub struct LibraryView {
    browser: Option<DirBrowser>,
    install: Option<InstallJob>,
    apps: Vec<AppEntry>,
    refresh_at: Instant,
    refreshing: Option<Receiver<Result<Vec<AppEntry>, String>>>,
    /// When the last app-list refresh failed (Android unreachable).
    unreachable: bool,
}

/// One installed app.
#[derive(Clone)]
pub struct AppEntry {
    pub package: String,
    pub label: String,
}

/// An APK installation running in the background.
struct InstallJob {
    path: PathBuf,
    result: Receiver<Result<String, String>>,
}

/// A minimal directory browser for files with one extension.
pub struct DirBrowser {
    pub path: PathBuf,
    pub entries: Vec<PathBuf>,
    pub selected: Option<PathBuf>,
    ext: String,
}

impl DirBrowser {
    /// Open `start` (the home folder when `None`), listing folders and
    /// files ending in `ext` (for example `apk` or `tar.gz`).
    pub fn open(start: Option<PathBuf>, ext: &str) -> DirBrowser {
        let path = start.unwrap_or_else(home_dir);
        let mut b = DirBrowser {
            path,
            entries: Vec::new(),
            selected: None,
            ext: ext.to_ascii_lowercase(),
        };
        b.refresh();
        b
    }

    fn refresh(&mut self) {
        let mut dirs: Vec<PathBuf> = Vec::new();
        let mut files: Vec<PathBuf> = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&self.path) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    dirs.push(p);
                } else if file_name(&p).to_ascii_lowercase().ends_with(&self.ext) {
                    files.push(p);
                }
            }
        }
        dirs.sort();
        files.sort();
        self.entries = dirs;
        self.entries.extend(files);
    }

    /// Draw the browser; returns the file the user chose to open.
    pub fn show(&mut self, ui: &mut Ui) -> Option<PathBuf> {
        let mut picked = None;
        ui.horizontal(|ui| {
            if theme::ghost_icon_button(ui, Icon::ChevronLeft, "Up").clicked() {
                if let Some(p) = self.path.parent().map(Path::to_path_buf) {
                    self.path = p;
                    self.refresh();
                }
            }
            if theme::icon_button(ui, Icon::Restart, 28.0, false, true, "Refresh") {
                self.refresh();
            }
            ui.label(
                egui::RichText::new(self.path.display().to_string())
                    .size(12.5)
                    .color(theme::DIM),
            );
        });
        ui.add_space(6.0);
        egui::ScrollArea::vertical()
            .max_height(260.0)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                if self.entries.is_empty() {
                    theme::caption(ui, &format!("No {} files in this folder.", self.ext));
                }
                let mut clicked: Option<(PathBuf, bool)> = None;
                for e in &self.entries {
                    let name = file_name(e);
                    let is_dir = e.is_dir();
                    let sel = self.selected.as_deref() == Some(e.as_path());
                    let (icon, color) = if is_dir {
                        (Icon::Folder, theme::WARN)
                    } else if sel {
                        (Icon::File, theme::ACCENT)
                    } else {
                        (Icon::File, theme::DIM)
                    };
                    let (rect, resp) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 28.0),
                        egui::Sense::click(),
                    );
                    if ui.is_rect_visible(rect) {
                        let fill = if sel {
                            theme::ACCENT.gamma_multiply(0.16)
                        } else if resp.hovered() {
                            theme::WIDGET_HOVER
                        } else {
                            egui::Color32::TRANSPARENT
                        };
                        ui.painter()
                            .rect_filled(rect, egui::Rounding::same(6.0), fill);
                        crate::icons::paint(
                            ui.painter(),
                            icon,
                            egui::Rect::from_center_size(
                                egui::pos2(rect.left() + 14.0, rect.center().y),
                                egui::vec2(16.0, 16.0),
                            ),
                            color,
                        );
                        ui.painter().text(
                            egui::pos2(rect.left() + 30.0, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            &name,
                            egui::FontId::proportional(13.0),
                            theme::TEXT,
                        );
                    }
                    if resp.clicked() {
                        clicked = Some((e.clone(), is_dir));
                    }
                }
                if let Some((e, is_dir)) = clicked {
                    if is_dir {
                        self.path = e;
                        self.refresh();
                    } else {
                        self.selected = Some(e);
                    }
                }
            });
        ui.add_space(6.0);
        if let Some(sel) = self.selected.clone() {
            ui.horizontal(|ui| {
                theme::caption(ui, &format!("Selected: {}", file_name(&sel)));
                if theme::accent_icon_button(ui, Icon::Download, "Install").clicked() {
                    picked = Some(sel);
                }
            });
        }
        picked
    }
}

impl LibraryView {
    /// New view.
    pub fn new() -> LibraryView {
        LibraryView {
            browser: None,
            install: None,
            apps: Vec::new(),
            refresh_at: Instant::now(),
            refreshing: None,
            unreachable: false,
        }
    }

    /// Render the tab.
    pub fn show(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        let width = ui.available_width();
        ui.vertical(|ui| {
            ui.set_min_width((width - 32.0).max(0.0));
            theme::page_title(ui, "Library");
            theme::caption(
                ui,
                "Apps on the Android device, and installing more from APK files.",
            );
        });
        ui.add_space(12.0);

        self.collect_results(app);

        // device strip
        let running = app.rt.is_running();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            theme::pill(
                ui,
                if running {
                    "Device running"
                } else {
                    "Device not running"
                },
                if running { theme::OK } else { theme::DIM },
            );
            if running {
                theme::caption(ui, &format!("{} apps", self.apps.len()));
                if self.unreachable {
                    ui.label(
                        egui::RichText::new(
                            "Android is not reachable over the network from this computer",
                        )
                        .size(12.5)
                        .color(theme::WARN),
                    );
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::ghost_icon_button(ui, Icon::Restart, "Refresh").clicked() {
                    self.refresh(app);
                }
                if theme::accent_icon_button(ui, Icon::Apk, "Install APK").clicked() {
                    if running {
                        self.browser = Some(DirBrowser::open(Some(downloads_dir()), "apk"));
                    } else {
                        app.rt.toast(
                            "Start the Android device before installing apps",
                            crate::runtime::ToastKind::Warn,
                        );
                    }
                }
            });
        });
        ui.add_space(10.0);

        if let Some(b) = self.browser.as_mut() {
            let mut picked: Option<PathBuf> = None;
            let mut cancel = false;
            theme::card().show(ui, |ui| {
                ui.set_min_width((width - 32.0).max(0.0));
                ui.vertical(|ui| {
                    theme::section_header(ui, "Choose an APK file");
                    picked = b.show(ui);
                    ui.horizontal(|ui| {
                        if theme::ghost_button(ui, "Cancel").clicked() {
                            cancel = true;
                        }
                    });
                });
            });
            if cancel {
                self.browser = None;
            }
            if let Some(p) = picked {
                self.browser = None;
                self.install(app, p);
            }
            ui.add_space(10.0);
        }

        if let Some(job) = &self.install {
            theme::card().show(ui, |ui| {
                ui.set_min_width((width - 32.0).max(0.0));
                ui.horizontal(|ui| {
                    theme::spinner(ui, 18.0);
                    ui.label(
                        egui::RichText::new(format!("Installing {}", file_name(&job.path)))
                            .size(13.5)
                            .color(theme::TEXT),
                    );
                });
            });
            ui.add_space(10.0);
        }

        // apps on the device
        theme::section_header(ui, "Apps on the device");
        ui.add_space(4.0);
        if !running {
            card_note(ui, "Start the Android device to see its apps.");
        } else if self.unreachable && self.apps.is_empty() {
            card_note(
                ui,
                "The emulator could not reach Android over the network. The current EngineOS image has no network \
                 driver, so the app list and installing APK files from this computer are not available with it yet.",
            );
        } else if self.apps.is_empty() {
            card_note(ui, "No apps installed yet.");
        } else {
            let per_row = if width > 1100.0 {
                4
            } else if width > 800.0 {
                3
            } else {
                2
            };
            let card_w = ((width - 32.0 - 12.0 * (per_row - 1) as f32) / per_row as f32).max(180.0);
            for chunk in self.apps.chunks(per_row) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    for a in chunk {
                        theme::card().show(ui, |ui| {
                            ui.set_min_size(egui::vec2(card_w - 28.0, 96.0));
                            ui.horizontal(|ui| {
                                app_badge(ui, &a.label);
                                ui.vertical(|ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&a.label)
                                                .size(14.0)
                                                .strong()
                                                .color(theme::TEXT),
                                        )
                                        .truncate(),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&a.package)
                                                .size(11.5)
                                                .color(theme::DIM),
                                        )
                                        .truncate(),
                                    );
                                    ui.add_space(4.0);
                                    ui.horizontal(|ui| {
                                        if theme::ghost_icon_button(ui, Icon::Play, "Launch")
                                            .clicked()
                                        {
                                            app_command(app, &a.package, true);
                                        }
                                        if theme::ghost_icon_button(ui, Icon::Power, "Stop")
                                            .clicked()
                                        {
                                            app_command(app, &a.package, false);
                                        }
                                    });
                                });
                            });
                        });
                    }
                });
                ui.add_space(12.0);
            }
        }

        if running && self.refresh_at.elapsed() >= Duration::from_secs(10) {
            self.refresh(app);
        }
    }

    fn collect_results(&mut self, app: &mut EngineApp) {
        if let Some(job) = &self.install {
            let path = file_name(&job.path);
            match job.result.try_recv() {
                Ok(Ok(msg)) => {
                    app.rt.toast(
                        format!("{path} installed. {msg}"),
                        crate::runtime::ToastKind::Ok,
                    );
                    self.install = None;
                    self.refresh_at = Instant::now() - Duration::from_secs(60);
                }
                Ok(Err(e)) => {
                    app.rt.toast(
                        format!("{path} could not be installed: {e}"),
                        crate::runtime::ToastKind::Error,
                    );
                    self.install = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.install = None;
                }
            }
        }
        if let Some(rx) = &self.refreshing {
            match rx.try_recv() {
                Ok(Ok(apps)) => {
                    self.apps = apps;
                    self.unreachable = false;
                    self.refreshing = None;
                }
                Ok(Err(_)) => {
                    self.unreachable = true;
                    self.refreshing = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.refreshing = None;
                }
            }
        }
    }

    fn refresh(&mut self, app: &mut EngineApp) {
        self.refresh_at = Instant::now();
        if !app.rt.is_running() {
            self.apps.clear();
            self.unreachable = false;
            return;
        }
        let port = app.cfg.network.adb_host_port;
        let (tx, rx) = std::sync::mpsc::channel();
        self.refreshing = Some(rx);
        std::thread::spawn(move || {
            let r = AdbClient::connect(port)
                .map_err(|e| e.to_string())
                .and_then(|mut adb| adb.third_party_packages().map_err(|e| e.to_string()))
                .map(|pkgs| {
                    pkgs.into_iter()
                        .map(|p| AppEntry {
                            label: p
                                .split('.')
                                .next_back()
                                .unwrap_or(&p)
                                .replace(['.', '_'], " "),
                            package: p,
                        })
                        .collect()
                });
            let _ = tx.send(r);
        });
    }

    fn install(&mut self, app: &mut EngineApp, apk: PathBuf) {
        let port = app.cfg.network.adb_host_port;
        let (tx, rx) = std::sync::mpsc::channel();
        let path = apk.clone();
        std::thread::spawn(move || {
            let r = AdbClient::connect(port)
                .map_err(|e| e.to_string())
                .and_then(|mut adb| adb.install_apk(&path).map_err(|e| e.to_string()));
            let _ = tx.send(r);
        });
        self.install = Some(InstallJob {
            path: apk.clone(),
            result: rx,
        });
        app.cfg.recent_apks.push(apk.display().to_string());
        if app.cfg.recent_apks.len() > 8 {
            app.cfg.recent_apks.remove(0);
        }
        app.cfg.save();
    }
}

impl Default for LibraryView {
    fn default() -> Self {
        LibraryView::new()
    }
}

fn app_command(app: &mut EngineApp, package: &str, launch: bool) {
    let port = app.cfg.network.adb_host_port;
    let pkg = package.to_string();
    std::thread::spawn(move || {
        if let Ok(mut adb) = AdbClient::connect(port) {
            if launch {
                let _ = adb.start_app(&pkg);
            } else {
                let _ = adb.stop_app(&pkg);
            }
        }
    });
    app.rt.toast(
        if launch {
            format!("Opening {package}")
        } else {
            format!("Closing {package}")
        },
        crate::runtime::ToastKind::Info,
    );
}

/// A rounded tile with the first letter of the app (Android does not
/// expose icons over this link).
fn app_badge(ui: &mut Ui, label: &str) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(44.0, 44.0), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(
            rect,
            egui::Rounding::same(10.0),
            theme::ACCENT.gamma_multiply(0.18),
        );
        let letter: String = label
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_default();
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            letter,
            egui::FontId::proportional(18.0),
            theme::ACCENT,
        );
    }
}

fn card_note(ui: &mut Ui, text: &str) {
    theme::card().show(ui, |ui| {
        ui.set_min_width((ui.available_width() - 28.0).max(200.0));
        ui.set_min_height(56.0);
        theme::hint(ui, text);
    });
}

fn home_dir() -> PathBuf {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
}

fn downloads_dir() -> PathBuf {
    home_dir().join("Downloads")
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.display().to_string())
}
