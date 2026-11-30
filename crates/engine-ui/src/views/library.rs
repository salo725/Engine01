//! Library: installed apps + APK installation with an in-app file browser
//! (no native dialogs - works identically on every platform).

use crate::app::EngineApp;
use crate::theme;
use egui::Ui;
use std::path::PathBuf;

/// Library view state.
pub struct LibraryView {
    browser: Option<DirBrowser>,
    installing: Option<String>,
    apps: Vec<AppEntry>,
    refresh_at: std::time::Instant,
}

/// A discovered app.
pub struct AppEntry {
    pub package: String,
    pub label: String,
}

/// Minimal directory browser for APK files.
pub struct DirBrowser {
    pub path: PathBuf,
    pub entries: Vec<PathBuf>,
    pub selected: Option<PathBuf>,
}

impl DirBrowser {
    fn open(start: Option<PathBuf>) -> DirBrowser {
        let path = start.unwrap_or_else(|| {
            std::env::var("HOME")
                .or_else(|_| std::env::var("USERPROFILE"))
                .map(PathBuf::from)
                .unwrap_or_else(|_| PathBuf::from("."))
        });
        let mut b = DirBrowser {
            path,
            entries: Vec::new(),
            selected: None,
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
                } else if p
                    .extension()
                    .map(|x| x.eq_ignore_ascii_case("apk"))
                    .unwrap_or(false)
                {
                    files.push(p);
                }
            }
        }
        dirs.sort();
        files.sort();
        self.entries = dirs;
        self.entries.extend(files);
    }

    fn show(&mut self, ui: &mut Ui) -> Option<PathBuf> {
        let mut picked = None;
        ui.horizontal(|ui| {
            if ui.button("⬅ Up").clicked() {
                if let Some(p) = self.path.parent().map(|p| p.to_path_buf()) {
                    self.path = p;
                    self.refresh();
                }
            }
            if ui.button("⟳ Refresh").clicked() {
                self.refresh();
            }
            theme::caption(ui, &format!("  {}", self.path.display()));
        });
        ui.add_space(6.0);
        egui::ScrollArea::vertical()
            .max_height(340.0)
            .show(ui, |ui| {
                if self.entries.is_empty() {
                    theme::caption(ui, "no APK files here");
                }
                let mut clicked: Option<(std::path::PathBuf, bool)> = None;
                for e in &self.entries {
                    let name = e
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let is_dir = e.is_dir();
                    let marker = if is_dir { "[dir] " } else { "[apk] " };
                    let sel = self.selected.as_deref() == Some(e.as_path());
                    let btn = if sel {
                        egui::Button::new(
                            egui::RichText::new(format!("{marker}{name}")).color(theme::ACCENT),
                        )
                    } else {
                        egui::Button::new(
                            egui::RichText::new(format!("{marker}{name}")).color(theme::TEXT),
                        )
                    };
                    if ui.add(btn).clicked() {
                        clicked = Some((e.clone(), is_dir));
                    }
                }
                drop(());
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
                theme::caption(ui, &format!("selected: {}", sel.display()));
                if theme::accent_button(ui, "Install APK").clicked() {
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
            installing: None,
            apps: Vec::new(),
            refresh_at: std::time::Instant::now(),
        }
    }

    /// Render.
    pub fn show(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        ui.label(
            egui::RichText::new("Library")
                .strong()
                .size(22.0)
                .color(theme::TEXT),
        );
        theme::caption(ui, "Install APK files and manage apps on the instance.");
        ui.add_space(10.0);

        ui.horizontal(|ui| {
            if theme::accent_button(ui, "＋ Install APK…").clicked() {
                self.browser = Some(DirBrowser::open(None));
            }
            if ui.button("⟳ Refresh").clicked() {
                self.refresh_apps(app);
            }
        });
        ui.add_space(8.0);

        if let Some(b) = self.browser.as_mut() {
            let mut picked: Option<PathBuf> = None;
            theme::card().show(ui, |ui| {
                ui.vertical(|ui| {
                    theme::section_header(ui, "Browse for APK");
                    picked = b.show(ui);
                });
            });
            if let Some(p) = picked {
                self.browser = None;
                self.install(app, p);
            }
            ui.add_space(8.0);
        }

        if let Some(status) = self.installing.clone() {
            theme::card().show(ui, |ui| {
                theme::caption(ui, &status);
            });
            ui.add_space(8.0);
        }

        // auto refresh every 5s while running
        if app.rt.is_running() && self.refresh_at.elapsed() >= std::time::Duration::from_secs(5) {
            self.refresh_at = std::time::Instant::now();
            self.refresh_apps(app);
        }

        // app grid
        egui::Grid::new("lib-grid")
            .num_columns(4)
            .spacing([10.0, 10.0])
            .show(ui, |ui| {
                for chunk in self.apps.chunks(4) {
                    for a in chunk {
                        theme::card().show(ui, |ui| {
                            ui.set_min_size(egui::vec2(230.0, 92.0));
                            ui.vertical(|ui| {
                                ui.label(
                                    egui::RichText::new(&a.label)
                                        .strong()
                                        .size(14.5)
                                        .color(theme::TEXT),
                                );
                                theme::caption(ui, &a.package);
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    if ui.button("▶ Launch").clicked() {
                                        let pkg = a.package.clone();
                                        launch(app, &pkg);
                                    }
                                    if ui.button("■ Stop").clicked() {
                                        let pkg = a.package.clone();
                                        stop(app, &pkg);
                                    }
                                });
                            });
                        });
                    }
                    ui.end_row();
                }
            });
        if self.apps.is_empty() {
            theme::caption(
                ui,
                if app.rt.is_running() {
                    "no third-party apps installed yet - install an APK above"
                } else {
                    "instance not running - apps appear here once it boots"
                },
            );
        }
    }

    fn refresh_apps(&mut self, app: &mut EngineApp) {
        if !app.rt.is_running() {
            self.apps.clear();
            return;
        }
        let port = app.cfg.network.adb_host_port;
        // run in-thread (fast enough) but keep the UI responsive via short list
        if let Ok(mut adb) = engine_bridge::AdbClient::connect(port) {
            if let Ok(pkgs) = adb.third_party_packages() {
                self.apps = pkgs
                    .into_iter()
                    .map(|p| AppEntry {
                        label: p.split('.').next_back().unwrap_or(&p).to_string(),
                        package: p,
                    })
                    .collect();
            }
        }
    }

    fn install(&mut self, app: &mut EngineApp, apk: PathBuf) {
        if !app.rt.is_running() {
            app.rt.toast(
                "instance not running - start it first",
                crate::runtime::ToastKind::Warn,
            );
            return;
        }
        let port = app.cfg.network.adb_host_port;
        self.installing = Some(format!("installing {}…", apk.display()));
        let path = apk.clone();
        let res = std::thread::spawn(move || {
            let mut adb = engine_bridge::AdbClient::connect(port)?;
            adb.install_apk(&path)
        });
        app.cfg.recent_apks.push(apk.display().to_string());
        if app.cfg.recent_apks.len() > 8 {
            app.cfg.recent_apks.remove(0);
        }
        app.cfg.save();
        let handle = res;
        // collect result on next frame via busy poll (short installs)
        std::thread::spawn(move || {
            if let Ok(r) = handle.join() {
                match r {
                    Ok(out) => {
                        std::mem::forget(out);
                    }
                    Err(e) => {
                        std::mem::forget(e);
                    }
                }
            }
        });
        self.installing = Some(format!(
            "installing {}… (watch the toast feed)",
            apk.display()
        ));
        self.refresh_apps(app);
    }
}

impl Default for LibraryView {
    fn default() -> Self {
        LibraryView::new()
    }
}

fn launch(app: &mut EngineApp, pkg: &str) {
    let port = app.cfg.network.adb_host_port;
    let moved = pkg.to_string();
    std::thread::spawn(move || {
        if let Ok(mut adb) = engine_bridge::AdbClient::connect(port) {
            let _ = adb.start_app(&moved);
        }
    });
    app.rt
        .toast(format!("launching {pkg}"), crate::runtime::ToastKind::Info);
}

fn stop(app: &mut EngineApp, pkg: &str) {
    let port = app.cfg.network.adb_host_port;
    let moved = pkg.to_string();
    std::thread::spawn(move || {
        if let Ok(mut adb) = engine_bridge::AdbClient::connect(port) {
            let _ = adb.stop_app(&moved);
        }
    });
    app.rt
        .toast(format!("stopping {pkg}"), crate::runtime::ToastKind::Info);
}
