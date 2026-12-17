//! Engine selection and the shared parallel work-stealing directory walker.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use crossbeam_deque::{Injector, Stealer, Worker};

use super::{
    DirBatch, Engine, EngineChoice, FileRec, ScanEvent, ScanOptions, SubDir, dflag, fattr,
};
use crate::tree::NO_PARENT;

/// A subdirectory as reported by a lister.
#[derive(Clone, Debug, Default)]
pub struct RawDir {
    pub name: Vec<u16>,
    pub modified: u32,
    /// `fattr` bits (HIDDEN, SYSTEM, REPARSE, ...).
    pub attrs: u8,
}

/// One directory's contents as reported by a lister.
#[derive(Clone, Debug, Default)]
pub struct Listing {
    pub dirs: Vec<RawDir>,
    pub files: Vec<FileRec>,
}

/// Lists one directory (full, possibly `\\?\`-prefixed path).
pub type Lister<'a> = &'a (dyn Fn(&Path) -> io::Result<Listing> + Sync);

/// Windows: absolute, `\\?\`-prefixed path so `MAX_PATH` does not apply. Elsewhere: unchanged.
pub fn long_path(p: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let s = p.to_string_lossy();
        if s.starts_with(r"\\?\") {
            return p.to_path_buf();
        }
        let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
        let s = abs.to_string_lossy().replace('/', "\\");
        if let Some(rest) = s.strip_prefix(r"\\") {
            PathBuf::from(format!(r"\\?\UNC\{rest}"))
        } else {
            PathBuf::from(format!(r"\\?\{s}"))
        }
    }
    #[cfg(not(windows))]
    {
        p.to_path_buf()
    }
}

/// Inverse of [`long_path`] for display.
pub fn short_path(p: &Path) -> String {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s.into_owned()
    }
}

fn os_code(e: &io::Error) -> u32 {
    e.raw_os_error().map(|c| c as u32).unwrap_or(0)
}

/// Thread entry point: pick an engine, run it, always finish with `Done`.
pub fn run(opts: ScanOptions, tx: Sender<ScanEvent>, cancel: std::sync::Arc<AtomicBool>) {
    let t0 = Instant::now();
    let (engine, note) = choose(&opts);
    let engine = match engine {
        #[cfg(windows)]
        Engine::Mft => match super::mft::scan(&opts, &tx, &cancel) {
            Ok(()) => Engine::Mft,
            Err(why) => {
                walk_native(&opts, &tx, &cancel);
                let _ = tx.send(ScanEvent::Done {
                    elapsed: t0.elapsed(),
                    engine: Engine::Walk,
                    note: format!("MFT unavailable ({why}); used native walk"),
                });
                return;
            }
        },
        Engine::Walk => {
            walk_native(&opts, &tx, &cancel);
            Engine::Walk
        }
        _ => {
            walk(&opts, &tx, &cancel, &super::walk_std::list);
            Engine::WalkStd
        }
    };
    let _ = tx.send(ScanEvent::Done {
        elapsed: t0.elapsed(),
        engine,
        note,
    });
}

fn walk_native(opts: &ScanOptions, tx: &Sender<ScanEvent>, cancel: &AtomicBool) {
    #[cfg(windows)]
    {
        let lister = super::walk_win::NativeLister::new(opts.dedup_hardlinks);
        walk(opts, tx, cancel, &|p: &Path| lister.list(p));
    }
    #[cfg(not(windows))]
    walk(opts, tx, cancel, &super::walk_std::list);
}

/// Decide which engine to run and why.
fn choose(opts: &ScanOptions) -> (Engine, String) {
    let native = if cfg!(windows) {
        Engine::Walk
    } else {
        Engine::WalkStd
    };
    match opts.engine {
        EngineChoice::Portable => (Engine::WalkStd, String::new()),
        EngineChoice::Walk => (native, String::new()),
        EngineChoice::Auto | EngineChoice::Mft => {
            #[cfg(windows)]
            {
                match super::mft::eligibility(opts) {
                    Ok(_) => (Engine::Mft, String::new()),
                    Err(why) => (native, why),
                }
            }
            #[cfg(not(windows))]
            {
                (native, String::new())
            }
        }
    }
}

struct Job {
    id: u32,
    parent: u32,
    path: PathBuf,
    /// Reparse points crossed on the way here (links are followed at most once).
    hops: u8,
}

struct Shared<'a> {
    opts: &'a ScanOptions,
    tx: &'a Sender<ScanEvent>,
    cancel: &'a AtomicBool,
    list: Lister<'a>,
    injector: Injector<Job>,
    stealers: Vec<Stealer<Job>>,
    next_id: AtomicU32,
    /// Jobs queued or running; workers exit when it reaches 0.
    pending: AtomicUsize,
    excluded: Vec<String>,
}

/// Parallel walk of `opts.root` using `list` for each directory.
pub fn walk(opts: &ScanOptions, tx: &Sender<ScanEvent>, cancel: &AtomicBool, list: Lister<'_>) {
    let n = opts.thread_count();
    let workers: Vec<Worker<Job>> = (0..n).map(|_| Worker::new_lifo()).collect();
    let shared = Shared {
        opts,
        tx,
        cancel,
        list,
        injector: Injector::new(),
        stealers: workers.iter().map(|w| w.stealer()).collect(),
        next_id: AtomicU32::new(1),
        pending: AtomicUsize::new(1),
        excluded: opts.excluded.iter().map(|s| s.to_lowercase()).collect(),
    };
    shared.injector.push(Job {
        id: 0,
        parent: NO_PARENT,
        path: long_path(&opts.root),
        hops: 0,
    });
    std::thread::scope(|s| {
        for w in workers {
            let sh = &shared;
            s.spawn(move || worker_loop(sh, w));
        }
    });
}

fn find_job(sh: &Shared, local: &Worker<Job>) -> Option<Job> {
    local.pop().or_else(|| {
        std::iter::repeat_with(|| {
            sh.injector
                .steal_batch_and_pop(local)
                .or_else(|| sh.stealers.iter().map(|s| s.steal()).collect())
        })
        .find(|s| !s.is_retry())
        .and_then(|s| s.success())
    })
}

fn worker_loop(sh: &Shared, local: Worker<Job>) {
    let mut idle = 0u32;
    loop {
        match find_job(sh, &local) {
            Some(job) => {
                idle = 0;
                if !sh.cancel.load(Ordering::Relaxed) {
                    process(sh, &local, job);
                }
                sh.pending.fetch_sub(1, Ordering::AcqRel);
            }
            None => {
                if sh.pending.load(Ordering::Acquire) == 0 {
                    return;
                }
                idle += 1;
                if idle < 32 {
                    std::hint::spin_loop();
                } else if idle < 64 {
                    std::thread::yield_now();
                } else {
                    std::thread::sleep(Duration::from_micros(200));
                }
            }
        }
    }
}

fn is_excluded(sh: &Shared, name: &[u16]) -> bool {
    !sh.excluded.is_empty() && {
        let n = String::from_utf16_lossy(name).to_lowercase();
        sh.excluded.contains(&n)
    }
}

fn process(sh: &Shared, local: &Worker<Job>, job: Job) {
    let listing = match (sh.list)(&job.path) {
        Ok(l) => l,
        Err(e) => {
            let _ = sh.tx.send(ScanEvent::Error {
                path: short_path(&job.path),
                code: os_code(&e),
            });
            let b = DirBatch {
                id: job.id,
                parent: job.parent,
                flags: dflag::ERROR,
                ..Default::default()
            };
            if sh.tx.send(ScanEvent::Batch(b)).is_err() {
                sh.cancel.store(true, Ordering::Relaxed);
            }
            return;
        }
    };
    let skip_mask = if sh.opts.include_hidden {
        0
    } else {
        fattr::HIDDEN | fattr::SYSTEM
    };
    let mut files = listing.files;
    if skip_mask != 0 {
        files.retain(|f| f.attrs & skip_mask == 0);
    }
    let mut subdirs = Vec::with_capacity(listing.dirs.len());
    let mut jobs = Vec::new();
    for d in listing.dirs {
        if d.attrs & skip_mask != 0 {
            continue;
        }
        let id = sh.next_id.fetch_add(1, Ordering::Relaxed);
        let reparse = d.attrs & fattr::REPARSE != 0;
        let mut flags = 0;
        if reparse {
            flags |= dflag::REPARSE;
        }
        if d.attrs & fattr::HIDDEN != 0 {
            flags |= dflag::HIDDEN;
        }
        let excluded = is_excluded(sh, &d.name);
        if excluded {
            flags |= dflag::EXCLUDED;
        }
        let follow = !reparse || (sh.opts.follow_links && job.hops == 0);
        if !excluded && follow {
            let mut path = job.path.clone();
            path.push(String::from_utf16_lossy(&d.name));
            jobs.push(Job {
                id,
                parent: job.id,
                path,
                hops: job.hops + reparse as u8,
            });
        } else {
            // Never listed: mark as scanned-empty so the UI does not show it as pending.
            flags |= dflag::SCANNED;
        }
        subdirs.push(SubDir {
            id,
            name: d.name,
            modified: d.modified,
            flags,
        });
    }
    let batch = DirBatch {
        id: job.id,
        parent: job.parent,
        name: Vec::new(),
        subdirs,
        files,
        flags: 0,
    };
    if sh.tx.send(ScanEvent::Batch(batch)).is_err() {
        sh.cancel.store(true, Ordering::Relaxed);
        return;
    }
    sh.pending.fetch_add(jobs.len(), Ordering::AcqRel);
    for j in jobs {
        local.push(j);
    }
}
