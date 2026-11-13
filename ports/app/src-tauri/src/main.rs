//! Thermo for Windows (and later Linux): tray icons, flyout, main window, settings, sharing.
//! Port of the Mac GUI (`Sources/ThermoApp`); see Docs/PORTS.md and Reports/ports/phase2a-integration.md.
//!
//! Command line (also forwarded to the running instance by the single-instance plugin):
//!   --background          start in the tray only (the login item uses this)
//!   --show main|settings|flyout
//!   --close-all           destroy every window (the process stays in the tray)
//!   --quit
//!   --simulate            use the built-in simulator instead of the collector (UI work, screenshots)
//!   --show update-center  the main window with the update center open
//!
//! Elevated helper (started by the app itself through UAC, never by hand; exits before Tauri):
//!   --process-action <quit|forceQuit|suspend|resume> --pid <n> --birth <µs>   (process.rs)
//!
//! Test isolation: THERMO_CONFIG_ROOT=<absolute dir> puts settings.json, thermo.log, Sharing\ and
//! History\ under that directory (the `thermo` CLI honours the same variable), so a development
//! build can run next to an installed Thermo without touching its files.
//!
//! Headless verification (first instance only; a desktop is not needed):
//!   --sharing on|off                       turn sharing on or off at start
//!   --host-login <address> --username <u> --accept-pin <pin>
//!                                          sign in to another Thermo (password = first line of stdin),
//!                                          save it as a host, exactly as Settings → Hosts does
//!   --host-live <id|name|address> [--seconds N] [--then-remove]
//!                                          stream that host live (250 ms) for N s (default 15) and write
//!                                          host-test.json next to the settings; optionally remove it then
//!   --exit-after <seconds>                 quit by itself
//!
//! Offline tools (run and exit, no tray; output also to `--out <file>`):
//!   --account-add <user>   (password = first line of stdin)   --account-remove <user>   --sharing-info

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adapter;
mod center;
mod icons;
mod local;
mod login_item;
mod platform;
mod process;
mod remote;
mod settings;
mod sharing;
mod sim;
mod source;
mod tray;
mod ui;
mod updates;

use adapter::{HostModel, View};
use local::Control;
use remote::Remotes;
use serde_json::{json, Value};
use settings::Settings;
use sharing::Sharing;
use source::{DataSource, Selection};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WebviewWindow};
use thermo_core::private_files::PrivateDir;
use thermo_wire::OwnerIdentity;

/// Appends a line to `thermo.log` next to the settings (kept under 256 KB). The release build has
/// no console, and a tray app that silently stops sampling is otherwise invisible.
pub fn log(line: &str) {
    let Some(path) = LOG_PATH.get() else { return };
    use std::io::Write;
    if std::fs::metadata(path)
        .map(|m| m.len() > 256 * 1024)
        .unwrap_or(false)
    {
        let _ = std::fs::rename(path, path.with_extension("log.old"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        let _ = writeln!(f, "{t:.3} {line}");
    }
}
static LOG_PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// The local host's data: the model fed by the collector, and its demand/rate control.
pub struct LocalHost {
    pub model: Arc<Mutex<HostModel>>,
    pub control: Arc<Control>,
}

/// `--host-live`: a headless live-stream test of a remote host.
struct HostTest {
    host: String,
    until: Instant,
    started: Instant,
    remove: bool,
    first_count: Option<u64>,
}

pub struct AppState {
    pub settings: Mutex<Settings>,
    settings_path: PathBuf,
    /// `--simulate` (and every non-Windows build): the phase-1 simulator.
    sim: Option<Mutex<Box<dyn DataSource>>>,
    local: Option<LocalHost>,
    sharing: Option<Arc<Sharing>>,
    remotes: Arc<Remotes>,
    rt: tokio::runtime::Runtime,
    /// The selected process / core of the host shown in the main window.
    selection: Mutex<Option<Selection>>,
    selected_core: Mutex<Option<i64>>,
    latest: Mutex<Option<Value>>,
    /// The tray handles: locked **only on the main thread** (Tauri tray calls from any other thread
    /// wait for the main thread, so holding this there could deadlock against a main-thread user).
    tray: Mutex<Option<tray::Tray>>,
    /// Sampler-side renderer + coalescing mailbox for the main thread (never held across a Tauri call).
    tray_shared: tray::TrayShared,
    tray_icons: usize,
    pub flyout_hidden_at: Mutex<Option<Instant>>,
    loop_ms: Mutex<(f64, u64)>,
    /// Snapshot stream per window. A Channel delivers payloads over 8 KB through the IPC protocol;
    /// `emit` would run every ~60 KB snapshot as an eval'd script that V8 compiles and keeps.
    subscribers: Mutex<Vec<(String, Channel<String>)>>,
    host_test: Mutex<Option<HostTest>>,
    visible: AtomicBool,
    /// `Sharing\instance.lock`, held for the app's lifetime (Mac and CLI rule: pairing changes from
    /// the CLI refuse while the app runs).
    _instance: Option<std::fs::File>,
}

impl AppState {
    fn selected_host(&self) -> String {
        self.settings
            .lock()
            .map(|s| s.selected_host.clone())
            .unwrap_or_else(|_| "local".into())
    }
    fn en(&self) -> bool {
        self.settings.lock().map(|s| s.en()).unwrap_or(false)
    }
}

#[tauri::command]
fn latest(state: State<AppState>) -> Option<String> {
    state
        .latest
        .lock()
        .ok()?
        .as_ref()
        .and_then(|v| serde_json::to_string(v).ok())
}

/// Starts the snapshot stream for the calling window (replacing an earlier one after a reload).
#[tauri::command]
fn subscribe(window: WebviewWindow, state: State<AppState>, channel: Channel<String>) {
    if let Some(text) = state
        .latest
        .lock()
        .ok()
        .and_then(|l| l.as_ref().and_then(|v| serde_json::to_string(v).ok()))
    {
        let _ = channel.send(text);
    }
    if let Ok(mut subs) = state.subscribers.lock() {
        subs.retain(|(label, _)| label != window.label());
        subs.push((window.label().to_string(), channel));
    }
}

/// `CoreHistory` JSON as a string (u64 `birth` must reach JS losslessly), for the shown host.
#[tauri::command]
fn core_history(state: State<AppState>, core: usize) -> Option<String> {
    if let Ok(mut c) = state.selected_core.lock() {
        *c = Some(core as i64);
    }
    let host = state.selected_host();
    if host != "local" {
        return state
            .remotes
            .core_history(&host, core as i64)
            .and_then(|h| serde_json::to_string(&h).ok());
    }
    if let Some(sim) = &state.sim {
        let h = sim.lock().ok()?.core_history(core)?;
        return serde_json::to_string(&h).ok();
    }
    let l = state.local.as_ref()?;
    let m = l.model.lock().ok()?;
    (core < m.cores())
        .then(|| serde_json::to_string(&m.core_history(core)).ok())
        .flatten()
}

#[tauri::command]
fn select_process(state: State<AppState>, pid: Option<i64>, birth: Option<String>) {
    let selection = match (pid, birth.and_then(|b| b.parse::<u64>().ok())) {
        (Some(pid), Some(birth)) if pid >= 0 && birth > 0 => Some(Selection { pid, birth }),
        _ => None,
    };
    if let Ok(mut s) = state.selection.lock() {
        *s = selection;
    }
    if let Some(sim) = &state.sim {
        if let Ok(mut s) = sim.lock() {
            s.set_selection(selection);
        }
    }
}

fn settings_value(app: &AppHandle, s: &Settings) -> Value {
    let state = app.state::<AppState>();
    let mut v = serde_json::to_value(s).unwrap_or(json!({}));
    v["autostart"] = json!(login_item::is_enabled(app));
    v["platform"] = json!(std::env::consts::OS);
    v["version"] = json!(thermo_version::VERSION);
    v["build"] = json!(thermo_version::BUILD);
    v["source"] = json!(if state.sim.is_some() {
        "simulator"
    } else {
        "collector"
    });
    v
}

#[tauri::command]
fn get_settings(app: AppHandle, state: State<AppState>) -> Value {
    let s = state.settings.lock().map(|s| s.clone()).unwrap_or_default();
    settings_value(&app, &s)
}

/// Async (review finding 6): runs off the main thread, so waiting for a lock here can never stall
/// the event loop that a sampler-side Tauri call is waiting for. Tray and window changes are posted
/// to the main thread, where they run inline; nothing here waits for it.
#[tauri::command]
async fn set_settings(app: AppHandle, patch: Value) -> Value {
    apply_settings(&app, &patch)
}

fn apply_settings(app: &AppHandle, patch: &Value) -> Value {
    let state = app.state::<AppState>();
    let (old, new) = {
        let Ok(mut guard) = state.settings.lock() else {
            return json!({});
        };
        let old = guard.clone();
        *guard = old.merged(patch);
        (old, guard.clone())
    };
    if new != old {
        new.save(&state.settings_path);
        if let Some(sim) = &state.sim {
            if let Ok(mut src) = sim.lock() {
                src.set_window(new.window_seconds);
                src.set_rate(new.sample_hz);
            }
        }
        if let Some(l) = &state.local {
            l.control.hz.store(new.sample_hz, Ordering::SeqCst);
            l.control.set_always(new.trace_always);
        }
        if let Some(sh) = &state.sharing {
            sh.extended_sources
                .store(new.send_extended_sources, Ordering::SeqCst);
        }
        if new.selected_host != old.selected_host {
            if let Ok(mut s) = state.selection.lock() {
                *s = None;
            }
            if let Ok(mut c) = state.selected_core.lock() {
                *c = None;
            }
        }
        state.tray_shared.reset();
        let (handle, glass) = (app.clone(), (new.glass != old.glass).then_some(new.glass));
        let applied = new.clone();
        let _ = app.run_on_main_thread(move || {
            if let Ok(mut t) = handle.state::<AppState>().tray.lock() {
                if let Some(t) = t.as_mut() {
                    t.apply(&applied);
                }
            }
            if let Some(glass) = glass {
                ui::apply_glass(&handle, glass);
            }
        });
    }
    let value = settings_value(app, &new);
    let _ = app.emit("settings", value.clone());
    value
}

/// Main thread: applies the newest merged tray update (tray calls run inline here).
fn drain_tray(app: &AppHandle) {
    let state = app.state::<AppState>();
    if let Some(update) = state.tray_shared.take() {
        if let Ok(mut t) = state.tray.lock() {
            if let Some(t) = t.as_mut() {
                update.apply_to(t);
            }
        }
    }
}

#[tauri::command]
fn set_autostart(app: AppHandle, state: State<AppState>, enabled: bool) -> Result<Value, String> {
    login_item::set_enabled(&app, enabled)?;
    let s = state.settings.lock().map(|s| s.clone()).unwrap_or_default();
    let value = settings_value(&app, &s);
    let _ = app.emit("settings", value.clone());
    Ok(value)
}

// MARK: hosts (Settings → Hostitelé, the main window's host picker)

fn peers(state: &AppState) -> Vec<thermo_wire::PeerInvite> {
    state
        .sharing
        .as_ref()
        .map(|s| s.peers())
        .unwrap_or_default()
}

fn hosts_value(state: &AppState) -> Value {
    let en = state.en();
    let local_name = state
        .local
        .as_ref()
        .and_then(|l| l.model.lock().ok().map(|m| m.host_name()))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(sharing::computer_name);
    json!({
        "local": {"name": local_name, "label": if en { "this PC" } else { "toto PC" }},
        "selected": state.selected_host(),
        "hosts": state.remotes.list(&peers(state), en),
        "canShare": state.sharing.is_some(),
    })
}

fn hosts_changed(app: &AppHandle) {
    let state = app.state::<AppState>();
    let list = peers(&state);
    state.remotes.sync(&list);
    let selected = state.selected_host();
    if selected != "local" && !list.iter().any(|p| p.host_id == selected) {
        apply_settings(app, &json!({"selectedHost": "local"}));
    }
    let _ = app.emit("hosts", hosts_value(&state));
}

#[tauri::command]
fn hosts_list(state: State<AppState>) -> Value {
    hosts_value(&state)
}

#[tauri::command]
async fn select_host(app: AppHandle, host: String) -> Value {
    let state = app.state::<AppState>();
    let ok = host == "local" || peers(&state).iter().any(|p| p.host_id == host);
    if ok {
        apply_settings(&app, &json!({"selectedHost": host}));
    }
    hosts_value(&state)
}

#[tauri::command]
async fn host_fetch_pin(app: AppHandle, address: String) -> Result<Value, String> {
    let state = app.state::<AppState>();
    let sharing = state.sharing.clone().ok_or("sharing unavailable")?;
    let fut = async move { sharing.fetch_pin(&address).await };
    let (pin, known) = state.rt.spawn(fut).await.map_err(|e| e.to_string())??;
    Ok(json!({
        "pin": pin, "fingerprint": thermo_core::accounts::fingerprint_display(&pin),
        "known": known.is_some(), "changed": known.as_ref().is_some_and(|k| k != &pin),
    }))
}

/// Signs in with the pin the user confirmed. The password goes only to that pin.
#[tauri::command]
async fn host_add(
    app: AppHandle,
    address: String,
    pin: String,
    username: String,
    password: String,
) -> Result<Value, String> {
    let state = app.state::<AppState>();
    let sharing = state.sharing.clone().ok_or("sharing unavailable")?;
    let en = state.en();
    let fut = async move {
        sharing
            .add_host(&address, &pin, &username, &password, en)
            .await
    };
    let invite = state.rt.spawn(fut).await.map_err(|e| e.to_string())??;
    log(&format!(
        "hosts: added {} ({})",
        invite.name, invite.hostname
    ));
    hosts_changed(&app);
    apply_settings(&app, &json!({"selectedHost": invite.host_id}));
    Ok(json!({"hostID": invite.host_id, "name": invite.name}))
}

#[tauri::command]
async fn host_remove(app: AppHandle, host: String) -> Result<Value, String> {
    let state = app.state::<AppState>();
    let sharing = state.sharing.clone().ok_or("sharing unavailable")?;
    let fut = async move { sharing.remove_host(&host).await };
    let revoked = state.rt.spawn(fut).await.map_err(|e| e.to_string())??;
    hosts_changed(&app);
    Ok(json!({"revoked": revoked}))
}

// MARK: sharing, accounts and devices (Settings → Uživatelé a zařízení)

#[tauri::command]
async fn sharing_overview(app: AppHandle) -> Value {
    let state = app.state::<AppState>();
    match &state.sharing {
        Some(s) => s.overview(),
        None => json!({"unavailable": true}),
    }
}

#[tauri::command]
async fn sharing_set(app: AppHandle, enabled: bool) -> Result<Value, String> {
    let state = app.state::<AppState>();
    let s = state.sharing.clone().ok_or("sharing unavailable")?;
    s.set_enabled(enabled)?;
    Ok(s.overview())
}

#[tauri::command]
async fn account_set(app: AppHandle, username: String, password: String) -> Result<Value, String> {
    let state = app.state::<AppState>();
    let s = state.sharing.clone().ok_or("sharing unavailable")?;
    let user = username.trim().to_lowercase();
    let existed = s.set_account(&user, &password)?;
    log(&format!(
        "accounts: {} {user}",
        if existed {
            "password changed for"
        } else {
            "added"
        }
    ));
    Ok(json!({"existed": existed}))
}

#[tauri::command]
async fn account_remove(app: AppHandle, username: String) -> Result<bool, String> {
    let state = app.state::<AppState>();
    let s = state.sharing.clone().ok_or("sharing unavailable")?;
    let r = s.remove_account(&username);
    log(&format!("accounts: removed {username}: {r:?}"));
    r
}

#[tauri::command]
async fn device_revoke(app: AppHandle, hash: String) -> Result<bool, String> {
    let state = app.state::<AppState>();
    let s = state.sharing.clone().ok_or("sharing unavailable")?;
    s.revoke_device(&hash)
}

/// Async on purpose: building a webview window inside a synchronous command deadlocks the main
/// thread on Windows (async commands run off the main thread).
#[tauri::command]
async fn open_window(app: AppHandle, name: String) {
    match name.as_str() {
        ui::MAIN => ui::open_main(&app),
        ui::SETTINGS => ui::open_settings(&app),
        ui::FLYOUT => ui::show_flyout_default(&app),
        _ => {}
    }
}

/// The page painted its first frame: show the window now (no blank flash on creation).
#[tauri::command]
fn ui_ready(window: WebviewWindow) {
    let _ = window.show();
    let _ = window.set_focus();
}

/// Destroys every window (the tray stays): same as `--close-all`.
#[tauri::command]
async fn close_all(app: AppHandle) {
    ui::close_all(&app);
}

#[tauri::command]
fn quit(app: AppHandle) {
    app.exit(0);
}

/// `THERMO_CONFIG_ROOT` (absolute) for test isolation, see the module documentation.
fn config_root() -> Option<PathBuf> {
    std::env::var_os("THERMO_CONFIG_ROOT")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

fn value(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn handle_args(app: &AppHandle, args: &[String], first: bool) {
    let flag = |name: &str| args.iter().any(|a| a == name);
    if flag("--quit") {
        app.exit(0);
        return;
    }
    if flag("--close-all") {
        ui::close_all(app);
        return;
    }
    if let Some(on) = value(args, "--sharing") {
        if let Some(s) = &app.state::<AppState>().sharing {
            let r = s.set_enabled(on == "on");
            log(&format!("--sharing {on}: {r:?}"));
        }
    }
    // Restarted by the update runner (Docs/UPDATES.md "Windows"): reopen the window if it was open.
    if let Some(run) =
        value(args, "--after-update").filter(|r| thermo_service::update::fsutil::valid_run_id(r))
    {
        updates::after_update(app, &run);
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--show") {
        match args.get(i + 1).map(String::as_str) {
            Some("settings") => ui::open_settings(app),
            Some("flyout") => ui::show_flyout_default(app),
            Some("update-center") => center::open(app),
            _ => ui::open_main(app),
        }
        return;
    }
    let headless = ["--host-login", "--host-live", "--sharing", "--exit-after"]
        .iter()
        .any(|f| flag(f));
    if !(first && (flag("--background") || headless)) {
        ui::open_main(app);
    }
}

/// A duration flag in seconds: None when absent; an error for a malformed, non-finite, zero,
/// negative or too large value (review finding 6: `NaN` used to reach `Duration::from_secs_f64`
/// and panic). The app refuses such a command line with exit code 2 before it starts anything.
fn duration_flag(args: &[String], flag: &str, max: f64) -> Result<Option<f64>, String> {
    let Some(i) = args.iter().position(|a| a == flag) else {
        return Ok(None);
    };
    let text = args
        .get(i + 1)
        .ok_or_else(|| format!("{flag} needs a number of seconds"))?;
    match text.trim().parse::<f64>() {
        Ok(v) if v.is_finite() && v > 0.0 && v <= max => Ok(Some(v)),
        _ => Err(format!(
            "{flag} {text}: expected a number of seconds in (0, {max}]"
        )),
    }
}

/// Before Tauri: refuse bad numbers (exit 2), or run an offline tool and return its exit code.
/// None = start the app.
fn preflight(args: &[String]) -> Option<i32> {
    // The UAC-elevated helper of the process menu: one action on one process, then exit.
    if let Some(code) = process::elevated_helper(args) {
        return Some(code);
    }
    if let Err(e) = check_numeric_flags(args) {
        eprintln!("thermo-app: {e}");
        return Some(2);
    }
    offline_tool(args)
}

/// Every numeric flag of the command line, checked up front.
fn check_numeric_flags(args: &[String]) -> Result<(), String> {
    duration_flag(args, "--seconds", 3_600.0)?;
    duration_flag(args, "--exit-after", 86_400.0)?;
    Ok(())
}

/// The headless verification flags of the first instance (see the module docs).
fn headless(app: &AppHandle, args: &[String]) {
    // Validated in main() before anything started (`duration_flag`): present = finite, in range.
    if let Some(secs) = duration_flag(args, "--exit-after", 86_400.0).ok().flatten() {
        let h = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs_f64(secs));
            log("--exit-after: quitting");
            h.exit(0);
            // The event loop may not wake without a window (session 0): make sure the test ends.
            std::thread::sleep(Duration::from_secs(3));
            if let Some(l) = &h.state::<AppState>().local {
                l.control.stop.store(true, Ordering::SeqCst);
            }
            std::thread::sleep(Duration::from_millis(300));
            std::process::exit(0);
        });
    }
    let login = value(args, "--host-login");
    let live = value(args, "--host-live");
    if login.is_none() && live.is_none() {
        return;
    }
    let password = if login.is_some() {
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        Some(line.trim_end_matches(['\r', '\n']).to_string())
    } else {
        None
    };
    let (user, pin) = (value(args, "--username"), value(args, "--accept-pin"));
    let seconds = duration_flag(args, "--seconds", 3_600.0)
        .ok()
        .flatten()
        .unwrap_or(15.0);
    let remove = args.iter().any(|a| a == "--then-remove");
    let app = app.clone();
    let live_target = live.clone().or(login.clone());
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        let Some(sharing) = state.sharing.clone() else {
            log("headless: sharing unavailable");
            return;
        };
        if let (Some(addr), Some(pw)) = (login, password) {
            let (Some(user), Some(pin)) = (user, pin) else {
                log("--host-login needs --username and --accept-pin");
                return;
            };
            let s = sharing.clone();
            let a = addr.clone();
            let r = state.rt.block_on(async move {
                let (seen, _) = s.fetch_pin(&a).await?;
                if seen != pin {
                    return Err(format!(
                        "fingerprint mismatch: the host shows {seen}; nothing was sent"
                    ));
                }
                s.add_host(&a, &pin, &user, &pw, true).await
            });
            match r {
                Ok(invite) => {
                    log(&format!(
                        "--host-login: added {} ({}) host ID {}",
                        invite.name, invite.hostname, invite.host_id
                    ));
                    hosts_changed(&app);
                }
                Err(e) => {
                    log(&format!("--host-login failed: {e}"));
                    write_host_test(&app, json!({"ok": false, "error": e}));
                    return;
                }
            }
        }
        let Some(target) = live_target else { return };
        let Some(invite) = peers(&state).into_iter().find(|p| {
            p.host_id.eq_ignore_ascii_case(&target)
                || p.name.eq_ignore_ascii_case(&target)
                || p.hostname.eq_ignore_ascii_case(&target)
        }) else {
            log(&format!("--host-live: no saved host {target}"));
            write_host_test(
                &app,
                json!({"ok": false, "error": format!("no saved host {target}")}),
            );
            return;
        };
        log(&format!(
            "--host-live: streaming {} for {seconds} s",
            invite.name
        ));
        let test = HostTest {
            host: invite.host_id.clone(),
            until: Instant::now() + Duration::from_secs_f64(seconds),
            started: Instant::now(),
            remove,
            first_count: None,
        };
        if let Ok(mut t) = state.host_test.lock() {
            *t = Some(test);
        };
    });
}

fn write_host_test(app: &AppHandle, v: Value) {
    let state = app.state::<AppState>();
    if let Some(dir) = state.settings_path.parent() {
        let _ = std::fs::write(
            dir.join("host-test.json"),
            serde_json::to_vec_pretty(&v).unwrap_or_default(),
        );
    }
}

/// Per sampler tick while `--host-live` runs: keep the host live; at the end, record what arrived.
fn drive_host_test(app: &AppHandle) -> Option<String> {
    let state = app.state::<AppState>();
    let mut guard = state.host_test.lock().ok()?;
    let test = guard.as_mut()?;
    let (count, snap, age, connected) = state.remotes.stats(&test.host)?;
    if test.first_count.is_none() && count > 0 {
        test.first_count = Some(count);
    }
    if Instant::now() < test.until {
        return Some(test.host.clone());
    }
    let elapsed = test.started.elapsed().as_secs_f64();
    let received = count - test.first_count.unwrap_or(count);
    let mut v = json!({
        "ok": received > 0, "host": test.host, "seconds": elapsed, "connected": connected,
        "snapshots": count, "snapshots_after_first": received,
        "rate_hz": received as f64 / elapsed.max(0.001), "last_age_s": age,
    });
    if let Some(s) = snap {
        v["last"] = json!({
            "host": s.host.name, "os": s.host.os, "cores": s.host.cores, "owners": s.owners.len(),
            "processes": s.processes.len(), "traceAvailable": s.trace_available,
            "shares_on_core0": s.cores.first().map(|c| c.shares.len()), "gpu": s.gpu,
            "memory": s.memory.as_ref().map(|m| m.used_bytes), "disks": s.disks.as_ref().map(|d| d.len()),
            "sampleHz": s.sample_hz, "sequence": s.sequence,
        });
    }
    log(&format!("--host-live result: {v}"));
    write_host_test(app, v);
    let (host, remove) = (test.host.clone(), test.remove);
    *guard = None;
    drop(guard);
    if remove {
        if let Some(sharing) = state.sharing.clone() {
            let r = state
                .rt
                .block_on(async move { sharing.remove_host(&host).await });
            log(&format!("--then-remove: {r:?}"));
            hosts_changed(app);
        }
    }
    None
}

/// What the main window(s) and `latest` get: the selected host's data or its pending state —
/// never the previously shown host's (review finding 7).
fn shown_for(selected: &str, local: &Option<Value>, remotes: &Remotes) -> Option<Value> {
    if selected == "local" {
        local.clone()
    } else {
        Some(remotes.shown_json(selected))
    }
}

fn window_shown(app: &AppHandle, label: &str) -> bool {
    app.get_webview_window(label)
        .is_some_and(|w| w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(false))
}

/// One loop at the sample rate: read the local source, update the tray, push the shown host's
/// snapshot to open windows, keep the trace demand and the remote subscriptions current.
fn sampler(app: AppHandle) {
    log("sampler started");
    let mut next = Instant::now();
    let mut diag_at = Instant::now();
    let mut n_logged = 0;
    loop {
        let started = Instant::now();
        let state = app.state::<AppState>();
        let settings = state.settings.lock().map(|s| s.clone()).unwrap_or_default();
        let selected = settings.selected_host.clone();
        let selection = state.selection.lock().ok().and_then(|s| *s);
        let main_shown = window_shown(&app, ui::MAIN);
        let flyout_shown = window_shown(&app, ui::FLYOUT);
        state
            .visible
            .store(main_shown || flyout_shown, Ordering::SeqCst);
        // Local snapshot (tray, flyout, and the main window when it shows this PC).
        let local: Option<Value> = if let Some(sim) = &state.sim {
            sim.lock().ok().map(|mut s| s.next())
        } else if let Some(l) = &state.local {
            l.control
                .set_visible(flyout_shown || (main_shown && selected == "local"));
            let view = View {
                window: settings.window_seconds as i64,
                selections: if selected == "local" {
                    selection
                        .map(|s| vec![OwnerIdentity::new(s.pid, s.birth, "application")])
                        .unwrap_or_default()
                } else {
                    vec![]
                },
                counter_rows: true,
                extended_sources: true,
            };
            l.model.lock().ok().and_then(|m| {
                let status = local::status(&m, &l.control);
                m.ui_json(&view, &status)
            })
        } else {
            None
        };
        // Remote hosts: live while shown (or under --host-live), widget cadence otherwise.
        let test_host = drive_host_test(&app);
        let core = state.selected_core.lock().ok().and_then(|c| *c);
        match &test_host {
            Some(h) => state.remotes.subscribe(h, None, true, None),
            None if selected != "local" => state.remotes.subscribe(
                &selected,
                selection.map(|s| OwnerIdentity::new(s.pid, s.birth, "application")),
                main_shown,
                core,
            ),
            None => state.remotes.subscribe("", None, false, None),
        }
        let shown = shown_for(&selected, &local, &state.remotes);
        if let Ok(mut subs) = state.subscribers.lock() {
            subs.retain(|(label, _)| app.get_webview_window(label).is_some());
            let (mut local_text, mut shown_text) = (None, None);
            subs.retain(|(label, channel)| {
                let text = if label == ui::FLYOUT {
                    local_text.get_or_insert_with(|| {
                        local.as_ref().and_then(|v| serde_json::to_string(v).ok())
                    })
                } else {
                    shown_text.get_or_insert_with(|| {
                        shown.as_ref().and_then(|v| serde_json::to_string(v).ok())
                    })
                };
                match text {
                    Some(t) => channel.send(t.clone()).is_ok(),
                    None => true,
                }
            });
        }
        if let Some(snapshot) = &local {
            // Render here, apply on the main thread: at most one queued task, never a wait.
            if state.tray_shared.sample(snapshot, &settings) {
                let handle = app.clone();
                let _ = app.run_on_main_thread(move || drain_tray(&handle));
            }
        }
        if let Ok(mut l) = state.latest.lock() {
            *l = shown;
        }
        ui::expire_flyout(&app);
        if let Ok(mut m) = state.loop_ms.lock() {
            m.0 += started.elapsed().as_secs_f64() * 1000.0;
            m.1 += 1;
        }
        if n_logged < 3 && local.is_some() {
            n_logged += 1;
            log(&format!(
                "sample {n_logged} ok in {:.2} ms",
                started.elapsed().as_secs_f64() * 1000.0
            ));
        }
        if diag_at.elapsed() >= Duration::from_secs(30) {
            diag_at = Instant::now();
            write_diagnostics(&app);
        }
        next += Duration::from_millis(1000 / settings.sample_hz.max(1) as u64);
        let now = Instant::now();
        if next <= now {
            next = now;
        } else {
            std::thread::sleep(next - now);
        }
    }
}

/// `diagnostics.json` next to the settings every 30 s: sampler cost, tray, source, sharing.
fn write_diagnostics(app: &AppHandle) {
    let state = app.state::<AppState>();
    let (ms, n) = state.loop_ms.lock().map(|m| *m).unwrap_or((0.0, 0));
    let (pushed, rendered) = state.tray_shared.counters();
    let windows: Vec<String> = app.webview_windows().keys().cloned().collect();
    let mut v = json!({
        "samples": n, "sampler_ms_avg": if n > 0 { ms / n as f64 } else { 0.0 },
        "tray_icon_px": platform::tray_icon_size(), "taskbar_dark": platform::taskbar_dark(),
        "tray_icons": state.tray_icons,
        "tray_renders": rendered, "tray_icon_updates": pushed, "windows": windows,
        "visible": state.visible.load(Ordering::SeqCst),
    });
    if let Some(l) = &state.local {
        if let Ok(m) = l.model.lock() {
            let (accepted, rejected) = m.trace_counters();
            v["source"] = json!(m.source.name());
            v["model"] = json!({
                "samples": m.snapshot_sequence(), "trace_running": m.trace_running, "trace_available": m.trace_available(),
                "trace_frames_accepted": accepted, "trace_frames_rejected": rejected, "trace_reason": m.trace_reason,
                "invalid_shared": m.invalid,
            });
        }
        v["feed"] = json!({
            "trace_wanted": l.control.wanted.load(Ordering::SeqCst),
            "service_connects": l.control.service_connects.load(Ordering::SeqCst),
            "fallback_starts": l.control.fallback_starts.load(Ordering::SeqCst),
            "last_error": l.control.last_error.lock().ok().and_then(|e| e.clone()),
        });
    }
    if let Some(s) = &state.sharing {
        v["sharing"] = json!({"enabled": s.enabled(), "running": s.running(), "published": s.published.load(Ordering::SeqCst)});
    }
    if let Some(dir) = state.settings_path.parent() {
        let _ = std::fs::write(
            dir.join("diagnostics.json"),
            serde_json::to_vec_pretty(&v).unwrap_or_default(),
        );
    }
}

/// `--account-add`, `--account-remove`, `--sharing-info`: work on the sharing files and exit.
fn offline_tool(args: &[String]) -> Option<i32> {
    let add = value(args, "--account-add");
    let remove = value(args, "--account-remove");
    let info = args.iter().any(|a| a == "--sharing-info");
    if add.is_none() && remove.is_none() && !info {
        return None;
    }
    let out = value(args, "--out");
    let print = |v: Value| {
        let text = serde_json::to_string_pretty(&v).unwrap_or_default();
        println!("{text}");
        if let Some(path) = &out {
            let _ = std::fs::write(path, &text);
        }
    };
    let Some(root) = thermo_core::paths::sharing_dir() else {
        print(json!({"ok": false, "error": "no sharing directory"}));
        return Some(1);
    };
    let private = PrivateDir::new(root);
    if let Some(user) = add {
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        let pw = line.trim_end_matches(['\r', '\n']);
        if !thermo_wire::AccountRules::valid_username(&user)
            || !thermo_wire::AccountRules::valid_password(pw)
        {
            print(json!({"ok": false, "error": "invalid username or password (8–256 characters)"}));
            return Some(2);
        }
        let r = private
            .prepare()
            .map_err(|e| e.to_string())
            .and_then(|_| private.set_account(&user, pw).map_err(|e| e.to_string()));
        print(json!({"ok": r.is_ok(), "account": user, "error": r.err()}));
        return Some(0);
    }
    if let Some(user) = remove {
        let r = private.remove_account(&user).map_err(|e| e.to_string());
        print(json!({"ok": r.is_ok(), "removed": r.as_ref().ok(), "error": r.err()}));
        return Some(0);
    }
    let config = private.load_config().map_err(|e| e.to_string());
    let accounts = private
        .load_accounts()
        .map(|f| {
            f.accounts
                .into_iter()
                .map(|a| a.username)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let pin = thermo_share::identity::TlsIdentity::load_or_create(&private)
        .ok()
        .map(|i| i.pin);
    match config {
        Ok(c) => print(json!({
            "enabled": c.enabled, "host_id": c.host_id, "fingerprint": pin, "accounts": accounts,
            "authorized_clients": c.clients.len(),
            "peers": c.peers.iter().map(|p| json!({"host_id": p.host_id, "name": p.name, "hostname": p.hostname})).collect::<Vec<_>>(),
        })),
        Err(e) => print(json!({"ok": false, "error": e})),
    }
    Some(0)
}

/// The local host (Windows collector) unless simulating; the stable host ID of this PC.
/// Why the local host could not be opened (review finding 5).
#[derive(Debug, PartialEq)]
enum OpenError {
    /// `instance.lock` stayed held: another Thermo (any logon session) or a CLI pairing change.
    Busy,
    /// The lock could not be taken at all (fail closed).
    Lock(String),
}

/// `instance.lock` first — before config.json is read, created or saved — waiting up to `wait` for
/// a CLI pairing change to finish, then the local host (stable host ID, model, control). Nothing
/// that owns the sharing files starts without the lifetime lock.
fn open_local(
    settings: &Settings,
    private: &PrivateDir,
    history: PathBuf,
    wait: Duration,
) -> Result<(LocalHost, String, std::fs::File), OpenError> {
    let deadline = Instant::now() + wait;
    let lock = loop {
        match private.lock_instance() {
            Ok(Some(f)) => break f,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(250)),
            Ok(None) => return Err(OpenError::Busy),
            Err(e) => return Err(OpenError::Lock(e.to_string())),
        }
    };
    // A stable host ID needs config.json: create it (sharing off) if this PC has none yet.
    let host_id = match private.load_config() {
        Ok(c) => {
            if !private.config_path().exists() {
                if let Err(e) = private.save_config(&c) {
                    log(&format!("sharing: cannot create config.json: {e}"));
                }
            }
            c.host_id
        }
        Err(e) => {
            log(&format!("sharing: config.json unreadable ({e}); using a temporary host ID, sharing stays off"));
            thermo_core::accounts::new_uuid()
        }
    };
    let _ = std::fs::create_dir_all(&history);
    let mut model = HostModel::new(host_id.clone(), String::new(), history);
    model.hz = settings.sample_hz;
    let control = Control::new(settings.sample_hz, settings.trace_always);
    Ok((
        LocalHost {
            model: Arc::new(Mutex::new(model)),
            control,
        },
        host_id,
        lock,
    ))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(code) = preflight(&args) {
        std::process::exit(code);
    }
    let builder =
        tauri::Builder::default().plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            handle_args(app, &args, false)
        }));
    // Windows writes its own HKCU Run value (login_item.rs); the plugin is for the other systems.
    #[cfg(not(windows))]
    let builder = builder.plugin(tauri_plugin_autostart::init(
        tauri_plugin_autostart::MacosLauncher::LaunchAgent,
        Some(vec!["--background"]),
    ));
    let app = builder
        .invoke_handler(tauri::generate_handler![
            updates::update_state,
            updates::update_check,
            center::update_center_pending,
            center::update_center_open,
            center::update_center_state,
            center::update_center_toggle,
            center::update_center_run,
            center::update_center_show,
            process::process_menu,
            process::process_details,
            process::process_action,
            process::process_action_elevated,
            process::process_alive,
            process::process_front,
            process::process_reveal,
            process::remote_process_action,
            process::open_pawnio,
            latest,
            subscribe,
            core_history,
            select_process,
            get_settings,
            set_settings,
            set_autostart,
            hosts_list,
            select_host,
            host_fetch_pin,
            host_add,
            host_remove,
            sharing_overview,
            sharing_set,
            account_set,
            account_remove,
            device_revoke,
            open_window,
            ui_ready,
            close_all,
            quit
        ])
        .setup(|app| {
            let handle = app.handle().clone();
            let root = config_root();
            let dir = root.clone().unwrap_or_else(|| {
                app.path()
                    .app_config_dir()
                    .unwrap_or_else(|_| PathBuf::from("."))
            });
            let path = dir.join("settings.json");
            let _ = std::fs::create_dir_all(&dir);
            let _ = LOG_PATH.set(dir.join("thermo.log"));
            log(&format!(
                "start {} args={:?}",
                thermo_version::display(),
                std::env::args().skip(1).collect::<Vec<_>>()
            ));
            if let Some(what) = login_item::apply_install_default(&handle) {
                log(&what);
            }
            let settings = Settings::load(&path);
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("thermo-net")
                .enable_all()
                .build()?;
            let private = PrivateDir::new(match &root {
                Some(r) => r.join("Sharing"),
                None => thermo_core::paths::sharing_dir().unwrap_or_else(|| dir.join("Sharing")),
            });
            let simulate = std::env::args().any(|a| a == "--simulate") || !cfg!(windows);
            let (local, host_id, instance) = if simulate {
                (None, None, None)
            } else {
                let history = match &root {
                    Some(r) => r.join("History"),
                    None => thermo_core::paths::history_dir().unwrap_or_else(|| dir.join("History")),
                };
                match open_local(&settings, &private, history, Duration::from_secs(30)) {
                    Ok((l, id, lock)) => (Some(l), Some(id), Some(lock)),
                    Err(e) => {
                        // Never run the collector/sharing side without the lifetime lock.
                        log(&format!("cannot start: {e:?} on {} (another Thermo or a `thermo` pairing change holds it)", private.instance_lock_path().display()));
                        std::process::exit(if e == OpenError::Busy { 5 } else { 1 });
                    }
                }
            };
            let sim: Option<Mutex<Box<dyn DataSource>>> = if local.is_none() {
                let mut s: Box<dyn DataSource> = Box::new(sim::Simulator::new());
                s.set_window(settings.window_seconds);
                s.set_rate(settings.sample_hz);
                log("data source: simulator");
                Some(Mutex::new(s))
            } else {
                None
            };
            let sharing = local.as_ref().map(|l| {
                let enabled =
                    host_id.is_some() && private.load_config().map(|c| c.enabled).unwrap_or(false);
                Sharing::new(
                    rt.handle().clone(),
                    private.clone(),
                    l.model.clone(),
                    l.control.clone(),
                    enabled,
                    settings.send_extended_sources,
                )
            });
            let remotes = Remotes::new(rt.handle().clone());
            if let Some(s) = &sharing {
                remotes.sync(&s.peers());
            }
            let tray = match tray::Tray::create(&handle, &settings) {
                Ok(t) => Some(t),
                Err(e) => {
                    log(&format!("tray menu failed: {e}"));
                    None
                }
            };
            let tray_icons = tray.as_ref().map(|t| t.icon_count()).unwrap_or(0);
            log(&format!("tray icons created: {tray_icons}"));
            if let (Some(l), Some(s)) = (&local, &sharing) {
                let s = s.clone();
                local::start(
                    l.model.clone(),
                    l.control.clone(),
                    Arc::new(move || s.after_sample()),
                );
            }
            app.manage(AppState {
                settings: Mutex::new(settings),
                settings_path: path,
                sim,
                local,
                sharing,
                remotes,
                rt,
                selection: Mutex::new(None),
                selected_core: Mutex::new(None),
                latest: Mutex::new(None),
                tray: Mutex::new(tray),
                tray_shared: tray::TrayShared::new(tray::TrayRenderer::new(
                    platform::tray_icon_size(),
                    platform::taskbar_dark(),
                )),
                tray_icons,
                flyout_hidden_at: Mutex::new(None),
                loop_ms: Mutex::new((0.0, 0)),
                subscribers: Mutex::new(Vec::new()),
                host_test: Mutex::new(None),
                visible: AtomicBool::new(false),
                _instance: instance,
            });
            // "Quit on <this PC>" from another host (Mac 0.17), answered with the app state at hand.
            if let Some(s) = handle.state::<AppState>().sharing.clone() {
                let h = handle.clone();
                s.set_signal_handler(Arc::new(move |r| process::remote_signal(&h, r)));
            }
            handle.on_menu_event(|app, event| match event.id().as_ref() {
                "open" => ui::open_main(app),
                "settings" => ui::open_settings(app),
                "update" => center::open(app),
                "quit" => app.exit(0),
                _ => {}
            });
            let sampler_handle = handle.clone();
            std::thread::Builder::new()
                .name("thermo-sampler".into())
                .spawn(move || sampler(sampler_handle))?;
            updates::start(handle.clone());
            let args: Vec<String> = std::env::args().collect();
            handle_args(&handle, &args, true);
            headless(&handle, &args);
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("thermo: cannot start");
    app.run(|app, event| match event {
        // Closing the last window must not quit: Thermo lives in the tray. Quit = explicit exit code.
        RunEvent::ExitRequested {
            code: None, api, ..
        } => api.prevent_exit(),
        RunEvent::Exit => {
            let state = app.state::<AppState>();
            if let Some(l) = &state.local {
                l.control.stop.store(true, Ordering::SeqCst);
            }
            // Give the feed a moment to tell the service "trace off" and unsubscribe.
            std::thread::sleep(Duration::from_millis(150));
        }
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// Review finding 6 (app): NaN, infinities, garbage, zero and negative durations are refused
    /// (exit 2 in main) instead of panicking in `Duration::from_secs_f64`.
    #[test]
    fn duration_flags_are_checked() {
        for bad in [
            "NaN", "nan", "inf", "-inf", "1e400", "abc", "", "0", "-5", "3601",
        ] {
            let a = args(&["thermo-app", "--host-live", "x", "--seconds", bad]);
            assert!(check_numeric_flags(&a).is_err(), "--seconds {bad:?}");
            let a = args(&["thermo-app", "--exit-after", bad]);
            if bad != "3601" {
                assert!(check_numeric_flags(&a).is_err(), "--exit-after {bad:?}");
            }
        }
        assert!(check_numeric_flags(&args(&["thermo-app", "--seconds"])).is_err());
        assert_eq!(
            duration_flag(&args(&["a", "--seconds", "15"]), "--seconds", 3600.0),
            Ok(Some(15.0))
        );
        assert_eq!(
            duration_flag(&args(&["a", "--seconds", "3600"]), "--seconds", 3600.0),
            Ok(Some(3600.0))
        );
        assert_eq!(duration_flag(&args(&["a"]), "--seconds", 3600.0), Ok(None));
        // Whatever passed the check converts without a panic.
        for ok in ["0.001", "15", "86400"] {
            let v = duration_flag(&args(&["a", "--exit-after", ok]), "--exit-after", 86_400.0)
                .unwrap()
                .unwrap();
            let _ = Duration::from_secs_f64(v);
        }
    }

    /// Review round 2 (test gap of 6 app): the process entry point refuses NaN with exit 2.
    #[test]
    fn preflight_exits_2_on_bad_numbers() {
        assert_eq!(
            preflight(&args(&[
                "thermo-app",
                "--host-live",
                "x",
                "--seconds",
                "NaN"
            ])),
            Some(2)
        );
        assert_eq!(
            preflight(&args(&["thermo-app", "--exit-after", "inf"])),
            Some(2)
        );
        assert_eq!(
            preflight(&args(&["thermo-app", "--background", "--exit-after", "5"])),
            None
        );
    }

    /// Review round 2 (test gap of 7): with this PC's data at hand, selecting a remote host that
    /// has delivered nothing gives that host's pending state, not this PC's measurements.
    #[test]
    fn selected_remote_never_shows_local_data() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let remotes = Remotes::new(rt.handle().clone());
        let local = Some(json!({"host": {"id": "LOCAL", "name": "win"}, "cores": [1, 2]}));
        assert_eq!(shown_for("local", &local, &remotes), local);
        let v = shown_for("FD4E8D33-F145-4F22-B390-29F0FBBDA878", &local, &remotes).unwrap();
        assert_eq!(v["pending"], json!(true));
        assert_eq!(
            v["host"]["id"],
            json!("FD4E8D33-F145-4F22-B390-29F0FBBDA878")
        );
        assert!(v.get("cores").is_none());
    }

    /// Review finding 5: while `instance.lock` is held (a CLI pairing change, or an app in another
    /// logon session) the app neither reads nor creates config.json, and starts nothing.
    #[test]
    fn local_host_waits_for_the_instance_lock() {
        let root = std::env::temp_dir().join(format!("thermo-open-local-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let private = PrivateDir::new(root.join("Sharing"));
        let held = private
            .lock_instance()
            .unwrap()
            .expect("test holds the lock");
        let settings = Settings::default();
        let t = Instant::now();
        let r = open_local(
            &settings,
            &private,
            root.join("History"),
            Duration::from_millis(600),
        );
        assert_eq!(r.err(), Some(OpenError::Busy));
        assert!(
            t.elapsed() >= Duration::from_millis(500),
            "it waited for the holder"
        );
        assert!(
            !private.config_path().exists(),
            "config.json untouched while the lock is held"
        );
        assert!(!root.join("History").exists());
        // A second app instance on the same data directory is refused the same way.
        drop(held);
        let (_, id, lock) =
            open_local(&settings, &private, root.join("History"), Duration::ZERO).unwrap();
        assert!(private.config_path().exists());
        let second = open_local(&settings, &private, root.join("History"), Duration::ZERO);
        assert_eq!(second.err(), Some(OpenError::Busy));
        drop(lock);
        let (_, id2, _) =
            open_local(&settings, &private, root.join("History"), Duration::ZERO).unwrap();
        assert_eq!(id, id2, "stable host ID");
        // Acquisition error (the sharing directory is a file): fail closed.
        let bad = PrivateDir::new(root.join("not-a-dir"));
        std::fs::write(root.join("not-a-dir"), b"x").unwrap();
        assert!(matches!(
            open_local(&settings, &bad, root.join("H2"), Duration::ZERO),
            Err(OpenError::Lock(_))
        ));
        let _ = std::fs::remove_dir_all(root);
    }
}
