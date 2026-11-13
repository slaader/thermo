//! The root-only store of verified packages (`/var/lib/thermo-update/store/<build>/`, 0700): the
//! `.deb` exactly as it was verified, its signed envelope and `meta.json`; `store/active` names the
//! package of the installed build. The Windows store's rules (`thermo_service::update::store`)
//! with the Linux manifest: at most [`KEEP`] packages, a pending transaction's packages are never
//! pruned, and every package is re-verified before dpkg sees it.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use thermo_core::update::{linux_feed, open_linux, verify_deb, LinuxManifest};
use thermo_service::update::fsutil::{now_iso, read_bounded, read_json, write_durably, write_json};
use thermo_service::update::proto::StoredPackage;

pub const KEEP: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meta {
    pub version: String,
    pub build: i64,
    pub size: i64,
    pub sha256: String,
    pub file: String,
    pub stored_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    pub meta: Meta,
    pub dir: PathBuf,
}

impl Stored {
    pub fn package(&self) -> PathBuf {
        self.dir.join(&self.meta.file)
    }
    pub fn envelope(&self) -> PathBuf {
        self.dir.join("envelope.json")
    }
}

pub struct Store {
    pub dir: PathBuf,
}

fn private_dir(p: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(p)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

impl Store {
    pub fn new(dir: impl Into<PathBuf>) -> Store {
        Store { dir: dir.into() }
    }

    fn build_dir(&self, build: i64) -> PathBuf {
        self.dir.join(build.to_string())
    }

    pub fn get(&self, build: i64) -> Option<Stored> {
        let dir = self.build_dir(build);
        let meta: Meta = read_json(&dir.join("meta.json"), 64 * 1024)?;
        if meta.build != build || meta.file.contains('/') || meta.file.starts_with('.') {
            return None;
        }
        let s = Stored { meta, dir };
        s.package().is_file().then_some(s)
    }

    /// Newest first.
    pub fn list(&self) -> Vec<Stored> {
        let mut out: Vec<Stored> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.parse::<i64>().ok())
            .filter_map(|b| self.get(b))
            .collect();
        out.sort_by_key(|a| std::cmp::Reverse(a.meta.build));
        out
    }

    pub fn active(&self) -> Option<i64> {
        read_bounded(&self.dir.join("active"), 64)
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|s| s.trim().parse().ok())
    }

    pub fn set_active(&self, build: i64) -> std::io::Result<()> {
        private_dir(&self.dir)?;
        write_durably(&self.dir.join("active"), format!("{build}\n").as_bytes())
    }

    pub fn summary(&self) -> Vec<StoredPackage> {
        let active = self.active();
        self.list()
            .into_iter()
            .map(|s| StoredPackage {
                version: s.meta.version.clone(),
                build: s.meta.build,
                size: s.meta.size,
                sha256: s.meta.sha256.clone(),
                active: Some(s.meta.build) == active,
                stored_at: s.meta.stored_at.clone(),
            })
            .collect()
    }

    /// Moves a download whose size and SHA-256 already match `m` into the store (a temporary
    /// directory renamed into place). The same build is kept only when its **bytes** still verify;
    /// a damaged copy is replaced by the fresh verified one (review round 1, finding 1).
    /// Different signed metadata for a stored build is refused (artefacts are immutable).
    pub fn put(&self, m: &LinuxManifest, envelope: &[u8], part: &Path) -> Result<Stored, String> {
        private_dir(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        if let Some(existing) = self.get(m.build) {
            if existing.meta.sha256 != m.sha256 || existing.meta.size != m.size {
                return Err(format!(
                    "a different package of build {} is already stored (artefacts are immutable)",
                    m.build
                ));
            }
            if self.verify_integrity(&existing).is_ok() {
                let _ = std::fs::remove_file(part);
                return Ok(existing);
            }
            // Damaged: replaced below by the verified download.
        }
        let final_dir = self.build_dir(m.build);
        let tmp = self
            .dir
            .join(format!(".{}.tmp.{}", m.build, std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        private_dir(&tmp).map_err(|e| e.to_string())?;
        let file = linux_feed::deb_name(&m.version, m.build);
        let result = (|| -> Result<(), String> {
            std::fs::rename(part, tmp.join(&file)).map_err(|e| format!("move package: {e}"))?;
            write_durably(&tmp.join("envelope.json"), envelope).map_err(|e| e.to_string())?;
            let meta = Meta {
                version: m.version.clone(),
                build: m.build,
                size: m.size,
                sha256: m.sha256.clone(),
                file: file.clone(),
                stored_at: now_iso(),
            };
            write_json(&tmp.join("meta.json"), &meta).map_err(|e| e.to_string())?;
            // A damaged entry (or a leftover without valid metadata) is moved aside, the new one
            // renamed into place, then the old one removed: never a moment without either.
            let aside = self
                .dir
                .join(format!(".{}.old.{}", m.build, std::process::id()));
            if final_dir.exists() {
                let _ = std::fs::remove_dir_all(&aside);
                std::fs::rename(&final_dir, &aside).map_err(|e| format!("store package: {e}"))?;
            }
            std::fs::rename(&tmp, &final_dir).map_err(|e| format!("store package: {e}"))?;
            let _ = std::fs::remove_dir_all(&aside);
            Ok(())
        })();
        if let Err(e) = result {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(e);
        }
        self.get(m.build)
            .ok_or_else(|| format!("stored package of build {} not readable", m.build))
    }

    /// Envelope signature with `keys`, manifest build, size, SHA-256.
    pub fn verify(&self, s: &Stored, keys: &[String]) -> Result<LinuxManifest, String> {
        let env = read_bounded(&s.envelope(), 128 * 1024).map_err(|e| e.to_string())?;
        let m = open_linux(&env, keys).map_err(|e| format!("stored envelope: {e}"))?;
        if m.build != s.meta.build || m.version != s.meta.version {
            return Err(format!("stored envelope is not build {}", s.meta.build));
        }
        verify_deb(&s.package(), &m).map_err(|e| format!("stored package: {e}"))?;
        Ok(m)
    }

    /// The manifest inside the stored envelope (its signature was verified when it was stored).
    pub fn stored_manifest(&self, s: &Stored) -> Option<LinuxManifest> {
        let env = read_bounded(&s.envelope(), 128 * 1024).ok()?;
        let e: thermo_wire::updates::UpdateEnvelope = serde_json::from_slice(&env).ok()?;
        let bytes = thermo_wire::util::base64_decode(&e.manifest)?;
        LinuxManifest::decode(&bytes).ok()
    }

    /// Size and SHA-256 against the metadata written when the package was verified.
    pub fn verify_integrity(&self, s: &Stored) -> Result<(), String> {
        let (sha, n) = thermo_core::update::sha256_file(&s.package()).map_err(|e| e.to_string())?;
        if n as i64 != s.meta.size || sha != s.meta.sha256 {
            return Err(format!(
                "stored package of build {} was modified",
                s.meta.build
            ));
        }
        Ok(())
    }

    /// Keeps the active package, the protected ones and the newest others (at most `keep`).
    pub fn prune(&self, keep: usize, protect: &[i64]) {
        let active = self.active();
        let list = self.list();
        let must = |b: i64| Some(b) == active || protect.contains(&b);
        let mut kept = list.iter().filter(|s| must(s.meta.build)).count();
        for s in &list {
            if must(s.meta.build) {
                continue;
            }
            if kept < keep {
                kept += 1;
                continue;
            }
            let _ = std::fs::remove_dir_all(&s.dir);
        }
        for e in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with('.') && (name.contains(".tmp.") || name.contains(".old.")) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(build: i64, bytes: &[u8]) -> LinuxManifest {
        let sha = thermo_core::update::sha256_hex(bytes);
        serde_json::from_value(serde_json::json!({
            "schema": 2, "product": linux_feed::PRODUCT, "platform": linux_feed::PLATFORM,
            "channel": "stable", "version": "0.17.1", "build": build, "minimumOS": "2.34",
            "package": "thermo", "architecture": "amd64",
            "url": format!("releases/{build}/{}", linux_feed::deb_name("0.17.1", build)),
            "sha256": sha, "size": bytes.len(),
            "keys": ["K4xcCRQdJx7m3HaO8tKTDYRrFQEGio5Tfi6CdUvjTjo="],
            "source": {"revision": "a".repeat(40), "dirty": false},
            "notes": "", "publishedAt": "2026-11-13T12:00:00Z"}))
        .unwrap()
    }

    /// Review round 1, finding 1: a stored package whose bytes no longer match its metadata is
    /// replaced by a fresh verified download instead of being returned as if it were good.
    #[test]
    fn put_replaces_a_damaged_entry_with_the_verified_download() {
        let d = std::env::temp_dir().join(format!("thermo-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let store = Store::new(d.join("store"));
        let good = b"good package bytes".to_vec();
        let m = manifest(100, &good);
        std::fs::write(d.join("a.part"), &good).unwrap();
        let s = store.put(&m, b"{}", &d.join("a.part")).unwrap();
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(s.package())
            .unwrap();
        std::io::Write::write_all(&mut f, b"damage").unwrap();
        drop(f);
        assert!(store.verify_integrity(&s).is_err());
        std::fs::write(d.join("b.part"), &good).unwrap();
        let s = store.put(&m, b"{}", &d.join("b.part")).unwrap();
        assert!(
            store.verify_integrity(&s).is_ok(),
            "the fresh bytes replaced the damaged ones"
        );
        assert_eq!(std::fs::read(s.package()).unwrap(), good);
        // An intact entry is kept and the duplicate download dropped.
        std::fs::write(d.join("c.part"), &good).unwrap();
        store.put(&m, b"{}", &d.join("c.part")).unwrap();
        assert!(!d.join("c.part").exists());
        // Other bytes for a stored build are refused.
        let other = manifest(100, b"other bytes");
        std::fs::write(d.join("d.part"), b"other bytes").unwrap();
        assert!(store.put(&other, b"{}", &d.join("d.part")).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
