//! The app's update control (the Mac's `UpdateMonitor`, Docs/UPDATES.md "Windows: app"):
//!
//! * the tray menu item **Zkontrolovat aktualizace… / Aktualizovat na …**, the update icon in the
//!   main window and Settings → Updates / Hosts open the update center (Mac 0.16, [`crate::center`]):
//!   this PC and every paired host, ticked when behind; this PC installs last, after the asked hosts;
//! * the scheduled check (2 minutes after start, then every 4 hours) installs a newer build without
//!   asking when "Install new versions automatically" (`autoUpdate`, off by default) is on; a build
//!   that failed its health check is quarantined by the service and never comes back, so this
//!   cannot loop;
//! * the update center on another host (`update` request, `remoteUpdates`, on by default) runs
//!   this PC's own check and install ([`remote`]);
//! * the service's runner tells this app to quit (`UpdateQuit`) before `msiexec` runs: the app
//!   leaves the reopen mark when its main window is open, exits, and is restarted by the runner as
//!   `Thermo.exe --background --after-update <run>`, which reopens the window ([`after_update`]).
//!
//! All the work is the shared user-side client (`thermo_service::update::client`), the same code as
//! `thermo update`.

use serde_json::{json, Value};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};
use thermo_service::update::client::{self, ApplyOptions, ApplyOutcome, Settings};
use thermo_wire::updates::InstalledVersion;
use thermo_wire::updates_windows::WindowsManifest;
use thermo_wire::{UpdateReply, UpdateState};

/// What the control shows (Mac `UpdateUIState`).
#[derive(Clone, Debug, PartialEq)]
pub enum UiState {
    Idle,
    Checking,
    /// Offered "0.16.0 (build 117)".
    Available(String),
    Updating(String),
    Error(String),
}

pub struct Monitor {
    state: Mutex<UiState>,
    app: OnceLock<AppHandle>,
}

static MONITOR: Monitor = Monitor {
    state: Mutex::new(UiState::Idle),
    app: OnceLock::new(),
};

pub const INTERVAL: Duration = Duration::from_secs(4 * 3600);
pub const FIRST_CHECK: Duration = Duration::from_secs(120);

fn en() -> bool {
    MONITOR
        .app
        .get()
        .and_then(|a| a.try_state::<crate::AppState>())
        .map(|s| s.settings.lock().map(|x| x.en()).unwrap_or(false))
        .unwrap_or(false)
}

fn t(cs: &str, en_text: &str) -> String {
    if en() {
        en_text.into()
    } else {
        cs.into()
    }
}

fn settings() -> Result<Settings, String> {
    Settings::new(None, None).map_err(|e| e.message)
}

pub fn state() -> UiState {
    MONITOR
        .state
        .lock()
        .map(|s| s.clone())
        .unwrap_or(UiState::Idle)
}

/// One update operation at a time (review round 1, finding 5): the update center's round (remote
/// hosts first, then maybe this PC), the scheduled check with its automatic install, and an inbound
/// "update" request each take this reservation **atomically** before they may install, and hold it
/// until their install has started (or they are done). [`busy`] is true while it is held.
static OPERATION: Mutex<Option<&'static str>> = Mutex::new(None);

/// The updater, reserved for one owner until dropped.
#[derive(Debug)]
pub struct Reservation(&'static str);

impl Drop for Reservation {
    fn drop(&mut self) {
        if let Ok(mut o) = OPERATION.lock() {
            if *o == Some(self.0) {
                *o = None;
            }
        }
    }
}

/// Reserves the updater for `owner`; None while another operation holds it or an install runs.
pub fn reserve(owner: &'static str) -> Option<Reservation> {
    let mut o = OPERATION.lock().ok()?;
    if o.is_some() || matches!(state(), UiState::Updating(_)) {
        return None;
    }
    *o = Some(owner);
    Some(Reservation(owner))
}

fn reserved() -> bool {
    OPERATION.lock().map(|o| o.is_some()).unwrap_or(true)
}

pub fn busy() -> bool {
    reserved() || matches!(state(), UiState::Checking | UiState::Updating(_))
}

// MARK: the updater behind the monitor — a seam so the orchestration is tested with a fake
// (review round 2, findings 8 and 9); the real one is `thermo_service::update::client`.

/// What the service says before an inbound update request checks the feed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ServiceState {
    /// The updater settings could be read.
    pub settings: bool,
    /// "Let my other computers start an update here".
    pub remote_allowed: bool,
    /// The service answered the status request (`busy` is its answer, not a default).
    pub answered: bool,
    /// The service could not be asked.
    pub error: Option<String>,
    /// A feed and trusted keys are configured.
    pub configured: bool,
    /// The service has a transaction running or pending.
    pub busy: bool,
    pub installed: Option<InstalledVersion>,
}

/// What a status answer proves about this PC's update activity (review round 3, finding 11).
#[derive(Debug, Clone, PartialEq)]
pub enum Activity {
    /// The service answered: no transaction running or pending.
    Idle,
    /// The service answered: a transaction is running or pending.
    Active,
    /// No answer (unreadable settings, the service unreachable or not asked): never idle.
    Unknown(String),
}

impl ServiceState {
    pub fn activity(&self) -> Activity {
        if !self.settings {
            return Activity::Unknown("the updater settings cannot be read".into());
        }
        if let Some(e) = &self.error {
            return Activity::Unknown(e.clone());
        }
        if !self.answered {
            return Activity::Unknown("the service was not asked".into());
        }
        if self.busy {
            Activity::Active
        } else {
            Activity::Idle
        }
    }
}

/// One feed check: `status` is `available`, `up-to-date` or a refusal (`explain`).
#[derive(Debug, Clone)]
pub struct FeedCheck {
    pub status: String,
    pub explain: String,
    pub manifest: WindowsManifest,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Applied {
    /// The service accepted the run; its result comes from `wait`.
    Started(String),
    /// Nothing was installed (e.g. the feed no longer offers the confirmed build).
    Nothing(String),
    /// The install request for `run_id` was sent but its answer was lost: the run may have started
    /// (review round 3, finding 11).
    Uncertain { run_id: String, error: String },
}

pub trait Backend: Send + Sync {
    fn feed_configured(&self) -> bool;
    fn auto_install(&self) -> bool;
    fn service(&self) -> ServiceState;
    fn check(&self) -> Result<FeedCheck, String>;
    /// Installs exactly `m` (its build and SHA-256), nothing else.
    fn apply(&self, m: &WindowsManifest, reopen: bool) -> Result<Applied, String>;
    /// The run's (result, message), across service restarts.
    fn wait(&self, run_id: &str) -> Result<(String, String), String>;
    fn pause(&self, d: Duration);
}

struct Real;

impl Backend for Real {
    fn feed_configured(&self) -> bool {
        settings().is_ok_and(|s| s.feed.is_some())
    }
    fn auto_install(&self) -> bool {
        settings().is_ok_and(|s| s.auto_install())
    }
    fn service(&self) -> ServiceState {
        let Ok(s) = settings() else {
            return ServiceState::default();
        };
        let mut st = ServiceState {
            settings: true,
            remote_allowed: s.remote_allowed(),
            ..Default::default()
        };
        match client::status(&s) {
            Ok(x) => {
                st.answered = true;
                st.configured = s.feed.is_some() && x.trusted_keys > 0;
                st.busy = x.busy || x.pending;
                st.installed = x.installed;
            }
            // 15 = not configured (also every non-Windows build).
            Err(e) if e.code == 15 => {}
            Err(e) => st.error = Some(e.message),
        }
        st
    }
    fn check(&self) -> Result<FeedCheck, String> {
        let s = settings()?;
        client::check(&s, false)
            .map(|c| FeedCheck {
                status: c.info.status,
                explain: c.info.explain,
                manifest: c.info.manifest,
            })
            .map_err(|e| e.message)
    }
    fn apply(&self, m: &WindowsManifest, reopen: bool) -> Result<Applied, String> {
        let s = settings()?;
        let o = ApplyOptions {
            open: reopen,
            expect: Some((m.build, m.sha256.clone())),
            ..Default::default()
        };
        match client::apply(&s, &o, &mut |l| crate::log(&format!("update: {l}"))) {
            Ok(ApplyOutcome::Started { run_id, .. }) => Ok(Applied::Started(run_id)),
            Ok(ApplyOutcome::Nothing(c)) => Ok(Applied::Nothing(c.explain)),
            Err(e) => match e.uncertain_run {
                Some(run_id) => Ok(Applied::Uncertain {
                    run_id,
                    error: e.message,
                }),
                None => Err(e.message),
            },
        }
    }
    fn wait(&self, run_id: &str) -> Result<(String, String), String> {
        let s = settings()?;
        client::wait(&s, run_id, RESULT_LOOK)
            .map(|r| (r.result, r.message))
            .map_err(|e| e.message)
    }
    fn pause(&self, d: Duration) {
        std::thread::sleep(d);
    }
}

static BACKEND: Mutex<Option<Arc<dyn Backend>>> = Mutex::new(None);

fn backend() -> Arc<dyn Backend> {
    BACKEND
        .lock()
        .ok()
        .and_then(|b| b.clone())
        .unwrap_or_else(|| Arc::new(Real))
}

/// The monitor's state is process-wide: tests that touch it (here and the app's sharing test, which
/// sends an inbound "update") run one at a time.
#[cfg(test)]
pub(crate) static SERIAL: Mutex<()> = Mutex::new(());

#[cfg(test)]
fn set_backend(b: Option<Arc<dyn Backend>>) {
    *BACKEND.lock().unwrap_or_else(|e| e.into_inner()) = b;
}

/// The tray menu item's text (Mac `menuTitle`).
pub fn menu_title(en: bool) -> String {
    let (cs, e) = match state() {
        UiState::Available(o) => (format!("Aktualizovat na {o}…"), format!("Update to {o}…")),
        UiState::Updating(o) => (format!("Aktualizuji na {o}…"), format!("Updating to {o}…")),
        UiState::Checking => (
            "Kontroluji aktualizace…".into(),
            "Checking for Updates…".into(),
        ),
        _ => (
            "Zkontrolovat aktualizace…".into(),
            "Check for Updates…".into(),
        ),
    };
    if en {
        e
    } else {
        cs
    }
}

pub fn value() -> Value {
    let (name, detail) = match state() {
        UiState::Idle => ("idle", String::new()),
        UiState::Checking => ("checking", String::new()),
        UiState::Available(o) => ("available", o),
        UiState::Updating(o) => ("updating", o),
        UiState::Error(e) => ("error", e),
    };
    let s = settings().ok();
    json!({"state": name, "detail": detail, "menu": menu_title(en()),
        "feed": s.as_ref().and_then(|s| s.envelope_url()),
        "lastCheck": s.as_ref().and_then(client::last_check)})
}

/// The install path's own transitions (Updating, and the run's result).
fn set(s: UiState) {
    crate::log(&format!("gui: update control {s:?}"));
    if let Ok(mut st) = MONITOR.state.lock() {
        *st = s;
    }
    notify();
}

/// A feed check's transitions: never over an active install, compared and written under the same
/// lock (review round 2, finding 8). Only the install path ends Updating.
fn set_check_state(s: UiState) {
    let written = match MONITOR.state.lock() {
        Ok(mut st) if !matches!(*st, UiState::Updating(_)) => {
            *st = s.clone();
            true
        }
        _ => false,
    };
    if written {
        crate::log(&format!("gui: update control {s:?}"));
        notify();
    }
}

fn notify() {
    if let Some(app) = MONITOR.app.get() {
        let a = app.clone();
        let _ = app.run_on_main_thread(move || {
            let state = a.state::<crate::AppState>();
            let en = state.settings.lock().map(|x| x.en()).unwrap_or(false);
            let title = menu_title(en);
            if let Ok(t) = state.tray.lock() {
                if let Some(t) = t.as_ref() {
                    t.set_update_title(&title);
                }
            };
        });
        let _ = tauri::Emitter::emit(app, "update-state", value());
    }
}

fn window_open(app: &AppHandle) -> bool {
    app.get_webview_window(crate::ui::MAIN)
        .is_some_and(|w| w.is_visible().unwrap_or(false))
}

/// Check now. Ok(Some(offered)) = a newer build is available. Never clears an active install.
fn check() -> Result<(FeedCheck, Option<String>), String> {
    set_check_state(UiState::Checking);
    match backend().check() {
        Ok(c) => {
            let offered = (c.status == "available").then(|| c.manifest.offered());
            set_check_state(match &offered {
                Some(o) => UiState::Available(o.clone()),
                None => UiState::Idle,
            });
            Ok((c, offered))
        }
        Err(e) => {
            set_check_state(UiState::Error(e.clone()));
            Err(e)
        }
    }
}

/// One look for a run's result (the client polls every 0.5 s and starts a recovery when the runner
/// died), and the pause before the next look (review round 3, finding 11).
const RESULT_LOOK: Duration = Duration::from_secs(600);
const RECONCILE_PAUSE: Duration = Duration::from_secs(30);

/// Starts the install of exactly `m` (its build and SHA-256; review phase 3, finding 6) through the
/// service, which quits this app before msiexec runs. Takes the caller's `reservation` and keeps
/// it until the run's result is known (review round 2, findings 8 and 9): a started run owns the
/// updater whatever a feed check writes; Nothing or a definite error releases it at once. A lost
/// answer to the install request is not an error: that run may exist, so it is watched under the
/// same reservation like a started one (review round 3, finding 11).
pub fn install(m: &WindowsManifest, reopen: bool, reservation: Reservation) -> Result<(), String> {
    let b = backend();
    set(UiState::Updating(m.offered()));
    match b.apply(m, reopen) {
        Ok(Applied::Started(run_id)) => {
            crate::log(&format!("update run {run_id} started"));
            // Normally the runner quits this app. If it is still here, the run's result decides.
            std::thread::spawn(move || watch_run(b, run_id, reservation));
            Ok(())
        }
        Ok(Applied::Uncertain { run_id, error }) => {
            crate::log(&format!(
                "update run {run_id}: the answer to the install request was lost ({error}); watching the run"
            ));
            std::thread::spawn(move || watch_run(b, run_id, reservation));
            Ok(())
        }
        Ok(Applied::Nothing(explain)) => {
            set(UiState::Idle);
            drop(reservation);
            Err(explain)
        }
        Err(e) => {
            set(UiState::Error(e.clone()));
            drop(reservation);
            Err(e)
        }
    }
}

/// Holds `reservation` until the run is resolved: its result, or — when a look ends without one —
/// a service that **answered** that it has no transaction running or pending. Unreadable settings,
/// an unreachable service and a busy one keep the updater reserved, however long that takes; the
/// run is looked up again (review round 3, finding 11; the round-2 limit of 20 looks is gone).
fn watch_run(b: Arc<dyn Backend>, run_id: String, reservation: Reservation) {
    let _held = reservation;
    loop {
        let e = match b.wait(&run_id) {
            Ok((result, message)) => {
                set(if result == "installed" {
                    UiState::Idle
                } else {
                    UiState::Error(format!("{result}: {message}"))
                });
                return;
            }
            Err(e) => e,
        };
        match b.service().activity() {
            Activity::Idle => {
                set(UiState::Error(format!(
                    "the result of update run {run_id} is unknown ({e})"
                )));
                return;
            }
            Activity::Active => crate::log(&format!(
                "update run {run_id}: no result yet ({e}); the service still has a transaction"
            )),
            Activity::Unknown(why) => crate::log(&format!(
                "update run {run_id}: no result yet ({e}); the service cannot be asked ({why}), so the updater stays reserved"
            )),
        }
        b.pause(RECONCILE_PAUSE);
    }
}

/// App start: recover an interrupted update if nobody holds the lock (Mac
/// `recoverOnLaunchIfNeeded`), then the scheduled checks.
pub fn start(app: AppHandle) {
    let _ = MONITOR.app.set(app);
    let _ = std::thread::Builder::new()
        .name("thermo-updates".into())
        .spawn(|| {
            if let Ok(s) = settings() {
                if let Ok(st) = client::status(&s) {
                    if st.pending && !st.busy {
                        crate::log("update: an interrupted update is pending; asking the service to recover it");
                        let _ = client::recover(&s);
                    }
                }
            }
            std::thread::sleep(FIRST_CHECK);
            loop {
                periodic();
                std::thread::sleep(INTERVAL);
            }
        });
}

fn periodic() {
    let b = backend();
    if !b.feed_configured() || busy() {
        return;
    }
    // Held through the check and, when it installs, until the run's result.
    let Some(reservation) = reserve("scheduled check") else {
        return;
    };
    if let Ok((c, Some(offered))) = check() {
        if b.auto_install() {
            crate::log(&format!("gui: unattended install of {offered} (automatic)"));
            let reopen = MONITOR.app.get().is_some_and(window_open);
            let _ = install(&c.manifest, reopen, reservation);
        }
    }
}

#[cfg(windows)]
fn message_box(text: &str, yes_no: bool) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDYES, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_SETFOREGROUND,
        MB_TOPMOST, MB_YESNO,
    };
    let w = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (text, caption) = (w(text), w("Thermo"));
    let flags = if yes_no {
        MB_YESNO | MB_ICONQUESTION
    } else {
        MB_OK | MB_ICONINFORMATION
    } | MB_TOPMOST
        | MB_SETFOREGROUND;
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), flags) == IDYES }
}

#[cfg(not(windows))]
fn message_box(text: &str, _yes_no: bool) -> bool {
    crate::log(&format!("update: {text}"));
    false
}

/// This PC's line of the update center: the feed check (Mac `startCenterCheck`), the manifest that
/// This PC's line of the update center: the feed check (Mac `startCenterCheck`), the manifest that
/// would be installed and "0.17.2 (build 121)" as offered. Reserves the updater for the check,
/// waiting at most `wait` for another operation, and never checks during an install (review round
/// 2, finding 8).
pub fn center_check(
    wait: Duration,
) -> (
    thermo_core::update_plan::LocalCheck,
    Option<WindowsManifest>,
    Option<String>,
) {
    use thermo_core::update_plan::LocalCheck;
    let b = backend();
    if !b.feed_configured() {
        return (LocalCheck::Unconfigured, None, None);
    }
    let until = Instant::now() + wait;
    let _reservation = loop {
        if matches!(state(), UiState::Updating(_)) {
            return (
                LocalCheck::Failed("an install is already running".into()),
                None,
                None,
            );
        }
        if let Some(r) = reserve("update center check") {
            break r;
        }
        if Instant::now() >= until {
            return (
                LocalCheck::Failed("another update operation is still running".into()),
                None,
                None,
            );
        }
        b.pause(Duration::from_millis(250));
    };
    match check() {
        Err(e) => (LocalCheck::Failed(e), None, None),
        Ok((c, _)) => {
            let m = c.manifest;
            let offered = Some(m.offered());
            let feed_build = m.build;
            let check = match c.status.as_str() {
                "available" => LocalCheck::Available { feed_build },
                "up-to-date" => LocalCheck::UpToDate { feed_build },
                _ => LocalCheck::Refused {
                    feed_build,
                    reason: c.explain.clone(),
                },
            };
            (check, Some(m), offered)
        }
    }
}

/// The update center on another host asks: answer what this PC does, then do it — through the same
/// monitored install as every other path, so a failure is reported and releases the updater
/// (review round 2, finding 9).
pub fn remote() -> UpdateReply {
    let b = backend();
    let me = || InstalledVersion {
        version: thermo_version::VERSION.into(),
        build: thermo_version::BUILD,
    };
    // Atomically: an update-center round, a check or an install in progress answers busy.
    let Some(reservation) = reserve("remote request") else {
        let v = b.service().installed.unwrap_or_else(me);
        return UpdateReply::new(
            UpdateState::Busy,
            Some(v.version),
            Some(v.build),
            None,
            None,
        );
    };
    let st = b.service();
    if !st.settings {
        return UpdateReply::new(UpdateState::Unconfigured, None, None, None, None);
    }
    let v = st.installed.clone().unwrap_or_else(me);
    let reply = |state, offered: Option<String>, message: Option<String>| {
        UpdateReply::new(
            state,
            Some(v.version.clone()),
            Some(v.build),
            offered,
            message,
        )
    };
    if !st.remote_allowed {
        return reply(UpdateState::Disabled, None, None);
    }
    if let Some(e) = st.error {
        return reply(UpdateState::Failed, None, Some(e));
    }
    if !st.configured {
        return reply(UpdateState::Unconfigured, None, None);
    }
    if st.busy || matches!(state(), UiState::Checking | UiState::Updating(_)) {
        return reply(UpdateState::Busy, None, None);
    }
    match check() {
        Err(e) => reply(UpdateState::Failed, None, Some(e)),
        Ok((c, Some(offered))) => {
            crate::log(&format!(
                "gui: unattended install of {offered} (asked by another host)"
            ));
            let reopen = MONITOR.app.get().is_some_and(window_open);
            let m = c.manifest;
            std::thread::spawn(move || {
                if let Err(e) = install(&m, reopen, reservation) {
                    crate::log(&format!("remote update not installed: {e}"));
                }
            });
            reply(UpdateState::Started, Some(offered), None)
        }
        Ok((c, None)) if c.status == "up-to-date" => reply(UpdateState::UpToDate, None, None),
        Ok((c, None)) => reply(UpdateState::Refused, None, Some(c.explain)),
    }
}

/// The runner says: quit now, the installation is replaced. Leave the reopen mark if the main
/// window is open (Mac 0.8.1), then exit; the runner restarts this app afterwards.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn quit_for_update(run_id: &str) {
    let Some(app) = MONITOR.app.get() else {
        std::process::exit(0);
    };
    crate::log(&format!(
        "update {run_id}: the service asks Thermo to quit for the install"
    ));
    if window_open(app) {
        if let Ok(s) = settings() {
            client::write_reopen(&s, run_id, 0);
        }
    }
    app.exit(0);
}

/// Started by the runner after an update (`--after-update <run>`): reopen the main window if it
/// was open, and report the outcome once it is known.
pub fn after_update(app: &AppHandle, run_id: &str) {
    let Ok(s) = settings() else { return };
    let reopen = client::take_reopen(&s).is_some_and(|v| v["runId"].as_str() == Some(run_id));
    crate::log(&format!(
        "started after update {run_id} (reopen window: {reopen})"
    ));
    if reopen {
        crate::ui::open_main(app);
    }
    let run = run_id.to_string();
    std::thread::spawn(move || {
        let Ok(r) = client::wait(&s, &run, Duration::from_secs(600)) else {
            return;
        };
        let now = format!(
            "{} (build {})",
            thermo_version::VERSION,
            thermo_version::BUILD
        );
        let msg = if r.result == "installed" {
            t(
                &format!("Thermo aktualizováno na {now}"),
                &format!("Thermo updated to {now}"),
            )
        } else {
            t(
                &format!(
                    "Aktualizace se nedokončila ({}); Thermo běží ve verzi {now}",
                    r.message
                ),
                &format!(
                    "The update did not finish ({}); Thermo runs {now}",
                    r.message
                ),
            )
        };
        crate::log(&format!("update {run}: {}", r.result));
        if reopen {
            message_box(&msg, false);
        }
    });
}

#[tauri::command]
pub fn update_state() -> Value {
    value()
}

/// Settings → Updates → "Check for Updates…": opens the update center in the main window.
#[tauri::command]
pub async fn update_check(app: AppHandle) -> Value {
    crate::center::open(&app);
    value()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::sync::Arc;
    use std::time::Instant;

    use super::SERIAL;

    #[derive(Default)]
    struct Fake {
        services: Mutex<VecDeque<ServiceState>>,
        check: Mutex<Option<Result<FeedCheck, String>>>,
        checks: AtomicUsize,
        applies: Mutex<VecDeque<Result<Applied, String>>>,
        apply_gate: Mutex<Option<Receiver<()>>>,
        waits: Mutex<VecDeque<Result<(String, String), String>>>,
        wait_gate: Mutex<Option<Receiver<()>>>,
        wait_calls: AtomicUsize,
        wait_ids: Mutex<Vec<String>>,
        pauses: AtomicUsize,
    }

    fn gate(g: &Mutex<Option<Receiver<()>>>) {
        let rx = g.lock().unwrap().take();
        if let Some(rx) = rx {
            let _ = rx.recv();
        }
    }

    impl Backend for Fake {
        fn feed_configured(&self) -> bool {
            true
        }
        fn auto_install(&self) -> bool {
            true
        }
        fn service(&self) -> ServiceState {
            let mut q = self.services.lock().unwrap();
            if q.len() > 1 {
                q.pop_front().unwrap()
            } else {
                q.front().cloned().unwrap_or_else(ok_service)
            }
        }
        fn check(&self) -> Result<FeedCheck, String> {
            self.checks.fetch_add(1, Ordering::SeqCst);
            self.check
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_else(|| Ok(available(121)))
        }
        fn apply(&self, _: &WindowsManifest, _: bool) -> Result<Applied, String> {
            gate(&self.apply_gate);
            self.applies
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Ok(Applied::Started("run1".into())))
        }
        fn wait(&self, run_id: &str) -> Result<(String, String), String> {
            self.wait_calls.fetch_add(1, Ordering::SeqCst);
            self.wait_ids.lock().unwrap().push(run_id.into());
            gate(&self.wait_gate);
            self.waits
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Ok(("installed".into(), String::new())))
        }
        fn pause(&self, _: Duration) {
            self.pauses.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn ok_service() -> ServiceState {
        ServiceState {
            settings: true,
            remote_allowed: true,
            answered: true,
            error: None,
            configured: true,
            busy: false,
            installed: Some(thermo_wire::updates::InstalledVersion {
                version: "0.17.1".into(),
                build: 120,
            }),
        }
    }

    fn manifest(build: i64) -> WindowsManifest {
        serde_json::from_value(serde_json::json!({
            "schema": 2, "product": "cz.sgdovin.Thermo.windows", "platform": "windows-x64",
            "channel": "stable", "version": "0.18.0", "build": build, "minimumOS": "10.0.19041",
            "url": format!("releases/{build}/Thermo.msi"), "sha256": "ab".repeat(32), "size": 1,
            "keys": [], "source": {"revision": "0".repeat(40), "dirty": false},
            "notes": "", "publishedAt": "2026-11-13T00:00:00Z"
        }))
        .unwrap()
    }
    fn available(build: i64) -> FeedCheck {
        FeedCheck {
            status: "available".into(),
            explain: String::new(),
            manifest: manifest(build),
        }
    }

    /// A clean monitor with `fake` as the updater.
    fn setup(fake: Fake) -> Arc<Fake> {
        let fake = Arc::new(fake);
        *MONITOR.state.lock().unwrap() = UiState::Idle;
        *OPERATION.lock().unwrap() = None;
        let backend: Arc<dyn Backend> = fake.clone();
        set_backend(Some(backend));
        fake
    }
    fn teardown() {
        set_backend(None);
        *MONITOR.state.lock().unwrap() = UiState::Idle;
        *OPERATION.lock().unwrap() = None;
    }
    fn eventually(what: &str, cond: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(5);
        while !cond() {
            assert!(Instant::now() < until, "timed out waiting for: {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    fn gated() -> (Sender<()>, Receiver<()>) {
        channel()
    }

    /// Review round 1, finding 5: while the update center's round holds the updater (remote hosts
    /// first, this PC last), neither the scheduled check nor an inbound "update" request may start
    /// this PC's install; once the round is done they may again.
    #[test]
    fn a_center_round_reserves_the_updater() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        setup(Fake::default());
        let round = reserve("update center").expect("the updater is free");
        assert!(busy());
        assert!(
            reserve("scheduled").is_none(),
            "no scheduled install during a round"
        );
        assert_eq!(
            remote().known(),
            Some(UpdateState::Busy),
            "inbound request: busy"
        );
        drop(round);
        let scheduled = reserve("scheduled").expect("free again after the round");
        assert!(
            reserve("update center").is_none(),
            "and the other way round"
        );
        drop(scheduled);
        assert!(!busy());
        teardown();
    }

    /// Review round 2, finding 8: a feed check that does not own the updater (an older center
    /// check, or any other) never clears an active install, and the install's owner keeps the
    /// updater from apply until the run's result — a center round and an inbound request stay busy.
    #[test]
    fn a_feed_check_never_clears_an_active_install() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let (apply_go, apply_rx) = gated();
        let (wait_go, wait_rx) = gated();
        let fake = Fake::default();
        *fake.apply_gate.lock().unwrap() = Some(apply_rx);
        *fake.wait_gate.lock().unwrap() = Some(wait_rx);
        let fake = setup(fake);
        let r = reserve("scheduled check").unwrap();
        let installer = std::thread::spawn(move || install(&manifest(121), false, r));
        eventually("the install started", || {
            matches!(state(), UiState::Updating(_))
        });
        // The unreserved feed check finishes while apply is held: Updating stays.
        assert!(check().is_ok());
        assert!(matches!(state(), UiState::Updating(_)), "{:?}", state());
        assert!(reserve("update center").is_none());
        assert_eq!(remote().known(), Some(UpdateState::Busy));
        apply_go.send(()).unwrap();
        assert!(installer.join().unwrap().is_ok(), "apply: Started");
        // Started, result not known yet: still owned, still busy.
        eventually("waiting for the run", || {
            fake.wait_calls.load(Ordering::SeqCst) == 1
        });
        assert!(check().is_ok());
        assert!(matches!(state(), UiState::Updating(_)), "{:?}", state());
        assert!(reserve("update center").is_none());
        assert_eq!(remote().known(), Some(UpdateState::Busy));
        wait_go.send(()).unwrap();
        eventually("released after the result", || reserve("probe").is_some());
        assert_eq!(state(), UiState::Idle);
        teardown();
    }

    /// Review round 2, finding 8: the center's own feed check reserves the updater, waits for
    /// another operation at most `wait`, and then says so instead of checking anyway.
    #[test]
    fn the_center_check_reserves_and_gives_up_after_its_wait() {
        use thermo_core::update_plan::LocalCheck;
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let fake = setup(Fake::default());
        let other = reserve("scheduled check").unwrap();
        let (check, m, _) = center_check(Duration::from_millis(100));
        assert!(matches!(check, LocalCheck::Failed(_)), "{check:?}");
        assert!(m.is_none());
        assert_eq!(fake.checks.load(Ordering::SeqCst), 0, "no unreserved check");
        drop(other);
        let (check, m, _) = center_check(Duration::from_millis(100));
        assert_eq!(check, LocalCheck::Available { feed_build: 121 });
        assert!(m.is_some());
        assert!(!busy(), "released after the check");
        // During an install it does not check at all.
        *MONITOR.state.lock().unwrap() = UiState::Updating("x".into());
        let (check, _, _) = center_check(Duration::from_millis(100));
        assert!(matches!(check, LocalCheck::Failed(_)), "{check:?}");
        assert_eq!(fake.checks.load(Ordering::SeqCst), 1);
        teardown();
    }

    /// Review round 2, finding 9: an inbound update whose install fails, or finds nothing to
    /// install, ends with a terminal state and releases the updater (a retry or a center round may
    /// start); it never leaves "busy" latched.
    #[test]
    fn a_failed_inbound_update_releases_the_updater() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        for (applied, want) in [
            (
                Err("download failed".to_string()),
                UiState::Error("download failed".into()),
            ),
            (
                Ok(Applied::Nothing("the feed changed".into())),
                UiState::Idle,
            ),
            (
                Ok(Applied::Started("r2".into())),
                UiState::Error("rolled_back: health check failed".into()),
            ),
        ] {
            let fake = Fake::default();
            fake.applies.lock().unwrap().push_back(applied);
            fake.waits
                .lock()
                .unwrap()
                .push_back(Ok(("rolled_back".into(), "health check failed".into())));
            setup(fake);
            let reply = remote();
            assert_eq!(reply.known(), Some(UpdateState::Started), "{reply:?}");
            assert_eq!(reply.offered.as_deref(), Some("0.18.0 (build 121)"));
            eventually("released", || reserve("update center").is_some());
            assert_eq!(state(), want);
            assert!(!matches!(state(), UiState::Updating(_)));
            *OPERATION.lock().unwrap() = None;
        }
        teardown();
    }

    /// Review round 2, finding 9: when the wait for a started run fails, the service decides —
    /// while it still has a transaction the updater stays owned and the run is looked up again;
    /// once it answers that it has none the state turns terminal and the updater is released.
    #[test]
    fn a_lost_run_is_reconciled_with_the_service() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let fake = Fake::default();
        {
            let mut w = fake.waits.lock().unwrap();
            for _ in 0..3 {
                w.push_back(Err("the pipe broke".into()));
            }
        }
        {
            let mut q = fake.services.lock().unwrap();
            q.push_back(ok_service()); // the inbound request's own look
            for busy in [true, true, false] {
                let mut st = ok_service();
                st.busy = busy;
                q.push_back(st);
            }
        }
        let fake = setup(fake);
        assert_eq!(remote().known(), Some(UpdateState::Started));
        eventually("released", || reserve("update center").is_some());
        assert_eq!(fake.wait_calls.load(Ordering::SeqCst), 3);
        assert_eq!(fake.pauses.load(Ordering::SeqCst), 2);
        assert!(
            matches!(state(), UiState::Error(ref e) if e.contains("pipe broke")),
            "{:?}",
            state()
        );
        teardown();
    }

    /// Review round 3, finding 11 (completes round-1 finding 5): the install request was sent but
    /// its answer was lost — the runner may exist. The run keeps the updater (a remote-only center
    /// round cannot reserve it) and is watched under the id the client generated, until it resolves.
    #[test]
    fn a_lost_install_answer_keeps_the_updater_until_the_run_resolves() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let (wait_go, wait_rx) = gated();
        let fake = Fake::default();
        fake.applies
            .lock()
            .unwrap()
            .push_back(Ok(Applied::Uncertain {
                run_id: "r9".into(),
                error: "collector service connection: the pipe broke".into(),
            }));
        // The runner is held before it quits the app.
        *fake.wait_gate.lock().unwrap() = Some(wait_rx);
        let fake = setup(fake);
        let r = reserve("update center").unwrap();
        assert!(install(&manifest(121), true, r).is_ok());
        eventually("watching the run", || {
            fake.wait_calls.load(Ordering::SeqCst) == 1
        });
        assert_eq!(*fake.wait_ids.lock().unwrap(), vec!["r9".to_string()]);
        assert!(
            reserve("remote-only center").is_none(),
            "a remote-only round started while the run may be active"
        );
        assert_eq!(remote().known(), Some(UpdateState::Busy));
        assert!(matches!(state(), UiState::Updating(_)), "{:?}", state());
        wait_go.send(()).unwrap();
        eventually("released after the result", || reserve("retry").is_some());
        assert_eq!(state(), UiState::Idle);
        teardown();
    }

    /// Review round 3, finding 11: after a failed wait only a service that answered "no transaction
    /// running or pending" frees the updater — unreadable settings, an unreachable service and a
    /// busy service (also beyond any number of looks) keep it; the later idle answer frees it.
    #[test]
    fn only_a_verified_idle_service_frees_a_lost_run() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let fake = Fake::default();
        let busy_looks = 25;
        {
            let mut q = fake.services.lock().unwrap();
            q.push_back(ServiceState::default()); // the settings cannot be read
            q.push_back(ServiceState {
                settings: true,
                error: Some("collector service connection: no pipe".into()),
                ..Default::default()
            });
            for _ in 0..busy_looks {
                let mut st = ok_service();
                st.busy = true;
                q.push_back(st);
            }
            q.push_back(ok_service()); // answered: nothing running or pending
        }
        {
            let mut w = fake.waits.lock().unwrap();
            for _ in 0..busy_looks + 3 {
                w.push_back(Err("no result yet".into()));
            }
        }
        let fake = setup(fake);
        let r = reserve("scheduled check").unwrap();
        assert!(install(&manifest(121), false, r).is_ok());
        eventually("released", || reserve("retry").is_some());
        assert_eq!(
            fake.wait_calls.load(Ordering::SeqCst),
            busy_looks + 3,
            "released before the service answered idle"
        );
        assert!(
            matches!(state(), UiState::Error(ref e) if e.contains("unknown")),
            "{:?}",
            state()
        );
        teardown();
    }

    /// Review round 3, finding 11: the service's answers, read as evidence.
    #[test]
    fn what_a_status_answer_proves() {
        assert_eq!(ok_service().activity(), Activity::Idle);
        let mut busy = ok_service();
        busy.busy = true;
        assert_eq!(busy.activity(), Activity::Active);
        assert!(matches!(
            ServiceState::default().activity(),
            Activity::Unknown(_)
        ));
        let mut down = ok_service();
        down.answered = false;
        down.error = Some("no pipe".into());
        assert!(matches!(down.activity(), Activity::Unknown(_)));
        let mut unasked = ok_service();
        unasked.answered = false;
        assert!(matches!(unasked.activity(), Activity::Unknown(_)));
    }
}
