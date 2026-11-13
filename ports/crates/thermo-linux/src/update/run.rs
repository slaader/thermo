//! `thermo update check | apply | rollback | status` on Linux, and the daemon's answer to another
//! computer's "update" request (Docs/UPDATES.md, "Linux").
//!
//! * `check` runs as any user: it fetches and verifies the signed envelope with the installed keys
//!   and evaluates it (as root it also records the check and raises the stale-feed floor).
//! * `apply`, `rollback` and the recovery of an interrupted transaction need **root** (`sudo thermo
//!   update`); otherwise exit 11 before anything changes. They hold `update.lock` (a second one exits
//!   5), recover first, then run the journaled transaction of `thermo_service::update::txn` with the
//!   dpkg effects. SIGHUP/SIGINT/SIGTERM are ignored while it runs, so a dropped SSH session cannot
//!   leave dpkg half done.
//! * The daemon (unprivileged) answers "update" by checking the feed itself and, when a newer build
//!   is installable, touching `/var/lib/thermo/update-request`; `thermo-update.path` then starts the
//!   root oneshot `thermo-update.service` = `thermo update apply --unattended`, which uses only the
//!   system feed and keys and never reads that file.

use super::config::Settings;
use super::effects::{check_deb, LinuxEffects};
use super::store::Store;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;
use thermo_core::update::{linux_feed, open_linux, verify_deb, LinuxManifest};
use thermo_service::update::client::ClientError;
use thermo_service::update::fetch;
use thermo_service::update::fsutil::{new_run_id, now_iso, read_bounded, write_json, Lock};
use thermo_service::update::proto::RunResult;
use thermo_service::update::txn::{apply_policy, exit_code, Faults, Journal, Mode, Transaction};
use thermo_wire::updates::{InstalledVersion, UpdateDecision, UpdatePolicy};
use thermo_wire::updates_linux::decision_name;
use thermo_wire::{UpdateReply, UpdateState};

pub const MAX_ENVELOPE: u64 = 128 * 1024;

#[derive(Debug, Clone, Default)]
pub struct ApplyOptions {
    pub allow_quarantined: bool,
    pub allow_no_rollback: bool,
    /// Health-check timeout, seconds (default 60).
    pub timeout: u64,
    pub faults: Faults,
    /// Why this run happens ("cli", "remote request").
    pub reason: String,
    /// `thermo-update.service` on behalf of another computer (`--unattended`).
    pub unattended: bool,
    /// Test hooks (simulation only): stop right after the terminal journal write, before the
    /// update policy is written (`--test-inject crash-after:policy`); make the policy write fail
    /// (`--test-inject fail:policy-write`).
    pub crash_before_policy: bool,
    pub fail_policy_write: bool,
    /// Test hook (simulation only): stop right after the recovery marker is written, before the
    /// transaction's first journal (`--test-inject crash-after:marker`).
    pub crash_after_marker: bool,
}

/// A verified, evaluated offer.
#[derive(Debug, Clone)]
pub struct Checked {
    pub status: String,
    pub explain: String,
    /// `update check` exit code: 10 available, 0 nothing to do, 12 refused as unsafe.
    pub code: i32,
    pub installed: InstalledVersion,
    pub manifest: LinuxManifest,
    pub envelope: Vec<u8>,
    pub url: String,
    pub decision: UpdateDecision,
}

impl Checked {
    pub fn json(&self) -> Value {
        json!({"status": self.status, "explain": self.explain,
            "installed": format!("{} (build {})", self.installed.version, self.installed.build),
            "available": self.manifest.offered(), "version": self.manifest.version,
            "build": self.manifest.build, "notes": self.manifest.notes, "feed": self.url,
            "minimumGlibc": self.manifest.minimum_os})
    }
}

/// This binary's version (the installed package's, unless an update is half done).
pub fn this() -> InstalledVersion {
    InstalledVersion {
        version: thermo_version::VERSION.into(),
        build: thermo_version::BUILD,
    }
}

pub fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

/// The running glibc ("2.41" → (2, 41, 0)); macOS (tests): (99, 0, 0).
pub fn glibc() -> (i64, i64, i64) {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        extern "C" {
            fn gnu_get_libc_version() -> *const libc::c_char;
        }
        let v = unsafe { std::ffi::CStr::from_ptr(gnu_get_libc_version()) }
            .to_string_lossy()
            .into_owned();
        thermo_wire::updates::os_version(&v).unwrap_or((0, 0, 0))
    }
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    {
        (99, 0, 0)
    }
}

pub fn explain(status: &str, m: &LinuxManifest, floor: Option<i64>) -> String {
    match status {
        "available" => "Update available.".into(),
        "up-to-date" => "Up to date.".into(),
        "downgrade-refused" => "The feed offers an older build; downgrades are refused (use 'thermo update rollback').".into(),
        "requires-newer-glibc" => format!("The update needs glibc {} or newer (a newer distribution release).", m.minimum_os),
        "inconsistent-version" => "Refused: a higher build with a lower version (publisher error).".into(),
        "stale-feed" => format!(
            "Refused: the feed offers build {} but already offered build {} (replayed or rolled-back feed).",
            m.build,
            floor.map(|b| b.to_string()).unwrap_or_else(|| "a newer".into())
        ),
        "quarantined" => format!(
            "Build {} failed its health check here or was rolled back; it is not offered again (sudo thermo update apply --allow-quarantined to retry).",
            m.build
        ),
        other => other.to_string(),
    }
}

fn effects<'a>(s: &'a Settings, timeout: u64, say: &'a dyn Fn(&str)) -> LinuxEffects<'a> {
    LinuxEffects {
        s,
        store: Store::new(s.layout.store()),
        timeout: if timeout == 0 { 60 } else { timeout },
        say,
    }
}

fn not_configured(s: &Settings) -> ClientError {
    if let Some(p) = &s.feed_problem {
        return ClientError::new(2, p.clone());
    }
    if s.feed.is_none() {
        ClientError::new(
            15,
            format!(
                "Updates are not configured: no feed URL (feed = … in {}, or --feed)",
                s.layout.config_file().display()
            ),
        )
    } else {
        ClientError::new(
            15,
            format!(
                "Updates are not configured: {}",
                s.keys_problem
                    .clone()
                    .unwrap_or_else(|| "no trusted key".into())
            ),
        )
    }
}

fn need_root(s: &Settings, what: &str) -> Result<(), ClientError> {
    if s.layout.simulate() || is_root() {
        return Ok(());
    }
    Err(ClientError::new(
        11,
        format!("{what} installs a system package and must run as root: sudo thermo update {}; nothing was changed", if what == "rollback" { "rollback" } else { "apply" }),
    ))
}

/// The installed build: dpkg's record (simulation: the simulated one), else this binary.
pub fn installed(s: &Settings) -> InstalledVersion {
    let e = effects(s, 0, &|_| {});
    thermo_service::update::txn::Effects::installed(&e).unwrap_or_else(this)
}

fn load_policy(s: &Settings) -> UpdatePolicy {
    thermo_service::update::policy::load(&s.layout.policy()).unwrap_or_default()
}

fn ensure_update_dir(s: &Settings) -> Result<(), ClientError> {
    let d = s.layout.update_dir();
    std::fs::create_dir_all(&d)
        .map_err(|e| ClientError::new(1, format!("{}: {e}", d.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755));
    }
    Ok(())
}

pub fn fetch_envelope(url: &str) -> Result<Vec<u8>, ClientError> {
    fetch::get(url, MAX_ENVELOPE, Duration::from_secs(60)).map_err(ClientError::from)
}

/// Fetch, verify and evaluate the entry point. `record` (root) saves the check and raises the
/// stale-feed floor in one locked read-modify-write.
pub fn check(s: &Settings, allow_q: bool, record: bool) -> Result<Checked, ClientError> {
    if !s.configured() {
        return Err(not_configured(s));
    }
    let url = s.envelope_url().unwrap_or_default();
    let envelope = fetch_envelope(&url)?;
    evaluate(s, &url, envelope, allow_q, record)
}

fn evaluate(
    s: &Settings,
    url: &str,
    envelope: Vec<u8>,
    allow_q: bool,
    record: bool,
) -> Result<Checked, ClientError> {
    let m = open_linux(&envelope, &s.keys).map_err(|e| ClientError::new(12, e.to_string()))?;
    let installed = installed(s);
    let os = glibc();
    // The last transaction's terminal policy (quarantine, release, floor) counts before any offer
    // is evaluated, also when it was never written (review round 1, finding 3).
    let journal = Journal::load(&s.layout.journal());
    let d = if record {
        ensure_update_dir(s)?;
        thermo_service::update::policy::update(&s.layout.policy(), &s.layout.policy_lock(), |p| {
            if let Some(j) = &journal {
                apply_policy(p, j);
            }
            let d = m.evaluate(&installed, p, os, allow_q);
            if !matches!(d, UpdateDecision::StaleFeed(_)) {
                p.see(m.build);
            }
            d
        })
        .map_err(|e| ClientError::new(1, format!("the update policy cannot be updated: {e}")))?
        .0
    } else {
        let mut p = load_policy(s);
        if let Some(j) = &journal {
            apply_policy(&mut p, j);
        }
        m.evaluate(&installed, &p, os, allow_q)
    };
    let floor = match d {
        UpdateDecision::StaleFeed(b) => Some(b),
        _ => None,
    };
    let status = decision_name(&d).to_string();
    let code = match d {
        UpdateDecision::Available => 10,
        UpdateDecision::InconsistentVersion | UpdateDecision::StaleFeed(_) => 12,
        _ => 0,
    };
    let c = Checked {
        explain: explain(&status, &m, floor),
        status,
        code,
        installed,
        manifest: m,
        envelope,
        url: url.to_string(),
        decision: d,
    };
    if record {
        let mut v = c.json();
        v["checkedAt"] = json!(now_iso());
        let _ = write_json(&s.layout.last_check(), &v);
    }
    Ok(c)
}

/// Downloads the package of `m` into `incoming/` (root 0700), verifies size, SHA-256 and the
/// package's own name/version/architecture, and moves it into the store.
fn download_and_store(
    s: &Settings,
    store: &Store,
    m: &LinuxManifest,
    envelope: &[u8],
    feed_url: &str,
    say: &dyn Fn(&str),
) -> Result<PathBuf, ClientError> {
    if let Some(st) = store.get(m.build) {
        if store.verify(&st, &s.keys).is_ok() {
            return Ok(st.package());
        }
    }
    let inc = s.layout.incoming();
    std::fs::create_dir_all(&inc)
        .map_err(|e| ClientError::new(1, format!("{}: {e}", inc.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&inc, std::fs::Permissions::from_mode(0o700));
    }
    let part = inc.join(format!(".{}.{}.part", m.build, std::process::id()));
    let pkg_url = fetch::join(&fetch::dir_of(feed_url), &m.url);
    say(&format!("Downloading {pkg_url} ({} bytes)", m.size));
    s.log(&format!("download {pkg_url}"));
    let deadline = Duration::from_secs(300.max(m.size as u64 / 250_000));
    fetch::to_file(&pkg_url, m.size as u64, deadline, &part)?;
    let result = verify_deb(&part, m)
        .map_err(|e| ClientError::new(12, e.to_string()))
        .and_then(|_| {
            check_deb(&part, &m.installed_version()).map_err(|e| ClientError::new(12, e))
        });
    if let Err(e) = result {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    say("Package size, SHA-256 and control fields verified");
    let st = store
        .put(m, envelope, &part)
        .map_err(|e| ClientError::new(1, e))?;
    Ok(st.package())
}

/// Makes sure a failed update can roll back: a verified package of the installed build from the
/// feed's immutable `releases/<build>/stable.json`.
fn seed(
    s: &Settings,
    store: &Store,
    feed_url: &str,
    installed: &InstalledVersion,
    allow_no_rollback: bool,
    say: &dyn Fn(&str),
) -> Result<Option<PathBuf>, ClientError> {
    if let Some(st) = store.get(installed.build) {
        if store.verify_integrity(&st).is_ok() {
            return Ok(Some(st.package()));
        }
    }
    let seed_url = fetch::join(
        &fetch::dir_of(feed_url),
        &linux_feed::release_envelope(installed.build),
    );
    let r = (|| {
        let env = fetch_envelope(&seed_url)?;
        let m = open_linux(&env, &s.keys).map_err(|e| ClientError::new(12, e.to_string()))?;
        if m.installed_version() != *installed {
            return Err(ClientError::new(
                12,
                format!(
                    "{seed_url} is {}, not the installed build {}",
                    m.offered(),
                    installed.build
                ),
            ));
        }
        let p = download_and_store(s, store, &m, &env, feed_url, say)?;
        // The precondition is the retained bytes, not a successful call (review round 1,
        // finding 1): re-verify what the undo would install.
        let kept = store.get(installed.build).ok_or_else(|| {
            ClientError::new(1, format!("build {} is not in the store", installed.build))
        })?;
        store
            .verify_integrity(&kept)
            .map_err(|e| ClientError::new(12, e))?;
        say(&format!(
            "Stored a verified package of the installed build {} for rollback",
            installed.build
        ));
        Ok(p)
    })();
    match r {
        Ok(p) => Ok(Some(p)),
        Err(e) if allow_no_rollback => {
            say(&format!("No rollback package for build {} ({}); continuing without one (--allow-no-rollback)", installed.build, e.message));
            Ok(None)
        }
        Err(e) => Err(ClientError::new(
            if e.code == 12 { 12 } else { 1 },
            format!("no verified package of the installed build {} is available, so a failed update could not be rolled back ({}); nothing was changed. Use --allow-no-rollback to install anyway", installed.build, e.message),
        )),
    }
}

fn result_of(j: &Journal, run_id: &str) -> RunResult {
    let r = j.result.clone().unwrap_or_else(|| "failed".into());
    RunResult {
        run_id: run_id.into(),
        exit_code: exit_code(&r),
        message: j.message.clone(),
        mode: Some(match j.mode {
            Mode::Install => "install".into(),
            Mode::Rollback => "rollback".into(),
        }),
        from: Some(j.from.build),
        to: Some(j.to.build),
        pending: j.pending(),
        simulate: j.simulate,
        at: now_iso(),
        result: r,
    }
}

fn plain(run_id: &str, result: &str, message: impl Into<String>, s: &Settings) -> RunResult {
    RunResult {
        run_id: run_id.into(),
        exit_code: exit_code(result),
        result: result.into(),
        message: message.into(),
        mode: None,
        from: None,
        to: None,
        pending: false,
        simulate: s.layout.simulate(),
        at: now_iso(),
    }
}

/// Applies the terminal policy of `j` (idempotent). An error is reported, never ignored: the
/// journal stays the evidence and every later run applies it again before it does anything else.
fn finish(s: &Settings, j: &Journal, fail: bool) -> Result<(), String> {
    if fail {
        return Err("policy write failed (injected)".into());
    }
    thermo_service::update::policy::update(&s.layout.policy(), &s.layout.policy_lock(), |p| {
        apply_policy(p, j)
    })
    .map(|_| ())
}

/// Applies the last journal's terminal policy (`finish` again) before a new transaction or a
/// recovery may replace that journal. Err = the policy cannot be saved: nothing else may run.
fn reapply_journal_policy(s: &Settings) -> Result<(), ClientError> {
    let Some(j) = Journal::load(&s.layout.journal()) else {
        return Ok(());
    };
    finish(s, &j, false).map_err(|e| {
        ClientError::new(
            1,
            format!(
                "the update policy of the last transaction ({}) cannot be saved ({e}); nothing else runs until it can",
                j.id
            ),
        )
    })
}

/// Before a transaction changes anything: keep a root-owned copy of the CLI as the recovery runner
/// (outside the files dpkg replaces, so an interrupted unpack or an unstartable new build cannot
/// take it away) and write the marker that makes `thermo-recover.service` run it at boot,
/// every 5 minutes and when the update unit fails (review round 1, finding 2).
fn prepare_recovery(s: &Settings, run_id: &str) -> Result<(), ClientError> {
    let fail = |e: String| {
        ClientError::new(
            1,
            format!("cannot prepare the recovery runner ({e}); nothing was changed"),
        )
    };
    let src = s.layout.cli();
    let meta =
        std::fs::symlink_metadata(&src).map_err(|e| fail(format!("{}: {e}", src.display())))?;
    if !meta.file_type().is_file() {
        return Err(fail(format!("{} is not a regular file", src.display())));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if !s.layout.simulate() && (meta.uid() != 0 || meta.mode() & 0o022 != 0) {
            return Err(fail(format!(
                "{} is not root-owned and protected",
                src.display()
            )));
        }
    }
    let runner = s.layout.recovery_runner();
    let dir = runner.parent().expect("bin dir");
    std::fs::create_dir_all(dir).map_err(|e| fail(e.to_string()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let tmp = dir.join(format!(".thermo-recover.{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let copied = (|| -> std::io::Result<()> {
        std::fs::copy(&src, &tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
        }
        std::fs::File::open(&tmp)?.sync_all()?;
        std::fs::rename(&tmp, &runner)
    })();
    if let Err(e) = copied {
        let _ = std::fs::remove_file(&tmp);
        return Err(fail(format!("{}: {e}", runner.display())));
    }
    // The registration exists before the marker that activates it.
    register_recovery(s).map_err(fail)?;
    let body = serde_json::to_vec(&json!({"runId": run_id, "at": now_iso()})).unwrap_or_default();
    thermo_service::update::fsutil::write_durably(&s.layout.recovery_marker(), &body)
        .map_err(|e| fail(format!("{}: {e}", s.layout.recovery_marker().display())))
}

/// The updater's own recovery units (not package files; review round 2, finding 8).
const RECOVER_SERVICE_TEXT: &str = "\
# Written by the Thermo updater while an update is unfinished (not a package file, so no package
# removal or downgrade can delete it); removed when the update is finished, or cancelled by a
# deliberate apt remove/purge. Runs the root-owned copy of the CLI kept from before the update.
# Recovery only. Docs/UPDATES.md, \"Linux: recovery of an interrupted update\".
[Unit]
Description=Thermo update recovery (an interrupted update)
Documentation=man:thermo(1)
ConditionPathExists=/var/lib/thermo-update/recovery-needed
ConditionFileIsExecutable=/var/lib/thermo-update/bin/thermo-recover
After=local-fs.target

[Service]
Type=oneshot
ExecStart=/var/lib/thermo-update/bin/thermo-recover update _recover
TimeoutStartSec=20min
KillMode=process
";

const RECOVER_TIMER_TEXT: &str = "\
# Written by the Thermo updater while an update is unfinished (see thermo-recover.service).
[Unit]
Description=Thermo update recovery check

[Timer]
OnBootSec=1min
OnCalendar=*:0/5
AccuracySec=30s
Unit=thermo-recover.service

[Install]
WantedBy=timers.target
";

/// Registers the recovery units in `/etc/systemd/system` and enables and starts the timer.
fn register_recovery(s: &Settings) -> Result<(), String> {
    let dir = s.layout.unit_dir();
    let wants = dir.join("timers.target.wants");
    std::fs::create_dir_all(&wants).map_err(|e| format!("{}: {e}", wants.display()))?;
    let svc = dir.join(crate::layout::RECOVER_UNIT);
    let timer = dir.join(crate::layout::RECOVER_TIMER);
    thermo_service::update::fsutil::write_durably(&svc, RECOVER_SERVICE_TEXT.as_bytes())
        .map_err(|e| format!("{}: {e}", svc.display()))?;
    thermo_service::update::fsutil::write_durably(&timer, RECOVER_TIMER_TEXT.as_bytes())
        .map_err(|e| format!("{}: {e}", timer.display()))?;
    #[cfg(unix)]
    for f in [&svc, &timer] {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(f, std::fs::Permissions::from_mode(0o644));
    }
    let link = wants.join(crate::layout::RECOVER_TIMER);
    let _ = std::fs::remove_file(&link);
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        format!("/etc/systemd/system/{}", crate::layout::RECOVER_TIMER),
        &link,
    )
    .map_err(|e| format!("{}: {e}", link.display()))?;
    if let Ok(d) = std::fs::File::open(&wants) {
        let _ = d.sync_all();
    }
    if !s.layout.simulate() {
        for args in [
            &["daemon-reload"][..],
            &["start", crate::layout::RECOVER_TIMER],
        ] {
            let mut c = super::effects::command(super::effects::SYSTEMCTL);
            c.args(args);
            let (ok, _, err) = super::effects::run(c, Duration::from_secs(60))?;
            if !ok {
                return Err(format!("systemctl {}: {}", args.join(" "), err.trim()));
            }
        }
    }
    Ok(())
}

/// Removes the recovery units again (best effort; the conditions make leftovers inert).
fn unregister_recovery(s: &Settings) {
    let dir = s.layout.unit_dir();
    let link = dir
        .join("timers.target.wants")
        .join(crate::layout::RECOVER_TIMER);
    let present = std::fs::symlink_metadata(&link).is_ok()
        || dir.join(crate::layout::RECOVER_TIMER).exists()
        || dir.join(crate::layout::RECOVER_UNIT).exists();
    if !present {
        return;
    }
    let _ = std::fs::remove_file(&link);
    if !s.layout.simulate() {
        let mut c = super::effects::command(super::effects::SYSTEMCTL);
        c.args(["stop", crate::layout::RECOVER_TIMER]);
        let _ = super::effects::run(c, Duration::from_secs(60));
    }
    let _ = std::fs::remove_file(dir.join(crate::layout::RECOVER_TIMER));
    let _ = std::fs::remove_file(dir.join(crate::layout::RECOVER_UNIT));
    if !s.layout.simulate() {
        let mut c = super::effects::command(super::effects::SYSTEMCTL);
        c.arg("daemon-reload");
        let _ = super::effects::run(c, Duration::from_secs(60));
    }
}

/// The transaction is terminal and its policy saved: nothing left for the recovery. The marker
/// goes first, so a timer firing meanwhile finds nothing to do.
fn clear_recovery(s: &Settings) {
    let _ = std::fs::remove_file(s.layout.recovery_marker());
    unregister_recovery(s);
}

/// A run result whose policy write failed says so.
fn note_policy(mut r: RunResult, saved: Result<(), String>) -> RunResult {
    if let Err(e) = saved {
        r.message = format!(
            "{}; the update policy could not be saved ({e}): the next update run applies it again",
            r.message
        );
    }
    r
}

/// SIGHUP/SIGINT/SIGTERM/SIGPIPE ignored for the rest of this process (a root transaction must not
/// be killed half-way by a closing terminal).
fn shield() {
    #[cfg(unix)]
    unsafe {
        for sig in [libc::SIGHUP, libc::SIGINT, libc::SIGTERM, libc::SIGPIPE] {
            libc::signal(sig, libc::SIG_IGN);
        }
    }
}

fn lock(s: &Settings) -> Result<Lock, ClientError> {
    ensure_update_dir(s)?;
    Lock::try_acquire(&s.layout.lock())
        .map_err(|e| ClientError::new(1, format!("{}: {e}", s.layout.lock().display())))?
        .ok_or_else(|| ClientError::new(5, "another update, rollback or recovery is running"))
}

/// Recovers an interrupted transaction (lock held by the caller). None = nothing pending.
fn recover_locked(s: &Settings, timeout: u64, say: &dyn Fn(&str)) -> Option<RunResult> {
    let path = s.layout.journal();
    let Some(j) = Journal::load(&path) else {
        match std::fs::symlink_metadata(&path) {
            // No journal at all: a transaction writes its journal before any effect, so a marker
            // without one (a crash between the two) changed nothing; clear it (review round 2,
            // finding 9).
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if s.layout.recovery_marker().exists() {
                    s.log("recovery: a marker without a journal (nothing was changed); cleared");
                }
                // Also an inert registration left by a crash before its marker.
                clear_recovery(s);
                return None;
            }
            // Present but unreadable or corrupt: it may describe a half-done change. Keep the
            // marker and refuse (fail closed); an administrator must look at it.
            _ => {
                let msg = format!(
                    "{} cannot be read; the interrupted update cannot be recovered automatically (inspect or restore it; the recovery stays pending)",
                    path.display()
                );
                say(&msg);
                s.log(&msg);
                let mut r = plain("recovery", "recovery_failed", msg, s);
                r.pending = true;
                return Some(r);
            }
        }
    };
    if !j.pending() {
        // A finished journal whose policy was never written (crash, full disk) is finalized now.
        match reapply_journal_policy(s) {
            Ok(()) => clear_recovery(s),
            Err(e) => {
                say(&e.message);
                s.log(&e.message);
            }
        }
        return None;
    }
    say(&format!(
        "Recovering an interrupted {:?} {} → {}",
        j.mode, j.from.build, j.to.build
    ));
    let e = effects(s, timeout.max(j.timeout), say);
    // The dpkg state decides (review round 3). The updater never removes the package, so a
    // package that is not installed, has only its configuration left, or whose removal was
    // requested was removed deliberately: cancel, never reinstall. Unfinished dpkg states and a
    // wrong installed version are this updater's own unfinished work: restore.
    match e.package_state() {
        super::effects::PackageState::Removed(why) => {
            return Some(cancel_after_removal(s, &j, &why, say));
        }
        super::effects::PackageState::Unknown(why) => {
            let msg = format!("dpkg cannot be asked ({why}); the interrupted update stays pending");
            say(&msg);
            s.log(&msg);
            let mut r = plain("recovery", "recovery_failed", msg, s);
            r.pending = true;
            return Some(r);
        }
        _ => {}
    }
    let mut t = Transaction::new(&s.layout.journal(), &e, j);
    let j = match t.recover() {
        Ok(j) => j,
        Err(c) => {
            return Some(plain(
                "recovery",
                "failed",
                format!("simulated crash after {}", c.0),
                s,
            ))
        }
    };
    if let Some(r) = cancel_if_removed(s, &e, &j, say) {
        return Some(r);
    }
    let saved = finish(s, &j, false);
    if !j.pending() && saved.is_ok() {
        clear_recovery(s);
    }
    let mut r = note_policy(result_of(&j, &j.id), saved);
    if r.result == "installed"
        || r.result == "restored"
        || r.result == "aborted"
        || r.result == "rolled_back"
    {
        r.message = format!("recovered: {}", r.message);
    }
    let _ = write_json(&s.layout.last_run(), &r);
    Some(r)
}

/// A deliberate removal while an update was unfinished: the update is cancelled, not completed —
/// the journal is set aside as `journal.cancelled.json` (kept for the record), the marker and the
/// recovery units are removed, and the package stays removed.
fn cancel_after_removal(s: &Settings, j: &Journal, why: &str, say: &dyn Fn(&str)) -> RunResult {
    let msg = format!(
        "the package was removed ({why}) while the {:?} {} → {} was unfinished: that update is cancelled and nothing is reinstalled",
        j.mode, j.from.build, j.to.build
    );
    say(&msg);
    s.log(&msg);
    let journal = s.layout.journal();
    let aside = s.layout.update_dir().join("journal.cancelled.json");
    // Absent: already set aside (the removal's prerm, best effort) and not written again.
    match std::fs::rename(&journal, &aside) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            let m = format!("cannot set the journal aside ({e}); the recovery stays pending");
            s.log(&m);
            let mut r = plain("recovery", "recovery_failed", m, s);
            r.pending = true;
            return r;
        }
        _ => {}
    }
    if let Ok(d) = std::fs::File::open(s.layout.update_dir()) {
        let _ = d.sync_all();
    }
    clear_recovery(s);
    let r = plain(&j.id, "cancelled", msg, s);
    let _ = write_json(&s.layout.last_run(), &r);
    r
}

/// The same rule once more after a transaction or its recovery returns: a run left pending
/// because the package was removed while it ran (`apt remove` during its health check) is
/// cancelled now. Otherwise its journal would be written back after the removal's prerm set it
/// aside, and would "recover" a later reinstall (review round 3, finding 15: an active recovery).
fn cancel_if_removed(
    s: &Settings,
    e: &LinuxEffects,
    j: &Journal,
    say: &dyn Fn(&str),
) -> Option<RunResult> {
    if !j.pending() {
        return None;
    }
    match e.package_state() {
        super::effects::PackageState::Removed(why) => Some(cancel_after_removal(s, j, &why, say)),
        _ => None,
    }
}

/// `thermo update status`: recovers first when root.
pub fn recover(s: &Settings, say: &dyn Fn(&str)) -> Result<Option<RunResult>, ClientError> {
    need_root(s, "recovery")?;
    let _l = lock(s)?;
    shield();
    Ok(recover_locked(s, 60, say))
}

/// `thermo update _recover`, run as root by `thermo-recover.service` (from the retained
/// runner `/var/lib/thermo-update/bin/thermo-recover`) at boot, every 5 minutes while the marker
/// exists and when `thermo-update.service` fails. Recovery only: it never checks a feed or starts a
/// new transaction. A held update lock means a live run that finishes its own transaction (exit 0);
/// recovery waits while dpkg's lock is held (the transaction stays pending, exit 16, retried).
pub fn recover_entry(s: &Settings, say: &dyn Fn(&str)) -> RunResult {
    let none = |msg: &str| plain("recovery", "nothing_to_do", msg, s);
    if let Err(e) = need_root(s, "recovery") {
        return RunResult {
            exit_code: e.code,
            result: "not_permitted".into(),
            message: e.message,
            ..none("")
        };
    }
    if ensure_update_dir(s).is_err() {
        return none("no updater state");
    }
    let held = match Lock::try_acquire(&s.layout.lock()) {
        Ok(Some(l)) => l,
        Ok(None) => return none("an update run holds the lock; it finishes its own transaction"),
        Err(e) => {
            return RunResult {
                exit_code: 1,
                result: "failed".into(),
                ..none(&e.to_string())
            }
        }
    };
    shield();
    let r = recover_locked(s, 60, say);
    drop(held);
    let pending = Journal::load(&s.layout.journal()).is_some_and(|j| j.pending());
    match r {
        Some(mut r) => {
            // Restored or finished: the recovery did its job (the unit must not count as failed).
            r.exit_code = if pending || r.pending { 16 } else { 0 };
            r
        }
        None if s.layout.recovery_marker().exists() => RunResult {
            exit_code: 1,
            result: "failed".into(),
            ..none("the update policy could not be saved yet; retried")
        },
        None => none("no interrupted update"),
    }
}

pub fn apply(s: &Settings, o: &ApplyOptions, say: &dyn Fn(&str)) -> RunResult {
    let run_id = new_run_id();
    let r = (|| -> Result<RunResult, ClientError> {
        need_root(s, "apply")?;
        if !s.configured() {
            return Err(not_configured(s));
        }
        let _lock = lock(s)?;
        shield();
        if let Some(r) = recover_locked(s, o.timeout, say) {
            if r.pending {
                return Ok(r);
            }
        }
        // The last transaction's policy is on disk before a new transaction may replace its
        // journal (review round 1, finding 3).
        reapply_journal_policy(s)?;
        // The root side of a remote request enforces the opt-out itself (review round 1,
        // finding 4): it reads update.conf as root, after recovering any interrupted run.
        if o.unattended && !s.remote_updates {
            let why = s.config_problem.clone().unwrap_or_else(|| {
                format!(
                    "remote-updates = no in {}",
                    s.layout.config_file().display()
                )
            });
            return Ok(plain(
                &run_id,
                "nothing_to_do",
                format!(
                    "remote updates are refused on this computer ({why}); nothing was installed"
                ),
                s,
            ));
        }
        let c = check(s, o.allow_quarantined, true)?;
        match c.decision {
            UpdateDecision::Available => {}
            UpdateDecision::UpToDate => {
                return Ok(plain(
                    &run_id,
                    "nothing_to_do",
                    format!(
                        "{} (build {}) is installed; {}",
                        c.installed.version, c.installed.build, c.explain
                    ),
                    s,
                ))
            }
            _ => {
                let code_result = if c.code == 12 {
                    "verification_failed"
                } else {
                    "nothing_to_do"
                };
                return Ok(plain(&run_id, code_result, c.explain.clone(), s));
            }
        }
        let store = Store::new(s.layout.store());
        let from_pkg = seed(s, &store, &c.url, &c.installed, o.allow_no_rollback, say)?;
        let to_pkg = download_and_store(s, &store, &c.manifest, &c.envelope, &c.url, say)?;
        let from_keys = super::config::read_keys(&s.layout.keys_file()).unwrap_or_default();
        let j = Journal::new(
            &run_id,
            Mode::Install,
            c.installed.clone(),
            c.manifest.installed_version(),
            from_pkg.as_deref(),
            &to_pkg,
            from_keys,
            c.manifest.keys.clone(),
            if o.timeout == 0 { 60 } else { o.timeout },
            s.layout.simulate(),
        );
        say(&format!(
            "Installing {} ({})",
            c.manifest.offered(),
            o.reason
        ));
        s.log(&format!(
            "run {run_id}: install {} → {} ({})",
            c.installed.build, c.manifest.build, o.reason
        ));
        let e = effects(s, o.timeout, say);
        prepare_recovery(s, &run_id)?;
        if o.crash_after_marker {
            return Ok(plain(
                &run_id,
                "failed",
                "simulated crash after the recovery marker, before the first journal",
                s,
            ));
        }
        let mut t = Transaction::new(&s.layout.journal(), &e, j);
        t.faults = o.faults.clone();
        let j = match t.run() {
            Ok(j) => j,
            Err(thermo_service::update::txn::RunError::Refused(m)) => {
                clear_recovery(s);
                return Ok(plain(&run_id, "failed", m, s));
            }
            Err(thermo_service::update::txn::RunError::Crash(c)) => {
                return Ok(plain(
                    &run_id,
                    "failed",
                    format!("simulated crash after {}", c.0),
                    s,
                ))
            }
        };
        if o.crash_before_policy {
            return Ok(plain(
                &run_id,
                "failed",
                "simulated crash after the terminal journal, before the policy",
                s,
            ));
        }
        if let Some(r) = cancel_if_removed(s, &e, &j, say) {
            return Ok(r);
        }
        let saved = finish(s, &j, o.fail_policy_write);
        if !j.pending() && saved.is_ok() {
            clear_recovery(s);
        }
        Ok(note_policy(result_of(&j, &run_id), saved))
    })();
    let r = r.unwrap_or_else(|e| RunResult {
        run_id: run_id.clone(),
        exit_code: e.code,
        result: match e.code {
            5 => "busy",
            11 => "not_permitted",
            12 => "verification_failed",
            15 => "not_configured",
            14 => "feed_unavailable",
            _ => "failed",
        }
        .into(),
        message: e.message,
        mode: Some("install".into()),
        from: None,
        to: None,
        pending: false,
        simulate: s.layout.simulate(),
        at: now_iso(),
    });
    if r.exit_code != 11 && r.exit_code != 5 && (is_root() || s.layout.simulate()) {
        let _ = write_json(&s.layout.last_run(), &r);
    }
    r
}

/// Reinstalls a kept, verified package: the newest one below the installed build, or `to`
/// (required to roll forward).
pub fn rollback(s: &Settings, to: Option<i64>, o: &ApplyOptions, say: &dyn Fn(&str)) -> RunResult {
    let run_id = new_run_id();
    let r = (|| -> Result<RunResult, ClientError> {
        need_root(s, "rollback")?;
        let _lock = lock(s)?;
        shield();
        if let Some(r) = recover_locked(s, o.timeout, say) {
            if r.pending {
                return Ok(r);
            }
        }
        // The last transaction's policy is on disk before a new transaction may replace its
        // journal (review round 1, finding 3).
        reapply_journal_policy(s)?;
        let store = Store::new(s.layout.store());
        let inst = installed(s);
        let target = match to {
            Some(b) => store.get(b).ok_or_else(|| {
                ClientError::new(
                    1,
                    format!("build {b} is not kept (thermo update status lists the kept packages)"),
                )
            })?,
            None => store
                .list()
                .into_iter()
                .find(|p| p.meta.build < inst.build)
                .ok_or_else(|| {
                    ClientError::new(
                        1,
                        format!(
                            "no kept package older than the installed build {}",
                            inst.build
                        ),
                    )
                })?,
        };
        if target.meta.build == inst.build {
            return Ok(plain(
                &run_id,
                "nothing_to_do",
                format!("build {} is already installed", inst.build),
                s,
            ));
        }
        // Stored packages verify with the keys the store was filled under; check the integrity
        // and the signature with the current keys where possible.
        let m = store
            .verify(&target, &s.keys)
            .or_else(|e| {
                store
                    .verify_integrity(&target)
                    .and_then(|_| store.stored_manifest(&target).ok_or(e))
            })
            .map_err(|e| ClientError::new(12, e))?;
        let from_pkg = store.get(inst.build).map(|p| p.package());
        if from_pkg.is_none() && !o.allow_no_rollback {
            return Err(ClientError::new(1, format!("no verified package of the installed build {} is kept, so a failed rollback could not be undone; use --allow-no-rollback", inst.build)));
        }
        let from_keys = super::config::read_keys(&s.layout.keys_file()).unwrap_or_default();
        let j = Journal::new(
            &run_id,
            Mode::Rollback,
            inst.clone(),
            m.installed_version(),
            from_pkg.as_deref(),
            &target.package(),
            from_keys,
            m.keys.clone(),
            if o.timeout == 0 { 60 } else { o.timeout },
            s.layout.simulate(),
        );
        say(&format!("Rolling back {} → {}", inst.build, m.build));
        s.log(&format!(
            "run {run_id}: rollback {} → {}",
            inst.build, m.build
        ));
        let e = effects(s, o.timeout, say);
        prepare_recovery(s, &run_id)?;
        let mut t = Transaction::new(&s.layout.journal(), &e, j);
        t.faults = o.faults.clone();
        let j = match t.run() {
            Ok(j) => j,
            Err(thermo_service::update::txn::RunError::Refused(m)) => {
                clear_recovery(s);
                return Ok(plain(&run_id, "failed", m, s));
            }
            Err(thermo_service::update::txn::RunError::Crash(c)) => {
                return Ok(plain(
                    &run_id,
                    "failed",
                    format!("simulated crash after {}", c.0),
                    s,
                ))
            }
        };
        if o.crash_before_policy {
            return Ok(plain(
                &run_id,
                "failed",
                "simulated crash after the terminal journal, before the policy",
                s,
            ));
        }
        if let Some(r) = cancel_if_removed(s, &e, &j, say) {
            return Ok(r);
        }
        let saved = finish(s, &j, o.fail_policy_write);
        if !j.pending() && saved.is_ok() {
            clear_recovery(s);
        }
        Ok(note_policy(result_of(&j, &run_id), saved))
    })();
    let r = r.unwrap_or_else(|e| RunResult {
        run_id: run_id.clone(),
        exit_code: e.code,
        result: if e.code == 5 {
            "busy"
        } else if e.code == 11 {
            "not_permitted"
        } else {
            "failed"
        }
        .into(),
        message: e.message,
        mode: Some("rollback".into()),
        from: None,
        to: None,
        pending: false,
        simulate: s.layout.simulate(),
        at: now_iso(),
    });
    if r.exit_code != 11 && r.exit_code != 5 && (is_root() || s.layout.simulate()) {
        let _ = write_json(&s.layout.last_run(), &r);
    }
    r
}

/// Probe of `update.lock` that works for any reader (`flock(LOCK_SH|LOCK_NB)` on a read-only fd).
pub fn update_busy(s: &Settings) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let Ok(f) = std::fs::File::open(s.layout.lock()) else {
            return false;
        };
        let r = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) };
        if r == 0 {
            unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_UN) };
            false
        } else {
            std::io::Error::last_os_error().raw_os_error() == Some(libc::EWOULDBLOCK)
        }
    }
    #[cfg(not(unix))]
    {
        let _ = s;
        false
    }
}

/// Everything `thermo update status` / `status` / `doctor` show. Read-only.
pub fn status_value(s: &Settings) -> Value {
    let journal = Journal::load(&s.layout.journal());
    let policy = load_policy(s);
    let store = Store::new(s.layout.store());
    let read = |p: PathBuf| -> Option<Value> {
        read_bounded(&p, 1 << 20)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
    };
    let inst = installed(s);
    json!({
        "simulate": s.layout.simulate(),
        "installed": format!("{} (build {})", inst.version, inst.build),
        "installedBuild": inst.build,
        "binary": format!("{} (build {})", thermo_version::VERSION, thermo_version::BUILD),
        "feed": s.envelope_url(),
        "feedSource": s.feed_source,
        "feedProblem": s.feed_problem,
        "configured": s.configured(),
        "trustedKeys": s.keys.len(),
        "keysFile": s.layout.keys_file(),
        "keysProblem": s.keys_problem,
        "remoteUpdates": s.remote_updates,
        "configProblem": s.config_problem,
        "busy": update_busy(s),
        "pending": journal.as_ref().is_some_and(|j| j.pending()),
        "recoveryNeeded": s.layout.recovery_marker().exists(),
        "journal": journal.and_then(|j| serde_json::to_value(j).ok()),
        "lastCheck": read(s.layout.last_check()),
        "lastRun": read(s.layout.last_run()),
        "quarantine": policy.quarantine.iter().map(|q| q.build).collect::<Vec<_>>(),
        "highestSeenBuild": policy.highest_seen_build,
        // The store is root-only (0700): an unprivileged reader sees none.
        "kept": store.summary(),
        "glibc": format!("{}.{}", glibc().0, glibc().1),
        "log": s.layout.log_file(),
    })
}

/// The daemon's answer to "update" from another computer (unprivileged; never installs itself).
pub fn remote(s: &Settings, peer: &str) -> UpdateReply {
    let inst = installed(s);
    let reply = |state, offered: Option<String>, message: Option<String>| {
        UpdateReply::new(
            state,
            Some(inst.version.clone()),
            Some(inst.build),
            offered,
            message,
        )
    };
    if !s.remote_updates {
        let why = match &s.config_problem {
            Some(p) => format!("{p}; remote updates are refused until it is readable and valid"),
            None => format!(
                "remote updates are off on this computer (remote-updates = no in {})",
                s.layout.config_file().display()
            ),
        };
        return reply(UpdateState::Disabled, None, Some(why));
    }
    if !s.configured() {
        return reply(
            UpdateState::Unconfigured,
            None,
            Some(not_configured(s).message),
        );
    }
    if update_busy(s) {
        return reply(
            UpdateState::Busy,
            None,
            Some("an update is already running".into()),
        );
    }
    // An interrupted transaction is never "up to date" (dpkg may already list the offered build):
    // ask the root side, which recovers before anything else (review round 1, finding 2).
    if Journal::load(&s.layout.journal()).is_some_and(|j| j.pending())
        || s.layout.recovery_marker().exists()
    {
        let _ = std::fs::write(
            s.layout.update_request(),
            serde_json::to_vec(&json!({"requestedAt": now_iso(), "recover": true}))
                .unwrap_or_default(),
        );
        return reply(
            UpdateState::Busy,
            None,
            Some("an interrupted update is being recovered first".into()),
        );
    }
    let c = match check(s, false, false) {
        Ok(c) => c,
        Err(e) => return reply(UpdateState::Failed, None, Some(e.message)),
    };
    match c.decision {
        UpdateDecision::Available => {}
        UpdateDecision::UpToDate => {
            return reply(UpdateState::UpToDate, Some(c.manifest.offered()), None)
        }
        _ => {
            return reply(
                UpdateState::Refused,
                Some(c.manifest.offered()),
                Some(c.explain),
            )
        }
    }
    // Ask the root side: touching the request file starts thermo-update.service (path unit).
    let req = s.layout.update_request();
    let body = json!({"requestedAt": now_iso(), "peer": peer.chars().take(64).collect::<String>(),
        "offered": c.manifest.offered()});
    let written = std::fs::write(&req, serde_json::to_vec(&body).unwrap_or_default());
    match written {
        Ok(()) => {
            s.log(&format!(
                "remote update request from {peer}: {} offered, root updater triggered",
                c.manifest.offered()
            ));
            reply(
                UpdateState::Started,
                Some(c.manifest.offered()),
                Some("installing; the service restarts on the new build".into()),
            )
        }
        Err(e) => reply(
            UpdateState::Failed,
            Some(c.manifest.offered()),
            Some(format!(
                "cannot ask the root updater ({}: {e})",
                req.display()
            )),
        ),
    }
}
