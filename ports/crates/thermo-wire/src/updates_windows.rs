//! The Windows release manifest (Docs/UPDATES.md, "Windows"). Same signed envelope as the Mac
//! (`cz.sgdovin.Thermo.update-envelope` v1, 1–4 Ed25519 signatures over the exact manifest bytes),
//! a manifest of its own:
//!
//! ```json
//! { "schema": 2, "product": "cz.sgdovin.Thermo.windows", "platform": "windows-x64",
//!   "channel": "stable", "version": "0.16.0", "build": 117, "minimumOS": "10.0.19041",
//!   "url": "releases/117/Thermo-0.16.0-117-windows-x64.msi", "sha256": "…", "size": 12345678,
//!   "keys": ["…"], "source": {"revision": "<git SHA>", "dirty": false},
//!   "notes": "…", "publishedAt": "2026-11-11T12:00:00Z" }
//! ```
//!
//! Cross-platform refusal is structural: a Mac decodes `helpers` as required and checks
//! `product == cz.sgdovin.Thermo`, so it refuses this manifest; this decoder requires `platform` and
//! checks `product == cz.sgdovin.Thermo.windows`, so it refuses a Mac manifest. The artefact is the
//! MSI itself (no archive around it): `size` and `sha256` bind its exact bytes to the signature.

use crate::updates::{
    is_hex64, is_revision, os_version, public_key_bytes, valid_url, InstalledVersion, SemVer,
    Source, UpdateDecision, UpdateError, UpdatePolicy,
};
use serde::{Deserialize, Serialize};

/// The Windows feed: `<base>/windows/stable.json`, `<base>/windows/releases/<build>/…`.
pub mod feed {
    pub const PRODUCT: &str = "cz.sgdovin.Thermo.windows";
    pub const PLATFORM: &str = "windows-x64";
    pub const CHANNEL: &str = "stable";
    pub const ENTRY_POINT: &str = "stable.json";
    /// Subdirectory of the shared feed base URL (`Config/UpdateFeedURL.txt`).
    pub const SUBDIRECTORY: &str = "windows";
    pub fn release_directory(build: i64) -> String {
        format!("releases/{build}")
    }
    /// The immutable envelope copy of one release (used to seed the rollback store).
    pub fn release_envelope(build: i64) -> String {
        format!("releases/{build}/stable.json")
    }
    pub fn msi_name(version: &str, build: i64) -> String {
        format!("Thermo-{version}-{build}-{PLATFORM}.msi")
    }
}

/// The signed Windows manifest (schema 2, like the Mac's, without `helpers`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowsManifest {
    pub schema: i64,
    pub product: String,
    pub platform: String,
    pub channel: String,
    pub version: String,
    pub build: i64,
    /// Windows version "major.minor.build" (RtlGetVersion), e.g. "10.0.19041".
    #[serde(rename = "minimumOS")]
    pub minimum_os: String,
    pub url: String,
    pub sha256: String,
    pub size: i64,
    /// Ed25519 public keys the package installs as the service's trust anchor
    /// (`%ProgramFiles%\Thermo\keys\update-keys.txt`). Checked after the install (health check).
    pub keys: Vec<String>,
    pub source: Source,
    pub notes: String,
    pub published_at: String,
}

impl WindowsManifest {
    pub const SCHEMA_VERSION: i64 = 2;
    pub const MAX_BYTES: usize = 64 * 1024;
    /// An MSI is far smaller; the cap bounds what the service copies into its store.
    pub const MAX_PACKAGE: i64 = 256 * 1024 * 1024;

    pub fn semver(&self) -> Option<SemVer> {
        SemVer::parse(&self.version)
    }

    pub fn decode(data: &[u8]) -> Result<Self, UpdateError> {
        if data.len() > Self::MAX_BYTES {
            return Err(UpdateError::InvalidManifest("manifest too large".into()));
        }
        let m: WindowsManifest = serde_json::from_slice(data)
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
        // MSI ProductVersion fields: major and minor ≤ 255, build ≤ 65535.
        if v.major > 255 || v.minor > 255 || v.patch > 65535 {
            return bad(format!(
                "version {} does not fit an MSI ProductVersion",
                self.version
            ));
        }
        if !(1..=10_000_000).contains(&self.build) {
            return bad("invalid build".into());
        }
        if os_version(&self.minimum_os).is_none() {
            return bad("invalid minimumOS".into());
        }
        if !valid_url(&self.url) || !self.url.to_ascii_lowercase().ends_with(".msi") {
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

    /// "0.16.0 (build 117)".
    pub fn offered(&self) -> String {
        format!("{} (build {})", self.version, self.build)
    }

    /// The Mac's decision rules ([`UpdateDecision::evaluate_offer`]).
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

/// CLI name of a decision on Windows (the Mac says "requires-newer-macos").
pub fn decision_name(d: &UpdateDecision) -> &'static str {
    match d {
        UpdateDecision::RequiresNewerOs(_) => "requires-newer-windows",
        other => other.name(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updates::{Helpers, UpdateManifest};

    pub fn sample() -> WindowsManifest {
        WindowsManifest {
            schema: 2,
            product: feed::PRODUCT.into(),
            platform: feed::PLATFORM.into(),
            channel: "stable".into(),
            version: "0.16.0".into(),
            build: 117,
            minimum_os: "10.0.19041".into(),
            url: "releases/117/Thermo-0.16.0-117-windows-x64.msi".into(),
            sha256: "a".repeat(64),
            size: 1000,
            keys: vec!["K4xcCRQdJx7m3HaO8tKTDYRrFQEGio5Tfi6CdUvjTjo=".into()],
            source: Source {
                revision: "b".repeat(40),
                dirty: false,
            },
            notes: "x".into(),
            published_at: "2026-11-11T12:00:00Z".into(),
        }
    }

    #[test]
    fn valid_sample_round_trips() {
        let m = sample();
        let bytes = serde_json::to_vec(&m).unwrap();
        assert_eq!(WindowsManifest::decode(&bytes).unwrap(), m);
    }

    #[test]
    fn refuses_other_products_platforms_and_mac_manifests() {
        let mut m = sample();
        m.product = "cz.sgdovin.Thermo".into();
        assert!(m.validate().is_err());
        let mut m = sample();
        m.platform = "macos-arm64".into();
        assert!(m.validate().is_err());
        let mut m = sample();
        m.url = "releases/117/Thermo.zip".into();
        assert!(m.validate().is_err());
        let mut m = sample();
        m.size = WindowsManifest::MAX_PACKAGE + 1;
        assert!(m.validate().is_err());
        let mut m = sample();
        m.version = "0.256.0".into();
        assert!(m.validate().is_err(), "MSI ProductVersion minor ≤ 255");
        // A Mac manifest (no platform, product cz.sgdovin.Thermo) never decodes here …
        let mac = UpdateManifest {
            schema: 2,
            product: "cz.sgdovin.Thermo".into(),
            channel: "stable".into(),
            version: "0.16.0".into(),
            build: 117,
            minimum_os: "15.0".into(),
            url: "releases/117/Thermo-0.16.0-117.zip".into(),
            sha256: "a".repeat(64),
            size: 1000,
            helpers: Helpers {
                trace_sha256: "c".repeat(64),
                agent_sha256: "d".repeat(64),
            },
            keys: sample().keys,
            source: sample().source,
            notes: String::new(),
            published_at: "2026-11-11T12:00:00Z".into(),
        };
        let mac_bytes = serde_json::to_vec(&mac).unwrap();
        assert!(WindowsManifest::decode(&mac_bytes).is_err());
        // … and a Windows manifest never decodes as a Mac manifest (no helpers; wrong product).
        let win_bytes = serde_json::to_vec(&sample()).unwrap();
        assert!(UpdateManifest::decode(&win_bytes).is_err());
        let mut v: serde_json::Value = serde_json::from_slice(&win_bytes).unwrap();
        v["helpers"] =
            serde_json::json!({"traceSha256": "c".repeat(64), "agentSha256": "d".repeat(64)});
        assert!(
            UpdateManifest::decode(&serde_json::to_vec(&v).unwrap()).is_err(),
            "product check refuses it even with helpers"
        );
    }

    #[test]
    fn decisions_follow_the_mac_rules() {
        let m = sample();
        let inst = |b, v: &str| InstalledVersion {
            version: v.into(),
            build: b,
        };
        let p = UpdatePolicy::default();
        let os = (10, 0, 26200);
        assert_eq!(
            m.evaluate(&inst(116, "0.15.1"), &p, os, false),
            UpdateDecision::Available
        );
        assert_eq!(
            m.evaluate(&inst(117, "0.16.0"), &p, os, false),
            UpdateDecision::UpToDate
        );
        assert_eq!(
            m.evaluate(&inst(118, "0.16.1"), &p, os, false),
            UpdateDecision::DowngradeRefused
        );
        assert_eq!(
            m.evaluate(&inst(116, "0.17.0"), &p, os, false),
            UpdateDecision::InconsistentVersion
        );
        let mut q = UpdatePolicy::default();
        q.quarantine(117, "failed its health check", "t");
        assert_eq!(
            m.evaluate(&inst(116, "0.15.1"), &q, os, false),
            UpdateDecision::Quarantined
        );
        assert_eq!(
            m.evaluate(&inst(116, "0.15.1"), &q, os, true),
            UpdateDecision::Available
        );
        let mut s = UpdatePolicy::default();
        s.see(120);
        assert_eq!(
            m.evaluate(&inst(116, "0.15.1"), &s, os, false),
            UpdateDecision::StaleFeed(120)
        );
        let d = m.evaluate(&inst(116, "0.15.1"), &p, (10, 0, 17763), false);
        assert_eq!(decision_name(&d), "requires-newer-windows");
    }
}
