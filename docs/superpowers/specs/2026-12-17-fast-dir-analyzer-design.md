# Fast Directory Analyzer — Design

Date: 2026-12-17
Status: approved by user 2026-12-17

**Primary use case (user):** whole drives, run as Administrator. The MFT engine is the critical path and the speed bar is WizTree-class (roughly 1–3 s per million files on an SSD). The walker remains the fallback for non-admin runs, non-NTFS volumes and network shares, and must still beat a baseline `walkdir` + `metadata` scan.

## Intent

A Windows desktop app, written in Rust, that tells the user **which folders take how much disk space**, and does it far faster than existing tools on trees with huge numbers of folders. The user's complaint with existing tools is that they crawl on deep/wide trees. **Speed of scanning is the top priority.** Every extra feature is allowed only if it costs the scan nothing (or is opt-in and off the hot path).

## Goals

- Scan any folder or whole drive and show a size-sorted, drill-down folder tree.
- Be as fast as the OS allows: saturate the disk with parallel I/O, avoid per-file system calls, keep the hot loop allocation-light.
- Show results live while scanning (tree fills in, totals tick up).
- Extra features, all toggleable in a Settings panel: file-type breakdown, largest files, treemap, hidden/system include toggle, on-disk vs logical size, CSV export, open in Explorer, delete (with confirmation).

## Non-goals

- Cross-platform polish. Windows is the target. The walker should have a portable `std::fs` fallback so it *compiles and works* elsewhere, but no effort on non-Windows UX.
- Duplicate-file finding, content hashing, file previews — anything that reads file contents.
- Continuous monitoring / watching for changes.
- A CLI report mode (user chose GUI). A hidden benchmark flag is allowed for development (see Testing).

## Anti-goals (failure even if it "works")

- Scan slower than a plain parallel `read_dir` walk because of features.
- UI freezes or stutters during a scan of millions of files.
- Double-counting space through junctions/symlinks, or infinite loops through reparse points.
- Two engines reporting different totals for the same folder under the same settings.
- Requiring admin rights to be usable.

## Constraints

- Rust stable 1.100, Windows 11, single self-contained `.exe`, no installer.
- GUI: **egui / eframe** (decided with user).
- Must work without admin; faster path used when admin is available.

## Approaches considered

| Option | Trade-off | Decision |
|---|---|---|
| egui/eframe | Small single exe, immediate-mode redraw handles million-row lists via virtualized rows, easy custom treemap painting; plainer look | **Chosen by user** |
| Tauri (web UI) | Prettiest, chart libs; huge DOM lists need care, ships a webview | Rejected |
| Slint / iced | Native feel; more work for custom drawing | Rejected |

Scanner approaches:

| Option | Trade-off | Decision |
|---|---|---|
| `std::fs::read_dir` + `metadata()` per file | Simple; one extra syscall per file — the reason other tools are slow | Fallback on non-Windows only |
| `NtQueryDirectoryFile` (FileDirectoryInformation / FileFullDirectoryInformation) with large buffers, parallel work-stealing | Returns name, attributes, logical size, **allocated size**, timestamps for many entries per syscall; no admin needed | **Default engine on Windows** |
| Read NTFS Master File Table directly | Several times faster for whole volumes; needs admin + NTFS; reads the whole MFT even for a small subfolder | **Used automatically** when admin + NTFS + target is a volume root; selectable in settings for subfolders |

## Architecture

```
src/
  main.rs            eframe bootstrap, mimalloc global allocator
  app.rs             App state, top-level UI layout, settings persistence
  settings.rs        Settings struct (serde), defaults
  tree.rs            Arena tree model, live insertion, aggregation, queries
  scan/
    mod.rs           ScanRequest, ScanEvent channel types, engine selection, cancel flag
    walk_win.rs      NtQueryDirectoryFile parallel walker (Windows)
    walk_std.rs      std::fs fallback walker
    mft.rs           NTFS MFT reader + tree builder (Windows)
    privilege.rs     is-admin check, volume/filesystem detection
  ui/
    tree_view.rs     virtualized size-sorted tree table
    treemap.rs       squarified treemap painter
    types_panel.rs   file-type breakdown
    largest.rs       largest-files list
    settings_panel.rs
    errors_panel.rs
  export.rs          CSV export
  util.rs            size formatting, UTF-16 helpers
```

### Data model (`tree.rs`)

Compact arena, built for millions of entries:

- `dirs: Vec<DirNode>` indexed by `DirId(u32)`.
  `DirNode { parent: DirId, name: NameRef, children: Vec<DirId> or (start,len) into a child-id vec, files: (start: u32, len: u32), own_logical: u64, own_alloc: u64, total_logical: u64, total_alloc: u64, file_count: u64 (subtree), dir_count: u32 (subtree), modified: u64, flags: u8 (scanned / error / reparse / excluded) }`
- `files: Vec<FileEntry>` — `FileEntry { name: NameRef, logical: u64, alloc: u64, modified: u64, attrs: u32 }`. A directory's files are contiguous (one batch per directory).
- `names: Vec<u16>` — one big UTF-16 pool; `NameRef { off: u32, len: u16 }`. Names stay UTF-16 (no conversion on the hot path); converted to `String` only for rows actually on screen.
- Both sizes are always stored so the "on disk vs logical" toggle never needs a rescan.
- **Memory budget** (designer's call): target ≤ ~64 bytes per file including an average name, so about 640 MB for a 10-million-file drive and about 64 MB for 1 million files. Timestamps are stored as `u32` seconds since 1980 where possible, and `attrs` is trimmed to `u8`. A "Low memory (folders only)" setting skips the per-file store. It turns off largest files, the type breakdown, file blocks in the treemap, and files in the tree, but keeps the folder sizes and counts.

### Scan pipeline (walker)

- `DirId`s are allocated by workers via a shared `AtomicU32`. When a worker lists directory D it pre-allocates ids for D's subdirectories, sends `DirBatch { id, parent, name, subdirs: [(id, name)], files: [...], own sizes }`, *then* pushes the subdirectory jobs. Because the batch is sent before child jobs exist, a parent's batch always reaches the consumer before any child's batch.
- Work distribution: `crossbeam-deque` work-stealing (or rayon `scope` with `spawn`), thread count default = `max(8, 2 × logical cores)` because the work is I/O-latency-bound; configurable.
- Per worker: one reusable 64 KiB+ query buffer, reusable batch vectors; handles opened with `FILE_LIST_DIRECTORY | SYNCHRONIZE`, `FILE_FLAG_BACKUP_SEMANTICS`, relative to the parent's handle where possible (`NtOpenFile` with `RootDirectory`) to avoid full-path resolution cost.
- Reparse points (junctions, symlinks, mount points) are **recorded but not followed** by default.
- **Hard links** (designer's call): default counts every directory entry, as Explorer does, in **both** engines. The MFT engine emits one file entry per non-DOS `$FILE_NAME`, so totals match the walker. An opt-in setting, "Count hard-linked files once", turns on deduplication. In the walker it switches the query class to `FileIdBothDirectoryInformation` and keeps a sharded concurrent set of file IDs. In the MFT engine it uses the record's link count and counts the file only under its first name. The setting is off by default because it adds hashing to the hot path. The status bar shows whether dedup was on.
- Hidden/system: if excluded in settings, skipped at scan time.
- Folder-name exclusions (setting, e.g. `$Recycle.Bin`): checked per subdirectory name before queueing.
- Errors (access denied, path too long, vanished) are recorded into an errors list with path + code and the directory gets an error flag; the scan continues.
- Cancellation via an `AtomicBool` checked per directory.
- Paths use the `\\?\` prefix to avoid MAX_PATH limits.

### Consumer / live aggregation

- Workers send batches over a `crossbeam-channel`. The UI thread drains the channel each frame **with a time budget (~4 ms)** so it never stalls, and requests repaint while scanning.
- Inserting a batch: append names/files to the pools, fill `DirNode`, then add the batch's own sizes/counts to every ancestor's totals (depth-bounded walk up parents — cheap).
- Progress shown: dirs, files, bytes, elapsed, files/s, current engine.

### MFT engine (`mft.rs`)

- Preconditions: process elevated, target volume is NTFS (`GetVolumeInformationW`). Otherwise fall back to walker silently (status bar says which engine ran and why).
- Open `\\.\X:`; `FSCTL_GET_NTFS_VOLUME_DATA` for record size / cluster size / MFT start; read record 0 to get `$MFT`'s `$DATA` run list; read the MFT in large sequential chunks (e.g. 4–16 MiB) on one reader thread, parse records on worker threads (record ranges are independent).
- Per record: apply update-sequence fixups, skip unused records; parse `$STANDARD_INFORMATION` (attrs, modified), `$FILE_NAME` (parent ref, name — prefer Win32/POSIX namespace over DOS 8.3), unnamed `$DATA` (resident: value length; non-resident: real size + allocated size), and `$ATTRIBUTE_LIST` so extension records' attributes are attributed to their base record. Directories are identified by the record header flag.
- Build: map MFT record number → DirId/file slot, link by parent reference, aggregate bottom-up. If the target is a subfolder (only when the user enabled MFT for subfolders), keep only the subtree under the target's record.
- No live tree during MFT scan (tree appears at the end); progress bar shows records parsed / total.
- Alternate data streams: ignored for v1 (documented as a known small under-count; equals Explorer behavior).

### UI layout

```
┌───────────────────────────────────────────────────────────────────────────┐
│ [C:\ D:\ ...] [ path...................... ][Browse][ Scan ][Stop][⚙]     │
│ Engine: MFT · 1,204,331 files · 182,004 dirs · 412.6 GB · 3.1 s          │
├──────────────────────────────────────────────┬────────────────────────────┤
│ Name              Size ▼   % parent  Files   │ [Treemap][Types][Largest]  │
│ ▼ C:\            412.6 GB ██████████ 1.2M    │                            │
│   ▶ Users        201.3 GB █████      600k    │   (selected panel)         │
│   ▶ Windows       38.9 GB █          210k    │                            │
│   ▶ Program Files 22.1 GB ▌           90k    │                            │
│   ...                                        │                            │
├──────────────────────────────────────────────┴────────────────────────────┤
│ Errors (12)  ·  Export CSV                                               │
└───────────────────────────────────────────────────────────────────────────┘
```

- Tree table: virtualized rows (`egui_extras::TableBuilder` or `ScrollArea::show_rows`), columns Name, Size, % of parent with bar, Files, Folders, Modified. Children sorted by current size mode on expand; sort cached per node and invalidated when that node's totals change (during live scan, re-sort at most a few times per second). Files of a directory listed after its subfolders (optional "show files in tree" setting, default on).
- Selection drives the right panel. Right-click context menu: Open in Explorer, Copy path, Rescan this folder, Delete (to Recycle Bin, with confirmation dialog showing size and item count; permanent delete with Shift held, double-confirmed). After delete, subtract from ancestors without rescanning.
- Drive buttons from `GetLogicalDrives`, with free/total space.
- Folder picker: `rfd`.

### Extra features — kept off the hot path

| Feature | How it stays free |
|---|---|
| File-type breakdown | Computed **on demand** for the selected folder by a background thread iterating its subtree's `files` (extension sliced from the UTF-16 name). Not computed during the scan. Hidden panel ⇒ never computed. |
| Largest files | On-demand top-N (min-heap) over the selected subtree, background thread. N configurable (default 100). |
| Treemap | Squarified layout of the selected folder's children (dirs + optionally files), depth-limited (default 3), recomputed only on selection/resize/scan-finish; cached as rectangles; click a block to select, double-click to drill in. |
| On-disk vs logical size | Both stored; display toggle only. |
| Hidden/system toggle | Scan-time filter (skip work). |
| CSV export | Folder rows only: path, logical, allocated, files, folders, modified; max depth option. Runs in background thread. |
| Open in Explorer / Delete | User-triggered only. |

### Settings (`settings.rs`, persisted with eframe storage)

- Size shown: On disk (allocated) | Logical — default On disk
- Engine: Auto | Folder walk | MFT — default Auto (MFT only for admin + NTFS + volume root)
- Use MFT for subfolders too — default off
- Worker threads: Auto | N
- Include hidden and system files — default on
- Follow junctions/symlinks — default off
- Excluded folder names (list)
- Show files in tree — default on
- Panels enabled: Treemap / File types / Largest files — default all on
- Largest files N, Treemap depth, CSV max depth
- Theme: dark / light

### Build profile

`[profile.release] opt-level=3, lto="fat", codegen-units=1, panic="abort", strip=true`. `mimalloc` as global allocator. Windows subsystem = windows in release (no console). An optional "Restart as administrator" button (ShellExecute `runas`) enables the MFT engine.

## Open source and distribution

The project is public and open source: a tool for the user and something other developers can star, fork, and improve through PRs.

- **Hosting:** public GitHub repo created and pushed with `gh` (user is already authenticated). Proposed name: `fast-dir-analyzer` (the user can change it). Description plus topics: `rust`, `disk-usage`, `disk-space-analyzer`, `directory-size`, `egui`, `windows`, `ntfs`, `mft`, `treemap`, `gui`.
- **License:** dual `MIT OR Apache-2.0`, the Rust ecosystem convention (`LICENSE-MIT`, `LICENSE-APACHE`).
- **Repo files:** `README.md` (what it does, why it's fast, screenshot, download link, build-from-source steps, settings reference, how the engines work, the admin/MFT note, and a SmartScreen note because binaries are unsigned), `CONTRIBUTING.md` (dev setup, `cargo fmt`/`clippy`/`test`, benchmark flag, PR expectations), `CODE_OF_CONDUCT.md` (Contributor Covenant 2.1), `SECURITY.md`, `CHANGELOG.md` (Keep a Changelog format), `.gitignore`, `rustfmt.toml`, `.github/ISSUE_TEMPLATE/{bug_report,feature_request}.yml`, `.github/pull_request_template.md`, `.github/dependabot.yml` (cargo + actions), and full `Cargo.toml` package metadata (description, repository, license, keywords, categories, readme).
- **CI (`.github/workflows/ci.yml`):** runs on push and PR. On `windows-latest`: `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`. On `ubuntu-latest`: `cargo build` and `cargo test` to keep the portable `std::fs` fallback compiling. Uses cargo caching.
- **Releases (`.github/workflows/release.yml`):** triggered by pushing a `v*` tag. Builds release binaries for `x86_64-pc-windows-msvc` and `aarch64-pc-windows-msvc`, packages each as a `.zip` (exe, README, licenses), adds a `SHA256SUMS.txt`, and creates a GitHub Release with generated notes and the assets attached. The first release is tagged `v0.1.0` once the app is built and verified.
- **Git:** commits use the repo's configured git identity, with no Claude attribution trailers (user's global rule).

## Testing and verification

- Unit tests: tree insertion + ancestor aggregation; delete-subtraction; treemap layout invariants (areas proportional, rects inside bounds); size formatting; extension extraction.
- Walker correctness: build a temp tree (nested dirs, hidden files, empty dirs, a junction loop, long paths) and compare totals against a slow reference walk using `std::fs::metadata`.
- MFT parser: unit tests over synthetic FILE record byte fixtures (fixups, resident/non-resident `$DATA`, attribute list, DOS vs Win32 names). Live MFT test marked `#[ignore]` (needs admin).
- Benchmark: hidden `--bench <path> [--engine walk|mft]` flag that scans headless and prints time/files/dirs/bytes; used to compare against a baseline `walkdir`+`metadata` implementation and to tune thread count.

## Decided by the user

- Desktop window app, egui.
- Both engines (fast walker + MFT when admin), auto-selected.
- All extra features, toggleable in settings.
- Open source on GitHub via `gh`, with standard community files, CI, and tag-triggered release builds that publish downloadable binaries.

## Builder's calls (decided by the designer; may be revised during planning)

- Exact crates for work-stealing (crossbeam-deque vs rayon), table widget, persistence format.
- Default thread count formula (tune via benchmark).
- Whether to open child dirs relative to parent handle (`NtOpenFile` RootDirectory) — use if benchmarks show a win.
- Time budget for UI drain per frame.
