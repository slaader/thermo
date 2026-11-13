//! Windows of the app. None exists at start: each webview is created on demand and destroyed when
//! it closes, so a tray-only Thermo runs no WebView2 at all. The flyout (the Mac popover) is hidden
//! on focus loss and destroyed after 30 s hidden, so reopening it right away is instant.

use crate::AppState;
use std::time::{Duration, Instant};
use tauri::{
    AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, PhysicalSize, Position, Rect, Size,
    WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent,
};

pub const MAIN: &str = "main";
pub const SETTINGS: &str = "settings";
pub const FLYOUT: &str = "flyout";

/// Logical layout of the main window: the Mac dashboard (1200 × 992 pt) below a 48 px header.
pub const MAIN_SIZE: (f64, f64) = (1200.0, 992.0);
pub const FLYOUT_SIZE: (f64, f64) = (380.0, 660.0);
const FLYOUT_TTL: Duration = Duration::from_secs(30);

fn effects(glass: bool) -> Option<tauri::utils::config::WindowEffectsConfig> {
    if cfg!(windows) && glass {
        Some(
            tauri::window::EffectsBuilder::new()
                .effect(tauri::window::Effect::Mica)
                .build(),
        )
    } else {
        None
    }
}

fn glass(app: &AppHandle) -> bool {
    app.state::<AppState>()
        .settings
        .lock()
        .map(|s| s.glass)
        .unwrap_or(true)
}

fn builder<'a>(
    app: &'a AppHandle,
    label: &'a str,
    page: &str,
    title: &str,
) -> WebviewWindowBuilder<'a, tauri::Wry, AppHandle> {
    let mut b = WebviewWindowBuilder::new(app, label, WebviewUrl::App(page.into()))
        .title(title)
        .decorations(false)
        .transparent(true)
        .shadow(true)
        .visible(false);
    if let Some(e) = effects(glass(app)) {
        b = b.effects(e);
    }
    // Opt-in remote debugging for UI tests and screenshots (THERMO_DEVTOOLS_PORT=9222). Every window
    // must pass the same arguments: WebView2 shares one browser environment per user data folder.
    if let Some(port) = std::env::var("THERMO_DEVTOOLS_PORT")
        .ok()
        .and_then(|p| p.parse::<u16>().ok())
    {
        b = b.additional_browser_args(&format!(
            "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --remote-debugging-port={port}"
        ));
    }
    b
}

fn reveal(w: &WebviewWindow) {
    let _ = w.unminimize();
    let _ = w.show();
    let _ = w.set_focus();
}

pub fn open_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(MAIN) {
        reveal(&w);
        return;
    }
    let (mut width, mut height) = MAIN_SIZE;
    // Smaller screens start scaled down so the whole dashboard fits (Mac: ZoomView).
    if let Ok(Some(m)) = app.primary_monitor() {
        let sf = m.scale_factor();
        let work = m.work_area().size;
        let (aw, ah) = (
            work.width as f64 / sf - 40.0,
            work.height as f64 / sf - 40.0,
        );
        let zoom = (aw / width).min(ah / height).clamp(0.6, 1.0);
        width = (width * zoom).round();
        height = (height * zoom).round();
    }
    let built = builder(app, MAIN, "index.html", "Thermo")
        .inner_size(width, height)
        .min_inner_size(MAIN_SIZE.0 * 0.6, MAIN_SIZE.1 * 0.6)
        .center()
        .build();
    if let Err(e) = built {
        crate::log(&format!("main window: {e}"));
    }
}

pub fn open_settings(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(SETTINGS) {
        reveal(&w);
        return;
    }
    let en = app
        .state::<AppState>()
        .settings
        .lock()
        .map(|s| s.en())
        .unwrap_or(false);
    let built = builder(
        app,
        SETTINGS,
        "settings.html",
        if en {
            "Thermo · Settings"
        } else {
            "Thermo · Nastavení"
        },
    )
    .inner_size(760.0, 600.0)
    .min_inner_size(760.0, 480.0)
    .resizable(true)
    .center()
    .build();
    if let Err(e) = built {
        crate::log(&format!("settings window: {e}"));
    }
}

/// Places the flyout above the taskbar next to the clicked icon (or below a top taskbar, beside
/// a side one), inside the work area of the monitor under the cursor.
fn place_flyout(app: &AppHandle, w: &WebviewWindow, cursor: PhysicalPosition<f64>) {
    let monitor = app
        .monitor_from_point(cursor.x, cursor.y)
        .ok()
        .flatten()
        .or_else(|| app.primary_monitor().ok().flatten());
    let Some(m) = monitor else { return };
    let sf = m.scale_factor();
    let work = m.work_area();
    let (left, top) = (work.position.x as f64, work.position.y as f64);
    let (right, bottom) = (left + work.size.width as f64, top + work.size.height as f64);
    let (fw, fh) = (FLYOUT_SIZE.0 * sf, FLYOUT_SIZE.1 * sf);
    let margin = 12.0 * sf;
    let clamp_x = |x: f64| x.clamp(left + margin, (right - fw - margin).max(left + margin));
    let clamp_y = |y: f64| y.clamp(top + margin, (bottom - fh - margin).max(top + margin));
    let (x, y) = if cursor.y >= bottom - 1.0 {
        (clamp_x(cursor.x - fw / 2.0), bottom - fh - margin)
    } else if cursor.y <= top {
        (clamp_x(cursor.x - fw / 2.0), top + margin)
    } else if cursor.x >= right - 1.0 {
        (right - fw - margin, clamp_y(cursor.y - fh / 2.0))
    } else if cursor.x <= left {
        (left + margin, clamp_y(cursor.y - fh / 2.0))
    } else {
        // Auto-hidden taskbar or a call without a tray click: open near the cursor, inside the work area.
        (
            clamp_x(cursor.x - fw / 2.0),
            clamp_y(cursor.y - fh - margin),
        )
    };
    let _ = w.set_size(Size::Physical(PhysicalSize::new(
        fw.round() as u32,
        fh.round() as u32,
    )));
    let _ = w.set_position(Position::Physical(PhysicalPosition::new(
        x.round() as i32,
        y.round() as i32,
    )));
}

pub fn toggle_flyout(app: &AppHandle, cursor: PhysicalPosition<f64>, _icon: Rect) {
    let state = app.state::<AppState>();
    if let Some(w) = app.get_webview_window(FLYOUT) {
        if w.is_visible().unwrap_or(false) {
            let _ = w.hide();
            return;
        }
        // The click on the tray icon took the focus from the flyout and hid it: that click closes.
        let just_hidden = state
            .flyout_hidden_at
            .lock()
            .ok()
            .and_then(|t| *t)
            .is_some_and(|t| t.elapsed() < Duration::from_millis(350));
        if just_hidden {
            if let Ok(mut t) = state.flyout_hidden_at.lock() {
                *t = None;
            }
            return;
        }
        place_flyout(app, &w, cursor);
        reveal(&w);
        let _ = w.emit_to(FLYOUT, "flyout-shown", ());
        return;
    }
    let built = builder(app, FLYOUT, "flyout.html", "Thermo")
        .inner_size(FLYOUT_SIZE.0, FLYOUT_SIZE.1)
        .resizable(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .focused(true)
        .build();
    match built {
        Ok(w) => {
            place_flyout(app, &w, cursor);
            let handle = app.clone();
            w.on_window_event(move |event| {
                if let WindowEvent::Focused(false) = event {
                    if let Some(w) = handle.get_webview_window(FLYOUT) {
                        if w.is_visible().unwrap_or(false) {
                            let _ = w.hide();
                            if let Ok(mut t) = handle.state::<AppState>().flyout_hidden_at.lock() {
                                *t = Some(Instant::now());
                            }
                        }
                    }
                }
            });
        }
        Err(e) => crate::log(&format!("flyout: {e}")),
    }
}

/// Opens the flyout without a tray click (command line `--show flyout`): bottom right.
pub fn show_flyout_default(app: &AppHandle) {
    if let Ok(Some(m)) = app.primary_monitor() {
        let work = m.work_area();
        let cursor = PhysicalPosition::new(
            (work.position.x + work.size.width as i32) as f64 - 200.0,
            (work.position.y + work.size.height as i32) as f64,
        );
        let rect = Rect {
            position: Position::Physical(PhysicalPosition::new(0, 0)),
            size: Size::Logical(LogicalSize::new(16.0, 16.0)),
        };
        toggle_flyout(app, cursor, rect);
    }
}

/// Destroys a flyout hidden for longer than FLYOUT_TTL (frees its WebView2 renderer).
pub fn expire_flyout(app: &AppHandle) {
    let Some(w) = app.get_webview_window(FLYOUT) else {
        return;
    };
    if w.is_visible().unwrap_or(true) {
        return;
    }
    let state = app.state::<AppState>();
    // None = created but not shown yet (waiting for its first paint): keep it.
    let old = state
        .flyout_hidden_at
        .lock()
        .ok()
        .and_then(|t| *t)
        .is_some_and(|t| t.elapsed() >= FLYOUT_TTL);
    if old {
        let _ = w.destroy();
        if let Ok(mut t) = state.flyout_hidden_at.lock() {
            *t = None;
        }
    }
}

pub fn apply_glass(app: &AppHandle, glass: bool) {
    for (_, w) in app.webview_windows() {
        let _ = w.set_effects(effects(glass));
    }
}

pub fn close_all(app: &AppHandle) {
    for (_, w) in app.webview_windows() {
        let _ = w.destroy();
    }
}
