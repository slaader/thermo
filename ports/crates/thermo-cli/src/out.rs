//! Output helpers (Swift `Out` in `Sources/ThermoApp/Commands.swift`).
//!
//! JSON is written the way the Mac's `JSONSerialization` / `JSONEncoder` write it with
//! `[.sortedKeys, .prettyPrinted, .withoutEscapingSlashes]`: keys sorted at every level, two-space
//! indent, `"key" : value`, empty containers as `[\n\n]` / `{\n\n}`, integral doubles without a
//! fraction (`100`, not `100.0`), slashes not escaped. Keys are sorted here explicitly, so the order
//! does not depend on whether another crate in the build enabled serde_json's `preserve_order`.

use serde::Serialize;
use serde_json::Value;
use std::io::{self, Write};

/// Recursively rebuilds every object with its keys in sorted (byte) order.
pub fn sorted(v: Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut entries: Vec<(String, Value)> = m.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(entries.into_iter().map(|(k, v)| (k, sorted(v))).collect())
        }
        Value::Array(a) => Value::Array(a.into_iter().map(sorted).collect()),
        v => v,
    }
}

/// Swift `JSONSerialization` number style: integral doubles without a fraction.
fn number(n: &serde_json::Number) -> String {
    if let Some(f) = n.as_f64().filter(|_| n.is_f64()) {
        if f.is_finite() && f.fract() == 0.0 && f.abs() < 9.007_199_254_740_992e15 {
            return format!("{}", f as i64);
        }
    }
    n.to_string()
}

fn string(s: &str, out: &mut String) {
    // serde_json escapes exactly what JSON requires and never `/`.
    out.push_str(&serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into()));
}

fn write_pretty(v: &Value, indent: usize, out: &mut String) {
    let pad = |n: usize, out: &mut String| out.extend(std::iter::repeat_n(' ', n));
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&number(n)),
        Value::String(s) => string(s, out),
        Value::Array(a) => {
            out.push_str("[\n");
            if a.is_empty() {
                out.push('\n');
            }
            for (i, x) in a.iter().enumerate() {
                pad(indent + 2, out);
                write_pretty(x, indent + 2, out);
                if i + 1 < a.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            pad(indent, out);
            out.push(']');
        }
        Value::Object(m) => {
            out.push_str("{\n");
            if m.is_empty() {
                out.push('\n');
            }
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            for (i, k) in keys.iter().enumerate() {
                pad(indent + 2, out);
                string(k, out);
                out.push_str(" : ");
                write_pretty(&m[*k], indent + 2, out);
                if i + 1 < keys.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            pad(indent, out);
            out.push('}');
        }
    }
}

fn write_compact(v: &Value, out: &mut String) {
    match v {
        Value::Number(n) => out.push_str(&number(n)),
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_compact(x, out);
            }
            out.push(']');
        }
        Value::Object(m) => {
            out.push('{');
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                string(k, out);
                out.push(':');
                write_compact(&m[*k], out);
            }
            out.push('}');
        }
        v => write_pretty(v, 0, out),
    }
}

/// Pretty, sorted, Swift-style JSON document (no trailing newline).
pub fn pretty(v: &Value) -> String {
    let mut s = String::new();
    write_pretty(v, 0, &mut s);
    s
}

/// Compact sorted JSON — what the Mac's legacy flags (`--sensors`, `--sharing-info`, …) print.
pub fn compact(v: &Value) -> String {
    let mut s = String::new();
    write_compact(v, &mut s);
    s
}

pub fn to_value<T: Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

/// Aligned columns (Swift `Out.table`): every column but the last padded to its widest cell.
pub fn table(out: &mut dyn Write, rows: &[Vec<String>]) -> io::Result<()> {
    let n = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..n)
        .map(|c| {
            rows.iter()
                .map(|r| r.get(c).map_or(0, |s| s.chars().count()))
                .max()
                .unwrap_or(0)
        })
        .collect();
    for r in rows {
        let cells: Vec<String> = r
            .iter()
            .enumerate()
            .map(|(i, s)| {
                if i == r.len() - 1 {
                    s.clone()
                } else {
                    let fill = widths[i].saturating_sub(s.chars().count());
                    format!("{s}{}", " ".repeat(fill))
                }
            })
            .collect();
        writeln!(out, "{}", cells.join("  "))?;
    }
    Ok(())
}

pub const DASH: &str = "—";

/// Decimal GB (disks).
pub fn gb(b: Option<u64>) -> String {
    b.map_or(DASH.into(), |b| format!("{:.1} GB", b as f64 / 1e9))
}
/// Binary GB (memory, as the main window, Task Manager and Home Hub show it).
pub fn mem(b: Option<u64>) -> String {
    b.map_or(DASH.into(), |b| {
        format!("{:.1} GB", b as f64 / 1_073_741_824.0)
    })
}
pub fn pct(v: Option<f64>) -> String {
    v.filter(|v| v.is_finite())
        .map_or(DASH.into(), |v| format!("{v:.0} %"))
}
pub fn temp(v: Option<f64>) -> String {
    v.filter(|v| v.is_finite())
        .map_or(DASH.into(), |v| format!("{v:.0} °C"))
}
pub fn watts(v: Option<f64>) -> String {
    v.filter(|v| v.is_finite())
        .map_or(DASH.into(), |v| format!("{v:.1} W"))
}

/// `yyyy-MM-dd HH:mm:ss` in local time (Swift `Out.time`).
pub fn time(unix: f64) -> String {
    let offset = crate::platform::local_offset_seconds(unix);
    civil(unix + offset as f64)
}

/// `yyyy-MM-dd HH:mm:ss` of a Unix time already shifted to the wanted zone.
pub fn civil(t: f64) -> String {
    let secs = t.floor() as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let day = thermo_core::readings::utc_day(days as f64 * 86_400.0);
    format!(
        "{day} {:02}:{:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn swift_style() {
        let v = json!({"b": [], "a": {"y": 1.0, "x": 42.85000000000002, "z": {}}, "c": "a/b", "d": null});
        assert_eq!(
            pretty(&v),
            "{\n  \"a\" : {\n    \"x\" : 42.85000000000002,\n    \"y\" : 1,\n    \"z\" : {\n\n    }\n  },\n  \"b\" : [\n\n  ],\n  \"c\" : \"a/b\",\n  \"d\" : null\n}"
        );
        assert_eq!(
            compact(&v),
            r#"{"a":{"x":42.85000000000002,"y":1,"z":{}},"b":[],"c":"a/b","d":null}"#
        );
        assert_eq!(pretty(&json!([])), "[\n\n]");
    }

    #[test]
    fn civil_time() {
        assert_eq!(civil(0.0), "1970-01-01 00:00:00");
        assert_eq!(civil(1_762_870_000.0), "2025-11-11 14:06:40");
        assert_eq!(pct(Some(12.6)), "13 %");
        assert_eq!(mem(Some(8 << 30)), "8.0 GB");
        assert_eq!(gb(None), "—");
    }
}
