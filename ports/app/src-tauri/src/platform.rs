//! Small platform queries for the tray: icon size at the taskbar's DPI and taskbar light/dark.

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    use windows_sys::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi};
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, SM_CXSMICON};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Small-icon size at the DPI of the monitor that holds the taskbar: 16 px at 100 %,
    /// 20 at 125 %, 24 at 150 %, 32 at 200 %. Per-monitor-v2 aware (Tauri's manifest).
    pub fn tray_icon_size() -> u32 {
        let class = wide("Shell_TrayWnd");
        // SAFETY: plain Win32 queries with valid, NUL-terminated arguments.
        unsafe {
            let hwnd = FindWindowW(class.as_ptr(), std::ptr::null());
            let mut dpi = if hwnd.is_null() {
                0
            } else {
                GetDpiForWindow(hwnd)
            };
            if dpi == 0 {
                dpi = GetDpiForSystem();
            }
            let size = GetSystemMetricsForDpi(SM_CXSMICON, dpi);
            if size > 0 {
                size as u32
            } else {
                16
            }
        }
    }

    /// The taskbar follows "Windows mode" (SystemUsesLightTheme), not the app mode.
    pub fn taskbar_dark() -> bool {
        let key = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
        let name = wide("SystemUsesLightTheme");
        let mut value: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        // SAFETY: the output buffer is a u32 and its size is passed.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&mut value as *mut u32).cast(),
                &mut size,
            )
        };
        status != ERROR_SUCCESS || value == 0
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn tray_icon_size() -> u32 {
        32
    }
    pub fn taskbar_dark() -> bool {
        true
    }
}

pub use imp::{taskbar_dark, tray_icon_size};
