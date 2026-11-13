//! The Linux release manifest (Docs/UPDATES.md, "Linux"). Same signed envelope as the Mac and
//! Windows (`cz.sgdovin.Thermo.update-envelope` v1, 1–4 Ed25519 signatures over the exact manifest
//! bytes), a manifest of its own:
//!
//! ```json
//! { "schema": 2, "product": "cz.sgdovin.Thermo.linux", "platform": "linux-x64",
//!   "channel": "stable", "version": "0.18.0", "build": 121, "minimumOS": "2.36",
//!   "package": "thermo", "architecture": "amd64",
//!   "url": "releases/121/thermo_0.18.0-121_amd64.deb", "sha256": "…", "size": 4567890,
//!   "keys": ["…"], "source": {"revision": "<git SHA>", "dirty": false},
//!   "notes": "…", "publishedAt": "2026-11-13T12:00:00Z" }
//! ```
//!
//! `minimumOS` is the lowest **glibc** version the binaries need (the publisher reads the highest
//! `GLIBC_x.y` symbol version they import), compared with `gnu_get_libc_version()`; a distribution
//! name would say less. Cross-platform refusal is structural, as for Windows: the product and
//! platform must be the Linux ones and the artefact a `.deb`, so a Mac or Windows manifest never
//! decodes here and this one never decodes there (no `helpers`; another product).

use crate::updates::{
    is_hex64, is_revision, os_version, public_key_bytes, valid_url, InstalledVersion, SemVer,
    Source, UpdateDecision, UpdateError, UpdatePolicy,
};
use serde::{Deserialize, Serialize};

/// The Linux feed: `<base>/linux/stable.json`, `<base>/linux/releases/<build>/…`.
pub mod feed {
    pub const PRODUCT: &str = "cz.sgdovin.Thermo.linux";
    pub const PLATFORM: &str = "linux-x64";
    pub const CHANNEL: &str = "stable";
    pub const ENTRY_POINT: &str = "stable.json";
    pub const SUBDIRECTORY: &str = "linux";
    /// The Debian package name.
    pub const PACKAGE: &str = "thermo";
    pub const ARCHITECTURE: &str = "amd64";
    pub fn release_directory(build: i64) -> String {
        format!("releases/{build}")
    }
    /// The immutable envelope copy of one release (seeds the rollback store).
    pub fn release_envelope(build: i64) -> String {
        format!("releases/{build}/stable.json")
    }
    /// Debian version of a release: `<semver>-<build>` (dpkg orders it like Thermo: the build
    /// rises with every release and the version never goes down).
    pub fn deb_version(version: &str, build: i64) -> String {
        format!("{version}-{build}")
    }
    pub fn deb_name(version: &str, build: i64) -> String {
        format!(
            "{PACKAGE}_{}_{ARCHITECTURE}.deb",
            deb_version(version, build)
        )
    }
    /// `0.18.0-121` → ("0.18.0", 121).
    pub fn parse_deb_version(v: &str) -> Option<(String, i64)> {
        let (ver, build) = v.trim().rsplit_once('-')?;
        let b: i64 = build.parse().ok()?;
        crate::updates::SemVer::parse(ver)?;
        Some((ver.to_string(), b))
    }
}

/// The signed Linux manifest (schema 2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinuxManifest {
    pub schema: i64,
    pub product: String,
    pub platform: String,
    pub channel: String,
    pub version: String,
    pub build: i64,
    /// Lowest glibc "major.minor" the binaries need.
    #[serde(rename = "minimumOS")]
    pub minimum_os: String,
    /// Debian package name and architecture the `.deb` must carry (checked with `dpkg-deb -f`
    /// before it is installed).
    pub package: String,
    pub architecture: String,
    pub url: String,
    pub sha256: String,
    pub size: i64,
    /// Ed25519 public keys the package installs as the updater's trust anchor
    /// (`/usr/share/thermo/keys/UpdatePublicKeys.txt`); checked after the install (health check).
    pub keys: Vec<String>,
    pub source: Source,
    pub notes: String,
    pub published_at: String,
}

impl LinuxManifest {
    pub const SCHEMA_VERSION: i64 = 2;
    pub const MAX_BYTES: usize = 64 * 1024;
    /// A Thermo .deb is a few MiB; the cap bounds every download and the store.
    pub const MAX_PACKAGE: i64 = 128 * 1024 * 1024;

    pub fn semver(&self) -> Option<SemVer> {
        SemVer::parse(&self.version)
    }

    pub fn decode(data: &[u8]) -> Result<Self, UpdateError> {
        if data.len() > Self::MAX_BYTES {
            return Err(UpdateError::InvalidManifest("manifest too large".into()));
        }
        let m: LinuxManifest = serde_json::from_slice(data)
            .map_err(|_| UpdateError::InvalidManifest("not a valid manifest JSON".into()))?;
        m.validate()?;
        Ok(m)
    }

    pub fn validate(&self) -> Result<(), UpdateError> {
        let bad = |s: String| Err(UpdateError::InvalidManifest(s));
        if self.schema != Self::SCHEMA_VERSION {
            return bad(format!("unsupported schema {}", self.schema));
        }
        if self.product != feed::PRODUCT {
            return bad(format!("manifest is for {}", self.product));
        }
        if self.platform != feed::PLATFORM {
            return bad(format!("manifest is for platform {}", self.platform));
        }
        if self.channel != feed::CHANNEL {
            return bad(format!("unknown channel {}", self.channel));
        }
        let Some(v) = self.semver() else {
            return bad(format!("version is not semver: {}", self.version));
        };
        if v.is_prerelease() {
            return bad(format!(
                "prerelease {}: only final releases are published",
                self.version
            ));
        }
        if !(1..=10_000_000).contains(&self.build) {
            return bad("invalid build".into());
        }
        if os_version(&self.minimum_os).is_none() {
            return bad("invalid minimumOS".into());
        }
        if self.package != feed::PACKAGE || self.architecture != feed::ARCHITECTURE {
            return bad(format!(
                "package {} ({}) is not {} ({})",
                self.package,
                self.architecture,
                feed::PACKAGE,
                feed::ARCHITECTURE
            ));
        }
        if !valid_url(&self.url) || !self.url.ends_with(".deb") {
            return bad("invalid url".into());
        }
        if !is_hex64(&self.sha256) {
            return bad("invalid sha256".into());
        }
        if self.size <= 0 || self.size > Self::MAX_PACKAGE {
            return bad("invalid size".into());
        }
        if !(1..=8).contains(&self.keys.len())
            || !self.keys.iter().all(|k| public_key_bytes(k).is_some())
        {
            return bad("invalid keys".into());
        }
        if !is_revision(&self.source.revision) || self.source.dirty {
            return bad("release not built from a clean, committed tree".into());
        }
        if self.notes.len() > 16 * 1024 {
            return bad("notes too long".into());
        }
        if self.published_at.len() > 64 {
            return bad("invalid publishedAt".into());
        }
        Ok(())
    }

    pub fn installed_version(&self) -> InstalledVersion {
        InstalledVersion {
            version: self.version.clone(),
            build: self.build,
        }
    }

    pub fn deb_version(&self) -> String {
        feed::deb_version(&self.version, self.build)
    }

    /// "0.18.0 (build 121)".
    pub fn offered(&self) -> String {
        format!("{} (build {})", self.version, self.build)
    }

    /// The Mac's decision rules; `os` = the running glibc version.
    pub fn evaluate(
        &self,
        installed: &InstalledVersion,
        policy: &UpdatePolicy,
        os: (i64, i64, i64),
        allow_quarantined: bool,
    ) -> UpdateDecision {
        UpdateDecision::evaluate_offer(
            self.build,
            &self.version,
            &self.minimum_os,
            installed,
            policy,
            os,
            allow_quarantined,
        )
    }
}

/// CLI name of a decision on Linux (the Mac says "requires-newer-macos").
pub fn decision_name(d: &UpdateDecision) -> &'static str {
    match d {
        UpdateDecision::RequiresNewerOs(_) => "requires-newer-glibc",
        other => other.name(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn sample() -> LinuxManifest {
        LinuxManifest {
            schema: 2,
            product: feed::PRODUCT.into(),
            platform: feed::PLATFORM.into(),
            channel: "stable".into(),
            version: "0.18.0".into(),
            build: 121,
            minimum_os: "2.36".into(),
            package: "thermo".into(),
            architecture: "amd64".into(),
            url: "releases/121/thermo_0.18.0-121_amd64.deb".into(),
            sha256: "a".repeat(64),
            size: 1000,
            keys: vec!["K4xcCRQdJx7m3HaO8tKTDYRrFQEGio5Tfi6CdUvjTjo=".into()],
            source: Source {
                revision: "b".repeat(40),
                dirty: false,
            },
            notes: "x".into(),
            published_at: "2026-11-13T12:00:00Z".into(),
        }
    }

    #[test]
    fn valid_sample_round_trips_and_names() {
        let m = sample();
        let bytes = serde_json::to_vec(&m).unwrap();
        assert_eq!(LinuxManifest::decode(&bytes).unwrap(), m);
        assert_eq!(feed::deb_name("0.18.0", 121), "thermo_0.18.0-121_amd64.deb");
        assert_eq!(
            feed::parse_deb_version("0.18.0-121"),
            Some(("0.18.0".into(), 121))
        );
        assert_eq!(feed::parse_deb_version("0.18.0"), None);
    }

    #[test]
    fn refuses_other_platforms_and_packages() {
        for change in [
            |m: &mut LinuxManifest| m.product = "cz.sgdovin.Thermo.windows".into(),
            |m: &mut LinuxManifest| m.platform = "windows-x64".into(),
            |m: &mut LinuxManifest| m.url = "releases/121/Thermo.msi".into(),
            |m: &mut LinuxManifest| m.package = "thermo-evil".into(),
            |m: &mut LinuxManifest| m.architecture = "arm64".into(),
            |m: &mut LinuxManifest| m.size = LinuxManifest::MAX_PACKAGE + 1,
            |m: &mut LinuxManifest| m.minimum_os = "glibc".into(),
            |m: &mut LinuxManifest| m.source.dirty = true,
        ] {
            let mut m = sample();
            change(&mut m);
            assert!(m.validate().is_err(), "{m:?}");
        }
        // A Windows manifest never decodes as Linux, nor the other way round.
        let mut v = serde_json::to_value(sample()).unwrap();
        v["product"] = "cz.sgdovin.Thermo.windows".into();
        v["platform"] = "windows-x64".into();
        v["minimumOS"] = "10.0.19041".into();
        assert!(LinuxManifest::decode(&serde_json::to_vec(&v).unwrap()).is_err());
        let linux = serde_json::to_vec(&sample()).unwrap();
        assert!(crate::updates_windows::WindowsManifest::decode(&linux).is_err());
        assert!(crate::updates::UpdateManifest::decode(&linux).is_err());
    }

    #[test]
    fn glibc_gate() {
        let m = sample();
        let inst = InstalledVersion {
            version: "0.17.1".into(),
            build: 120,
        };
        let p = UpdatePolicy::default();
        assert_eq!(
            m.evaluate(&inst, &p, (2, 41, 0), false),
            UpdateDecision::Available
        );
        let d = m.evaluate(&inst, &p, (2, 31, 0), false);
        assert_eq!(decision_name(&d), "requires-newer-glibc");
    }
}
