//! End-to-end walker tests against real temporary directory trees.

use std::fs;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use fast_dir_analyzer::scan::{self, EngineChoice, ScanEvent, ScanOptions, dflag};
use fast_dir_analyzer::tree::Tree;

struct Outcome {
    tree: Tree,
    errors: Vec<(String, u32)>,
    engine: scan::Engine,
    note: String,
}

fn opts(root: &Path, engine: EngineChoice) -> ScanOptions {
    ScanOptions {
        root: root.to_path_buf(),
        engine,
        ..ScanOptions::default()
    }
}

fn run(o: ScanOptions) -> Outcome {
    let keep = !o.low_memory;
    let root = o.root.to_string_lossy().into_owned();
    let h = scan::start(o);
    let mut tree = Tree::new(&root, keep);
    let mut errors = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let ev =
            h.rx.recv_timeout(deadline - Instant::now())
                .expect("scan timed out");
        match ev {
            ScanEvent::Batch(b) => tree.insert(b),
            ScanEvent::Error { path, code } => errors.push((path, code)),
            ScanEvent::Bulk(t) => tree = *t,
            ScanEvent::Progress { .. } => {}
            ScanEvent::Done { engine, note, .. } => {
                return Outcome {
                    tree,
                    errors,
                    engine,
                    note,
                };
            }
        }
    }
}

/// Reference: (logical bytes, files, dirs) via plain std recursion, not following links.
fn reference(p: &Path) -> (u64, u64, u64) {
    let (mut bytes, mut files, mut dirs) = (0, 0, 0);
    for e in fs::read_dir(p).unwrap() {
        let e = e.unwrap();
        let md = fs::symlink_metadata(e.path()).unwrap();
        if md.is_dir() {
            dirs += 1;
            let (b, f, d) = reference(&e.path());
            bytes += b;
            files += f;
            dirs += d;
        } else if md.file_type().is_symlink() {
            dirs += 1; // directory links are listed as (unfollowed) directories
        } else {
            files += 1;
            bytes += md.len();
        }
    }
    (bytes, files, dirs)
}

fn make_sample(root: &Path) {
    let mut n = 0u64;
    for a in 0..4 {
        for b in 0..3 {
            let d = root.join(format!("dir{a}")).join(format!("sub{b}"));
            fs::create_dir_all(&d).unwrap();
            for f in 0..5 {
                n += 1;
                fs::write(d.join(format!("f{f}.dat")), vec![7u8; (n * 311) as usize]).unwrap();
            }
        }
        fs::write(root.join(format!("dir{a}")).join("top.txt"), b"hello").unwrap();
    }
    fs::create_dir_all(root.join("empty")).unwrap();
    fs::write(root.join("root.bin"), vec![1u8; 10_000]).unwrap();
}

fn engines() -> Vec<EngineChoice> {
    let mut v = vec![EngineChoice::Portable];
    if cfg!(windows) {
        v.push(EngineChoice::Walk);
    }
    v
}

#[test]
fn totals_match_reference() {
    let td = tempfile::tempdir().unwrap();
    make_sample(td.path());
    let (bytes, files, dirs) = reference(td.path());
    for e in engines() {
        let out = run(opts(td.path(), e));
        let r = out.tree.dir(0);
        assert_eq!(r.total_logical, bytes, "{e:?}");
        assert_eq!(r.file_count, files, "{e:?}");
        assert_eq!(r.dir_count, dirs, "{e:?}");
        assert!(
            r.total_alloc >= r.total_logical / 2,
            "{e:?} alloc looks wrong"
        );
        assert!(out.errors.is_empty(), "{e:?}: {:?}", out.errors);
    }
}

#[test]
fn engine_reported_matches_choice() {
    let td = tempfile::tempdir().unwrap();
    make_sample(td.path());
    assert_eq!(
        run(opts(td.path(), EngineChoice::Portable)).engine,
        scan::Engine::WalkStd
    );
    #[cfg(windows)]
    assert_eq!(
        run(opts(td.path(), EngineChoice::Walk)).engine,
        scan::Engine::Walk
    );
}

#[test]
fn excluded_names_are_not_descended() {
    let td = tempfile::tempdir().unwrap();
    make_sample(td.path());
    for e in engines() {
        let mut o = opts(td.path(), e);
        o.excluded = vec!["DIR0".into()]; // case-insensitive
        let out = run(o);
        let t = &out.tree;
        let d0 = t
            .dir(0)
            .children
            .iter()
            .copied()
            .find(|&c| t.dir_name(c) == "dir0")
            .unwrap();
        assert!(t.dir(d0).flags & dflag::EXCLUDED != 0, "{e:?}");
        assert_eq!(t.dir(d0).file_count, 0, "{e:?}");
    }
}

#[test]
fn hidden_files_skipped_when_disabled() {
    let td = tempfile::tempdir().unwrap();
    fs::write(td.path().join("visible.txt"), b"12345").unwrap();
    let hidden = if cfg!(windows) {
        "secret.txt"
    } else {
        ".secret.txt"
    };
    fs::write(td.path().join(hidden), b"1234567890").unwrap();
    #[cfg(windows)]
    assert!(
        std::process::Command::new("attrib")
            .arg("+h")
            .arg(td.path().join(hidden))
            .status()
            .unwrap()
            .success()
    );
    for e in engines() {
        let mut o = opts(td.path(), e);
        o.include_hidden = false;
        assert_eq!(run(o).tree.dir(0).total_logical, 5, "{e:?}");
        let o = opts(td.path(), e);
        assert_eq!(run(o).tree.dir(0).total_logical, 15, "{e:?}");
    }
}

#[test]
fn long_paths_are_scanned() {
    let td = tempfile::tempdir().unwrap();
    let seg = "x".repeat(60);
    let mut deep = std::path::PathBuf::from(td.path());
    for i in 0..6 {
        deep.push(format!("{seg}{i}"));
    }
    // Create through the verbatim prefix so this works without long-path opt-in.
    let create = if cfg!(windows) {
        std::path::PathBuf::from(format!(r"\\?\{}", deep.display()))
    } else {
        deep.clone()
    };
    fs::create_dir_all(&create).unwrap();
    fs::write(create.join("deep.bin"), vec![0u8; 1234]).unwrap();
    assert!(deep.as_os_str().len() > 300);
    for e in engines() {
        let out = run(opts(td.path(), e));
        assert_eq!(
            out.tree.dir(0).total_logical,
            1234,
            "{e:?}: {:?}",
            out.errors
        );
        assert_eq!(out.tree.dir(0).dir_count, 6, "{e:?}");
    }
}

#[cfg(windows)]
#[test]
fn junction_loop_not_followed() {
    let td = tempfile::tempdir().unwrap();
    make_sample(td.path());
    let (bytes, files, _) = reference(td.path());
    let link = td.path().join("dir1").join("loop");
    let st = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(td.path())
        .output()
        .unwrap();
    assert!(
        st.status.success(),
        "{}",
        String::from_utf8_lossy(&st.stdout)
    );
    for e in engines() {
        for follow in [false, true] {
            let mut o = opts(td.path(), e);
            o.follow_links = follow;
            let out = run(o);
            let t = &out.tree;
            if !follow {
                assert_eq!(t.dir(0).total_logical, bytes, "{e:?}");
                assert_eq!(t.dir(0).file_count, files, "{e:?}");
            } else {
                // Followed once, never recursively: finite and at most double.
                assert!(t.dir(0).total_logical <= bytes * 2, "{e:?}");
            }
            let d1 = t
                .dir(0)
                .children
                .iter()
                .copied()
                .find(|&c| t.dir_name(c) == "dir1")
                .unwrap();
            let lp = t
                .dir(d1)
                .children
                .iter()
                .copied()
                .find(|&c| t.dir_name(c) == "loop")
                .unwrap();
            assert!(t.dir(lp).flags & dflag::REPARSE != 0, "{e:?}");
        }
    }
}

#[cfg(windows)]
#[test]
fn access_denied_is_recorded_and_scan_continues() {
    let td = tempfile::tempdir().unwrap();
    make_sample(td.path());
    let locked = td.path().join("locked");
    fs::create_dir(&locked).unwrap();
    fs::write(locked.join("x.bin"), vec![0u8; 999]).unwrap();
    let icacls = |args: &[&str]| {
        let s = std::process::Command::new("icacls")
            .arg(&locked)
            .args(args)
            .output()
            .unwrap();
        assert!(s.status.success(), "{}", String::from_utf8_lossy(&s.stdout));
    };
    icacls(&["/deny", "*S-1-1-0:(RD)"]);
    let (bytes, _, _) = reference_skipping(td.path(), "locked");
    for e in engines() {
        let out = run(opts(td.path(), e));
        assert_eq!(out.errors.len(), 1, "{e:?}: {:?}", out.errors);
        assert!(
            out.errors[0].0.ends_with("locked"),
            "{e:?}: {:?}",
            out.errors
        );
        assert!(
            !out.errors[0].0.starts_with(r"\\?\"),
            "display path keeps no prefix"
        );
        assert_eq!(out.tree.dir(0).total_logical, bytes, "{e:?}");
        let t = &out.tree;
        let l = t
            .dir(0)
            .children
            .iter()
            .copied()
            .find(|&c| t.dir_name(c) == "locked")
            .unwrap();
        assert!(t.dir(l).flags & dflag::ERROR != 0);
    }
    icacls(&["/remove:d", "*S-1-1-0"]);
}

#[cfg(windows)]
fn reference_skipping(p: &Path, skip: &str) -> (u64, u64, u64) {
    let (mut bytes, mut files, mut dirs) = (0, 0, 0);
    for e in fs::read_dir(p).unwrap() {
        let e = e.unwrap();
        if e.file_name() == skip {
            continue;
        }
        let md = fs::symlink_metadata(e.path()).unwrap();
        if md.is_dir() {
            let (b, f, d) = reference(&e.path());
            bytes += b;
            files += f;
            dirs += d + 1;
        } else {
            files += 1;
            bytes += md.len();
        }
    }
    (bytes, files, dirs)
}

#[cfg(windows)]
#[test]
fn bench_dedup_counts_hardlinked_file_once() {
    let td = tempfile::tempdir().unwrap();
    fs::write(td.path().join("data.bin"), vec![1u8; 5000]).unwrap();
    fs::hard_link(td.path().join("data.bin"), td.path().join("link.bin")).unwrap();
    let plain = scan::bench(td.path(), EngineChoice::Walk, 0, false);
    assert_eq!((plain.files, plain.logical), (2, 10_000));
    let dedup = scan::bench(td.path(), EngineChoice::Walk, 0, true);
    assert_eq!((dedup.files, dedup.logical), (1, 5000));
}

#[cfg(windows)]
#[test]
fn hardlinks_counted_once_only_when_dedup_enabled() {
    let td = tempfile::tempdir().unwrap();
    fs::create_dir(td.path().join("a")).unwrap();
    fs::create_dir(td.path().join("b")).unwrap();
    fs::write(td.path().join("a").join("data.bin"), vec![0u8; 5000]).unwrap();
    fs::hard_link(
        td.path().join("a").join("data.bin"),
        td.path().join("b").join("link.bin"),
    )
    .unwrap();
    let mut o = opts(td.path(), EngineChoice::Walk);
    assert_eq!(run(o.clone()).tree.dir(0).total_logical, 10_000);
    o.dedup_hardlinks = true;
    let out = run(o);
    assert_eq!(out.tree.dir(0).total_logical, 5000);
    assert_eq!(out.tree.dir(0).file_count, 1);
}

/// Needs an elevated shell: `cargo test -- --ignored live_mft`.
#[cfg(windows)]
#[test]
#[ignore]
fn live_mft_matches_walker() {
    let windir = std::env::var("windir").unwrap();
    let root = Path::new(&windir).join("Fonts");
    let mut o = opts(&root, EngineChoice::Mft);
    o.mft_for_subfolders = true;
    let mft = run(o);
    assert_eq!(mft.engine, scan::Engine::Mft, "fell back: {}", mft.note);
    let walk = run(opts(&root, EngineChoice::Walk));
    let (a, b) = (mft.tree.dir(0), walk.tree.dir(0));
    assert_eq!(a.file_count, b.file_count);
    assert_eq!(a.dir_count, b.dir_count);
    let diff = a.total_logical.abs_diff(b.total_logical) as f64;
    assert!(
        diff <= b.total_logical as f64 * 0.01,
        "{} vs {}",
        a.total_logical,
        b.total_logical
    );
}

#[test]
fn bench_summary_reports_counts() {
    let td = tempfile::tempdir().unwrap();
    make_sample(td.path());
    let (bytes, files, dirs) = reference(td.path());
    let s = scan::bench(td.path(), EngineChoice::Portable, 0, false);
    assert_eq!((s.files, s.dirs, s.logical), (files, dirs, bytes));
    let b = scan::bench_baseline(td.path());
    assert_eq!((b.files, b.dirs, b.logical), (files, dirs, bytes));
}

#[test]
fn cancel_stops_quickly() {
    let td = tempfile::tempdir().unwrap();
    for a in 0..40 {
        for b in 0..40 {
            fs::create_dir_all(td.path().join(format!("{a}")).join(format!("{b}"))).unwrap();
        }
    }
    for e in engines() {
        let h = scan::start(opts(td.path(), e));
        let _first = h.rx.recv().unwrap();
        h.cancel.store(true, Ordering::Relaxed);
        let t0 = Instant::now();
        while !matches!(
            h.rx.recv_timeout(Duration::from_secs(5))
                .expect("no Done after cancel"),
            ScanEvent::Done { .. }
        ) {}
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "{e:?} took {:?}",
            t0.elapsed()
        );
    }
}

#[test]
fn missing_root_reports_error_and_finishes() {
    let td = tempfile::tempdir().unwrap();
    for e in engines() {
        let out = run(opts(&td.path().join("nope"), e));
        assert_eq!(out.errors.len(), 1, "{e:?}");
        assert!(out.tree.dir(0).flags & dflag::ERROR != 0);
    }
}
