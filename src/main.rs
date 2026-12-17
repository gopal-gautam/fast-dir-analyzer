#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use mimalloc::MiMalloc;

#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

mod app;
mod ui;

use fast_dir_analyzer::scan::{self, EngineChoice};

const BENCH_HELP: &str = "usage: fast-dir-analyzer --bench <path> [--engine auto|walk|mft|portable|baseline|all] [--threads N] [--dedup]";

/// Headless benchmark mode. Returns `None` when the GUI should start instead.
fn bench_cli() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) != Some("--bench") {
        return None;
    }
    attach_console();
    let Some(path) = args.get(1) else {
        eprintln!("{BENCH_HELP}");
        return Some(2);
    };
    let mut engine = "auto".to_string();
    let mut threads = 0usize;
    let mut dedup = false;
    let mut it = args[2..].iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--engine" => engine = it.next().cloned().unwrap_or_default(),
            "--threads" => threads = it.next().and_then(|t| t.parse().ok()).unwrap_or(0),
            "--dedup" => dedup = true,
            _ => {
                eprintln!("{BENCH_HELP}");
                return Some(2);
            }
        }
    }
    let path = std::path::Path::new(path);
    let choices: Vec<&str> = if engine == "all" {
        vec!["baseline", "portable", "walk", "mft"]
    } else {
        vec![engine.as_str()]
    };
    for c in choices {
        let r = match c {
            "baseline" => scan::bench_baseline(path),
            "auto" => scan::bench(path, EngineChoice::Auto, threads, dedup),
            "walk" => scan::bench(path, EngineChoice::Walk, threads, dedup),
            "mft" => scan::bench(path, EngineChoice::Mft, threads, dedup),
            "portable" => scan::bench(path, EngineChoice::Portable, threads, dedup),
            _ => {
                eprintln!("{BENCH_HELP}");
                return Some(2);
            }
        };
        println!("{r}");
    }
    Some(0)
}

#[cfg(windows)]
fn attach_console() {
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
    };
    // Output already redirected (`> file`, a pipe): attaching would reroute it
    // to the parent's console instead, so only attach when there is none.
    let out = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    if out.is_null() || out as isize == -1 {
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
}

#[cfg(not(windows))]
fn attach_console() {}

fn main() -> eframe::Result {
    if let Some(code) = bench_cli() {
        std::process::exit(code);
    }
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([720.0, 420.0])
            .with_title("Fast Dir Analyzer"),
        ..Default::default()
    };
    // `fast-dir-analyzer <folder>` opens and immediately scans that folder.
    let initial = std::env::args().nth(1).filter(|a| !a.starts_with("--"));
    eframe::run_native(
        "Fast Dir Analyzer",
        options,
        Box::new(move |cc| {
            let mut app = app::App::new(cc);
            if let Some(p) = initial {
                app.scan_path(p);
            }
            Ok(Box::new(app))
        }),
    )
}
