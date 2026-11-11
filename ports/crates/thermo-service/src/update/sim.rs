//! Simulation of the installed product (Docs/UPDATES.md, "Windows: testing without touching the
//! installation"). A simulation root never involves Windows Installer, the real `ThermoCollector`
//! service or `%ProgramFiles%\Thermo`:
//!
//! * a **simulated package** is a file that starts with [`HEADER`] and a JSON line ([`SimPackage`]:
//!   version, build, the keys it installs and how it behaves), padded to any size. It is signed,
//!   stored and verified exactly like an MSI; only the final "msiexec" step differs.
//! * the **installed product** is `<sim>\ProgramFiles\Thermo\version.json` ([`SimProduct`]) next to
//!   a copy of `thermo-service.exe` and `keys\update-keys.txt`.
//! * the **service** is that exe in console mode on the simulation pipe; its pid and start time are
//!   in `<sim>\scm\service.json`, and only that process is ever stopped.

use super::layout::Layout;
use serde::{Deserialize, Serialize};
use thermo_wire::updates::InstalledVersion;

pub const HEADER: &[u8] = b"THERMO-SIM-MSI 1\n";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Behaviour {
    /// Exit code of the simulated `msiexec /i` (0 = success; e.g. 1603 = fatal error, nothing changes).
    #[serde(default)]
    pub install_exit: i32,
    /// false: the installed service exits at once (a build that fails its health check).
    #[serde(default = "yes")]
    pub service_starts: bool,
    /// The installed service reports this build instead of the package's (a broken package).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_build: Option<i64>,
    /// This package refuses to replace a newer product (MajorUpgrade without AllowDowngrades).
    #[serde(default)]
    pub refuse_downgrade: bool,
    /// The package installs these keys instead of the manifest's (a broken key file).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys_override: Option<Vec<String>>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimPackage {
    pub version: String,
    pub build: i64,
    pub keys: Vec<String>,
    #[serde(default)]
    pub behaviour: Behaviour,
}

impl SimPackage {
    /// The package bytes, padded with `pad` filler bytes.
    pub fn bytes(&self, pad: usize) -> Vec<u8> {
        let mut out = HEADER.to_vec();
        out.extend(serde_json::to_vec(self).expect("serializes"));
        out.push(b'\n');
        out.extend(std::iter::repeat_n(b'.', pad));
        out
    }
    pub fn parse(bytes: &[u8]) -> Option<SimPackage> {
        let rest = bytes.strip_prefix(HEADER)?;
        let end = rest.iter().position(|&c| c == b'\n')?;
        serde_json::from_slice(&rest[..end]).ok()
    }
}

/// `<sim>\ProgramFiles\Thermo\version.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimProduct {
    pub version: String,
    pub build: i64,
    /// The installed service refuses to start.
    #[serde(default)]
    pub broken: bool,
    /// What the installed service reports as its build (default: `build`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_build: Option<i64>,
}

pub fn product_file(l: &Layout) -> std::path::PathBuf {
    l.install_dir.join("version.json")
}

pub fn product(l: &Layout) -> Option<SimProduct> {
    super::fsutil::read_json(&product_file(l), 64 * 1024)
}

pub fn installed(l: &Layout) -> Option<InstalledVersion> {
    product(l).map(|p| InstalledVersion {
        version: p.version,
        build: p.build,
    })
}

/// "Install" a simulated package (the product files only; the caller stops and starts the
/// simulated service around it, as MSI ServiceControl would).
pub fn write_product(l: &Layout, pkg: &SimPackage) -> std::io::Result<()> {
    std::fs::create_dir_all(l.install_dir.join("keys"))?;
    let keys = pkg
        .behaviour
        .keys_override
        .clone()
        .unwrap_or_else(|| pkg.keys.clone());
    super::fsutil::write_durably(&l.keys_file(), (keys.join("\n") + "\n").as_bytes())?;
    super::fsutil::write_json(
        &product_file(l),
        &SimProduct {
            version: pkg.version.clone(),
            build: pkg.build,
            broken: !pkg.behaviour.service_starts,
            reported_build: pkg.behaviour.reported_build,
        },
    )
}

pub fn remove_product(l: &Layout) -> std::io::Result<()> {
    for p in [product_file(l), l.keys_file()] {
        match std::fs::remove_file(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// `<sim>\scm\service.json`: the simulated service process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimService {
    pub pid: u32,
    /// Process creation time (FILETIME as u64) — with the pid it identifies the process.
    pub created: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_round_trip() {
        let p = SimPackage {
            version: "0.16.0".into(),
            build: 117,
            keys: vec!["K".into()],
            behaviour: Behaviour {
                service_starts: false,
                ..Default::default()
            },
        };
        let b = p.bytes(1000);
        assert_eq!(
            b.len(),
            HEADER.len() + serde_json::to_vec(&p).unwrap().len() + 1 + 1000
        );
        assert_eq!(SimPackage::parse(&b), Some(p));
        assert!(SimPackage::parse(b"MZ\x90\x00").is_none());
        let d: Behaviour = serde_json::from_str("{}").unwrap();
        assert!(d.service_starts);
    }
}
