//! Context-menu actions, the delete confirmation dialog, and CSV export.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use eframe::egui::{self, Color32, RichText};
use fast_dir_analyzer::tree::NO_PARENT;
use fast_dir_analyzer::util::{fmt_count, fmt_size};
use fast_dir_analyzer::view::Item;
use fast_dir_analyzer::{export, platform};

use crate::app::App;

#[derive(Clone, Copy)]
pub enum Action {
    OpenInExplorer(Item),
    CopyPath(Item),
    Rescan(u32),
    Delete(Item),
}

pub struct DeleteRequest {
    item: Item,
    path: String,
    size: u64,
    files: u64,
    folders: u64,
    permanent: bool,
    understood: bool,
    job: Option<Receiver<std::io::Result<()>>>,
    error: Option<String>,
}

pub fn context_menu(ui: &mut egui::Ui, item: Item) -> Option<Action> {
    let mut a = None;
    if ui.button("Open in Explorer").clicked() {
        a = Some(Action::OpenInExplorer(item));
    }
    if ui.button("Copy path").clicked() {
        a = Some(Action::CopyPath(item));
    }
    if let Item::Dir(d) = item {
        if ui.button("Scan this folder").clicked() {
            a = Some(Action::Rescan(d));
        }
    }
    ui.separator();
    if ui
        .button(RichText::new("Delete…").color(Color32::from_rgb(230, 90, 80)))
        .clicked()
    {
        a = Some(Action::Delete(item));
    }
    if a.is_some() {
        ui.close();
    }
    a
}

fn path_of(app: &App, item: Item) -> Option<String> {
    let t = app.tree.as_ref()?;
    Some(match item {
        Item::Dir(d) => t.path_of(d),
        Item::File { dir, idx } => t.file_path(dir, idx),
    })
}

pub fn perform(app: &mut App, ctx: &egui::Context, action: Action) {
    match action {
        Action::OpenInExplorer(i) => {
            if let Some(p) = path_of(app, i) {
                platform::open_in_explorer(&PathBuf::from(p));
            }
        }
        Action::CopyPath(i) => {
            if let Some(p) = path_of(app, i) {
                ctx.copy_text(p);
            }
        }
        Action::Rescan(d) => {
            if let Some(p) = path_of(app, Item::Dir(d)) {
                app.scan_path(p);
            }
        }
        Action::Delete(item) => {
            if app.scanning() {
                app.message = Some("Wait for the scan to finish before deleting.".into());
                return;
            }
            let Some(t) = app.tree.as_ref() else { return };
            let req = match item {
                Item::Dir(d) => {
                    if t.dir(d).parent == NO_PARENT {
                        app.message =
                            Some("The scanned root itself cannot be deleted here.".into());
                        return;
                    }
                    let n = t.dir(d);
                    DeleteRequest {
                        item,
                        path: t.path_of(d),
                        size: n.size(app.settings.size_mode),
                        files: n.file_count,
                        folders: n.dir_count + 1,
                        permanent: false,
                        understood: false,
                        job: None,
                        error: None,
                    }
                }
                Item::File { dir, idx } => DeleteRequest {
                    item,
                    path: t.file_path(dir, idx),
                    size: t.file(dir, idx).size(app.settings.size_mode),
                    files: 1,
                    folders: 0,
                    permanent: false,
                    understood: false,
                    job: None,
                    error: None,
                },
            };
            app.pending_delete = Some(req);
        }
    }
}

/// Apply a finished deletion to the tree without rescanning.
fn apply_delete(app: &mut App, item: Item) {
    if let Some(t) = &mut app.tree {
        match item {
            Item::Dir(d) => {
                let parent = t.dir(d).parent;
                t.remove_subtree(d);
                app.selected = Some(Item::Dir(parent));
            }
            Item::File { dir, idx } => {
                t.remove_file(dir, idx);
                app.selected = Some(Item::Dir(dir));
            }
        }
    }
    app.touch();
}

pub fn delete_dialog(app: &mut App, ctx: &egui::Context) {
    let Some(req) = &mut app.pending_delete else {
        return;
    };

    // A deletion in progress: poll it.
    if let Some(rx) = &req.job {
        match rx.try_recv() {
            Ok(Ok(())) => {
                let item = req.item;
                let msg = format!(
                    "{} {} ({})",
                    if req.permanent {
                        "Deleted"
                    } else {
                        "Moved to Recycle Bin:"
                    },
                    req.path,
                    fmt_size(req.size)
                );
                app.pending_delete = None;
                apply_delete(app, item);
                app.message = Some(msg);
                return;
            }
            Ok(Err(e)) => {
                req.error = Some(e.to_string());
                req.job = None;
            }
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(100))
            }
            Err(TryRecvError::Disconnected) => {
                req.error = Some("deletion thread stopped unexpectedly".into());
                req.job = None;
            }
        }
    }

    let mut close = false;
    let mut start = false;
    let busy = req.job.is_some();
    egui::Modal::new(egui::Id::unique("delete-confirm")).show(ctx, |ui| {
        ui.set_width(460.0);
        ui.heading(if req.permanent {
            "Delete permanently?"
        } else {
            "Move to Recycle Bin?"
        });
        ui.add_space(6.0);
        ui.label(RichText::new(&req.path).monospace());
        ui.label(format!(
            "{} · {} files{}",
            fmt_size(req.size),
            fmt_count(req.files),
            if req.folders > 0 {
                format!(" · {} folders", fmt_count(req.folders))
            } else {
                String::new()
            }
        ));
        ui.add_space(6.0);
        ui.add_enabled_ui(!busy, |ui| {
            ui.checkbox(
                &mut req.permanent,
                "Delete permanently (skip the Recycle Bin)",
            );
            if req.permanent {
                ui.checkbox(
                    &mut req.understood,
                    RichText::new("I understand this cannot be undone")
                        .color(Color32::from_rgb(230, 90, 80)),
                );
            }
        });
        if let Some(e) = &req.error {
            ui.colored_label(Color32::from_rgb(230, 90, 80), format!("Failed: {e}"));
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if busy {
                ui.spinner();
                ui.label("Deleting…");
                return;
            }
            let ok = !req.permanent || req.understood;
            let label = if req.permanent {
                "Delete permanently"
            } else {
                "Move to Recycle Bin"
            };
            if ui.add_enabled(ok, egui::Button::new(label)).clicked() {
                start = true;
            }
            if ui.button("Cancel").clicked() {
                close = true;
            }
        });
    });
    if close {
        app.pending_delete = None;
        return;
    }
    if start {
        let (tx, rx) = channel();
        let path = PathBuf::from(&req.path);
        let permanent = req.permanent;
        std::thread::spawn(move || {
            let r = if permanent {
                platform::delete_permanent(&path)
            } else {
                platform::recycle(&path)
            };
            let _ = tx.send(r);
        });
        req.error = None;
        req.job = Some(rx);
    }
}

pub fn export_csv(app: &mut App) {
    let Some(t) = &mut app.tree else { return };
    let Some(file) = rfd::FileDialog::new()
        .set_file_name("folder-sizes.csv")
        .add_filter("CSV", &["csv"])
        .save_file()
    else {
        return;
    };
    let root = match app.selected {
        Some(Item::Dir(d)) => d,
        _ => 0,
    };
    let res = std::fs::File::create(&file).and_then(|mut f| {
        export::write_csv(
            t,
            root,
            app.settings.csv_max_depth,
            app.settings.size_mode,
            &mut f,
        )
    });
    app.message = Some(match res {
        Ok(()) => format!("Exported {}", file.display()),
        Err(e) => format!("Export failed: {e}"),
    });
}
