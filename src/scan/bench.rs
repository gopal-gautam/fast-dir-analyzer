//! Headless timing used by `--bench` (and by tests to check counts).

use std::fmt;
use std::fs;
use std::path::Path;
use std::time::Instant;

use super::{EngineChoice, ScanEvent, ScanOptions, start};
use crate::tree::Tree;
use crate::util::{fmt_count, fmt_size};

#[derive(Debug, Clone, Default)]
pub struct BenchResult {
    pub engine: String,
    pub secs: f64,
    pub dirs: u64,
    pub files: u64,
    pub logical: u64,
    pub alloc: u64,
    pub errors: u64,
    pub note: String,
}

impl fmt::Display for BenchResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:<14} {:>8.3} s  {:>12} dirs  {:>12} files  {:>11} logical  {:>11} on disk  {} errors  {:>10} files/s{}",
            self.engine,
            self.secs,
            fmt_count(self.dirs),
            fmt_count(self.files),
            fmt_size(self.logical),
            fmt_size(self.alloc),
            self.errors,
            fmt_count(((self.files + self.dirs) as f64 / self.secs.max(1e-9)) as u64),
            if self.note.is_empty() {
                String::new()
            } else {
                format!("  ({})", self.note)
            }
        )
    }
}

/// Full scan into a `Tree`, exactly as the UI does, and report totals.
pub fn bench(
    root: &Path,
    engine: EngineChoice,
    threads: usize,
    dedup_hardlinks: bool,
) -> BenchResult {
    let t0 = Instant::now();
    let opts = ScanOptions {
        root: root.to_path_buf(),
        engine,
        threads,
        dedup_hardlinks,
        ..Default::default()
    };
    let h = start(opts);
    let mut tree = Tree::new(&root.to_string_lossy(), true);
    let mut errors = 0;
    while let Ok(ev) = h.rx.recv() {
        match ev {
            ScanEvent::Batch(b) => tree.insert(b),
            ScanEvent::Bulk(t) => tree = *t,
            ScanEvent::Error { .. } => errors += 1,
            ScanEvent::Progress { .. } => {}
            ScanEvent::Done { engine, note, .. } => {
                let r = tree.dir(0);
                return BenchResult {
                    engine: engine.label().into(),
                    secs: t0.elapsed().as_secs_f64(),
                    dirs: r.dir_count,
                    files: r.file_count,
                    logical: r.total_logical,
                    alloc: r.total_alloc,
                    errors,
                    note,
                };
            }
        }
    }
    BenchResult {
        note: "scan thread vanished".into(),
        ..Default::default()
    }
}

/// What a naive tool does: single-threaded `read_dir` + `symlink_metadata` per entry.
pub fn bench_baseline(root: &Path) -> BenchResult {
    fn rec(p: &Path, r: &mut BenchResult) {
        let Ok(rd) = fs::read_dir(p) else {
            r.errors += 1;
            return;
        };
        for e in rd.flatten() {
            let path = e.path();
            let Ok(md) = fs::symlink_metadata(&path) else {
                continue;
            };
            if md.is_dir() {
                r.dirs += 1;
                rec(&path, r);
            } else if md.file_type().is_symlink() {
                r.dirs += 1;
            } else {
                r.files += 1;
                r.logical += md.len();
            }
        }
    }
    let t0 = Instant::now();
    let mut r = BenchResult {
        engine: "baseline".into(),
        ..Default::default()
    };
    rec(root, &mut r);
    r.secs = t0.elapsed().as_secs_f64();
    r
}
