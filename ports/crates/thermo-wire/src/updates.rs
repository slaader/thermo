//! Mirror of the data model in `Sources/ThermoCore/Updates.swift`: signed envelope, manifest,
//! semver, policy and the install decision. Signature verification (Ed25519) and hashing live in
//! `thermo-core::update`.
//!
//! Other platforms: a Windows feed carries a different manifest ([`crate::updates_windows`]) with
//! its own `product` (`cz.sgdovin.Thermo.windows`) and a required `platform` (`windows-x64`), so a
//! Mac – which ignores unknown keys – still refuses it through the product check (and because it has
//! no `helpers`), and a Windows client refuses a Mac manifest the same way.

use crate::util::base64_decode;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fmt;

/// Swift `SemVer`: MAJOR.MINOR.PATCH with optional prerelease, no build metadata.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SemVer {
    pub major: i64,
    pub minor: i64,
    pub patch: i64,
    pub prerelease: Vec<String>,
}

fn numeric(s: &str) -> Option<i64> {
    if s.is_empty() || !s.bytes().all(|c| c.is_ascii_digit()) || (s != "0" && s.starts_with('0')) {
        return None;
    }
    s.parse().ok()
}

impl SemVer {
    pub fn new(major: i64, minor: i64, patch: i64) -> Self {
        SemVer {
            major,
            minor,
            patch,
            prerelease: vec![],
        }
    }
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.splitn(2, '-');
        let core: Vec<&str> = parts.next()?.split('.').collect();
        if core.len() != 3 || text.contains('+') {
            return None;
        }
        let mut numbers = vec![];
        for c in core {
            let n = numeric(c)?;
            if n > 999_999 {
                return None;
            }
            numbers.push(n);
        }
        let mut pre = vec![];
        if let Some(p) = parts.next() {
            pre = p.split('.').map(String::from).collect::<Vec<_>>();
            for id in &pre {
                if id.is_empty()
                    || id.chars().count() > 32
                    || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
                {
                    return None;
                }
                if id.bytes().all(|c| c.is_ascii_digit()) && numeric(id).is_none() {
                    return None;
                }
            }
        }
        Some(SemVer {
            major: numbers[0],
            minor: numbers[1],
            patch: numbers[2],
            prerelease: pre,
        })
    }
    pub fn is_prerelease(&self) -> bool {
        !self.prerelease.is_empty()
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if !self.prerelease.is_empty() {
            write!(f, "-{}", self.prerelease.join("."))?;
        }
        Ok(())
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SemVer {
    /// SemVer 2.0.0 §11 precedence (Swift `<`; Swift's `Int(x)` also accepts a leading sign).
    fn cmp(&self, b: &Self) -> Ordering {
        let a = self;
        let c = (a.major, a.minor, a.patch).cmp(&(b.major, b.minor, b.patch));
        if c != Ordering::Equal {
            return c;
        }
        match (a.prerelease.is_empty(), b.prerelease.is_empty()) {
            (true, true) => return Ordering::Equal,
            (true, false) => return Ordering::Greater,
            (false, true) => return Ordering::Less,
            _ => {}
        }
        for (x, y) in a.prerelease.iter().zip(&b.prerelease) {
            if x == y {
                continue;
            }
            return match (x.parse::<i64>().ok(), y.parse::<i64>().ok()) {
                (Some(i), Some(j)) => i.cmp(&j),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                _ => x.cmp(y),
            };
        }
        a.prerelease.len().cmp(&b.prerelease.len())
    }
}

/// Swift `UpdateFeed`.
pub mod feed {
    pub const CHANNEL: &str = "stable";
    pub const PRODUCT: &str = "cz.sgdovin.Thermo";
    pub const ENTRY_POINT: &str = "stable.json";
    pub fn release_directory(build: i64) -> String {
        format!("releases/{build}")
    }
}

/// Swift `UpdateManifest.Helpers`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Helpers {
    pub trace_sha256: String,
    pub agent_sha256: String,
}

/// Swift `UpdateManifest.Source`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub revision: String,
    pub dirty: bool,
}

/// Swift `UpdateManifest` (schema 2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateManifest {
    pub schema: i64,
    pub product: String,
    pub channel: String,
    pub version: String,
    pub build: i64,
    #[serde(rename = "minimumOS")]
    pub minimum_os: String,
    pub url: String,
    pub sha256: String,
    pub size: i64,
    pub helpers: Helpers,
    pub keys: Vec<String>,
    pub source: Source,
    pub notes: String,
    pub published_at: String,
}

/// Swift `UpdateError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateError {
    InvalidManifest(String),
    InvalidEnvelope(String),
    BadSignature,
    NoTrustedKey,
    HashMismatch,
    SizeMismatch,
    BundleMismatch(String),
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UpdateError::InvalidManifest(s) => write!(f, "invalid manifest: {s}"),
            UpdateError::InvalidEnvelope(s) => write!(f, "invalid signed envelope: {s}"),
            UpdateError::BadSignature => {
                write!(f, "manifest signature does not verify with any trusted key")
            }
            UpdateError::NoTrustedKey => write!(f, "no trusted update key is configured"),
            UpdateError::HashMismatch => {
                write!(f, "downloaded archive SHA-256 differs from the manifest")
            }
            UpdateError::SizeMismatch => {
                write!(f, "downloaded archive size differs from the manifest")
            }
            UpdateError::BundleMismatch(s) => {
                write!(f, "update bundle does not match the manifest: {s}")
            }
        }
    }
}

impl std::error::Error for UpdateError {}

/// `true` for 64 lowercase hex digits.
pub fn is_hex64(s: &str) -> bool {
    crate::models::is_lower_hex64(s)
}

/// `true` for a 40-digit lowercase git revision.
pub fn is_revision(s: &str) -> bool {
    s.len() == 40
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

/// Raw 32-byte Ed25519 public key from its base64 form (surrounding whitespace ignored, as in
/// `UpdateSignature.publicKeys`). CryptoKit accepts any 32 bytes here (see the probe fixture).
pub fn public_key_bytes(base64: &str) -> Option<[u8; 32]> {
    let raw = base64_decode(base64.trim_matches(|c: char| c.is_whitespace()))?;
    raw.try_into().ok()
}

/// Operating-system version "a[.b[.c]]".
pub fn os_version(s: &str) -> Option<(i64, i64, i64)> {
    let p: Vec<Option<i64>> = s.split('.').map(|x| x.parse::<i64>().ok()).collect();
    if !(1..=3).contains(&p.len()) || !p.iter().all(|x| x.is_some_and(|v| v >= 0)) {
        return None;
    }
    let v = |i: usize| p.get(i).copied().flatten().unwrap_or(0);
    Some((v(0), v(1), v(2)))
}

/// Relative path inside the feed (no "..", no query) or an absolute https URL.
pub fn valid_url(s: &str) -> bool {
    if s.is_empty()
        || s.len() > 2048
        || s.chars()
            .any(|c| c.is_whitespace() || c == '?' || c == '#' || c == '\\')
    {
        return false;
    }
    if s.starts_with("https://") {
        // Swift: URL(string:) != nil, which since macOS 14 accepts every string left at this point
        // (even "https://"; see the probe fixture).
        return true;
    }
    if s.contains(':') || s.starts_with('/') {
        return false;
    }
    !s.split('/').any(|c| c == ".." || c == "." || c.is_empty())
}

impl UpdateManifest {
    pub const SCHEMA_VERSION: i64 = 2;
    pub const MAX_BYTES: usize = 64 * 1024;
    pub const MAX_ARCHIVE: i64 = 512 * 1024 * 1024;

    pub fn semver(&self) -> Option<SemVer> {
        SemVer::parse(&self.version)
    }

    /// Swift `UpdateManifest.decode`: size cap, JSON decode, validate.
    pub fn decode(data: &[u8]) -> Result<Self, UpdateError> {
        if data.len() > Self::MAX_BYTES {
            return Err(UpdateError::InvalidManifest("manifest too large".into()));
        }
        let m: UpdateManifest = serde_json::from_slice(data)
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
        if !valid_url(&self.url) {
            return bad("invalid url".into());
        }
        if !is_hex64(&self.sha256)
            || !is_hex64(&self.helpers.trace_sha256)
            || !is_hex64(&self.helpers.agent_sha256)
        {
            return bad("invalid sha256".into());
        }
        if self.size <= 0 || self.size > Self::MAX_ARCHIVE {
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
        Ok(())
    }
}

/// Swift `UpdateEnvelope.Signature`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signature {
    /// Base64 raw public key (informational; only already trusted keys count).
    pub key: String,
    pub signature: String,
}

/// Swift `UpdateEnvelope`: the exact manifest bytes (base64) plus 1–4 Ed25519 signatures.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateEnvelope {
    pub format: String,
    pub version: i64,
    pub manifest: String,
    pub signatures: Vec<Signature>,
}

impl UpdateEnvelope {
    pub const FORMAT_NAME: &'static str = "cz.sgdovin.Thermo.update-envelope";
    pub const MAX_BYTES: usize = 128 * 1024;
    pub fn new(manifest: &[u8], signatures: Vec<Signature>) -> Self {
        UpdateEnvelope {
            format: Self::FORMAT_NAME.into(),
            version: 1,
            manifest: crate::util::base64_encode(manifest),
            signatures,
        }
    }
    /// Pretty, key-sorted JSON plus a newline (Swift `encoded()`; whitespace differs, which is
    /// irrelevant: signatures cover the decoded manifest bytes, not the envelope).
    pub fn encoded(&self) -> Vec<u8> {
        let value = serde_json::to_value(self).expect("envelope serializes");
        let mut out = serde_json::to_vec_pretty(&value).expect("value serializes");
        out.push(b'\n');
        out
    }
}

/// Swift `InstalledVersion`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledVersion {
    pub version: String,
    pub build: i64,
}

/// Swift `UpdatePolicy.Quarantined`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quarantined {
    pub build: i64,
    pub reason: String,
    pub at: String,
}

/// Swift `UpdatePolicy` (`Updates/policy.json`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdatePolicy {
    pub highest_seen_build: i64,
    pub quarantine: Vec<Quarantined>,
}

impl UpdatePolicy {
    pub fn is_quarantined(&self, build: i64) -> bool {
        self.quarantine.iter().any(|q| q.build == build)
    }
    pub fn see(&mut self, build: i64) {
        self.highest_seen_build = self.highest_seen_build.max(build);
    }
    pub fn quarantine(&mut self, build: i64, reason: &str, at: &str) {
        self.quarantine.retain(|q| q.build != build);
        self.quarantine.push(Quarantined {
            build,
            reason: reason.into(),
            at: at.into(),
        });
        let n = self.quarantine.len();
        if n > 20 {
            self.quarantine.drain(0..n - 20);
        }
    }
    pub fn release(&mut self, build: i64) {
        self.quarantine.retain(|q| q.build != build);
    }
}

/// Swift `UpdateDecision`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateDecision {
    UpToDate,
    Available,
    DowngradeRefused,
    RequiresNewerOs(String),
    InconsistentVersion,
    StaleFeed(i64),
    Quarantined,
}

impl UpdateDecision {
    pub fn evaluate(
        m: &UpdateManifest,
        installed: &InstalledVersion,
        policy: &UpdatePolicy,
        os: (i64, i64, i64),
        allow_quarantined: bool,
    ) -> Self {
        Self::evaluate_offer(
            m.build,
            &m.version,
            &m.minimum_os,
            installed,
            policy,
            os,
            allow_quarantined,
        )
    }

    /// The Swift rules over the three fields every platform's manifest has (the Windows manifest,
    /// `updates_windows::WindowsManifest`, uses the same order and outcomes).
    pub fn evaluate_offer(
        build: i64,
        version: &str,
        minimum_os: &str,
        installed: &InstalledVersion,
        policy: &UpdatePolicy,
        os: (i64, i64, i64),
        allow_quarantined: bool,
    ) -> Self {
        let Some(offered) = SemVer::parse(version) else {
            return UpdateDecision::InconsistentVersion;
        };
        if build < policy.highest_seen_build {
            return UpdateDecision::StaleFeed(policy.highest_seen_build);
        }
        if build < installed.build {
            return UpdateDecision::DowngradeRefused;
        }
        if build == installed.build {
            return UpdateDecision::UpToDate;
        }
        if let Some(current) = SemVer::parse(&installed.version) {
            if offered < current {
                return UpdateDecision::InconsistentVersion;
            }
        }
        if policy.is_quarantined(build) && !allow_quarantined {
            return UpdateDecision::Quarantined;
        }
        if let Some(min) = os_version(minimum_os) {
            if os < min {
                return UpdateDecision::RequiresNewerOs(minimum_os.to_string());
            }
        }
        UpdateDecision::Available
    }
    /// CLI name (the Mac prints "requires-newer-macos").
    pub fn name(&self) -> &'static str {
        match self {
            UpdateDecision::UpToDate => "up-to-date",
            UpdateDecision::Available => "available",
            UpdateDecision::DowngradeRefused => "downgrade-refused",
            UpdateDecision::RequiresNewerOs(_) => "requires-newer-macos",
            UpdateDecision::InconsistentVersion => "inconsistent-version",
            UpdateDecision::StaleFeed(_) => "stale-feed",
            UpdateDecision::Quarantined => "quarantined",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn semver() {
        let p = |s| SemVer::parse(s).unwrap();
        assert!(SemVer::parse("1.2").is_none());
        assert!(SemVer::parse("01.2.3").is_none());
        assert!(SemVer::parse("1.2.3+b").is_none());
        assert!(SemVer::parse("1.2.3-").is_none());
        assert!(SemVer::parse("1.2.3-01").is_none());
        assert!(SemVer::parse("1000000.0.0").is_none());
        assert!(p("1.0.0-alpha") < p("1.0.0-alpha.1"));
        assert!(p("1.0.0-alpha.1") < p("1.0.0-alpha.beta"));
        assert!(p("1.0.0-beta.2") < p("1.0.0-beta.11"));
        assert!(p("1.0.0-rc.1") < p("1.0.0"));
        assert!(p("0.14.0") > p("0.13.9"));
        assert_eq!(p("0.7.0-beta.2").to_string(), "0.7.0-beta.2");
    }
    #[test]
    fn urls() {
        assert!(valid_url("releases/100/Thermo-0.7.1-100.zip"));
        assert!(valid_url("https://example.org/x.zip"));
        assert!(!valid_url("../x.zip"));
        assert!(!valid_url("/abs.zip"));
        assert!(!valid_url("a//b"));
        assert!(!valid_url("http://x/y"));
        assert!(!valid_url("a b"));
        assert!(!valid_url("a?b"));
    }
    #[test]
    fn os() {
        assert_eq!(os_version("15"), Some((15, 0, 0)));
        assert_eq!(os_version("15.1.2"), Some((15, 1, 2)));
        assert_eq!(os_version("15.1.2.3"), None);
        assert_eq!(os_version("15.-1"), None);
        assert_eq!(os_version(""), None);
    }
}
