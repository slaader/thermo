//! "Spustit při přihlášení" — the login item (the Mac launches at login through a LaunchAgent).
//!
//! Windows: `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Thermo` =
//! `"C:\Program Files\Thermo\Thermo.exe" --background`, written by the app itself, per user. Not via
//! tauri-plugin-autostart: its auto-launch backend writes **HKLM** `Run` (every user) whenever the
//! process happens to be elevated, and leaves the path unquoted. Task Manager's Startup apps switch
//! (`StartupApproved\Run`) is honoured when reading and reset to "enabled" when the user turns the
//! item on here.
//!
//! On the first launch of an **installed** copy (the exe is in the MSI's `InstallDir`) the item is
//! turned on once and `HKCU\Software\Thermo\LoginItemDecided` records that; from then on the user's
//! choice stands. A development build never registers itself. Other systems use the plugin.

use tauri::AppHandle;

#[cfg(windows)]
mod imp {
    use thermo_service::install::{
        run_command, LOGIN_DECIDED_VALUE, PRODUCT_KEY, RUN_APPROVED_KEY, RUN_KEY, RUN_VALUE,
        USER_KEY,
    };
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW,
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_BINARY,
        REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_ANY, RRF_RT_REG_SZ,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct Key(HKEY);
    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: a key this module opened.
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }

    fn open(root: HKEY, path: &str, access: u32) -> Option<Key> {
        let p = wide(path);
        let mut k: HKEY = std::ptr::null_mut();
        // SAFETY: valid NUL-terminated path and out pointer.
        (unsafe { RegOpenKeyExW(root, p.as_ptr(), 0, access, &mut k) } == ERROR_SUCCESS)
            .then_some(Key(k))
    }

    fn create(path: &str) -> Result<Key, String> {
        let p = wide(path);
        let mut k: HKEY = std::ptr::null_mut();
        // SAFETY: valid arguments; the key is closed by `Key`.
        let r = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                p.as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE | KEY_QUERY_VALUE,
                std::ptr::null(),
                &mut k,
                std::ptr::null_mut(),
            )
        };
        if r == ERROR_SUCCESS {
            Ok(Key(k))
        } else {
            Err(format!("HKCU\\{path}: error {r}"))
        }
    }

    fn get(root: HKEY, path: &str, name: &str, flags: u32) -> Option<Vec<u8>> {
        let (p, n) = (wide(path), wide(name));
        let mut buf = vec![0u8; 4096];
        let mut size = buf.len() as u32;
        // SAFETY: buffer and size describe the same allocation.
        let r = unsafe {
            RegGetValueW(
                root,
                p.as_ptr(),
                n.as_ptr(),
                flags,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        (r == ERROR_SUCCESS).then(|| {
            buf.truncate(size as usize);
            buf
        })
    }

    fn get_string(root: HKEY, path: &str, name: &str) -> Option<String> {
        let b = get(root, path, name, RRF_RT_REG_SZ)?;
        let w: Vec<u16> = b
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .take_while(|c| *c != 0)
            .collect();
        Some(String::from_utf16_lossy(&w))
    }

    fn set(k: &Key, name: &str, kind: u32, data: &[u8]) -> Result<(), String> {
        let n = wide(name);
        // SAFETY: data pointer/length from a live slice.
        let r =
            unsafe { RegSetValueExW(k.0, n.as_ptr(), 0, kind, data.as_ptr(), data.len() as u32) };
        if r == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(format!("set {name}: error {r}"))
        }
    }

    fn exe() -> Result<std::path::PathBuf, String> {
        std::env::current_exe().map_err(|e| e.to_string())
    }

    pub fn is_enabled() -> bool {
        let Some(cmd) = get_string(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE) else {
            return false;
        };
        if !exe().is_ok_and(|e| thermo_service::install::run_command_starts(&cmd, &e)) {
            return false; // another copy (e.g. a development build) is registered
        }
        // Task Manager → Startup apps: the first byte is even when enabled (2), odd when disabled.
        get(HKEY_CURRENT_USER, RUN_APPROVED_KEY, RUN_VALUE, RRF_RT_ANY)
            .map(|b| b.first().is_none_or(|x| x % 2 == 0))
            .unwrap_or(true)
    }

    pub fn set_enabled(enabled: bool) -> Result<(), String> {
        let run = create(RUN_KEY)?;
        let n = wide(RUN_VALUE);
        if enabled {
            let cmd = wide(&run_command(&exe()?));
            let bytes: Vec<u8> = cmd.iter().flat_map(|c| c.to_le_bytes()).collect();
            set(&run, RUN_VALUE, REG_SZ, &bytes)?;
            if let Some(a) = open(
                HKEY_CURRENT_USER,
                RUN_APPROVED_KEY,
                KEY_SET_VALUE | KEY_QUERY_VALUE,
            ) {
                if get(HKEY_CURRENT_USER, RUN_APPROVED_KEY, RUN_VALUE, RRF_RT_ANY).is_some() {
                    let mut on = [0u8; 12];
                    on[0] = 2;
                    set(&a, RUN_VALUE, REG_BINARY, &on)?;
                }
            }
        } else {
            // SAFETY: an open key and a NUL-terminated name.
            let r = unsafe { RegDeleteValueW(run.0, n.as_ptr()) };
            if r != ERROR_SUCCESS && r != ERROR_FILE_NOT_FOUND {
                return Err(format!("delete Run\\{RUN_VALUE}: error {r}"));
            }
        }
        // Any explicit choice counts as decided.
        let user = create(USER_KEY)?;
        set(&user, LOGIN_DECIDED_VALUE, REG_DWORD, &1u32.to_le_bytes())
    }

    /// This exe is the installed one: its folder is `HKLM\SOFTWARE\Thermo\InstallDir`.
    fn installed() -> bool {
        let Some(dir) = get_string(HKEY_LOCAL_MACHINE, PRODUCT_KEY, "InstallDir") else {
            return false;
        };
        let norm = |s: &str| {
            s.trim_end_matches('\\')
                .replace('/', "\\")
                .to_ascii_lowercase()
        };
        exe()
            .ok()
            .and_then(|e| e.parent().map(|p| norm(&p.display().to_string())))
            .is_some_and(|p| p == norm(&dir))
    }

    /// Returns what happened, for the log (None = nothing to do).
    pub fn apply_install_default() -> Option<String> {
        if !installed() {
            return None;
        }
        let decided = get(HKEY_CURRENT_USER, USER_KEY, LOGIN_DECIDED_VALUE, RRF_RT_ANY).is_some();
        if decided {
            return None;
        }
        Some(match set_enabled(true) {
            Ok(()) => "login item turned on (first launch after install)".into(),
            Err(e) => format!("login item: {e}"),
        })
    }
}

#[cfg(windows)]
pub fn is_enabled(_app: &AppHandle) -> bool {
    imp::is_enabled()
}

#[cfg(windows)]
pub fn set_enabled(_app: &AppHandle, enabled: bool) -> Result<(), String> {
    imp::set_enabled(enabled)
}

#[cfg(windows)]
pub fn apply_install_default(_app: &AppHandle) -> Option<String> {
    imp::apply_install_default()
}

#[cfg(not(windows))]
pub fn is_enabled(app: &AppHandle) -> bool {
    use tauri_plugin_autostart::ManagerExt;
    app.autolaunch().is_enabled().unwrap_or(false)
}

#[cfg(not(windows))]
pub fn set_enabled(app: &AppHandle, enabled: bool) -> Result<(), String> {
    use tauri_plugin_autostart::ManagerExt;
    let m = app.autolaunch();
    if enabled { m.enable() } else { m.disable() }.map_err(|e| e.to_string())
}

#[cfg(not(windows))]
pub fn apply_install_default(_app: &AppHandle) -> Option<String> {
    None
}
