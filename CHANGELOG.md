# Changelog

All notable changes to Thermo. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/);
versions follow [Semantic Versioning](https://semver.org/) as described in [Docs/VERSIONING.md](Docs/VERSIONING.md).
Each entry names the build number (CFBundleVersion) it was first released with. `Tools/publish-release.sh`
uses the body of the matching `## [x.y.z]` section as the release notes in the update manifest.

## [0.6.0] - 2026-11-07 (builds 97–98)

### Added
- Pull API readings and minute rows carry GPU memory, GPU allocated memory, memory pressure and swap
  (optional fields; older clients ignore them).

## [0.5.2] - 2026-11-07 (builds 91–96)

Last version before Semantic Versioning was adopted; the summary is reconstructed from the git history.

### Added
- RAM in widgets and shared with peers (91), connection accounts with username/password login (93),
  pull API with 1 s readings, minute rows on disk and disk space (95).

### Fixed
- Signed-out peers no longer lock out their address; 0 °C temperatures are dropped (96).
