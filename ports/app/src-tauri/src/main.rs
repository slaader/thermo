//! Thermo for Windows (and later Linux): tray icons, flyout, main window, settings.
//! Port of the Mac GUI (`Sources/ThermoApp`); see Docs/PORTS.md.
//!
//! Command line (also forwarded to the running instance by the single-instance plugin):
//!   --background          start in the tray only (the login item uses this)
//!   --show main|settings|flyout
//!   --close-all           destroy every window (the process stays in the tray)
//!   --quit

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod icons;
mod platform;
mod settings;
mod sim;
mod source;
mod tray;
mod ui;

use serde_json::{json, Value};
use settings::Settings;
use source::{DataSource, Selection};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WebviewWindow};
use tauri_plugin_autostart::ManagerExt;

/// Appends a line to `thermo.log` next to the settings (kept under 256 KB). The release build has
/// no console, and a tray app that silently stops sampling is otherwise invisible.
pub fn log(line: &str) {
    let Some(path) = LOG_PATH.get() else { return };
    use std::io::Write;
    if std::fs::metadata(path).map(|m| m.len() > 256 * 1024).unwrap_or(false) {
        let _ = std::fs::rename(path, path.with_extension("log.old"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
        let _ = writeln!(f, "{t:.3} {line}");
    }
}
static LOG_PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

pub struct AppState {
    pub settings: Mutex<Settings>,
    settings_path: PathBuf,
    source: Mutex<Box<dyn DataSource>>,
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
}

#[tauri::command]
fn latest(state: State<AppState>) -> Option<String> {
    state.latest.lock().ok()?.as_ref().and_then(|v| serde_json::to_string(v).ok())
}

/// Starts the snapshot stream for the calling window (replacing an earlier one after a reload).
#[tauri::command]
fn subscribe(window: WebviewWindow, state: State<AppState>, channel: Channel<String>) {
    if let Some(text) = state.latest.lock().ok().and_then(|l| l.as_ref().and_then(|v| serde_json::to_string(v).ok())) {
        let _ = channel.send(text);
    }
    if let Ok(mut subs) = state.subscribers.lock() {
        subs.retain(|(label, _)| label != window.label());
        subs.push((window.label().to_string(), channel));
    }
}

/// `CoreHistory` JSON as a string (u64 `birth` must reach JS losslessly).
#[tauri::command]
fn core_history(state: State<AppState>, core: usize) -> Option<String> {
    let h = state.source.lock().ok()?.core_history(core)?;
    serde_json::to_string(&h).ok()
}

#[tauri::command]
fn select_process(state: State<AppState>, pid: Option<i64>, birth: Option<String>) {
    let selection = match (pid, birth.and_then(|b| b.parse::<u64>().ok())) {
        (Some(pid), Some(birth)) if pid >= 0 && birth > 0 => Some(Selection { pid, birth }),
        _ => None,
    };
    if let Ok(mut s) = state.source.lock() {
        s.set_selection(selection);
    }
}

fn settings_value(app: &AppHandle, s: &Settings) -> Value {
    let mut v = serde_json::to_value(s).unwrap_or(json!({}));
    v["autostart"] = json!(app.autolaunch().is_enabled().unwrap_or(false));
    v["platform"] = json!(std::env::consts::OS);
    v["version"] = json!(app.package_info().version.to_string());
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
        let Ok(mut guard) = state.settings.lock() else { return json!({}) };
        let old = guard.clone();
        *guard = old.merged(patch);
        (old, guard.clone())
    };
    if new != old {
        new.save(&state.settings_path);
        if let Ok(mut src) = state.source.lock() {
            src.set_window(new.window_seconds);
            src.set_rate(new.sample_hz);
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
    let manager = app.autolaunch();
    let result = if enabled { manager.enable() } else { manager.disable() };
    result.map_err(|e| e.to_string())?;
    let s = state.settings.lock().map(|s| s.clone()).unwrap_or_default();
    let value = settings_value(&app, &s);
    let _ = app.emit("settings", value.clone());
    Ok(value)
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
    if let Some(i) = args.iter().position(|a| a == "--show") {
        match args.get(i + 1).map(String::as_str) {
            Some("settings") => ui::open_settings(app),
            Some("flyout") => ui::show_flyout_default(app),
            _ => ui::open_main(app),
        }
        return;
    }
    if !(first && flag("--background")) {
        ui::open_main(app);
    }
}

/// One loop at the sample rate: read the source, update the tray, push the snapshot to open windows.
fn sampler(app: AppHandle) {
    log("sampler started");
    let mut next = Instant::now();
    let mut diag_at = Instant::now();
    let mut n_logged = 0;
    loop {
        let started = Instant::now();
        let state = app.state::<AppState>();
        let settings = state.settings.lock().map(|s| s.clone()).unwrap_or_default();
        let snapshot = match state.source.lock() {
            Ok(mut s) => s.next(),
            Err(_) => return,
        };
        if let Ok(mut subs) = state.subscribers.lock() {
            subs.retain(|(label, _)| app.get_webview_window(label).is_some());
            if !subs.is_empty() {
                if let Ok(text) = serde_json::to_string(&snapshot) {
                    subs.retain(|(_, channel)| channel.send(text.clone()).is_ok());
                }
            }
        }
        // Render here, apply on the main thread: at most one queued task, never a wait.
        if state.tray_shared.sample(&snapshot, &settings) {
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || drain_tray(&handle));
        }
        if let Ok(mut l) = state.latest.lock() {
            *l = Some(snapshot);
        }
        ui::expire_flyout(&app);
        if let Ok(mut m) = state.loop_ms.lock() {
            m.0 += started.elapsed().as_secs_f64() * 1000.0;
            m.1 += 1;
        }
        if n_logged < 3 {
            n_logged += 1;
            log(&format!("sample {n_logged} ok in {:.2} ms", started.elapsed().as_secs_f64() * 1000.0));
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

/// `diagnostics.json` next to the settings every 30 s: sampler cost and tray activity.
fn write_diagnostics(app: &AppHandle) {
    let state = app.state::<AppState>();
    let (ms, n) = state.loop_ms.lock().map(|m| *m).unwrap_or((0.0, 0));
    let (pushed, rendered) = state.tray_shared.counters();
    let windows: Vec<String> = app.webview_windows().keys().cloned().collect();
    let v = json!({
        "samples": n, "sampler_ms_avg": if n > 0 { ms / n as f64 } else { 0.0 },
        "tray_icon_px": platform::tray_icon_size(), "taskbar_dark": platform::taskbar_dark(),
        "tray_icons": state.tray_icons,
        "tray_renders": rendered, "tray_icon_updates": pushed, "windows": windows,
    });
    if let Some(dir) = state.settings_path.parent() {
        let _ = std::fs::write(dir.join("diagnostics.json"), serde_json::to_vec_pretty(&v).unwrap_or_default());
    }
}

fn main() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| handle_args(app, &args, false)))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--background"]),
        ))
        .invoke_handler(tauri::generate_handler![
            latest,
            subscribe,
            core_history,
            select_process,
            get_settings,
            set_settings,
            set_autostart,
            open_window,
            ui_ready,
            close_all,
            quit
        ])
        .setup(|app| {
            let handle = app.handle().clone();
            let dir = app.path().app_config_dir().unwrap_or_else(|_| PathBuf::from("."));
            let path = dir.join("settings.json");
            let _ = std::fs::create_dir_all(&dir);
            let _ = LOG_PATH.set(dir.join("thermo.log"));
            log(&format!("start {} args={:?}", app.package_info().version, std::env::args().skip(1).collect::<Vec<_>>()));
            let settings = Settings::load(&path);
            let mut source: Box<dyn DataSource> = Box::new(sim::Simulator::new());
            source.set_window(settings.window_seconds);
            source.set_rate(settings.sample_hz);
            let tray = match tray::Tray::create(&handle, &settings) {
                Ok(t) => Some(t),
                Err(e) => {
                    log(&format!("tray menu failed: {e}"));
                    None
                }
            };
            let tray_icons = tray.as_ref().map(|t| t.icon_count()).unwrap_or(0);
            log(&format!("tray icons created: {tray_icons}"));
            app.manage(AppState {
                settings: Mutex::new(settings),
                settings_path: path,
                source: Mutex::new(source),
                latest: Mutex::new(None),
                tray: Mutex::new(tray),
                tray_shared: tray::TrayShared::new(tray::TrayRenderer::new(platform::tray_icon_size(), platform::taskbar_dark())),
                tray_icons,
                flyout_hidden_at: Mutex::new(None),
                loop_ms: Mutex::new((0.0, 0)),
                subscribers: Mutex::new(Vec::new()),
            });
            handle.on_menu_event(|app, event| match event.id().as_ref() {
                "open" => ui::open_main(app),
                "settings" => ui::open_settings(app),
                "quit" => app.exit(0),
                _ => {}
            });
            let sampler_handle = handle.clone();
            std::thread::Builder::new().name("thermo-sampler".into()).spawn(move || sampler(sampler_handle))?;
            let args: Vec<String> = std::env::args().collect();
            handle_args(&handle, &args, true);
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("thermo: cannot start");
    app.run(|_app, event| {
        // Closing the last window must not quit: Thermo lives in the tray. Quit = explicit exit code.
        if let RunEvent::ExitRequested { code: None, api, .. } = event {
            api.prevent_exit();
        }
    });
}
