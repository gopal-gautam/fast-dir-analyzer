//! Portable lister built on `std::fs` (used on non-Windows, and as an option on Windows).

use std::fs;
use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use super::driver::{Listing, RawDir};
use super::{FileRec, fattr};

const UNIX_1980: u64 = 315_532_800;

fn secs_1980(t: io::Result<SystemTime>) -> u32 {
    t.ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs().saturating_sub(UNIX_1980).min(u32::MAX as u64) as u32)
        .unwrap_or(0)
}

#[cfg(windows)]
fn wide(name: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    name.encode_wide().collect()
}

#[cfg(not(windows))]
fn wide(name: &std::ffi::OsStr) -> Vec<u16> {
    name.to_string_lossy().encode_utf16().collect()
}

/// List one directory with `std::fs`. On Windows the entry metadata comes from the
/// directory enumeration itself; elsewhere it costs one `lstat` per entry.
pub fn list(path: &Path) -> io::Result<Listing> {
    let mut out = Listing::default();
    for entry in fs::read_dir(path)? {
        let Ok(e) = entry else { continue };
        let Ok(md) = e.metadata() else { continue };
        let name = e.file_name();
        let (is_dir, attrs, alloc) = classify(&e, &md, &name);
        let modified = secs_1980(md.modified());
        if is_dir {
            out.dirs.push(RawDir {
                name: wide(&name),
                modified,
                attrs,
            });
        } else {
            out.files.push(FileRec {
                name: wide(&name),
                logical: md.len(),
                alloc,
                modified,
                attrs,
            });
        }
    }
    Ok(out)
}

#[cfg(windows)]
fn classify(_e: &fs::DirEntry, md: &fs::Metadata, _name: &std::ffi::OsStr) -> (bool, u8, u64) {
    use std::os::windows::fs::MetadataExt;
    let a = md.file_attributes();
    let attrs = win_attrs(a);
    // std does not expose the allocation size; approximate with 4 KiB clusters.
    let alloc = md.len().div_ceil(4096) * 4096;
    (a & 0x10 != 0, attrs, alloc)
}

/// Map Win32 `FILE_ATTRIBUTE_*` bits to `fattr` bits.
#[cfg(windows)]
pub fn win_attrs(a: u32) -> u8 {
    let mut r = 0;
    if a & 0x2 != 0 {
        r |= fattr::HIDDEN;
    }
    if a & 0x4 != 0 {
        r |= fattr::SYSTEM;
    }
    if a & 0x1 != 0 {
        r |= fattr::READONLY;
    }
    if a & 0x400 != 0 {
        r |= fattr::REPARSE;
    }
    if a & 0x800 != 0 {
        r |= fattr::COMPRESSED;
    }
    if a & 0x200 != 0 {
        r |= fattr::SPARSE;
    }
    r
}

#[cfg(not(windows))]
fn classify(e: &fs::DirEntry, md: &fs::Metadata, name: &std::ffi::OsStr) -> (bool, u8, u64) {
    use std::os::unix::fs::MetadataExt;
    let mut attrs = 0;
    if name.to_string_lossy().starts_with('.') {
        attrs |= fattr::HIDDEN;
    }
    let ft = md.file_type();
    let mut is_dir = ft.is_dir();
    if ft.is_symlink() {
        attrs |= fattr::REPARSE;
        is_dir = fs::metadata(e.path()).map(|m| m.is_dir()).unwrap_or(false);
    }
    (is_dir, attrs, md.blocks() * 512)
}
