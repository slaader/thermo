//! Updater settings: the feed and the trusted keys, both root-owned (Docs/UPDATES.md, "Linux").
//!
//! * Feed: `--feed <url>` (CLI only), else `feed = <url>` in `/etc/thermo/update.conf` (an admin's
//!   conffile, kept across upgrades), else `/usr/share/thermo/update-feed.txt` (the package's
//!   default: `Config/UpdateFeedURL.txt` + `/linux/`). `https://` or `file://`; a URL naming the
//!   entry point (`…/stable.json`) is accepted too.
//! * Keys: `/usr/share/thermo/keys/UpdatePublicKeys.txt` only — installed by the package, replaced
//!   only by a package that verified with the keys installed before it.
//! * `remote-updates = no` in `update.conf` makes the daemon answer another computer's "update"
//!   request with `disabled`.

use crate::layout::Layout;
use std::path::Path;
use thermo_core::update::linux_feed;
use thermo_service::update::fsutil::read_bounded;

#[derive(Debug, Clone)]
pub struct Settings {
    pub layout: Layout,
    /// Directory URL of the Linux feed (ends with "/"); None = not configured.
    pub feed: Option<String>,
    /// Where the feed came from (`--feed`, the conffile, the package default).
    pub feed_source: String,
    /// The configured feed is not a usable URL (`feed` is then None): check and apply refuse with
    /// this reason (exit 2); recovery does not need a feed.
    pub feed_problem: Option<String>,
    pub keys: Vec<String>,
    pub keys_problem: Option<String>,
    /// `update.conf` exists but cannot be read or parsed (permissions, size, UTF-8, a value that is
    /// neither yes nor no). Remote updates are then refused: an opt-out that cannot be read must
    /// never count as consent (review round 1, finding 4).
    pub config_problem: Option<String>,
    pub remote_updates: bool,
}

pub fn feed_url_ok(u: &str) -> bool {
    (u.starts_with("https://") || u.starts_with("file://"))
        && u.len() <= 2048
        && !u.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// `key = value` lines (`#` comments).
pub fn conf(text: &str) -> Vec<(String, String)> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| {
            let (k, v) = l.split_once('=')?;
            Some((k.trim().to_ascii_lowercase(), v.trim().to_string()))
        })
        .collect()
}

/// One base64 key per line, `#` comments.
pub fn read_keys(path: &Path) -> Result<Vec<String>, String> {
    let text = String::from_utf8(read_bounded(path, 64 * 1024).map_err(|e| e.to_string())?)
        .map_err(|_| "not UTF-8".to_string())?;
    Ok(text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(String::from)
        .collect())
}

/// Directory URL ("…/linux/") of a feed setting.
pub fn normalize_feed(f: &str) -> String {
    let f = f.trim();
    let f = f.strip_suffix(linux_feed::ENTRY_POINT).unwrap_or(f);
    if f.ends_with('/') {
        f.to_string()
    } else {
        format!("{f}/")
    }
}

/// The keys file must be a regular file owned by root and not writable by group or others (the
/// trust anchor of a root installer). Simulation: any owner.
fn keys_file_ok(path: &Path, simulate: bool) -> Result<(), String> {
    let m = std::fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !m.file_type().is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if !simulate && m.uid() != 0 {
            return Err(format!("{} is not owned by root", path.display()));
        }
        if m.mode() & 0o022 != 0 {
            return Err(format!("{} is writable by group or others", path.display()));
        }
    }
    let _ = simulate;
    Ok(())
}

impl Settings {
    pub fn load(layout: Layout, feed_override: Option<&str>) -> Result<Settings, String> {
        let path = layout.config_file();
        let (conf_values, mut config_problem) = match read_bounded(&path, 64 * 1024) {
            Ok(b) => match String::from_utf8(b) {
                Ok(t) => (conf(&t), None),
                Err(_) => (vec![], Some(format!("{} is not UTF-8", path.display()))),
            },
            // Absent: the defaults (the package always installs it; an admin may remove it).
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (vec![], None),
            Err(e) => (vec![], Some(format!("{}: {e}", path.display()))),
        };
        let get = |k: &str| {
            conf_values
                .iter()
                .rev()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.clone())
                .filter(|v| !v.is_empty())
        };
        let default = read_bounded(&layout.default_feed_file(), 4096)
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|t| {
                t.lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty() && !l.starts_with('#'))
                    .map(String::from)
            });
        let (raw, source) = match (feed_override, get("feed"), default) {
            (Some(f), _, _) => (Some(f.to_string()), "--feed".to_string()),
            (None, Some(f), _) => (Some(f), layout.config_file().display().to_string()),
            (None, None, Some(d)) => (Some(d), layout.default_feed_file().display().to_string()),
            (None, None, None) => (None, "none".into()),
        };
        // A bad `--feed` argument is a usage error at once. A bad feed from a file only disables
        // what needs a feed (check, apply, remote requests): recovery uses the journal and the
        // retained packages and must not depend on it (review round 2, finding 11).
        let mut feed_problem = None;
        let raw = match raw {
            Some(f) if !feed_url_ok(&f) => {
                let why = format!(
                    "the update feed must be an https:// or file:// URL (got {f}, from {source})"
                );
                if feed_override.is_some() {
                    return Err(why);
                }
                feed_problem = Some(why);
                None
            }
            other => other,
        };
        let (keys, keys_problem) = match keys_file_ok(&layout.keys_file(), layout.simulate())
            .and_then(|_| read_keys(&layout.keys_file()))
        {
            Ok(k) if k.is_empty() => (
                k,
                Some(format!("{} lists no key", layout.keys_file().display())),
            ),
            Ok(k) => {
                let bad: Vec<&String> = k
                    .iter()
                    .filter(|x| thermo_wire::updates::public_key_bytes(x).is_none())
                    .collect();
                if bad.is_empty() {
                    (k, None)
                } else {
                    (
                        vec![],
                        Some(format!(
                            "{} has an invalid key",
                            layout.keys_file().display()
                        )),
                    )
                }
            }
            Err(e) => (vec![], Some(e)),
        };
        let remote_value = get("remote-updates").map(|v| v.to_ascii_lowercase());
        let remote_updates = match remote_value.as_deref() {
            None | Some("yes" | "true" | "1" | "on") => true,
            Some("no" | "false" | "0" | "off") => false,
            Some(other) => {
                config_problem.get_or_insert_with(|| {
                    format!(
                        "remote-updates = {other} in {} is neither yes nor no",
                        path.display()
                    )
                });
                false
            }
        } && config_problem.is_none();
        Ok(Settings {
            feed: raw.map(|f| normalize_feed(&f)),
            feed_source: source,
            feed_problem,
            keys,
            keys_problem,
            config_problem,
            remote_updates,
            layout,
        })
    }

    pub fn envelope_url(&self) -> Option<String> {
        self.feed
            .as_ref()
            .map(|f| thermo_service::update::fetch::join(f, linux_feed::ENTRY_POINT))
    }

    pub fn configured(&self) -> bool {
        self.feed.is_some() && !self.keys.is_empty()
    }

    pub fn log(&self, line: &str) {
        self.layout.log(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conf_and_feed_rules() {
        let c = conf("# x\nfeed = https://h/thermo/updates/linux/\nremote-updates=no\n");
        assert_eq!(
            c[0],
            ("feed".into(), "https://h/thermo/updates/linux/".into())
        );
        assert_eq!(
            normalize_feed("https://h/linux/stable.json"),
            "https://h/linux/"
        );
        assert_eq!(normalize_feed("https://h/linux"), "https://h/linux/");
        assert!(feed_url_ok("file:///srv/feed/linux/"));
        assert!(!feed_url_ok("http://h/linux/"));
        assert!(!feed_url_ok("https://h/a b"));
    }

    #[test]
    fn settings_from_a_simulation_root() {
        let d = std::env::temp_dir().join(format!("thermo-settings-{}", std::process::id()));
        let l = Layout::simulation(&d);
        std::fs::create_dir_all(l.keys_file().parent().unwrap()).unwrap();
        std::fs::create_dir_all(l.config_file().parent().unwrap()).unwrap();
        std::fs::write(
            l.keys_file(),
            "K4xcCRQdJx7m3HaO8tKTDYRrFQEGio5Tfi6CdUvjTjo=\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(l.keys_file(), std::fs::Permissions::from_mode(0o644))
                .unwrap();
        }
        std::fs::write(l.default_feed_file(), "https://h/thermo/updates/linux/\n").unwrap();
        let s = Settings::load(l.clone(), None).unwrap();
        assert_eq!(
            s.envelope_url().unwrap(),
            "https://h/thermo/updates/linux/stable.json"
        );
        assert!(s.configured() && s.remote_updates);
        std::fs::write(
            l.config_file(),
            "feed = file:///srv/f/linux\nremote-updates = no\n",
        )
        .unwrap();
        let s = Settings::load(l.clone(), None).unwrap();
        assert_eq!(s.feed.as_deref(), Some("file:///srv/f/linux/"));
        assert!(!s.remote_updates);
        assert!(Settings::load(l.clone(), Some("ftp://x")).is_err());
        // Review round 2, finding 11: a bad feed from a file is recorded, not a load error.
        std::fs::write(l.config_file(), "feed = http://x/linux/\n").unwrap();
        let s = Settings::load(l.clone(), None).unwrap();
        assert!(s.feed.is_none() && s.feed_problem.is_some() && !s.configured());
        std::fs::write(
            l.config_file(),
            "feed = file:///srv/f/linux\nremote-updates = no\n",
        )
        .unwrap();
        // Review round 1, finding 4: absent = defaults; present but unparsable = refused.
        std::fs::remove_file(l.config_file()).unwrap();
        let s = Settings::load(l.clone(), None).unwrap();
        assert!(s.remote_updates && s.config_problem.is_none());
        for bad in [&b"remote-updates = sometimes\n"[..], b"feed = x\n\xff\n"] {
            std::fs::write(l.config_file(), bad).unwrap();
            let s = Settings::load(l.clone(), None).unwrap();
            assert!(!s.remote_updates && s.config_problem.is_some(), "{bad:?}");
        }
        std::fs::write(l.config_file(), vec![b'#'; 65 * 1024]).unwrap();
        assert!(
            !Settings::load(l.clone(), None).unwrap().remote_updates,
            "oversized"
        );
        std::fs::remove_dir_all(&d).unwrap();
    }
}
