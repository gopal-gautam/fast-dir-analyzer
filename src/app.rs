use std::time::{Duration, Instant};

use eframe::egui::{self, RichText};
use fast_dir_analyzer::platform::{self, Drive};
use fast_dir_analyzer::scan::{self, Engine, ScanEvent, ScanHandle};
use fast_dir_analyzer::settings::Settings;
use fast_dir_analyzer::tree::{SizeMode, Tree};
use fast_dir_analyzer::util::{fmt_count, fmt_size};
use fast_dir_analyzer::view::{self, FxHashSet, Item, Row};

use crate::ui;

/// Time the UI thread may spend applying scan events per frame.
const DRAIN_BUDGET: Duration = Duration::from_millis(12);
/// While scanning, rebuild the visible rows at most this often.
const LIVE_ROWS_EVERY: Duration = Duration::from_millis(200);

pub struct ScanRun {
    pub handle: ScanHandle,
    pub started: Instant,
    pub progress: Option<(u64, u64)>,
}

pub struct Finished {
    pub engine: Engine,
    pub elapsed: Duration,
    pub note: String,
}

pub struct App {
    pub settings: Settings,
    pub path: String,
    pub tree: Option<Tree>,
    pub run: Option<ScanRun>,
    pub finished: Option<Finished>,
    pub errors: Vec<(String, u32)>,
    pub expanded: FxHashSet<u32>,
    pub selected: Option<Item>,
    pub rows: Vec<Row>,
    rows_key: Option<(u64, u64, SizeMode, bool)>,
    expand_gen: u64,
    last_rows: Instant,
    pub show_settings: bool,
    pub show_errors: bool,
    pub excluded_text: String,
    pub drives: Vec<Drive>,
    pub elevated: bool,
    pub message: Option<String>,
    pub side: ui::side::SideState,
    pub pending_delete: Option<ui::actions::DeleteRequest>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let settings: Settings = cc
            .storage
            .and_then(|s| eframe::get_value(s, "settings"))
            .unwrap_or_default();
        let path = if settings.last_path.is_empty() {
            std::env::var("SystemDrive")
                .map(|d| d + "\\")
                .unwrap_or_else(|_| "/".into())
        } else {
            settings.last_path.clone()
        };
        let app = App {
            excluded_text: settings.excluded.join("\n"),
            settings,
            path,
            tree: None,
            run: None,
            finished: None,
            errors: Vec::new(),
            expanded: FxHashSet::default(),
            selected: None,
            rows: Vec::new(),
            rows_key: None,
            expand_gen: 0,
            last_rows: Instant::now(),
            show_settings: false,
            show_errors: false,
            drives: platform::drives(),
            elevated: platform::is_elevated(),
            message: None,
            side: Default::default(),
            pending_delete: None,
        };
        app.apply_theme(&cc.egui_ctx);
        app
    }

    pub fn apply_theme(&self, ctx: &egui::Context) {
        ctx.set_theme(if self.settings.dark_mode {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
    }

    pub fn scanning(&self) -> bool {
        self.run.is_some()
    }

    fn normalized_path(&self) -> String {
        let mut p = self.path.trim().trim_matches('"').to_string();
        if p.len() == 2 && p.ends_with(':') {
            p.push('\\');
        }
        p
    }

    pub fn start_scan(&mut self) {
        self.stop_scan();
        let path = self.normalized_path();
        if path.is_empty() {
            return;
        }
        self.path = path.clone();
        self.settings.last_path = path.clone();
        let opts = self.settings.scan_options(&path);
        self.tree = Some(Tree::new(&path, !opts.low_memory));
        self.reset_view();
        self.errors.clear();
        self.finished = None;
        self.message = None;
        self.run = Some(ScanRun {
            handle: scan::start(opts),
            started: Instant::now(),
            progress: None,
        });
    }

    /// Rescan only `dir` of the current tree as a new root.
    pub fn scan_path(&mut self, path: String) {
        self.path = path;
        self.start_scan();
    }

    pub fn stop_scan(&mut self) {
        if let Some(run) = self.run.take() {
            run.handle
                .cancel
                .store(true, std::sync::atomic::Ordering::Relaxed);
            let elapsed = run.started.elapsed();
            self.finished = Some(Finished {
                engine: Engine::Walk,
                elapsed,
                note: "stopped".into(),
            });
        }
    }

    fn reset_view(&mut self) {
        self.expanded.clear();
        self.expanded.insert(0);
        self.selected = Some(Item::Dir(0));
        self.rows_key = None;
        self.side.invalidate();
    }

    pub fn toggle(&mut self, dir: u32) {
        if !self.expanded.remove(&dir) {
            self.expanded.insert(dir);
        }
        self.expand_gen += 1;
    }

    pub fn expand_to(&mut self, dir: u32) {
        let Some(t) = &self.tree else { return };
        let mut cur = t.dir(dir).parent;
        while cur != fast_dir_analyzer::tree::NO_PARENT {
            self.expanded.insert(cur);
            cur = t.dir(cur).parent;
        }
        self.expand_gen += 1;
    }

    /// Mark rows stale (after deletes etc.).
    pub fn touch(&mut self) {
        self.rows_key = None;
        self.side.invalidate();
    }

    fn drain(&mut self) {
        let Some(run) = &self.run else { return };
        let rx = run.handle.rx.clone();
        let t0 = Instant::now();
        while t0.elapsed() < DRAIN_BUDGET {
            let ev = match rx.try_recv() {
                Ok(ev) => ev,
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    self.run = None;
                    break;
                }
            };
            match ev {
                ScanEvent::Batch(b) => {
                    if let Some(t) = &mut self.tree {
                        t.insert(b);
                    }
                }
                ScanEvent::Error { path, code } => self.errors.push((path, code)),
                ScanEvent::Progress { done, total } => {
                    if let Some(r) = &mut self.run {
                        r.progress = Some((done, total));
                    }
                }
                ScanEvent::Bulk(t) => {
                    self.tree = Some(*t);
                    self.reset_view();
                }
                ScanEvent::Done {
                    elapsed,
                    engine,
                    note,
                } => {
                    self.finished = Some(Finished {
                        engine,
                        elapsed,
                        note,
                    });
                    self.run = None;
                    self.rows_key = None;
                    self.side.invalidate();
                    break;
                }
            }
        }
    }

    fn refresh_rows(&mut self) {
        let Some(t) = &mut self.tree else {
            self.rows.clear();
            return;
        };
        let key = (
            t.version(),
            self.expand_gen,
            self.settings.size_mode,
            self.settings.show_files,
        );
        if self.rows_key == Some(key) {
            return;
        }
        if self.run.is_some()
            && self.rows_key.is_some()
            && self.last_rows.elapsed() < LIVE_ROWS_EVERY
        {
            return;
        }
        self.rows = view::flatten(
            t,
            &self.expanded,
            self.settings.size_mode,
            self.settings.show_files,
        );
        self.rows_key = Some(key);
        self.last_rows = Instant::now();
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            let drives = self.drives.clone();
            for d in &drives {
                let label = if d.total > 0 {
                    format!("{}  {} free", d.root.trim_end_matches('\\'), fmt_size(d.free))
                } else {
                    d.root.clone()
                };
                let b = ui.button(label).on_hover_text(format!(
                    "{}: {} used of {}",
                    d.root,
                    fmt_size(d.total.saturating_sub(d.free)),
                    fmt_size(d.total)
                ));
                if b.clicked() {
                    self.scan_path(d.root.clone());
                }
            }
            ui.separator();
            let edit = ui.add(
                egui::TextEdit::singleline(&mut self.path)
                    .desired_width(320.0)
                    .hint_text("Folder or drive to analyze"),
            );
            if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                self.start_scan();
            }
            if ui.button("Browse…").clicked() {
                if let Some(p) = rfd::FileDialog::new().pick_folder() {
                    self.scan_path(p.to_string_lossy().into_owned());
                }
            }
            if self.scanning() {
                if ui.button("Stop").clicked() {
                    self.stop_scan();
                }
            } else if ui.button(RichText::new("Scan").strong()).clicked() {
                self.start_scan();
            }
            ui.separator();
            ui.toggle_value(&mut self.show_settings, "Settings");
            let err_label = format!("Errors ({})", self.errors.len());
            ui.add_enabled_ui(!self.errors.is_empty(), |ui| {
                ui.toggle_value(&mut self.show_errors, err_label);
            });
            if !self.elevated && cfg!(windows) {
                let b = ui
                    .button("Restart as admin")
                    .on_hover_text("Run elevated to read the NTFS Master File Table directly — much faster for whole drives.");
                if b.clicked() {
                    if platform::relaunch_as_admin() {
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    } else {
                        self.message = Some("Elevation was cancelled.".into());
                    }
                }
            }
        });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if let Some(t) = &self.tree {
                let r = t.dir(0);
                let size = r.size(self.settings.size_mode);
                if let Some(run) = &self.run {
                    ui.spinner();
                    let secs = run.started.elapsed().as_secs_f64();
                    if let Some((done, total)) = run.progress {
                        let f = done as f32 / total.max(1) as f32;
                        ui.add(
                            egui::ProgressBar::new(f)
                                .desired_width(220.0)
                                .text(format!("Reading MFT {}%", (f * 100.0) as u32)),
                        );
                    } else {
                        ui.label(format!(
                            "{} folders · {} files · {} · {:.1} s · {} items/s",
                            fmt_count(r.dir_count),
                            fmt_count(r.file_count),
                            fmt_size(size),
                            secs,
                            fmt_count(
                                ((r.file_count + r.dir_count) as f64 / secs.max(0.001)) as u64
                            )
                        ));
                    }
                } else if let Some(f) = &self.finished {
                    ui.label(RichText::new(f.engine.label()).strong());
                    ui.label(format!(
                        "{} folders · {} files · {} · {:.2} s",
                        fmt_count(r.dir_count),
                        fmt_count(r.file_count),
                        fmt_size(size),
                        f.elapsed.as_secs_f64()
                    ));
                    if !f.note.is_empty() {
                        ui.label(RichText::new(format!("({})", f.note)).weak());
                    }
                }
            } else {
                ui.label("Pick a drive or folder, then press Scan.");
            }
            if let Some(m) = &self.message {
                ui.separator();
                ui.label(RichText::new(m).color(ui.visuals().warn_fg_color));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.tree.is_some() && !self.scanning() && ui.button("Export CSV…").clicked() {
                    ui::actions::export_csv(self);
                }
                if self.elevated {
                    ui.label(RichText::new("Administrator").weak());
                }
            });
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.drain();
        self.refresh_rows();
        if self.scanning() {
            ctx.request_repaint();
        }

        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(4.0);
            self.top_bar(ui);
            ui.add_space(2.0);
        });
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.add_space(2.0);
            self.status_bar(ui);
            ui.add_space(2.0);
        });
        let side_on =
            self.settings.show_treemap || self.settings.show_types || self.settings.show_largest;
        if self.tree.is_some() && side_on {
            egui::Panel::right("side")
                .resizable(true)
                .default_size(420.0)
                .min_size(260.0)
                .show(ui, |ui| ui::side::show(self, ui));
        }
        egui::CentralPanel::default().show(ui, |ui| ui::tree_view::show(self, ui));

        ui::settings_panel::show(self, &ctx);
        ui::errors_panel::show(self, &ctx);
        ui::actions::delete_dialog(self, &ctx);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, "settings", &self.settings);
    }
}
