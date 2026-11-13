//! Three notification-area icons (temperature, CPU/GPU ring, all cores), each re-rendered at the
//! sample rate and handed to the shell only when its pixels change. Left click opens the flyout,
//! right click the menu (Otevřít Thermo, Nastavení…, Ukončit Thermo).
//!
//! Threading (review finding 6): every Tauri tray call from a non-main thread dispatches to the main
//! thread and **waits** for it (`run_item_main_thread!` → `rx.recv()`), so no lock may be held across
//! one. The work is therefore split: the sampler only renders ([`TrayShared::sample`], pure, no Tauri
//! call) into a coalescing mailbox (one queued main-thread task carrying the merged newest pixels and
//! tooltips); the [`Tray`] handles are touched **only on the main thread**, where those calls run
//! inline. Settings changes reset the renderer and post their tray work to the main thread too.

use crate::icons::{self, IconData, Kind, Style};
use crate::settings::Settings;
use serde_json::Value;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Wry};

/// The tray icons and menu items. Main thread only (see the module note).
pub struct Tray {
    icons: Vec<(Kind, TrayIcon)>,
    open: MenuItem<Wry>,
    settings: MenuItem<Wry>,
    /// "Zkontrolovat aktualizace… / Aktualizovat na …" (crate::updates).
    update: MenuItem<Wry>,
    quit: MenuItem<Wry>,
}

/// Icon pixels (RGBA, side length) and tooltips that changed, per icon index; None = unchanged.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct TrayUpdate {
    pub icons: [Option<(Vec<u8>, u32)>; 3],
    pub tips: [Option<String>; 3],
}

impl TrayUpdate {
    pub fn is_empty(&self) -> bool {
        self.icons.iter().all(Option::is_none) && self.tips.iter().all(Option::is_none)
    }
    /// A newer update replaces what it changes and keeps the rest of the older one.
    fn merge(&mut self, newer: TrayUpdate) {
        for (old, new) in self.icons.iter_mut().zip(newer.icons) {
            if new.is_some() {
                *old = new;
            }
        }
        for (old, new) in self.tips.iter_mut().zip(newer.tips) {
            if new.is_some() {
                *old = new;
            }
        }
    }
    /// Hands the changes to the shell (on the main thread).
    pub fn apply_to(self, sink: &mut impl TraySink) {
        for (i, icon) in self.icons.into_iter().enumerate() {
            if let Some((pixels, size)) = icon {
                sink.set_icon(i, pixels, size);
            }
        }
        for (i, tip) in self.tips.into_iter().enumerate() {
            if let Some(tip) = tip {
                sink.set_tooltip(i, &tip);
            }
        }
    }
}

/// Where a [`TrayUpdate`] goes: the real [`Tray`], or a recorder in tests.
pub trait TraySink {
    fn set_icon(&mut self, index: usize, pixels: Vec<u8>, size: u32);
    fn set_tooltip(&mut self, index: usize, tip: &str);
}

/// Renders the icons and remembers what the shell already shows. No Tauri calls.
pub struct TrayRenderer {
    pixels: [Vec<u8>; 3],
    tips: [String; 3],
    size: u32,
    dark: bool,
    checked: Instant,
    /// Icon renders that changed pixels / all renders (diagnostics in the report).
    pub pushed: u64,
    pub rendered: u64,
}

impl TrayRenderer {
    pub fn new(size: u32, dark: bool) -> TrayRenderer {
        TrayRenderer {
            pixels: Default::default(),
            tips: Default::default(),
            size,
            dark,
            checked: Instant::now(),
            pushed: 0,
            rendered: 0,
        }
    }

    /// Forget what the shell shows, so the next render pushes everything (after a settings change).
    pub fn reset(&mut self) {
        self.pixels = Default::default();
        self.tips = Default::default();
    }

    pub fn render(&mut self, snapshot: &Value, settings: &Settings) -> TrayUpdate {
        if self.checked.elapsed() >= Duration::from_secs(2) {
            self.checked = Instant::now();
            let size = crate::platform::tray_icon_size();
            let dark = crate::platform::taskbar_dark();
            if size != self.size || dark != self.dark {
                self.size = size;
                self.dark = dark;
                self.pixels = Default::default();
            }
        }
        let data = IconData::from_snapshot(snapshot);
        let style = Style {
            size: self.size,
            dark_taskbar: self.dark,
            temperature_number: settings.temperature_number,
        };
        let mut update = TrayUpdate::default();
        for kind in icons::KINDS {
            let i = index(kind);
            let pixels = icons::render(kind, &data, style);
            self.rendered += 1;
            if pixels != self.pixels[i] {
                update.icons[i] = Some((pixels.clone(), self.size));
                self.pixels[i] = pixels;
                self.pushed += 1;
            }
            let tip = tooltip(kind, &data, snapshot, settings.en());
            if tip != self.tips[i] {
                update.tips[i] = Some(tip.clone());
                self.tips[i] = tip;
            }
        }
        update
    }
}

/// Shared between the sampler and the main thread. Neither lock is ever held across a Tauri call.
pub struct TrayShared {
    renderer: Mutex<TrayRenderer>,
    /// The merged update the queued main-thread task will apply; Some = a task is queued.
    pending: Mutex<Option<TrayUpdate>>,
}

impl TrayShared {
    pub fn new(renderer: TrayRenderer) -> TrayShared {
        TrayShared {
            renderer: Mutex::new(renderer),
            pending: Mutex::new(None),
        }
    }

    /// Sampler side: render and merge into the mailbox. True when the caller must post one
    /// main-thread task that calls [`take`](Self::take) (none is queued yet); it never waits.
    pub fn sample(&self, snapshot: &Value, settings: &Settings) -> bool {
        let update = match self.renderer.lock() {
            Ok(mut r) => r.render(snapshot, settings),
            Err(_) => return false,
        };
        if update.is_empty() {
            return false;
        }
        let Ok(mut pending) = self.pending.lock() else {
            return false;
        };
        match pending.as_mut() {
            Some(queued) => {
                queued.merge(update);
                false
            }
            None => {
                *pending = Some(update);
                true
            }
        }
    }

    /// Main-thread side: the newest merged update (and the right to schedule the next task).
    pub fn take(&self) -> Option<TrayUpdate> {
        self.pending.lock().ok()?.take()
    }

    pub fn reset(&self) {
        if let Ok(mut r) = self.renderer.lock() {
            r.reset();
        }
    }

    /// (icon updates pushed, renders) for diagnostics.
    pub fn counters(&self) -> (u64, u64) {
        self.renderer
            .lock()
            .map(|r| (r.pushed, r.rendered))
            .unwrap_or((0, 0))
    }
}

fn labels(en: bool) -> [&'static str; 3] {
    if en {
        ["Open Thermo", "Settings…", "Quit Thermo"]
    } else {
        ["Otevřít Thermo", "Nastavení…", "Ukončit Thermo"]
    }
}

fn index(kind: Kind) -> usize {
    match kind {
        Kind::Temperature => 0,
        Kind::Load => 1,
        Kind::Cores => 2,
    }
}

fn pct(v: Option<f64>) -> String {
    v.filter(|x| x.is_finite() && *x >= 0.0)
        .map(|x| format!("{x:.1} %"))
        .unwrap_or_else(|| "—".into())
}

fn temp(v: Option<f64>) -> String {
    v.filter(|x| x.is_finite())
        .map(|x| format!("{x:.0} °C"))
        .unwrap_or_else(|| "—".into())
}

/// Tooltips with the numbers, like the Mac status item tooltip (Windows limit: 127 characters).
fn tooltip(kind: Kind, d: &IconData, s: &Value, en: bool) -> String {
    let tr = |cs: &str, en_text: &str| {
        if en {
            en_text.to_string()
        } else {
            cs.to_string()
        }
    };
    let text = match kind {
        Kind::Temperature => {
            let cpu = s["cpuTemperature"].as_f64();
            let gpu = s["gpuTemperature"].as_f64();
            let hot = s["gpuHotspotTemperature"].as_f64();
            let mut lines = vec![tr("Teplota ", "Temperature ") + &temp(d.hottest)];
            lines.push(format!(
                "GPU {}{}",
                temp(gpu),
                hot.map(|h| format!(" · hotspot {}", temp(Some(h))))
                    .unwrap_or_default()
            ));
            lines.push(match cpu {
                Some(c) => format!("CPU {}", temp(Some(c))),
                None => tr("CPU: čidlo nedostupné", "CPU: sensor unavailable"),
            });
            lines.push(tr(
                "sloupec = průměr 10 s, posledních 50 s",
                "column = 10 s average, last 50 s",
            ));
            lines.join("\n")
        }
        Kind::Load => format!("CPU {} · GPU {}", pct(d.cpu), pct(d.gpu)),
        Kind::Cores => {
            let mut parts = Vec::new();
            let mut busiest: Option<(usize, f64)> = None;
            for (name, cores) in &d.groups {
                let values: Vec<f64> = cores.iter().filter_map(|c| c.1).collect();
                for (id, v) in cores {
                    if let Some(v) = v {
                        if busiest.is_none_or(|b| *v > b.1) {
                            busiest = Some((*id, *v));
                        }
                    }
                }
                let avg =
                    (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64);
                parts.push(format!("{name} {}", pct(avg)));
            }
            let mut text = tr("Jádra: ", "Cores: ") + &parts.join(" · ");
            if let Some((id, v)) = busiest {
                text += &format!(
                    "\n{}{}: {}",
                    tr("Nejvyšší jádro ", "Busiest core "),
                    id + 1,
                    pct(Some(v))
                );
            }
            text += &tr(
                "\nsloupec = 1 logické CPU, teď",
                "\ncolumn = 1 logical CPU, now",
            );
            text
        }
    };
    text.chars().take(127).collect()
}

impl Tray {
    pub fn create(app: &AppHandle, settings: &Settings) -> tauri::Result<Tray> {
        let [o, s, q] = labels(settings.en());
        let open = MenuItem::with_id(app, "open", o, true, None::<&str>)?;
        let settings_item = MenuItem::with_id(app, "settings", s, true, None::<&str>)?;
        let update = MenuItem::with_id(
            app,
            "update",
            crate::updates::menu_title(settings.en()),
            true,
            None::<&str>,
        )?;
        let quit = MenuItem::with_id(app, "quit", q, true, None::<&str>)?;
        let separator = PredefinedMenuItem::separator(app)?;
        let menu = Menu::with_items(app, &[&open, &settings_item, &update, &separator, &quit])?;
        let size = crate::platform::tray_icon_size();
        let dark = crate::platform::taskbar_dark();
        let mut icons = Vec::new();
        for kind in icons::KINDS {
            let style = Style {
                size,
                dark_taskbar: dark,
                temperature_number: settings.temperature_number,
            };
            let pixels = icons::render(kind, &IconData::default(), style);
            let id = match kind {
                Kind::Temperature => "thermo-temperature",
                Kind::Load => "thermo-load",
                Kind::Cores => "thermo-cores",
            };
            let built = TrayIconBuilder::with_id(id)
                .icon(Image::new_owned(pixels, size, size))
                .tooltip("Thermo")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        position,
                        rect,
                        ..
                    } = event
                    {
                        crate::ui::toggle_flyout(tray.app_handle(), position, rect);
                    }
                })
                .build(app);
            match built {
                Ok(icon) => {
                    let _ = icon.set_visible(visible(kind, settings));
                    icons.push((kind, icon));
                }
                // No shell notification area (for example a service session): keep rendering anyway.
                Err(e) => crate::log(&format!("tray icon {id} unavailable: {e}")),
            }
        }
        Ok(Tray {
            icons,
            open,
            settings: settings_item,
            update,
            quit,
        })
    }

    pub fn icon_count(&self) -> usize {
        self.icons.len()
    }

    /// Settings changed: visibility, menu language (main thread; the renderer is reset separately).
    pub fn apply(&mut self, settings: &Settings) {
        let [o, s, q] = labels(settings.en());
        let _ = self.open.set_text(o);
        let _ = self.settings.set_text(s);
        let _ = self.quit.set_text(q);
        let _ = self
            .update
            .set_text(crate::updates::menu_title(settings.en()));
        for (kind, icon) in &self.icons {
            let _ = icon.set_visible(visible(*kind, settings));
        }
    }

    /// The update menu item follows the update control's state (main thread).
    pub fn set_update_title(&self, text: &str) {
        let _ = self.update.set_text(text);
    }

    fn icon(&self, index: usize) -> Option<&TrayIcon> {
        let kind = icons::KINDS
            .into_iter()
            .find(|k| self::index(*k) == index)?;
        self.icons
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, icon)| icon)
    }
}

impl TraySink for Tray {
    fn set_icon(&mut self, index: usize, pixels: Vec<u8>, size: u32) {
        if let Some(icon) = self.icon(index) {
            let _ = icon.set_icon(Some(Image::new_owned(pixels, size, size)));
        }
    }
    fn set_tooltip(&mut self, index: usize, tip: &str) {
        if let Some(icon) = self.icon(index) {
            let _ = icon.set_tooltip(Some(tip));
        }
    }
}

fn visible(kind: Kind, s: &Settings) -> bool {
    match kind {
        Kind::Temperature => s.tray_temperature,
        Kind::Load => s.tray_load,
        Kind::Cores => s.tray_cores,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::DataSource;
    use std::sync::mpsc::{channel, Sender};
    use std::sync::Arc;

    type Task = Box<dyn FnOnce() + Send>;

    #[derive(Default)]
    struct Recorder {
        icons: [Option<Vec<u8>>; 3],
        tips: [Option<String>; 3],
        calls: usize,
    }

    impl TraySink for Recorder {
        fn set_icon(&mut self, index: usize, pixels: Vec<u8>, _size: u32) {
            self.icons[index] = Some(pixels);
            self.calls += 1;
        }
        fn set_tooltip(&mut self, index: usize, tip: &str) {
            self.tips[index] = Some(tip.to_string());
            self.calls += 1;
        }
    }

    /// A stand-in for the Tauri event loop: one thread running posted tasks in order.
    fn main_thread() -> Sender<Task> {
        let (tx, rx) = channel::<Task>();
        std::thread::spawn(move || {
            for task in rx {
                task();
            }
        });
        tx
    }

    fn snapshots(n: usize) -> Vec<Value> {
        let mut sim = crate::sim::Simulator::new();
        sim.set_rate(4);
        (0..n).map(|_| sim.next()).collect()
    }

    /// Review finding 6. The main thread is busy holding the tray (as a settings change applying
    /// menu texts and visibility does), and stays blocked until released. Meanwhile the sampler
    /// keeps rendering at its rate and a settings change arrives through the async command path:
    /// both must finish without the main thread, with a single coalesced main-thread task queued.
    /// After release the tray shows the newest pixels and tooltips.
    #[test]
    fn sampler_and_settings_never_wait_for_the_main_thread() {
        let shared = Arc::new(TrayShared::new(TrayRenderer::new(16, true)));
        let tray = Arc::new(Mutex::new(Recorder::default()));
        let settings = Arc::new(Mutex::new(Settings::default()));
        let main = main_thread();
        let (holding_tx, holding) = channel();
        let (release, release_rx) = channel::<()>();
        {
            let tray = tray.clone();
            main.send(Box::new(move || {
                let _held = tray.lock().unwrap();
                holding_tx.send(()).unwrap();
                release_rx.recv().unwrap();
            }))
            .unwrap();
        }
        holding.recv().unwrap();

        let frames = snapshots(12);
        let last = frames.last().unwrap().clone();
        let (done_tx, done) = channel();
        {
            let (shared, tray, settings, main) =
                (shared.clone(), tray.clone(), settings.clone(), main.clone());
            std::thread::spawn(move || {
                let mut posted = 0;
                for (i, frame) in frames.iter().enumerate() {
                    let s = settings.lock().unwrap().clone();
                    if shared.sample(frame, &s) {
                        posted += 1;
                        let (shared, tray) = (shared.clone(), tray.clone());
                        main.send(Box::new(move || {
                            if let Some(u) = shared.take() {
                                u.apply_to(&mut *tray.lock().unwrap());
                            }
                        }))
                        .unwrap();
                    }
                    if i == 5 {
                        // set_settings: language and icon variant, off the main thread.
                        let mut guard = settings.lock().unwrap();
                        *guard = guard.merged(
                            &serde_json::json!({"language": "en", "temperatureNumber": true}),
                        );
                        drop(guard);
                        shared.reset();
                    }
                }
                done_tx.send(posted).unwrap();
            });
        }
        let posted = done
            .recv_timeout(Duration::from_secs(5))
            .expect("the sampler or the settings change waited for the blocked main thread");
        assert_eq!(posted, 1, "one coalesced main-thread task while it is busy");
        release.send(()).unwrap();
        let (synced_tx, synced) = channel();
        main.send(Box::new(move || synced_tx.send(()).unwrap()))
            .unwrap();
        synced.recv_timeout(Duration::from_secs(5)).unwrap();

        // The tray got exactly what a fresh renderer makes of the newest frame.
        let s = settings.lock().unwrap().clone();
        let mut fresh = TrayRenderer::new(16, true);
        let want = fresh.render(&last, &s);
        let got = tray.lock().unwrap();
        for i in 0..3 {
            assert_eq!(
                got.icons[i].as_ref(),
                want.icons[i].as_ref().map(|(p, _)| p),
                "icon {i}"
            );
            assert_eq!(got.tips[i], want.tips[i], "tip {i}");
        }
        assert!(got.tips[1].as_deref().unwrap().starts_with("CPU"));
        assert!(
            got.tips[2].as_deref().unwrap().starts_with("Cores"),
            "English after the change"
        );
        assert!(shared.take().is_none());
    }

    /// Negative control for the harness above: the phase 1 pattern (sampler holds the tray while
    /// a call waits for the main thread, main thread waits for the tray) is caught as a deadlock.
    #[test]
    fn harness_detects_the_old_lock_across_dispatch_pattern() {
        let tray = Arc::new(Mutex::new(Recorder::default()));
        let main = main_thread();
        let (sampler_holds_tx, sampler_holds) = channel();
        let (outcome_tx, outcome) = channel();
        {
            let (tray, main) = (tray.clone(), main.clone());
            std::thread::spawn(move || {
                let _held = tray.lock().unwrap(); // old sampler: state.tray.lock() …
                sampler_holds_tx.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(50));
                let (reply_tx, reply) = channel();
                main.send(Box::new(move || {
                    let _ = reply_tx.send(());
                }))
                .unwrap(); // … set_icon: run_on_main_thread
                let finished = reply.recv_timeout(Duration::from_millis(500)).is_ok(); // … rx.recv()
                outcome_tx.send(finished).unwrap();
            });
        }
        sampler_holds.recv().unwrap();
        let tray2 = tray.clone();
        // old set_settings: sync command on the main thread, waits for the tray lock.
        main.send(Box::new(move || drop(tray2.lock().unwrap())))
            .unwrap();
        assert!(
            !outcome.recv().unwrap(),
            "lock held across a waiting main-thread call deadlocks"
        );
    }

    /// Stress: repeated language / icon-variant / visibility changes while sampling, with the main
    /// thread also applying settings (holding the tray) between drains. Everything must finish and
    /// at most one drain task may ever be queued.
    #[test]
    fn repeated_settings_changes_while_sampling() {
        let shared = Arc::new(TrayShared::new(TrayRenderer::new(16, true)));
        let tray = Arc::new(Mutex::new(Recorder::default()));
        let main = main_thread();
        let queued = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let frames = snapshots(400);
        let (done_tx, done) = channel();
        {
            let (shared, tray, main, queued) =
                (shared.clone(), tray.clone(), main.clone(), queued.clone());
            std::thread::spawn(move || {
                let mut settings = Settings::default();
                for (i, frame) in frames.iter().enumerate() {
                    if i % 7 == 0 {
                        let en = i % 14 == 0;
                        settings = settings.merged(&serde_json::json!({
                            "language": if en { "en" } else { "cs" },
                            "temperatureNumber": i % 21 == 0,
                            "trayCores": i % 28 != 0,
                        }));
                        shared.reset();
                        let tray = tray.clone();
                        main.send(Box::new(move || {
                            let _held = tray.lock().unwrap();
                            std::thread::sleep(Duration::from_micros(300));
                        }))
                        .unwrap();
                    }
                    if shared.sample(frame, &settings) {
                        assert_eq!(queued.fetch_add(1, std::sync::atomic::Ordering::SeqCst), 0);
                        let (shared, tray, queued) = (shared.clone(), tray.clone(), queued.clone());
                        main.send(Box::new(move || {
                            queued.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                            if let Some(u) = shared.take() {
                                u.apply_to(&mut *tray.lock().unwrap());
                            }
                        }))
                        .unwrap();
                    }
                }
                done_tx.send(()).unwrap();
            });
        }
        done.recv_timeout(Duration::from_secs(20))
            .expect("sampling stalled");
        let (synced_tx, synced) = channel();
        main.send(Box::new(move || synced_tx.send(()).unwrap()))
            .unwrap();
        synced.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(tray.lock().unwrap().calls > 0);
    }

    #[test]
    fn updates_merge_newest_wins() {
        let mut a = TrayUpdate::default();
        a.icons[0] = Some((vec![1], 16));
        a.tips[2] = Some("old".into());
        let mut b = TrayUpdate::default();
        b.icons[0] = Some((vec![2], 16));
        b.tips[1] = Some("x".into());
        a.merge(b);
        assert_eq!(a.icons[0], Some((vec![2], 16)));
        assert_eq!(a.tips[1].as_deref(), Some("x"));
        assert_eq!(a.tips[2].as_deref(), Some("old"));
    }
}
