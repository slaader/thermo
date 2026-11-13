//! What the update transaction does to a Linux system ([`thermo_service::update::txn::Effects`]).
//!
//! Real (root): under dpkg's frontend lock ([`FrontendLock`]), `DPKG_FRONTEND_LOCKED=1 dpkg -i
//! --force-confold <store>/<deb>` (the package's maintainer scripts restart
//! `thermo.service`), `systemctl start thermo.service`, a health check over dpkg's database,
//! `systemctl show`, `/run/thermo/status.json` and the installed keys. Every command is an absolute
//! path to a system binary, run with a cleared environment and stdin from /dev/null; the package is
//! the store's own verified copy (root 0700). Nothing user-writable is executed.
//!
//! Simulation (`--simulate --prefix <dir>`, never root): "dpkg" extracts the package into
//! `<prefix>/sys` with `dpkg-deb -x` (maintainer scripts are never run) and records the installed
//! version; "systemd" runs the package's `usr/libexec/thermo/thermod` as a child of nobody
//! (detached), whose status file the same health check reads.

use super::config::Settings;
use super::store::Store;
use crate::status::DaemonStatus;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use thermo_core::update::linux_feed;
use thermo_service::update::fsutil::{read_json, write_json};
use thermo_service::update::txn::{AppSession, Effects, Journal};
use thermo_wire::updates::InstalledVersion;

pub const DPKG: &str = "/usr/bin/dpkg";
pub const DPKG_DEB: &str = "/usr/bin/dpkg-deb";
pub const DPKG_QUERY: &str = "/usr/bin/dpkg-query";
pub const SYSTEMCTL: &str = "/usr/bin/systemctl";

/// A system command with a minimal environment.
pub fn command(program: &str) -> Command {
    let mut c = Command::new(program);
    c.env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env("LANG", "C.UTF-8")
        .env("DEBIAN_FRONTEND", "noninteractive")
        .stdin(Stdio::null());
    c
}

/// Runs and returns (success, stdout, stderr), with a deadline.
pub fn run(mut c: Command, deadline: Duration) -> Result<(bool, String, String), String> {
    c.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().map_err(|e| format!("{c:?}: {e}"))?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() > deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "{:?} did not finish within {} s",
                    c.get_program(),
                    deadline.as_secs()
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(e.to_string()),
        }
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    Ok((
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

/// `Package`, `Version`, `Architecture` of a `.deb` (`dpkg-deb -f`).
pub fn deb_fields(pkg: &Path) -> Result<(String, String, String), String> {
    let mut c = command(DPKG_DEB);
    c.arg("-f")
        .arg(pkg)
        .args(["Package", "Version", "Architecture"]);
    let (ok, out, err) = run(c, Duration::from_secs(60))?;
    if !ok {
        return Err(format!("dpkg-deb -f: {}", err.trim()));
    }
    let mut f = (String::new(), String::new(), String::new());
    for l in out.lines() {
        if let Some((k, v)) = l.split_once(':') {
            let v = v.trim().to_string();
            match k.trim() {
                "Package" => f.0 = v,
                "Version" => f.1 = v,
                "Architecture" => f.2 = v,
                _ => {}
            }
        }
    }
    Ok(f)
}

/// Whether a `.deb` has a `preinst` maintainer script (`dpkg-deb -I <deb> preinst`).
pub fn has_preinst(pkg: &Path) -> Result<bool, String> {
    let mut c = command(DPKG_DEB);
    c.arg("-I").arg(pkg).arg("preinst");
    let (ok, _, err) = run(c, Duration::from_secs(60))?;
    if ok {
        return Ok(true);
    }
    if err.contains("contains no control component") {
        return Ok(false);
    }
    Err(format!("dpkg-deb -I: {}", err.trim()))
}

/// The package carries exactly the name, version and architecture of `want`.
pub fn check_deb(pkg: &Path, want: &InstalledVersion) -> Result<(), String> {
    let (p, v, a) = deb_fields(pkg)?;
    let wv = linux_feed::deb_version(&want.version, want.build);
    if p != linux_feed::PACKAGE || v != wv || a != linux_feed::ARCHITECTURE {
        return Err(format!(
            "the package is {p} {v} ({a}), not {} {wv} ({})",
            linux_feed::PACKAGE,
            linux_feed::ARCHITECTURE
        ));
    }
    Ok(())
}

/// What dpkg says about the Thermo package — the rule of recovery (review round 3): the updater
/// itself never removes the package, so a removal can only be someone else's deliberate one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackageState {
    /// `install ok installed` (desired install or hold).
    Installed(InstalledVersion),
    /// Half-installed, unpacked, half-configured or awaiting triggers: an interrupted `dpkg -i`,
    /// the updater's own unfinished work. Recovery restores.
    Unfinished(String),
    /// Not installed, only config files left, or a removal requested (desired deinstall/purge):
    /// a deliberate removal. Recovery cancels and never reinstalls.
    Removed(String),
    /// dpkg could not be asked: recovery waits (stays pending).
    Unknown(String),
}

/// `${db:Status-Abbrev}` (desired, current[, error]) and `${Version}` → [`PackageState`].
pub fn classify(abbrev: &str, version: &str) -> PackageState {
    let a: Vec<char> = abbrev.trim().chars().collect();
    let (desired, current) = (
        a.first().copied().unwrap_or('u'),
        a.get(1).copied().unwrap_or('n'),
    );
    if matches!(desired, 'r' | 'p') {
        return PackageState::Removed(format!("dpkg state {}: removal requested", abbrev.trim()));
    }
    match current {
        'n' => PackageState::Removed("not installed".into()),
        'c' => PackageState::Removed("removed, only its configuration files remain (rc)".into()),
        'i' => match linux_feed::parse_deb_version(version) {
            Some((v, b)) => PackageState::Installed(InstalledVersion {
                version: v,
                build: b,
            }),
            None => PackageState::Unknown(format!("unparsable installed version {version}")),
        },
        _ => PackageState::Unfinished(format!("dpkg state {} ({version})", abbrev.trim())),
    }
}

/// `dpkg-query` for the Thermo package: (status abbreviation, version), `None` = no record.
fn dpkg_query() -> Result<Option<(String, String)>, String> {
    let mut c = command(DPKG_QUERY);
    c.args([
        "-W",
        "-f=${db:Status-Abbrev}\t${Version}",
        linux_feed::PACKAGE,
    ]);
    match run(c, Duration::from_secs(30)) {
        Ok((true, out, _)) => match out.split_once('\t') {
            Some((abbrev, version)) => Ok(Some((abbrev.trim().into(), version.trim().into()))),
            None => Err(format!("dpkg-query: {out}")),
        },
        Ok((false, _, err)) if err.contains("no packages found") => Ok(None),
        Ok((false, _, err)) => Err(format!("dpkg-query: {}", err.trim())),
        Err(e) => Err(e),
    }
}

/// The Thermo package's state per `dpkg-query`.
pub fn dpkg_state() -> PackageState {
    match dpkg_query() {
        Ok(Some((abbrev, version))) => classify(&abbrev, &version),
        Ok(None) => PackageState::Removed("not installed (purged)".into()),
        Err(e) => PackageState::Unknown(e),
    }
}

/// dpkg's list of the package's files: written anew on every unpack — also of the very same
/// package — and deleted on removal (verified on Debian 13; `--configure` leaves it alone).
pub const DPKG_LIST: &str = "/var/lib/dpkg/info/thermo.list";

/// What dpkg has installed, with the identity of that installation: the inode, modification and
/// change times and size of its file list ([`DPKG_LIST`]; simulation: the simulated dpkg record),
/// which dpkg writes with the current time on every unpack by anyone and deletes on removal.
/// Empty status = no record at all.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Snapshot {
    pub status: String,
    pub version: String,
    pub identity: String,
}

impl Snapshot {
    fn absent() -> Snapshot {
        Snapshot {
            status: String::new(),
            version: String::new(),
            identity: "-".into(),
        }
    }
}

/// The updater's own record of a run's package operation (`ownership.json`): written under dpkg's
/// frontend lock just before its `dpkg -i` (`after` empty) and again as soon as dpkg has exited.
/// A run acts on the package only while dpkg still shows exactly what it left there (review round
/// 4, finding 17).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Ownership {
    pub run: String,
    pub target: InstalledVersion,
    pub before: Snapshot,
    pub after: Option<Snapshot>,
}

/// [`Snapshot`] → [`PackageState`].
pub fn state_of(s: &Snapshot) -> PackageState {
    if s.status.is_empty() {
        return PackageState::Removed("not installed (purged)".into());
    }
    classify(&s.status, &s.version)
}

fn file_identity(p: &Path) -> String {
    use std::os::unix::fs::MetadataExt;
    match std::fs::symlink_metadata(p) {
        Ok(m) => format!(
            "{}:{}.{:09}:{}.{:09}:{}",
            m.ino(),
            m.mtime(),
            m.mtime_nsec(),
            m.ctime(),
            m.ctime_nsec(),
            m.len()
        ),
        Err(_) => "-".into(),
    }
}

/// `dpkg-query` for the Thermo package, with the identity of its file list (only the updater
/// reads it: metadata, never content).
pub fn dpkg_snapshot() -> Result<Snapshot, String> {
    Ok(match dpkg_query()? {
        Some((status, version)) => Snapshot {
            status,
            version,
            identity: file_identity(Path::new(DPKG_LIST)),
        },
        None => Snapshot::absent(),
    })
}

/// The installed Thermo package per dpkg (`install ok installed` only).
pub fn dpkg_installed() -> Option<InstalledVersion> {
    match dpkg_state() {
        PackageState::Installed(v) => Some(v),
        _ => None,
    }
}

/// Set while this process holds dpkg's frontend lock ([`FrontendLock`]).
static HOLDING_FRONTEND: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// dpkg's frontend lock, `/var/lib/dpkg/lock-frontend` (simulation: the same path in the root):
/// the fcntl write lock apt and dpkg take for a whole package operation. The updater holds it
/// from its check of the package's state through its `dpkg -i`, which runs with
/// `DPKG_FRONTEND_LOCKED=1` (dpkg(1): a frontend holds the lock) — so no other package operation
/// can remove or replace the package between the check and the install (review round 4,
/// finding 16). Released when dropped.
///
/// A classic POSIX record lock like apt's: closing *any* descriptor of the file in this process
/// would release it, so [`dpkg_busy`] does not open the file while it is held.
pub struct FrontendLock {
    _file: std::fs::File,
}

impl FrontendLock {
    /// Waits up to `wait` while another package operation holds it (`waiting` is told once).
    pub fn acquire(
        path: &Path,
        wait: Duration,
        waiting: &dyn Fn(&str),
    ) -> Result<FrontendLock, String> {
        use std::os::unix::fs::OpenOptionsExt;
        use std::os::unix::io::AsRawFd;
        if let Some(d) = path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o640)
            .open(path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let deadline = Instant::now() + wait;
        let mut told = false;
        loop {
            let mut fl: libc::flock = unsafe { std::mem::zeroed() };
            fl.l_type = libc::F_WRLCK as _;
            fl.l_whence = libc::SEEK_SET as _;
            if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &fl) } == 0 {
                HOLDING_FRONTEND.store(true, std::sync::atomic::Ordering::SeqCst);
                return Ok(FrontendLock { _file: file });
            }
            let err = std::io::Error::last_os_error();
            if !matches!(err.raw_os_error(), Some(libc::EAGAIN) | Some(libc::EACCES)) {
                return Err(format!("{}: {err}", path.display()));
            }
            if !told {
                waiting("waiting for dpkg's frontend lock (another package operation is running)");
                told = true;
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "dpkg's frontend lock was still held by another package operation after {} s",
                    wait.as_secs()
                ));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

impl Drop for FrontendLock {
    fn drop(&mut self) {
        HOLDING_FRONTEND.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// dpkg's frontend lock is held (apt or dpkg is running): `fcntl(F_GETLK)` on
/// `/var/lib/dpkg/lock-frontend`. False while this process holds it itself.
pub fn dpkg_busy() -> bool {
    if HOLDING_FRONTEND.load(std::sync::atomic::Ordering::SeqCst) {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::io::AsRawFd;
        let Ok(f) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/var/lib/dpkg/lock-frontend")
        else {
            return false;
        };
        let mut fl: libc::flock = unsafe { std::mem::zeroed() };
        fl.l_type = libc::F_WRLCK as _;
        fl.l_whence = libc::SEEK_SET as _;
        if unsafe { libc::fcntl(f.as_raw_fd(), libc::F_GETLK, &mut fl) } != 0 {
            return false;
        }
        fl.l_type as i32 != libc::F_UNLCK
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// `systemctl show thermo.service`: (active, MainPID).
pub fn service_state(unit: &str) -> Option<(String, String, u32)> {
    let mut c = command(SYSTEMCTL);
    c.args([
        "show",
        unit,
        "-p",
        "ActiveState",
        "-p",
        "SubState",
        "-p",
        "MainPID",
        "--no-pager",
    ]);
    let (ok, out, _) = run(c, Duration::from_secs(30)).ok()?;
    if !ok {
        return None;
    }
    let get = |k: &str| {
        out.lines()
            .find_map(|l| l.strip_prefix(&format!("{k}=")))
            .unwrap_or("")
            .to_string()
    };
    Some((
        get("ActiveState"),
        get("SubState"),
        get("MainPID").parse().unwrap_or(0),
    ))
}

fn alive(pid: u32) -> bool {
    pid > 0 && unsafe { libc::kill(pid as libc::pid_t, 0) } == 0
}

/// The process is a simulated daemon of exactly this root (`--simulate-root <root>` on its command
/// line): a recorded pid is never signalled after it was recycled by an unrelated process.
fn is_sim_daemon(pid: u32, root: &Path) -> bool {
    let Ok(cmd) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
        return false;
    };
    let args: Vec<&[u8]> = cmd.split(|b| *b == 0).collect();
    args.windows(2)
        .any(|w| w[0] == b"--simulate-root" && w[1] == root.as_os_str().as_encoded_bytes())
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct SimService {
    pid: u32,
}

pub struct LinuxEffects<'a> {
    pub s: &'a Settings,
    pub store: Store,
    /// Seconds a health check waits for the daemon (`--timeout`).
    pub timeout: u64,
    pub say: &'a dyn Fn(&str),
}

impl LinuxEffects<'_> {
    fn simulate(&self) -> bool {
        self.s.layout.simulate()
    }

    fn log_output(&self, what: &str, ok: bool, out: &str, err: &str) {
        self.s
            .log(&format!("{what}: {}", if ok { "ok" } else { "FAILED" }));
        for l in out.lines().chain(err.lines()).take(80) {
            self.s.log(&format!("  {l}"));
        }
    }

    fn sim_installed(&self) -> Option<InstalledVersion> {
        match self.package_state() {
            PackageState::Installed(v) => Some(v),
            _ => None,
        }
    }

    /// dpkg's state of the package (simulation: the simulated record, `status` like
    /// `${db:Status-Abbrev}`, default `ii`; no record = not installed).
    pub fn package_state(&self) -> PackageState {
        if !self.simulate() {
            return dpkg_state();
        }
        match self.sim_snapshot() {
            Ok(s) => state_of(&s),
            Err(e) => PackageState::Unknown(e),
        }
    }

    /// What dpkg has installed now, with the identity of that installation ([`Snapshot`]).
    pub fn snapshot(&self) -> Result<Snapshot, String> {
        if self.simulate() {
            self.sim_snapshot()
        } else {
            dpkg_snapshot()
        }
    }

    /// Simulation: the simulated dpkg record and the identity of its file.
    fn sim_snapshot(&self) -> Result<Snapshot, String> {
        #[derive(serde::Deserialize)]
        struct Record {
            version: String,
            build: i64,
            #[serde(default)]
            status: Option<String>,
        }
        let path = self.s.layout.sim_installed();
        match read_json::<Record>(&path, 64 * 1024) {
            Some(r) => Ok(Snapshot {
                status: r.status.unwrap_or_else(|| "ii".into()).trim().into(),
                version: linux_feed::deb_version(&r.version, r.build),
                identity: file_identity(&path),
            }),
            None if path.exists() => Err("unreadable simulated dpkg record".into()),
            None => Ok(Snapshot::absent()),
        }
    }

    /// Whether the package is still exactly what run `j` started from or left there itself
    /// (review round 4, finding 17): the build it started from while it has not run dpkg yet;
    /// exactly the state its last `dpkg -i` left (status, version, file-list identity) after that;
    /// and while that dpkg was interrupted together with the run, an unfinished state or the build
    /// from before or the one being installed. A removal never is, nor is an install by anyone
    /// else (a new file list).
    fn owns(&self, j: &Journal, now: &Snapshot) -> Result<(), String> {
        let state = state_of(now);
        if let PackageState::Removed(why) = &state {
            return Err(format!("the package was removed ({why})"));
        }
        let record =
            read_json::<Ownership>(&self.s.layout.ownership(), 64 * 1024).filter(|r| r.run == j.id);
        let ours = match (&record, &state) {
            (None, PackageState::Installed(v)) => *v == j.from,
            (None, _) => false,
            (Some(Ownership { after: Some(a), .. }), _) => a == now,
            (Some(_), PackageState::Unfinished(_)) => true,
            (Some(r), PackageState::Installed(_)) => {
                now.version == r.before.version
                    || now.version == linux_feed::deb_version(&r.target.version, r.target.build)
            }
            (Some(_), _) => false,
        };
        if ours {
            Ok(())
        } else {
            Err(format!(
                "the package was changed by another package operation (dpkg: {} {})",
                now.status, now.version
            ))
        }
    }

    /// The install itself, under dpkg's frontend lock held by the caller: `dpkg -i`, or in the
    /// simulation `dpkg-deb -x` and the simulated dpkg record.
    fn run_dpkg(
        &self,
        package: &Path,
        target: &InstalledVersion,
        step: &str,
    ) -> Result<(), String> {
        if self.simulate() {
            let root = &self.s.layout.root;
            let mut c = command(DPKG_DEB);
            c.arg("-x").arg(package).arg(root);
            let (ok, out, err) = run(c, Duration::from_secs(300))?;
            self.log_output(&format!("{step}: dpkg-deb -x (simulation)"), ok, &out, &err);
            if !ok {
                return Err(format!("dpkg-deb -x failed: {}", err.trim()));
            }
            if let Some(d) = self.s.layout.sim_installed().parent() {
                std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
            }
            return write_json(&self.s.layout.sim_installed(), target).map_err(|e| e.to_string());
        }
        let mut c = command(DPKG);
        // This process holds dpkg's frontend lock: dpkg must not try to take it again.
        c.env("DPKG_FRONTEND_LOCKED", "1");
        c.args(["-i", "--force-confold"]).arg(package);
        let (ok, out, err) = run(c, Duration::from_secs(900))?;
        self.log_output(
            &format!("{step}: dpkg -i {}", package.display()),
            ok,
            &out,
            &err,
        );
        if ok {
            Ok(())
        } else {
            Err(format!(
                "dpkg -i failed: {}",
                err.lines().last().unwrap_or("").trim()
            ))
        }
    }

    /// Simulation only, a test barrier: held right before "dpkg" runs — after the state check, the
    /// point where a real `dpkg -i` child can be preempted before it takes dpkg's lock (review
    /// round 4, finding 16) — while `<root>/.thermo-sim-hold-dpkg` exists (at most 60 s).
    fn sim_barrier(&self) {
        if !self.simulate() {
            return;
        }
        let hold = self.s.layout.root.join(".thermo-sim-hold-dpkg");
        if !hold.exists() {
            return;
        }
        self.s.log("simulation: dpkg held at the test barrier");
        let deadline = Instant::now() + Duration::from_secs(60);
        while hold.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The daemon's main pid (systemd's MainPID; simulation: the recorded child).
    fn main_pid(&self) -> Result<u32, String> {
        if self.simulate() {
            let s: SimService = read_json(&self.s.layout.sim_service(), 4096)
                .ok_or("the simulated thermo.service is not running")?;
            return if alive(s.pid) {
                Ok(s.pid)
            } else {
                Err(format!("the simulated daemon (pid {}) exited", s.pid))
            };
        }
        let (active, sub, pid) =
            service_state(crate::layout::SERVICE).ok_or("systemctl show thermo.service failed")?;
        if active != "active" || sub != "running" || pid == 0 {
            return Err(format!("thermo.service is {active}/{sub}"));
        }
        Ok(pid)
    }

    fn health_once(&self, want: &InstalledVersion, keys: &[String]) -> Result<u32, String> {
        let installed = self.installed();
        if installed.as_ref() != Some(want) {
            return Err(format!(
                "dpkg reports {}",
                installed
                    .map(|v| format!("{} (build {})", v.version, v.build))
                    .unwrap_or_else(|| "no installed thermo package".into())
            ));
        }
        let pid = self.main_pid()?;
        let st = DaemonStatus::load(&self.s.layout.status_file())?;
        if st.pid != pid {
            return Err(format!(
                "the status file is from pid {}, not the service's pid {pid} (not started yet?)",
                st.pid
            ));
        }
        if st.version != want.version || st.build != want.build {
            return Err(format!(
                "the daemon runs {} (build {}), expected {} (build {})",
                st.version, st.build, want.version, want.build
            ));
        }
        let age = st.age(thermo_core::clock::unix_now()).unwrap_or(f64::MAX);
        if age > 10.0 {
            return Err(format!("the daemon's status is {age:.0} s old"));
        }
        let mut have = super::config::read_keys(&self.s.layout.keys_file())?;
        let mut want_keys = keys.to_vec();
        have.sort();
        have.dedup();
        want_keys.sort();
        want_keys.dedup();
        if have != want_keys {
            return Err("the installed update keys are not the release's keys".into());
        }
        Ok(pid)
    }

    fn start_sim_daemon(&self) -> Result<(), String> {
        let l = &self.s.layout;
        if let Some(old) = read_json::<SimService>(&l.sim_service(), 4096) {
            if alive(old.pid) && is_sim_daemon(old.pid, &l.root) {
                unsafe { libc::kill(old.pid as libc::pid_t, libc::SIGTERM) };
                for _ in 0..50 {
                    if !alive(old.pid) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                if alive(old.pid) {
                    unsafe { libc::kill(old.pid as libc::pid_t, libc::SIGKILL) };
                }
            }
        }
        let _ = std::fs::remove_file(l.sim_service());
        let bin = l.daemon();
        if !bin.is_file() {
            return Err(format!("{} is not installed", bin.display()));
        }
        std::fs::create_dir_all(l.run()).map_err(|e| e.to_string())?;
        let mut c = Command::new(&bin);
        c.arg("--simulate-root")
            .arg(&l.root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // The updater ignores SIGHUP/SIGINT/SIGTERM while it runs (run::shield) and ignored
        // signals survive exec: the daemon gets the default dispositions back, so the next
        // restart can stop it (found by the update simulation).
        #[cfg(unix)]
        unsafe {
            use std::os::unix::process::CommandExt;
            c.pre_exec(|| {
                for sig in [libc::SIGHUP, libc::SIGINT, libc::SIGTERM, libc::SIGPIPE] {
                    libc::signal(sig, libc::SIG_DFL);
                }
                libc::setsid();
                Ok(())
            });
        }
        let child = c.spawn().map_err(|e| format!("{}: {e}", bin.display()))?;
        let pid = child.id();
        // Reap it in the background so it never lingers as a zombie of this process.
        std::thread::spawn(move || {
            let mut child = child;
            let _ = child.wait();
        });
        if let Some(d) = l.sim_service().parent() {
            let _ = std::fs::create_dir_all(d);
        }
        write_json(&l.sim_service(), &SimService { pid }).map_err(|e| e.to_string())
    }
}

impl Effects for LinuxEffects<'_> {
    fn log(&self, line: &str) {
        self.s.log(line);
        (self.say)(line);
    }

    fn installed(&self) -> Option<InstalledVersion> {
        if self.simulate() {
            self.sim_installed()
        } else {
            dpkg_installed()
        }
    }

    fn installer_busy(&self) -> bool {
        !self.simulate() && dpkg_busy()
    }

    // A headless host has no app instances to stop or restart.
    fn list_apps(&self, _j: &Journal) -> Vec<AppSession> {
        vec![]
    }
    fn quit_apps(&self, _j: &Journal, _targets: &[AppSession]) {}
    fn wait_apps(&self, _j: &Journal) -> Result<(), String> {
        Ok(())
    }
    fn start_apps(&self, _j: &Journal) -> Vec<(u32, u64)> {
        vec![]
    }

    /// The store's verified copy, unchanged since it was stored, carrying `want`'s name, version
    /// and architecture.
    fn verify(&self, package: &Path, want: &InstalledVersion) -> Result<(), String> {
        let s = self
            .store
            .get(want.build)
            .ok_or_else(|| format!("build {} is not in the package store", want.build))?;
        if s.package() != package {
            return Err(format!("{} is not the stored package", package.display()));
        }
        self.store.verify_integrity(&s)?;
        check_deb(package, want)?;
        // A lower build is installed directly with `dpkg -i` and the package is never removed
        // (review round 3). A `preinst` could refuse that downgrade; Thermo's packages ship none,
        // so such a target is refused here — inside the journaled transaction, before dpkg runs.
        let downgrade = self.installed().is_some_and(|i| want.build < i.build);
        if downgrade && has_preinst(package)? {
            return Err(format!(
                "build {}'s package ships a preinst, which could refuse a downgrade; Thermo installs a lower build only directly with dpkg -i and never removes the package, so it is not installed",
                want.build
            ));
        }
        Ok(())
    }

    /// Not this run's package any more (removed, or replaced by another package operation).
    /// dpkg that cannot be asked decides nothing here; an install refuses then (under the lock).
    fn superseded(&self, j: &Journal) -> Option<String> {
        let now = self.snapshot().ok()?;
        self.owns(j, &now).err()
    }

    /// dpkg installs a lower version directly; the updater never removes the package.
    fn uninstall_fallback(&self) -> bool {
        false
    }

    fn install(&self, package: &Path, j: &Journal, step: &str) -> Result<(), String> {
        // dpkg's frontend lock from the state check through dpkg (review round 4, finding 16):
        // a removal either finished before (seen below) or waits until this install is done.
        let _frontend = FrontendLock::acquire(
            &self.s.layout.dpkg_frontend_lock(),
            Duration::from_secs(300),
            &|m: &str| self.log(m),
        )
        .map_err(|e| format!("{step}: {e}"))?;
        let now = self
            .snapshot()
            .map_err(|e| format!("{step}: dpkg cannot be asked ({e})"))?;
        // Never undo a deliberate removal, also not one made while this run was between steps.
        if let PackageState::Removed(why) = state_of(&now) {
            return Err(format!(
                "{step}: the package was removed ({why}); a deliberate removal is never undone"
            ));
        }
        // Only over exactly what this run started from or left there itself (finding 17).
        self.owns(j, &now)
            .map_err(|why| format!("{step}: {why}; nothing is installed over it"))?;
        let (_, v, _) = deb_fields(package)?;
        let (version, build) = linux_feed::parse_deb_version(&v)
            .ok_or_else(|| format!("unparsable package version {v}"))?;
        let mut record = Ownership {
            run: j.id.clone(),
            target: InstalledVersion { version, build },
            before: now,
            after: None,
        };
        write_json(&self.s.layout.ownership(), &record)
            .map_err(|e| format!("{step}: cannot record the install ({e}); dpkg was not run"))?;
        self.sim_barrier();
        let result = self.run_dpkg(package, &record.target, step);
        // Still under the lock: exactly what this dpkg left, the reference for every later step.
        match self.snapshot() {
            Ok(after) => {
                record.after = Some(after);
                if let Err(e) = write_json(&self.s.layout.ownership(), &record) {
                    self.s
                        .log(&format!("{step}: cannot record the installed state: {e}"));
                }
            }
            Err(e) => self
                .s
                .log(&format!("{step}: dpkg cannot be asked after dpkg -i: {e}")),
        }
        result
    }

    /// Not used on Linux: the updater never removes the package (`uninstall_fallback` is false),
    /// so a dpkg removal can only be someone else's deliberate one (review round 3).
    fn uninstall(&self, _package: &Path, _j: &Journal, step: &str) -> Result<(), String> {
        Err(format!(
            "{step}: the Linux updater never removes the package"
        ))
    }

    fn start_service(&self, _j: &Journal) -> Result<(), String> {
        if self.simulate() {
            return self.start_sim_daemon();
        }
        let mut reload = command(SYSTEMCTL);
        reload.arg("daemon-reload");
        let _ = run(reload, Duration::from_secs(60));
        // The package's postinst already restarted it; this only starts a stopped service.
        let mut c = command(SYSTEMCTL);
        c.args(["start", crate::layout::SERVICE]);
        let (ok, out, err) = run(c, Duration::from_secs(120))?;
        self.log_output("systemctl start thermo.service", ok, &out, &err);
        if ok {
            Ok(())
        } else {
            Err(format!("systemctl start thermo.service: {}", err.trim()))
        }
    }

    /// Polls until `want` is installed, the service runs it and its status file is fresh, then
    /// checks once more after 3 s (a crash loop must not pass).
    fn health(&self, want: &InstalledVersion, keys: &[String], j: &Journal) -> Option<String> {
        let deadline = Instant::now() + Duration::from_secs(self.timeout.max(5));
        let mut last = String::from("not checked");
        while Instant::now() < deadline {
            // Removed or replaced by someone else: nothing left to wait for (finding 17).
            if let Some(why) = self.superseded(j) {
                self.s.log(&format!("health: stopped: {why}"));
                return Some(why);
            }
            match self.health_once(want, keys) {
                Ok(pid) => {
                    std::thread::sleep(Duration::from_secs(3));
                    match self.health_once(want, keys) {
                        Ok(p) if p == pid => {
                            self.s
                                .log(&format!("health: build {} healthy (pid {pid})", want.build));
                            return None;
                        }
                        Ok(p) => last = format!("the daemon restarted (pid {pid} → {p})"),
                        Err(e) => last = e,
                    }
                }
                Err(e) => last = e,
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        self.s
            .log(&format!("health: build {} not healthy: {last}", want.build));
        Some(last)
    }

    fn commit(&self, j: &Journal) -> Result<(), String> {
        self.store
            .set_active(j.to.build)
            .map_err(|e| format!("store: {e}"))?;
        self.store
            .prune(super::store::KEEP, &[j.to.build, j.from.build]);
        Ok(())
    }

    fn active_build(&self) -> Option<i64> {
        self.store.active()
    }
}

/// The package file a stored build would be installed from (for journals).
pub fn package_of(store: &Store, build: i64) -> Option<PathBuf> {
    store.get(build).map(|s| s.package())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review round 3: the dpkg state decides recovery. Removed = cancel; unfinished = restore.
    #[test]
    fn dpkg_states_classify_for_recovery() {
        let v = "0.18.0-121";
        assert!(matches!(classify("ii ", v), PackageState::Installed(x) if x.build == 121));
        assert!(matches!(classify("hi ", v), PackageState::Installed(_)));
        for removed in ["rc ", "pc ", "un ", "pn ", "ri ", "pi ", "rH ", "rF "] {
            assert!(
                matches!(classify(removed, v), PackageState::Removed(_)),
                "{removed}"
            );
        }
        for unfinished in ["iH ", "iU ", "iF ", "iW ", "it ", "iHR"] {
            assert!(
                matches!(classify(unfinished, v), PackageState::Unfinished(_)),
                "{unfinished}"
            );
        }
        assert!(matches!(
            classify("ii ", "garbage"),
            PackageState::Unknown(_)
        ));
    }
}
