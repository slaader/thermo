//! Where Thermo for Linux lives (Docs/LINUX-INSTALL.md). Every path is under one root: `/` for the
//! installed system, `<prefix>/sys` for an update simulation (`--simulate --prefix <dir>`), so the
//! simulation exercises exactly the same paths and never touches the real installation.
//!
//! | Path | Owner, mode | What |
//! | --- | --- | --- |
//! | `/usr/bin/thermo` | root 0755 | the CLI |
//! | `/usr/libexec/thermo/thermod` | root 0755 | the daemon (`thermo.service`) |
//! | `/usr/share/thermo/keys/UpdatePublicKeys.txt` | root 0644 | update trust anchor (package-managed) |
//! | `/usr/share/thermo/update-feed.txt` | root 0644 | default feed URL (package-managed) |
//! | `/etc/thermo/update.conf` | root 0644, conffile | `feed=` override, `remote-updates=yes/no` |
//! | `/var/lib/thermo/` | thermo 0750 | `Sharing/` (accounts, tokens, TLS identity), `History/` (minute files), `update-request` |
//! | `/run/thermo/status.json` | thermo 0644 | daemon status for `thermo status` and the update health check |
//! | `/var/lib/thermo-update/` | root 0755 | journal, policy, last check/run (0644); `store/`, `incoming/`, `bin/thermo-recover` (0700); `recovery-needed` |

use std::path::{Path, PathBuf};

pub const SERVICE: &str = "thermo.service";
pub const UPDATE_SERVICE: &str = "thermo-update.service";
pub const UPDATE_PATH_UNIT: &str = "thermo-update.path";
/// Recovers an interrupted update at boot, every 5 minutes and when `thermo-update.service` fails
/// (review round 1, finding 2). Written by the updater into `/etc/systemd/system` while an update
/// is unfinished — not package files, so no dpkg remove or downgrade can take them away (review
/// round 2, finding 8).
pub const RECOVER_UNIT: &str = "thermo-recover.service";
pub const RECOVER_TIMER: &str = "thermo-recover.timer";

/// The dedicated system user of the daemon (created by `systemd-sysusers`, `thermo.conf`).
pub const USER: &str = "thermo";
/// Marker file a simulation root must carry (the Mac rule).
pub const SIM_MARKER: &str = ".thermo-simulation-root";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// "/" or `<prefix>/sys`.
    pub root: PathBuf,
    /// `Some(prefix)` in a simulation.
    pub sim: Option<PathBuf>,
}

impl Layout {
    pub fn system() -> Layout {
        Layout {
            root: PathBuf::from("/"),
            sim: None,
        }
    }

    /// A validated simulation root (see [`simulation_root`]).
    pub fn simulation(prefix: &Path) -> Layout {
        Layout {
            root: prefix.join("sys"),
            sim: Some(prefix.to_path_buf()),
        }
    }

    /// The daemon of a simulation is started with `--simulate-root <prefix>/sys`.
    pub fn from_sim_root(root: &Path) -> Layout {
        Layout {
            root: root.to_path_buf(),
            sim: Some(root.parent().unwrap_or(root).to_path_buf()),
        }
    }

    pub fn simulate(&self) -> bool {
        self.sim.is_some()
    }

    /// An absolute system path under this layout's root.
    pub fn p(&self, abs: &str) -> PathBuf {
        self.root.join(abs.trim_start_matches('/'))
    }

    pub fn cli(&self) -> PathBuf {
        self.p("/usr/bin/thermo")
    }
    pub fn daemon(&self) -> PathBuf {
        self.p("/usr/libexec/thermo/thermod")
    }
    pub fn keys_file(&self) -> PathBuf {
        self.p("/usr/share/thermo/keys/UpdatePublicKeys.txt")
    }
    pub fn default_feed_file(&self) -> PathBuf {
        self.p("/usr/share/thermo/update-feed.txt")
    }
    pub fn config_file(&self) -> PathBuf {
        self.p("/etc/thermo/update.conf")
    }
    pub fn state(&self) -> PathBuf {
        self.p("/var/lib/thermo")
    }
    pub fn sharing(&self) -> PathBuf {
        self.state().join("Sharing")
    }
    pub fn history(&self) -> PathBuf {
        self.state().join("History")
    }
    /// Written by the daemon to ask for an update; watched by `thermo-update.path`. Its content is
    /// never read by the root side.
    pub fn update_request(&self) -> PathBuf {
        self.state().join("update-request")
    }
    pub fn run(&self) -> PathBuf {
        self.p("/run/thermo")
    }
    pub fn status_file(&self) -> PathBuf {
        self.run().join("status.json")
    }
    pub fn update_dir(&self) -> PathBuf {
        self.p("/var/lib/thermo-update")
    }
    pub fn journal(&self) -> PathBuf {
        self.update_dir().join("journal.json")
    }
    pub fn policy(&self) -> PathBuf {
        self.update_dir().join("policy.json")
    }
    pub fn policy_lock(&self) -> PathBuf {
        self.update_dir().join("policy.lock")
    }
    pub fn lock(&self) -> PathBuf {
        self.update_dir().join("update.lock")
    }
    pub fn last_check(&self) -> PathBuf {
        self.update_dir().join("last-check.json")
    }
    pub fn last_run(&self) -> PathBuf {
        self.update_dir().join("last-run.json")
    }
    pub fn log_file(&self) -> PathBuf {
        self.update_dir().join("update.log")
    }
    pub fn store(&self) -> PathBuf {
        self.update_dir().join("store")
    }
    pub fn incoming(&self) -> PathBuf {
        self.update_dir().join("incoming")
    }
    /// The recovery runner: a root-owned copy of the CLI made before the system is changed, outside
    /// the files dpkg replaces (`thermo-recover.service` runs it).
    pub fn recovery_runner(&self) -> PathBuf {
        self.update_dir().join("bin/thermo-recover")
    }
    /// Where the updater registers its recovery units (`/etc/systemd/system`).
    pub fn unit_dir(&self) -> PathBuf {
        self.p("/etc/systemd/system")
    }
    /// Exists from before a transaction changes anything until it is terminal and its policy
    /// saved: the recovery unit's `ConditionPathExists=`.
    pub fn recovery_marker(&self) -> PathBuf {
        self.update_dir().join("recovery-needed")
    }
    /// The updater's record of what its run's last `dpkg -i` left installed (review round 4).
    pub fn ownership(&self) -> PathBuf {
        self.update_dir().join("ownership.json")
    }
    /// dpkg's frontend lock (`/var/lib/dpkg/lock-frontend`; simulation: inside the root).
    pub fn dpkg_frontend_lock(&self) -> PathBuf {
        self.p("/var/lib/dpkg/lock-frontend")
    }
    /// Simulation only: what the simulated dpkg database says is installed.
    pub fn sim_installed(&self) -> PathBuf {
        self.p("/var/lib/thermo-sim/installed.json")
    }
    /// Simulation only: the simulated systemd's record of the running daemon.
    pub fn sim_service(&self) -> PathBuf {
        self.p("/var/lib/thermo-sim/service.json")
    }

    pub fn log(&self, line: &str) {
        thermo_service::update::fsutil::append_log(&self.log_file(), line);
    }
}

/// Accepts a dedicated simulation directory (the Mac rules, Docs/UPDATES.md "Testing without
/// touching the installation"): it must exist, carry [`SIM_MARKER`], must not be `/` or `$HOME`,
/// and must not be or lie inside a system location (`/usr`, `/etc`, `/var/lib`, `/run`, `/bin`,
/// `/sbin`, `/lib`, `/boot`, `/opt`, `/srv`, `/root`), compared after resolving links.
pub fn simulation_root(raw: &str) -> Result<PathBuf, String> {
    let real = std::fs::canonicalize(raw).map_err(|_| format!("--prefix {raw} does not exist"))?;
    if !real.join(SIM_MARKER).is_file() {
        return Err(format!(
            "--prefix {} has no {SIM_MARKER} marker file (create it to confirm this is a throwaway simulation root)",
            real.display()
        ));
    }
    let mut exact = vec![PathBuf::from("/")];
    if let Some(h) = std::env::var_os("HOME") {
        exact.push(std::fs::canonicalize(&h).unwrap_or_else(|_| PathBuf::from(h)));
    }
    if exact.contains(&real) {
        return Err(format!(
            "--prefix {} is not a dedicated directory",
            real.display()
        ));
    }
    for p in [
        "/usr",
        "/etc",
        "/var/lib",
        "/var/cache",
        "/run",
        "/bin",
        "/sbin",
        "/lib",
        "/lib64",
        "/boot",
        "/opt",
        "/srv",
        "/root",
        "/System",
        "/Library",
        "/Applications",
    ] {
        let base = std::fs::canonicalize(p).unwrap_or_else(|_| PathBuf::from(p));
        if real == base || real.starts_with(&base) {
            return Err(format!(
                "--prefix {} lies in the system location {p}",
                real.display()
            ));
        }
    }
    Ok(real)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_follow_the_root() {
        let s = Layout::system();
        assert_eq!(
            s.keys_file(),
            PathBuf::from("/usr/share/thermo/keys/UpdatePublicKeys.txt")
        );
        assert_eq!(s.status_file(), PathBuf::from("/run/thermo/status.json"));
        let sim = Layout::simulation(Path::new("/tmp/x"));
        assert_eq!(
            sim.journal(),
            PathBuf::from("/tmp/x/sys/var/lib/thermo-update/journal.json")
        );
        assert!(sim.simulate());
    }

    #[test]
    fn simulation_root_rules() {
        let d = std::env::temp_dir().join(format!("thermo-simroot-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        assert!(simulation_root(d.to_str().unwrap())
            .unwrap_err()
            .contains("marker"));
        std::fs::write(d.join(SIM_MARKER), "").unwrap();
        assert!(simulation_root(d.to_str().unwrap()).is_ok());
        assert!(simulation_root("/").is_err());
        assert!(simulation_root("/usr").is_err());
        assert!(simulation_root("/nonexistent-thermo").is_err());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
