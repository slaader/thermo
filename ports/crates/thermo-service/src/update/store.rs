//! The SYSTEM-only store of verified packages (`<root>\store\<build>\`): the MSI exactly as it was
//! verified, its signed envelope and a small `meta.json`. `store\active` names the package of the
//! installed build. At most [`KEEP`] packages are kept (the active one and the newest others);
//! packages a pending transaction refers to are never pruned.
//!
//! Every package is re-verified (envelope signature with the trusted keys, size, SHA-256) before
//! it is handed to `msiexec`, although the directory is SYSTEM-only.

use super::fsutil::{now_iso, read_bounded, read_json, write_durably, write_json};
use super::proto::StoredPackage;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use thermo_core::update::{open_windows, verify_package, WindowsManifest};

/// Packages kept for rollback, the active one included.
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
        if meta.build != build || meta.file.contains(['/', '\\']) || meta.file.starts_with('.') {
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
        std::fs::create_dir_all(&self.dir)?;
        write_durably(&self.dir.join("active"), format!("{build}\n").as_bytes())
    }

    /// For status: every kept package with the active mark.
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

    /// Moves an upload whose size and SHA-256 already match `m` into the store (atomically: a
    /// temporary directory is renamed into place). The same build already stored with the same
    /// bytes is kept; different bytes for a stored build are refused (artefacts are immutable).
    pub fn put(&self, m: &WindowsManifest, envelope: &[u8], part: &Path) -> Result<Stored, String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        if let Some(existing) = self.get(m.build) {
            if existing.meta.sha256 == m.sha256 && existing.meta.size == m.size {
                let _ = std::fs::remove_file(part);
                return Ok(existing);
            }
            return Err(format!(
                "a different package of build {} is already stored (artefacts are immutable)",
                m.build
            ));
        }
        let final_dir = self.build_dir(m.build);
        if final_dir.exists() {
            // A leftover without a valid meta.json (crash while storing): replace it.
            std::fs::remove_dir_all(&final_dir).map_err(|e| e.to_string())?;
        }
        let tmp = self
            .dir
            .join(format!(".{}.tmp.{}", m.build, std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
        let file = thermo_core::update::windows_feed::msi_name(&m.version, m.build);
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
            std::fs::rename(&tmp, &final_dir).map_err(|e| format!("store package: {e}"))?;
            Ok(())
        })();
        if let Err(e) = result {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(e);
        }
        self.get(m.build)
            .ok_or_else(|| format!("stored package of build {} not readable", m.build))
    }

    /// Re-verifies a stored package: envelope signature with `keys`, manifest build, size, SHA-256.
    pub fn verify(&self, s: &Stored, keys: &[String]) -> Result<WindowsManifest, String> {
        let env = read_bounded(&s.envelope(), 128 * 1024).map_err(|e| e.to_string())?;
        let m = open_windows(&env, keys).map_err(|e| format!("stored envelope: {e}"))?;
        if m.build != s.meta.build || m.version != s.meta.version {
            return Err(format!("stored envelope is not build {}", s.meta.build));
        }
        verify_package(&s.package(), &m).map_err(|e| format!("stored package: {e}"))?;
        Ok(m)
    }

    /// The manifest inside the stored envelope, without checking the signature again (it was
    /// verified before the package was stored).
    pub fn stored_manifest(&self, s: &Stored) -> Option<WindowsManifest> {
        let env = read_bounded(&s.envelope(), 128 * 1024).ok()?;
        let e: thermo_wire::updates::UpdateEnvelope = serde_json::from_slice(&env).ok()?;
        let bytes = thermo_wire::util::base64_decode(&e.manifest)?;
        WindowsManifest::decode(&bytes).ok()
    }

    /// Size and SHA-256 against the stored metadata (written when the package was verified).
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

    /// Keeps the active package, the `protect`ed ones and the newest others, at most `keep` in all
    /// (protected ones are kept even beyond that). Also removes temporary leftovers.
    pub fn prune(&self, keep: usize, protect: &[i64]) {
        let active = self.active();
        let mut kept = 0usize;
        let list = self.list();
        let must = |b: i64| Some(b) == active || protect.contains(&b);
        kept += list.iter().filter(|s| must(s.meta.build)).count();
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
            if name.starts_with('.') && name.contains(".tmp.") {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use thermo_core::update::{key_string, seal, sha256_hex, signing_key};

    fn manifest(build: i64, pkg: &[u8], key: &str) -> (WindowsManifest, Vec<u8>) {
        let m = serde_json::json!({
            "schema": 2, "product": "cz.sgdovin.Thermo.windows", "platform": "windows-x64",
            "channel": "stable", "version": format!("0.{build}.0"), "build": build,
            "minimumOS": "10.0.19041", "url": format!("releases/{build}/x.msi"),
            "sha256": sha256_hex(pkg), "size": pkg.len(), "keys": [key],
            "source": {"revision": "b".repeat(40), "dirty": false}, "notes": "",
            "publishedAt": "2026-11-11T12:00:00Z"
        });
        let bytes = serde_json::to_vec(&m).unwrap();
        (WindowsManifest::decode(&bytes).unwrap(), bytes)
    }

    #[test]
    fn put_verify_activate_and_prune() {
        let k = signing_key(&[3u8; 32]);
        let pubk = key_string(&k);
        let dir = std::env::temp_dir().join(format!(
            "thermo-store-{}",
            super::super::fsutil::new_run_id()
        ));
        let s = Store::new(dir.join("store"));
        std::fs::create_dir_all(&dir).unwrap();
        for b in [114, 115, 116, 117, 118] {
            let pkg = format!("package {b}").into_bytes();
            let (m, mbytes) = manifest(b, &pkg, &pubk);
            let env = seal(&mbytes, &[&k]);
            let part = dir.join(format!("{b}.part"));
            std::fs::write(&part, &pkg).unwrap();
            let st = s.put(&m, &env, &part).unwrap();
            assert!(!part.exists());
            assert_eq!(s.verify(&st, std::slice::from_ref(&pubk)).unwrap().build, b);
            // Same bytes again: kept; other bytes: refused.
            std::fs::write(&part, &pkg).unwrap();
            assert!(s.put(&m, &env, &part).is_ok());
            let (m2, _) = manifest(b, b"other bytes", &pubk);
            std::fs::write(&part, b"other bytes").unwrap();
            assert!(s.put(&m2, &env, &part).is_err());
        }
        // Tampering is caught on verify.
        let st = s.get(116).unwrap();
        std::fs::write(st.package(), b"package 11X").unwrap();
        assert!(s.verify(&st, std::slice::from_ref(&pubk)).is_err());
        assert!(s
            .verify(
                &s.get(117).unwrap(),
                &[key_string(&signing_key(&[4u8; 32]))]
            )
            .is_err());
        s.set_active(115).unwrap();
        s.prune(KEEP, &[114]);
        let left: Vec<i64> = s.list().iter().map(|x| x.meta.build).collect();
        assert_eq!(
            left,
            vec![118, 115, 114],
            "active 115, protected 114, newest other 118"
        );
        assert_eq!(s.summary().iter().filter(|p| p.active).count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
