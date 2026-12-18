//! Per-user logon autostart via HKCU\Software\Microsoft\Windows\CurrentVersion\Run.

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW, RegOpenKeyExW,
    RegSetValueExW,
};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "NetSpeedMonitor";

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn quoted_executable(path: &str) -> String {
    format!("\"{}\"", path.trim_matches('"'))
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

fn open_run_key() -> Result<Key, String> {
    let mut key: HKEY = std::ptr::null_mut();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            wide(RUN_KEY).as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut key,
        )
    };
    if status == ERROR_SUCCESS {
        Ok(Key(key))
    } else {
        Err(format!(
            "open HKCU Run key failed with Win32 error {status}"
        ))
    }
}

/// Add or remove the current executable from the current user's Run key.
/// Never requires elevation and never touches other users or machine settings.
pub fn set_enabled(enabled: bool) -> Result<(), String> {
    let key = open_run_key()?;
    let name = wide(VALUE_NAME);

    if enabled {
        let exe = std::env::current_exe().map_err(|e| format!("resolve current exe: {e}"))?;
        let command = quoted_executable(&exe.to_string_lossy());
        let data = wide(&command);
        let status = unsafe {
            RegSetValueExW(
                key.0,
                name.as_ptr(),
                0,
                REG_SZ,
                data.as_ptr().cast(),
                (data.len() * std::mem::size_of::<u16>()) as u32,
            )
        };
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(format!(
                "set HKCU Run value failed with Win32 error {status}"
            ))
        }
    } else {
        let status = unsafe { RegDeleteValueW(key.0, name.as_ptr()) };
        if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(format!(
                "delete HKCU Run value failed with Win32 error {status}"
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executable_command_is_quoted_for_spaces() {
        assert_eq!(
            quoted_executable(r"C:\Program Files\Net Speed\nsm.exe"),
            r#""C:\Program Files\Net Speed\nsm.exe""#
        );
        assert_eq!(quoted_executable("\"C:\\a b\\x.exe\""), r#""C:\a b\x.exe""#);
    }
}
