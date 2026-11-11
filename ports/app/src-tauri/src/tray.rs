//! Three notification-area icons (temperature, CPU/GPU ring, all cores), each re-rendered at the
//! sample rate and handed to the shell only when its pixels change. Left click opens the flyout,
//! right click the menu (Otevřít Thermo, Nastavení…, Ukončit Thermo).

use crate::icons::{self, IconData, Kind, Style};
use crate::settings::Settings;
use serde_json::Value;
use std::time::{Duration, Instant};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Wry};

pub struct Tray {
    icons: Vec<(Kind, TrayIcon)>,
    pixels: [Vec<u8>; 3],
    tips: [String; 3],
    size: u32,
    dark: bool,
    checked: Instant,
    open: MenuItem<Wry>,
    settings: MenuItem<Wry>,
    quit: MenuItem<Wry>,
    /// Icon renders that changed pixels / all renders (diagnostics in the report).
    pub pushed: u64,
    pub rendered: u64,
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
    v.filter(|x| x.is_finite() && *x >= 0.0).map(|x| format!("{x:.1} %")).unwrap_or_else(|| "—".into())
}

fn temp(v: Option<f64>) -> String {
    v.filter(|x| x.is_finite()).map(|x| format!("{x:.0} °C")).unwrap_or_else(|| "—".into())
}

/// Tooltips with the numbers, like the Mac status item tooltip (Windows limit: 127 characters).
fn tooltip(kind: Kind, d: &IconData, s: &Value, en: bool) -> String {
    let tr = |cs: &str, en_text: &str| if en { en_text.to_string() } else { cs.to_string() };
    let text = match kind {
        Kind::Temperature => {
            let cpu = s["cpuTemperature"].as_f64();
            let gpu = s["gpuTemperature"].as_f64();
            let hot = s["gpuHotspotTemperature"].as_f64();
            let mut lines = vec![tr("Teplota ", "Temperature ") + &temp(d.hottest)];
            lines.push(format!("GPU {}{}", temp(gpu), hot.map(|h| format!(" · hotspot {}", temp(Some(h)))).unwrap_or_default()));
            lines.push(match cpu {
                Some(c) => format!("CPU {}", temp(Some(c))),
                None => tr("CPU: čidlo nedostupné", "CPU: sensor unavailable"),
            });
            lines.push(tr("sloupec = průměr 10 s, posledních 50 s", "column = 10 s average, last 50 s"));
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
                let avg = (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64);
                parts.push(format!("{name} {}", pct(avg)));
            }
            let mut text = tr("Jádra: ", "Cores: ") + &parts.join(" · ");
            if let Some((id, v)) = busiest {
                text += &format!("\n{}{}: {}", tr("Nejvyšší jádro ", "Busiest core "), id + 1, pct(Some(v)));
            }
            text += &tr("\nsloupec = 1 logické CPU, teď", "\ncolumn = 1 logical CPU, now");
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
        let quit = MenuItem::with_id(app, "quit", q, true, None::<&str>)?;
        let separator = PredefinedMenuItem::separator(app)?;
        let menu = Menu::with_items(app, &[&open, &settings_item, &separator, &quit])?;
        let size = crate::platform::tray_icon_size();
        let dark = crate::platform::taskbar_dark();
        let mut icons = Vec::new();
        for kind in icons::KINDS {
            let style = Style { size, dark_taskbar: dark, temperature_number: settings.temperature_number };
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
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, position, rect, .. } = event {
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
            pixels: Default::default(),
            tips: Default::default(),
            size,
            dark,
            checked: Instant::now(),
            open,
            settings: settings_item,
            quit,
            pushed: 0,
            rendered: 0,
        })
    }

    pub fn icon_count(&self) -> usize {
        self.icons.len()
    }

    /// Settings changed: visibility, menu language, temperature icon variant.
    pub fn apply(&mut self, settings: &Settings) {
        let [o, s, q] = labels(settings.en());
        let _ = self.open.set_text(o);
        let _ = self.settings.set_text(s);
        let _ = self.quit.set_text(q);
        for (kind, icon) in &self.icons {
            let _ = icon.set_visible(visible(*kind, settings));
        }
        self.pixels = Default::default();
        self.tips = Default::default();
    }

    pub fn update(&mut self, snapshot: &Value, settings: &Settings) {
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
        let style = Style { size: self.size, dark_taskbar: self.dark, temperature_number: settings.temperature_number };
        for kind in icons::KINDS {
            let i = index(kind);
            let pixels = icons::render(kind, &data, style);
            self.rendered += 1;
            let tip = tooltip(kind, &data, snapshot, settings.en());
            let icon = self.icons.iter().find(|(k, _)| *k == kind).map(|(_, icon)| icon);
            if pixels != self.pixels[i] {
                if let Some(icon) = icon {
                    let _ = icon.set_icon(Some(Image::new_owned(pixels.clone(), self.size, self.size)));
                }
                self.pixels[i] = pixels;
                self.pushed += 1;
            }
            if tip != self.tips[i] {
                if let Some(icon) = icon {
                    let _ = icon.set_tooltip(Some(&tip));
                }
                self.tips[i] = tip;
            }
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
