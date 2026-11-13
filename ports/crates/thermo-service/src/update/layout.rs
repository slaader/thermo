//! Where the Windows updater keeps things (Docs/UPDATES.md, "Windows").
//!
//! | What | Real | Simulation (`<sim>` carries `.thermo-simulation-root`) |
//! | --- | --- | --- |
//! | Installed product (admin-only, MSI) | `%ProgramFiles%\Thermo` | `<sim>\ProgramFiles\Thermo` |
//! | Trusted keys (the service's trust anchor, installed by the MSI) | `%ProgramFiles%\Thermo\keys\UpdatePublicKeys.txt` | `<sim>\ProgramFiles\Thermo\keys\UpdatePublicKeys.txt` |
//! | SYSTEM store (protected DACL: SYSTEM + Administrators) | `%ProgramData%\Thermo\Updates` | `<sim>\ProgramData\Thermo\Updates` |
//! | User cache (downloads, last check, reopen mark) | `%LOCALAPPDATA%\Thermo\Updates` | `<sim>\User\Updates` |
//! | Collector service / pipe | `ThermoCollector`, `\\.\pipe\thermo-collector` | a console process, `\\.\pipe\thermo-collector-sim-<hash>` |
//!
//! Inside the store: `lock`, `state.json` (journal), `policy.json`, `runs\<id>.json` (results) and
//! `runs\<id>.request.json`, `store\<build>\` (verified packages), `incoming\` (uploads),
//! `bin\` (the runner copy), `logs\` (update.log, msiexec logs).

use std::path::{Path, PathBuf};

pub const SIMULATION_MARKER: &str = ".thermo-simulation-root";
pub const REAL_PIPE: &str = r"\\.\pipe\thermo-collector";
pub const SERVICE_NAME: &str = "ThermoCollector";
/// Installed by the MSI (ports/installer/wix): `Thermo.exe` (the app), `thermo-service.exe`,
/// `bin\thermo.exe` (the CLI cannot sit next to `Thermo.exe` on a case-insensitive file system).
pub const APP_EXE: &str = "Thermo.exe";
pub const SERVICE_EXE: &str = "thermo-service.exe";
pub const CLI_EXE: &str = "bin\\thermo.exe";
/// The protected recovery entry point in the store's `bin\` (a copy of the service binary that
/// survives `msiexec /x`): `thermo-update-recover.exe --update-recover`, administrators only.
pub const RECOVER_EXE: &str = "thermo-update-recover.exe";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// Simulation root, None = the real installation.
    pub sim: Option<PathBuf>,
    pub install_dir: PathBuf,
    /// `%ProgramData%\Thermo` (must be trusted too: its owner could rename `Updates`).
    pub data_dir: PathBuf,
    pub root: PathBuf,
    pub pipe: String,
}

impl Layout {
    /// The real installation (environment of the SYSTEM service / the user).
    pub fn real() -> Layout {
        let pf = env_dir("ProgramW6432")
            .or_else(|| env_dir("ProgramFiles"))
            .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
        let pd = env_dir("ProgramData").unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        let data_dir = pd.join("Thermo");
        Layout {
            sim: None,
            install_dir: pf.join("Thermo"),
            root: data_dir.join("Updates"),
            data_dir,
            pipe: REAL_PIPE.into(),
        }
    }

    /// A simulation root, after [`simulation_root`] accepted it.
    pub fn simulation(root: &Path) -> Layout {
        let data_dir = root.join("ProgramData").join("Thermo");
        Layout {
            sim: Some(root.to_path_buf()),
            install_dir: root.join("ProgramFiles").join("Thermo"),
            root: data_dir.join("Updates"),
            data_dir,
            pipe: sim_pipe_name(root),
        }
    }

    pub fn simulate(&self) -> bool {
        self.sim.is_some()
    }
    pub fn keys_file(&self) -> PathBuf {
        self.install_dir.join("keys").join("UpdatePublicKeys.txt")
    }
    pub fn lock(&self) -> PathBuf {
        self.root.join("lock")
    }
    pub fn journal(&self) -> PathBuf {
        self.root.join("state.json")
    }
    pub fn policy(&self) -> PathBuf {
        self.root.join("policy.json")
    }
    pub fn policy_lock(&self) -> PathBuf {
        self.root.join("policy.lock")
    }
    pub fn runs(&self) -> PathBuf {
        self.root.join("runs")
    }
    pub fn run_result(&self, id: &str) -> PathBuf {
        self.runs().join(format!("{id}.json"))
    }
    pub fn run_request(&self, id: &str) -> PathBuf {
        self.runs().join(format!("{id}.request.json"))
    }
    pub fn store(&self) -> PathBuf {
        self.root.join("store")
    }
    pub fn incoming(&self) -> PathBuf {
        self.root.join("incoming")
    }
    pub fn bin(&self) -> PathBuf {
        self.root.join("bin")
    }
    pub fn logs(&self) -> PathBuf {
        self.root.join("logs")
    }
    pub fn log_file(&self) -> PathBuf {
        self.logs().join("update.log")
    }
    /// Simulation only: the simulated service manager's state and the simulated app processes.
    pub fn sim_dir(&self, name: &str) -> Option<PathBuf> {
        self.sim.as_ref().map(|s| s.join(name))
    }
    /// The user-side cache (CLI and app).
    pub fn user_dir(&self) -> Option<PathBuf> {
        match &self.sim {
            Some(s) => Some(s.join("User").join("Updates")),
            None => env_dir("LOCALAPPDATA").map(|p| p.join("Thermo").join("Updates")),
        }
    }
    pub fn log(&self, line: &str) {
        super::fsutil::append_log(&self.log_file(), line);
    }
}

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

/// `\\.\pipe\thermo-collector-sim-<16 hex>`: one pipe per simulation root, never the real one.
pub fn sim_pipe_name(root: &Path) -> String {
    let h = thermo_core::update::sha256_hex(normalized(root).as_bytes());
    format!(r"\\.\pipe\thermo-collector-sim-{}", &h[..16])
}

/// Lowercase, `/` → `\`, without a verbatim prefix or trailing separators (path identity for the
/// simulation pipe name).
fn normalized(p: &Path) -> String {
    let s = p.to_string_lossy().replace('/', "\\").to_lowercase();
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
    s.trim_end_matches('\\').to_string()
}

/// A canonical path without the verbatim prefix when it is a plain drive path.
fn plain(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy().to_string();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => p,
    }
}

/// Accepts a dedicated simulation directory (Mac rules, Docs/UPDATES.md "Testing without touching
/// the installation"): it must exist and carry the marker file, must not be or lie inside a
/// production location (Program Files, ProgramData, Windows, the user's AppData — compared after
/// resolving links and junctions, case-insensitively), must not be a drive root or the profile
/// itself, and none of its layout directories may be links.
pub fn simulation_root(raw: &str) -> Result<PathBuf, String> {
    let given = PathBuf::from(raw);
    let real =
        plain(std::fs::canonicalize(&given).map_err(|_| format!("--prefix {raw} does not exist"))?);
    let norm = |p: &Path| -> String {
        let s = p.to_string_lossy().replace('/', "\\").to_lowercase();
        let s = s.strip_prefix(r"\\?\").unwrap_or(&s).to_string();
        s.trim_end_matches('\\').to_string()
    };
    let me = norm(&real);
    let mut inside: Vec<PathBuf> = vec![];
    let mut exact: Vec<PathBuf> = vec![];
    if cfg!(windows) {
        for v in [
            "ProgramFiles",
            "ProgramW6432",
            "ProgramFiles(x86)",
            "ProgramData",
            "SystemRoot",
            "APPDATA",
            "LOCALAPPDATA",
        ] {
            if let Some(p) = env_dir(v) {
                inside.push(p);
            }
        }
        for v in ["USERPROFILE", "SystemDrive", "PUBLIC"] {
            if let Some(p) = std::env::var_os(v).map(PathBuf::from) {
                exact.push(p);
            }
        }
    } else {
        for p in [
            "/Applications",
            "/System",
            "/Library",
            "/usr",
            "/bin",
            "/sbin",
            "/etc",
        ] {
            inside.push(PathBuf::from(p));
        }
        if let Some(h) = std::env::var_os("HOME").map(PathBuf::from) {
            inside.push(h.join("Library"));
            exact.push(h);
        }
        exact.push(PathBuf::from("/"));
    }
    for p in &inside {
        let n = norm(&std::fs::canonicalize(p).unwrap_or_else(|_| p.clone()));
        if n.is_empty() {
            continue;
        }
        if me == n || me.starts_with(&format!("{n}\\")) || me.starts_with(&format!("{n}/")) {
            return Err(format!(
                "--prefix {} is inside a production location ({}); use a dedicated directory",
                real.display(),
                p.display()
            ));
        }
    }
    for p in &exact {
        let n = norm(&std::fs::canonicalize(p).unwrap_or_else(|_| p.clone()));
        if me == n {
            return Err(format!(
                "--prefix {} is not a dedicated simulation directory",
                real.display()
            ));
        }
    }
    // A drive root ("c:", "d:") or a UNC share root.
    if (me.len() <= 3 && me.ends_with(':')) || (cfg!(windows) && !me.contains('\\')) {
        return Err(format!(
            "--prefix {} is not a dedicated simulation directory",
            real.display()
        ));
    }
    let marker = real.join(SIMULATION_MARKER);
    match std::fs::symlink_metadata(&marker) {
        Ok(m) if m.is_file() => {}
        _ => {
            return Err(format!(
                "--prefix {} is not marked as a simulation root: create the empty file {}",
                real.display(),
                marker.display()
            ))
        }
    }
    for name in ["ProgramFiles", "ProgramData", "User", "scm", "apps"] {
        if let Ok(m) = std::fs::symlink_metadata(real.join(name)) {
            if m.file_type().is_symlink() || is_reparse(&m) {
                return Err(format!(
                    "{}\\{name} is a link; refusing to simulate",
                    real.display()
                ));
            }
        }
    }
    Ok(real)
}

#[cfg(windows)]
fn is_reparse(m: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    m.file_attributes() & 0x400 != 0
}

#[cfg(not(windows))]
fn is_reparse(_m: &std::fs::Metadata) -> bool {
    false
}

#[cfg(test)]
mod tests {

    /// Review round 1, finding 3: the process menu (local, remote, elevated helper) refuses the
    /// updater's recovery copy and every runner name it generates as Thermo itself.
    #[test]
    fn updater_executables_are_protected_by_the_process_menu() {
        use thermo_core::process_control::{is_thermo, RUNNER_PREFIX};
        use thermo_core::update_plan::HostPlatform::Windows;
        assert!(is_thermo(Windows, RECOVER_EXE));
        assert!(is_thermo(Windows, SERVICE_EXE));
        for _ in 0..8 {
            let id = super::super::fsutil::new_run_id();
            assert!(super::super::fsutil::valid_run_id(&id));
            assert!(
                is_thermo(Windows, &format!("{RUNNER_PREFIX}{id}.exe")),
                "{id}"
            );
        }
    }

    use super::*;

    #[test]
    fn simulation_root_rules() {
        // Not the system temp directory: on Windows it lies inside %LOCALAPPDATA% (refused).
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tmp")
            .join(format!("thermo-layout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let e = simulation_root(base.to_str().unwrap()).unwrap_err();
        assert!(e.contains("not marked"), "{e}");
        std::fs::write(base.join(SIMULATION_MARKER), b"").unwrap();
        let ok = simulation_root(base.to_str().unwrap()).unwrap();
        let l = Layout::simulation(&ok);
        assert!(l.pipe.starts_with(r"\\.\pipe\thermo-collector-sim-"));
        assert_ne!(l.pipe, REAL_PIPE);
        assert!(l.root.ends_with("Updates"));
        assert!(simulation_root("/definitely/not/here").is_err());
        #[cfg(unix)]
        {
            std::fs::create_dir_all(base.join("real-pd")).unwrap();
            std::os::unix::fs::symlink(base.join("real-pd"), base.join("ProgramData")).unwrap();
            assert!(simulation_root(base.to_str().unwrap())
                .unwrap_err()
                .contains("link"));
            assert!(simulation_root("/usr").is_err());
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
