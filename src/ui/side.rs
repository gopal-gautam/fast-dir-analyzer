//! Right-hand panel: treemap, file types, largest files — computed on demand for the
//! selected folder and cached until the selection, size mode or tree changes.

use eframe::egui::{
    self, Color32, CornerRadius, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};
use fast_dir_analyzer::analysis::{self, TypeStat};
use fast_dir_analyzer::tree::{NO_PARENT, SizeMode, Tree};
use fast_dir_analyzer::treemap::{self, Node, R};
use fast_dir_analyzer::util::{fmt_count, fmt_size};
use fast_dir_analyzer::view::Item;

use crate::app::App;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Treemap,
    Types,
    Largest,
}

/// (folder, tree version, size mode) a cached result was computed for.
type Key = (u32, u64, SizeMode);
/// (width, height, depth, show files) of a cached treemap layout.
type Geo = (u32, u32, u32, bool);
type LargestCache = (Key, usize, Vec<(u32, u32)>);
type TreemapCache = (Key, Geo, Vec<Node>);

#[derive(Default)]
pub struct SideState {
    pub tab: Tab,
    /// Folder the panel shows; `None` follows the tree selection.
    pub focus: Option<u32>,
    types: Option<(Key, Vec<TypeStat>)>,
    largest: Option<LargestCache>,
    treemap: Option<TreemapCache>,
}

impl SideState {
    pub fn invalidate(&mut self) {
        self.focus = None;
        self.types = None;
        self.largest = None;
        self.treemap = None;
    }
}

/// Stable pleasant color for an extension or name.
fn color_for(key: &str, dir: bool) -> Color32 {
    let mut h: u32 = 2166136261;
    for b in key.bytes() {
        h = (h ^ b as u32).wrapping_mul(16777619);
    }
    let hue = (h % 360) as f32 / 360.0;
    let (s, v) = if dir { (0.25, 0.45) } else { (0.55, 0.80) };
    egui::ecolor::Hsva::new(hue, s, v, 1.0).into()
}

fn focus_dir(app: &App) -> u32 {
    if let Some(f) = app.side.focus {
        return f;
    }
    match app.selected {
        Some(Item::Dir(d)) => d,
        Some(Item::File { dir, .. }) => dir,
        None => 0,
    }
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let s = &app.settings;
    let tabs: Vec<(Tab, &str)> = [
        (Tab::Treemap, "Treemap", s.show_treemap),
        (Tab::Types, "File types", s.show_types),
        (Tab::Largest, "Largest files", s.show_largest),
    ]
    .into_iter()
    .filter(|t| t.2)
    .map(|t| (t.0, t.1))
    .collect();
    if tabs.is_empty() {
        return;
    }
    if !tabs.iter().any(|t| t.0 == app.side.tab) {
        app.side.tab = tabs[0].0;
    }
    ui.horizontal(|ui| {
        for (t, label) in &tabs {
            ui.selectable_value(&mut app.side.tab, *t, *label);
        }
    });
    ui.separator();

    if app.scanning() {
        ui.add_space(20.0);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new("Available when the scan finishes.").weak());
        });
        return;
    }
    let Some(tree) = app.tree.as_ref() else {
        return;
    };
    let dir = focus_dir(app);
    let mode = app.settings.size_mode;
    ui.horizontal(|ui| {
        if tree.dir(dir).parent != NO_PARENT && ui.small_button("Up").clicked() {
            app.side.focus = Some(tree.dir(dir).parent);
        }
        ui.label(RichText::new(tree.path_of(dir)).strong());
        ui.label(fmt_size(tree.size(dir, mode)));
    });
    let key = (dir, tree.version(), mode);
    match app.side.tab {
        Tab::Types => types_tab(app, ui, key),
        Tab::Largest => largest_tab(app, ui, key),
        Tab::Treemap => treemap_tab(app, ui, key),
    }
}

fn need_files(app: &App, ui: &mut Ui) -> bool {
    if app.tree.as_ref().is_some_and(|t| !t.keeps_files()) {
        ui.label(RichText::new("Not available in low-memory mode (Settings, Scanning).").weak());
        return false;
    }
    true
}

fn types_tab(app: &mut App, ui: &mut Ui, key: Key) {
    if !need_files(app, ui) {
        return;
    }
    let tree = app.tree.as_ref().unwrap();
    if app.side.types.as_ref().is_none_or(|c| c.0 != key) {
        app.side.types = Some((key, analysis::type_breakdown(tree, key.0, key.2)));
    }
    let stats = &app.side.types.as_ref().unwrap().1;
    let total: u64 = stats.iter().map(|s| s.bytes).sum::<u64>().max(1);
    egui::ScrollArea::vertical().auto_shrink(false).show_rows(
        ui,
        20.0,
        stats.len(),
        |ui, range| {
            for st in &stats[range] {
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
                    ui.painter()
                        .rect_filled(rect, 2.0, color_for(&st.ext, false));
                    let name = if st.ext.is_empty() {
                        "(no extension)".to_string()
                    } else {
                        format!(".{}", st.ext)
                    };
                    ui.add_sized([110.0, 18.0], egui::Label::new(name).truncate());
                    ui.add_sized([80.0, 18.0], egui::Label::new(fmt_size(st.bytes)));
                    ui.add_sized(
                        [60.0, 18.0],
                        egui::Label::new(format!("{:.1}%", st.bytes as f64 * 100.0 / total as f64)),
                    );
                    ui.label(RichText::new(format!("{} files", fmt_count(st.count))).weak());
                });
            }
        },
    );
}

fn largest_tab(app: &mut App, ui: &mut Ui, key: Key) {
    if !need_files(app, ui) {
        return;
    }
    let n = app.settings.largest_n;
    let tree = app.tree.as_ref().unwrap();
    if app
        .side
        .largest
        .as_ref()
        .is_none_or(|c| c.0 != key || c.1 != n)
    {
        app.side.largest = Some((key, n, analysis::largest_files(tree, key.0, n, key.2)));
    }
    let list = &app.side.largest.as_ref().unwrap().2;
    let mut pick = None;
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show_rows(ui, 20.0, list.len(), |ui, range| {
            for &(d, i) in &list[range] {
                let f = tree.file(d, i);
                ui.horizontal(|ui| {
                    ui.add_sized([80.0, 18.0], egui::Label::new(fmt_size(f.size(key.2))));
                    let r = ui
                        .add(
                            egui::Label::new(tree.name(f.name))
                                .sense(Sense::click())
                                .truncate(),
                        )
                        .on_hover_text(tree.file_path(d, i));
                    if r.clicked() {
                        pick = Some((d, i));
                    }
                });
            }
        });
    if let Some((d, i)) = pick {
        reveal(app, Item::File { dir: d, idx: i });
    }
}

/// Select an item in the tree, expanding its ancestors so it is visible.
fn reveal(app: &mut App, item: Item) {
    let dir = match item {
        Item::Dir(d) => d,
        Item::File { dir, .. } => {
            app.expanded.insert(dir);
            dir
        }
    };
    app.expand_to(dir);
    app.selected = Some(item);
}

fn item_label(t: &Tree, item: Item, mode: SizeMode) -> (String, u64) {
    match item {
        Item::Dir(d) => (t.dir_name(d), t.size(d, mode)),
        Item::File { dir, idx } => {
            let f = t.file(dir, idx);
            (t.name(f.name), f.size(mode))
        }
    }
}

fn treemap_tab(app: &mut App, ui: &mut Ui, key: Key) {
    let (rect, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click());
    let depth = app.settings.treemap_depth;
    let files = app.settings.show_files && app.tree.as_ref().is_some_and(|t| t.keeps_files());
    let geo = (rect.width() as u32, rect.height() as u32, depth, files);
    let tree = app.tree.as_ref().unwrap();
    if app
        .side
        .treemap
        .as_ref()
        .is_none_or(|c| c.0 != key || c.1 != geo)
    {
        let b = R {
            x: 0.0,
            y: 0.0,
            w: rect.width(),
            h: rect.height(),
        };
        app.side.treemap = Some((
            key,
            geo,
            treemap::layout(tree, key.0, b, depth, key.2, files),
        ));
    }
    let nodes = &app.side.treemap.as_ref().unwrap().2;
    let painter = ui.painter_at(rect);
    let off = rect.min.to_vec2();
    let to_rect = |r: &R| egui::Rect::from_min_size(pos2(r.x, r.y) + off, vec2(r.w, r.h));
    let text_color = Color32::from_gray(240);
    for n in nodes {
        let r = to_rect(&n.rect);
        let (name, _) = item_label(tree, n.item, key.2);
        let is_dir = matches!(n.item, Item::Dir(_));
        let fill = if is_dir {
            color_for(&name, true)
        } else {
            let ext = fast_dir_analyzer::util::ext_of(&name.encode_utf16().collect::<Vec<_>>());
            color_for(&ext, false)
        };
        painter.rect(
            r,
            CornerRadius::same(2),
            fill,
            Stroke::new(1.0, Color32::from_black_alpha(140)),
            StrokeKind::Inside,
        );
        if r.width() > 40.0 && r.height() > 14.0 {
            painter.with_clip_rect(r.shrink(2.0)).text(
                r.min + vec2(3.0, 1.0),
                egui::Align2::LEFT_TOP,
                &name,
                egui::FontId::proportional(11.0),
                text_color,
            );
        }
    }
    // Deepest node under the pointer (drawn last = deepest).
    let hit = resp.hover_pos().and_then(|p| {
        nodes
            .iter()
            .rev()
            .find(|n| to_rect(&n.rect).contains(p))
            .copied()
    });
    let empty = nodes.is_empty();
    let mut clicked = None;
    if let Some(n) = hit {
        let r = to_rect(&n.rect);
        painter.rect_stroke(
            r,
            CornerRadius::same(2),
            Stroke::new(2.0, Color32::WHITE),
            StrokeKind::Inside,
        );
        let (name, size) = item_label(tree, n.item, key.2);
        let resp = resp
            .clone()
            .on_hover_text(format!("{name}\n{}", fmt_size(size)));
        if resp.double_clicked() {
            clicked = Some((n.item, true));
        } else if resp.clicked() {
            clicked = Some((n.item, false));
        }
    }
    match clicked {
        Some((item @ Item::Dir(d), true)) => {
            reveal(app, item);
            app.side.focus = Some(d);
        }
        Some((item, false)) => {
            // Select in the tree but keep this treemap in place.
            reveal(app, item);
            app.side.focus = Some(key.0);
        }
        _ => {}
    }
    if empty {
        ui.label(RichText::new("Nothing to show — empty folder.").weak());
    }
}
