//! Starting other programs (ffmpeg, yt-dlp, ...), and other places where
//! Windows needs its own handling.
//!
//! On Windows the player is a window app, and each console program it
//! starts would flash its own console window. `command` asks Windows not
//! to make one.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub use casting::command;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// The user's home folder on Linux, macOS, and Windows.
pub fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(p) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(p));
        }
        if let (Some(drive), Some(path)) = (
            std::env::var_os("HOMEDRIVE").filter(|v| !v.is_empty()),
            std::env::var_os("HOMEPATH").filter(|v| !v.is_empty()),
        ) {
            let mut full = drive;
            full.push(path);
            return Some(PathBuf::from(full));
        }
    }
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// A standard user folder (`Videos`, `Music`, ...), respecting Linux XDG
/// `user-dirs.dirs`, macOS standard names (`Movies`), and Windows `%USERPROFILE%`.
pub fn user_dir(xdg_key: &str, linux_name: &str, macos_name: &str, windows_name: &str) -> Option<PathBuf> {
    let home = home_dir()?;
    #[cfg(target_os = "linux")]
    {
        let cfg = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".config"));
        if let Ok(text) = std::fs::read_to_string(cfg.join("user-dirs.dirs")) {
            for line in text.lines() {
                if let Some(rest) = line.trim().strip_prefix(&format!("{xdg_key}=")) {
                    let raw = rest.trim().trim_matches('"');
                    let path = raw
                        .strip_prefix("$HOME/")
                        .map(|p| home.join(p))
                        .unwrap_or_else(|| PathBuf::from(raw));
                    if path.is_dir() {
                        return Some(path);
                    }
                }
            }
        }
        let _ = (macos_name, windows_name);
        Some(home.join(linux_name))
    }
    #[cfg(target_os = "macos")]
    {
        let _ = (xdg_key, linux_name, windows_name);
        Some(home.join(macos_name))
    }
    #[cfg(windows)]
    {
        let _ = (xdg_key, linux_name, macos_name);
        Some(home.join(windows_name))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = (xdg_key, macos_name, windows_name);
        Some(home.join(linux_name))
    }
}

pub fn videos_dir() -> Option<PathBuf> {
    user_dir("XDG_VIDEOS_DIR", "Videos", "Movies", "Videos")
}

pub fn music_dir() -> Option<PathBuf> {
    user_dir("XDG_MUSIC_DIR", "Music", "Music", "Music")
}

/// Write `data` to `path` atomically via a unique temporary file in the same
/// directory. When `private` is true, Unix files are created with mode `0600`
/// from the start (no world-readable TOCTOU window).
pub fn atomic_write(path: &Path, data: &[u8], private: bool) -> std::io::Result<()> {
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(d) = dir {
        std::fs::create_dir_all(d)?;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    let pid = std::process::id();
    let parent = dir.unwrap_or_else(|| Path::new("."));

    let (tmp, mut file) = loop {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{name}.{pid}.{seq}.tmp"));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            if private {
                opts.mode(0o600);
            }
        }
        #[cfg(not(unix))]
        let _ = private;
        match opts.open(&candidate) {
            Ok(f) => break (candidate, f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };

    let write_res = file.write_all(data).and_then(|()| file.flush());
    drop(file);
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }

    #[cfg(windows)]
    {
        let mut last_err = None;
        for attempt in 0..5u32 {
            match std::fs::rename(&tmp, path) {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && attempt < 4 => {
                    last_err = Some(e);
                    std::thread::sleep(std::time::Duration::from_millis(15 * u64::from(attempt + 1)));
                }
                Err(e) => {
                    last_err = Some(e);
                    break;
                }
            }
        }
        let _ = std::fs::remove_file(&tmp);
        Err(last_err.unwrap_or_else(|| std::io::Error::other("rename failed")))
    }
    #[cfg(not(windows))]
    {
        if let Err(e) = std::fs::rename(&tmp, path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        Ok(())
    }
}

/// Make a single filename component safe across Linux, macOS, and Windows
/// (strips path separators, control characters, Windows illegal characters,
/// leading/trailing dots and spaces, and prefixes Windows reserved device names).
pub fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches(|c| c == '.' || c == ' ').trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let stem = trimmed.split('.').next().unwrap_or(trimmed);
    let upper = stem.to_ascii_uppercase();
    let reserved = matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if reserved {
        format!("_{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

/// Whether `path` is a regular executable file (checks execute bits on Unix).
pub fn is_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Available disk space in bytes on the filesystem containing `path`.
pub fn free_bytes(path: &Path) -> Option<u64> {
    let mut probe = path;
    while !probe.exists() {
        probe = probe.parent()?;
    }
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let c = CString::new(probe.as_os_str().as_bytes()).ok()?;
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        // SAFETY: `c` is NUL-terminated and `st` is valid writable storage.
        let rc = unsafe { libc::statvfs(c.as_ptr(), &raw mut st) };
        if rc != 0 {
            return None;
        }
        let frsize = if st.f_frsize > 0 {
            st.f_frsize as u64
        } else {
            st.f_bsize as u64
        };
        (st.f_bavail as u64).checked_mul(frsize)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        unsafe extern "system" {
            fn GetDiskFreeSpaceExW(
                lpDirectoryName: *const u16,
                lpFreeBytesAvailableToCaller: *mut u64,
                lpTotalNumberOfBytes: *mut u64,
                lpTotalNumberOfFreeBytes: *mut u64,
            ) -> i32;
        }
        let wide: Vec<u16> = probe
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut avail = 0u64;
        // SAFETY: `wide` is NUL-terminated UTF-16 and `avail` is valid.
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &raw mut avail,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(avail)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = probe;
        None
    }
}

/// Local time formatted as `YYYY-MM-DD HH-MM` without spawning external `date`.
pub fn local_stamp_ymd_hm() -> Option<String> {
    #[cfg(unix)]
    {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs() as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        // SAFETY: `secs` and `tm` are valid pointers; `localtime_r` is thread-safe.
        let ptr = unsafe { libc::localtime_r(&raw const secs, &raw mut tm) };
        if ptr.is_null() {
            return None;
        }
        Some(format!(
            "{:04}-{:02}-{:02} {:02}-{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min
        ))
    }
    #[cfg(windows)]
    {
        #[repr(C)]
        struct SystemTime {
            year: u16,
            month: u16,
            day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            milliseconds: u16,
        }
        unsafe extern "system" {
            fn GetLocalTime(lpSystemTime: *mut SystemTime);
        }
        let mut st = SystemTime {
            year: 0,
            month: 0,
            day_of_week: 0,
            day: 0,
            hour: 0,
            minute: 0,
            second: 0,
            milliseconds: 0,
        };
        // SAFETY: `st` is valid writable storage matching Win32 SYSTEMTIME.
        unsafe { GetLocalTime(&raw mut st) };
        Some(format!(
            "{:04}-{:02}-{:02} {:02}-{:02}",
            st.year, st.month, st.day, st.hour, st.minute
        ))
    }
    #[cfg(not(any(unix, windows)))]
    {
        None
    }
}

/// Remove the current working directory from Windows' default DLL search order
/// to prevent DLL search-order hijacking when opening files from untrusted folders.
pub fn harden_dll_search_order() {
    #[cfg(windows)]
    {
        const LOAD_LIBRARY_SEARCH_APPLICATION_DIR: u32 = 0x0000_0200;
        const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;
        unsafe extern "system" {
            fn SetDefaultDllDirectories(DirectoryFlags: u32) -> i32;
        }
        // SAFETY: standard Kernel32 API with documented search flags.
        unsafe {
            SetDefaultDllDirectories(
                LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            );
        }
    }
}

/// `path` in full. Elsewhere symlinks are resolved too; on Windows that
/// would give the `\\?\C:\...` form, which people don't recognise and
/// some programs don't accept.
pub fn full_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    let full = std::path::absolute(path);
    #[cfg(not(windows))]
    let full = std::fs::canonicalize(path);
    full.unwrap_or_else(|_| path.to_path_buf())
}

/// Files copied in the file manager (Ctrl+C in Explorer). Windows keeps
/// them as a file list, not as text; macOS gives text, which the
/// open-location dialog reads. Linux: `copied_files` in main.rs.
#[cfg(windows)]
pub fn clipboard_files() -> Vec<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    };
    use windows_sys::Win32::UI::Shell::DragQueryFileW;
    const CF_HDROP: u32 = 15;
    let mut out = Vec::new();
    // SAFETY: the list is only read while the clipboard is open, and each
    // name is copied into a buffer of the length Windows reported.
    unsafe {
        if IsClipboardFormatAvailable(CF_HDROP) == 0 || OpenClipboard(std::ptr::null_mut()) == 0 {
            return out;
        }
        let list = GetClipboardData(CF_HDROP);
        if !list.is_null() {
            let count = DragQueryFileW(list, u32::MAX, std::ptr::null_mut(), 0);
            for i in 0..count {
                let len = DragQueryFileW(list, i, std::ptr::null_mut(), 0);
                if len == 0 || len == u32::MAX {
                    continue;
                }
                let mut name = vec![0u16; len as usize + 1];
                let got = DragQueryFileW(list, i, name.as_mut_ptr(), name.len() as u32);
                if got == 0 {
                    continue;
                }
                name.truncate(got as usize);
                if !name.is_empty() {
                    out.push(PathBuf::from(std::ffi::OsString::from_wide(&name)));
                }
            }
        }
        CloseClipboard();
    }
    out
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn clipboard_files() -> Vec<PathBuf> {
    Vec::new()
}

/// Whether the player runs as administrator. Windows then blocks files
/// dragged from Explorer (a normal-user program) onto its windows.
#[cfg(windows)]
pub fn elevated() -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    // SAFETY: plain Win32 calls on our own process token, closed after use.
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut info = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            (&raw mut info).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        );
        CloseHandle(token);
        ok != 0 && info.TokenIsElevated != 0
    }
}

#[cfg(not(windows))]
pub fn elevated() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    /// Every program the player starts goes through `command`: a plain
    /// `Command::new` would flash a console window on Windows.
    #[test]
    fn all_programs_start_without_a_console() {
        fn scan(dir: &Path, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    scan(&path, found);
                } else if path.extension().is_some_and(|e| e == "rs")
                    && !path.ends_with("process.rs")
                {
                    let text = std::fs::read_to_string(&path).unwrap();
                    for (n, line) in text.lines().enumerate() {
                        if line.contains("Command::new(") {
                            found.push(format!("{}:{}", path.display(), n + 1));
                        }
                    }
                }
            }
        }
        let mut found = Vec::new();
        scan(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut found,
        );
        assert!(found.is_empty(), "use crate::process::command at {found:?}");
    }
}
