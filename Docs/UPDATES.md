# Updates

Thermo updates itself from a signed feed: `thermo update` on the command line, or
**Zkontrolovat aktualizace… / Aktualizovat na …** in the app menu. Versions: [VERSIONING.md](VERSIONING.md).
Commands and exit codes: [CLI.md](CLI.md).

## Trust model

The app is ad-hoc signed (no Developer ID, no notarization), so Gatekeeper and code-signing
identity cannot authenticate an update. Instead:

- Every release has a **manifest** (JSON) signed with an **Ed25519** key (CryptoKit
  `Curve25519.Signing`). The signature covers the exact manifest bytes.
- The **public** key(s) are embedded in the app at build time (`Config/UpdatePublicKeys.txt` →
  Info.plist `ThermoUpdatePublicKeys`; several lines = key rotation). The private key stays in the
  build Mac's login Keychain and never enters the repository.
- The manifest pins the archive's **SHA-256 and size** and the **SHA-256 of the two root helpers**.
- The transport (HTTPS, file share, mirror) is therefore not trusted. A malicious feed can only
  withhold updates or replay an older signed manifest, which the client refuses as a downgrade.
- After download the client also checks the bundle: identifier `cz.sgdovin.Thermo`, Info.plist
  version/build equal to the manifest, `codesign --verify --deep --strict`, helper hashes equal to the
  manifest.

## Manifest

`<feed>/<channel>/manifest.json` and `<feed>/<channel>/manifest.sig` (base64 Ed25519 signature):

```json
{
  "schema": 1,
  "channel": "stable",
  "version": "0.7.0",
  "build": 99,
  "minimumOS": "15.0",
  "url": "Thermo-0.7.0-99.zip",
  "sha256": "…64 hex…",
  "size": 5242880,
  "helpers": { "traceSha256": "…", "agentSha256": "…" },
  "notes": "### Added\n- …",
  "publishedAt": "2026-11-07T20:00:00Z"
}
```

`url` may be relative to the manifest (as produced by default) or absolute (`--base-url`). Unknown
fields are ignored, so the schema can grow compatibly; incompatible changes bump `schema`. The client
rejects: an invalid signature, unknown schema, a version that is not semver, a prerelease on `stable`,
a manifest for another channel, an archive > 512 MB, and a higher build carrying a lower version.

Channels: `stable` (final releases only) and `beta` (prereleases and final releases). A Mac follows
one channel: `--channel`, else `defaults write cz.sgdovin.Thermo updateChannel beta`, else `stable`.

## Feed URL and hosting

The feed is a base URL; the client reads `<feed>/<channel>/manifest.json`. Resolution order:
`--feed <url>` → `defaults write cz.sgdovin.Thermo updateFeedURL <url>` → Info.plist
`ThermoUpdateFeedURL` (from `Config/UpdateFeedURL.txt` at build time; empty = updates off).
Supported schemes: `https://` and `file://` (file is used for tests and for a mounted share).

Recommended hosting (to be decided):

1. **Static directory served by Caddy on mini_server** (recommended): e.g.
   `https://mini-server.home.sgdovin.xyz/thermo/updates/{stable,beta}/…`. Stable URL per channel,
   atomic replace by uploading the zip first and then `manifest.sig` + `manifest.json` (`rsync` or
   `scp` from the build Mac). No API tokens, works for every Mac on the LAN/tailnet.
2. **Forgejo Releases** on the existing origin: attach the three files to release `vX.Y.Z`. Forgejo
   has no per-channel "latest asset" URL that also distinguishes prereleases, so the manifest would
   still need a fixed location (e.g. a `updates` branch served raw, or the Caddy directory above) and
   point to the release asset via an absolute `url` (`--base-url`). Private repositories also need a
   token for asset downloads.

## Publishing (build Mac)

One-time key setup:

```sh
swift Tools/release-key.swift keygen --keychain      # prints the public key
echo '<public key>' >> Config/UpdatePublicKeys.txt   # commit; every later build trusts it
```

Each release (after bumping `Config/Version.txt`, adding the CHANGELOG entry and committing):

```sh
Tools/publish-release.sh --channel stable                 # → Build/Releases/stable/
Tools/publish-release.sh --channel beta --out /tmp/feed --dry-run --key-file /tmp/test.key
```

`publish-release.sh` builds with the committed build number (`THERMO_BUILD`), or packages `--app`;
refuses a dirty tree, a missing `## [x.y.z]` CHANGELOG entry, a version/build not newer than every
`v*` tag and than the manifest already in the output directory, a prerelease on stable, and (unless
`--dry-run`) a key not listed in `Config/UpdatePublicKeys.txt`; zips with `ditto -c -k --keepParent`,
writes and signs the manifest, verifies the signature, and creates the annotated tag `vX.Y.Z` locally
(not with `--dry-run`). It never uploads or pushes.

## Client flow

`thermo update check`: fetch `manifest.json` + `.sig` → verify the signature with the embedded keys →
validate → compare with the installed app (`/Applications/Thermo.app` Info.plist):
`available` (exit 10), `up-to-date`, `downgrade-refused`, `requires-newer-macos` (exit 0), or
`inconsistent-version`/`wrong-channel` (exit 12). The result is cached in
`~/Library/Caches/cz.sgdovin.Thermo/Updates/last-check.json`.

`thermo update` / `thermo update apply`:

1. Lock (`Updates/update.lock`), check, confirm (`--yes` without a terminal).
2. Download to `~/Library/Caches/cz.sgdovin.Thermo/Updates/<build>/`, verify size and SHA-256.
3. `ditto -x -k` into `<build>/unpacked/`; the archive must contain only `Thermo.app`.
4. Verify bundle id, version, build, `codesign --verify --deep --strict`, helper hashes.
5. **Root step** only if the manifest's helper hashes differ from
   `/Library/PrivilegedHelperTools/cz.sgdovin.Thermo/thermo-{trace,agent}`: the new bundle's
   `install-collector.sh` runs exactly as in `install-local.sh` via `sudo -n`. If that is not possible
   the client prints the one command to run in a terminal and exits **11**; it never prompts for a
   password (the GUI shows the command in an alert). Rerun `thermo update` afterwards.
6. **Hand-off**: the client copies the NEW bundle's `Contents/Resources/update-install.sh` and starts it
   as its own launchd job `cz.sgdovin.Thermo.updater` in `gui/<uid>`, so it survives the bootout of
   the LaunchAgent (which kills the app, including the GUI that started the update).
7. The installer: verifies the staged app → `launchctl bootout gui/<uid>/cz.sgdovin.Thermo`, stops
   other Thermo GUI processes (not the waiting CLI) → moves the current app to
   `~/Library/Caches/ThermoBuildTests/Thermo-previous.app` (shared with `install-local.sh`) → moves
   the staged copy into `/Applications/Thermo.app` → stops the old widget extension, `lsregister`,
   bootstrap + kickstart the LaunchAgent → **health check**.
8. Health check: Info.plist build = expected; code signature valid; the new binary's
   `version --json` reports the build; `launchctl print` shows the agent `running` within `--timeout`
   seconds (default 60) with its executable inside the new bundle; the same pid is still alive 5 s later.
9. On failure: automatic **rollback** — the failed copy goes to `Updates/failed-<build>-<ts>.app`, the
   previous copy is restored, its helpers are restored with `sudo -n` if they differ (otherwise the
   command is logged and reported), the agent is restarted and checked (exit **13**).
10. The result is written to `Updates/state.json` (`installed`, `rolled_back`, `rollback_failed`,
    `failed`, `restored`); the CLI waits for it unless `--no-wait`.

`thermo update rollback` swaps `/Applications/Thermo.app` with `Thermo-previous.app` using the same
installer (so running it again rolls forward), restarts and checks the agent.

Logs: `~/Library/Logs/Thermo/update.log` (client and installer); simulation uses `update-simulate.log`.

## GUI

`UpdateMonitor` checks 2 minutes after launch and every 4 hours (only when a feed and a key are
configured). The app menu shows **Zkontrolovat aktualizace…** (Check for Updates…) or, when a build is
available, **Aktualizovat na 0.7.1 (build 100)…**. Choosing it shows the release notes, then runs the
same stage → root step → hand-off path as the CLI; the installer then restarts Thermo.

## Home Hub

Since 0.7.0 the pull API's `ready` reply contains optional `appVersion` (semver) and `appBuild`.
Home Hub can compare them with the feed manifest to show "update available" per Mac. Older Thermo
builds omit the fields.

## Testing without touching the installation

`--simulate --prefix <dir>` installs into `<dir>/Thermo.app` and keeps state, staging and the
previous copy under `<dir>/.thermo-updates` and `<dir>/.thermo-backup`. It skips launchd for the
agent, LaunchServices, WidgetKit, process kills and every sudo step (the root-step decision is still
reported). `--trust-key <base64|file>` adds a test public key; `--test-fail-health` injects a failed
health check to exercise the automatic rollback.

```sh
T=$(mktemp -d)
swift Tools/release-key.swift keygen --out $T/test.key > $T/test.pub
Tools/publish-release.sh --dry-run --app Build/Thermo.app --out $T/feed --key-file $T/test.key
mkdir $T/prefix && ditto /Applications/Thermo.app $T/prefix/Thermo.app      # an older build
thermo update check --feed file://$T/feed --trust-key $T/test.pub --simulate --prefix $T/prefix   # exit 10
thermo update apply --yes --feed file://$T/feed --trust-key $T/test.pub --simulate --prefix $T/prefix
thermo update rollback --yes --simulate --prefix $T/prefix
```

## Open decisions

- Hosting: Caddy static directory (recommended) or Forgejo Releases.
- Key storage: login Keychain of the build Mac (implemented) vs. a hardware-backed key / offline
  backup of the private key (losing it means shipping a build with a new public key via a manual install).
- Channel names: `stable` and `beta` implemented.
