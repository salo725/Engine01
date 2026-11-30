//! # Engine01 - desktop interface
//!
//! A professional, gaming-first Android emulator UI (eframe/egui):
//! home dashboard, embedded guest screen, keymap editor with per-game
//! templates, APK library, EngineOS image manager, instance manager and a
//! full settings menu (RAM/CPU, network, input, audio, shortcuts).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod config;
mod hoststat;
mod runtime;
mod theme;
mod views;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1240.0, 780.0])
            .with_min_inner_size([900.0, 560.0])
            .with_title("Engine01 - Android Gaming Emulator"),
        ..Default::default()
    };
    eframe::run_native(
        "Engine01",
        options,
        Box::new(|cc| Ok(Box::new(app::EngineApp::new(cc)))),
    )
}
