//! Version and build of this binary: the shared `thermo-version` constants (Config/Version.txt,
//! Config/BuildNumber.txt; one build number per release on every platform). The updater orders
//! releases by build only.

use thermo_wire::updates::InstalledVersion;

pub fn version() -> &'static str {
    thermo_version::VERSION
}

pub fn build() -> i64 {
    thermo_version::BUILD
}

pub fn this() -> InstalledVersion {
    InstalledVersion {
        version: version().to_string(),
        build: build(),
    }
}
