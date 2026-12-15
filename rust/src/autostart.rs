//! "Start with Windows" via the per-user Run key:
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` value `Firemin`.
//! No admin rights needed; removing the value fully undoes it.

use std::ffi::OsString;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::WIN32_ERROR;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
};

const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "Firemin";
const ERROR_SUCCESS: WIN32_ERROR = 0;
const ERROR_FILE_NOT_FOUND: WIN32_ERROR = 2;

fn to_wide(s: &str) -> Vec<u16> {
    OsString::from(s).encode_wide().chain(std::iter::once(0)).collect()
}

/// The command line stored in the Run value, e.g.
/// `"C:\Apps\firemin-tray.exe" --tray`.
pub fn command_for(exe: &Path) -> String {
    format!("\"{}\" --tray", exe.display())
}

/// Prefer the no-console `firemin-tray.exe` sitting next to the current
/// executable (avoids a console flash at login); fall back to ourselves.
pub fn target_exe() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let tray = dir.join("firemin-tray.exe");
            if tray.is_file() {
                let is_tray_bin = exe
                    .file_name()
                    .map(|n| n.eq_ignore_ascii_case("firemin-tray.exe"))
                    .unwrap_or(false);
                if !is_tray_bin {
                    return tray;
                }
                return exe;
            }
        }
        exe
    } else {
        PathBuf::from("firemin-tray.exe")
    }
}

fn open_run_key(access: u32) -> Result<HKEY, String> {
    let subkey = to_wide(RUN_SUBKEY);
    let mut hkey: HKEY = std::ptr::null_mut();
    let rc = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            access,
            &mut hkey,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(format!("RegOpenKeyExW(Run): error {}", rc));
    }
    Ok(hkey)
}

/// True when the Run value exists and is non-empty.
pub fn is_enabled() -> bool {
    let Ok(hkey) = open_run_key(KEY_QUERY_VALUE) else {
        return false;
    };
    let name = to_wide(VALUE_NAME);
    let mut size: u32 = 0;
    let rc = unsafe {
        RegQueryValueExW(
            hkey,
            name.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    unsafe { RegCloseKey(hkey) };
    rc == ERROR_SUCCESS && size > 2 // at least one UTF-16 char + NUL
}

/// Install or remove the Run value. When enabling, the stored command
/// targets `target_exe()` unless `exe` overrides it.
pub fn set_enabled(enable: bool, exe: Option<&Path>) -> Result<(), String> {
    let hkey = open_run_key(KEY_SET_VALUE)?;
    let result = (|| -> Result<(), String> {
        let name = to_wide(VALUE_NAME);
        if enable {
            let exe_path = exe.map(|p| p.to_path_buf()).unwrap_or_else(target_exe);
            let cmd = command_for(&exe_path);
            let wide = to_wide(&cmd);
            let bytes = unsafe {
                std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2)
            };
            let rc = unsafe {
                RegSetValueExW(
                    hkey,
                    name.as_ptr(),
                    0,
                    REG_SZ,
                    bytes.as_ptr(),
                    bytes.len() as u32,
                )
            };
            if rc != ERROR_SUCCESS {
                return Err(format!("RegSetValueExW(Firemin): error {}", rc));
            }
        } else {
            let rc = unsafe { RegDeleteValueW(hkey, name.as_ptr()) };
            if rc != ERROR_SUCCESS && rc != ERROR_FILE_NOT_FOUND {
                return Err(format!("RegDeleteValueW(Firemin): error {}", rc));
            }
        }
        Ok(())
    })();
    unsafe { RegCloseKey(hkey) };
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_is_quoted_with_tray_flag() {
        assert_eq!(
            command_for(Path::new(r"C:\Apps\firemin-tray.exe")),
            r#""C:\Apps\firemin-tray.exe" --tray"#
        );
    }

    #[test]
    fn wide_is_nul_terminated() {
        assert_eq!(to_wide("AB"), vec![65u16, 66, 0]);
    }
}
