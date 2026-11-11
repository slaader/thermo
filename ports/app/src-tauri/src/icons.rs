//! Notification-area icons, rendered natively (tiny-skia → straight RGBA), equivalent to the three
//! Mac menu-bar items (`Sources/ThermoApp/StatusIcons.swift`, SPEC "Menu bar"):
//!
//! * temperature — 5 history columns × 10 s on a fixed 40–100 °C scale (oldest left). Windows tray
//!   icons are square (16 px at 100 %, 32 px at 200 %); the Mac draws the number *beside* the
//!   columns in a 66 pt wide item. Both do not fit a 16 px square legibly, so the columns are the
//!   default (the primary element) and Settings offers a "number" variant that shows the current
//!   temperature as large 7-segment digits instead. The number is always in the tooltip.
//! * load — CPU/GPU ring: right half CPU (purple, from 12 to 6 o'clock), left half GPU (teal, from
//!   6 to 12 o'clock), each on its own 0–100 % scale. A missing value is a dotted half, not 0 %.
//! * cores — one column per logical CPU in stable topology order. With several core groups each
//!   group gets its own row (CCD 0 above CCD 1, a gap between them): 12 one-pixel columns fit a
//!   16 px icon, 24 do not. Never aggregates cores silently.

use serde_json::Value;
use tiny_skia::{Color, LineCap, Paint, PathBuilder, Pixmap, Rect, Stroke, StrokeDash, Transform};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Temperature,
    Load,
    Cores,
}

pub const KINDS: [Kind; 3] = [Kind::Temperature, Kind::Load, Kind::Cores];

/// What the icons need, extracted from a `SharedSnapshot` JSON value.
/// (logical CPU id, live load %) in topology order.
pub type Columns = Vec<(usize, Option<f64>)>;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct IconData {
    /// Last five 10 s history bins, oldest first, padded with None on the left.
    pub temps: [Option<f64>; 5],
    pub hottest: Option<f64>,
    pub cpu: Option<f64>,
    pub gpu: Option<f64>,
    /// Live load per core, grouped in topology order.
    pub groups: Vec<(String, Columns)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    pub size: u32,
    pub dark_taskbar: bool,
    pub temperature_number: bool,
}

fn finite(v: &Value) -> Option<f64> {
    v.as_f64().filter(|x| x.is_finite())
}

impl IconData {
    pub fn from_snapshot(s: &Value) -> IconData {
        let mut d = IconData::default();
        let history = s["history"].as_array().map(|a| a.as_slice()).unwrap_or(&[]);
        let tail = &history[history.len().saturating_sub(5)..];
        let pad = 5 - tail.len();
        for (i, bin) in tail.iter().enumerate() {
            d.temps[pad + i] = finite(&bin["temperature"]);
        }
        d.hottest = [finite(&s["cpuTemperature"]), finite(&s["gpuTemperature"])]
            .into_iter()
            .flatten()
            .reduce(f64::max);
        let cores = s["cores"].as_array().map(|a| a.as_slice()).unwrap_or(&[]);
        let live: Vec<Option<f64>> = cores.iter().map(|c| finite(&c["live"])).collect();
        if !live.is_empty() && live.iter().all(|v| v.is_some()) {
            d.cpu = Some(live.iter().flatten().sum::<f64>() / live.len() as f64);
        }
        d.gpu = finite(&s["gpu"]);
        if let Some(groups) = s["host"]["groups"].as_array() {
            for g in groups {
                let ids = g["ids"].as_array().map(|a| a.as_slice()).unwrap_or(&[]);
                let cols = ids
                    .iter()
                    .filter_map(|id| id.as_u64())
                    .map(|id| (id as usize, live.get(id as usize).copied().flatten()))
                    .collect();
                d.groups
                    .push((g["name"].as_str().unwrap_or("CPU").to_string(), cols));
            }
        }
        d
    }
}

// Mac palette (Views.swift `processPalette`): accent = purple CPU, gpuColor = teal, temperature = pink.
const CPU: (u8, u8, u8) = (133, 125, 255);
const GPU: (u8, u8, u8) = (26, 196, 209);
const TEMP: (u8, u8, u8) = (247, 99, 158);

struct Canvas {
    pm: Pixmap,
    neutral: (u8, u8, u8),
}

impl Canvas {
    fn color(rgb: (u8, u8, u8), alpha: f32) -> Color {
        Color::from_rgba8(
            rgb.0,
            rgb.1,
            rgb.2,
            (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
        )
    }
    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, rgb: (u8, u8, u8), alpha: f32) {
        if let Some(r) = Rect::from_xywh(x, y, w, h) {
            let mut p = Paint::default();
            p.set_color(Self::color(rgb, alpha));
            p.anti_alias = false;
            self.pm.fill_rect(r, &p, Transform::identity(), None);
        }
    }
    /// Arc from `start` sweeping `sweep` degrees clockwise on screen (0° = 12 o'clock).
    fn arc(
        &mut self,
        (cx, cy, r): (f32, f32, f32),
        (start, sweep): (f32, f32),
        width: f32,
        color: Color,
        dash: Option<f32>,
    ) {
        if sweep <= 0.0 {
            return;
        }
        let steps = ((sweep / 6.0).ceil() as usize).max(2);
        let mut pb = PathBuilder::new();
        for i in 0..=steps {
            let a = (start + sweep * i as f32 / steps as f32).to_radians();
            let (x, y) = (cx + r * a.sin(), cy - r * a.cos());
            if i == 0 {
                pb.move_to(x, y)
            } else {
                pb.line_to(x, y)
            }
        }
        let Some(path) = pb.finish() else { return };
        let mut p = Paint::default();
        p.set_color(color);
        p.anti_alias = true;
        let mut s = Stroke {
            width,
            line_cap: LineCap::Butt,
            ..Stroke::default()
        };
        if let Some(d) = dash {
            s.dash = StrokeDash::new(vec![d, d], 0.0);
        }
        self.pm
            .stroke_path(&path, &p, &s, Transform::identity(), None);
    }
    /// Straight (not premultiplied) RGBA, as `tauri::image::Image` expects.
    fn rgba(self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pm.pixels().len() * 4);
        for p in self.pm.pixels() {
            let c = p.demultiply();
            out.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
        }
        out
    }
}

/// Seven-segment digit in the box (x, y, w, h) with stroke `t`; pixel aligned for small sizes.
fn digit(c: &mut Canvas, ch: char, (x, y, w, h): (f32, f32, f32, f32), t: f32, rgb: (u8, u8, u8)) {
    // Segments: a top, b upper right, c lower right, d bottom, e lower left, f upper left, g middle.
    let on: &[u8] = match ch {
        '0' => b"abcdef",
        '1' => b"bc",
        '2' => b"abged",
        '3' => b"abgcd",
        '4' => b"fgbc",
        '5' => b"afgcd",
        '6' => b"afgedc",
        '7' => b"abc",
        '8' => b"abcdefg",
        '9' => b"abcdfg",
        '-' => b"g",
        _ => b"",
    };
    let mid = (y + (h - t) / 2.0).round();
    for s in on {
        match s {
            b'a' => c.rect(x, y, w, t, rgb, 1.0),
            b'd' => c.rect(x, y + h - t, w, t, rgb, 1.0),
            b'g' => c.rect(x, mid, w, t, rgb, 1.0),
            b'f' => c.rect(x, y, t, mid - y + t, rgb, 1.0),
            b'e' => c.rect(x, mid, t, y + h - mid, rgb, 1.0),
            b'b' => c.rect(x + w - t, y, t, mid - y + t, rgb, 1.0),
            b'c' => c.rect(x + w - t, mid, t, y + h - mid, rgb, 1.0),
            _ => {}
        }
    }
}

pub fn render(kind: Kind, d: &IconData, style: Style) -> Vec<u8> {
    let s = style.size.clamp(16, 256);
    let mut c = Canvas {
        pm: Pixmap::new(s, s).expect("icon size"),
        neutral: if style.dark_taskbar {
            (255, 255, 255)
        } else {
            (26, 26, 26)
        },
    };
    let n = c.neutral;
    let sf = s as f32;
    let unit = (s / 16).max(1) as f32; // 1 px at 100 %, 2 px at 200 %
    let track = if style.dark_taskbar { 0.18 } else { 0.14 };
    match kind {
        Kind::Temperature if style.temperature_number => {
            let text = match d.hottest {
                Some(t) if t >= 99.5 => "99".to_string(),
                Some(t) => format!("{:02.0}", t.max(0.0)),
                None => "--".to_string(),
            };
            let thick = (sf / 8.0).floor().max(2.0);
            let w = ((sf - 3.0 * unit) / 2.0).floor();
            let h = sf - 2.0 * unit;
            let rgb = if d.hottest.is_some() {
                n
            } else {
                (128, 128, 128)
            };
            for (i, ch) in text.chars().take(2).enumerate() {
                digit(
                    &mut c,
                    ch,
                    (unit + i as f32 * (w + unit), unit, w, h),
                    thick,
                    rgb,
                );
            }
        }
        Kind::Temperature => {
            let gap = unit;
            let cw = ((sf - 2.0 * unit + gap) / 5.0).floor() - gap;
            let total = cw * 5.0 + gap * 4.0;
            let x0 = ((sf - total) / 2.0).floor();
            let h = sf - 2.0 * unit;
            for (i, t) in d.temps.iter().enumerate() {
                let x = x0 + i as f32 * (cw + gap);
                c.rect(x, unit, cw, h, n, track);
                if let Some(t) = t {
                    let v = (((t - 40.0) / 60.0).clamp(0.0, 1.0) as f32 * h)
                        .round()
                        .max(1.0);
                    c.rect(x, unit + h - v, cw, v, TEMP, 1.0);
                }
            }
        }
        Kind::Load => {
            let w = (sf * 0.15).max(2.2);
            let r = sf / 2.0 - w / 2.0 - sf / 32.0;
            let (cx, cy) = (sf / 2.0, sf / 2.0);
            for (value, rgb, start) in [(d.cpu, CPU, 0.0f32), (d.gpu, GPU, 180.0f32)] {
                match value {
                    Some(v) => {
                        c.arc(
                            (cx, cy, r),
                            (start, 180.0),
                            w,
                            Canvas::color(n, track),
                            None,
                        );
                        let sweep = (v.clamp(0.0, 100.0) as f32) * 1.8;
                        c.arc(
                            (cx, cy, r),
                            (start, sweep),
                            w,
                            Canvas::color(rgb, 1.0),
                            None,
                        );
                    }
                    None => c.arc(
                        (cx, cy, r),
                        (start, 180.0),
                        w,
                        Canvas::color(n, 0.45),
                        Some((sf / 16.0).max(1.0) * 1.4),
                    ),
                }
            }
        }
        Kind::Cores => {
            let groups: Vec<&Columns> = d
                .groups
                .iter()
                .map(|g| &g.1)
                .filter(|g| !g.is_empty())
                .collect();
            if groups.is_empty() {
                return c.rgba();
            }
            let avail = sf - 2.0 * unit;
            let widest = groups.iter().map(|g| g.len()).max().unwrap_or(1) as f32;
            // One row per group when the widest group fits at ≥ 1 px per column, else one row with
            // a gap between groups (never merges cores into one column).
            let stacked = groups.len() > 1 && widest <= avail;
            let rows: Vec<Vec<Option<f64>>> = if stacked {
                groups
                    .iter()
                    .map(|g| g.iter().map(|c| c.1).collect())
                    .collect()
            } else {
                vec![groups.iter().flat_map(|g| g.iter().map(|c| c.1)).collect()]
            };
            let row_gap = if stacked { 2.0 * unit } else { 0.0 };
            let row_h = ((avail - row_gap * (rows.len() as f32 - 1.0)) / rows.len() as f32).floor();
            for (ri, row) in rows.iter().enumerate() {
                let count = row.len() as f32;
                let mut col = (avail / count).floor().max(1.0);
                let gap = if col >= 3.0 { unit } else { 0.0 };
                col -= gap;
                let width = count * col + (count - 1.0) * gap;
                let x0 = ((sf - width) / 2.0).floor();
                let y0 = unit + ri as f32 * (row_h + row_gap);
                c.rect(x0, y0, width, row_h, n, track);
                for (i, v) in row.iter().enumerate() {
                    if let Some(v) = v {
                        let h = ((v.clamp(0.0, 100.0) / 100.0) as f32 * row_h).ceil();
                        c.rect(
                            x0 + i as f32 * (col + gap),
                            y0 + row_h - h,
                            col,
                            h,
                            CPU,
                            1.0,
                        );
                    }
                }
            }
        }
    }
    c.rgba()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> IconData {
        let cores: Vec<(usize, Option<f64>)> = (0..24)
            .map(|i| (i, Some(((i * 37) % 100) as f64)))
            .collect();
        IconData {
            temps: [Some(52.0), Some(58.0), Some(66.0), Some(71.0), Some(69.0)],
            hottest: Some(68.6),
            cpu: Some(37.0),
            gpu: Some(81.0),
            groups: vec![
                ("CCD 0".into(), cores[..12].to_vec()),
                ("CCD 1".into(), cores[12..].to_vec()),
            ],
        }
    }

    /// Renders every icon at 16/20/24/32 px on dark and light taskbars and writes PNG fixtures
    /// (THERMO_ICON_DIR) for review. Checks the 1-pixel transparent border the Mac test also checks.
    #[test]
    fn fixtures_render_and_keep_padding() {
        let dir = std::env::var("THERMO_ICON_DIR").ok();
        let mut empty = data();
        empty.gpu = None;
        empty.hottest = None;
        empty.temps = [None, None, Some(60.0), None, Some(64.0)];
        for (label, d) in [("data", data()), ("missing", empty)] {
            for size in [16u32, 20, 24, 32] {
                for dark in [true, false] {
                    for (kind, number) in [
                        (Kind::Temperature, false),
                        (Kind::Temperature, true),
                        (Kind::Load, false),
                        (Kind::Cores, false),
                    ] {
                        let px = render(
                            kind,
                            &d,
                            Style {
                                size,
                                dark_taskbar: dark,
                                temperature_number: number,
                            },
                        );
                        assert_eq!(px.len(), (size * size * 4) as usize);
                        if kind != Kind::Load {
                            for y in 0..size {
                                for x in 0..size {
                                    if x == 0 || y == 0 || x == size - 1 || y == size - 1 {
                                        assert_eq!(
                                            px[((y * size + x) * 4 + 3) as usize],
                                            0,
                                            "{kind:?} {size} border"
                                        );
                                    }
                                }
                            }
                        }
                        if let Some(dir) = &dir {
                            let mut pm = Pixmap::new(size, size).unwrap();
                            for (i, p) in pm.pixels_mut().iter_mut().enumerate() {
                                let q = &px[i * 4..i * 4 + 4];
                                *p = tiny_skia::ColorU8::from_rgba(q[0], q[1], q[2], q[3])
                                    .premultiply();
                            }
                            let name = format!(
                                "{dir}/{label}-{:?}{}-{size}-{}.png",
                                kind,
                                if number { "Number" } else { "" },
                                if dark { "dark" } else { "light" }
                            );
                            pm.save_png(name).unwrap();
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn data_from_snapshot() {
        let mut sim = crate::sim::Simulator::new();
        let s = crate::source::DataSource::next(&mut sim);
        let d = IconData::from_snapshot(&s);
        assert_eq!(d.groups.len(), 2);
        assert_eq!(d.groups[1].1[0].0, 12);
        assert!(d.cpu.is_some() && d.gpu.is_some());
        assert!(d.temps.iter().all(|t| t.is_some()));
        assert_eq!(d.hottest, s["gpuTemperature"].as_f64());
    }
}
