# Fast Directory Analyzer Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Windows egui desktop app that shows which folders use how much space. It scans whole drives through the NTFS MFT when elevated and falls back to a parallel `NtQueryDirectoryFile` walker otherwise. It is published as an open-source GitHub project with CI and tag-triggered releases.

**Architecture:** Scanner engines run on background threads and stream `ScanEvent`s over a crossbeam channel. The UI thread drains the channel within a time budget into a compact arena `Tree`. UI panels read from the `Tree`, and the heavier queries (types, largest files, CSV) run on background threads.

**Tech Stack:** Rust 1.100 stable, eframe/egui_extras 0.38, windows-sys 0.101, crossbeam-channel 0.5, crossbeam-deque 0.8, rustc-hash 2, mimalloc 0.1, rfd 0.18, serde 1 (eframe `persistence`), tempfile 3 (dev).

**Spec:** `docs/superpowers/specs/2026-12-17-fast-dir-analyzer-design.md`

## Global Constraints

- Single self-contained `.exe`; `[profile.release] opt-level=3, lto="fat", codegen-units=1, panic="abort", strip=true`; `#![windows_subsystem = "windows"]` in release.
- Must run without admin. MFT engine only when elevated + NTFS (+ volume root unless "Use MFT for subfolders" is on).
- Reparse points never followed by default; hard links counted per entry by default in **both** engines; "Count hard-linked files once" setting dedups.
- No per-file syscalls on the walker hot path; names kept UTF-16 until displayed.
- Memory target ≤ ~64 bytes/file; "Low memory (folders only)" setting skips the file store.
- Crate `trash` is unmaintained — use `SHFileOperationW` with `FOF_ALLOWUNDO` for Recycle Bin.
- License `MIT OR Apache-2.0`. Repo `fast-dir-analyzer`, public, under the authenticated `gh` account.
- Commits use the configured git identity; **no** `Co-Authored-By` or "Generated with" lines.
- Non-Windows: walker falls back to `walk_std`; everything else compiles (Windows-only modules behind `#[cfg(windows)]`).

## Review Focus

- Access-denied folders (e.g. `C:\System Volume Information`) → recorded in errors, scan continues, parent totals still correct. Test in Task 3.
- Junction loops (`Application Data` → parent) → not followed, no hang, no double count. Test in Task 3.
- Paths longer than 260 chars → scanned via `\\?\` prefix. Test in Task 3.
- MFT files whose attributes spill into extension records (`$ATTRIBUTE_LIST`) → sizes attributed to the base record, not lost. Test in Task 5.
- Pressing Stop or starting a new scan mid-scan → workers exit promptly, old events never pollute the new tree (scan generation id). Test in Task 2/3.

---

### Task 1: Scaffold the crate and open an empty window

**Files:** Create `Cargo.toml`, `src/main.rs`, `src/app.rs`, `.gitignore`, `rustfmt.toml`, `LICENSE-MIT`, `LICENSE-APACHE`.

**Produces:** `app::App` implementing `eframe::App`; binary name `fast-dir-analyzer`.

- [ ] `git init -b main`; `Cargo.toml` with package metadata (description, repository `https://github.com/<gh user>/fast-dir-analyzer`, license, keywords `["disk-usage","du","ntfs","egui","treemap"]`, categories `["filesystem","command-line-utilities","gui"]`), deps from Tech Stack, release profile from Global Constraints, windows-sys features as needed.
- [ ] `main.rs`: mimalloc global allocator; `eframe::run_native("Fast Dir Analyzer", ...)` with 1280×800 viewport; hidden `--bench <path> [--engine auto|walk|mft]` arg handled before UI (wired in Task 4).
- [ ] Run `cargo build` → compiles; `cargo run` shows a window.
- [ ] Commit `chore: scaffold egui app`.

### Task 2: Arena tree model with live aggregation

**Files:** Create `src/tree.rs`, `src/scan/mod.rs` (types only), `src/util.rs`.

**Produces:**
- `scan::DirBatch { id: u32, parent: u32, name: Vec<u16>, subdirs: Vec<(u32, Vec<u16>)>, files: Vec<FileRec>, modified: u32, flags: u8 }` (root has `parent == u32::MAX`)
- `scan::FileRec { name: Vec<u16>, logical: u64, alloc: u64, modified: u32, attrs: u8 }`
- `scan::ScanEvent { Batch(DirBatch), Error{path: String, code: u32}, Progress{...}, Done{elapsed: Duration, engine: Engine}, Bulk(Box<Tree>) }` — `Bulk` used by MFT engine
- `tree::Tree::new(root_path: String)`, `insert(&mut self, b: DirBatch)`, `dir(&self, id) -> &DirNode`, `children_sorted(&mut self, id, by: SizeMode) -> &[u32]`, `files_of(id) -> &[FileEntry]`, `name(NameRef) -> String`, `path_of(id) -> String`, `remove_subtree(id)`, `remove_file(dir, idx)`, `finalize()` (bottom-up totals for Bulk builds)
- `util::fmt_size(u64) -> String` (binary units, 1 decimal: `"1.5 GiB"`), `util::ext_of(&[u16]) -> String` (lowercase, `""` for none, dotfiles like `.gitignore` → `""`)

- [ ] Tests in `tree.rs`: `insert_aggregates_to_ancestors` (root→a→b, file 100 in b ⇒ totals root=a=b=100, file_count root=1, dir_count root=2); `children_sorted_by_alloc_desc`; `remove_subtree_subtracts_from_ancestors`; `low_memory_mode_keeps_counts_drops_files`. In `util.rs`: `fmt_size(1536*1024*1024)=="1.5 GiB"`, `fmt_size(0)=="0 B"`, `ext_of("A.TXT")=="txt"`, `ext_of(".gitignore")==""`.
- [ ] Run `cargo test` → fail; implement; pass.
- [ ] Commit `feat: arena tree model`.

### Task 3: Portable walker + scan driver

**Files:** Create `src/scan/walk_std.rs`, `src/scan/driver.rs`; modify `src/scan/mod.rs`.

**Consumes:** Task 2 types. **Produces:**
- `scan::ScanOptions { root: PathBuf, engine: EngineChoice, threads: usize, include_hidden: bool, follow_links: bool, dedup_hardlinks: bool, excluded: Vec<String>, low_memory: bool, mft_for_subfolders: bool }`
- `scan::start(opts) -> ScanHandle { rx: Receiver<ScanEvent>, cancel: Arc<AtomicBool>, generation: u64 }`
- `Engine { Walk, WalkStd, Mft }`
- Work-stealing pool (crossbeam-deque Injector + per-worker Worker/Stealer; worker exits when all queues empty and in-flight counter == 0). Generic over a `fn list_dir(&Path, &ScanOptions) -> io::Result<Listing>` so Task 4 reuses it.

- [ ] Tests (`tests/walk.rs`, tempfile): `totals_match_reference` (nested tree, compare root total to `std::fs::metadata` sum); `junction_not_followed` (Windows: `mklink /J loop ..`; scan finishes, total unchanged); `long_path_scanned` (depth giving >300 chars); `access_denied_recorded` (Windows: deny ACL via `icacls /deny *S-1-1-0:(RD)`, expect one `Error` event and scan completes); `cancel_stops_quickly` (cancel after first batch → `Done` within 1 s).
- [ ] Implement; `cargo test` passes.
- [ ] Commit `feat: parallel portable walker`.

### Task 4: Windows `NtQueryDirectoryFile` walker + bench mode

**Files:** Create `src/scan/walk_win.rs`; modify `src/scan/mod.rs`, `src/main.rs`.

**Consumes:** Task 3 pool. **Produces:** `walk_win::list_dir` returning names, attrs, `EndOfFile` (logical), `AllocationSize` (alloc), `LastWriteTime` → `u32` secs since 1980.

- [ ] Use `NtOpenFile` (or `CreateFileW` with `FILE_FLAG_BACKUP_SEMANTICS`) + `NtQueryDirectoryFile` with `FileDirectoryInformation` (or `FileIdBothDirectoryInformation` when `dedup_hardlinks`, with a 64-shard `Mutex<FxHashSet<u64>>` of file IDs) into a reused 256 KiB buffer; skip `.`/`..`; reparse points recorded with flag, not queued.
- [ ] Run Task 3 tests with Engine::Walk → pass; add `walk_win_matches_walk_std` (identical root totals on the same temp tree).
- [ ] Wire `--bench <path> [--engine]`: headless scan, print `engine, secs, dirs, files, bytes`. Add `benches`-free comparison: `--bench-baseline` runs `walkdir`-style `std::fs` + `metadata` single-thread. Run both on `C:\Users` → record numbers in commit message; Walk must be faster than baseline.
- [ ] Commit `feat: native NT directory walker`.

### Task 5: MFT record parser

**Files:** Create `src/scan/mft/record.rs`, `src/scan/mft/mod.rs`.

**Produces:** `record::parse(buf: &mut [u8], rec_no: u64, sector: usize) -> Option<ParsedRecord>`; `ParsedRecord { rec_no, base_ref: u64 (0 if base), in_use, is_dir, names: Vec<(parent_ref: u64, name: Vec<u16>, namespace: u8)>, data_logical: u64, data_alloc: u64, has_data: bool, attrs: u32, modified: u32, link_count: u16, attr_list_refs: Vec<u64> }`.

- [ ] Tests with synthetic fixtures built by a test helper `make_record(...)`: `fixups_applied` (bad USA → None); `resident_data_size`; `nonresident_data_sizes`; `dos_name_skipped_when_win32_present`; `extension_record_reports_base_ref`; `unused_record_none`.
- [ ] Implement; pass.
- [ ] Commit `feat: NTFS MFT record parser`.

### Task 6: MFT volume reader, tree build, engine selection

**Files:** Create `src/scan/mft/reader.rs`, `src/scan/mft/build.rs`, `src/scan/privilege.rs`; modify `src/scan/mod.rs`.

**Consumes:** Task 5 parser, Task 2 `Tree`/`Bulk`. **Produces:** `privilege::is_elevated() -> bool`, `privilege::volume_fs(root) -> Option<String>`, `privilege::is_volume_root(path) -> bool`, `privilege::relaunch_as_admin()` (ShellExecuteW `runas`), `mft::scan(opts, tx)`.

- [ ] Reader: open `\\.\X:`, `FSCTL_GET_NTFS_VOLUME_DATA`, decode `$MFT` `$DATA` runlist from record 0, read in 8 MiB chunks on one thread, parse chunks on N worker threads, send `Progress{records_done,total}`.
- [ ] Build: merge extension records into base; one file entry per non-DOS name (or first only if `dedup_hardlinks`); link dirs by parent ref (root = record 5); filter to target subtree; `Tree::finalize()`; send `Bulk`.
- [ ] Engine selection in `scan::start`: Auto → Mft iff elevated && NTFS && (volume root || mft_for_subfolders), else Walk (Windows) / WalkStd.
- [ ] Tests: `build_links_parent_child` and `build_attr_list_merges_sizes` on synthetic `ParsedRecord`s; `#[ignore] live_mft_matches_walker_on_c_windows_temp` (admin).
- [ ] Bench elevated: `--bench C:\ --engine mft` vs `--engine walk`; record numbers. Target: ~1–3 s per million files on SSD.
- [ ] Commit `feat: MFT scan engine`.

### Task 7: Main UI — top bar, progress, tree view, settings

**Files:** Modify `src/app.rs`; create `src/settings.rs`, `src/ui/tree_view.rs`, `src/ui/settings_panel.rs`, `src/ui/errors_panel.rs`, `src/ui/mod.rs`.

**Produces:** `settings::Settings` (serde, all fields from spec's Settings list, `Default` per spec defaults) persisted via `eframe::Storage`; `App { tree: Option<Tree>, scan: Option<ScanHandle>, selected: Option<Sel>, settings, ... }`; `enum Sel { Dir(u32), File(u32, u32) }`.

- [ ] Top bar: drive buttons (`GetLogicalDrives` + `GetDiskFreeSpaceExW` free/total), path text field, Browse (rfd), Scan, Stop, ⚙, "Restart as admin" when not elevated. Status line: engine, dirs, files, size, elapsed, files/s.
- [ ] Drain loop: `while elapsed < 4ms { try_recv }`, `request_repaint()` while scanning; ignore events with stale generation.
- [ ] Tree view: flattened visible rows rebuilt when expansion/sort/version changes, rendered via `egui_extras::TableBuilder` virtualized rows; columns Name, Size, % of parent (bar), Files, Folders, Modified; files after subfolders when "Show files in tree".
- [ ] Settings window with every setting; errors window listing path + code.
- [ ] Manual check: `cargo run --release`, scan `C:\Users\<me>` — tree fills live, UI stays responsive, Stop works.
- [ ] Commit `feat: main UI with live tree`.

### Task 8: Side panels — treemap, file types, largest files

**Files:** Create `src/ui/treemap.rs`, `src/ui/types_panel.rs`, `src/ui/largest.rs`, `src/analysis.rs`.

**Produces:** `treemap::squarify(sizes: &[u64], rect: Rect) -> Vec<Rect>`; `analysis::type_breakdown(tree: &Tree, dir: u32) -> Vec<(String, u64 bytes, u64 count)>` sorted desc; `analysis::largest_files(tree, dir, n) -> Vec<(u32 dir, u32 idx)>`. Background computation via `std::thread::spawn` with snapshot of needed data or `Arc<Tree>` after scan ends; panels show "available after scan" during a scan.

- [ ] Tests: `squarify_areas_proportional` (±1%), `squarify_inside_bounds`, `squarify_zero_sizes_skipped`; `type_breakdown_groups_by_ext`; `largest_files_top_n_order`.
- [ ] Panels honor enable toggles (disabled ⇒ never computed); treemap click selects, double-click drills in, depth setting.
- [ ] Commit `feat: treemap, file types, largest files`.

### Task 9: Actions — context menu, delete, CSV export

**Files:** Create `src/actions.rs`, `src/export.rs`; modify `src/ui/tree_view.rs`.

**Produces:** `actions::open_in_explorer(path)` (`explorer /select,`), `actions::copy_path`, `actions::recycle(path) -> io::Result<()>` (`SHFileOperationW` `FO_DELETE|FOF_ALLOWUNDO|FOF_NOCONFIRMATION`), `actions::delete_permanent(path)`; `export::write_csv(tree, root, max_depth, size_mode, w: impl Write) -> io::Result<()>` with header `path,logical_bytes,allocated_bytes,files,folders,modified`.

- [ ] Tests: `csv_header_and_rows` (quotes paths with commas), `csv_respects_max_depth`; `recycle_removes_temp_file` (Windows).
- [ ] Context menu: Open in Explorer, Copy path, Rescan this folder, Delete… (modal confirm showing size + item count; Shift = permanent, second confirm). On success call `Tree::remove_subtree`/`remove_file`.
- [ ] Commit `feat: context actions and CSV export`.

### Task 10: Open-source packaging, CI, release, publish

**Files:** Create `README.md`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, `SECURITY.md`, `CHANGELOG.md`, `.github/ISSUE_TEMPLATE/bug_report.yml`, `.github/ISSUE_TEMPLATE/feature_request.yml`, `.github/ISSUE_TEMPLATE/config.yml`, `.github/pull_request_template.md`, `.github/dependabot.yml`, `.github/workflows/ci.yml`, `.github/workflows/release.yml`, `assets/screenshot.png` (if capturable).

- [ ] Contents per spec "Open source and distribution". `release.yml`: on `push: tags: ['v*']`, matrix targets `x86_64-pc-windows-msvc`, `aarch64-pc-windows-msvc` on `windows-latest`; zip `fast-dir-analyzer.exe` + README + licenses as `fast-dir-analyzer-<tag>-<arch>.zip`; job computes `SHA256SUMS.txt`; `gh release create` with `--generate-notes`; `permissions: contents: write`.
- [ ] Local gate: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` all pass.
- [ ] Commit `docs: open-source project files, CI and release workflows`.
- [ ] `gh repo create fast-dir-analyzer --public --source . --push --description "..."`; `gh repo edit --add-topic` for each spec topic; watch CI with `gh run watch` → green.
- [ ] `git tag v0.1.0 && git push origin v0.1.0`; `gh run watch` release → green; `gh release view v0.1.0` lists both zips + SHA256SUMS.
