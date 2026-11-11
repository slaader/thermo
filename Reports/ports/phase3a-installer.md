# Phase 3a — Windows installer (MSI)

Date: 2026-11-11 · Branch `feat/windows` · Worktree `~/git/thermo-windows` (head a9ff0aa) · **Not committed.**
Test PC: `ssh windows` (win / DESKTOP-P9D6A8S, Windows 11 Pro 26200, HVCI on, PawnIO 2.2.0 installed by
the coordinator). User-facing documentation: [Docs/WINDOWS-INSTALL.md](../../Docs/WINDOWS-INSTALL.md) (every
system change, properties, upgrade, uninstall, troubleshooting).

## Result

| Check | Mac | PC |
| --- | --- | --- |
| `cargo test --workspace` | all pass | all pass (incl. pipe, CNG, mutex tests) |
| `cargo clippy --workspace --all-targets -D warnings` | clean | clean (incl. all Win32 code) |
| `cargo fmt --all --check` | clean | clean |
| MSI build (`ports/installer/build-msi.ps1`) | — | `Thermo_0.14.0_x64.msi`, 11.4 MB, ICE: **one warning, ICE61** (accepted, below) |
| install / upgrade / opt-in / uninstall / PURGE uninstall / reinstall | — | all pass, details below |

Tests ran on a snapshot = HEAD + phase-3a files + the PawnIO thermo-sys work, because the phase-3b agent
edits the same worktree concurrently (see "Integration").

## Design

**Tauri's bundler with a custom WiX template plus a fragment**, not a standalone WiX project. Tauri
still builds the app and front end, fetches WiX 3.14, runs candle/light with the util extension and
localises; Thermo supplies `bundle.windows.wix.template` (`ports/installer/wix/main.wxs`, handlebars) and
`fragmentPaths` (`thermo.wxs`). The stock template is not acceptable for a product that installs a
LocalSystem service:

* it reads `INSTALLDIR` from **HKCU** (user-writable) and offers a folder dialog — the folder holds the
  SYSTEM service binary, so a user could steer where SYSTEM's executable lives. Now `SetDirectory`
  pins `INSTALLDIR = [ProgramFiles64Folder]Thermo\` in both sequences (even a command-line value loses);
* `AUTOLAUNCHAPP` launches the app from the execute sequence — as SYSTEM when the phase-3b updater runs
  msiexec. Removed; the app starts only from the interactive ExitDialog checkbox (client process = user);
* HKCU keypaths, desktop shortcut, `REINSTALLMODE=amus` (ICE40), WebView2 bootstrapper (Windows 11 has
  WebView2; `webviewInstallMode: skip`).

Facts that shaped it (tauri-bundler 2.10.4, the one in tauri-cli 2.12.4): candle gets only
`-dSourceDir=<main exe>`; fragments are passed to candle **unrendered**; the WiX child processes get an
**empty environment except `TAURI*`** variables. So the payload directory, version and build reach WiX as
`$(env.TAURI_THERMO_PAYLOAD|VERSION|BUILD)`, set by `build-msi.ps1`; without them the template stops with
`<?error?>` pointing at the script.

**Custom actions** are the installed `%ProgramFiles%\Thermo\thermo-service.exe msi-hook <action>`, run by
`WixQuietExec64` (DLL from the MSI Binary table, no window, stdout in the MSI log). Nothing runs from a
user-writable location.

| CA | When (InstallExecuteSequence) | Context | Does |
| --- | --- | --- | --- |
| `ThermoHookRollback` | rollback of `ThermoHookInstall`, first install only | SYSTEM | removes the firewall rule and a group it created |
| `ThermoHookInstall` | after InstallServices, before StartServices; not on uninstall | SYSTEM, `Return=check` | creates `Thermo Users` (+ marker), adds `[UserSID]` on a **first install only** (never SYSTEM/LocalService/BUILTIN SIDs — the updater's msiexec runs as SYSTEM), replaces every firewall rule named `Thermo (TCP 49286)`, sets service failure actions (5/30/120 s, reset 1 day, also non-crash), secures `%ProgramData%\Thermo\Logs` |
| `ThermoHookPawnIO` | after the install hook, when `&PawnIO=3` | SYSTEM, `Return=ignore` | SHA-256 pin + `WinVerifyTrust` on the bundled setup, then `-install -silent` unless PawnIO ≥ 2.2.0 is installed |
| `ThermoHookUninstall` | after DeleteServices, `REMOVE="ALL" AND NOT UPGRADINGPRODUCTCODE` | SYSTEM, `Return=ignore` | firewall rule; the group only if the marker says Thermo created it; `Run\Thermo` values that start this Thermo.exe in every **loaded** user hive and HKLM (+ `LoginItemDecided`); with `PURGE=1` the log folder |
| `ThermoHookPurgeUser` | after that, `PURGE="1"` | **impersonated** (uninstalling user) | deletes that user's `%APPDATA%`/`%LOCALAPPDATA%` `Thermo` and `cz.sgdovin.Thermo` — never a SYSTEM delete in a user-writable tree |

Service mode (`thermo-service`, SCM dispatcher; `--console` unchanged): StartPending → Running → on
Stop/Shutdown StopPending (10 s hint) → the loop, pipe listener and trace manager stop within 250 ms,
the trace manager stops ETW, then `stop_registered_sessions()` as a belt, Stopped with exit 0 or
service-specific 1 (so recovery applies). Panic hook stops ETW sessions too. Logging goes to
`%ProgramData%\Thermo\Logs\thermo-service.log` (ISO-8601 UTC, rotation at 4 MiB). Because users may
pre-create folders in `%ProgramData%`, the service opens `Thermo` and `Logs` **without following reparse
points**, refuses junctions/symlinks, sets owner Administrators + protected DACL with
`SeRestore/SeTakeOwnership`, holds both handles without `FILE_SHARE_DELETE`, and replaces a log file that
is a link, has several names or a foreign owner (`win/logfile.rs`). The sampler thread runs at
`THREAD_PRIORITY_ABOVE_NORMAL`; the CPU-temperature availability (PawnIO version and module, or the reason)
is logged at start.

**Pipe ACL:** group SID instead of one user (`O:BAD:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x0012008b;;;<Thermo Users>)`),
resolved as `<COMPUTER>\Thermo Users`, must be `SidTypeAlias`. A refused open now explains itself
(`endpoint::denied_message`: not a member, or added after this sign-in); the app shows it in Czech/English
instead of the generic "service not available", `thermo doctor` has a **Thermo Users group** check
(database membership vs. token, elevated = warn).

**App:** `mainBinaryName: "Thermo"` (installed as `Thermo.exe`; the CLI therefore lives in `bin\`).
Login item no longer via tauri-plugin-autostart on Windows: its backend writes **HKLM** Run whenever the
process is elevated and leaves the path unquoted. `login_item.rs` writes `HKCU\…\Run\Thermo =
"C:\Program Files\Thermo\Thermo.exe" --background`, honours/reset Task Manager's StartupApproved flag, and
on the first launch of the *installed* copy (exe dir = `HKLM\SOFTWARE\Thermo\InstallDir`) turns it on once
(`HKCU\Software\Thermo\LoginItemDecided`); dev builds never register. Label "Spustit při přihlášení".

**Versions:** new crate `ports/crates/thermo-version` (build.rs reads `Config/Version.txt` and
`Config/BuildNumber.txt`, `THERMO_CONFIG_DIR` overrides). Used by the app (`ready` now carries
`appVersion` **and `appBuild`**, settings `version`/`build`), the service (`hello.server_version`), the CLI
(`thermo version`, `status`) and checked by `build-msi.ps1` against the staged `thermo.exe`. ProductVersion
= `major.minor.build` (unit test: MSI order follows build order across version bumps).

**PawnIO (coordinator's update):** modules `ports/third_party/pawnio-modules/*` → `%ProgramFiles%\Thermo\pawnio\`
(main feature; `thermo-sys::windows::pawnio::module_dirs` looks in `<service dir>\pawnio` first — aligned,
verified: the installed service logs `CPU temperature: PawnIO 2.2.0, module C:\Program Files\Thermo\pawnio\AMDFamily17.bin`).
Optional feature `PawnIO`, *Teploty CPU a ventilátory (nainstaluje ovladač PawnIO)*, Level 2 (off),
selectable on the new feature page (WixUI_FeatureTree, licence/folder pages skipped) or `INSTALLPAWNIO=1`
/ `ADDLOCAL=PawnIO`. **Bundled, not downloaded:** the setup permits unmodified redistribution; bundling
keeps installs offline and deterministic and avoids an HTTPS downloader running as SYSTEM; it costs 3.4 MB.
The build script downloads it once from the pinned GitHub URL and checks SHA-256 + signer; the hook checks
both again before running it from the admin-only folder. Thermo never uninstalls PawnIO.

## Verification on the PC (summary of `D:\thermo-dev\inst\_p3a\*.log`)

1. **First install attempt (build 113) failed on purpose-worthy bugs and rolled back cleanly**: the
   rollback CA deleted the group it had created. Bugs fixed: `SC_ACTION_RESTART` needs `SERVICE_START`
   on the handle; the firewall rule enumeration matched nothing because windows-rs converts only exact
   `VARIANT` types and the enumerator hands out `VT_DISPATCH` — **the same bug made phase 2b's `thermo
   status/doctor` report "no firewall rule" for every machine** (fixed in `thermo-cli/src/win.rs` too).
2. **Install 0.14.0 build 113** (`/qn`): group created + `WIN\sgdov` added, 2 old rules named
   `Thermo (TCP 49286)` (phase 2's and one left by the failed attempt) replaced by one, recovery set.
   `sc qc/qfailure/qfailureflag`: LocalSystem, AUTO_START, RESTART 5000/30000/120000 ms, reset 86400,
   non-crash TRUE. Service log: pipe DACL with the group SID, CPU temperature via PawnIO.
   New SSH session: `where thermo` = `C:\Program Files\Thermo\bin\thermo.exe`; `thermo version` =
   `Thermo 0.14.0 (build 113)`; `status` all green; `doctor` all ✓ except the expected update-feed warning.
   ACLs: `keys\` and `UpdatePublicKeys.txt` inherit SYSTEM/Administrators/TrustedInstaller full, Users RX;
   `%ProgramData%\Thermo` and `\Logs` owner Administrators, SYSTEM/Administrators F, Users RX, not inherited.
3. **Pipe DACL under restricted tokens** (`pipe-acl-test.ps1`, CreateRestrictedToken + impersonation):
   full token OPENED; Administrators deny-only (= non-elevated admin / standard user) OPENED through the
   group; Administrators **and** Thermo Users deny-only → **error 5**. (`runas /trustlevel` does not run
   from the SSH session on this build of Windows, hence this method.)
4. **App headless + Mac streaming through the installed app:** installed `Thermo.exe --background` (WMI,
   session 0) logged `login item turned on (first launch after install)`, Run value quoted, connected to
   the service. Temp account `p3a-test` on the PC, Mac 0.15.1 CLI with `CFFIXED_USER_HOME` in the
   scratchpad: `hosts login` exit 3 (fingerprint `4db94710…570f`), `--accept-pin` → Connected;
   `hosts test win --seconds 40`: **160 snapshots, 4.00 Hz, sum_errors 0, source_trace_samples 158, max
   age 98 ms, 24 cores, `cpuTemperature` 74.25 °C, `gpuTemperature` 56 °C**; service log `scheduler trace
   started` / `stopped after 54.8 s: 220 frames`. No ETW session left (`logman query -ets`).
5. **Upgrade to build 114** (built from a local copy with `Config\BuildNumber.txt`=114, `/qn`, app
   running): old service stopped ("collector stopped", "ThermoCollector stopped"), new one started 1.4 s
   later (`Thermo 0.14.0 (build 114)`); the running app fell back to counters and reconnected after 10 s;
   `accounts.json`, `config.json`, `settings.json` hashes unchanged; group kept with its member, no user
   re-added (`add_user: None`). The old `Thermo.exe` was in use: MSI moved it aside (Restart Manager could
   not close a session-0 app; a `.rbf` is deleted at the next reboot), exit 0.
6. **PawnIO opt-in** on the installed product (`ADDLOCAL=PawnIO`): `PawnIO: setup verified (SHA-256,
   Authenticode); PawnIO 2.2.0.0 is already installed, not run`. A copy with one byte flipped, run through
   the hook by hand: refused with the hash mismatch, not executed. A same-build MSI rebuilt with fixes
   upgraded over it (feature state migrated, hook ran again, skipped).
7. **Uninstall** (no PURGE): files, service, PATH entry, firewall rule, Start menu entry, HKLM keys gone;
   group deleted (created by Thermo); `Run\Thermo` removed from the signed-in hive; logs and the four
   user-data folders kept; **PawnIO still installed and running**.
8. **Reinstall** (`INSTALLPAWNIO=1`): fresh group (new SID), user added, feature installed (setup verified,
   skipped). **PURGE=1 uninstall** (user data backed up first with `robocopy /COPYALL`): logs folder and
   `%ProgramData%\Thermo` removed, the four user folders removed by the impersonated action, PawnIO kept;
   backup restored with its protected ACLs, then deleted.
9. **Final reinstall** (`INSTALLPAWNIO=1`) and, in the *same* SSH session that ran msiexec, `thermo doctor`:
   `✗ Thermo Users group  this account was added to "Thermo Users" after it signed in…  → Sign out and
   back in (or restart); a new SSH session also works` — and in a new session ✓ (and `thermo` on PATH).

### ICE validation

`smoke.exe` (and light's built-in pass): only **ICE61** ("should remove only older versions of itself")
— accepted: it is the intended `AllowSameVersionUpgrades`, so a rebuilt MSI of the same build replaces the
installed one instead of installing side by side. ICE38/ICE43/ICE57 (per-machine Start menu shortcut)
are avoided with an HKCU keypath marker, as Tauri's own template does; nothing reads it.

## Files

New: `ports/installer/{build-msi.ps1, LICENSE.txt, wix/main.wxs, wix/thermo.wxs, wix/locale/cs-CZ.wxl}`,
`ports/crates/thermo-version/**`, `ports/crates/thermo-service/src/{install.rs, win/group.rs,
win/logfile.rs, win/msi.rs}`, `ports/app/src-tauri/src/login_item.rs`, `Docs/WINDOWS-INSTALL.md`, this report.
Changed: `ports/Cargo.toml` (member), `ports/Cargo.lock` (thermo-version only), `thermo-service`
(`Cargo.toml` features, `endpoint.rs`, `lib.rs`, `main.rs`, `win/{mod,pipe,server}.rs`), `thermo-cli`
(`Cargo.toml`, `lib.rs`, `legacy.rs`, `share.rs`, `platform.rs`, `status.rs`, `win.rs`, `tests/cli.rs`),
app (`Cargo.toml`, `tauri.conf.json`, `main.rs`, `local.rs`, `sharing.rs`, `ui/src/settings.ts`).

### Exactly what changed in `thermo-service/src/main.rs`

1. Module doc: service mode = `Thermo Users` group + log file; `msi-hook` line.
2. `use thermo_service::install::SERVICE_NAME` replaces the local `const SERVICE_NAME`;
   `stop_registered_sessions` imported.
3. Three lines at the top of `main()`: `msi-hook` → `thermo_service::win::msi::run(&args[1..])`.
4. Everything from `fn status` to the end of `mod service` (marked `// --- service mode (phase 3a)`):
   `STATUS` OnceLock, `status()/report()`, `service_main` (StartPending, `logfile::init`, start line with
   version, `install_cleanup`, `group::group_sid()` instead of the `AuthorizedUserSid` registry value,
   Running, `run`, `stop_registered_sessions`, Stopped with Win32 0 / service-specific 1). Console mode is
   untouched.

`win/server.rs`: `log()` → file/stderr with ISO time; `log_cpu_temperature()`; sampler priority; `hello`
version from thermo-version; one test.

## Integration with the concurrent phase-3b work

The updater agent has meanwhile added hooks into the same files: `update::service::on_start()` inside my
`service_main` (after `install_cleanup`) and in `run()`, `update::entry` dispatch in `main()`,
`ClientMessage::Update` handling in `server.rs`, `mod updates` in the app's `main.rs`, `local.rs`,
`sharing.rs`, `settings.ts`, and `pub mod update` in the CLI. Nothing of mine conflicts textually with
those hunks in the worktree as it is now; I tested on a snapshot with them stripped. Things for the
coordinator / 3b to align:

* keys: `%ProgramFiles%\Thermo\keys\UpdatePublicKeys.txt`, verbatim `Config/UpdatePublicKeys.txt`
  (comment lines + base64 keys);
* version/build: `thermo_version::{VERSION, BUILD}`; installed build in `HKLM\SOFTWARE\Thermo\Build` (REG_SZ);
* updater-run msiexec as SYSTEM is safe with this MSI: no app launch, `[UserSID]` = S-1-5-18 is never
  added (and on upgrades nobody is added), uninstall hooks skip upgrades; after an upgrade the running app
  keeps its old image until restarted (3b restarts it);
* the snapshot scripts (`my_svc.py`, `my_cli.py`, `my_app.py` in my scratchpad) are not part of the repo.

## Open items

* **Interactive install not seen on a desktop** (someone is signed in at the console; all runs were `/qn`):
  the WelcomeDlg → CustomizeDlg → VerifyReadyDlg flow, the PawnIO checkbox in the feature tree, the
  *Spustit Thermo* checkbox and the WebView2 windows of the installed app are unverified visually.
* Single-instance forwarding (`Thermo.exe --sharing on` to a running instance) did nothing between two
  WMI-started session-0 processes; I restarted the app instead. Check on a desktop.
* The branch's `Config` is **0.14.0 / 113** (main has 0.15.1 / 115, and Mac build 114 = 0.15.0). The PC's
  installed **0.14.0 build 114** is a local bump for the upgrade test only; the first real Windows release
  needs the next shared build number after merging main.
* MSI and binaries are unsigned (SmartScreen). Authenticode of the PawnIO setup is checked with revocation
  from the cache only (offline installs); the SHA-256 pin is the binding check.
* `Run\Thermo` cleanup reaches only hives loaded at uninstall time; a signed-out user keeps a dead entry
  (Windows ignores it).
* The firewall rule admits any program on TCP 49286 (as specified, as in phase 2). Restricting it to
  `Thermo.exe` is a one-line change in `replace_firewall_rule` if wanted.
* `thermo-sys` also looks for PawnIO modules in `THERMO_PAWNIO_MODULES` and the build tree; harmless (pinned
  SHA-256, hashed and sent from one buffer) but the installed service does not need them.
* Third-party notices are generated (159 crates, 121 licence texts); a legal review of completeness is not done.

## State left on the PC

* **Installed: Thermo 0.14.0 build 114** (MSI ProductVersion 0.14.114, SHA-256
  `cbc1c66a016a25c27e226eedde771aca77650b63e4b02652b1edeccee12fb352`, copy at
  `D:\thermo-dev\inst\_p3a\Thermo_0.14.0_114b.msi`), with the PawnIO feature (PawnIO 2.2.0 was already
  installed; not changed).
* `ThermoCollector` running (LocalSystem, auto, recovery set), CPU temperature via PawnIO available.
* Group `Thermo Users` = `sgdov` (created by the installer). Firewall rule `Thermo (TCP 49286)`, the only
  one of that name. `C:\Program Files\Thermo\bin\` on the system PATH.
* App not running; its login item is registered for `sgdov` (`"C:\Program Files\Thermo\Thermo.exe"
  --background`), so it starts at the next sign-in, or from the Start menu.
* Sharing **off**, 0 accounts, 0 authorized clients, 0 paired hosts (the temp account and its token are
  gone). The Mac's temporary `CFFIXED_USER_HOME` was deleted; the Mac's own Thermo was not touched.
* Processes I started are all stopped. Other agents' processes (`D:\thermo-dev\upd\simwork\…`) were left alone.

## Follow-up after the phase-3 commit (6b5a1c0, main merged 87ba2f5: 0.15.1 / 115)

1. **Uninstall as an update step.** The runner passes `THERMO_UPDATE=1` on every msiexec and
   `THERMO_KEEP_GROUP=1` on its `/x` (downgrade fallback). They are public MSI properties, declared
   `Secure`, so they reach the execute sequence; a third `SetProperty` variant (`THERMO_UPDATE OR
   THERMO_KEEP_GROUP`) gives the deferred uninstall hook `--keep-shared`, which keeps the group and its
   members, the firewall rule, login items and logs and ignores `PURGE`. The impersonated purge and the
   first-install rollback are also skipped during an update. A plain uninstall is unchanged (conditions
   checked in the built MSI's tables). Unit test: `install::tests::hooks_parse_strictly` (`--keep-shared`
   wins over `--purge-logs`). On the PC: `msiexec /x Thermo_0.15.1_116_x64.msi THERMO_UPDATE=1
   THERMO_KEEP_GROUP=1 /qn` → hook logged "kept …"; afterwards group with `sgdov`, the rule, `Run\Thermo`,
   `LoginItemDecided`, the `CreatedGroup` marker and the log were all still there; reinstalling with
   `THERMO_UPDATE=1` found the group and recreated the rule. I did not repeat a plain uninstall on the PC
   at the end, because the user was running the app on the console by then.
2. **Build receipt + dirty refusal.** `build-msi.ps1` writes `<msi>.receipt.json` =
   `{schema, revision, dirty, version, build, msiVersion, sha256, builtAt}` (the fields
   `Tools/publish-windows-release.sh` reads: revision, dirty, version, build, sha256). Source: git HEAD +
   `git status --porcelain` in a checkout, else `<repo>\.thermo-source.json` written next to a `git
   archive HEAD` copy. Dirty or unknown → refused unless `-Dev`. `-Dev -Build <n>` builds another build
   number through a private Config copy (`THERMO_CONFIG_DIR`, the tree stays untouched) and marks the
   receipt dirty. Verified: the e2e copy (HEAD + these follow-ups, stamp dirty) is refused without `-Dev`.
   Note for 3b: the publish tool checks a present receipt even with `--dry-run`, so the e2e MSIs (dirty)
   need `--dry-run` without their receipt, or a relaxed check there.
3. **CLI:** `mapping::cpu_temperature_note` — a reason that already names the service is not extended
   (unit test).

E2E MSIs (same source: 87ba2f5 + these follow-ups, dev builds, never to be published), in
`D:\thermo-dev\inst\e2e\`:

| File | Build | SHA-256 |
| --- | --- | --- |
| `Thermo_0.15.1_116_x64.msi` (+ `.receipt.json`) | 116 (MSI 0.15.116) | `656cf3e4653a71f36de64bce343f2feeefd8b3cbec96c9965f5ea1a8a534fbf4` |
| `Thermo_0.15.1_117_x64.msi` (+ `.receipt.json`) | 117 (MSI 0.15.117) | `ca493a6eb3814ef3645a1b256007cbc0f11123de9952079de80b31d76fdf558c` |

PC now: **0.15.1 build 116** installed with the PawnIO feature, service running, `thermo doctor` green
except the update-feed placeholder, group = `sgdov`, firewall rule present, sharing off, no accounts.
A user-started `Thermo.exe` (pid 30704, console session 1, started 20:26) is running on the desktop. It
was not touched, but it predates the 116 install and still runs the image it started with.
