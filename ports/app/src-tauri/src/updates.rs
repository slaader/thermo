//! The app's update control (the Mac's `UpdateMonitor`, Docs/UPDATES.md "Windows: app"):
//!
//! * the tray menu item **Zkontrolovat aktualizace… / Aktualizovat na …** and Settings → Updates
//!   check the feed now; a newer build is installed only after a Yes in a confirmation box;
//! * the scheduled check (2 minutes after start, then every 4 hours) installs a newer build without
//!   asking when "Install new versions automatically" (`autoUpdate`, off by default) is on; a build
//!   that failed its health check is quarantined by the service and never comes back, so this
//!   cannot loop;
//! * "Update All Macs" from another host (`update` request, `remoteUpdates`, on by default) runs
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

fn busy() -> bool {
    matches!(state(), UiState::Checking | UiState::Updating(_))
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
fn install(m: &thermo_wire::updates_windows::WindowsManifest, reopen: bool) -> Result<(), String> {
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

/// Tray menu item (and Settings → "Check now"): check, ask, install (Mac `userAction`).
pub fn user_action() {
    if busy() {
        return;
    }
    std::thread::spawn(|| match check() {
        Err(e) => {
            message_box(
                &t(
                    &format!("Kontrola aktualizací selhala: {e}"),
                    &format!("Update check failed: {e}"),
                ),
                false,
            );
        }
        Ok((c, Some(offered))) => {
            let installed = format!(
                "{} (build {})",
                c.info.installed.version, c.info.installed.build
            );
            let q = t(
                &format!("Je k dispozici nová verze {offered}.\nNainstalováno: {installed}.\n\n{}\n\nAktualizovat teď? Thermo se restartuje.", c.info.manifest.notes),
                &format!("A new version {offered} is available.\nInstalled: {installed}.\n\n{}\n\nUpdate now? Thermo restarts.", c.info.manifest.notes),
            );
            if message_box(&q, true) {
                if let Err(e) = install(&c.info.manifest, true) {
                    message_box(
                        &t(
                            &format!("Aktualizace nebyla nainstalována: {e}"),
                            &format!("Update not installed: {e}"),
                        ),
                        false,
                    );
                }
            }
        }
        Ok((c, None)) if c.info.status == "up-to-date" => {
            message_box(
                &t(
                    &format!(
                        "Thermo je aktuální — {} (build {})",
                        c.info.installed.version, c.info.installed.build
                    ),
                    &format!(
                        "Thermo is up to date — {} (build {})",
                        c.info.installed.version, c.info.installed.build
                    ),
                ),
                false,
            );
        }
        Ok((c, None)) => {
            message_box(&c.info.explain, false);
        }
    });
}

/// "Update All Macs" from another host: answer what this PC does, then do it.
pub fn remote() -> UpdateReply {
    let Ok(s) = settings() else {
        return UpdateReply::new(UpdateState::Unconfigured, None, None, None, None);
    };
    if busy() {
        let st = client::status(&s).ok().and_then(|x| x.installed);
        return UpdateReply::new(
            UpdateState::Busy,
            st.as_ref().map(|v| v.version.clone()),
            st.map(|v| v.build),
            None,
            None,
        );
    }
    let me = thermo_wire::updates::InstalledVersion {
        version: thermo_version::VERSION.into(),
        build: thermo_version::BUILD,
    };
    let (reply, job) = client::remote_update(&s, Some(me));
    if let (Some(job), Some(offered)) = (job, reply.offered.clone()) {
        set(UiState::Updating(offered));
        std::thread::spawn(job);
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

/// Settings → Updates → "Check now" (asks before installing, like the tray item).
#[tauri::command]
pub fn update_check() -> Value {
    user_action();
    value()
}
