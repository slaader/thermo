//! Per-user settings, `%APPDATA%\cz.sgdovin.Thermo\settings.json` (Tauri's app config dir).
//! Login item state is not stored here: the autostart plugin reads it from the HKCU Run key.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

/// Default of [`Settings::send_extended_sources`]: false while Macs before 0.15 may view this PC. The
/// coordinator flips it once every Mac is updated.
pub const SEND_EXTENDED_SOURCES: bool = false;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// "cs" (default, like the Mac) or "en".
    pub language: String,
    /// This PC's sample rate: 4, 2 or 1 Hz.
    pub sample_hz: u32,
    /// Dashboard rolling window: 1, 5, 10 or 30 s.
    pub window_seconds: u32,
    /// Mica backdrop and translucent cards (Mac `glassDisabled` inverted).
    pub glass: bool,
    pub tray_temperature: bool,
    pub tray_load: bool,
    pub tray_cores: bool,
    /// Temperature icon: current number instead of the five history columns.
    pub temperature_number: bool,
    /// "Měřit rozpad pořád": the scheduler trace runs even when nobody watches (Mac `traceAlways`).
    pub trace_always: bool,
    /// Send measured power (`source: "rapl+adl"`, `estimated: false`) and the WDDM GPU-memory budget
    /// (`gpuLimitSource: "wddm"`) to viewers. Off until every Mac runs Thermo 0.15: a 0.14 Mac rejects
    /// the whole snapshot with these values.
    pub send_extended_sources: bool,
    /// Host shown in the main window: "local" or a peer's host ID.
    pub selected_host: String,
    /// Settings → Updates (Mac 0.14): install a newer build found by the scheduled check without
    /// asking. Off by default. Read by the updater client too (`update::client::Settings`).
    pub auto_update: bool,
    /// "Let my other computers start an update here" (`remoteUpdates`). On by default.
    pub remote_updates: bool,
    /// "Let my other computers quit my processes here" (`remoteProcessControl`, the Mac's defaults
    /// key, Mac 0.17). Off by default: until it is on, every "signal" request is answered `disabled`.
    pub remote_process_control: bool,
    /// Feed URL override (`updateFeedURL`, https:// or file://); empty = the built-in feed
    /// (Config/UpdateFeedURL.txt + /windows/).
    #[serde(rename = "updateFeedURL")]
    pub update_feed_url: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            language: "cs".into(),
            sample_hz: 4,
            window_seconds: 10,
            glass: true,
            tray_temperature: true,
            tray_load: true,
            tray_cores: true,
            temperature_number: false,
            trace_always: false,
            send_extended_sources: SEND_EXTENDED_SOURCES,
            selected_host: "local".into(),
            auto_update: false,
            remote_updates: true,
            remote_process_control: false,
            update_feed_url: String::new(),
        }
    }
}

impl Settings {
    pub fn load(path: &PathBuf) -> Settings {
        std::fs::read(path)
            .ok()
            // A file saved by Notepad or PowerShell 5 starts with a UTF-8 BOM, which serde rejects.
            .map(|d| {
                d.strip_prefix(b"\xEF\xBB\xBF")
                    .map(<[u8]>::to_vec)
                    .unwrap_or(d)
            })
            .and_then(|d| serde_json::from_slice::<Settings>(&d).ok())
            .map(Settings::sanitized)
            .unwrap_or_default()
    }

    pub fn save(&self, path: &PathBuf) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(data) = serde_json::to_vec_pretty(self) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, data).is_ok() {
                let _ = std::fs::rename(&tmp, path);
            }
        }
    }

    /// Applies a partial JSON object from the front end; unknown keys are ignored.
    pub fn merged(&self, patch: &Value) -> Settings {
        let mut current = serde_json::to_value(self).unwrap_or(Value::Null);
        if let (Some(dst), Some(src)) = (current.as_object_mut(), patch.as_object()) {
            for (k, v) in src {
                if dst.contains_key(k) {
                    dst.insert(k.clone(), v.clone());
                }
            }
        }
        serde_json::from_value::<Settings>(current)
            .map(Settings::sanitized)
            .unwrap_or_else(|_| self.clone())
    }

    fn sanitized(mut self) -> Settings {
        if self.language != "en" {
            self.language = "cs".into();
        }
        self.sample_hz = crate::source::valid_rate(self.sample_hz);
        self.window_seconds = crate::source::valid_window(self.window_seconds);
        if self.selected_host != "local" && !thermo_wire::util::is_uuid(&self.selected_host) {
            self.selected_host = "local".into();
        }
        let feed = self.update_feed_url.trim();
        if !(feed.is_empty()
            || thermo_service::update::client::feed_url_ok(feed) && feed.len() <= 2048)
        {
            self.update_feed_url = String::new();
        }
        self
    }

    pub fn en(&self) -> bool {
        self.language == "en"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bom_is_tolerated() {
        let path =
            std::env::temp_dir().join(format!("thermo-settings-bom-{}.json", std::process::id()));
        std::fs::write(
            &path,
            b"\xEF\xBB\xBF{\"traceAlways\": true, \"language\": \"en\"}",
        )
        .unwrap();
        let s = Settings::load(&path);
        assert!(s.trace_always && s.en());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn merge_validates() {
        let s = Settings::default();
        let m = s.merged(
            &serde_json::json!({"sampleHz": 3, "windowSeconds": 30, "language": "de", "bogus": 1}),
        );
        assert_eq!(m.sample_hz, 4);
        assert_eq!(m.window_seconds, 30);
        assert_eq!(m.language, "cs");
        let m = s.merged(&serde_json::json!({"glass": false, "language": "en"}));
        assert!(!m.glass && m.en());
    }

    /// "Let my other computers quit my processes here": off by default, saved under the Mac's key.
    #[test]
    fn remote_process_control_is_off_by_default() {
        let s = Settings::default();
        assert!(!s.remote_process_control);
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["remoteProcessControl"], serde_json::json!(false));
        let on = s.merged(&serde_json::json!({"remoteProcessControl": true}));
        assert!(on.remote_process_control);
        // An older settings file without the key keeps it off.
        let old: Settings = serde_json::from_str(r#"{"language":"en"}"#).unwrap();
        assert!(!old.remote_process_control);
    }
}
