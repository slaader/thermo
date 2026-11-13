//! The one version and build number of this Thermo build, shared by the app (`ready` reply,
//! settings), the service (`hello`), the `thermo` CLI and the installer. Both come from the
//! repository's `Config/Version.txt` and `Config/BuildNumber.txt` (read by `build.rs`), the same
//! files the Mac build reads, so one release has one build number on every platform.
//!
//! The MSI cannot carry the semver: Windows Installer compares only `major.minor.build` (the
//! fourth field is ignored, and the third may be at most 65535). Thermo orders releases by build
//! number, and the build is strictly increasing across releases while major/minor never go down,
//! so `ProductVersion = major.minor.build` sorts exactly like Thermo's own order ([`msi_version`]).

/// `CFBundleShortVersionString` equivalent, e.g. `0.15.1`.
pub const VERSION: &str = env!("THERMO_VERSION");
/// `CFBundleVersion` equivalent: the strictly increasing build number.
pub const BUILD: i64 = parse_build(env!("THERMO_BUILD"));

const fn parse_build(s: &str) -> i64 {
    let b = s.as_bytes();
    let mut i = 0;
    let mut n: i64 = 0;
    while i < b.len() {
        n = n * 10 + (b[i] - b'0') as i64;
        i += 1;
    }
    n
}

/// Windows Installer `ProductVersion` for `version` + `build`: `major.minor.build`.
/// Errors when the MSI limits (major, minor ≤ 255; build ≤ 65535) or the semver form are violated.
pub fn msi_version(version: &str, build: i64) -> Result<String, String> {
    let parts: Vec<u32> = version
        .split('.')
        .map(|p| {
            p.parse::<u32>()
                .map_err(|_| format!("not semver x.y.z: {version}"))
        })
        .collect::<Result<_, _>>()?;
    let [major, minor, _patch] = parts[..] else {
        return Err(format!("not semver x.y.z: {version}"));
    };
    if major > 255 || minor > 255 {
        return Err(format!("MSI allows major and minor up to 255: {version}"));
    }
    if !(1..=65535).contains(&build) {
        return Err(format!("MSI allows a build field of 1..=65535: {build}"));
    }
    Ok(format!("{major}.{minor}.{build}"))
}

/// `Thermo <version> (build <build>)`, as `thermo version` and the Mac print it.
pub fn display() -> String {
    format!("Thermo {VERSION} (build {BUILD})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_come_from_the_config_files() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../Config");
        if std::env::var_os("THERMO_CONFIG_DIR").is_none() {
            let v = std::fs::read_to_string(dir.join("Version.txt")).unwrap();
            let b = std::fs::read_to_string(dir.join("BuildNumber.txt")).unwrap();
            assert_eq!(VERSION, v.trim());
            assert_eq!(BUILD, b.trim().parse::<i64>().unwrap());
        }
        assert!(msi_version(VERSION, BUILD).is_ok());
    }

    #[test]
    fn msi_version_is_major_minor_build() {
        assert_eq!(msi_version("0.15.1", 115).unwrap(), "0.15.115");
        assert_eq!(msi_version("1.0.0", 65535).unwrap(), "1.0.65535");
        assert!(msi_version("0.15", 115).is_err());
        assert!(msi_version("0.15.1-beta", 115).is_err());
        assert!(msi_version("256.0.0", 1).is_err());
        assert!(msi_version("0.256.0", 1).is_err());
        assert!(msi_version("0.15.1", 65536).is_err());
        assert!(msi_version("0.15.1", 0).is_err());
    }

    /// The property the mapping relies on: Thermo's order (build) and MSI's order agree for every
    /// sequence of releases where the build increases and major/minor never decrease.
    #[test]
    fn msi_order_follows_build_order() {
        let releases = [
            ("0.14.0", 113),
            ("0.15.0", 114),
            ("0.15.1", 115),
            ("0.15.2", 116),
            ("0.16.0", 117),
            ("1.0.0", 118),
        ];
        let key = |v: &str| -> Vec<u32> { v.split('.').map(|p| p.parse().unwrap()).collect() };
        for w in releases.windows(2) {
            let a = key(&msi_version(w[0].0, w[0].1).unwrap());
            let b = key(&msi_version(w[1].0, w[1].1).unwrap());
            assert!(a < b, "{:?} !< {:?}", w[0], w[1]);
        }
    }
}
