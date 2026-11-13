# Thermo for Windows — install, upgrade, uninstall

One per-machine MSI, `Thermo_<version>_x64.msi`, built by `ports/installer/build-msi.ps1`. It is the
Windows counterpart of the Mac's first install (`Tools/install-local.sh`): the app, the privileged
collector, the command line and the update keys. Windows 11 x64; administrator rights are needed (UAC
prompt). The MSI is not code-signed yet, so SmartScreen warns on first run (see
[GITHUB-DISTRIBUTION.md](GITHUB-DISTRIBUTION.md)).

## Prerequisites

* **No Visual C++ redistributable.** `Thermo.exe`, `thermo-service.exe` (also its copy that the updater
  runs from `Updates\bin`) and `thermo.exe` link the C runtime statically (`ports/.cargo/config.toml`:
  `+crt-static`; `tauri.conf.json` `build.windows.staticVCRuntime: false`, so Tauri does not switch the
  app to its hybrid static-VCRuntime/dynamic-UCRT mode). They import only Windows system DLLs; the
  build checks this with `dumpbin /dependents` and fails on any `VCRUNTIME140*`, `MSVCP140*`,
  `ucrtbase`, `concrt`, `vccorlib` or `api-ms-win-crt-*` import.
* **Microsoft Edge WebView2 Runtime** is the only external prerequisite, and only for the app's windows
  (main window, flyout, settings). It is part of Windows 11 (and of current Windows 10 through Edge). The
  MSI does not install it (`webviewInstallMode: skip`, the WebView2 loader is linked statically). On a
  machine without it, installation, the service, the CLI, sharing and the tray icons still work; opening a
  window fails and `thermo.log` records the WebView2 error. Fix: install the Evergreen WebView2 Runtime
  from Microsoft (<https://developer.microsoft.com/microsoft-edge/webview2/>), no reinstall of Thermo needed.
* **PawnIO**, only for CPU temperatures and fans: a free, open-source, signed driver that **you install
  yourself** from <https://pawnio.eu> (its author asks that users be sent there). Thermo neither ships nor
  runs its setup (since build 121; see "CPU temperature and PawnIO" below).

## Install

Double-click the MSI: *Welcome → Install → Finish* (one required feature, so no feature page). The last
page says, in Czech and English, that CPU temperature and fans need the PawnIO driver from
<https://pawnio.eu> and that Thermo picks it up within 30 s of its installation, without a restart.
*Spustit Thermo* on that page (on by default) starts the app as you. The install location is fixed to
`%ProgramFiles%\Thermo`.

Silent: `msiexec /i Thermo_<version>_x64.msi /qn [/l*v install.log]`. A silent install never starts the
app. Properties:

| Property | Effect |
| --- | --- |
| `PURGE=1` | with `/x`: also delete logs and the uninstalling user's data (below) |
| `THERMO_UPDATE=1`, `THERMO_KEEP_GROUP=1` | set by the updater's msiexec (phase 3b). With `/x` (its downgrade fallback: uninstall, then install the older build) the group and its members, the firewall rule, login items and logs are **kept** and `PURGE` is ignored; a failed install during an update does not delete them in rollback. A plain uninstall removes them as listed below |
| `WIXUI_EXITDIALOGOPTIONALCHECKBOX=0` | interactive install: *Spustit Thermo* unticked |

## What the installer changes

| Change | Detail | Removed on uninstall |
| --- | --- | --- |
| `%ProgramFiles%\Thermo\Thermo.exe` | the app (Tauri) | yes |
| `%ProgramFiles%\Thermo\thermo-service.exe` | the collector | yes |
| `%ProgramFiles%\Thermo\bin\thermo.exe` | the CLI, in its own folder: `thermo.exe` and `Thermo.exe` are the same name on NTFS | yes |
| system `PATH` += `%ProgramFiles%\Thermo\bin\` | new shells and new SSH sessions see `thermo` | yes |
| `%ProgramFiles%\Thermo\keys\UpdatePublicKeys.txt` | the trusted Ed25519 update keys = `Config/UpdatePublicKeys.txt`. Program Files ACL by inheritance: SYSTEM, Administrators and TrustedInstaller full, Users read (verified with `icacls`) | yes |
| `%ProgramFiles%\Thermo\pawnio\` | `AMDFamily17.bin`, `IntelMSR.bin` (signed PawnIO modules that the service loads into the driver, SHA-256 pinned in thermo-sys; not a driver), `COPYING`, `README.md` | yes |
| `LICENSE.txt`, `THIRD-PARTY-NOTICES.txt` | in `%ProgramFiles%\Thermo` | yes |
| Service **ThermoCollector** ("Thermo Collector") | LocalSystem, automatic start, own process. Recovery: restart after 5 s, 30 s, 2 min; failure count reset after 1 day; also on a non-crash error exit (`sc qfailure`, `sc qfailureflag`) | yes (stopped and deleted) |
| Local group **Thermo Users** | created if missing; the installing user is added on a first install. Marker `HKLM\SOFTWARE\Thermo\Installer\CreatedGroup=1` when the installer created it | only if the installer created it |
| Firewall rule **Thermo (TCP 49286)** | inbound, TCP 49286, remote = LocalSubnet, all profiles, group "Thermo". Every rule of that name is replaced (e.g. one made by hand earlier) | yes (every rule of that name) |
| `HKLM\SOFTWARE\Thermo` | `InstallDir`, `Version`, `Build`, `ProductVersion`, `StartMenuShortcut` | yes |
| Start menu `Thermo` | all users (`%ProgramData%\Microsoft\Windows\Start Menu\Programs\Thermo.lnk`); keypath marker `HKCU\Software\Thermo\Installer` of the installing account | yes |
| `%ProgramData%\Thermo\Logs\thermo-service.log` | the service log (rotated to `.log.1` at 4 MiB). The service owns both folders: owner Administrators, protected DACL SYSTEM + Administrators full, Users read | only with `PURGE=1` |

Written by the app, per user (not by the installer):

| Change | Detail | On uninstall |
| --- | --- | --- |
| `HKCU\…\CurrentVersion\Run\Thermo` = `"C:\Program Files\Thermo\Thermo.exe" --background` | *Spustit při přihlášení*: turned on at the first launch of the installed app, then the user's choice (Settings → Obecné, or Task Manager → Startup apps) | removed from the hives of users signed in at that moment (and from HKLM if a pre-installer build put it there) |
| `HKCU\Software\Thermo\LoginItemDecided` | the first-launch default was applied | removed with the Run value, so a reinstall defaults to on again |
| `%APPDATA%\Thermo\Sharing`, `%LOCALAPPDATA%\Thermo\History`, `%APPDATA%\cz.sgdovin.Thermo` (settings, `thermo.log`), `%LOCALAPPDATA%\cz.sgdovin.Thermo` (WebView2) | identity, accounts, paired hosts, minute files, settings | kept; `PURGE=1` deletes them **for the uninstalling user only** (other users' profiles are never touched) |

## Who may use the collector

The Mac authorises one UID; Windows authorises the local group **Thermo Users**. The pipe
`\\.\pipe\thermo-collector` has owner Administrators and the protected DACL
`(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x0012008b;;;<Thermo Users SID>)` — read/write without
`FILE_CREATE_PIPE_INSTANCE`. The service resolves the group at start as `<COMPUTER>\Thermo Users`, so a
domain group of the same name never counts; without the group it refuses to start (and the recovery
actions retry).

Add another Windows account (elevated prompt):

```bat
net localgroup "Thermo Users" <user> /add
```

Windows copies group membership into the logon token at sign-in: the account must **sign out and back
in** (a new SSH session also works). Until then the app shows *Služba ThermoCollector odmítá tento účet…*
and falls back to CPU counters, and `thermo doctor` fails with "added … after it signed in". Elevated
administrators reach the pipe through Administrators regardless.

## Upgrade

Install a newer MSI over the old one (same UpgradeCode, `MajorUpgrade`): the old product is removed
first, then the new one installed. The service is stopped, replaced and started; the group, its members,
the firewall rule, user data and settings stay (the uninstall hook skips an upgrade). A running app keeps
running on its old image and reconnects to the new service within 10 s; it runs the new build after its
next start (the phase-3b updater restarts it). An older build is refused (*Je nainstalována novější verze
Thermo…*); rollback is the updater's job. Re-installing the same build replaces it (`AllowSameVersionUpgrades`).
An upgrade from a build up to 0.17.1 (build 120), which had the optional PawnIO feature, removes that
build's copy of `PawnIO_setup.exe` with the old product and nothing else: an installed PawnIO stays
installed and working (it was never Thermo's to remove).

## CPU temperature and PawnIO

Ryzen (and Intel) CPUs report their temperature on Windows only through a kernel driver. Thermo uses the
signed PawnIO driver through its documented device interface and its own signed modules
(`%ProgramFiles%\Thermo\pawnio\`). Since build 121 Thermo **does not redistribute or run third-party
driver installers**: earlier MSIs carried `PawnIO_setup.exe` as an optional feature, now the user installs
PawnIO from its own site, <https://pawnio.eu>, which is also what its author asks for. Without it the
main window's CPU card shows *Teplota: nainstaluj PawnIO ↗* / *Temperature: install PawnIO ↗* (a link to
that site) instead of a bare "— °C", and the tray flyout says *CPU: needs the PawnIO driver (pawnio.eu)*.
Other reasons (an unsupported CPU, no ThermoCollector service, a refused module) keep their own wording.
The service retries a missing driver every 30 s, so the temperature appears within about 30 s after
PawnIO is installed, without restarting Thermo or Windows. To remove PawnIO: its own uninstaller,
`"C:\Program Files\PawnIO\uninstall.exe" -uninstall -silent`.

### Versions

`Config/Version.txt` (semver) and `Config/BuildNumber.txt` (build) are the only source, shared with the
Mac. The app (`ready`: `appVersion`, `appBuild`), the service (`hello`), `thermo version` and the MSI read
them through the `thermo-version` crate. Windows Installer compares only `major.minor.build` and allows
major/minor ≤ 255, build ≤ 65535, so **ProductVersion = `major.minor.BUILD`** (e.g. 0.15.1 build 115 →
`0.15.115`). Because the build increases with every release and major/minor never go down, MSI order =
Thermo order. The semver patch is carried in `HKLM\SOFTWARE\Thermo\Version`; `thermo status` reports
version and build from there.

## Administrator actions in the process menu

End Task, Force End, Suspend and Resume on a process of another user, or on an elevated one, go through
a UAC prompt that starts **the installed `Thermo.exe` only** with exactly
`--process-action <action> --pid <n> --birth <µs>`; it re-checks the process and acts once, then exits
(review round 1, finding 1). Before it asks for approval the app requires that:

* `HKLM\SOFTWARE\Thermo\InstallDir` is `<ProgramFilesDir>\Thermo`, both values read from keys whose
  owner and DACL let only SYSTEM, Administrators and TrustedInstaller change them (checked on the open
  key, the value read on that same handle; never from environment variables),
* the running app **is** that `Thermo.exe` (a development, portable or copied build is never elevated
  and says so: "administrator actions are only offered by the installed Thermo"),
* **every object from the drive root down to `Thermo.exe`** passes its rule on its own handle and stays
  **open without delete sharing until the elevated process exists** (review round 2, finding 7):
  `Thermo.exe`, `%ProgramFiles%\Thermo` and `%ProgramFiles%` may be written only by SYSTEM,
  Administrators or TrustedInstaller; every directory above them, up to `C:\`, may give nobody else a
  right that renames, deletes or re-permissions an entry (ordinary users may still create folders in
  `C:\`); none may be a link. While those handles are open nothing in the chain can be renamed or
  replaced, so the path the UAC prompt starts is the one that was checked,

and it starts that path with the install directory as working directory. The ThermoCollector service
is never used for these actions. (The rules themselves are `thermo_core::trust`; the elevated process
does not see the user's own drive-letter mappings, and the user cannot make a substitute tree that is
owned by Administrators, so a per-user mapping can only make the check fail.)

The elevated helper checks that the process with that creation time still runs and is not on the
refused list — an unreadable process list or name refuses (exit 9, review round 2, finding 10) — and
only then enables **SeDebugPrivilege** in its own token (the Windows rule for an
administrator to open another user's process, whose access rules admit only that user and SYSTEM;
review round 1, finding 6). Every action except Resume first asks Windows whether the process is
**critical** (`IsProcessCritical` on the action's handle) and refuses when it is or when that cannot be
answered — the name list alone does not cover, for example, the svchost instances of RPCSS and
DcomLaunch. Every action also reads the image name on its own handle and applies the refused list to it again,
refusing when the name cannot be read. The outcome names the reason: "the approving administrator may
not debug programs" when the account lacks the privilege by policy, "a protected process, or its
access rules" when Windows still refuses, a plain failure when the privilege call itself failed. The
exit codes are listed in Docs/CLI.md.

## Uninstall

*Settings → Apps → Thermo → Uninstall*, or `msiexec /x Thermo_<version>_x64.msi /qn` (add `PURGE=1` to
delete logs and your data). See the table above for what goes and what stays.

## Build

On the Windows build machine (Rust MSVC, Node, VS Build Tools):

Workspace checks on Windows leave out the Linux-only crate:
`cargo clippy --workspace --exclude thermo-linux --all-targets -- -D warnings` and
`cargo test --workspace --exclude thermo-linux`. `thermo-sys/tests/control_windows.rs` needs a desktop
session (over SSH, session 0 has no window to find; run it from a console or an interactive scheduled
task).

```bat
powershell -NoProfile -ExecutionPolicy Bypass -File ports\installer\build-msi.ps1 [-SkipNpmInstall] [-SkipIce] [-Dev [-Build <n>]]
```

**Source and receipt.** Release MSIs come from a clean tree: in a git checkout the script takes
`git rev-parse HEAD` and refuses a dirty `git status --porcelain`; on the PC (no checkout) copy a commit
with its stamp, e.g.

```sh
git archive HEAD ports Config Docs Tools | ssh windows "… tar -xf - -C D:\thermo-dev\rel"
printf '{"revision":"%s","dirty":false}\n' "$(git rev-parse HEAD)" | ssh windows "… > D:\thermo-dev\rel\.thermo-source.json"
```

Without a clean, known source the script stops unless `-Dev` is given. Next to the MSI it writes
`<msi>.receipt.json` = `{"schema":1,"revision","dirty","version","build","msiVersion","sha256","builtAt"}`;
`Tools/publish-windows-release.sh` requires `revision` = HEAD, `dirty` = false, the version/build and the
MSI's SHA-256. `-Dev -Build <n>` makes a local test MSI with another build number (a private copy of
`Config` via `THERMO_CONFIG_DIR`; the tree is not modified, the receipt says dirty).

The C runtime is linked statically (see Prerequisites); the script refuses to run with `RUSTFLAGS` set
(it would replace the flags in `ports/.cargo/config.toml`) and checks the imports of the three shipped
executables before it writes the MSI.

It builds the service and the CLI in `ports\target\installer\cargo` (not `target\release`, where Tauri's
`Thermo.exe` would overwrite `thermo.exe`), stages the payload (with the PawnIO modules from `ports/third_party/pawnio-modules`, no
driver setup), writes `THIRD-PARTY-NOTICES.txt` from `cargo tree`, checks the
staged CLI reports the Config version/build, runs `tauri build` with the custom WiX template
(`ports/installer/wix/main.wxs`) and fragment (`thermo.wxs`), runs ICE validation (`smoke.exe`) and
prints the SHA-256 of `ports\target\installer\Thermo_<version>_x64.msi`. A plain `npx tauri build` stops
with a message pointing here; `npx tauri build --no-bundle` builds the app alone.

## Troubleshooting

| Symptom | Check / fix |
| --- | --- |
| anything | `thermo doctor` (exit 1 on a failing check, each with a fix) and `thermo status` |
| `Thermo Users group` fails | not a member: `net localgroup "Thermo Users" %USERNAME% /add`, then sign out and in; "after it signed in": just sign out and in |
| collector not running | `%ProgramData%\Thermo\Logs\thermo-service.log`; `sc query ThermoCollector`; "refusing to start: local group … not found" = reinstall |
| no CPU temperature | the service log's `CPU temperature …` line at start says why (PawnIO missing, unsupported CPU, …). PawnIO missing (the CPU card links to it): install it from <https://pawnio.eu>; Thermo finds it within 30 s, no restart. `thermo sensors` prints the same reason |
| `thermo` not found | open a new terminal/SSH session (PATH changes reach new sessions only) |
| other PCs cannot connect | `thermo doctor` firewall check; sharing must be on in the app |
| install fails | `msiexec /i … /l*v install.log`; the custom actions log their steps as `WixQuietExec64:` lines |
