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
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Manager};
use thermo_service::update::client::{self, ApplyOptions, ApplyOutcome, Settings};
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

fn set(s: UiState) {
    crate::log(&format!("gui: update control {s:?}"));
    if let Ok(mut st) = MONITOR.state.lock() {
        *st = s;
    }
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

/// Check now. Ok(Some(offered)) = a newer build is available.
fn check() -> Result<(client::Checked, Option<String>), String> {
    let s = settings()?;
    set(UiState::Checking);
    match client::check(&s, false) {
        Ok(c) => {
            let offered = (c.info.status == "available").then(|| c.info.manifest.offered());
            set(match &offered {
                Some(o) => UiState::Available(o.clone()),
                None => UiState::Idle,
            });
            Ok((c, offered))
        }
        Err(e) => {
            set(UiState::Error(e.message.clone()));
            Err(e.message)
        }
    }
}

/// Starts the install through the service. The service quits this app before msiexec runs.
/// `confirmed` = the build and SHA-256 that were shown: nothing else is installed (review phase 3,
/// finding 6).
pub fn install(
    m: &thermo_wire::updates_windows::WindowsManifest,
    reopen: bool,
) -> Result<(), String> {
    let s = settings()?;
    let offered = m.offered();
    set(UiState::Updating(offered.clone()));
    let o = ApplyOptions {
        open: reopen,
        expect: Some((m.build, m.sha256.clone())),
        ..Default::default()
    };
    match client::apply(&s, &o, &mut |l| crate::log(&format!("update: {l}"))) {
        Ok(ApplyOutcome::Started { run_id, .. }) => {
            crate::log(&format!("update run {run_id} started"));
            // Normally this app is quit by the runner. If it is still here after the run, show why.
            std::thread::spawn(move || {
                if let Ok(r) = client::wait(&s, &run_id, Duration::from_secs(1800)) {
                    if r.result != "installed" {
                        set(UiState::Error(format!("{}: {}", r.result, r.message)));
                    } else {
                        set(UiState::Idle);
                    }
                }
            });
            Ok(())
        }
        Ok(ApplyOutcome::Nothing(c)) => {
            set(UiState::Idle);
            Err(c.explain)
        }
        Err(e) => {
            set(UiState::Error(e.message.clone()));
            Err(e.message)
        }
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
    let Ok(s) = settings() else { return };
    if s.feed.is_none() || busy() {
        return;
    }
    // Held through the check and the install's start: an update-center round cannot interleave.
    let Some(_reservation) = reserve("scheduled check") else {
        return;
    };
    let auto = s.auto_install();
    if let Ok((c, Some(offered))) = check() {
        if auto {
            crate::log(&format!("gui: unattended install of {offered} (automatic)"));
            let reopen = MONITOR.app.get().is_some_and(window_open);
            let _ = install(&c.info.manifest, reopen);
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
/// would be installed and "0.17.2 (build 121)" as offered.
pub fn center_check() -> (
    thermo_core::update_plan::LocalCheck,
    Option<thermo_wire::updates_windows::WindowsManifest>,
    Option<String>,
) {
    use thermo_core::update_plan::LocalCheck;
    let Ok(s) = settings() else {
        return (LocalCheck::Unconfigured, None, None);
    };
    if s.feed.is_none() {
        return (LocalCheck::Unconfigured, None, None);
    }
    match check() {
        Err(e) => (LocalCheck::Failed(e), None, None),
        Ok((c, _)) => {
            let m = c.info.manifest;
            let offered = Some(m.offered());
            let feed_build = m.build;
            let check = match c.info.status.as_str() {
                "available" => LocalCheck::Available { feed_build },
                "up-to-date" => LocalCheck::UpToDate { feed_build },
                _ => LocalCheck::Refused {
                    feed_build,
                    reason: c.info.explain.clone(),
                },
            };
            (check, Some(m), offered)
        }
    }
}

/// The update center on another host asks: answer what this PC does, then do it.
pub fn remote() -> UpdateReply {
    let me = || thermo_wire::updates::InstalledVersion {
        version: thermo_version::VERSION.into(),
        build: thermo_version::BUILD,
    };
    let busy_reply = |s: Option<&Settings>| {
        let st = s
            .and_then(|s| client::status(s).ok())
            .and_then(|x| x.installed)
            .unwrap_or_else(me);
        UpdateReply::new(
            UpdateState::Busy,
            Some(st.version),
            Some(st.build),
            None,
            None,
        )
    };
    // Atomically: an update-center round or a scheduled install in progress answers busy.
    let Some(reservation) = reserve("remote request") else {
        return busy_reply(settings().ok().as_ref());
    };
    let Ok(s) = settings() else {
        return UpdateReply::new(UpdateState::Unconfigured, None, None, None, None);
    };
    if matches!(state(), UiState::Checking | UiState::Updating(_)) {
        return busy_reply(Some(&s));
    }
    let (reply, job) = client::remote_update(&s, Some(me()));
    if let (Some(job), Some(offered)) = (job, reply.offered.clone()) {
        set(UiState::Updating(offered));
        std::thread::spawn(move || {
            let _held = reservation;
            job();
        });
    }
    reply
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

    /// Review round 1, finding 5: while the update center's round holds the updater (remote hosts
    /// first, this PC last), neither the scheduled check nor an inbound "update" request may start
    /// this PC's install; once the round is done they may again.
    #[test]
    fn a_center_round_reserves_the_updater() {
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
    }
}
