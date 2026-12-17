//! The size-sorted, virtualized folder tree table.

use eframe::egui::{self, Align, Color32, Layout, RichText, Sense, Stroke, Ui, pos2, vec2};
use egui_extras::{Column, TableBuilder};
use fast_dir_analyzer::tree::{NO_PARENT, dflag};
use fast_dir_analyzer::util::{fmt_count, fmt_date, fmt_size};
use fast_dir_analyzer::view::Item;

use crate::app::App;
use crate::ui::actions;

const ROW_H: f32 = 20.0;
const INDENT: f32 = 16.0;

/// Paint an expand/collapse triangle; returns true when clicked.
fn triangle(ui: &mut Ui, open: bool, enabled: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::click());
    if enabled {
        let c = rect.center();
        let color = if resp.hovered() {
            ui.visuals().strong_text_color()
        } else {
            ui.visuals().text_color()
        };
        let pts = if open {
            vec![
                pos2(c.x - 4.0, c.y - 2.0),
                pos2(c.x + 4.0, c.y - 2.0),
                pos2(c.x, c.y + 3.0),
            ]
        } else {
            vec![
                pos2(c.x - 2.0, c.y - 4.0),
                pos2(c.x + 3.0, c.y),
                pos2(c.x - 2.0, c.y + 4.0),
            ]
        };
        ui.painter()
            .add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
    }
    enabled && resp.clicked()
}

/// Horizontal share-of-parent bar with a percentage label.
fn share_bar(ui: &mut Ui, frac: f32) {
    let w = ui.available_width().max(20.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, 14.0), Sense::hover());
    let bar_w = (rect.width() - 44.0).max(10.0);
    let bg = egui::Rect::from_min_size(rect.min, vec2(bar_w, rect.height()));
    let p = ui.painter();
    p.rect_filled(bg, 2.0, ui.visuals().extreme_bg_color);
    let fill =
        egui::Rect::from_min_size(rect.min, vec2(bar_w * frac.clamp(0.0, 1.0), rect.height()));
    let hue = Color32::from_rgb(70, 130, 220);
    p.rect_filled(fill, 2.0, hue);
    p.text(
        pos2(bg.max.x + 4.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        format!("{:.1}%", frac * 100.0),
        egui::FontId::proportional(12.0),
        ui.visuals().text_color(),
    );
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let Some(tree) = app.tree.as_ref() else {
        ui.centered_and_justified(|ui| {
            ui.label(
                RichText::new("Pick a drive above, or type a folder path and press Scan.")
                    .size(16.0),
            );
        });
        return;
    };
    let mode = app.settings.size_mode;
    let mut toggle = None;
    let mut select = None;
    let mut action = None;

    TableBuilder::new(ui)
        .striped(true)
        .resizable(true)
        .sense(Sense::click())
        .cell_layout(Layout::left_to_right(Align::Center))
        .column(Column::remainder().at_least(220.0).clip(true))
        .column(Column::initial(90.0).at_least(60.0))
        .column(Column::initial(150.0).at_least(80.0))
        .column(Column::initial(85.0).at_least(50.0))
        .column(Column::initial(70.0).at_least(50.0))
        .column(Column::initial(90.0).at_least(60.0))
        .header(22.0, |mut h| {
            for t in [
                "Name",
                "Size",
                "% of parent",
                "Files",
                "Folders",
                "Modified",
            ] {
                h.col(|ui| {
                    ui.strong(t);
                });
            }
        })
        .body(|body| {
            body.rows(ROW_H, app.rows.len(), |mut row| {
                let r = app.rows[row.index()];
                row.set_selected(app.selected == Some(r.item));
                match r.item {
                    Item::Dir(d) => {
                        let n = tree.dir(d);
                        let size = n.size(mode);
                        let parent = if n.parent == NO_PARENT {
                            size
                        } else {
                            tree.size(n.parent, mode)
                        };
                        row.col(|ui| {
                            ui.add_space(r.depth as f32 * INDENT);
                            if triangle(ui, app.expanded.contains(&d), r.expandable) {
                                toggle = Some(d);
                            }
                            let mut name = tree.dir_name(d);
                            if n.flags & dflag::REPARSE != 0 {
                                name.push_str("  (link)");
                            }
                            if n.flags & dflag::EXCLUDED != 0 {
                                name.push_str("  (excluded)");
                            }
                            let mut text = RichText::new(name);
                            if n.flags & dflag::SCANNED == 0 {
                                text = text.weak().italics();
                            } else {
                                text = text.strong();
                            }
                            if n.flags & dflag::ERROR != 0 {
                                text = text.color(ui.visuals().warn_fg_color);
                            }
                            ui.label(text);
                        });
                        row.col(|ui| {
                            ui.label(fmt_size(size));
                        });
                        row.col(|ui| {
                            share_bar(
                                ui,
                                if parent == 0 {
                                    0.0
                                } else {
                                    size as f32 / parent as f32
                                },
                            )
                        });
                        row.col(|ui| {
                            ui.label(fmt_count(n.file_count));
                        });
                        row.col(|ui| {
                            ui.label(fmt_count(n.dir_count));
                        });
                        row.col(|ui| {
                            ui.label(fmt_date(n.modified));
                        });
                    }
                    Item::File { dir, idx } => {
                        let f = tree.file(dir, idx);
                        let size = f.size(mode);
                        let parent = tree.size(dir, mode);
                        row.col(|ui| {
                            ui.add_space(r.depth as f32 * INDENT + 14.0);
                            ui.label(tree.name(f.name));
                        });
                        row.col(|ui| {
                            ui.label(fmt_size(size));
                        });
                        row.col(|ui| {
                            share_bar(
                                ui,
                                if parent == 0 {
                                    0.0
                                } else {
                                    size as f32 / parent as f32
                                },
                            )
                        });
                        row.col(|_| {});
                        row.col(|_| {});
                        row.col(|ui| {
                            ui.label(fmt_date(f.modified));
                        });
                    }
                }
                let resp = row.response();
                if resp.clicked() || resp.secondary_clicked() {
                    select = Some(r.item);
                }
                if resp.double_clicked() {
                    if let Item::Dir(d) = r.item {
                        toggle = Some(d);
                    }
                }
                resp.context_menu(|ui| {
                    if let Some(a) = actions::context_menu(ui, r.item) {
                        action = Some(a);
                    }
                });
            });
        });

    if let Some(s) = select {
        app.selected = Some(s);
        app.side.focus = None;
    }
    if let Some(d) = toggle {
        app.toggle(d);
    }
    if let Some(a) = action {
        let ctx = ui.ctx().clone();
        actions::perform(app, &ctx, a);
    }
}
