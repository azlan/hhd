//! HHD hex editor -- frontend binary.
//!
//! All editor logic lives in `hhd_core` (backend). This binary only owns
//! windows, painting and input translation; the same code runs on
//! Windows and on Linux (Wayland/X11 via winit). See
//! `docs/ARCHITECTURE.md`.

// GUI subsystem on Windows: launch without a console window.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod hexview;
mod print;
mod settings;

use app::App;
use std::path::PathBuf;

/// Window/taskbar icon from the embedded PNG (the Explorer file icon
/// comes from the PE resource instead; without this egui shows its
/// default logo in the title bar).
fn load_window_icon() -> Option<egui::IconData> {
    let img = image::load_from_memory(include_bytes!("../hhd-icon.png")).ok()?;
    let img = img.to_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}

fn main() -> eframe::Result<()> {
    let initial: Vec<PathBuf> = std::env::args()
        .skip(1)
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .collect();

    // Options > General "open maximized" (default off: at 200% scaling a
    // maximized surface is the full monitor in physical pixels).
    let open_maximized = settings::load_settings(&settings::settings_path()).open_maximized;

    let viewport = egui::ViewportBuilder::default()
        // Fixed logical size (not maximized by default): at 200% display
        // scaling a maximized surface is the full monitor in physical
        // pixels and egui/winit surface sizing is easier to reason about
        // with an explicit logical size that fits common screens.
        .with_inner_size([1100.0, 650.0])
        .with_min_inner_size([700.0, 440.0])
        // Wayland app_id: matches hhd.desktop / the hicolor icon name
        // so compositors show the right icon and taskbar entry.
        .with_app_id("hhd")
        .with_title("HHD Hex Editor");
    let viewport = if open_maximized {
        viewport.with_maximized(true)
    } else {
        viewport
    };
    let viewport = match load_window_icon() {
        Some(icon) => viewport.with_icon(std::sync::Arc::new(icon)),
        None => viewport,
    };

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "HHD Hex Editor",
        options,
        Box::new(move |cc| {
            // Symbol-font fallback (e.g. U+FFFD in dialogs) on top of
            // the default definitions; the custom-font option reapplies
            // it together with the user font (ensure_custom_font).
            let mut defs = egui::FontDefinitions::default();
            app::install_symbol_fallback(&mut defs);
            cc.egui_ctx.set_fonts(defs);
            Ok(Box::new(App::new(initial)))
        }),
    )
}
