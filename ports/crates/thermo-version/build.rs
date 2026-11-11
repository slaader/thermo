//! Reads the repository's `Config/Version.txt` and `Config/BuildNumber.txt` (the Mac's numbering,
//! Docs/VERSIONING.md, Docs/GITHUB-DISTRIBUTION.md) so the app, the service, the CLI and the MSI all
//! carry the same version and build. `THERMO_CONFIG_DIR` points elsewhere (tests, packaging copies).

use std::path::PathBuf;

fn read(dir: &std::path::Path, name: &str) -> String {
    let p = dir.join(name);
    println!("cargo:rerun-if-changed={}", p.display());
    std::fs::read_to_string(&p)
        .unwrap_or_else(|e| panic!("thermo-version: cannot read {}: {e}", p.display()))
        .trim()
        .to_string()
}

fn main() {
    println!("cargo:rerun-if-env-changed=THERMO_CONFIG_DIR");
    let dir = std::env::var_os("THERMO_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../../Config")
        });
    let version = read(&dir, "Version.txt");
    let build = read(&dir, "BuildNumber.txt");
    let parts: Vec<&str> = version.split('.').collect();
    let numeric = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if parts.len() != 3 || !parts.iter().all(|p| numeric(p)) {
        panic!("thermo-version: Config/Version.txt must be final semver x.y.z, got {version:?}");
    }
    if !numeric(&build) {
        panic!("thermo-version: Config/BuildNumber.txt must be a positive integer, got {build:?}");
    }
    println!("cargo:rustc-env=THERMO_VERSION={version}");
    println!("cargo:rustc-env=THERMO_BUILD={build}");
}
