//! Native Windows lister: one `NtQueryDirectoryFile` call returns names, attributes,
//! logical size, allocation size and timestamps for many entries at once, so no
//! per-file system call is ever made.

use std::cell::RefCell;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr;
use std::sync::Mutex;

use rustc_hash::FxHashSet;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_DIRECTORY_INFORMATION, FILE_ID_BOTH_DIR_INFORMATION, FileDirectoryInformation,
    FileIdBothDirectoryInformation, NtQueryDirectoryFile,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE, RtlNtStatusToDosError,
    STATUS_NO_MORE_FILES,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, SYNCHRONIZE,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

use super::driver::{Listing, RawDir};
use super::walk_std::win_attrs;
use crate::scan::FileRec;
use crate::util::filetime_to_1980;

const BUF_BYTES: usize = 256 * 1024;
const SHARDS: usize = 64;

thread_local! {
    static BUF: RefCell<Vec<u64>> = RefCell::new(vec![0u64; BUF_BYTES / 8]);
}

/// Lister with optional hard-link de-duplication (by NTFS file id).
pub struct NativeLister {
    seen: Option<Vec<Mutex<FxHashSet<u64>>>>,
}

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

impl NativeLister {
    pub fn new(dedup_hardlinks: bool) -> Self {
        let seen = dedup_hardlinks.then(|| {
            (0..SHARDS)
                .map(|_| Mutex::new(FxHashSet::default()))
                .collect()
        });
        NativeLister { seen }
    }

    /// True the first time a file id is seen (always true without de-duplication).
    fn first_sighting(&self, file_id: u64) -> bool {
        match &self.seen {
            None => true,
            Some(shards) => {
                let s = (file_id.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 58) as usize % SHARDS;
                shards[s].lock().unwrap().insert(file_id)
            }
        }
    }

    pub fn list(&self, path: &Path) -> io::Result<Listing> {
        let mut wpath: Vec<u16> = path.as_os_str().encode_wide().collect();
        wpath.push(0);
        let h = unsafe {
            CreateFileW(
                wpath.as_ptr(),
                FILE_LIST_DIRECTORY | SYNCHRONIZE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::from_raw_os_error(
                unsafe { GetLastError() } as i32
            ));
        }
        let h = Handle(h);
        BUF.with(|b| self.query_all(&h, &mut b.borrow_mut()))
    }

    fn query_all(&self, h: &Handle, buf: &mut [u64]) -> io::Result<Listing> {
        let mut out = Listing::default();
        let class = if self.seen.is_some() {
            FileIdBothDirectoryInformation
        } else {
            FileDirectoryInformation
        };
        let mut first = true;
        loop {
            let mut iosb: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
            let status = unsafe {
                NtQueryDirectoryFile(
                    h.0,
                    ptr::null_mut(),
                    None,
                    ptr::null(),
                    &mut iosb,
                    buf.as_mut_ptr().cast(),
                    (buf.len() * 8) as u32,
                    class,
                    0,
                    ptr::null(),
                    first as u8,
                )
            };
            first = false;
            if status == STATUS_NO_MORE_FILES {
                break;
            }
            if status < 0 {
                let code = unsafe { RtlNtStatusToDosError(status) };
                return Err(io::Error::from_raw_os_error(code as i32));
            }
            if iosb.Information == 0 {
                break;
            }
            unsafe { self.parse(buf.as_ptr().cast(), &mut out) };
        }
        Ok(out)
    }

    /// Walk the `NextEntryOffset` chain of one filled buffer.
    unsafe fn parse(&self, base: *const u8, out: &mut Listing) {
        let mut p = base;
        loop {
            // Both info classes share the same header layout up to FileNameLength.
            let e = unsafe { &*(p as *const FILE_DIRECTORY_INFORMATION) };
            let (name_ptr, file_id) = if self.seen.is_some() {
                let x = unsafe { &*(p as *const FILE_ID_BOTH_DIR_INFORMATION) };
                (x.FileName.as_ptr(), x.FileId as u64)
            } else {
                (e.FileName.as_ptr(), 0)
            };
            let name =
                unsafe { std::slice::from_raw_parts(name_ptr, e.FileNameLength as usize / 2) };
            let is_dot = name == [b'.' as u16] || name == [b'.' as u16, b'.' as u16];
            if !is_dot {
                let attrs = win_attrs(e.FileAttributes);
                let modified = filetime_to_1980(e.LastWriteTime);
                if e.FileAttributes & 0x10 != 0 {
                    out.dirs.push(RawDir {
                        name: name.to_vec(),
                        modified,
                        attrs,
                    });
                } else if self.first_sighting(file_id) {
                    out.files.push(FileRec {
                        name: name.to_vec(),
                        logical: e.EndOfFile as u64,
                        alloc: e.AllocationSize as u64,
                        modified,
                        attrs,
                    });
                }
            }
            if e.NextEntryOffset == 0 {
                break;
            }
            p = unsafe { p.add(e.NextEntryOffset as usize) };
        }
    }
}
