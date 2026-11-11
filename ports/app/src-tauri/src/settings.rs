//! Per-user settings, `%APPDATA%\cz.sgdovin.Thermo\settings.json` (Tauri's app config dir).
//! Login item state is not stored here: the autostart plugin reads it from the HKCU Run key.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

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
        }
    }
}

impl Settings {
    pub fn load(path: &PathBuf) -> Settings {
        std::fs::read(path)
            .ok()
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
        serde_json::from_value::<Settings>(current).map(Settings::sanitized).unwrap_or_else(|_| self.clone())
    }

    fn sanitized(mut self) -> Settings {
        if self.language != "en" {
            self.language = "cs".into();
        }
        self.sample_hz = crate::source::valid_rate(self.sample_hz);
        self.window_seconds = crate::source::valid_window(self.window_seconds);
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
    fn merge_validates() {
        let s = Settings::default();
        let m = s.merged(&serde_json::json!({"sampleHz": 3, "windowSeconds": 30, "language": "de", "bogus": 1}));
        assert_eq!(m.sample_hz, 4);
        assert_eq!(m.window_seconds, 30);
        assert_eq!(m.language, "cs");
        let m = s.merged(&serde_json::json!({"glass": false, "language": "en"}));
        assert!(!m.glass && m.en());
    }
}
