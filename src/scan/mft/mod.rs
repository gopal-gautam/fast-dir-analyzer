//! NTFS Master File Table engine (Windows, elevated).
//!
//! Reads `$MFT` straight from the volume in large sequential chunks on one thread,
//! parses chunks on all cores, merges the compact results and builds the tree.

use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::fs::File;
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};

use crossbeam_channel::{Sender, bounded};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    GetFileInformationByHandle,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{FSCTL_GET_NTFS_VOLUME_DATA, NTFS_VOLUME_DATA_BUFFER};

use super::privilege::{is_elevated, is_volume_root, volume_fs, volume_root};
use super::{ScanEvent, ScanOptions};

pub mod build;
pub mod record;
pub mod runs;

use build::{BuildOpts, Builder, ChunkOut};
use record::{ParsedRecord, parse};

const ROOT_RECORD: u64 = 5;
const CHUNK_BYTES: usize = 8 << 20;

/// `Ok(device path)` (e.g. `\\.\C:`) if the MFT engine can serve this scan, else why not.
pub fn eligibility(opts: &ScanOptions) -> Result<String, String> {
    if !is_elevated() {
        return Err("not running as administrator".into());
    }
    let vol = volume_root(&opts.root).ok_or("cannot determine the volume")?;
    match volume_fs(&vol) {
        Some(fs) if fs == "NTFS" => {}
        Some(fs) => return Err(format!("{fs} volume, not NTFS")),
        None => return Err("cannot read the volume's file system".into()),
    }
    let b = vol.as_bytes();
    if vol.len() != 3 || !b[0].is_ascii_alphabetic() || &vol[1..] != ":\\" {
        return Err("volume has no drive letter".into());
    }
    if !opts.mft_for_subfolders && !is_volume_root(&opts.root) {
        return Err("folder is not a drive root".into());
    }
    Ok(format!(r"\\.\{}", &vol[..2]))
}

/// A heap buffer aligned for unbuffered volume reads.
struct AlignedBuf {
    ptr: NonNull<u8>,
    len: usize,
}
unsafe impl Send for AlignedBuf {}
impl AlignedBuf {
    fn new(len: usize) -> Self {
        let layout = Layout::from_size_align(len, 4096).unwrap();
        let ptr = NonNull::new(unsafe { alloc_zeroed(layout) }).expect("out of memory");
        AlignedBuf { ptr, len }
    }
    fn as_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) }
    }
}
impl Drop for AlignedBuf {
    fn drop(&mut self) {
        unsafe {
            dealloc(
                self.ptr.as_ptr(),
                Layout::from_size_align(self.len, 4096).unwrap(),
            )
        };
    }
}

fn read_exact_at(f: &File, buf: &mut [u8], mut off: u64) -> Result<(), String> {
    let mut done = 0;
    while done < buf.len() {
        let n = f
            .seek_read(&mut buf[done..], off)
            .map_err(|e| format!("volume read failed: {e}"))?;
        if n == 0 {
            return Err("unexpected end of volume".into());
        }
        done += n;
        off += n as u64;
    }
    Ok(())
}

fn volume_data(f: &File) -> Result<NTFS_VOLUME_DATA_BUFFER, String> {
    let mut vd: NTFS_VOLUME_DATA_BUFFER = unsafe { std::mem::zeroed() };
    let mut ret = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            f.as_raw_handle(),
            FSCTL_GET_NTFS_VOLUME_DATA,
            std::ptr::null(),
            0,
            (&mut vd as *mut NTFS_VOLUME_DATA_BUFFER).cast(),
            std::mem::size_of::<NTFS_VOLUME_DATA_BUFFER>() as u32,
            &mut ret,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(format!(
            "FSCTL_GET_NTFS_VOLUME_DATA failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(vd)
}

/// MFT record number and volume serial of a directory (for subfolder scans).
/// Links are refused: their target may live on another volume.
fn record_of(path: &std::path::Path) -> Result<(u64, u32), String> {
    use std::os::windows::fs::MetadataExt;
    let md = std::fs::symlink_metadata(path).map_err(|e| format!("cannot open folder: {e}"))?;
    if md.file_attributes() & 0x400 != 0 {
        // FILE_ATTRIBUTE_REPARSE_POINT
        return Err("folder is a junction or link".into());
    }
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(0x0200_0000) // FILE_FLAG_BACKUP_SEMANTICS (needed for directories)
        .open(path)
        .map_err(|e| format!("cannot open folder: {e}"))?;
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut info) } == 0 {
        return Err("cannot read folder id".into());
    }
    let rec = (((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64) & 0xFFFF_FFFF_FFFF;
    Ok((rec, info.dwVolumeSerialNumber))
}

/// Run the MFT engine. `Err` means the caller should fall back to the walker;
/// a cancelled scan returns `Ok` without a tree.
pub fn scan(opts: &ScanOptions, tx: &Sender<ScanEvent>, cancel: &AtomicBool) -> Result<(), String> {
    let device = eligibility(opts)?;
    let root = if is_volume_root(&opts.root) {
        None
    } else {
        Some(record_of(&opts.root)?)
    };
    let vol = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .open(&device)
        .map_err(|e| format!("cannot open {device}: {e}"))?;
    let vd = volume_data(&vol)?;
    let root_rec = match root {
        None => ROOT_RECORD,
        Some((rec, serial)) if serial == vd.VolumeSerialNumber as u32 => rec,
        Some(_) => return Err("folder is on a different volume".into()),
    };
    let cluster = vd.BytesPerCluster as u64;
    let rec_size = vd.BytesPerFileRecordSegment as usize;
    let sector = vd.BytesPerSector as usize;
    if cluster == 0 || rec_size == 0 || sector == 0 {
        return Err("invalid NTFS volume geometry".into());
    }

    // Record 0 describes where $MFT itself lives.
    let mut first = AlignedBuf::new((cluster as usize).max(rec_size).next_multiple_of(4096));
    read_exact_at(&vol, first.as_mut(), vd.MftStartLcn as u64 * cluster)?;
    let mut rec0 = first.as_mut()[..rec_size].to_vec();
    drop(first);
    // Volume reads must be sector-aligned; 4096 covers 512 and 4K sectors.
    let mut read = |off: u64, len: usize| -> Option<Vec<u8>> {
        let start = off & !4095;
        let end = (off + len as u64).next_multiple_of(4096);
        let mut b = AlignedBuf::new((end - start) as usize);
        read_exact_at(&vol, b.as_mut(), start).ok()?;
        let s = (off - start) as usize;
        Some(b.as_mut()[s..s + len].to_vec())
    };
    let geo = runs::Geometry {
        cluster,
        rec_size,
        sector,
    };
    let ext = runs::mft_extents(&mut rec0, &geo, &mut read)?;
    let mft_bytes = vd.MftValidDataLength as u64;
    if ext.clusters_covered * cluster < mft_bytes {
        return Err("$MFT run list is incomplete".into());
    }
    let total = mft_bytes / rec_size as u64;

    let chunk = (CHUNK_BYTES as u64 / cluster).max(1) * cluster;
    let chunk = chunk.next_multiple_of(rec_size as u64) as usize;
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(2, 32);

    let (work_tx, work_rx) = bounded::<(u64, AlignedBuf, usize)>(workers * 2);
    let (free_tx, free_rx) = bounded::<AlignedBuf>(workers * 2 + 2);
    let (out_tx, out_rx) = bounded::<(u64, ChunkOut)>(workers * 2);
    for _ in 0..workers * 2 + 2 {
        free_tx.send(AlignedBuf::new(chunk)).unwrap();
    }

    let builder = std::thread::scope(|s| -> Result<Option<Builder>, String> {
        for _ in 0..workers {
            let (work_rx, out_tx, free_tx) = (work_rx.clone(), out_tx.clone(), free_tx.clone());
            s.spawn(move || {
                let mut p = ParsedRecord::default();
                for (first_rec, mut buf, len) in work_rx {
                    let mut out = ChunkOut::default();
                    let data = &mut buf.as_mut()[..len];
                    for (i, r) in data.chunks_exact_mut(rec_size).enumerate() {
                        if parse(r, first_rec + i as u64, sector, &mut p) {
                            out.push(&p);
                        }
                    }
                    let n = (len / rec_size) as u64;
                    let _ = free_tx.send(buf);
                    if out_tx.send((n, out)).is_err() {
                        return;
                    }
                }
            });
        }
        drop(work_rx);
        drop(out_tx);
        let merger = s.spawn(move || {
            let mut b = Builder::new(total);
            let mut done = 0u64;
            for (n, c) in out_rx {
                done += n;
                b.merge(c);
                let _ = tx.send(ScanEvent::Progress { done, total });
            }
            b
        });

        // Reader: walk $MFT's extents in VCN order.
        let mut vcn_bytes = 0u64;
        'runs: for &(lcn, clusters) in &ext.runs {
            let mut disk = lcn as u64 * cluster;
            let mut left = (clusters * cluster).min(mft_bytes.saturating_sub(vcn_bytes));
            while left > 0 {
                if cancel.load(Ordering::Relaxed) {
                    break 'runs;
                }
                let len = (left as usize).min(chunk);
                let mut buf = free_rx.recv().expect("buffer pool");
                read_exact_at(&vol, &mut buf.as_mut()[..len], disk)?;
                let first_rec = vcn_bytes / rec_size as u64;
                if work_tx.send((first_rec, buf, len)).is_err() {
                    break 'runs;
                }
                disk += len as u64;
                vcn_bytes += len as u64;
                left -= len as u64;
            }
            if vcn_bytes >= mft_bytes {
                break;
            }
        }
        drop(work_tx);
        let b = merger.join().map_err(|_| "MFT merge thread panicked")?;
        Ok((!cancel.load(Ordering::Relaxed)).then_some(b))
    })?;

    let Some(builder) = builder else {
        return Ok(());
    };
    let bo = BuildOpts {
        include_hidden: opts.include_hidden,
        dedup_hardlinks: opts.dedup_hardlinks,
        excluded: opts.excluded.iter().map(|e| e.to_lowercase()).collect(),
        keep_files: !opts.low_memory,
    };
    let tree = builder.build(root_rec, &opts.root.to_string_lossy(), &bo)?;
    let _ = tx.send(ScanEvent::Bulk(Box::new(tree)));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_roots_are_refused_for_mft() {
        // A junction can point at another volume; its target's record number
        // would then be looked up in the wrong MFT.
        let td = tempfile::tempdir().unwrap();
        let target = td.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let link = td.path().join("link");
        let ok = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "mklink /J failed");
        assert!(record_of(&target).is_ok());
        let err = record_of(&link).unwrap_err();
        assert!(err.contains("link"), "{err}");
    }
}
