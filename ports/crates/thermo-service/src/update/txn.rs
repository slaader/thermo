//! The Windows update transaction (Docs/UPDATES.md, "Windows: transaction and journal"): the Mac's
//! `UpdateTransaction` with an MSI instead of a bundle swap.
//!
//! Participants: the installed product (one MSI product, upgraded or downgraded by `msiexec`), the
//! SYSTEM store of verified packages (`from` and `to` are both in it), the collector service, and
//! the user's running app instances (stopped before, restarted after).
//!
//! Every forward phase is on disk before the next step runs (`state.json`, durable replace); a
//! failed journal write aborts into an undo. Recovery inspects what is **installed** (the product's
//! own version report) instead of trusting the last journaled phase, so every step is idempotent:
//! reinstalling the old package happens only if the old build is not installed, and a crash at any
//! point — including during recovery — is recovered by running recovery again.

use super::fsutil::{now_iso, write_durably};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use thermo_wire::updates::{InstalledVersion, UpdatePolicy};

pub use super::proto::AppSession;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Prepared,
    AppsStopped,
    Installing,
    /// Downgrade fallback: the newer product is being removed / has been removed.
    Uninstalling,
    Uninstalled,
    Installed,
    Started,
    Committing,
    Undoing,
    UndoInstalling,
    UndoUninstalling,
    UndoUninstalled,
    UndoInstalled,
    UndoStarted,
    Done,
}

impl Phase {
    pub fn is_undo(self) -> bool {
        matches!(
            self,
            Phase::Undoing
                | Phase::UndoInstalling
                | Phase::UndoUninstalling
                | Phase::UndoUninstalled
                | Phase::UndoInstalled
                | Phase::UndoStarted
        )
    }
    pub fn name(self) -> String {
        serde_json::to_value(self)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Install,
    Rollback,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Journal {
    pub schema: u32,
    pub id: String,
    pub mode: Mode,
    pub phase: Phase,
    /// Installed before the transaction, and the build being installed or restored.
    pub from: InstalledVersion,
    pub to: InstalledVersion,
    /// Verified packages in the store; `from_package` None = nothing to roll back with.
    pub from_package: Option<String>,
    pub to_package: String,
    /// Keys each package installs (checked by the health check after it is installed).
    pub from_keys: Vec<String>,
    pub to_keys: Vec<String>,
    /// App instances stopped by this transaction (restarted in their sessions).
    #[serde(default)]
    pub apps: Vec<AppSession>,
    /// App instances this transaction started, as (pid, creation time): a later runner (an undo
    /// after a crash) stops them even when the service they talk to is gone.
    #[serde(default)]
    pub launched: Vec<(u32, u64)>,
    #[serde(default)]
    pub undo_reason: Option<String>,
    #[serde(default)]
    pub health_failed: bool,
    #[serde(default)]
    pub result: Option<String>,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub simulate: bool,
    /// Health-check timeout (seconds).
    pub timeout: u64,
    pub started_at: String,
    pub updated_at: String,
}

impl Journal {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: &str,
        mode: Mode,
        from: InstalledVersion,
        to: InstalledVersion,
        from_package: Option<&Path>,
        to_package: &Path,
        from_keys: Vec<String>,
        to_keys: Vec<String>,
        timeout: u64,
        simulate: bool,
    ) -> Journal {
        let now = now_iso();
        Journal {
            schema: 1,
            id: id.into(),
            mode,
            phase: Phase::Prepared,
            from,
            to,
            from_package: from_package.map(|p| p.display().to_string()),
            to_package: to_package.display().to_string(),
            from_keys,
            to_keys,
            apps: vec![],
            launched: vec![],
            undo_reason: None,
            health_failed: false,
            result: None,
            message: String::new(),
            attempts: 0,
            simulate,
            timeout,
            started_at: now.clone(),
            updated_at: now,
        }
    }
    pub fn pending(&self) -> bool {
        self.phase != Phase::Done
    }
    pub fn load(path: &Path) -> Option<Journal> {
        super::fsutil::read_json(path, 1 << 20)
    }
}

/// What the transaction does to the system. Real: SCM, `msiexec`, the pipe; simulation: files.
/// Every method must be idempotent.
pub trait Effects {
    fn log(&self, line: &str);
    /// The installed product right now (None = nothing installed / not readable).
    fn installed(&self) -> Option<InstalledVersion>;
    /// Whether Windows Installer is busy with another install (recovery waits for it).
    fn installer_busy(&self) -> bool {
        false
    }
    /// Linux: the package is no longer exactly what this run last saw or installed — removed, or
    /// replaced by another package operation (dpkg state and the updater's own record). The run is
    /// then cancelled and acts on the package no more: no undo, no commit, nothing installed over
    /// it (review round 4, finding 17). Windows: never.
    fn superseded(&self, _j: &Journal) -> Option<String> {
        None
    }
    /// The app instances connected now (nothing is told yet). The transaction journals them
    /// durably before any of them is asked to quit (review phase 3, finding 5).
    fn list_apps(&self, j: &Journal) -> Vec<AppSession>;
    /// Ask exactly these apps (by pid) to quit — never one that connected after the list was
    /// journaled (review phase 3 round 2, finding 10).
    fn quit_apps(&self, j: &Journal, targets: &[AppSession]);
    /// Wait for the recorded apps (and any this run restarted) to exit; terminate stragglers.
    fn wait_apps(&self, j: &Journal) -> Result<(), String>;
    /// Restart the recorded app instances in their sessions (best effort); returns the instances
    /// started, as (pid, creation time).
    fn start_apps(&self, j: &Journal) -> Vec<(u32, u64)>;
    /// Before any use of a package (install, uninstall), in forward runs, undo and recovery alike:
    /// it is the retained, verified package of `want` (store metadata, envelope, size, SHA-256).
    /// Review phase 3, finding 3.
    fn verify(&self, _package: &Path, _want: &InstalledVersion) -> Result<(), String> {
        Ok(())
    }
    /// `msiexec /i <package>`; `step` names the msiexec log. Ok = exit 0 or 3010.
    fn install(&self, package: &Path, j: &Journal, step: &str) -> Result<(), String>;
    /// `msiexec /x <package>` (the undo fallback when a package refuses the downgrade).
    fn uninstall(&self, package: &Path, j: &Journal, step: &str) -> Result<(), String>;
    /// Whether a refused downgrade may fall back to uninstall + install. Windows: yes (an MSI can
    /// refuse a downgrade). Linux: no — dpkg installs a lower version directly and the updater
    /// never removes the package (review round 3), so a failed install is just a failed step.
    fn uninstall_fallback(&self) -> bool {
        true
    }
    /// The collector service is running (started if the package left it stopped).
    fn start_service(&self, j: &Journal) -> Result<(), String>;
    /// None = `want` is installed and healthy; otherwise the reason.
    fn health(&self, want: &InstalledVersion, keys: &[String], j: &Journal) -> Option<String>;
    /// Make `j.to` the active package of the store and prune it (idempotent).
    fn commit(&self, j: &Journal) -> Result<(), String>;
    /// The active package build in the store (journal lag check in recovery).
    fn active_build(&self) -> Option<i64>;
}

/// Test hooks: crash after a step (leave the journal as is), or make a step fail.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Faults {
    pub crash_after: Option<String>,
    pub fail_at: Option<String>,
}

impl Faults {
    /// Every crash point (after the step) of a forward run, the commit and the undo.
    pub const CRASH_POINTS: &'static [&'static str] = &[
        "journal",
        "quit-apps",
        "stop-apps",
        "install",
        "uninstall",
        "install-2",
        "start",
        "health",
        "commit",
        "undo-quit-apps",
        "undo-stop-apps",
        "undo-install",
        "undo-uninstall",
        "undo-install-2",
        "undo-start",
    ];
    /// Steps that can be made to fail.
    pub const FAIL_POINTS: &'static [&'static str] = &[
        "stop-apps",
        "install",
        "start",
        "health",
        "commit",
        "undo-install",
        "undo-start",
        "journal-write",
    ];
    pub fn parse(text: &str) -> Option<Faults> {
        let mut f = Faults::default();
        for part in text.split(',') {
            let (k, v) = part.split_once(':')?;
            match k {
                "crash-after" if Self::CRASH_POINTS.contains(&v) => f.crash_after = Some(v.into()),
                "fail" => {
                    if let Some(p) = v.strip_prefix("journal-write@") {
                        serde_json::from_value::<Phase>(serde_json::Value::String(p.into()))
                            .ok()?;
                    } else if !Self::FAIL_POINTS.contains(&v) {
                        return None;
                    }
                    f.fail_at = Some(v.into());
                }
                _ => return None,
            }
        }
        Some(f)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimulatedCrash(pub String);

/// Result of [`Transaction::run`] before any change: refused (nothing happened).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunError {
    Crash(SimulatedCrash),
    Refused(String),
}

impl From<SimulatedCrash> for RunError {
    fn from(c: SimulatedCrash) -> Self {
        RunError::Crash(c)
    }
}

/// Test hook called at every fault point.
pub type Observer<'a> = Box<dyn Fn(&str, &Journal) + 'a>;

pub struct Transaction<'a> {
    pub journal_path: PathBuf,
    pub effects: &'a dyn Effects,
    pub faults: Faults,
    pub journal: Journal,
    /// Called at every fault point after the step (tests assert invariants here).
    pub observer: Option<Observer<'a>>,
    journal_broken: bool,
}

enum Step {
    Crash(SimulatedCrash),
    Failed(String),
}

impl From<SimulatedCrash> for Step {
    fn from(c: SimulatedCrash) -> Self {
        Step::Crash(c)
    }
}

impl<'a> Transaction<'a> {
    pub fn new(journal_path: &Path, effects: &'a dyn Effects, journal: Journal) -> Self {
        Transaction {
            journal_path: journal_path.to_path_buf(),
            effects,
            faults: Faults::default(),
            journal,
            observer: None,
            journal_broken: false,
        }
    }

    /// Runs a new transaction to its end. `Err(Refused)` = nothing changed (the first journal
    /// record could not be written, or the precondition failed); `Err(Crash)` = test hook.
    pub fn run(&mut self) -> Result<Journal, RunError> {
        self.journal.phase = Phase::Prepared;
        if self.effects.installed().as_ref() != Some(&self.journal.from) {
            return Err(RunError::Refused(format!(
                "build {} is no longer the installed build; nothing was changed",
                self.journal.from.build
            )));
        }
        self.persist(true).map_err(|e| {
            RunError::Refused(format!(
                "cannot write the journal ({e}); nothing was changed"
            ))
        })?;
        self.after("journal")?;
        match self.forward() {
            Ok(j) => Ok(j),
            Err(Step::Crash(c)) => Err(RunError::Crash(c)),
            Err(Step::Failed(why)) => {
                let phase = self.journal.phase.name();
                self.effects
                    .log(&format!("transaction step failed in phase {phase}: {why}"));
                Ok(self.undo(&format!("{phase}: {why}"), false)?)
            }
        }
    }

    fn forward(&mut self) -> Result<Journal, Step> {
        self.fail("stop-apps")?;
        self.stop_apps_journaled(false)?;
        self.set_durably(Phase::AppsStopped)?;
        self.after("stop-apps")?;

        let pkg = PathBuf::from(&self.journal.to_package);
        let to = self.journal.to.clone();
        self.place(&pkg, &to, false)?;
        self.set_durably(Phase::Installed)?;

        self.fail("start")?;
        self.effects
            .start_service(&self.journal)
            .map_err(Step::Failed)?;
        self.record_launched();
        self.set_durably(Phase::Started)?;
        self.after("start")?;

        let keys = self.journal.to_keys.clone();
        let mut problem = self.effects.health(&to, &keys, &self.journal);
        if self.faults.fail_at.as_deref() == Some("health") {
            problem = Some("failure injected (test)".into());
        }
        self.after("health")?;
        if let Some(j) = self.superseded() {
            return Ok(j);
        }
        if let Some(p) = problem {
            return self
                .undo(
                    &format!("build {} failed its health check: {p}", to.build),
                    true,
                )
                .map_err(Step::Crash);
        }
        self.commit().map_err(Step::Crash)
    }

    /// Finishes an interrupted transaction found in the journal: completes a commit that had
    /// already passed its health check, otherwise restores the state before the transaction.
    pub fn recover(&mut self) -> Result<Journal, SimulatedCrash> {
        if !self.journal.pending() {
            return Ok(self.journal.clone());
        }
        if let Some(j) = self.superseded() {
            return Ok(j);
        }
        self.journal.attempts += 1;
        self.effects.log(&format!(
            "recovering transaction {} ({:?} {}→{}) from phase {}, attempt {}",
            self.journal.id,
            self.journal.mode,
            self.journal.from.build,
            self.journal.to.build,
            self.journal.phase.name(),
            self.journal.attempts
        ));
        self.persist_soft();
        if self.effects.installer_busy() {
            self.journal.message =
                "Windows Installer is still busy with an install; recovery will be retried".into();
            self.persist_soft();
            return Ok(self.journal.clone());
        }
        if self.journal.phase == Phase::Committing {
            return self.commit();
        }
        // The journal may lag behind (a failed journal write): a commit that already made the new
        // build the store's active package is finished rather than undone.
        if !self.journal.phase.is_undo()
            && self.journal.phase >= Phase::Started
            && self.effects.installed().as_ref() == Some(&self.journal.to)
            && self.effects.active_build() == Some(self.journal.to.build)
        {
            self.effects
                .log("recovery: the commit had already activated the new package; finishing it");
            return self.commit();
        }
        let reason = self
            .journal
            .undo_reason
            .clone()
            .unwrap_or_else(|| format!("interrupted in phase {}", self.journal.phase.name()));
        let hf = self.journal.health_failed;
        self.undo(&reason, hf)
    }

    fn commit(&mut self) -> Result<Journal, SimulatedCrash> {
        if let Some(j) = self.superseded() {
            return Ok(j);
        }
        // No cleanup without a durable commit record: if it cannot be written, undo instead.
        if let Err(e) = self.persist_phase(Phase::Committing) {
            return self.undo(
                &format!("committing: cannot write the journal ({e})"),
                false,
            );
        }
        let r = if self.faults.fail_at.as_deref() == Some("commit") {
            Err("failure injected (test)".into())
        } else {
            self.effects.commit(&self.journal)
        };
        if let Err(e) = r {
            // Installed and healthy; only the store bookkeeping failed. Stay pending: the next
            // run finishes it.
            self.journal.result = Some(self.done_result().into());
            self.journal.message = format!(
                "build {} installed and healthy; updating the package store failed ({e}), will be retried",
                self.journal.to.build
            );
            self.persist_soft();
            return Ok(self.journal.clone());
        }
        self.after("commit")?;
        let msg = match self.journal.mode {
            Mode::Install => format!(
                "build {} ({}) installed and healthy",
                self.journal.to.build, self.journal.to.version
            ),
            Mode::Rollback => format!(
                "restored build {} ({}); build {} stays in the store",
                self.journal.to.build, self.journal.to.version, self.journal.from.build
            ),
        };
        let result = self.done_result();
        Ok(self.finish(result, msg))
    }

    /// A run whose package is no longer its own stops here: terminal `cancelled`, without undo,
    /// commit or any further install (review round 4, finding 17).
    fn superseded(&mut self) -> Option<Journal> {
        let why = self.effects.superseded(&self.journal)?;
        let msg = format!(
            "{:?} {} → {} cancelled: {why}; nothing is installed, rolled back or committed over it",
            self.journal.mode, self.journal.from.build, self.journal.to.build
        );
        Some(self.finish("cancelled", msg))
    }

    fn done_result(&self) -> &'static str {
        match self.journal.mode {
            Mode::Install => "installed",
            Mode::Rollback => "restored",
        }
    }

    fn undo(&mut self, reason: &str, health_failed: bool) -> Result<Journal, SimulatedCrash> {
        if let Some(j) = self.superseded() {
            return Ok(j);
        }
        if !self.journal.phase.is_undo() {
            self.journal.undo_reason = Some(reason.into());
            self.journal.health_failed = health_failed;
            self.set(Phase::Undoing);
        }
        self.effects.log(&format!("undo: {reason}"));
        match self.stop_apps_journaled(true) {
            Err(Step::Crash(c)) => return Err(c),
            Err(Step::Failed(e)) => self.effects.log(&format!("stopping the apps: {e}")),
            Ok(()) => {}
        }
        self.after("undo-stop-apps")?;
        let from = self.journal.from.clone();
        if self.effects.installed().as_ref() != Some(&from) {
            let Some(pkg) = self.journal.from_package.clone().map(PathBuf::from) else {
                return Ok(self.incomplete(&format!(
                    "no verified package of build {} is in the store; it cannot be reinstalled ({reason})",
                    from.build
                )));
            };
            match self.place(&pkg, &from, true) {
                Ok(()) => {}
                Err(Step::Crash(c)) => return Err(c),
                Err(Step::Failed(why)) => {
                    if let Some(j) = self.superseded() {
                        return Ok(j);
                    }
                    let _ = self.effects.start_service(&self.journal);
                    return Ok(self.incomplete(&format!(
                        "could not put build {} back ({why}; installed: {}); retry with 'thermo update status' ({reason})",
                        from.build,
                        self.installed_label()
                    )));
                }
            }
        }
        self.set(Phase::UndoInstalled);
        let started = if self.faults.fail_at.as_deref() == Some("undo-start") {
            Err("failure injected (test)".to_string())
        } else {
            self.effects.start_service(&self.journal)
        };
        if let Err(e) = started {
            self.effects
                .log(&format!("starting the service failed: {e}"));
        }
        self.record_launched();
        self.set(Phase::UndoStarted);
        self.after("undo-start")?;
        let keys = self.journal.from_keys.clone();
        if let Some(problem) = self.effects.health(&from, &keys, &self.journal) {
            if let Some(j) = self.superseded() {
                return Ok(j);
            }
            return Ok(self.incomplete(&format!(
                "restored build {} is not healthy either: {problem} ({reason})",
                from.build
            )));
        }
        let mode = match self.journal.mode {
            Mode::Install => "update",
            Mode::Rollback => "rollback",
        };
        let (result, msg) = if self.journal.health_failed {
            (
                "rolled_back",
                format!("{reason}; restored build {}", from.build),
            )
        } else {
            (
                "aborted",
                format!(
                    "{mode} to build {} not completed ({reason}); build {} is installed",
                    self.journal.to.build, from.build
                ),
            )
        };
        Ok(self.finish(result, msg))
    }

    /// Records the connected apps in the journal — durably, before any is told to quit — then asks
    /// exactly those to quit and waits (they are restarted in their sessions afterwards). An app
    /// that connects meanwhile is found by the next listing and journaled before it is told
    /// (at most three rounds). Only an app whose session is in the durable journal is ever told:
    /// a forward run whose journal write fails stops; an undo leaves apps of new sessions running.
    fn stop_apps_journaled(&mut self, undo: bool) -> Result<(), Step> {
        let mut told: Vec<AppSession> = vec![];
        for _ in 0..3 {
            let fresh: Vec<AppSession> = self
                .effects
                .list_apps(&self.journal)
                .into_iter()
                .filter(|a| !told.iter().any(|t| t.same_instance(a)))
                .collect();
            if fresh.is_empty() {
                break;
            }
            let durable: Vec<u32> = self.journal.apps.iter().map(|a| a.session).collect();
            if self.merge_apps(fresh.clone()) {
                if let Err(e) = self.persist(false) {
                    if !undo {
                        return Err(Step::Failed(format!("cannot write the journal ({e})")));
                    }
                    self.journal.apps.retain(|a| durable.contains(&a.session));
                    self.effects.log(&format!(
                        "journal write failed ({e}); apps of sessions not journaled are left running"
                    ));
                }
            }
            let sessions: Vec<u32> = self.journal.apps.iter().map(|a| a.session).collect();
            let targets: Vec<AppSession> = fresh
                .into_iter()
                .filter(|a| sessions.contains(&a.session))
                .collect();
            if targets.is_empty() {
                break;
            }
            self.effects.quit_apps(&self.journal, &targets);
            told.extend(targets);
        }
        self.after(if undo { "undo-quit-apps" } else { "quit-apps" })?;
        self.effects.wait_apps(&self.journal).map_err(Step::Failed)
    }

    /// Restarts the apps and journals the instances started (written with the next phase).
    fn record_launched(&mut self) {
        for l in self.effects.start_apps(&self.journal) {
            if !self.journal.launched.contains(&l) {
                self.journal.launched.push(l);
            }
        }
    }

    fn merge_apps(&mut self, apps: Vec<AppSession>) -> bool {
        let mut changed = false;
        for a in apps {
            if !self.journal.apps.iter().any(|x| x.same_instance(&a)) {
                self.journal.apps.push(a);
                changed = true;
            }
        }
        changed
    }

    /// Puts `want` in place from `pkg` (`msiexec /i`). A **downgrade** that the package refuses
    /// (its MajorUpgrade has a DowngradeErrorMessage instead of AllowDowngrades) falls back to
    /// removing the installed product and installing `pkg` on a clean slate; both halves are
    /// journaled, and recovery reinstalls whatever is missing.
    fn place(&mut self, pkg: &Path, want: &InstalledVersion, undo: bool) -> Result<(), Step> {
        let (installing, uninstalling, uninstalled) = if undo {
            (
                Phase::UndoInstalling,
                Phase::UndoUninstalling,
                Phase::UndoUninstalled,
            )
        } else {
            (Phase::Installing, Phase::Uninstalling, Phase::Uninstalled)
        };
        let pre = if undo { "undo-" } else { "" };
        // A package that no longer verifies is never handed to msiexec, and never leads to the
        // uninstall fallback either (review phase 3, finding 3).
        self.effects.verify(pkg, want).map_err(|e| {
            Step::Failed(format!("package of build {} not verified: {e}", want.build))
        })?;
        self.phase(installing, undo)?;
        let first = if self.faults.fail_at.as_deref() == Some(&format!("{pre}install")) {
            Err("failure injected (test)".to_string())
        } else {
            self.effects
                .install(pkg, &self.journal, &format!("{pre}install"))
        };
        self.after(&format!("{pre}install"))?;
        let now = self.effects.installed();
        if now.as_ref() == Some(want) {
            return Ok(());
        }
        let why = first.err().unwrap_or_else(|| {
            format!(
                "installed build is {} after msiexec",
                self.installed_label()
            )
        });
        let downgrade = now.as_ref().is_none_or(|v| want.build < v.build);
        if !downgrade || !self.effects.uninstall_fallback() {
            return Err(Step::Failed(why));
        }
        self.effects.log(&format!(
            "installing build {} over the newer product did not work ({why}); uninstalling first",
            want.build
        ));
        if self.effects.installed().is_some() {
            self.phase(uninstalling, undo)?;
            // Every Thermo package carries the same UpgradeCode: the effect removes whichever
            // Thermo product is installed now.
            let current = PathBuf::from(&self.journal.to_package);
            let current_build = self.journal.to.clone();
            self.effects.verify(&current, &current_build).map_err(|e| {
                Step::Failed(format!(
                    "package of build {} not verified: {e}",
                    current_build.build
                ))
            })?;
            if let Err(e) =
                self.effects
                    .uninstall(&current, &self.journal, &format!("{pre}uninstall"))
            {
                self.effects.log(&format!("uninstall failed: {e}"));
            }
            self.after(&format!("{pre}uninstall"))?;
        }
        if self.effects.installed().is_none() {
            self.phase(uninstalled, undo)?;
            let r = self
                .effects
                .install(pkg, &self.journal, &format!("{pre}install-2"));
            self.after(&format!("{pre}install-2"))?;
            if let Err(e) = r {
                self.effects
                    .log(&format!("install of build {} failed: {e}", want.build));
            }
        }
        if self.effects.installed().as_ref() == Some(want) {
            Ok(())
        } else {
            Err(Step::Failed(format!(
                "{why}; after uninstalling, build {} is still not installed ({})",
                want.build,
                self.installed_label()
            )))
        }
    }

    /// Forward phases are durable (a failed write aborts into an undo); undo phases best effort.
    fn phase(&mut self, p: Phase, undo: bool) -> Result<(), Step> {
        if undo {
            self.set(p);
            Ok(())
        } else {
            self.set_durably(p)
        }
    }

    fn installed_label(&self) -> String {
        self.effects
            .installed()
            .map(|v| format!("{} (build {})", v.version, v.build))
            .unwrap_or_else(|| "nothing".into())
    }

    // ------------------------------------------------------------ journal and fault points

    fn fail(&self, point: &str) -> Result<(), Step> {
        if self.faults.fail_at.as_deref() == Some(point) {
            self.effects
                .log(&format!("test: injected failure at {point}"));
            return Err(Step::Failed(format!("failure injected at {point} (test)")));
        }
        Ok(())
    }

    fn after(&self, point: &str) -> Result<(), SimulatedCrash> {
        if let Some(o) = &self.observer {
            o(point, &self.journal);
        }
        if self.faults.crash_after.as_deref() == Some(point) {
            self.effects
                .log(&format!("test: simulated crash after {point}"));
            return Err(SimulatedCrash(point.into()));
        }
        Ok(())
    }

    fn set(&mut self, p: Phase) {
        self.journal.phase = p;
        self.persist_soft();
    }

    /// Forward phases must be durable before the next step runs; a failure aborts into an undo.
    fn set_durably(&mut self, p: Phase) -> Result<(), Step> {
        self.persist_phase(p)
            .map_err(|e| Step::Failed(format!("cannot write the journal ({e})")))
    }

    fn persist_phase(&mut self, p: Phase) -> Result<(), String> {
        self.journal.phase = p;
        self.persist(false)
    }

    fn finish(&mut self, result: &str, message: String) -> Journal {
        let before = self.journal.phase;
        self.journal.result = Some(result.into());
        self.journal.message = message.clone();
        self.journal.phase = Phase::Done;
        if let Err(e) = self.persist(false) {
            // Without a durable terminal record the transaction stays pending; the next run
            // finishes it from the journal on disk.
            self.journal.phase = before;
            self.journal.message = format!(
                "{message} (the journal could not be written: {e}; it will be completed on the next run)"
            );
            self.effects.log(&format!(
                "transaction {}: {result}, journal not durable — left pending",
                self.journal.id
            ));
            return self.journal.clone();
        }
        self.effects.log(&format!(
            "transaction {}: {result} — {message}",
            self.journal.id
        ));
        self.journal.clone()
    }

    /// Not finished: stays pending so the next invocation retries the recovery.
    fn incomplete(&mut self, message: &str) -> Journal {
        self.journal.result = Some("rollback_incomplete".into());
        self.journal.message = message.into();
        self.persist_soft();
        self.effects.log(&format!(
            "transaction {}: rollback_incomplete — {message}",
            self.journal.id
        ));
        self.journal.clone()
    }

    fn persist_soft(&mut self) {
        if let Err(e) = self.persist(false) {
            self.effects.log(&format!(
                "journal write failed ({e}); continuing, recovery inspects the installed product"
            ));
        }
    }

    fn persist(&mut self, strict: bool) -> Result<(), String> {
        if let Some(f) = self.faults.fail_at.as_deref() {
            if !strict
                && (f == "journal-write"
                    || f.strip_prefix("journal-write@") == Some(&self.journal.phase.name()))
            {
                self.journal_broken = true;
            }
        }
        if self.journal_broken {
            return Err("no space left on device (injected)".into());
        }
        self.journal.updated_at = now_iso();
        let mut bytes = serde_json::to_vec_pretty(&self.journal).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        write_durably(&self.journal_path, &bytes).map_err(|e| e.to_string())
    }
}

/// Terminal policy of a transaction (the Mac's `UpdatePolicy.apply`), idempotent so it runs again
/// at every later start:
/// - a build that failed its health check is quarantined as soon as that is known (also while the
///   rollback is still incomplete);
/// - a finished manual rollback quarantines the build rolled back from (and releases the restored,
///   health-checked build);
/// - a finished install releases the build from quarantine and raises the stale-feed floor.
pub fn apply_policy(p: &mut UpdatePolicy, j: &Journal) {
    // A cancelled run (its package removed or replaced by someone else) proves nothing about a
    // build: no quarantine, no release.
    if j.result.as_deref() == Some("cancelled") {
        return;
    }
    match j.mode {
        Mode::Install => {
            if j.health_failed {
                p.quarantine(j.to.build, "failed its health check", &j.started_at);
            } else if !j.pending() && j.result.as_deref() == Some("installed") {
                p.release(j.to.build);
                p.see(j.to.build);
            }
        }
        Mode::Rollback => {
            if !j.pending() && j.result.as_deref() == Some("restored") {
                p.quarantine(j.from.build, "rolled back manually", &j.started_at);
                // Windows: the restored build passed its health check here and is installed, so
                // it is no longer quarantined (an explicit roll-forward to a build rolled back
                // before; the Mac keeps it quarantined).
                p.release(j.to.build);
            }
        }
    }
}

/// CLI exit code of a run result (Docs/CLI.md).
pub fn exit_code(result: &str) -> i32 {
    match result {
        "installed" | "restored" | "nothing_to_do" | "recovered" | "stored" => 0,
        "rolled_back" => 13,
        "rollback_incomplete" | "recovery_failed" => 16,
        "degraded" => 17,
        "busy" => 5,
        "verification_failed" => 12,
        "not_configured" => 15,
        "not_permitted" => 11,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// A simulated machine: installed product, store, service, apps, failure switches.
    #[derive(Default)]
    struct Machine {
        installed: RefCell<Option<InstalledVersion>>,
        packages: RefCell<std::collections::HashMap<String, (InstalledVersion, Vec<String>)>>,
        keys: RefCell<Vec<String>>,
        service_running: RefCell<bool>,
        active: RefCell<Option<i64>>,
        apps_running: RefCell<u32>,
        /// Builds whose package refuses a downgrade.
        refuse_downgrade: RefCell<Vec<i64>>,
        /// Builds that fail their health check.
        unhealthy: RefCell<Vec<i64>>,
        fail_install: RefCell<Vec<i64>>,
        /// Packages that fail verification; installs counts msiexec /i runs.
        bad: RefCell<Vec<String>>,
        installs: RefCell<u32>,
        log: RefCell<Vec<String>>,
        /// Richer app model (when set): the connected apps, apps that connect right after the
        /// next listing, the journal on disk (checked at every quit), who was told, violations.
        connected: RefCell<Option<Vec<AppSession>>>,
        late: RefCell<Vec<AppSession>>,
        /// The listing after which `late` connects (0 = the first).
        late_at: RefCell<u32>,
        listings: RefCell<u32>,
        journal_path: RefCell<Option<PathBuf>>,
        told: RefCell<Vec<AppSession>>,
        violations: RefCell<Vec<String>>,
        restarted_sessions: RefCell<Vec<u32>>,
        /// The package is removed during the next health check (an administrator), and from
        /// then on `superseded` reports it.
        remove_in_health: RefCell<bool>,
        superseded: RefCell<Option<String>>,
    }

    fn v(b: i64) -> InstalledVersion {
        InstalledVersion {
            version: format!("0.{b}.0"),
            build: b,
        }
    }

    impl Effects for Machine {
        fn log(&self, line: &str) {
            self.log.borrow_mut().push(line.into());
        }
        fn installed(&self) -> Option<InstalledVersion> {
            self.installed.borrow().clone()
        }
        fn list_apps(&self, _j: &Journal) -> Vec<AppSession> {
            if let Some(c) = self.connected.borrow_mut().as_mut() {
                let now = c.clone();
                *self.listings.borrow_mut() += 1;
                // Another session's app connects between this listing and the quit; one with the
                // pid of a listed app replaces it (that app exited and its pid was reused).
                if *self.listings.borrow() >= (*self.late_at.borrow()).max(1) {
                    let late: Vec<AppSession> = self.late.borrow_mut().drain(..).collect();
                    c.retain(|a| !late.iter().any(|l| l.pid == a.pid));
                    c.extend(late);
                }
                return now;
            }
            if *self.apps_running.borrow() > 0 {
                vec![AppSession {
                    pid: 1,
                    session: 1,
                    ..Default::default()
                }]
            } else {
                vec![]
            }
        }
        fn quit_apps(&self, _j: &Journal, targets: &[AppSession]) {
            if let Some(c) = self.connected.borrow_mut().as_mut() {
                // The service delivers to whoever it is asked to tell; a crash may follow at once,
                // so every app told must already have its session in the journal on disk.
                let path = self.journal_path.borrow().clone().unwrap();
                let disk = Journal::load(&path).map(|j| j.apps).unwrap_or_default();
                for t in targets {
                    // The production registry's matching (`apps::quit`).
                    if let Some(i) = c.iter().position(|a| t.same_instance(a)) {
                        let a = c.remove(i);
                        if !disk.iter().any(|d| d.session == a.session) {
                            self.violations.borrow_mut().push(format!(
                                "session {} told before it was journaled",
                                a.session
                            ));
                        }
                        self.told.borrow_mut().push(a);
                    }
                }
                return;
            }
            if !targets.is_empty() {
                *self.apps_running.borrow_mut() = 0;
            }
        }
        fn wait_apps(&self, _j: &Journal) -> Result<(), String> {
            Ok(())
        }
        fn start_apps(&self, j: &Journal) -> Vec<(u32, u64)> {
            if let Some(c) = self.connected.borrow_mut().as_mut() {
                let mut sessions: Vec<u32> = j.apps.iter().map(|a| a.session).collect();
                sessions.sort_unstable();
                sessions.dedup();
                for s in sessions {
                    if !c.iter().any(|a| a.session == s) {
                        c.push(AppSession {
                            pid: 100 + s,
                            session: s,
                            ..Default::default()
                        });
                        self.restarted_sessions.borrow_mut().push(s);
                    }
                }
                return vec![];
            }
            *self.apps_running.borrow_mut() = j.apps.len() as u32;
            j.apps.iter().map(|a| (a.pid + 1000, 1)).collect()
        }
        fn verify(&self, package: &Path, want: &InstalledVersion) -> Result<(), String> {
            let p = package.display().to_string();
            if self.bad.borrow().contains(&p) {
                return Err("SHA-256 differs".into());
            }
            match self.packages.borrow().get(&p) {
                Some((v, _)) if v == want => Ok(()),
                _ => Err("not the package of that build".into()),
            }
        }
        fn install(&self, package: &Path, _j: &Journal, _step: &str) -> Result<(), String> {
            *self.installs.borrow_mut() += 1;
            let (ver, keys) = self
                .packages
                .borrow()
                .get(&package.display().to_string())
                .cloned()
                .ok_or("no such package")?;
            if self.fail_install.borrow().contains(&ver.build) {
                return Err("msiexec exit 1603".into());
            }
            if let Some(cur) = self.installed() {
                if ver.build < cur.build && self.refuse_downgrade.borrow().contains(&ver.build) {
                    return Err("msiexec exit 1603 (a newer version is installed)".into());
                }
            }
            *self.service_running.borrow_mut() = false;
            *self.installed.borrow_mut() = Some(ver);
            *self.keys.borrow_mut() = keys;
            *self.service_running.borrow_mut() = true;
            Ok(())
        }
        fn uninstall(&self, _package: &Path, _j: &Journal, _step: &str) -> Result<(), String> {
            *self.installed.borrow_mut() = None;
            *self.service_running.borrow_mut() = false;
            self.keys.borrow_mut().clear();
            Ok(())
        }
        fn start_service(&self, _j: &Journal) -> Result<(), String> {
            if self.installed().is_none() {
                return Err("not installed".into());
            }
            *self.service_running.borrow_mut() = true;
            Ok(())
        }
        fn health(&self, want: &InstalledVersion, keys: &[String], _j: &Journal) -> Option<String> {
            if self.remove_in_health.replace(false) {
                *self.installed.borrow_mut() = None;
                *self.superseded.borrow_mut() = Some("the package was removed".into());
            }
            if self.installed().as_ref() != Some(want) {
                return Some("wrong build".into());
            }
            if !*self.service_running.borrow() {
                return Some("service not running".into());
            }
            if self.unhealthy.borrow().contains(&want.build) {
                return Some("service did not answer".into());
            }
            if *self.keys.borrow() != keys {
                return Some("keys differ".into());
            }
            None
        }
        fn commit(&self, j: &Journal) -> Result<(), String> {
            *self.active.borrow_mut() = Some(j.to.build);
            Ok(())
        }
        fn active_build(&self) -> Option<i64> {
            *self.active.borrow()
        }
        fn superseded(&self, _j: &Journal) -> Option<String> {
            self.superseded.borrow().clone()
        }
    }

    fn machine() -> Machine {
        let m = Machine::default();
        m.packages
            .borrow_mut()
            .insert("old.msi".into(), (v(116), vec!["K1".into()]));
        m.packages
            .borrow_mut()
            .insert("new.msi".into(), (v(117), vec!["K1".into()]));
        *m.installed.borrow_mut() = Some(v(116));
        *m.keys.borrow_mut() = vec!["K1".into()];
        *m.service_running.borrow_mut() = true;
        *m.active.borrow_mut() = Some(116);
        *m.apps_running.borrow_mut() = 1;
        m
    }

    fn journal(mode: Mode) -> Journal {
        let (from, to, fp, tp) = match mode {
            Mode::Install => (v(116), v(117), "old.msi", "new.msi"),
            Mode::Rollback => (v(117), v(116), "new.msi", "old.msi"),
        };
        Journal::new(
            "t1",
            mode,
            from,
            to,
            Some(Path::new(fp)),
            Path::new(tp),
            vec!["K1".into()],
            vec!["K1".into()],
            60,
            true,
        )
    }

    fn dir() -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "thermo-txn-{}-{}",
            std::process::id(),
            super::super::fsutil::new_run_id()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// After any outcome: one coherent build installed, running, apps back.
    fn coherent(m: &Machine, j: &Journal) {
        let inst = m.installed().expect("something is installed");
        if matches!(j.result.as_deref(), Some("installed" | "restored")) {
            assert_eq!(inst, j.to);
            assert_eq!(m.active_build(), Some(j.to.build));
        } else if !j.pending() {
            assert_eq!(inst, j.from, "{j:?}");
        }
        assert!(*m.service_running.borrow(), "service running: {j:?}");
        assert_eq!(*m.apps_running.borrow(), 1, "app restarted: {j:?}");
    }

    /// Review round 4, finding 17: a run whose package is removed (or replaced) by someone else
    /// during its health check is cancelled — no undo install, no commit, no policy change — and
    /// the recovery of such a pending journal is cancelled without installing anything.
    #[test]
    fn a_superseded_run_is_cancelled_without_undo_commit_or_policy() {
        let m = machine();
        *m.remove_in_health.borrow_mut() = true;
        let d = dir();
        let mut t = Transaction::new(&d.join("state.json"), &m, journal(Mode::Install));
        let j = t.run().unwrap();
        assert_eq!(j.result.as_deref(), Some("cancelled"), "{j:?}");
        assert!(!j.pending());
        assert_eq!(
            *m.installs.borrow(),
            1,
            "the forward install only, no undo install"
        );
        assert_eq!(m.installed(), None, "the removal stands");
        assert_eq!(m.active_build(), Some(116), "nothing committed");
        let mut p = UpdatePolicy::default();
        apply_policy(&mut p, &j);
        assert!(
            !p.is_quarantined(117),
            "a cancelled run quarantines nothing"
        );

        let m = machine();
        *m.superseded.borrow_mut() = Some("the package was replaced".into());
        let mut pending = journal(Mode::Install);
        pending.phase = Phase::Installed;
        let mut t = Transaction::new(&d.join("state2.json"), &m, pending);
        let j = t.recover().unwrap();
        assert_eq!(j.result.as_deref(), Some("cancelled"), "{j:?}");
        assert_eq!(*m.installs.borrow(), 0, "recovery installs nothing over it");
    }

    #[test]
    fn happy_path_installs_and_commits() {
        let m = machine();
        let d = dir();
        let mut t = Transaction::new(&d.join("state.json"), &m, journal(Mode::Install));
        let j = t.run().unwrap();
        assert_eq!(j.result.as_deref(), Some("installed"));
        assert!(!j.pending());
        coherent(&m, &j);
        assert_eq!(Journal::load(&d.join("state.json")).unwrap(), j);
        let mut p = UpdatePolicy::default();
        apply_policy(&mut p, &j);
        assert_eq!(p.highest_seen_build, 117);
    }

    #[test]
    fn health_failure_rolls_back_and_quarantines() {
        let m = machine();
        m.unhealthy.borrow_mut().push(117);
        let d = dir();
        let mut t = Transaction::new(&d.join("state.json"), &m, journal(Mode::Install));
        let j = t.run().unwrap();
        assert_eq!(j.result.as_deref(), Some("rolled_back"));
        assert_eq!(exit_code("rolled_back"), 13);
        coherent(&m, &j);
        let mut p = UpdatePolicy::default();
        apply_policy(&mut p, &j);
        assert!(p.is_quarantined(117));
    }

    #[test]
    fn msi_failure_aborts_with_old_build_in_place() {
        let m = machine();
        m.fail_install.borrow_mut().push(117);
        let d = dir();
        let mut t = Transaction::new(&d.join("state.json"), &m, journal(Mode::Install));
        let j = t.run().unwrap();
        assert_eq!(j.result.as_deref(), Some("aborted"), "{j:?}");
        coherent(&m, &j);
        assert!(m.log.borrow().iter().all(|l| !l.contains("uninstalling")));
    }

    #[test]
    fn downgrade_refused_by_the_package_uninstalls_then_installs() {
        let m = machine();
        m.unhealthy.borrow_mut().push(117);
        m.refuse_downgrade.borrow_mut().push(116);
        let d = dir();
        let mut t = Transaction::new(&d.join("state.json"), &m, journal(Mode::Install));
        let j = t.run().unwrap();
        assert_eq!(j.result.as_deref(), Some("rolled_back"), "{j:?}");
        coherent(&m, &j);
        assert!(m
            .log
            .borrow()
            .iter()
            .any(|l| l.contains("uninstalling first")));
    }

    #[test]
    fn missing_old_package_is_rollback_incomplete_and_stays_pending() {
        let m = machine();
        m.unhealthy.borrow_mut().push(117);
        let d = dir();
        let mut jr = journal(Mode::Install);
        jr.from_package = None;
        let mut t = Transaction::new(&d.join("state.json"), &m, jr);
        let j = t.run().unwrap();
        assert_eq!(j.result.as_deref(), Some("rollback_incomplete"));
        assert!(j.pending());
        assert_eq!(exit_code("rollback_incomplete"), 16);
    }

    /// Review phase 3, finding 3: a retained package that no longer verifies is never installed,
    /// neither by the automatic undo nor by recovery; the transaction stays pending (16).
    #[test]
    fn unverified_old_package_is_never_installed() {
        let m = machine();
        m.unhealthy.borrow_mut().push(117);
        m.refuse_downgrade.borrow_mut().push(116);
        let d = dir();
        let path = d.join("state.json");
        let mut t = Transaction::new(&path, &m, journal(Mode::Install));
        t.faults = Faults::parse("crash-after:install").unwrap();
        assert!(matches!(t.run(), Err(RunError::Crash(_))));
        m.bad.borrow_mut().push("old.msi".into());
        let installs = *m.installs.borrow();
        let mut r = Transaction::new(&path, &m, Journal::load(&path).unwrap());
        let j = r.recover().unwrap();
        assert_eq!(j.result.as_deref(), Some("rollback_incomplete"), "{j:?}");
        assert!(j.pending());
        assert_eq!(
            *m.installs.borrow(),
            installs,
            "msiexec ran on an unverified package"
        );
        assert_eq!(m.installed(), Some(v(117)), "nothing uninstalled either");
        // Once the package verifies again, the next recovery finishes.
        m.bad.borrow_mut().clear();
        let mut r = Transaction::new(&path, &m, Journal::load(&path).unwrap());
        let j = r.recover().unwrap();
        assert!(!j.pending());
        coherent(&m, &j);
    }

    /// Review phase 3, finding 5: the sessions are on disk before any app is told to quit, so a
    /// crash right after the quit still restarts every app exactly once.
    #[test]
    fn app_sessions_are_journaled_before_the_apps_quit() {
        let m = machine();
        let d = dir();
        let path = d.join("state.json");
        let mut t = Transaction::new(&path, &m, journal(Mode::Install));
        t.faults = Faults::parse("crash-after:quit-apps").unwrap();
        assert!(matches!(t.run(), Err(RunError::Crash(_))));
        assert_eq!(*m.apps_running.borrow(), 0, "the app was told to quit");
        let disk = Journal::load(&path).unwrap();
        assert_eq!(
            disk.apps,
            vec![AppSession {
                pid: 1,
                session: 1,
                ..Default::default()
            }]
        );
        let mut r = Transaction::new(&path, &m, disk);
        let j = r.recover().unwrap();
        assert!(!j.pending());
        assert_eq!(*m.apps_running.borrow(), 1, "restarted exactly once");
    }

    fn two_sessions(m: &Machine, path: &Path) {
        two_sessions_late(m, path, app(2, 2, 2, 20));
    }

    fn app(pid: u32, session: u32, id: u64, created: u64) -> AppSession {
        AppSession {
            pid,
            session,
            id,
            created,
        }
    }

    fn two_sessions_late(m: &Machine, path: &Path, late: AppSession) {
        *m.connected.borrow_mut() = Some(vec![app(1, 1, 1, 10)]);
        *m.late.borrow_mut() = vec![late];
        *m.journal_path.borrow_mut() = Some(path.to_path_buf());
    }

    /// Review phase 3 round 2, finding 10: an app in a second session connects between the
    /// listing and the quit; the runner dies right after the quits are delivered. Every app told
    /// was journaled first, and recovery brings both sessions back exactly once.
    #[test]
    fn an_app_connecting_during_shutdown_is_journaled_before_it_is_told() {
        let m = machine();
        let d = dir();
        let path = d.join("state.json");
        two_sessions(&m, &path);
        let mut t = Transaction::new(&path, &m, journal(Mode::Install));
        t.faults = Faults::parse("crash-after:quit-apps").unwrap();
        assert!(matches!(t.run(), Err(RunError::Crash(_))));
        assert_eq!(*m.violations.borrow(), Vec::<String>::new());
        assert_eq!(m.told.borrow().len(), 2, "both apps stopped");
        let disk = Journal::load(&path).unwrap();
        let mut r = Transaction::new(&path, &m, disk);
        let j = r.recover().unwrap();
        assert!(!j.pending());
        let mut back = m.restarted_sessions.borrow().clone();
        back.sort_unstable();
        assert_eq!(back, vec![1, 2], "every session restarted exactly once");
    }

    /// The same in an undo whose journal cannot be written: the second session's app connects
    /// during the undo's listing, its session cannot be journaled, so it is never told to quit
    /// (the restarted app of the journaled session is).
    #[test]
    fn undo_never_tells_an_app_it_could_not_journal() {
        let m = machine();
        m.unhealthy.borrow_mut().push(117);
        let d = dir();
        let path = d.join("state.json");
        two_sessions(&m, &path);
        // Forward: listings 1 and 2; the undo lists third.
        *m.late_at.borrow_mut() = 3;
        let mut t = Transaction::new(&path, &m, journal(Mode::Install));
        t.faults = Faults::parse("fail:journal-write@undoing").unwrap();
        let _ = t.run();
        assert_eq!(*m.violations.borrow(), Vec::<String>::new());
        let told: Vec<u32> = m.told.borrow().iter().map(|a| a.pid).collect();
        assert_eq!(told, vec![1, 101], "the unjournaled session-2 app was told");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Review phase 3 round 3, finding 13: the listed app exits and another registers in a second
    /// session with its recycled pid before the quit; the runner dies right after the quits are
    /// delivered. The stale target never reaches the replacement; the replacement is journaled
    /// before it is told, and both sessions come back exactly once.
    #[test]
    fn a_recycled_pid_never_quits_an_unjournaled_session() {
        let m = machine();
        let d = dir();
        let path = d.join("state.json");
        two_sessions_late(&m, &path, app(1, 2, 2, 20));
        let mut t = Transaction::new(&path, &m, journal(Mode::Install));
        t.faults = Faults::parse("crash-after:quit-apps").unwrap();
        assert!(matches!(t.run(), Err(RunError::Crash(_))));
        assert_eq!(*m.violations.borrow(), Vec::<String>::new());
        let disk = Journal::load(&path).unwrap();
        let mut sessions: Vec<u32> = disk.apps.iter().map(|a| a.session).collect();
        sessions.sort_unstable();
        assert_eq!(sessions, vec![1, 2], "{:?}", disk.apps);
        let mut r = Transaction::new(&path, &m, disk);
        assert!(!r.recover().unwrap().pending());
        let mut back = m.restarted_sessions.borrow().clone();
        back.sort_unstable();
        assert_eq!(back, vec![1, 2]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The same in an undo whose journal cannot be written: the restarted session-1 app is
    /// replaced by a session-2 app with its pid; the replacement is never told.
    #[test]
    fn undo_with_a_broken_journal_never_quits_a_recycled_pid() {
        let m = machine();
        m.unhealthy.borrow_mut().push(117);
        let d = dir();
        let path = d.join("state.json");
        two_sessions_late(&m, &path, app(101, 2, 7, 70));
        *m.late_at.borrow_mut() = 3;
        let mut t = Transaction::new(&path, &m, journal(Mode::Install));
        t.faults = Faults::parse("fail:journal-write@undoing").unwrap();
        let _ = t.run();
        assert_eq!(*m.violations.borrow(), Vec::<String>::new());
        let told: Vec<(u32, u32)> = m.told.borrow().iter().map(|a| (a.pid, a.session)).collect();
        assert_eq!(told, vec![(1, 1)], "a stale target reached the replacement");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn restarted_app_instances_are_journaled_for_a_later_undo() {
        let m = machine();
        let d = dir();
        let path = d.join("state.json");
        let mut t = Transaction::new(&path, &m, journal(Mode::Install));
        t.faults = Faults::parse("crash-after:start").unwrap();
        assert!(matches!(t.run(), Err(RunError::Crash(_))));
        let disk = Journal::load(&path).unwrap();
        assert_eq!(disk.launched, vec![(1001, 1)], "{disk:?}");
    }

    #[test]
    fn rollback_mode_restores_and_quarantines_the_newer_build() {
        let m = machine();
        *m.installed.borrow_mut() = Some(v(117));
        *m.active.borrow_mut() = Some(117);
        let d = dir();
        let mut t = Transaction::new(&d.join("state.json"), &m, journal(Mode::Rollback));
        let j = t.run().unwrap();
        assert_eq!(j.result.as_deref(), Some("restored"));
        assert_eq!(m.installed(), Some(v(116)));
        assert_eq!(m.active_build(), Some(116));
        let mut p = UpdatePolicy::default();
        p.quarantine(116, "rolled back manually", "t");
        apply_policy(&mut p, &j);
        assert!(p.is_quarantined(117));
        assert!(!p.is_quarantined(116), "the restored build is released");
    }

    #[test]
    fn refuses_when_the_installed_build_changed_meanwhile() {
        let m = machine();
        *m.installed.borrow_mut() = Some(v(115));
        let d = dir();
        let mut t = Transaction::new(&d.join("state.json"), &m, journal(Mode::Install));
        assert!(matches!(t.run(), Err(RunError::Refused(_))));
        assert!(!d.join("state.json").exists(), "nothing journaled");
    }

    /// A crash after every step, then recovery (twice, also crashing inside recovery), always
    /// leaves one coherent build: the new one only if the commit had passed its health check.
    #[test]
    fn crash_after_every_step_then_recovery_is_consistent() {
        for unhealthy in [false, true] {
            for refuse in [false, true] {
                for point in Faults::CRASH_POINTS {
                    for mode in [Mode::Install, Mode::Rollback] {
                        let m = machine();
                        if mode == Mode::Rollback {
                            *m.installed.borrow_mut() = Some(v(117));
                            *m.active.borrow_mut() = Some(117);
                        }
                        let target = if mode == Mode::Install { 117 } else { 116 };
                        if unhealthy {
                            m.unhealthy.borrow_mut().push(target);
                        }
                        if refuse {
                            m.refuse_downgrade.borrow_mut().push(116);
                        }
                        let d = dir();
                        let path = d.join("state.json");
                        let mut t = Transaction::new(&path, &m, journal(mode));
                        t.faults = Faults::parse(&format!("crash-after:{point}")).unwrap();
                        let r = t.run();
                        let label =
                            format!("{mode:?} crash {point} unhealthy={unhealthy} refuse={refuse}");
                        let j = match r {
                            Ok(j) => j, // the point was not on this path
                            Err(RunError::Crash(_)) => {
                                let pending = Journal::load(&path).unwrap();
                                assert!(pending.pending(), "{label}");
                                // A crash during the first recovery, at every undo point, too.
                                for again in Faults::CRASH_POINTS
                                    .iter()
                                    .filter(|p| p.starts_with("undo"))
                                {
                                    let jj = Journal::load(&path).unwrap();
                                    if !jj.pending() {
                                        break;
                                    }
                                    let mut r1 = Transaction::new(&path, &m, jj);
                                    r1.faults =
                                        Faults::parse(&format!("crash-after:{again}")).unwrap();
                                    let _ = r1.recover();
                                }
                                let mut r2 =
                                    Transaction::new(&path, &m, Journal::load(&path).unwrap());
                                r2.recover().unwrap()
                            }
                            Err(RunError::Refused(e)) => panic!("{label}: {e}"),
                        };
                        assert!(!j.pending(), "{label}: {j:?}");
                        coherent(&m, &j);
                        if unhealthy
                            || j.result.as_deref()
                                != Some(if mode == Mode::Install {
                                    "installed"
                                } else {
                                    "restored"
                                })
                        {
                            assert_eq!(m.installed().unwrap(), j.from, "{label}");
                        }
                        let disk = Journal::load(&path).unwrap();
                        assert_eq!(disk.phase, Phase::Done, "{label}");
                    }
                }
            }
        }
    }

    #[test]
    fn failure_at_every_step_recovers_consistently() {
        for point in Faults::FAIL_POINTS {
            let m = machine();
            let d = dir();
            let path = d.join("state.json");
            let mut t = Transaction::new(&path, &m, journal(Mode::Install));
            t.faults = Faults::parse(&format!("fail:{point}")).unwrap();
            let mut j = t.run().unwrap();
            if j.pending() {
                // e.g. commit bookkeeping failed or the journal broke: the next run finishes it.
                let mut r = Transaction::new(&path, &m, Journal::load(&path).unwrap_or(j.clone()));
                j = r.recover().unwrap();
            }
            assert!(!j.pending() || *point == "journal-write", "{point}: {j:?}");
            if !j.pending() {
                coherent(&m, &j);
            }
            if *point == "journal-write" {
                // The terminal record never became durable: the on-disk journal is pending, and
                // a later run (with a working disk) completes it consistently.
                let disk = Journal::load(&path).unwrap();
                let mut r = Transaction::new(&path, &m, disk);
                let jj = r.recover().unwrap();
                assert!(!jj.pending(), "{jj:?}");
                coherent(&m, &jj);
            }
        }
    }

    #[test]
    fn journal_write_failure_at_each_phase_never_wedges_recovery() {
        for phase in [
            "apps_stopped",
            "installing",
            "installed",
            "started",
            "committing",
        ] {
            let m = machine();
            let d = dir();
            let path = d.join("state.json");
            let mut t = Transaction::new(&path, &m, journal(Mode::Install));
            t.faults = Faults::parse(&format!("fail:journal-write@{phase}")).unwrap();
            let _ = t.run().unwrap();
            let disk = Journal::load(&path).unwrap();
            let mut r = Transaction::new(&path, &m, disk);
            let j = r.recover().unwrap();
            assert!(!j.pending(), "{phase}: {j:?}");
            coherent(&m, &j);
            // And a fresh update afterwards works.
            if m.installed() == Some(v(116)) {
                let mut t2 = Transaction::new(&path, &m, journal(Mode::Install));
                assert_eq!(
                    t2.run().unwrap().result.as_deref(),
                    Some("installed"),
                    "{phase}"
                );
            }
        }
    }

    #[test]
    fn fault_specs_parse() {
        assert!(Faults::parse("crash-after:install").is_some());
        assert!(Faults::parse("fail:journal-write@installed").is_some());
        assert!(Faults::parse("fail:journal-write@nope").is_none());
        assert!(Faults::parse("crash-after:nope").is_none());
        assert!(Faults::parse("explode:install").is_none());
    }
}
