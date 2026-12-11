//! HHD hex editor -- frontend binary.
//!
//! All editor logic lives in `hhd_core` (backend). This binary only owns
//! windows, painting and input translation, so the same backend can be
//! driven by a different frontend on Linux (Wayland) later. See
//! `docs/ARCHITECTURE.md`.

// GUI subsystem on Windows: launch without a console window.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod hexview;
mod print;
mod settings;

use app::App;
use std::path::PathBuf;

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
        .with_title("HHD Hex Editor");
    let viewport = if open_maximized {
        viewport.with_maximized(true)
    } else {
        viewport
    };

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "HHD Hex Editor",
        options,
        Box::new(move |_cc| Ok(Box::new(App::new(initial)))),
    )
}
