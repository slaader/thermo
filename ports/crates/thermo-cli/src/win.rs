//! Read-only Windows probes for `status` / `doctor` and the pairing guard: SCM (service state),
//! the collector pipe, Windows Firewall rules (COM `INetFwPolicy2`), the uninstall registry, the
//! app's single-instance mutex, token elevation, a no-echo console prompt and local time.
//! Nothing here changes system state.

use crate::platform::*;
use windows::core::{Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, SYSTEMTIME};
use windows::Win32::NetworkManagement::WindowsFirewall::{
    INetFwPolicy2, INetFwRule, NetFwPolicy2, NET_FW_ACTION_ALLOW, NET_FW_ACTION_BLOCK,
    NET_FW_RULE_DIR_IN,
};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Console::{
    GetConsoleMode, GetStdHandle, SetConsoleMode, CONSOLE_MODE, ENABLE_ECHO_INPUT, STD_INPUT_HANDLE,
};
use windows::Win32::System::Ole::IEnumVARIANT;
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
    KEY_READ,
};
use windows::Win32::System::SystemInformation::{ComputerNameDnsHostname, GetComputerNameExW};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenMutexW, OpenProcessToken, SYNCHRONIZATION_SYNCHRONIZE,
};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::System::Variant::VARIANT;

const UNINSTALL: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Seconds east of UTC at `unix` (local time zone, DST of that date).
pub fn local_offset_seconds(unix: f64) -> i64 {
    // FILETIME = 100 ns since 1601-01-01.
    let ticks = ((unix.floor() + 11_644_473_600.0) * 1e7) as u64;
    let ft = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        if FileTimeToSystemTime(&ft, &mut utc).is_err()
            || SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_err()
        {
            return 0;
        }
    }
    let secs = |s: &SYSTEMTIME| {
        let days = days_from_civil(s.wYear as i64, s.wMonth as i64, s.wDay as i64);
        days * 86_400 + s.wHour as i64 * 3600 + s.wMinute as i64 * 60 + s.wSecond as i64
    };
    secs(&local) - secs(&utc)
}

/// Howard Hinnant's days_from_civil.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn open_key(root: HKEY, path: &str) -> Option<Key> {
    let mut k = HKEY::default();
    let p = HSTRING::from(path);
    (unsafe { RegOpenKeyExW(root, &p, None, KEY_READ, &mut k) }.is_ok()).then_some(Key(k))
}

fn subkeys(root: HKEY, path: &str) -> Vec<String> {
    let Some(k) = open_key(root, path) else {
        return vec![];
    };
    let mut out = vec![];
    for i in 0..4096u32 {
        let mut buf = [0u16; 256];
        let mut n = buf.len() as u32;
        let r = unsafe {
            RegEnumKeyExW(
                k.0,
                i,
                Some(PWSTR(buf.as_mut_ptr())),
                &mut n,
                None,
                None,
                None,
                None,
            )
        };
        if r.is_err() {
            break;
        }
        out.push(String::from_utf16_lossy(&buf[..n as usize]));
    }
    out
}

use thermo_sys::windows::util::reg_string;

fn scm_state(s: windows_service::service::ServiceState) -> &'static str {
    use windows_service::service::ServiceState as S;
    match s {
        S::Stopped => "stopped",
        S::StartPending => "start_pending",
        S::StopPending => "stop_pending",
        S::Running => "running",
        S::ContinuePending => "continue_pending",
        S::PausePending => "pause_pending",
        S::Paused => "paused",
    }
}

fn ports_admit(ports: &str, port: u16) -> bool {
    ports.split(',').map(str::trim).any(|p| {
        if p == "*" || p.eq_ignore_ascii_case("any") {
            return true;
        }
        match p.split_once('-') {
            Some((a, b)) => match (a.trim().parse::<u16>(), b.trim().parse::<u16>()) {
                (Ok(a), Ok(b)) => (a..=b).contains(&port),
                _ => false,
            },
            None => p.parse::<u16>() == Ok(port),
        }
    })
}

fn firewall_rules() -> Result<(Vec<String>, Vec<String>), String> {
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| -> windows::core::Result<(Vec<String>, Vec<String>)> {
            let policy: INetFwPolicy2 =
                CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER)?;
            let rules = policy.Rules()?;
            let e: IEnumVARIANT = rules._NewEnum()?.cast()?;
            let (mut allow, mut block) = (vec![], vec![]);
            loop {
                let mut v = [VARIANT::default()];
                let mut fetched = 0u32;
                if e.Next(&mut v, &mut fetched).is_err() || fetched == 0 {
                    break;
                }
                // The rules enumerator hands out VT_DISPATCH; windows-rs converts only the exact type.
                let Ok(unknown) = windows::Win32::System::Com::IDispatch::try_from(&v[0])
                    .and_then(|d| d.cast::<windows::core::IUnknown>())
                    .or_else(|_| windows::core::IUnknown::try_from(&v[0]))
                else {
                    continue;
                };
                let Ok(rule) = unknown.cast::<INetFwRule>() else {
                    continue;
                };
                let enabled = rule.Enabled().map(|b| b.as_bool()).unwrap_or(false);
                let inbound = rule.Direction().ok() == Some(NET_FW_RULE_DIR_IN);
                let protocol = rule.Protocol().unwrap_or(-1);
                if !enabled || !inbound || !(protocol == 6 || protocol == 256) {
                    continue;
                }
                let ports = rule.LocalPorts().map(|b| b.to_string()).unwrap_or_default();
                let app = rule
                    .ApplicationName()
                    .map(|b| b.to_string())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let app_ok = app.is_empty()
                    || app.ends_with(&APP_EXE.to_ascii_lowercase())
                    || app.ends_with("thermo-app.exe");
                let port_ok = if ports.is_empty() {
                    !app.is_empty() && app_ok
                } else {
                    ports_admit(&ports, 49286)
                };
                if !port_ok || !app_ok {
                    continue;
                }
                let name = rule.Name().map(|b| b.to_string()).unwrap_or_default();
                match rule.Action() {
                    Ok(a) if a == NET_FW_ACTION_ALLOW => allow.push(name),
                    Ok(a) if a == NET_FW_ACTION_BLOCK => block.push(name),
                    _ => {}
                }
            }
            allow.sort();
            allow.dedup();
            block.sort();
            block.dedup();
            Ok((allow, block))
        })();
        if init.is_ok() {
            CoUninitialize();
        }
        result.map_err(|e| format!("Windows Firewall (INetFwPolicy2): {e}"))
    }
}

fn pipe_hello() -> PipeState {
    use thermo_service::win::client::CollectorClient;
    match CollectorClient::connect(None, "thermo-cli", 3000) {
        Ok((_client, hello)) => PipeState {
            reachable: true,
            server_version: Some(hello.server_version),
            pid: Some(hello.pid),
            error: None,
        },
        Err(e) => PipeState {
            error: Some(e),
            ..Default::default()
        },
    }
}

impl System for RealSystem {
    fn update(&self) -> crate::platform::UpdateInfo {
        crate::platform::UpdateInfo::probe()
    }
    fn app_instance_present(&self) -> bool {
        let n = wide(APP_MUTEX);
        match unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, PCWSTR(n.as_ptr())) } {
            Ok(h) => {
                unsafe {
                    let _ = CloseHandle(h);
                }
                true
            }
            // ERROR_ACCESS_DENIED: it exists but belongs to someone else — still "running".
            Err(e) => e.code().0 as u32 == 0x8007_0005,
        }
    }

    fn installed_app(&self) -> Option<InstalledApp> {
        for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
            for k in subkeys(root, UNINSTALL) {
                let key = format!(r"{UNINSTALL}\{k}");
                if reg_string(root, &key, "DisplayName").as_deref() != Some(PRODUCT) {
                    continue;
                }
                let location = reg_string(root, &key, "InstallLocation");
                let path = location
                    .map(|l| std::path::Path::new(&l).join(APP_EXE).display().to_string())
                    .unwrap_or_default();
                // The MSI's DisplayVersion is major.minor.build; the semver and build are ours.
                let product = |v: &str| reg_string(HKEY_LOCAL_MACHINE, PRODUCT_KEY, v);
                return Some(InstalledApp {
                    path,
                    version: product("Version")
                        .or_else(|| reg_string(root, &key, "DisplayVersion")),
                    build: product("Build").and_then(|b| b.parse().ok()),
                    source: "uninstall-registry".into(),
                });
            }
        }
        for base in ["ProgramFiles", "LOCALAPPDATA"] {
            let Some(b) = std::env::var_os(base) else {
                continue;
            };
            let mut p = std::path::PathBuf::from(b);
            if base == "LOCALAPPDATA" {
                p.push("Programs");
            }
            p.push(PRODUCT);
            p.push(APP_EXE);
            if p.is_file() {
                return Some(InstalledApp {
                    path: p.display().to_string(),
                    version: None,
                    build: None,
                    source: "program-files".into(),
                });
            }
        }
        None
    }

    fn service(&self) -> ServiceState {
        use windows_service::service::{ServiceAccess, ServiceStartType};
        use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
        let m = match ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT) {
            Ok(m) => m,
            Err(e) => {
                return ServiceState {
                    error: Some(format!("service manager: {e}")),
                    ..Default::default()
                }
            }
        };
        let s = match m.open_service(
            SERVICE_NAME,
            ServiceAccess::QUERY_STATUS | ServiceAccess::QUERY_CONFIG,
        ) {
            Ok(s) => s,
            Err(windows_service::Error::Winapi(e)) if e.raw_os_error() == Some(1060) => {
                return ServiceState::default()
            }
            Err(e) => {
                return ServiceState {
                    error: Some(format!("open {SERVICE_NAME}: {e}")),
                    ..Default::default()
                }
            }
        };
        let mut out = ServiceState {
            installed: true,
            ..Default::default()
        };
        match s.query_status() {
            Ok(st) => {
                out.state = Some(scm_state(st.current_state).into());
                out.pid = st.process_id;
            }
            Err(e) => out.error = Some(format!("query status: {e}")),
        }
        if let Ok(c) = s.query_config() {
            out.program = Some(c.executable_path.display().to_string());
            out.start_type = Some(
                match c.start_type {
                    ServiceStartType::AutoStart => "auto",
                    ServiceStartType::OnDemand => "manual",
                    ServiceStartType::Disabled => "disabled",
                    ServiceStartType::SystemStart => "system",
                    ServiceStartType::BootStart => "boot",
                }
                .into(),
            );
        }
        out
    }

    fn pipe(&self) -> PipeState {
        pipe_hello()
    }

    fn firewall(&self) -> FirewallState {
        match firewall_rules() {
            Ok((rules, blocking)) => FirewallState {
                rules,
                blocking,
                error: None,
            },
            Err(e) => FirewallState {
                error: Some(e),
                ..Default::default()
            },
        }
    }

    fn group(&self) -> GroupState {
        let m = thermo_service::win::group::membership();
        GroupState {
            exists: m.group_sid.is_some(),
            sid: m.group_sid,
            listed: m.listed,
            in_token: m.in_token,
            error: m.error,
        }
    }

    fn cli_on_path(&self) -> Option<String> {
        find_on_path(&["thermo.exe"])
    }

    fn suppress_echo(&self) -> Result<EchoGuard, String> {
        unsafe {
            let h = GetStdHandle(STD_INPUT_HANDLE).map_err(|e| format!("GetStdHandle: {e}"))?;
            if h.is_invalid() || h.0.is_null() {
                return Err("stdin has no handle".into());
            }
            let mut old = CONSOLE_MODE::default();
            GetConsoleMode(h, &mut old)
                .map_err(|e| format!("stdin is not a Windows console ({e})"))?;
            SetConsoleMode(h, CONSOLE_MODE(old.0 & !ENABLE_ECHO_INPUT.0))
                .map_err(|e| format!("SetConsoleMode: {e}"))?;
            // From here on the exact previous mode is restored on every path.
            let guard = EchoGuard::new(move || {
                let _ = SetConsoleMode(h, old);
            });
            let mut now = CONSOLE_MODE::default();
            if GetConsoleMode(h, &mut now).is_err() || now.0 & ENABLE_ECHO_INPUT.0 != 0 {
                return Err("echo is still on after SetConsoleMode".into());
            }
            Ok(guard)
        }
    }

    fn computer_name(&self) -> String {
        let mut buf = [0u16; 256];
        let mut n = buf.len() as u32;
        if unsafe {
            GetComputerNameExW(
                ComputerNameDnsHostname,
                Some(PWSTR(buf.as_mut_ptr())),
                &mut n,
            )
        }
        .is_ok()
            && n > 0
        {
            return String::from_utf16_lossy(&buf[..n as usize]);
        }
        std::env::var("COMPUTERNAME").unwrap_or_else(|_| "pc".into())
    }

    fn elevated(&self) -> Option<bool> {
        unsafe {
            let mut t = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t).ok()?;
            let mut e = TOKEN_ELEVATION::default();
            let mut len = 0u32;
            let r = GetTokenInformation(
                t,
                TokenElevation,
                Some(&mut e as *mut _ as *mut _),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut len,
            );
            let _ = CloseHandle(t);
            r.ok()?;
            Some(e.TokenIsElevated != 0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn port_lists() {
        assert!(ports_admit("49286", 49286));
        assert!(ports_admit("80, 49000-49999", 49286));
        assert!(ports_admit("*", 49286));
        assert!(!ports_admit("80,443", 49286));
        assert_eq!(days_from_civil(1970, 1, 1), 0);
    }
}
