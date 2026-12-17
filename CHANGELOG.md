# Changelog

All notable changes to this project are documented here.
The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.0] - 2026-12-17

### Added

- NTFS Master File Table engine for whole-drive scans when running as Administrator,
  including fragmented MFTs (4.7M files on C: in about 10 s).
- Parallel work-stealing folder walker using `NtQueryDirectoryFile` (no per-file system calls).
- Portable `std::fs` walker for other platforms.
- Live, size-sorted folder tree with % of parent, file and folder counts, and modified dates.
- Treemap, file-type breakdown and largest-files panels, computed on demand.
- On-disk vs file-size display toggle without rescanning.
- Context menu: open in Explorer, copy path, scan folder, delete to Recycle Bin or permanently.
- CSV export of folder sizes.
- Settings: engine choice, threads, hidden/system files, link following, hard-link
  de-duplication, excluded folder names, low-memory mode, panels, theme.
- Headless `--bench` mode for performance measurements (`--dedup` counts hard links once).

[Unreleased]: https://github.com/gopal-gautam/fast-dir-analyzer/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/gopal-gautam/fast-dir-analyzer/releases/tag/v0.1.0
