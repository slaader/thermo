# Distribution through GitHub — plan

Status: **plan only, 2026-11-11. Nothing created on GitHub yet.** Decisions marked *(open)* need the owner.

Today Thermo ships from a private Forgejo (`mini-server:2222`) to a static feed on mini_server
(`local-ai/runtime/thermo-updates`, Caddy). The goal is that macOS, Windows and Linux installers and their
updates come from GitHub, while the existing trust model ([UPDATES.md](UPDATES.md)) stays: **trust comes from
the Ed25519 release key, not from the host.** GitHub becomes just another untrusted feed host.

## Repositories

| Option | Source | Downloads / feed | Trade-off |
| --- | --- | --- | --- |
| **A (recommended)** | private `thermo` (mirror of Forgejo `main`) | public `thermo-releases` repo: Releases + Pages | Clients download without a token; source stays private. |
| B | public `thermo` | same repo | Simplest; source is public. |
| C | private `thermo` only | private Releases | Every client would need a GitHub token to update — rejected. |

*(open)* owner/organisation name, A or B, licence if B.

## One release = all platforms

- One version and one **build number** per release across macOS, Windows and Linux. The updater orders by
  build only, so platforms never disagree about "newer".
- A platform that has no change still gets the new build (re-packaged), so `Update all Macs/PCs` stays simple.
- CHANGELOG heading stays mandatory; sections may be tagged `[macOS]`, `[Windows]`, `[Linux]`.

## Feed layout on GitHub

```
Release v0.15.0 (immutable release, tag v0.15.0)
  Thermo-0.15.0-120-macos-arm64.zip
  Thermo-0.15.0-120-windows-x64.msi
  Thermo-0.15.0-120-linux-x86_64.AppImage / .deb / .rpm
  stable-macos.json  stable-windows.json  stable-linux.json      immutable envelope copies

GitHub Pages (thermo-releases/gh-pages), the only mutable entry points:
  /feed/stable-macos.json      → envelope, url = absolute GitHub release asset URL
  /feed/stable-windows.json
  /feed/stable-linux.json
```

- Envelope format unchanged (`cz.sgdovin.Thermo.update-envelope` v1); the manifest gains
  `"platform": "macos-arm64" | "windows-x64" | "linux-x86_64"` and an **absolute** `url` restricted to an
  allow-listed prefix (`https://github.com/<owner>/thermo-releases/releases/download/`). Clients follow
  GitHub's redirect to `objects.githubusercontent.com` but keep the byte caps and verify SHA-256.
- GitHub *immutable releases* are enabled, so a published asset cannot be replaced (the property the
  `releases/<build>` directory gives today).
- mini_server stays as a LAN mirror: a scheduled job rsyncs the Pages feed + assets, so Macs keep their
  current feed URL and the home network does not depend on GitHub.
- Stale-feed / replay protection, quarantine and rollback rules are unchanged.

## "Update service"

There is deliberately **no server code**: the service is the static signed feed above plus the clients'
updaters. What runs on GitHub:

1. **`build.yml`** (push to `main`, PRs): matrix `macos-26 arm64` (Swift, pinned Xcode from
   `Config/Toolchain.txt`), `windows-2025` (Rust MSVC + Tauri → MSI), `ubuntu-24.04` (Rust → AppImage, deb,
   rpm). Runs the tier tests. Uploads unsigned artefacts with **GitHub artifact attestations**
   (build provenance).
2. **`release.yml`** (tag `v*`): rebuilds, attests, creates a *draft* release with unsigned artefacts and
   unsigned manifests.
3. **Signing stays off GitHub** *(recommended)*: on the build Mac, `Tools/sign-release.sh <tag>` downloads
   the draft, verifies attestations, rebuilds the macOS artefact locally and checks it is byte-identical
   (builds are reproducible), signs the three envelopes with the Keychain key, uploads them, publishes the
   release and updates Pages. The Ed25519 key never leaves the Mac.
   Alternative: key as a GitHub *environment* secret with a required reviewer — simpler, weaker *(open)*.
4. **`feed-mirror`** (cron on mini_server, not GitHub): mirror for the LAN.

## Installers

| Platform | Format | Signing | Install |
| --- | --- | --- | --- |
| macOS | `.zip` of `Thermo.app` + first-install script; optional `.pkg` later | ad-hoc today. For other people's Macs a Developer ID + notarization avoids Gatekeeper prompts *(open, paid)* | first install: script with sudo (root installer, collectors, keys); then `thermo update` |
| Windows | `.msi` (WiX via Tauri bundler, per-machine) | unsigned → SmartScreen warning; Azure Trusted Signing or an OV certificate removes it *(open, paid)* | installs app, `thermo.exe` on PATH, `ThermoCollector` service, keys in `%ProgramFiles%\Thermo\keys`; then in-app/`thermo update` |
| Linux | `.deb`, `.rpm`, `.AppImage` | packages signed with the same release process (detached signature) | deb/rpm install the systemd collector unit; AppImage = viewer only (no root collector) |

## Migration steps (when approved)

1. Create the repos, push `main`, enable immutable releases and Pages.
2. Add `platform` + absolute-URL support to the Mac updater; ship it from the current feed first, so Macs
   learn the new manifest fields before any GitHub-hosted release exists.
3. First tri-platform release; publish to GitHub and mirror to mini_server.
4. Optionally point Macs' default feed at GitHub with mini_server as fallback.
