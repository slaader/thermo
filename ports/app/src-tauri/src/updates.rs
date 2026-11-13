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

/// One update operation of **this app** at a time (review round 1, finding 5; simplified in round 4):
/// an update-center round, the scheduled check with its automatic install, an inbound "update"
/// request and the center's own feed check each take this guard atomically — a round from its start
/// until it handed this PC's install to the service (or ended), the others until their check or
/// `apply` call returned. It lives in this process only and is never held after its owner returned.
/// Whether an update is running or pending on this PC is never derived from it: that is the
/// service's answer (its lock, a runner on its way to it, its journal), asked by [`begin_round`]
/// and by every `apply`.
static OPERATION: Mutex<Option<&'static str>> = Mutex::new(None);

/// This app's update guard, held by one owner until dropped.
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

/// Takes the guard for `owner`; None while another operation of this app holds it.
pub fn reserve(owner: &'static str) -> Option<Reservation> {
    let mut o = OPERATION.lock().ok()?;
    if o.is_some() {
        return None;
    }
    *o = Some(owner);
    Some(Reservation(owner))
}

/// An operation of this app is in progress (a round, a check, an apply call).
#[cfg(test)]
fn busy() -> bool {
    OPERATION.lock().map(|o| o.is_some()).unwrap_or(true)
}

/// Why an update-center round does not start (review round 4).
#[derive(Debug, Clone, PartialEq)]
pub enum Refusal {
    /// Another operation of this app (a check, an install's apply call, a round) is in progress.
    InProgress,
    /// The service answered that an update, rollback or recovery is running or pending here.
    ServiceBusy,
    /// The service could not be asked, so a running update cannot be ruled out.
    ServiceUnknown(String),
}

impl Refusal {
    pub fn text(&self, en: bool) -> String {
        match (self, en) {
            (Refusal::InProgress, true) => {
                "An update operation is already running in Thermo on this PC; try again once it has finished.".into()
            }
            (Refusal::InProgress, false) => {
                "Thermo na tomto PC už provádí aktualizaci; zkus to znovu, až doběhne.".into()
            }
            (Refusal::ServiceBusy, true) => {
                "An update, rollback or recovery is running or pending on this PC; try again once it has finished ('thermo update status' shows it and recovers an interrupted one).".into()
            }
            (Refusal::ServiceBusy, false) => {
                "Na tomto PC běží nebo čeká aktualizace, návrat nebo obnova; zkus to znovu, až doběhne ('thermo update status' ji ukáže a přerušenou obnoví).".into()
            }
            (Refusal::ServiceUnknown(why), true) => format!(
                "This PC's update service cannot be asked ({why}), so an update running here cannot be ruled out. Start the ThermoCollector service (Services) or repair Thermo; 'thermo update status' shows the state and, as administrator, recovers an interrupted update."
            ),
            (Refusal::ServiceUnknown(why), false) => format!(
                "Aktualizační službu tohoto PC nelze zeptat ({why}), takže nelze vyloučit, že tu aktualizace běží. Spusť službu ThermoCollector (Služby) nebo oprav instalaci Thermo; 'thermo update status' ukáže stav a pod správcem přerušenou aktualizaci obnoví."
            ),
        }
    }
}

/// A started update-center round: this app's guard, held until the round ends or handed this PC's
/// install to the service.
#[derive(Debug)]
pub struct Round {
    pub guard: Reservation,
    /// This PC's update service could not be asked; the round runs because this PC is not part of
    /// it (coordinator decision after review round 4).
    unanswered: bool,
}

impl Round {
    /// The one-line note the panel shows, if any.
    pub fn note(&self, en: bool) -> Option<String> {
        self.unanswered.then(|| {
            if en {
                "This PC's update service is not answering; this PC is not part of this round."
                    .into()
            } else {
                "Aktualizační služba tohoto PC neodpovídá; tento počítač se tohoto kola neúčastní."
                    .into()
            }
        })
    }
}

/// Starts an update-center round: takes this app's guard, then asks the service. A round that
/// includes this PC starts only on its answer "nothing running or pending" (or a build without a
/// local updater); in a fresh process the same — nothing is assumed (review round 4, findings
/// 11–13). A round **without** this PC also runs when the service cannot be asked: nothing is to be
/// installed here, and refusing would not make an install started elsewhere safer (coordinator
/// decision); it still does not start while the service answers that an update runs here.
pub fn begin_round(includes_this_pc: bool) -> Result<Round, Refusal> {
    let guard = reserve("update center").ok_or(Refusal::InProgress)?;
    match backend().service().activity() {
        Activity::Idle => Ok(Round {
            guard,
            unanswered: false,
        }),
        Activity::Active => Err(Refusal::ServiceBusy),
        Activity::Unknown(_) if !includes_this_pc => Ok(Round {
            guard,
            unanswered: true,
        }),
        Activity::Unknown(why) => Err(Refusal::ServiceUnknown(why)),
    }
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
    /// This build has no local updater (code 15: every non-Windows build), so nothing can run.
    pub absent: bool,
    /// The service could not be asked.
    pub error: Option<String>,
    /// A feed and trusted keys are configured.
    pub configured: bool,
    /// The service has a transaction running or pending, or a runner on its way to it.
    pub busy: bool,
    pub installed: Option<InstalledVersion>,
}

/// What a status answer proves about this PC's update activity (review rounds 3 and 4).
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
        if self.absent {
            return Activity::Idle;
        }
        if !self.settings {
            return Activity::Unknown(
                self.error
                    .clone()
                    .unwrap_or_else(|| "the updater settings cannot be used".into()),
            );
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
        let s = match settings() {
            Ok(s) => s,
            Err(e) => {
                return ServiceState {
                    error: Some(e),
                    ..Default::default()
                }
            }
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
            // 15 = no local updater (every non-Windows build; the Windows status never answers it).
            Err(e) if e.code == 15 => st.absent = true,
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
            Err(e) => Err(e.message),
        }
    }
    fn wait(&self, run_id: &str) -> Result<(String, String), String> {
        let s = settings()?;
        client::wait(&s, run_id, Duration::from_secs(1800))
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

/// Starts the install of exactly `m` (its build and SHA-256; review phase 3, finding 6) through the
/// service, which quits this app before msiexec runs. The caller holds this app's guard for the
/// duration of this call only. Once the service accepted the run it is the service's business (its
/// status answers busy); this app only shows the result ([`follow_run`]). A lost answer is an error
/// here and says that the run may have started; the service's status decides what may follow
/// (review round 4).
pub fn install(m: &WindowsManifest, reopen: bool) -> Result<(), String> {
    let b = backend();
    set(UiState::Updating(m.offered()));
    match b.apply(m, reopen) {
        Ok(Applied::Started(run_id)) => {
            crate::log(&format!("update run {run_id} started"));
            // Normally the runner quits this app; if it is still here, show the run's result.
            std::thread::spawn(move || follow_run(b, run_id));
            Ok(())
        }
        Ok(Applied::Nothing(explain)) => {
            set(UiState::Idle);
            Err(explain)
        }
        Err(e) => {
            set(UiState::Error(e.clone()));
            Err(e)
        }
    }
}

/// Shows a started run's result (display only: holds nothing, decides nothing).
fn follow_run(b: Arc<dyn Backend>, run_id: String) {
    set(match b.wait(&run_id) {
        Ok((result, _)) if result == "installed" => UiState::Idle,
        Ok((result, message)) => UiState::Error(format!("{result}: {message}")),
        Err(e) => UiState::Error(format!(
            "the result of update run {run_id} is not known yet ({e}); 'thermo update status' shows it"
        )),
    });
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
    if !b.feed_configured() {
        return;
    }
    // Held through the check and the apply call; the service refuses an install while it is busy.
    let Some(_guard) = reserve("scheduled check") else {
        return;
    };
    if let Ok((c, Some(offered))) = check() {
        if b.auto_install() {
            crate::log(&format!("gui: unattended install of {offered} (automatic)"));
            let reopen = MONITOR.app.get().is_some_and(window_open);
            let _ = install(&c.manifest, reopen);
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
/// would be installed and "0.17.2 (build 121)" as offered. Takes this app's guard for the check,
/// waiting at most `wait` for another operation (review round 2, finding 8).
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
/// install as every other path, holding this app's guard until the apply call returned (review
/// round 2, finding 9; round 4).
pub fn remote() -> UpdateReply {
    let b = backend();
    let me = || InstalledVersion {
        version: thermo_version::VERSION.into(),
        build: thermo_version::BUILD,
    };
    // Atomically: an update-center round, a check or an apply call of this app answers busy.
    let Some(guard) = reserve("remote request") else {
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
    // The service's answer: an update, rollback or recovery running or pending, or a runner on
    // its way.
    if st.busy {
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
                let _guard = guard;
                if let Err(e) = install(&m, reopen) {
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
            absent: false,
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

    /// Review round 1, finding 5: while the update center's round holds this app's guard (remote
    /// hosts first, this PC last), neither the scheduled check nor an inbound "update" request may
    /// start this PC's install; once the round is done they may again.
    #[test]
    fn a_center_round_reserves_the_updater() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let fake = setup(Fake::default());
        let round = begin_round(true).expect("the service answers idle");
        assert!(busy());
        periodic();
        assert_eq!(fake.checks.load(Ordering::SeqCst), 0, "no scheduled check");
        assert_eq!(
            remote().known(),
            Some(UpdateState::Busy),
            "inbound request: busy"
        );
        assert_eq!(begin_round(true).err(), Some(Refusal::InProgress));
        drop(round);
        let scheduled = reserve("scheduled").expect("free again after the round");
        assert_eq!(
            begin_round(true).err(),
            Some(Refusal::InProgress),
            "and the other way round"
        );
        drop(scheduled);
        assert!(!busy());
        teardown();
    }

    /// Review round 4 (findings 11, 12, 13; completes 5): whether an update runs on this PC is the
    /// service's answer, asked when a round starts — in a fresh process too, where the app knows
    /// nothing. Busy (lock, a started runner, also before it took the lock), pending, unreadable
    /// settings and an unreachable service refuse the round and leave nothing reserved; an answer
    /// "nothing running or pending" (or a build without a local updater) lets it start.
    #[test]
    fn a_round_starts_only_when_the_service_answers_idle() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut busy_now = ok_service();
        busy_now.busy = true;
        let down = ServiceState {
            settings: true,
            error: Some("collector service connection: no pipe".into()),
            ..Default::default()
        };
        let mut unasked = ok_service();
        unasked.answered = false;
        for (st, want) in [
            (busy_now, Refusal::ServiceBusy),
            (ServiceState::default(), Refusal::ServiceUnknown("x".into())),
            (down, Refusal::ServiceUnknown("x".into())),
            (unasked, Refusal::ServiceUnknown("x".into())),
        ] {
            let fake = Fake::default();
            fake.services.lock().unwrap().push_back(st.clone());
            setup(fake);
            let got = begin_round(true).err();
            assert_eq!(
                std::mem::discriminant(got.as_ref().unwrap()),
                std::mem::discriminant(&want),
                "{st:?}: {got:?}"
            );
            assert!(!busy(), "a refused round reserves nothing");
            assert!(!got.unwrap().text(true).is_empty());
        }
        for st in [
            ok_service(),
            ServiceState {
                settings: true,
                absent: true,
                ..Default::default()
            },
        ] {
            let fake = Fake::default();
            fake.services.lock().unwrap().push_back(st.clone());
            setup(fake);
            assert!(begin_round(true).is_ok(), "{st:?}");
        }
        teardown();
    }

    /// Review round 4: nothing in the app outlives its operation. An install holds the guard only
    /// until `apply` returned — started, a lost answer or an error — and the result is only shown;
    /// what follows is decided by the service each time, without restarting the app.
    #[test]
    fn nothing_in_the_app_outlives_its_operation() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let (wait_go, wait_rx) = gated();
        let fake = Fake::default();
        fake.applies
            .lock()
            .unwrap()
            .push_back(Ok(Applied::Started("r1".into())));
        fake.applies.lock().unwrap().push_back(Err(
            "collector service connection: broken pipe — the install request of run r2 was sent, so it may have started; see 'thermo update status'".into(),
        ));
        *fake.wait_gate.lock().unwrap() = Some(wait_rx);
        {
            let mut q = fake.services.lock().unwrap();
            let mut busy_now = ok_service();
            busy_now.busy = true;
            q.push_back(busy_now.clone());
            q.push_back(busy_now);
            q.push_back(ok_service());
        }
        let fake = setup(fake);
        // Started: the guard is free at once, the result is awaited only for the display.
        let g = reserve("scheduled check").unwrap();
        assert!(install(&manifest(121), false).is_ok());
        drop(g);
        assert!(!busy());
        assert!(matches!(state(), UiState::Updating(_)));
        eventually("following the run", || {
            fake.wait_calls.load(Ordering::SeqCst) == 1
        });
        // The run is the service's business: it says busy, so a round does not start.
        assert_eq!(begin_round(true).err(), Some(Refusal::ServiceBusy));
        wait_go.send(()).unwrap();
        eventually("the result is shown", || state() == UiState::Idle);
        // A lost answer: an error here, nothing held; the service still says busy.
        let g = reserve("scheduled check").unwrap();
        let e = install(&manifest(121), false).unwrap_err();
        drop(g);
        assert!(e.contains("may have started"), "{e}");
        assert!(matches!(state(), UiState::Error(_)));
        assert_eq!(begin_round(true).err(), Some(Refusal::ServiceBusy));
        // Later the service answers idle: the next round starts, no restart needed.
        assert!(begin_round(true).is_ok());
        teardown();
    }

    /// Review round 2, finding 8, as a display rule now: a feed check never overwrites "Updating"
    /// while this app's install is in its apply call, and that call holds the guard.
    #[test]
    fn a_feed_check_never_clears_an_active_install() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let (apply_go, apply_rx) = gated();
        let fake = Fake::default();
        *fake.apply_gate.lock().unwrap() = Some(apply_rx);
        setup(fake);
        let installer = std::thread::spawn(move || {
            let _g = reserve("scheduled check").unwrap();
            install(&manifest(121), false)
        });
        eventually("the install started", || {
            matches!(state(), UiState::Updating(_))
        });
        assert!(check().is_ok());
        assert!(matches!(state(), UiState::Updating(_)), "{:?}", state());
        assert_eq!(begin_round(true).err(), Some(Refusal::InProgress));
        assert_eq!(remote().known(), Some(UpdateState::Busy));
        apply_go.send(()).unwrap();
        assert!(installer.join().unwrap().is_ok(), "apply: Started");
        assert!(!busy(), "released when apply returned");
        teardown();
    }

    /// Review round 2, finding 8: the center's own feed check takes the guard, waits for another
    /// operation at most `wait`, and then says so instead of checking anyway.
    #[test]
    fn the_center_check_reserves_and_gives_up_after_its_wait() {
        use thermo_core::update_plan::LocalCheck;
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let fake = setup(Fake::default());
        let other = reserve("scheduled check").unwrap();
        let (check, m, _) = center_check(Duration::from_millis(100));
        assert!(matches!(check, LocalCheck::Failed(_)), "{check:?}");
        assert!(m.is_none());
        assert_eq!(fake.checks.load(Ordering::SeqCst), 0, "no unguarded check");
        drop(other);
        let (check, m, _) = center_check(Duration::from_millis(100));
        assert_eq!(check, LocalCheck::Available { feed_build: 121 });
        assert!(m.is_some());
        assert!(!busy(), "released after the check");
        teardown();
    }

    /// Review round 2, finding 9: an inbound update whose install fails, or finds nothing to
    /// install, shows a final state and leaves nothing held (a retry or a round may start).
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
            eventually("released", || !busy());
            eventually("final state", || state() == want);
        }
        teardown();
    }

    /// The service's answers, read as evidence (review rounds 3 and 4).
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
        let absent = ServiceState {
            settings: true,
            absent: true,
            ..Default::default()
        };
        assert_eq!(
            absent.activity(),
            Activity::Idle,
            "no local updater in this build"
        );
    }

    /// Coordinator decision after round 4: a round in which this PC is not ticked runs when this
    /// PC's update service cannot be asked — nothing is to be installed here — with a one-line note;
    /// a round that includes this PC still needs the service's answer "idle". A service that answers
    /// busy (an update of this PC is under way) refuses both.
    #[test]
    fn a_round_without_this_pc_runs_when_the_service_cannot_be_asked() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let down = ServiceState {
            settings: true,
            error: Some("collector service connection: no pipe".into()),
            ..Default::default()
        };
        let mut unasked = ok_service();
        unasked.answered = false;
        for st in [ServiceState::default(), down, unasked] {
            let fake = Fake::default();
            fake.services.lock().unwrap().push_back(st.clone());
            setup(fake);
            assert!(
                matches!(begin_round(true), Err(Refusal::ServiceUnknown(_))),
                "{st:?}: a round with this PC"
            );
            assert!(!busy());
            let round = begin_round(false).expect("a round without this PC runs");
            assert_eq!(
                round.note(true).as_deref(),
                Some(
                    "This PC's update service is not answering; this PC is not part of this round."
                )
            );
            assert!(round.note(false).is_some());
            assert!(busy(), "the round still holds this app's guard");
            assert_eq!(remote().known(), Some(UpdateState::Busy));
            drop(round);
            assert!(!busy());
        }
        setup(Fake::default());
        assert!(
            begin_round(false).unwrap().note(true).is_none(),
            "an idle service: no note"
        );
        let fake = Fake::default();
        let mut busy_now = ok_service();
        busy_now.busy = true;
        fake.services.lock().unwrap().push_back(busy_now);
        setup(fake);
        assert_eq!(begin_round(false).err(), Some(Refusal::ServiceBusy));
        assert_eq!(begin_round(true).err(), Some(Refusal::ServiceBusy));
        teardown();
    }
}
