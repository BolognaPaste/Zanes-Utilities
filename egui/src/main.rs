//! Zane's Utilities, native window. See `lib.rs` for the logic behind the tools.
// No console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod pages;
mod player;
mod theme;

use eframe::egui;

fn main() -> eframe::Result {
    if std::env::args().nth(1).as_deref() == Some("--driver-install") {
        if zanes_utilities::drivers::helper(&std::env::args().skip(2).collect::<Vec<_>>()).is_err() {
            std::process::exit(1)
        }
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("--fmhy-popup") {
        return pages::fmhy::popup::run();
    }
    if std::env::args().nth(1).as_deref() == Some("--web-player") {
        return player::run();
    }
    let options = app::Options::from_args(std::env::args().skip(1));
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Zane's Utilities")
        .with_inner_size([1200.0, 800.0])
        .with_min_inner_size([940.0, 600.0]);
    if options.hd_preview() {
        viewport = viewport.with_inner_size([1920., 1080.]).with_decorations(false);
    }
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")) {
        viewport = viewport.with_icon(icon);
    }
    let native = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native(
        "Zane's Utilities",
        native,
        Box::new(move |cc| {
            theme::install(&cc.egui_ctx);
            let app = app::App::new(options, &cc.egui_ctx).inspect_err(|e| {
                rfd::MessageDialog::new()
                    .set_title("Cannot open Zane’s Utilities")
                    .set_level(rfd::MessageLevel::Error)
                    .set_description(format!("Could not open the encrypted profile. {e}\n\nClose other copies of the app and retry."))
                    .show();
            })?;
            Ok(Box::new(app))
        }),
    )
}
