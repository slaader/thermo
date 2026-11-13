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
    /// Thermo for Linux: `status`, `doctor`, `sensors`, `disks` and `update` use systemd, the daemon's
    /// status file, dpkg and the Linux updater (`crate::linux`). Only the real system on Linux.
    fn linux_host(&self) -> bool {
        false
    }
    /// The updater's state (feed, keys, last check and transaction, quarantine) as `thermo update
    /// status` sees it. Default: nothing known (test fakes, non-Windows).
    fn update(&self) -> UpdateInfo {
        UpdateInfo::default()
    }
}

/// What `status` / `doctor` show about updates (from `thermo_service::update::client`).
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct UpdateInfo {
    /// A feed URL and at least one trusted key.
    pub configured: bool,
    pub feed: Option<String>,
    pub trusted_keys: usize,
    pub keys_problem: Option<String>,
    /// The service answered the update `status` request.
    pub service_reachable: bool,
    pub installed: Option<String>,
    pub last_check: Option<serde_json::Value>,
    pub last_result: Option<serde_json::Value>,
    pub pending_recovery: bool,
    pub busy: bool,
    pub quarantine: Vec<i64>,
    pub highest_seen_build: i64,
    pub kept: Vec<i64>,
    pub error: Option<String>,
}

impl UpdateInfo {
    /// The real updater state (read-only: never starts a recovery).
    pub fn probe() -> UpdateInfo {
        use thermo_service::update::client;
        let s = match client::Settings::new(None, None) {
            Ok(s) => s,
            Err(e) => {
                return UpdateInfo {
                    error: Some(e.message),
                    ..Default::default()
                }
            }
        };
        let mut u = UpdateInfo {
            feed: s.envelope_url(),
            last_check: client::last_check(&s),
            ..Default::default()
        };
        match client::status(&s) {
            Ok(st) => {
                u.service_reachable = true;
                u.trusted_keys = st.trusted_keys;
                u.keys_problem = st.keys_problem;
                u.installed = st
                    .installed
                    .map(|v| format!("{} (build {})", v.version, v.build));
                u.last_result = st.journal;
                u.pending_recovery = st.pending;
                u.busy = st.busy;
                u.quarantine = st.policy.quarantine.iter().map(|q| q.build).collect();
                u.highest_seen_build = st.policy.highest_seen_build;
                u.kept = st.store.iter().map(|p| p.build).collect();
            }
            Err(e) => u.error = Some(e.message),
        }
        u.configured = u.feed.is_some() && u.trusted_keys > 0;
        u
    }

    /// One line for `thermo status`.
    pub fn line(&self) -> String {
        if !self.service_reachable {
            return format!(
                "{} — service not reachable ({})",
                self.feed.as_deref().unwrap_or("no feed"),
                self.error.as_deref().unwrap_or("?")
            );
        }
        if !self.configured {
            return format!(
                "not configured: {}",
                self.keys_problem
                    .clone()
                    .unwrap_or_else(|| "no feed URL".into())
            );
        }
        let last = self
            .last_check
            .as_ref()
            .map(|c| {
                format!(
                    "last check {} at {}",
                    c["status"].as_str().unwrap_or("?"),
                    c["checkedAt"].as_str().unwrap_or("?")
                )
            })
            .unwrap_or_else(|| "never checked".into());
        let mut s = format!(
            "{} · {} key(s) · {last}",
            self.feed.as_deref().unwrap_or("?"),
            self.trusted_keys
        );
        if self.pending_recovery {
            s += " · an interrupted update is pending (thermo update status recovers it)";
        }
        if !self.quarantine.is_empty() {
            s += &format!(" · quarantined {:?}", self.quarantine);
        }
        s
    }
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
    fn linux_host(&self) -> bool {
        cfg!(target_os = "linux")
    }
    fn app_instance_present(&self) -> bool {
        false
    }
    fn installed_app(&self) -> Option<InstalledApp> {
        None
    }
    fn service(&self) -> ServiceState {
        ServiceState {
            error: Some("the ThermoCollector service exists on Windows only (Linux: thermo.service, see thermo status)".into()),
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
        #[cfg(unix)]
        {
            let mut buf = [0u8; 256];
            if unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) } == 0 {
                let n = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
                let h = String::from_utf8_lossy(&buf[..n]).into_owned();
                if !h.is_empty() {
                    return h;
                }
            }
        }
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
