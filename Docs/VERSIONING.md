# Versioning

Thermo uses [Semantic Versioning 2.0.0](https://semver.org/) for the version people see and a
monotonically increasing build number for ordering builds.

| Field | Info.plist key | Source of truth | Example |
| --- | --- | --- | --- |
| Version | `CFBundleShortVersionString` | `Config/Version.txt` | `0.7.0` |
| Build | `CFBundleVersion` | `Config/BuildNumber.txt` | `99` |

`Tools/generate-project.py` writes both into `Config/App-Info.plist` and `Config/Widget-Info.plist`;
`Tools/build-app.sh` increments `Config/BuildNumber.txt` for every local build (or uses `THERMO_BUILD`).
Nothing else hard-codes a version: `thermo version`, `thermo update check`, the update manifest, the
app's menu and the pull API `ready` reply all read Info.plist.

## Rules

We apply the 1.x rules already, although Thermo is still below 1.0:

- **PATCH** (`0.7.0 → 0.7.1`): fixes only. No wire-protocol, account/auth or storage format change.
  Correcting how a value is measured while its name, unit and range stay the same is a fix (e.g.
  `memUsed` counted like Activity Monitor in 0.7.2), not a reinterpretation.
- **MINOR** (`0.7.x → 0.8.0`): new features, and new **optional** wire/storage fields that older
  clients ignore (e.g. GPU memory in readings in 0.6.0, `appVersion` in `ready` in 0.7.0).
- **MAJOR** (`0.x → 1.0.0`, `1.x → 2.0.0`): breaking changes — a field removed or reinterpreted, a
  changed authentication/pairing flow, a storage format old builds cannot read, the wire `major`
  bumped.
- **No prereleases are published.** Thermo has a single update channel (`stable`) for three home
  Macs; the publisher and the client refuse prerelease versions. Try a build on one Mac with
  `Tools/install-local.sh` instead.

## Builds versus versions

- The updater orders builds by **build number only** and never installs a lower build than the one
  installed (no downgrades; use `thermo update rollback`).
- Build order and version order must agree: a manifest with a higher build but a lower semver is
  rejected as a publisher error.
- Several local builds can share one version while it is being developed; a **published** release
  must have a version *and* a build strictly greater than every earlier tag and every release already
  in the feed directory.

## Releasing

1. Bump `Config/Version.txt` according to the rules (and the build, which `build-app.sh` does).
2. Add a `## [x.y.z] - YYYY-MM-DD (build N)` entry to `CHANGELOG.md`; its body becomes the release notes.
3. Commit. Run `Tools/publish-release.sh` (see [UPDATES.md](UPDATES.md#publishing-build-mac)). It
   refuses a dirty tree, a missing CHANGELOG entry, a prerelease, a version or build not strictly
   newer than every `v*` tag and every published release, and an app whose build receipt does not
   match HEAD; then it creates the annotated tag `vX.Y.Z` locally.
4. Push the tag and upload the feed directory yourself (immutable release first, `stable.json` last).

History: builds ≤ 96 were labelled 0.5.2; builds 97–98 (new optional memory fields) are 0.6.0;
build 99 (CLI and updates) is 0.7.0.
