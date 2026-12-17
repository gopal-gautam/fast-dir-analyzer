//! OS integration: drives, elevation, Explorer, Recycle Bin.

#[derive(Clone, Debug)]
pub struct Drive {
    /// e.g. `C:\`
    pub root: String,
    pub free: u64,
    pub total: u64,
}

/// Mounted drives with their free/total space.
#[cfg(windows)]
pub fn drives() -> Vec<Drive> {
    use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetLogicalDrives};
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .filter_map(|i| {
            let root = format!("{}:\\", (b'A' + i) as char);
            let w: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
            let (mut free, mut total) = (0u64, 0u64);
            let ok = unsafe {
                GetDiskFreeSpaceExW(w.as_ptr(), std::ptr::null_mut(), &mut total, &mut free)
            };
            (ok != 0).then_some(Drive { root, free, total })
        })
        .collect()
}

#[cfg(not(windows))]
pub fn drives() -> Vec<Drive> {
    vec![Drive {
        root: "/".into(),
        free: 0,
        total: 0,
    }]
}

pub fn is_elevated() -> bool {
    #[cfg(windows)]
    {
        crate::scan::privilege::is_elevated()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Relaunch elevated (UAC). Returns true if the new process started.
pub fn relaunch_as_admin() -> bool {
    #[cfg(windows)]
    {
        crate::scan::privilege::relaunch_as_admin()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Show `path` selected in Explorer (or open the folder on other systems).
pub fn open_in_explorer(path: &std::path::Path) {
    #[cfg(windows)]
    {
        let mut arg = std::ffi::OsString::from("/select,");
        arg.push(path.as_os_str());
        let _ = std::process::Command::new("explorer.exe").arg(arg).spawn();
    }
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open")
        .arg("-R")
        .arg(path)
        .spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open")
        .arg(path.parent().unwrap_or(path))
        .spawn();
}

/// Move a file or folder to the Recycle Bin.
#[cfg(windows)]
pub fn recycle(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SHFILEOPSTRUCTW,
        SHFileOperationW,
    };
    if std::fs::symlink_metadata(path).is_err() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no such file or folder",
        ));
    }
    let abs = std::path::absolute(path)?;
    // Double-NUL-terminated list with one entry.
    let from: Vec<u16> = abs.as_os_str().encode_wide().chain([0, 0]).collect();
    let mut op = SHFILEOPSTRUCTW {
        hwnd: std::ptr::null_mut(),
        wFunc: FO_DELETE,
        pFrom: from.as_ptr(),
        pTo: std::ptr::null(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT) as _,
        fAnyOperationsAborted: 0,
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: std::ptr::null(),
    };
    let r = unsafe { SHFileOperationW(&mut op) };
    if r != 0 || op.fAnyOperationsAborted != 0 {
        return Err(std::io::Error::other(format!(
            "Recycle Bin operation failed (code {r})"
        )));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn recycle(path: &std::path::Path) -> std::io::Result<()> {
    let _ = path;
    Err(std::io::Error::other(
        "Recycle Bin is only supported on Windows; use permanent delete",
    ))
}

/// Delete a file or folder tree permanently.
pub fn delete_permanent(path: &std::path::Path) -> std::io::Result<()> {
    let md = std::fs::symlink_metadata(path)?;
    if md.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn recycle_removes_file_and_folder() {
        let td = tempfile::tempdir().unwrap();
        let f = td.path().join("to-recycle.txt");
        std::fs::write(&f, b"bye").unwrap();
        recycle(&f).unwrap();
        assert!(!f.exists());
        let d = td.path().join("dir-to-recycle");
        std::fs::create_dir(&d).unwrap();
        std::fs::write(d.join("x"), b"x").unwrap();
        recycle(&d).unwrap();
        assert!(!d.exists());
        assert!(recycle(&td.path().join("missing")).is_err());
    }

    #[test]
    fn delete_permanent_removes_tree() {
        let td = tempfile::tempdir().unwrap();
        let d = td.path().join("gone");
        std::fs::create_dir_all(d.join("a")).unwrap();
        std::fs::write(d.join("a").join("f"), b"1").unwrap();
        delete_permanent(&d).unwrap();
        assert!(!d.exists());
    }

    #[test]
    fn system_drive_is_listed_with_space() {
        let sys = std::env::var("SystemDrive").unwrap() + "\\";
        let d = drives()
            .into_iter()
            .find(|d| d.root.eq_ignore_ascii_case(&sys))
            .unwrap();
        assert!(d.total > 0 && d.free <= d.total);
    }
}
