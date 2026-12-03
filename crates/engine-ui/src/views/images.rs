//! EngineOS image manager: download the gaming-optimized image from the CI
//! release, verify, import local bundles, inspect manifests.

use crate::app::EngineApp;
use crate::theme;
use egui::Ui;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Download progress shared with the worker thread.
#[derive(Default)]
pub struct DownloadState {
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub finished: Mutex<Option<Result<String, String>>>,
    pub extracting: AtomicU32,
}

/// Images view state.
pub struct ImagesView {
    pub state: Arc<DownloadState>,
    pub importing: Option<String>,
}

impl ImagesView {
    /// New view.
    pub fn new() -> ImagesView {
        ImagesView {
            state: Arc::new(DownloadState::default()),
            importing: None,
        }
    }

    pub(crate) fn images_dir() -> PathBuf {
        let home = std::env::var("HOME")
            .or_else(|_| std::env::var("USERPROFILE"))
            .unwrap_or_else(|_| ".".into());
        let d = PathBuf::from(home).join(".engine01").join("images");
        let _ = std::fs::create_dir_all(&d);
        d
    }

    /// Find an EngineOS bundle archive shipped next to the executable
    /// (the distribution layout: `images/<name>.tar.gz` next to the
    /// binary, or a `<name>.tar.gz` directly alongside it). Returns the
    /// first match, sorted by name - the distribution ships exactly one.
    pub(crate) fn find_bundle_archive() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let exe_dir = exe.parent()?;
        let mut candidates: Vec<PathBuf> = Vec::new();
        for sub in ["images", "."] {
            // a missing subdirectory simply contributes no candidates
            // (a dev build has no images/ dir next to target/debug)
            if let Ok(rd) = std::fs::read_dir(exe_dir.join(sub)) {
                let mut found: Vec<PathBuf> = rd
                    .filter_map(|e| e.ok())
                    .map(|e| e.path())
                    .filter(|p| {
                        p.file_name()
                            .map(|n| n.to_string_lossy().ends_with(".tar.gz"))
                            .unwrap_or(false)
                    })
                    .collect();
                found.sort();
                candidates.extend(found);
            }
        }
        candidates.into_iter().next()
    }

    /// Render.
    pub fn show(&mut self, ui: &mut Ui, app: &mut EngineApp) {
        ui.label(
            egui::RichText::new("EngineOS Images")
                .strong()
                .size(22.0)
                .color(theme::TEXT),
        );
        theme::caption(
            ui,
            "A 100% free pre-built Android base, debloated for gaming by the CI pipeline.",
        );
        ui.add_space(10.0);

        // ---- catalog ---------------------------------------------------------
        for src in engine_image::download::catalog() {
            theme::card().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new(&src.name)
                                .strong()
                                .size(15.5)
                                .color(theme::TEXT),
                        );
                        theme::caption(ui, &format!("version {} - free download", src.version));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let busy = self.state.total.load(Ordering::Relaxed) > 0
                            && self.state.finished.lock().unwrap().is_none();
                        let btn = egui::Button::new(
                            egui::RichText::new("⬇ Download & Import").color(egui::Color32::BLACK),
                        )
                        .fill(theme::ACCENT);
                        let clicked = ui.add_enabled(!busy, btn).clicked();
                        if clicked {
                            self.start_download(src.clone());
                        }
                    });
                });
                // progress bar
                let done = self.state.done.load(Ordering::Relaxed);
                let total = self.state.total.load(Ordering::Relaxed);
                if total > 0 {
                    let frac = done as f32 / total as f32;
                    ui.add(egui::ProgressBar::new(frac).show_percentage());
                    theme::caption(
                        ui,
                        &format!(
                            "{:.1} of {:.1} MiB",
                            done as f32 / 1_048_576.0,
                            total as f32 / 1_048_576.0
                        ),
                    );
                }
                if self.state.extracting.load(Ordering::Relaxed) == 1 {
                    ui.add(egui::ProgressBar::new(0.5).text("verifying & extracting…"));
                }
                if let Ok(guard) = self.state.finished.try_lock() {
                    if let Some(res) = guard.as_ref() {
                        match res {
                            Ok(msg) => {
                                ui.label(egui::RichText::new(format!("OK {msg}")).color(theme::OK));
                            }
                            Err(e) => {
                                ui.label(
                                    egui::RichText::new(format!("FAILED {e}")).color(theme::DANGER),
                                );
                            }
                        }
                    }
                }
            });
            ui.add_space(10.0);
        }

        // ---- import local bundle ----------------------------------------------
        ui.horizontal(|ui| {
            if theme::ghost_button(ui, "⬆ Import local bundle (.tar.gz)…").clicked() {
                let start = dirs_download();
                match tiny_file_picker(&start, "tar.gz") {
                    Some(p) => self.importing = Some(p.display().to_string()),
                    None => self.importing = Some(String::new()),
                }
            }
        });
        if let Some(p) = self.importing.clone() {
            if !p.is_empty() {
                let path = PathBuf::from(&p);
                match engine_image::bundle::extract_bundle(&path, &Self::images_dir()) {
                    Ok(dir) => {
                        app.cfg.ensure_instance(dir.display().to_string());
                        app.cfg.save();
                        app.rt.toast(
                            format!("imported {}", dir.display()),
                            crate::runtime::ToastKind::Ok,
                        );
                        self.importing = None;
                    }
                    Err(e) => {
                        app.rt.toast(
                            format!("import failed: {e}"),
                            crate::runtime::ToastKind::Error,
                        );
                        self.importing = None;
                    }
                }
            }
        }
        ui.add_space(6.0);

        // ---- installed bundles -------------------------------------------------
        theme::section_header(ui, "Installed Bundles");
        egui::Grid::new("images-grid")
            .num_columns(2)
            .spacing([10.0, 10.0])
            .show(ui, |ui| {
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
                    theme::caption(ui, "none yet - download the EngineOS Gaming image above");
                }
                for dir in entries {
                    theme::card().show(ui, |ui| {
                        ui.set_min_size(egui::vec2(300.0, 100.0));
                        ui.vertical(|ui| {
                            let m = engine_image::EngineImageManifest::load(&dir);
                            let (name, version) = match &m {
                                Ok(m) => (m.name.clone(), m.version.clone()),
                                Err(_) => (dir.display().to_string(), "?".into()),
                            };
                            ui.label(
                                egui::RichText::new(name)
                                    .strong()
                                    .size(15.0)
                                    .color(theme::TEXT),
                            );
                            theme::caption(ui, &version);
                            if let Ok(m) = &m {
                                if m.debloat.size_before_mib > 0.0 {
                                    theme::caption(
                                        ui,
                                        &format!(
                                            "debloat: {:.0} → {:.0} MiB, {} apps removed",
                                            m.debloat.size_before_mib,
                                            m.debloat.size_after_mib,
                                            m.debloat.removed.len()
                                        ),
                                    );
                                }
                            }
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                if theme::ghost_button(ui, "Set Active").clicked() {
                                    app.cfg.ensure_instance(dir.display().to_string());
                                    // point the default instance at this image
                                    if let Some(i) = app.cfg.instances.first_mut() {
                                        i.image_dir = dir.display().to_string();
                                    }
                                    app.cfg.save();
                                    app.rt
                                        .toast("active image set", crate::runtime::ToastKind::Ok);
                                }
                                if ui.button("Verify").clicked() {
                                    match engine_image::EngineImage::open(&dir) {
                                        Ok(img) => match img.verify(&mut |_, _| {}) {
                                            Ok(()) => app.rt.toast(
                                                "integrity verified",
                                                crate::runtime::ToastKind::Ok,
                                            ),
                                            Err(e) => app.rt.toast(
                                                format!("verify failed: {e}"),
                                                crate::runtime::ToastKind::Error,
                                            ),
                                        },
                                        Err(e) => app.rt.toast(
                                            format!("open failed: {e}"),
                                            crate::runtime::ToastKind::Error,
                                        ),
                                    }
                                }
                                if theme::danger_button(ui, "Delete").clicked() {
                                    let _ = std::fs::remove_dir_all(&dir);
                                    app.rt
                                        .toast("bundle deleted", crate::runtime::ToastKind::Info);
                                }
                            });
                        });
                    });
                    ui.end_row();
                }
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
            let p = &state;
            let res = engine_image::download::download(&src, &dir, &mut |done, total| {
                p.done.store(done, Ordering::Relaxed);
                p.total.store(total, Ordering::Relaxed);
            });
            let out = match res {
                Ok(dl) => {
                    p.extracting.store(1, Ordering::Relaxed);
                    match engine_image::bundle::extract_bundle(&dl.path, &dir) {
                        Ok(bundle_dir) => {
                            if let Err(e) = engine_image::bundle::verify_sums(&bundle_dir) {
                                Err(e)
                            } else {
                                Ok(format!("image imported: {}", bundle_dir.display()))
                            }
                        }
                        Err(e) => Err(format!("extract failed: {e}")),
                    }
                }
                Err(e) => Err(e),
            };
            p.extracting.store(0, Ordering::Relaxed);
            *p.finished.lock().unwrap() = Some(out);
        });
    }
}

impl Default for ImagesView {
    fn default() -> Self {
        ImagesView::new()
    }
}

fn dirs_download() -> PathBuf {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".into());
    PathBuf::from(home).join("Downloads")
}

/// CLI-style fallback picker: scans a start dir for files; returns the
/// first pickable candidate (the in-app browser below covers interactive
/// choice; kept tiny on purpose).
fn tiny_file_picker(start: &PathBuf, ext: &str) -> Option<PathBuf> {
    std::fs::read_dir(start).ok()?.flatten().find_map(|e| {
        let p = e.path();
        p.extension()
            .map(|x| x.eq_ignore_ascii_case(ext))
            .unwrap_or(false)
            .then_some(p)
    })
}
