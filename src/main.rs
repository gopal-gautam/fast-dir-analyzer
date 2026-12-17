#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use mimalloc::MiMalloc;

#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

mod app;
mod scan;
mod tree;
mod util;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([720.0, 420.0])
            .with_title("Fast Dir Analyzer"),
        ..Default::default()
    };
    eframe::run_native(
        "Fast Dir Analyzer",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
    )
}
