//! `/run/thermo/status.json`: what the daemon says about itself every 2 s. Read by `thermo status`
//! / `thermo doctor` (any user: no secrets in it — the certificate pin is public by design) and by
//! the root updater's health check (pid, version, build, freshness).

use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SharingStatus {
    pub enabled: bool,
    pub listening: bool,
    pub bind: Option<String>,
    pub pin: Option<String>,
    pub fingerprint: Option<String>,
    pub host_id: Option<String>,
    pub connections: usize,
    pub sessions: usize,
    pub accounts: usize,
    pub published: u64,
    pub invalid_snapshots: u64,
    pub last_error: Option<String>,
}

/// Missing fields read as defaults: a status written by an older or newer daemon still loads (the
/// health check compares pid, version, build and freshness only).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DaemonStatus {
    pub schema: u32,
    pub version: String,
    pub build: i64,
    pub pid: u32,
    /// Unix seconds.
    pub started_at: f64,
    pub updated_at: f64,
    pub host_name: String,
    pub os: String,
    pub kernel: Option<String>,
    pub cores: usize,
    /// Current sampling rate (live viewers get `hz`, otherwise `idle_hz`).
    pub sample_hz: u32,
    pub hz: u32,
    pub idle_hz: u32,
    pub samples: u64,
    pub live_viewers: bool,
    /// Sensor ids found (hwmon), GPU source, power sources and gaps — the collector inventory.
    pub sensors: Vec<String>,
    pub gaps: Vec<String>,
    pub gpu: Option<String>,
    pub power: Vec<String>,
    /// CPU time this daemon used since it started, seconds (utime + stime).
    pub cpu_seconds: f64,
    pub rss_bytes: u64,
    pub sharing: SharingStatus,
    pub simulate: bool,
    /// Last remote update request (peer address and what was answered).
    pub last_remote_update: Option<String>,
}

impl DaemonStatus {
    pub const SCHEMA: u32 = 1;

    pub fn load(path: &Path) -> Result<DaemonStatus, String> {
        let b = thermo_service::update::fsutil::read_bounded(path, 1 << 20)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        serde_json::from_slice(&b).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Atomic replace (tmp + rename in the same directory; /run is tmpfs, no fsync needed).
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let dir = path.parent().unwrap_or(Path::new("."));
        let tmp = dir.join(format!(".status.{}.tmp", std::process::id()));
        let mut bytes = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        bytes.push(b'\n');
        std::fs::write(&tmp, &bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644));
        }
        std::fs::rename(&tmp, path)
    }

    /// Seconds since the last write (None when the clock went backwards).
    pub fn age(&self, now: f64) -> Option<f64> {
        let a = now - self.updated_at;
        (a >= -1.0).then_some(a.max(0.0))
    }
}

/// CPU seconds and RSS of this process (`/proc/self/stat`), for the overhead line in the status.
pub fn self_usage() -> (f64, u64) {
    let hz = thermo_sys::linux::clock_ticks() as f64;
    let page = thermo_sys::linux::page_size();
    std::fs::read_to_string("/proc/self/stat")
        .ok()
        .and_then(|t| thermo_sys::linux::parse::pid_stat(&t))
        .map(|s| ((s.utime + s.stime) as f64 / hz, s.rss * page))
        .unwrap_or((0.0, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let d = std::env::temp_dir().join(format!("thermo-status-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let s = DaemonStatus {
            schema: 1,
            version: "0.18.0".into(),
            build: 121,
            pid: 42,
            updated_at: 100.0,
            ..Default::default()
        };
        s.save(&d.join("status.json")).unwrap();
        let l = DaemonStatus::load(&d.join("status.json")).unwrap();
        assert_eq!(l, s);
        assert_eq!(l.age(103.0), Some(3.0));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
