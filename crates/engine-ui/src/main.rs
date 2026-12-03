//! # Engine01 - desktop interface
//!
//! The window shell: logging, crash reporting, renderer selection and the
//! window icon. The interface itself lives in `app` and `views`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod config;
mod hoststat;
mod icons;
mod png;
mod runtime;
mod shortcuts;
mod theme;
mod views;

use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

/// Append a timestamped line to `~/.engine01/engine01.log` and, when a
/// console is attached, to stderr. Best effort: logging never fails the
/// app. A log that grew past 2 MiB is restarted on startup.
pub fn log_line(msg: &str) {
    let path = config::log_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(f, "{secs} {msg}");
    }
    eprintln!("engine01: {msg}");
}

fn truncate_large_log() {
    let path = config::log_path();
    if std::fs::metadata(&path)
        .map(|m| m.len() > 2 * 1024 * 1024)
        .unwrap_or(false)
    {
        let _ = std::fs::write(&path, b"");
    }
}

/// Show a fatal error to the person at the screen: a message box on
/// Windows (release builds there have no console), stderr elsewhere.
fn show_error(text: &str) {
    log_line(text);
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        extern "system" {
            fn MessageBoxW(
                hwnd: *mut core::ffi::c_void,
                text: *const u16,
                caption: *const u16,
                utype: u32,
            ) -> i32;
        }
        const MB_ICONERROR: u32 = 0x10;
        const MB_SETFOREGROUND: u32 = 0x1_0000;
        let wide = |s: &str| {
            s.encode_utf16()
                .chain(std::iter::once(0))
                .collect::<Vec<u16>>()
        };
        let (text, caption) = (wide(text), wide("Engine01"));
        // SAFETY: both pointers reference NUL-terminated UTF-16 buffers
        // that outlive the call; a null parent window is allowed.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                caption.as_ptr(),
                MB_ICONERROR | MB_SETFOREGROUND,
            );
        }
    }
}

/// Turn a panic into a readable report instead of a silent exit: the
/// message and location go to the log and to the screen.
fn install_panic_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let msg = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".into());
        let location = info
            .location()
            .map(|l| l.to_string())
            .unwrap_or_else(|| "unknown location".into());
        let report = format!(
            "Engine01 stopped unexpectedly.\n\n{msg}\n\nWhere: {location}\n\nThe details were saved to {}",
            config::log_path().display()
        );
        show_error(&report);
        default(info);
    }));
}

/// Renderers to try, best first. Windows gets Direct3D / Vulkan (wgpu)
/// first because no OpenGL driver is needed; everywhere else OpenGL
/// first, which works on any Mesa or X11 machine.
#[cfg(feature = "wgpu")]
fn renderer_order() -> Vec<eframe::Renderer> {
    use eframe::Renderer;
    if cfg!(windows) {
        vec![Renderer::Wgpu, Renderer::Glow]
    } else {
        vec![Renderer::Glow, Renderer::Wgpu]
    }
}

#[cfg(not(feature = "wgpu"))]
fn renderer_order() -> Vec<eframe::Renderer> {
    vec![eframe::Renderer::Glow]
}

/// Errors that mean "this renderer cannot run here" and are worth a
/// retry with the other one. Winit errors (no display server) are not.
fn renderer_failure(e: &eframe::Error) -> bool {
    match e {
        eframe::Error::NoGlutinConfigs(..)
        | eframe::Error::Glutin(_)
        | eframe::Error::OpenGL(_) => true,
        #[cfg(feature = "wgpu")]
        eframe::Error::Wgpu(_) => true,
        _ => false,
    }
}

fn run(renderer: eframe::Renderer) -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([960.0, 600.0])
            .with_title("Engine01")
            .with_app_id("engine01")
            .with_icon(icons::app_icon(64)),
        renderer,
        ..Default::default()
    };
    eframe::run_native(
        "Engine01",
        options,
        Box::new(|cc| Ok(Box::new(app::EngineApp::new(cc)))),
    )
}

fn main() {
    truncate_large_log();
    install_panic_hook();
    log_line(&format!("starting Engine01 {}", theme::VERSION));

    let mut last: Option<eframe::Error> = None;
    for renderer in renderer_order() {
        log_line(&format!("opening the window ({renderer:?})"));
        match run(renderer) {
            Ok(()) => return,
            Err(e) if renderer_failure(&e) => {
                log_line(&format!("{renderer:?} renderer unavailable: {e}"));
                last = Some(e);
            }
            Err(e) => {
                show_error(&format!(
                    "Engine01 could not open a window.\n\n{e}\n\nDetails: {}",
                    config::log_path().display()
                ));
                std::process::exit(1);
            }
        }
    }
    let detail = match last {
        Some(e) => format!("{e}"),
        None => "no graphics renderer was built in".into(),
    };
    show_error(&format!(
        "Engine01 could not open a window: no working graphics renderer was found.\n\n{detail}\n\nUpdate the graphics driver and try again.\nDetails: {}",
        config::log_path().display()
    ));
    std::process::exit(1);
}
