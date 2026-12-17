# Contributing to Fast Dir Analyzer

Thanks for helping! Bug reports, ideas, docs fixes and code are all welcome.

## Ground rule: speed first

The whole point of this project is scanning speed on huge folder trees. A feature is only
accepted if it costs the scan nothing (or is opt-in and off the hot path). If you touch
anything under `src/scan/` or `src/tree.rs`, include before/after numbers from:

```powershell
cargo build --release
.\target\release\fast-dir-analyzer.exe --bench C:\Users --engine all
```

Run it twice and report the second (warm-cache) run.

## Getting started

1. Install [Rust](https://rustup.rs) (stable, 1.95+). Windows is the main target.
2. `cargo build` and `cargo run -- C:\some\folder` to open the app on a folder.
3. Before sending a PR, make sure these pass:

   ```powershell
   cargo fmt --check
   cargo clippy --all-targets -- -D warnings
   cargo test
   ```

4. The MFT engine needs an elevated shell to test against a real drive:
   `cargo test -- --ignored live_mft` from an Administrator terminal.

## Code map

| Path | What lives there |
|---|---|
| `src/scan/driver.rs` | Engine selection and the work-stealing parallel walker |
| `src/scan/walk_win.rs` | Native `NtQueryDirectoryFile` lister |
| `src/scan/walk_std.rs` | Portable `std::fs` lister |
| `src/scan/mft/` | NTFS MFT reader: record parser, run lists, tree builder |
| `src/tree.rs` | Compact arena tree with live aggregation |
| `src/view.rs`, `src/analysis.rs`, `src/treemap.rs`, `src/export.rs` | GUI-independent logic (tested) |
| `src/app.rs`, `src/ui/` | egui front end |

Keep logic in the library (`src/lib.rs` modules) with unit tests; keep `src/ui/` thin.

## Pull requests

- One topic per PR, with a clear description of what and why.
- Add or update tests for behavior changes. Bug fixes start with a failing test.
- Update `CHANGELOG.md` under **Unreleased**.
- Be kind in reviews — see the [Code of Conduct](CODE_OF_CONDUCT.md).

## Releasing (maintainers)

1. Move **Unreleased** entries in `CHANGELOG.md` under the new version and bump `Cargo.toml`.
2. Commit, then tag and push: `git tag v0.2.0 && git push origin v0.2.0`.
3. The **Release** workflow builds x64 and ARM64 zips, checksums, and publishes the GitHub release.

By contributing you agree that your contributions are dual licensed under MIT OR Apache-2.0.
