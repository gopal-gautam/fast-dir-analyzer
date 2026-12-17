# Fast Dir Analyzer

**See what is eating your disk — in seconds, not minutes.**

Fast Dir Analyzer is a free, open-source disk space analyzer for Windows, written in Rust.
Point it at a drive or folder and it shows every folder sorted by size, live while it scans,
with a treemap, a file-type breakdown and a list of the largest files.

It was built for one thing first: **speed on huge folder trees**, where most tools crawl.

![Fast Dir Analyzer scanning a user profile with 2 million files](assets/screenshot.png)

[![CI](https://github.com/gopal-gautam/fast-dir-analyzer/actions/workflows/ci.yml/badge.svg)](https://github.com/gopal-gautam/fast-dir-analyzer/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/gopal-gautam/fast-dir-analyzer)](https://github.com/gopal-gautam/fast-dir-analyzer/releases/latest)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](#license)

## Download

Grab the latest `.zip` from **[Releases](https://github.com/gopal-gautam/fast-dir-analyzer/releases/latest)**
(`x64` for most PCs, `arm64` for Windows on ARM), unzip, and run `fast-dir-analyzer.exe`.
No installer, no runtime, one small executable.

> Windows SmartScreen may warn that the app is from an unknown publisher because the
> binaries are not code-signed. Click **More info → Run anyway**, or build it yourself
> from source (below). Each release lists SHA-256 checksums in `SHA256SUMS.txt`.

## How fast?

Measured on a real user profile: **300,690 folders, 2,086,061 files, 175 GiB**, SSD, warm cache.

| Method | Time |
|---|---|
| Naive tool (`read_dir` + per-file `stat`, one thread) | 261 s |
| Fast Dir Analyzer, native folder walk (no admin) | **5.3 s** |

Whole drive as Administrator: **C: with 883,959 folders, 4,738,839 files, 467 GiB** (SSD).

| Method | Time |
|---|---|
| Fast Dir Analyzer, native folder walk (admin) | 34 s cold / 16 s warm |
| Fast Dir Analyzer, NTFS MFT reader (admin) | **10.2 s** (two runs: 10.2 s, 10.7 s) |

Run your own numbers with the built-in benchmark (prints to the console):

```powershell
fast-dir-analyzer.exe --bench C:\Users --engine all
fast-dir-analyzer.exe --bench C:\ --engine mft --dedup   # as Administrator
```

> **Why is the total larger than "Used space" in Explorer?** Windows stores many system
> files under several names (hard links, e.g. `C:\Windows\WinSxS`), and tools such as pnpm
> do the same. By default each name is counted, so the folder you look at shows its full size.
> Turn on **Settings → Count hard-linked files once** (or `--dedup`) to count each file once.

## Why it is fast

Two scan engines, picked automatically:

1. **NTFS Master File Table reader** (when run as Administrator on an NTFS drive root).
   Instead of asking Windows about folders one at a time, it reads the drive's file table
   directly in large sequential chunks and parses it on all CPU cores — the technique used
   by the fastest commercial tools.
2. **Parallel native folder walk** (everything else: no admin, subfolders, non-NTFS,
   network drives). A work-stealing thread pool lists directories with
   `NtQueryDirectoryFile`, which returns names, sizes, allocation sizes and timestamps for
   hundreds of entries per call. There is **no per-file system call**, which is what makes
   typical tools slow on big trees.

Other things that keep it quick:

- Results stream into the UI as they arrive; you can browse while it scans.
- A compact in-memory tree (one shared UTF-16 name pool, no per-node allocation) handles
  millions of files.
- Extras such as the file-type breakdown and largest-files list are computed **only when you
  open them**, never during the scan.

Click **Restart as admin** in the toolbar to enable the MFT engine.

## Features

- Size-sorted folder tree with % of parent, file and folder counts, last modified
- Live updates while scanning; Stop any time
- **Treemap** of the selected folder (click to select, double-click to drill in)
- **File types**: bytes and counts per extension for any folder
- **Largest files** in any folder (top N, configurable)
- Size **on disk** (allocated) or **file size** (logical) — switch instantly, no rescan
- Right-click: open in Explorer, copy path, scan this folder, delete (Recycle Bin, or
  permanent with double confirmation) — totals update without rescanning
- Export folder sizes to **CSV**
- Skip folders by name (e.g. `node_modules`), include/exclude hidden and system files,
  optional hard-link de-duplication, optional link following, low-memory mode
- List of unreadable folders (access denied, etc.) instead of silently wrong totals
- Dark and light themes; settings are remembered
- `fast-dir-analyzer.exe D:\Projects` opens and scans a folder directly

## Settings

| Setting | Default | What it does |
|---|---|---|
| Size shown | On disk | *On disk* = space actually used; *File size* = file length |
| Show files in the tree | On | List files under their folders, after subfolders |
| Engine | Automatic | Automatic, native folder walk, NTFS MFT, or portable walk |
| Use the MFT for subfolders too | Off | Read the whole drive's MFT even when scanning a folder |
| Worker threads | 0 (auto) | Parallel directory readers for the folder walk |
| Include hidden and system files | On | Skip them entirely when off |
| Follow junctions and symbolic links | Off | Follows links one level deep; never loops |
| Count hard-linked files once | Off | Avoids double counting (slightly slower) |
| Low memory (folders only) | Off | Keeps only folder totals, for very large drives on small machines |
| Skip folders named | — | Listed but not descended into |
| Treemap depth / Largest files count / CSV depth | 3 / 100 / all | Panel and export options |

## Build from source

Requires [Rust](https://rustup.rs) 1.95 or newer.

```powershell
git clone https://github.com/gopal-gautam/fast-dir-analyzer
cd fast-dir-analyzer
cargo build --release
.\target\release\fast-dir-analyzer.exe
```

The app targets Windows. The portable engine and UI also build on Linux and macOS (used in CI),
but the fast engines are Windows-only.

## Contributing

Issues and pull requests are welcome — see [CONTRIBUTING.md](CONTRIBUTING.md).
Speed regressions matter here: please include `--bench` numbers for scanner changes.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option. Unless you explicitly state otherwise, any contribution intentionally
submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.
