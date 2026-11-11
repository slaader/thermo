//! What `status`, `doctor` and the pairing guard ask the operating system, behind a trait so the
//! tests can substitute a fake machine. [`RealSystem`] is the read-only Windows implementation
//! (`win.rs`); on other systems it reports "not available on this OS".

use serde::Serialize;

/// Name of the collector service (`thermo-service`, `SERVICE_NAME`).
pub const SERVICE_NAME: &str = "ThermoCollector";
/// Single-instance mutex of the Tauri app: tauri-plugin-single-instance 2.5 creates
/// `"{identifier}-sim"` in the session namespace (identifier `cz.sgdovin.Thermo` in tauri.conf.json).
pub const APP_MUTEX: &str = "cz.sgdovin.Thermo-sim";
/// The app's executable name as installed (tauri.conf.json `mainBinaryName`; the Cargo package is
/// `thermo-app`). The CLI is `bin\thermo.exe`: the file system is case-insensitive, so `thermo.exe`
/// cannot sit next to `Thermo.exe`.
pub const APP_EXE: &str = "Thermo.exe";
/// Product name of the installer (tauri.conf.json `productName`, also the uninstall DisplayName).
pub const PRODUCT: &str = "Thermo";
/// `HKLM\SOFTWARE\Thermo`, written by the MSI: `InstallDir`, `Version`, `Build`, `ProductVersion`.
pub const PRODUCT_KEY: &str = r"SOFTWARE\Thermo";
/// The local group whose members may use the collector pipe (created by the installer).
pub const GROUP_NAME: &str = "Thermo Users";
/// The inbound firewall rule the installer owns.
pub const FIREWALL_RULE: &str = "Thermo (TCP 49286)";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InstalledApp {
    pub path: String,
    pub version: Option<String>,
    /// `HKLM\SOFTWARE\Thermo\Build` (the MSI's ProductVersion carries only major.minor.build).
    pub build: Option<i64>,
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

/// The `Thermo Users` group and this account (`thermo doctor`). Group membership is copied into the
/// logon token at sign-in: `listed` without `in_token` = added after this sign-in.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct GroupState {
    pub exists: bool,
    pub sid: Option<String>,
    /// This account is a direct member in the account database.
    pub listed: Option<bool>,
    /// This process's token carries the group (what the pipe's access check sees).
    pub in_token: Option<bool>,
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
    fn group(&self) -> GroupState;
    /// First `thermo.exe` (or `thermo`) on PATH.
    fn cli_on_path(&self) -> Option<String>;
    /// Turns off echo of the terminal on stdin for a password prompt and verifies that it is off.
    /// The guard restores the exact previous mode when dropped. Err = echo could not be turned off
    /// (no console, API failure, mode did not change): the caller must not read a password then.
    fn suppress_echo(&self) -> Result<EchoGuard, String>;
    fn computer_name(&self) -> String;
    /// Whether this process runs with an elevated (administrator) token. None = unknown.
    fn elevated(&self) -> Option<bool>;
}

pub struct RealSystem;

/// Restores the terminal mode saved by [`System::suppress_echo`] when dropped (every exit path).
pub struct EchoGuard(Option<Box<dyn FnOnce()>>);

impl EchoGuard {
    pub fn new(restore: impl FnOnce() + 'static) -> EchoGuard {
        EchoGuard(Some(Box::new(restore)))
    }
}

impl Drop for EchoGuard {
    fn drop(&mut self) {
        if let Some(restore) = self.0.take() {
            restore();
        }
    }
}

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
    fn group(&self) -> GroupState {
        GroupState {
            error: Some("the Thermo Users group exists on Windows only".into()),
            ..Default::default()
        }
    }
    fn cli_on_path(&self) -> Option<String> {
        find_on_path(&["thermo"])
    }
    fn suppress_echo(&self) -> Result<EchoGuard, String> {
        unix_suppress_echo()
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

/// Clears `ECHO` in the termios local flags of stdin, checks it took effect, and restores the
/// saved termios exactly on drop.
#[cfg(unix)]
fn unix_suppress_echo() -> Result<EchoGuard, String> {
    let mut old: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(0, &mut old) } != 0 {
        return Err(format!("tcgetattr: {}", std::io::Error::last_os_error()));
    }
    let mut quiet = old;
    quiet.c_lflag &= !libc::ECHO;
    if unsafe { libc::tcsetattr(0, libc::TCSANOW, &quiet) } != 0 {
        return Err(format!("tcsetattr: {}", std::io::Error::last_os_error()));
    }
    let guard = EchoGuard::new(move || unsafe {
        libc::tcsetattr(0, libc::TCSANOW, &old);
    });
    let mut now: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(0, &mut now) } != 0 || now.c_lflag & libc::ECHO != 0 {
        return Err("echo is still on".into()); // the guard restores the old mode
    }
    Ok(guard)
}

#[cfg(not(any(unix, windows)))]
fn unix_suppress_echo() -> Result<EchoGuard, String> {
    Err("no terminal support on this platform".into())
}
