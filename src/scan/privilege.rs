//! Elevation and volume queries (Windows).

use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows_sys::Win32::Storage::FileSystem::{GetVolumeInformationW, GetVolumePathNameW};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn from_wide(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

/// True if this process runs with an elevated (administrator) token.
pub fn is_elevated() -> bool {
    unsafe {
        let mut token: HANDLE = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut el = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            (&mut el as *mut TOKEN_ELEVATION).cast(),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        );
        CloseHandle(token);
        ok != 0 && el.TokenIsElevated != 0
    }
}

/// Mount point that contains `path`, e.g. `C:\` (always ends with a backslash).
pub fn volume_root(path: &Path) -> Option<String> {
    let abs = std::path::absolute(path).ok()?;
    let p = wide(abs.as_os_str());
    let mut buf = [0u16; 1024];
    let ok = unsafe { GetVolumePathNameW(p.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    (ok != 0).then(|| from_wide(&buf))
}

/// File system name of the volume mounted at `root` (e.g. `"NTFS"`).
pub fn volume_fs(root: &str) -> Option<String> {
    let r = wide(std::ffi::OsStr::new(root));
    let mut fs = [0u16; 64];
    let ok = unsafe {
        GetVolumeInformationW(
            r.as_ptr(),
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            fs.as_mut_ptr(),
            fs.len() as u32,
        )
    };
    (ok != 0).then(|| from_wide(&fs))
}

/// True if `path` is itself a volume root such as `C:\`.
pub fn is_volume_root(path: &Path) -> bool {
    let Some(root) = volume_root(path) else {
        return false;
    };
    let Ok(abs) = std::path::absolute(path) else {
        return false;
    };
    let mut a = abs.to_string_lossy().replace('/', "\\");
    if !a.ends_with('\\') {
        a.push('\\');
    }
    a.eq_ignore_ascii_case(&root)
}

/// Start a new elevated copy of this program (UAC prompt). Returns true if it launched.
pub fn relaunch_as_admin() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let verb = wide(std::ffi::OsStr::new("runas"));
    let file = wide(exe.as_os_str());
    let r = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            ptr::null(),
            ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    r as usize > 32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_drive_is_ntfs_volume_root() {
        let sys = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into()) + "\\";
        assert!(is_volume_root(Path::new(&sys)));
        assert_eq!(volume_fs(&sys).as_deref(), Some("NTFS"));
        let win = std::env::var("windir").unwrap();
        assert!(!is_volume_root(Path::new(&win)));
        assert!(
            volume_root(Path::new(&win))
                .unwrap()
                .eq_ignore_ascii_case(&sys)
        );
    }
}
