//! Per-user Thermo locations shared by the Windows/Linux app and the `thermo` CLI.
//!
//! | What | Windows | macOS (the Mac app's own paths) | Linux |
//! | --- | --- | --- | --- |
//! | Sharing (config.json, accounts.json, identity) | `%APPDATA%\Thermo\Sharing` | `~/Library/Application Support/Thermo/Sharing` | `$XDG_CONFIG_HOME/thermo/Sharing` |
//! | Minute files (`YYYY-MM-DD.jsonl`, UTC days, 8 kept) | `%LOCALAPPDATA%\Thermo\History` | `~/Library/Application Support/Thermo/History` | `$XDG_STATE_HOME/thermo/History` |
//!
//! The sharing directory roams with a Windows profile (it is small and identifies this host); the
//! minute files are machine data and stay local (`%LOCALAPPDATA%`), the Windows equivalent of the
//! Mac's non-synced Application Support. The app writes them; the CLI only reads them
//! (`MinuteStore::rows` / `collect_minute_lines`).

use std::path::PathBuf;

/// The private sharing directory ([`crate::private_files::PrivateDir`] root).
pub fn sharing_dir() -> Option<PathBuf> {
    crate::private_files::default_root()
}

/// Where this host's minute files live ([`crate::readings::MinuteStore`]).
pub fn history_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .map(|a| PathBuf::from(a).join("Thermo").join("History"))
            .or_else(|| sharing_dir().and_then(|s| s.parent().map(|p| p.join("History"))))
    }
    #[cfg(target_os = "macos")]
    {
        sharing_dir().and_then(|s| s.parent().map(|p| p.join("History")))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let base = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("state"))
            })?;
        Some(base.join("thermo").join("History"))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn history_is_named_history() {
        if let Some(p) = super::history_dir() {
            assert!(p.ends_with("History"), "{p:?}");
        }
    }
}
