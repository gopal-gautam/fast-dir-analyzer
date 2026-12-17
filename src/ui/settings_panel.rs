//! Settings window.

use eframe::egui::{self, RichText};
use fast_dir_analyzer::settings::{EngineChoice, SizeMode};

use crate::app::App;

pub fn show(app: &mut App, ctx: &egui::Context) {
    if !app.show_settings {
        return;
    }
    let mut open = true;
    let mut theme_changed = false;
    let mut view_changed = false;
    egui::Window::new("Settings").open(&mut open).resizable(false).collapsible(false).show(ctx, |ui| {
        let s = &mut app.settings;
        ui.heading("Display");
        ui.horizontal(|ui| {
            ui.label("Size shown:");
            view_changed |= ui
                .radio_value(&mut s.size_mode, SizeMode::Alloc, "On disk")
                .on_hover_text("Space actually used on the drive (allocation size)")
                .changed();
            view_changed |= ui
                .radio_value(&mut s.size_mode, SizeMode::Logical, "File size")
                .on_hover_text("Length of the files, as Explorer's \"Size\"")
                .changed();
        });
        view_changed |= ui.checkbox(&mut s.show_files, "Show files in the tree").changed();
        theme_changed |= ui.checkbox(&mut s.dark_mode, "Dark theme").changed();

        ui.separator();
        ui.heading("Side panels");
        ui.checkbox(&mut s.show_treemap, "Treemap");
        ui.horizontal(|ui| {
            ui.add_space(20.0);
            ui.label("Depth");
            ui.add(egui::DragValue::new(&mut s.treemap_depth).range(1..=8));
        });
        ui.checkbox(&mut s.show_types, "File types");
        ui.checkbox(&mut s.show_largest, "Largest files");
        ui.horizontal(|ui| {
            ui.add_space(20.0);
            ui.label("Show top");
            ui.add(egui::DragValue::new(&mut s.largest_n).range(10..=10_000));
        });

        ui.separator();
        ui.heading("Scanning");
        ui.label(RichText::new("Applies to the next scan.").weak());
        ui.horizontal(|ui| {
            ui.label("Engine:");
            egui::ComboBox::from_id_salt("engine")
                .selected_text(match s.engine {
                    EngineChoice::Auto => "Automatic",
                    EngineChoice::Walk => "Native folder walk",
                    EngineChoice::Mft => "NTFS MFT",
                    EngineChoice::Portable => "Portable walk",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut s.engine, EngineChoice::Auto, "Automatic")
                        .on_hover_text("MFT for whole NTFS drives when running as administrator, otherwise the native walk");
                    ui.selectable_value(&mut s.engine, EngineChoice::Walk, "Native folder walk");
                    ui.selectable_value(&mut s.engine, EngineChoice::Mft, "NTFS MFT")
                        .on_hover_text("Needs administrator; falls back to the native walk if unavailable");
                    ui.selectable_value(&mut s.engine, EngineChoice::Portable, "Portable walk");
                });
        });
        ui.checkbox(&mut s.mft_for_subfolders, "Use the MFT for subfolders too")
            .on_hover_text("Reads the whole drive's MFT even for a small folder; fast for big folders");
        ui.horizontal(|ui| {
            ui.label("Worker threads (0 = auto):");
            ui.add(egui::DragValue::new(&mut s.threads).range(0..=128));
        });
        ui.checkbox(&mut s.include_hidden, "Include hidden and system files");
        ui.checkbox(&mut s.follow_links, "Follow junctions and symbolic links (one level)");
        ui.checkbox(&mut s.dedup_hardlinks, "Count hard-linked files once")
            .on_hover_text("Slightly slower; avoids counting the same file under several names");
        ui.checkbox(&mut s.low_memory, "Low memory (folders only)")
            .on_hover_text("Keeps only folder totals: no files in the tree, no largest files, no type breakdown");
        ui.label("Skip folders named (one per line):");
        if ui
            .add(egui::TextEdit::multiline(&mut app.excluded_text).desired_rows(3).desired_width(300.0))
            .changed()
        {
            app.settings.excluded = app.excluded_text.lines().map(str::to_string).collect();
        }

        ui.separator();
        ui.heading("Export");
        ui.horizontal(|ui| {
            ui.label("CSV folder depth (0 = all):");
            ui.add(egui::DragValue::new(&mut app.settings.csv_max_depth).range(0..=64));
        });
    });
    app.show_settings = open;
    if theme_changed {
        app.apply_theme(ctx);
    }
    if view_changed {
        app.touch();
    }
}
