//! The update runner: `thermo-update-runner-<run>.exe --update-runner --run <id>
//! [--update-sim-root <dir>]`, a copy of the service binary in the SYSTEM-only store, started by the
//! service (Mac: the coordinator in its own launchd job, so it survives the bootout of the agent it
//! replaces; here it survives the MSI stopping and replacing the service).
//!
//! It holds the update lock for the whole run, recovers an interrupted transaction first, re-checks
//! the request under the lock (installed build, packages re-verified), runs the transaction and
//! writes `runs\<id>.json`. A crash leaves the journal; the service recovers it at its next start or
//! when `thermo update status` asks (a new runner with a `recover-…` id finishes the same journal and
//! writes the original run's result too).

use super::effects::WinEffects;
use super::fsutil::{now_iso, read_json, write_json, Lock};
use super::layout::Layout;
use super::proto::{RunOptions, RunResult};
use super::service::{self, finalize, layout, pending_journal, trusted_keys};
use super::store::{Store, KEEP};
use super::txn::{exit_code, Faults, Journal, Mode, RunError, Transaction};
use serde::{Deserialize, Serialize};
use thermo_wire::updates::InstalledVersion;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunRequest {
    /// `install`, `rollback` or `recover`.
    pub mode: String,
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_build: Option<i64>,
    /// The installed build the request was made against (checked again under the lock).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect_from: Option<InstalledVersion>,
    #[serde(default)]
    pub options: RunOptions,
    /// Handed to the one-off SYSTEM task by an administrator, who waits for this run's result.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub handed: bool,
}

impl RunRequest {
    pub fn recover(id: &str) -> RunRequest {
        RunRequest {
            mode: "recover".into(),
            run_id: id.into(),
            to_build: None,
            expect_from: None,
            options: RunOptions {
                run_id: id.into(),
                timeout: 60,
                ..Default::default()
            },
            handed: false,
        }
    }
}

/// `runs\<id>.accepted`: the handed run's process (pid + creation time) — alive or not is decided by
/// that identity, never by the file's existence (review phase 3 round 4, finding 15).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Accepted {
    pub pid: u32,
    pub created: u64,
    pub at: String,
}

/// Where a handed run stands, as its waiting caller sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handed {
    /// Not a handed run (or its request is gone).
    No,
    /// Its result is published.
    Done,
    /// Its process runs (perhaps waiting behind another runner's lock).
    Alive,
    /// Handed less than 90 s ago and not started yet (the task may still launch it).
    Starting,
    /// It died (or never started) without a result: the caller hands it again.
    Dead,
}

pub fn handed_state(l: &Layout, id: &str) -> Handed {
    if l.run_result(id).exists() {
        return Handed::Done;
    }
    match read_json::<RunRequest>(&l.run_request(id), 1 << 20) {
        Some(r) if r.handed => {}
        _ => return Handed::No,
    }
    if let Some(a) = read_json::<Accepted>(&accepted(l, id), 4096) {
        return if super::effects::alive(a.pid, a.created) {
            Handed::Alive
        } else {
            Handed::Dead
        };
    }
    let young = std::fs::metadata(l.run_request(id))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < std::time::Duration::from_secs(90));
    if young {
        Handed::Starting
    } else {
        Handed::Dead
    }
}

/// A dead handed run is handed again under the same id (a fresh request without test hooks, a
/// fresh task), so its caller still gets that run's own result.
pub fn retry_handed(l: &Layout, id: &str) -> Result<(), String> {
    let _ = std::fs::remove_file(accepted(l, id));
    l.log(&format!(
        "run {id}: the handed run died without a result; handing it to SYSTEM again"
    ));
    recover_as_system(l, id)
}

fn value(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn result(
    run_id: &str,
    result: &str,
    message: impl Into<String>,
    j: Option<&Journal>,
) -> RunResult {
    RunResult {
        run_id: run_id.into(),
        result: result.into(),
        message: message.into(),
        exit_code: exit_code(result),
        mode: j.map(|j| match j.mode {
            Mode::Install => "install".into(),
            Mode::Rollback => "rollback".into(),
        }),
        from: j.map(|j| j.from.build),
        to: j.map(|j| j.to.build),
        pending: j.is_some_and(|j| j.pending()),
        simulate: layout().simulate(),
        at: now_iso(),
    }
}

fn of_journal(run_id: &str, j: &Journal) -> RunResult {
    let r = j.result.clone().unwrap_or_else(|| "failed".into());
    let mut out = result(run_id, &r, j.message.clone(), Some(j));
    if j.pending() && r != "rollback_incomplete" {
        // e.g. installed and healthy but the store bookkeeping is retried: still a success for the
        // user, finished by the next run.
        out.pending = true;
    }
    out
}

fn write_result(r: &RunResult) {
    let l = layout();
    let _ = write_json(&l.run_result(&r.run_id), r);
    l.log(&format!("run {}: {} — {}", r.run_id, r.result, r.message));
}

fn cleanup(j: &Journal) {
    if j.pending() {
        return;
    }
    let l = layout();
    Store::new(l.store()).prune(KEEP, &[j.from.build, j.to.build]);
    for e in std::fs::read_dir(l.incoming())
        .into_iter()
        .flatten()
        .flatten()
    {
        let _ = std::fs::remove_file(e.path());
    }
    // Keep the newest 50 run files.
    let mut runs: Vec<_> = std::fs::read_dir(l.runs())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    runs.sort();
    let n = runs.len();
    for (_, p) in runs.into_iter().take(n.saturating_sub(150)) {
        let _ = std::fs::remove_file(p);
    }
}

/// Entry point (`--update-runner`); the process exit code is 0 unless a simulated crash (70).
pub fn main(args: &[String]) -> i32 {
    let Some(run_id) = value(args, "--run").filter(|r| super::fsutil::valid_run_id(r)) else {
        eprintln!("--update-runner needs --run <id>");
        return 2;
    };
    match value(args, "--update-sim-root") {
        Some(r) => match super::layout::simulation_root(&r) {
            Ok(root) => service::configure(Some(root)),
            Err(e) => {
                eprintln!("{e}");
                return 2;
            }
        },
        None => service::configure(None),
    }
    let l = layout();
    if let Err(e) = service::prepare() {
        eprintln!("update store: {e}");
        return 1;
    }
    let me = std::process::id();
    l.log(&format!("run {run_id}: runner pid {me} started"));
    // It acts only once its start is on record, the record the service's status counts (review
    // round 5, finding 14); a runner nobody counts ends here without touching anything.
    let me = (me, super::effects::creation_time(me));
    if !super::activity::recorded(l, &run_id, me, super::activity::RECORD_WAIT) {
        l.log(&format!(
            "run {run_id}: this runner's start was not recorded; it ends without acting"
        ));
        if pending_journal().is_none_or(|j| j.id != run_id) && !l.run_result(&run_id).exists() {
            write_result(&result(
                &run_id,
                "failed",
                "the runner's start was not recorded; nothing was changed",
                None,
            ));
        }
        return 0;
    }
    let lock = match Lock::acquire_within(&l.lock(), 50) {
        Ok(Some(lock)) => lock,
        _ => {
            // Never overwrite the result of a transaction someone else is finishing.
            if pending_journal().is_none_or(|j| j.id != run_id) && !l.run_result(&run_id).exists() {
                write_result(&result(
                    &run_id,
                    "busy",
                    "another update, rollback or recovery is in progress",
                    None,
                ));
            }
            return 0;
        }
    };
    let code = run_locked(&run_id);
    // The boot-time recovery task exists only while a transaction may be between the downgrade
    // fallback's uninstall and its install.
    if pending_journal().is_none() {
        super::effects::remove_boot_task(l);
    }
    drop(lock);
    code
}

fn run_locked(run_id: &str) -> i32 {
    let l = layout();
    let Some(req) = read_json::<RunRequest>(&l.run_request(run_id), 1 << 20) else {
        write_result(&result(run_id, "failed", "no request for this run", None));
        return 0;
    };
    if !req.options.test.is_empty() && !l.simulate() {
        write_result(&result(
            run_id,
            "failed",
            "test hooks are accepted only in a simulation",
            None,
        ));
        return 0;
    }
    let faults = req
        .options
        .test
        .inject
        .as_deref()
        .and_then(Faults::parse)
        .unwrap_or_default();
    let mut faults = faults;
    if req.options.test.fail_health && faults.fail_at.is_none() {
        faults.fail_at = Some("health".into());
    }
    let effects = WinEffects::new(l.clone(), run_id, req.options.test.health_delay);
    effects.repair_moved_aside();
    if let Some(last) = Journal::load(&l.journal()) {
        finalize(&last);
    }
    // 1. An interrupted transaction is recovered before anything else.
    if let Some(pending) = pending_journal() {
        let original = pending.id.clone();
        let mut t = Transaction::new(&l.journal(), &effects, pending);
        if req.mode == "recover" {
            t.faults = faults.clone();
        }
        let j = match t.recover() {
            Ok(j) => j,
            Err(c) => {
                l.log(&format!(
                    "run {run_id}: simulated crash after {} (recovery)",
                    c.0
                ));
                std::process::exit(70);
            }
        };
        finalize(&j);
        cleanup(&j);
        write_result(&of_journal(&original, &j));
        if j.pending() || j.result.as_deref() == Some("rollback_incomplete") {
            if original != run_id {
                write_result(&of_journal(run_id, &j));
            }
            return 0;
        }
        if req.mode == "recover" {
            if original != run_id {
                let mut r = of_journal(run_id, &j);
                r.result = "recovered".into();
                r.exit_code = 0;
                write_result(&r);
            }
            return 0;
        }
    } else if req.mode == "recover" {
        write_result(&result(
            run_id,
            "nothing_to_do",
            "no interrupted transaction",
            None,
        ));
        return 0;
    }
    let r = match req.mode.as_str() {
        "install" | "rollback" => transaction(&req, &effects, faults),
        other => Err(("failed", format!("unknown mode {other}"))),
    };
    match r {
        Ok(j) => write_result(&of_journal(run_id, &j)),
        Err((kind, msg)) => write_result(&result(run_id, kind, msg, None)),
    }
    0
}

/// Re-checks the request under the lock, then runs the transaction.
fn transaction(
    req: &RunRequest,
    effects: &WinEffects,
    faults: Faults,
) -> Result<Journal, (&'static str, String)> {
    use super::txn::Effects as _;
    let l = layout();
    let installed = effects
        .installed()
        .ok_or(("failed", "Thermo is not installed".to_string()))?;
    if let Some(e) = &req.expect_from {
        if e != &installed {
            return Err((
                "failed",
                format!("the installed build is now {} (build {}), not {} (build {}); run the command again", installed.version, installed.build, e.version, e.build),
            ));
        }
    }
    let keys = trusted_keys().map_err(|(c, m)| {
        (
            if c == 15 {
                "not_configured"
            } else {
                "verification_failed"
            },
            m,
        )
    })?;
    let store = Store::new(l.store());
    let to_build = req
        .to_build
        .ok_or(("failed", "no target build".to_string()))?;
    let to = store
        .get(to_build)
        .ok_or(("failed", format!("build {to_build} is not in the store")))?;
    // Re-verify the copy that msiexec will install: with the current keys, else (a package kept
    // from before a key rotation) at least its recorded size and SHA-256.
    let (to_version, to_keys) = match store.verify(&to, &keys) {
        Ok(m) => (m.installed_version(), m.keys),
        Err(e) if req.mode == "rollback" => {
            // Kept from before a key rotation: it was verified when it was stored; check that the
            // bytes are still those and take its (then verified) manifest.
            store
                .verify_integrity(&to)
                .map_err(|e| ("verification_failed", e))?;
            let m = store.stored_manifest(&to).ok_or((
                "verification_failed",
                format!("stored envelope of build {to_build} is unreadable"),
            ))?;
            effects.log(&format!("stored package {to_build}: {e}; its integrity is verified, using it for the rollback"));
            (m.installed_version(), m.keys)
        }
        Err(e) => return Err(("verification_failed", e)),
    };
    let mode = if req.mode == "rollback" {
        Mode::Rollback
    } else {
        Mode::Install
    };
    if mode == Mode::Install && to_build <= installed.build {
        return Err((
            "failed",
            format!(
                "build {to_build} is not newer than the installed build {}",
                installed.build
            ),
        ));
    }
    let from = store
        .get(installed.build)
        .filter(|s| store.verify_integrity(s).is_ok())
        .map(|s| s.package());
    if from.is_none() && !req.options.allow_no_rollback {
        return Err(("failed", format!("no verified package of the installed build {} is in the store; nothing was changed", installed.build)));
    }
    let j = Journal::new(
        &req.run_id,
        mode,
        installed,
        to_version,
        from.as_deref(),
        &to.package(),
        keys.clone(),
        to_keys,
        req.options.timeout.clamp(5, 600),
        l.simulate(),
    );
    effects.log(&format!(
        "{} {} → {} (package {})",
        req.mode,
        j.from.build,
        j.to.build,
        to.package().display()
    ));
    let mut t = Transaction::new(&l.journal(), effects, j);
    t.faults = faults;
    match t.run() {
        Ok(j) => {
            finalize(&j);
            cleanup(&j);
            Ok(j)
        }
        Err(RunError::Crash(c)) => {
            l.log(&format!(
                "run {}: simulated crash after {}",
                req.run_id, c.0
            ));
            std::process::exit(70);
        }
        Err(RunError::Refused(e)) => Err(("failed", e)),
    }
}

/// `thermo-update-recover.exe --update-recover [--update-run <id>] [--update-sim-root <dir>]` (the
/// protected copy in the SYSTEM-only store, review phase 3 finding 2): an administrator (or the
/// boot-time task created across the downgrade fallback's uninstall/install gap) finishes an
/// interrupted transaction without any service or installed product. Prints the result; exit code =
/// the result's.
///
/// Only LocalSystem can restart the apps in their user sessions, so an administrator hands the run
/// to the one-off SYSTEM task [`NOW_TASK`] and waits for its result (round 2, finding 11); only if
/// that task cannot be set up does it recover itself, and a stopped app it cannot restart then
/// leaves the recovery pending (16) for the service or the boot task.
pub fn recover_entry(args: &[String]) -> i32 {
    use super::effects::{is_system, now_task, task_delete};
    let sim = value(args, "--update-sim-root");
    if let Some(r) = &sim {
        match super::layout::simulation_root(r) {
            Ok(root) => service::configure(Some(root)),
            Err(e) => {
                eprintln!("{e}");
                return 2;
            }
        }
    } else {
        service::configure(None);
    }
    if let Err(e) = service::prepare() {
        eprintln!("update store: {e}");
        return 1;
    }
    let l = layout();
    let handed = value(args, "--update-run").filter(|id| {
        id.starts_with("recover-")
            && id.len() < 80
            && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    });
    if let Some(id) = &handed {
        if l.run_result(id).exists() {
            // A retried hand-off whose first process finished after all: one result per run.
            let _ = task_delete(l, &now_task(id));
            return print_result(read_json::<RunResult>(&l.run_result(id), 1 << 20));
        }
        // Accepted: this process (pid + birth) now owes the caller this run's own result.
        let me = std::process::id();
        let _ = write_json(
            &accepted(l, id),
            &Accepted {
                pid: me,
                created: super::effects::creation_time(me).unwrap_or(0),
                at: now_iso(),
            },
        );
        sim_handed_crash(l, id);
    }
    // A handed run always goes through the locked runner below, which publishes this run's
    // result even when another recovery finished meanwhile (`nothing_to_do`; round 3, finding 14).
    if handed.is_none() && pending_journal().is_none() {
        super::effects::remove_boot_task(l);
        println!("nothing to recover");
        return 0;
    }
    let id = handed
        .clone()
        .unwrap_or_else(|| format!("recover-{}", super::fsutil::new_run_id()));
    if !l.run_request(&id).exists() {
        if let Err(e) = write_json(&l.run_request(&id), &RunRequest::recover(&id)) {
            eprintln!("{e}");
            return 1;
        }
    }
    if handed.is_none() && !is_system(l) {
        match recover_as_system(l, &id) {
            Ok(()) => {
                println!("recovering as SYSTEM (task {}, run {id})", now_task(&id));
                return print_result(wait_result(l, &id));
            }
            Err(e) => {
                l.log(&format!(
                    "run {id}: cannot hand the recovery to SYSTEM ({e}); recovering as this administrator (apps cannot be restarted)"
                ));
                eprintln!(
                    "cannot hand the recovery to SYSTEM ({e}); recovering as this administrator"
                );
            }
        }
    }
    let mut a = vec!["--update-runner".to_string(), "--run".into(), id.clone()];
    if let Some(r) = sim {
        a.extend(["--update-sim-root".into(), r]);
    }
    if handed.is_none() {
        // This process is the runner: its own record, as a handed one writes above (review round
        // 5, finding 14).
        let me = std::process::id();
        let _ = write_json(
            &accepted(l, &id),
            &Accepted {
                pid: me,
                created: super::effects::creation_time(me).unwrap_or(0),
                at: now_iso(),
            },
        );
    }
    if handed.is_some() {
        // Another runner (the boot task, the restarted service) may be finishing the same
        // transaction: wait for it rather than answering busy.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(1800);
        while Lock::held(&l.lock()) && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    }
    main(&a);
    if handed.is_some() {
        if let Err(e) = task_delete(l, &now_task(&id)) {
            l.log(&format!("removing {}: {e}", now_task(&id)));
        }
        if l.run_result(&id).exists() {
            let _ = std::fs::remove_file(accepted(l, &id));
        }
    }
    print_result(read_json::<RunResult>(&l.run_result(&id), 1 << 20))
}

/// Simulation test hook `<sim>\scm\handed-crash` (one-shot, consumed): `accepted` = die right after
/// accepting, before the lock; any other value = `crash-after:<value>` during the recovery.
fn sim_handed_crash(l: &Layout, id: &str) {
    let Some(f) = l.sim_dir("scm").map(|d| d.join("handed-crash")) else {
        return;
    };
    let Ok(v) = std::fs::read_to_string(&f) else {
        return;
    };
    let _ = std::fs::remove_file(&f);
    let v = v.trim();
    if v == "accepted" {
        l.log(&format!("run {id}: test: simulated crash after accepting"));
        std::process::exit(70);
    }
    if let Some(mut r) = read_json::<RunRequest>(&l.run_request(id), 1 << 20) {
        r.options.test.inject = Some(format!("crash-after:{v}"));
        let _ = write_json(&l.run_request(id), &r);
    }
}

fn print_result(r: Option<RunResult>) -> i32 {
    match r {
        Some(r) => {
            println!("{}: {}", r.result, r.message);
            r.exit_code
        }
        None => {
            eprintln!("no result (another runner holds the lock?)");
            1
        }
    }
}

/// Registers and starts the one-off SYSTEM task that runs the protected entry point for run `id`
/// (its request already written). The entry point is staged first when this process is one of the
/// store's runner images.
pub fn recover_as_system(l: &Layout, id: &str) -> Result<(), String> {
    use super::effects::{now_task, task_create, task_delete, task_run};
    let entry = l.bin().join(super::layout::RECOVER_EXE);
    if !entry.is_file() {
        return Err(format!("{} is missing", entry.display()));
    }
    let mut req = RunRequest::recover(id);
    req.handed = true;
    write_json(&l.run_request(id), &req).map_err(|e| e.to_string())?;
    // One task per run: a second hand-off never replaces a queued one (`/F`).
    let task = now_task(id);
    task_create(l, &task, false, &["--update-recover", "--update-run", id])?;
    task_run(l, &task).inspect_err(|_| {
        if let Err(e) = task_delete(l, &task) {
            l.log(&format!("removing {task}: {e}"));
        }
    })
}

/// `runs\<id>.accepted`: the handed run `id` has started (its own marker, not anybody's lock).
pub fn accepted(l: &Layout, id: &str) -> std::path::PathBuf {
    l.runs().join(format!("{id}.accepted"))
}

/// A handed run that still owes its result (alive, or about to start): nobody starts another
/// recovery for it. A dead one is handed again ([`retry_handed`]) by whoever waits for it.
pub fn handed_in_flight(l: &Layout, id: &str) -> bool {
    matches!(handed_state(l, id), Handed::Alive | Handed::Starting)
}

/// At most this many re-hand-offs of one dead run by one waiter.
pub const HANDED_RETRIES: u32 = 3;

/// Waits (≤ 30 min) for the result of handed run `id`. A run that died without a result (or whose
/// task never started it) is handed again, at most [`HANDED_RETRIES`] times; a live one waiting
/// behind another runner is left alone.
pub fn wait_result(l: &Layout, id: &str) -> Option<RunResult> {
    use std::time::{Duration, Instant};
    let start = Instant::now();
    let mut retries = 0;
    while start.elapsed() < Duration::from_secs(1800) {
        if let Some(r) = read_json::<RunResult>(&l.run_result(id), 1 << 20) {
            return Some(r);
        }
        if handed_state(l, id) == Handed::Dead {
            if retries == HANDED_RETRIES {
                return None;
            }
            retries += 1;
            if let Err(e) = retry_handed(l, id) {
                l.log(&format!("run {id}: handing it again failed: {e}"));
                return None;
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    None
}
