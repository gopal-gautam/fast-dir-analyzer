//! Window listing folders that could not be read.

use eframe::egui;

use crate::app::App;

fn describe(code: u32) -> &'static str {
    match code {
        2 | 3 => "not found",
        5 => "access denied",
        32 => "in use",
        206 => "path too long",
        1920 => "cannot be accessed",
        _ => "error",
    }
}

pub fn show(app: &mut App, ctx: &egui::Context) {
    if !app.show_errors {
        return;
    }
    let mut open = true;
    egui::Window::new(format!("Unreadable folders ({})", app.errors.len()))
        .open(&mut open)
        .default_size([560.0, 320.0])
        .show(ctx, |ui| {
            ui.label("These folders were skipped. Their sizes are not included in the totals.");
            ui.separator();
            egui::ScrollArea::vertical().auto_shrink(false).show_rows(
                ui,
                18.0,
                app.errors.len(),
                |ui, range| {
                    for (path, code) in &app.errors[range] {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(describe(*code)).weak());
                            ui.label(path);
                        });
                    }
                },
            );
        });
    app.show_errors = open;
}
