//! What `status`, `doctor` and the pairing guard ask the operating system, behind a trait so the
//! tests can substitute a fake machine. [`RealSystem`] is the read-only Windows implementation
//! (`win.rs`); on other systems it reports "not available on this OS".

use serde::Serialize;

/// Name of the collector service (`thermo-service`, `SERVICE_NAME`).
pub const SERVICE_NAME: &str = "ThermoCollector";
/// Single-instance mutex of the Tauri app: tauri-plugin-single-instance 2.5 creates
/// `"{identifier}-sim"` in the session namespace (identifier `cz.sgdovin.Thermo` in tauri.conf.json).
pub const APP_MUTEX: &str = "cz.sgdovin.Thermo-sim";
/// The app's executable name in the bundle (Cargo package `thermo-app`).
pub const APP_EXE: &str = "thermo-app.exe";
/// Product name of the installer (tauri.conf.json `productName`, also the uninstall DisplayName).
pub const PRODUCT: &str = "Thermo";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InstalledApp {
    pub path: String,
    pub version: Option<String>,
    /// Where it was found: `uninstall-registry` or `program-files`.
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct ServiceState {
    pub installed: bool,
    /// `running`, `stopped`, `start_pending`, … (SCM `dwCurrentState`).
    pub state: Option<String>,
    pub pid: Option<u32>,
    pub program: Option<String>,
    pub start_type: Option<String>,
    pub error: Option<String>,
}

impl ServiceState {
    pub fn running(&self) -> bool {
        self.state.as_deref() == Some("running")
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct PipeState {
    pub reachable: bool,
    pub server_version: Option<String>,
    pub pid: Option<u32>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct FirewallState {
    /// Enabled inbound allow rules that admit TCP 49286.
    pub rules: Vec<String>,
    /// Enabled inbound block rules that match TCP 49286 (block wins over allow).
    pub blocking: Vec<String>,
    pub error: Option<String>,
}

pub trait System {
    /// The running app's single-instance mutex exists in this session.
    fn app_instance_present(&self) -> bool;
    fn installed_app(&self) -> Option<InstalledApp>;
    fn service(&self) -> ServiceState;
    /// Opens the collector pipe (owner-checked, identification-level), says hello, reads hello.
    fn pipe(&self) -> PipeState;
    fn firewall(&self) -> FirewallState;
    /// First `thermo.exe` (or `thermo`) on PATH.
    fn cli_on_path(&self) -> Option<String>;
    /// Turns terminal echo of stdin off or back on (for a password prompt). false = no console.
    fn set_echo(&self, on: bool) -> bool;
    fn computer_name(&self) -> String;
    /// Whether this process runs with an elevated (administrator) token. None = unknown.
    fn elevated(&self) -> Option<bool>;
}

pub struct RealSystem;

pub fn find_on_path(names: &[&str]) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for n in names {
            let p = dir.join(n);
            if p.is_file() {
                return Some(p.display().to_string());
            }
        }
    }
    None
}

#[cfg(windows)]
pub use crate::win::local_offset_seconds;

/// Seconds east of UTC at `unix` (local time zone, DST included).
#[cfg(unix)]
pub fn local_offset_seconds(unix: f64) -> i64 {
    let t = unix.floor() as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return 0;
    }
    tm.tm_gmtoff as i64
}

#[cfg(not(any(unix, windows)))]
pub fn local_offset_seconds(_unix: f64) -> i64 {
    0
}

#[cfg(not(windows))]
impl System for RealSystem {
    fn app_instance_present(&self) -> bool {
        false
    }
    fn installed_app(&self) -> Option<InstalledApp> {
        None
    }
    fn service(&self) -> ServiceState {
        ServiceState {
            error: Some("the collector service exists on Windows only (Linux: later phase)".into()),
            ..Default::default()
        }
    }
    fn pipe(&self) -> PipeState {
        PipeState {
            error: Some("the collector pipe exists on Windows only".into()),
            ..Default::default()
        }
    }
    fn firewall(&self) -> FirewallState {
        FirewallState {
            error: Some("firewall check implemented for Windows only".into()),
            ..Default::default()
        }
    }
    fn cli_on_path(&self) -> Option<String> {
        find_on_path(&["thermo"])
    }
    fn set_echo(&self, on: bool) -> bool {
        unix_set_echo(on)
    }
    fn computer_name(&self) -> String {
        std::env::var("HOSTNAME")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "pc".into())
    }
    fn elevated(&self) -> Option<bool> {
        #[cfg(unix)]
        {
            Some(unsafe { libc::geteuid() } == 0)
        }
        #[cfg(not(unix))]
        {
            None
        }
    }
}

/// Terminal echo of stdin (`ECHO` in the termios local flags).
#[cfg(unix)]
fn unix_set_echo(on: bool) -> bool {
    let mut t: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(0, &mut t) } != 0 {
        return false;
    }
    if on {
        t.c_lflag |= libc::ECHO;
    } else {
        t.c_lflag &= !libc::ECHO;
    }
    unsafe { libc::tcsetattr(0, libc::TCSANOW, &t) == 0 }
}

#[cfg(not(any(unix, windows)))]
fn unix_set_echo(_on: bool) -> bool {
    false
}
