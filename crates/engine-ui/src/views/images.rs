//! The EngineOS system image: download the ready-made image, import a
//! bundle from this computer, verify and remove installed images. It is
//! a page of the settings menu.

use crate::app::EngineApp;
use crate::runtime::ToastKind;
use crate::theme::{self, Icon};
use crate::views::library::DirBrowser;
use egui::Ui;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

/// Download progress shared with the worker thread.
#[derive(Default)]
pub struct DownloadState {
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub finished: Mutex<Option<Result<String, String>>>,
    pub extracting: AtomicU32,
}

/// The system image page.
pub struct ImagesView {
    state: Arc<DownloadState>,
    browser: Option<DirBrowser>,
    import: Option<ImportJob>,
    verify: Option<(PathBuf, Receiver<Result<(), String>>)>,
}

/// A bundle being unpacked in the background.
struct ImportJob {
    path: PathBuf,
    result: Receiver<Result<PathBuf, String>>,
}

impl ImagesView {
    /// New page.
    pub fn new() -> ImagesView {
        ImagesView {
            state: Arc::new(DownloadState::default()),
            browser: None,
            import: None,
            verify: None,
        }
    }

    /// Where imported images live (`~/.engine01/images`).
    pub(crate) fn images_dir() -> PathBuf {
        let dir = crate::config::app_dir().join("images");
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    /// A bundle archive shipped next to the executable (the
    /// distribution layout: `images/<name>.tar.gz` beside the binary, or
    /// a `<name>.tar.gz` alongside it). Returns the first match by name;
    /// the distribution ships exactly one.
    pub(crate) fn find_bundle_archive() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let exe_dir = exe.parent()?;
        let mut candidates: Vec<PathBuf> = Vec::new();
        for sub in ["images", "."] {
            if let Ok(rd) = std::fs::read_dir(exe_dir.join(sub)) {
                let mut found: Vec<PathBuf> = rd
                    .filter_map(|e| e.ok())
                    .map(|e| e.path())
                    .filter(|p| {
                        p.file_name()
                            .map(|n| {
                                n.to_string_lossy()
                                    .to_ascii_lowercase()
                                    .ends_with(".tar.gz")
                            })
                            .unwrap_or(false)
                    })
                    .collect();
                found.sort();
                candidates.extend(found);
            }
        }
        candidates.into_iter().next()
    }

    /// Render the page.
    pub fn show(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        let width = ui.available_width();

        // background jobs that finished
        if let Some(job) = &self.import {
            match job.result.try_recv() {
                Ok(Ok(dir)) => {
                    self.import = None;
                    self.adopt(app, dir, "System image imported");
                }
                Ok(Err(e)) => {
                    self.import = None;
                    app.rt.toast(
                        format!("The system image could not be imported: {e}"),
                        ToastKind::Error,
                    );
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.import = None,
            }
        }
        if let Some((_, rx)) = &self.verify {
            match rx.try_recv() {
                Ok(Ok(())) => {
                    self.verify = None;
                    app.rt.toast(
                        "Integrity verified: every file matches its checksum",
                        ToastKind::Ok,
                    );
                }
                Ok(Err(e)) => {
                    self.verify = None;
                    app.rt
                        .toast(format!("Verification failed: {e}"), ToastKind::Error);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.verify = None,
            }
        }
        let mut finished = None;
        if let Ok(mut guard) = self.state.finished.try_lock() {
            finished = guard.take();
        }
        if let Some(res) = finished {
            match res {
                Ok(dir) => self.adopt(app, PathBuf::from(dir), "System image downloaded"),
                Err(e) => app
                    .rt
                    .toast(format!("The download failed: {e}"), ToastKind::Error),
            }
        }

        // ready-made image
        let busy_download = self.state.total.load(Ordering::Relaxed) > 0
            || self.state.extracting.load(Ordering::Relaxed) == 1;
        theme::card().show(ui, |ui| {
            ui.set_min_width((width - 28.0).max(0.0));
            theme::section_header(ui, "Ready-made system image");
            theme::hint(ui, "Android 9 with the additions the emulator needs, prepared as a single download. One import is enough; the emulator starts it from then on.");
            ui.add_space(6.0);
            for src in engine_image::download::catalog() {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new(&src.name).size(14.5).strong().color(theme::TEXT));
                        theme::caption(ui, &format!("Version {}", src.version));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add_enabled(!busy_download, egui::Button::new("Download and import")).clicked() {
                            self.start_download(src.clone());
                        }
                    });
                });
            }
            let done = self.state.done.load(Ordering::Relaxed);
            let total = self.state.total.load(Ordering::Relaxed);
            if total > 0 {
                let frac = done as f32 / total as f32;
                ui.add_space(6.0);
                theme::gauge(ui, "Download", frac, theme::ACCENT);
                theme::caption(ui, &format!("{:.0} of {:.0} MiB", done as f32 / 1_048_576.0, total as f32 / 1_048_576.0));
            }
            if self.state.extracting.load(Ordering::Relaxed) == 1 {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    theme::spinner(ui, 16.0);
                    theme::caption(ui, "Checking and unpacking the image...");
                });
            }
        });
        ui.add_space(10.0);

        // import from this computer
        let mut cancel = false;
        theme::card().show(ui, |ui| {
            ui.set_min_width((width - 28.0).max(0.0));
            theme::section_header(ui, "Import from this computer");
            theme::hint(
                ui,
                "An EngineOS bundle (a .tar.gz file) downloaded or copied here.",
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if theme::accent_icon_button(ui, Icon::Folder, "Choose a file").clicked() {
                    self.browser = Some(DirBrowser::open(
                        Some(home_dir().join("Downloads")),
                        "tar.gz",
                    ));
                }
                if self.browser.is_some() && theme::ghost_button(ui, "Cancel").clicked() {
                    cancel = true;
                }
            });
            if let Some(b) = self.browser.as_mut() {
                ui.add_space(6.0);
                if let Some(p) = b.show(ui) {
                    self.begin_import(p);
                }
            }
            if let Some(job) = &self.import {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    theme::spinner(ui, 16.0);
                    ui.label(
                        egui::RichText::new(format!("Unpacking {}...", job.path.display()))
                            .size(13.0)
                            .color(theme::TEXT),
                    );
                });
            }
        });
        if cancel {
            self.browser = None;
        }
        ui.add_space(10.0);

        // installed images
        theme::card().show(ui, |ui| {
            ui.set_min_width((width - 28.0).max(0.0));
            theme::section_header(ui, "Installed images");
            let mut entries: Vec<PathBuf> = std::fs::read_dir(Self::images_dir())
                .map(|rd| {
                    rd.flatten()
                        .map(|e| e.path())
                        .filter(|p| p.is_dir() && p.join("image.json").exists())
                        .collect()
                })
                .unwrap_or_default();
            entries.sort();
            if entries.is_empty() {
                theme::hint(ui, "No image installed yet.");
            }
            for dir in entries {
                let m = engine_image::EngineImageManifest::load(&dir);
                let (name, version) = match &m {
                    Ok(m) => (m.name.clone(), m.version.clone()),
                    Err(_) => (dir.display().to_string(), "unreadable".into()),
                };
                let in_use = app.cfg.instances.iter().any(|i| Path::new(&i.image_dir) == dir);
                let running_use = in_use && app.rt.is_running();
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new(name.as_str()).size(14.0).strong().color(theme::TEXT));
                        theme::caption(ui, &format!("Version {version}  ·  {}", dir.display()));
                        if let Ok(m) = &m {
                            if m.debloat.size_before_mib > 0.0 {
                                theme::caption(
                                    ui,
                                    &format!(
                                        "Slimmed from {:.0} to {:.0} MiB; {} preinstalled apps removed",
                                        m.debloat.size_before_mib,
                                        m.debloat.size_after_mib,
                                        m.debloat.removed.len()
                                    ),
                                );
                            }
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let active = app.cfg.active_instance().map(|i| Path::new(&i.image_dir) == dir).unwrap_or(false);
                        if active {
                            theme::pill(ui, "In use", theme::OK);
                        } else if ui.add(egui::Button::new("Use this image")).clicked() {
                            if let Some(i) = app.cfg.active_instance() {
                                let id = i.id.clone();
                                if let Some(i) = app.cfg.instances.iter_mut().find(|i| i.id == id) {
                                    i.image_dir = dir.display().to_string();
                                    app.cfg.save();
                                    app.rt.toast(format!("{name} is the system image of the active device now"), ToastKind::Ok);
                                }
                            }
                        }
                        let verifying = self.verify.as_ref().is_some_and(|(p, _)| p == &dir);
                        if verifying {
                            theme::spinner(ui, 16.0);
                        } else if theme::icon_button(ui, Icon::Check, 28.0, false, true, "Check every file against its checksum") {
                            let (tx, rx) = std::sync::mpsc::channel();
                            let d = dir.clone();
                            std::thread::spawn(move || {
                                let r = engine_image::EngineImage::open(&d)
                                    .map_err(|e| e.to_string())
                                    .and_then(|img| img.verify(&mut |_, _| {}).map_err(|e| e.to_string()));
                                let _ = tx.send(r);
                            });
                            self.verify = Some((dir.clone(), rx));
                        }
                        if theme::icon_button(ui, Icon::Trash, 28.0, false, !running_use, if running_use { "Stop the device before removing its image" } else { "Remove" }) {
                            let _ = std::fs::remove_dir_all(&dir);
                            app.cfg.instances.retain(|i| Path::new(&i.image_dir) != dir);
                            if app.cfg.last_instance.as_ref().is_some_and(|id| !app.cfg.instances.iter().any(|i| &i.id == id)) {
                                app.cfg.last_instance = app.cfg.instances.first().map(|i| i.id.clone());
                            }
                            app.cfg.save();
                            app.rt.toast(format!("{name} removed"), ToastKind::Info);
                        }
                    });
                });
            }
        });
    }

    fn begin_import(&mut self, path: PathBuf) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.import = Some(ImportJob { path, result: rx });
        self.browser = None;
        let path = self
            .import
            .as_ref()
            .map(|j| j.path.clone())
            .unwrap_or_default();
        std::thread::spawn(move || {
            let r = engine_image::bundle::extract_bundle(&path, &Self::images_dir())
                .and_then(|dir| engine_image::bundle::verify_sums(&dir).map(|_| dir));
            let _ = tx.send(r);
        });
    }

    fn start_download(&mut self, src: engine_image::BundleSource) {
        let state = self.state.clone();
        state.total.store(0, Ordering::Relaxed);
        state.done.store(0, Ordering::Relaxed);
        state.extracting.store(0, Ordering::Relaxed);
        *state.finished.lock().unwrap() = None;
        let dir = Self::images_dir();
        std::thread::spawn(move || {
            let res = engine_image::download::download(&src, &dir, &mut |done, total| {
                state.done.store(done, Ordering::Relaxed);
                state.total.store(total, Ordering::Relaxed);
            });
            let out = match res {
                Ok(dl) => {
                    state.extracting.store(1, Ordering::Relaxed);
                    match engine_image::bundle::extract_bundle(&dl.path, &dir) {
                        Ok(bundle_dir) => engine_image::bundle::verify_sums(&bundle_dir)
                            .map_err(|e| e.to_string())
                            .map(|_| bundle_dir.display().to_string()),
                        Err(e) => Err(format!("Unpacking failed: {e}")),
                    }
                }
                Err(e) => Err(e),
            };
            state.extracting.store(0, Ordering::Relaxed);
            *state.finished.lock().unwrap() = Some(out);
        });
    }

    /// A new image arrived: create the default device for it and boot it
    /// when nothing else runs.
    fn adopt(&mut self, app: &mut EngineApp, dir: PathBuf, what: &str) {
        app.cfg.ensure_instance(dir.display().to_string());
        app.cfg.save();
        app.rt
            .toast(format!("{what}: {}", dir.display()), ToastKind::Ok);
        if app.cfg.general.auto_start && !app.rt.is_running() {
            if let Some(inst) = app.cfg.instances.first().cloned() {
                app.start_instance(inst);
                app.settings_open = false;
            }
        }
    }
}

impl Default for ImagesView {
    fn default() -> Self {
        ImagesView::new()
    }
}

fn home_dir() -> PathBuf {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
}
