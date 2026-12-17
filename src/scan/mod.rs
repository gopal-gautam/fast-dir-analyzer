//! Scan engines and the event types they stream to the UI.

use std::time::Duration;

use crate::tree::Tree;

/// File attribute bits kept per file (`FileRec::attrs` / `FileEntry::attrs`).
pub mod fattr {
    pub const HIDDEN: u8 = 1;
    pub const SYSTEM: u8 = 2;
    pub const READONLY: u8 = 4;
    pub const REPARSE: u8 = 8;
    pub const COMPRESSED: u8 = 16;
    pub const SPARSE: u8 = 32;
    /// Set by the UI after the file was deleted.
    pub const REMOVED: u8 = 128;
}

/// Directory flag bits (`DirBatch::flags` / `DirNode::flags`).
pub mod dflag {
    /// Listing this directory failed; its contents are unknown.
    pub const ERROR: u8 = 1;
    /// Junction / symlink / mount point; not followed.
    pub const REPARSE: u8 = 2;
    /// The directory's own listing has arrived.
    pub const SCANNED: u8 = 4;
    /// Deleted by the user after the scan.
    pub const REMOVED: u8 = 8;
    pub const HIDDEN: u8 = 16;
    /// Skipped because its name is in the exclusion list.
    pub const EXCLUDED: u8 = 32;
}

/// One file found in a directory listing. Name is raw UTF-16.
#[derive(Clone, Debug, Default)]
pub struct FileRec {
    pub name: Vec<u16>,
    pub logical: u64,
    pub alloc: u64,
    /// Seconds since 1980-01-01 UTC (0 = unknown).
    pub modified: u32,
    pub attrs: u8,
}

/// A subdirectory discovered in a listing: (pre-allocated id, name, flags).
#[derive(Clone, Debug, Default)]
pub struct SubDir {
    pub id: u32,
    pub name: Vec<u16>,
    pub modified: u32,
    pub flags: u8,
}

/// The complete listing of one directory.
///
/// A parent's batch is always sent before any of its children's batches.
#[derive(Clone, Debug, Default)]
pub struct DirBatch {
    pub id: u32,
    /// `u32::MAX` for the scan root.
    pub parent: u32,
    /// Only used for the root; other names come from the parent's `subdirs`.
    pub name: Vec<u16>,
    pub subdirs: Vec<SubDir>,
    pub files: Vec<FileRec>,
    /// Extra flags to OR into the directory (e.g. `dflag::ERROR`).
    pub flags: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    /// Native `NtQueryDirectoryFile` parallel walker (Windows).
    Walk,
    /// Portable `std::fs` parallel walker.
    WalkStd,
    /// NTFS Master File Table reader (Windows, elevated).
    Mft,
}

impl Engine {
    pub fn label(self) -> &'static str {
        match self {
            Engine::Walk => "Native walk",
            Engine::WalkStd => "Portable walk",
            Engine::Mft => "NTFS MFT",
        }
    }
}

pub enum ScanEvent {
    Batch(DirBatch),
    Error { path: String, code: u32 },
    /// Coarse progress for engines that cannot stream a live tree (MFT).
    Progress { done: u64, total: u64 },
    /// A fully built tree (MFT engine).
    Bulk(Box<Tree>),
    Done { elapsed: Duration, engine: Engine, note: String },
}
