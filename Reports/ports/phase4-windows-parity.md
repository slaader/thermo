# Phase 4 — Thermo for Windows at the Mac's 0.16.0 / 0.17.0 / 0.17.1

Branch `t3/windows-feature-parity` (worktree `~/.t3/worktrees/thermo/t3-149a08a1-…`), based on `main` cb8c47f
(0.17.1, build 120), with `t3/linux-headless-deb` (9521048) merged in (f67a498). Nothing was pushed,
tagged, published, uploaded or installed.

**Status: implemented and verified on the Mac; NOT compiled or run on Windows.** The test PC
(windows-28, 192.168.50.28, Wi-Fi only, no wake-on-LAN path in the home inventory) did not answer
ping or SSH for the whole session (about 11:50–14:05). Every `cfg(windows)` line — the process control
back end, the elevated helper, the asked-side handler, the Windows-only tests — is desk-checked against
the `windows` 0.62.2 sources but has never been through `rustc` for `x86_64-pc-windows-msvc`. The MSI
change, the upgrade with PawnIO 2.2.0 and every live PC test are pending; the runbook is at the end.
Review rounds 1–5 are fixed (sections "Round 1 fixes" to "Round 5 fixes" at the end); their native
checks are runbook steps 7–15, 16–22, 23, 24–26 and 27–30.

Scope: the Mac's update center (0.16), the process right-click menu (0.16), remote quit (0.17), the
"computers" wording (0.17.1), and — added during the task — **Thermo no longer ships or runs the PawnIO
driver setup**.

## What was built

| Area | Where | What |
| --- | --- | --- |
| Wire | `thermo-wire/src/remote_process.rs`, `models.rs` | `ProcessAction`, `SignalRequest`, `SignalReply`, `Subscription.signal`, `ServerMessage.signal`; Swift's encoding and `validate()` rule for rule (PID 2…Int32.max, birth > 0 with bit 63 clear, action ≤ 16 bytes and only `quit`/`forceQuit`; reply state 1–32 bytes, name ≤ 256, message ≤ 1200, no control characters; constructor truncates name/message to 64/300 characters). A target on any other request type is invalid. |
| Golden fixtures | `Tools/wire-fixtures/main.swift`, `ports/crates/thermo-wire/tests/fixtures/` | Swift-written `Subscription.signal`, `ServerMessage.signal`/`signal-busy`, `SignalRequest.full`, `SignalReply.full` and 33 new validation cases (request bounds, target on other types, reply bounds, missing keys); Rust-written signal request and three replies (incl. `noWindow`) verified by the Swift decoder (`swift_interop`). Swift's encoder orders keys randomly per run, so only the new files were added and the new cases merged into `validation-cases.json` (the other fixtures are byte-unchanged). |
| Core | `thermo-core/src/process_control.rs` | protected lists (Mac and Windows), `refusal`, `decide` (disabled → invalid → gone → refused → notOwned, so a host with it off says nothing), `Throttle` (5 per 10 s), `supported`, banner `summary` with the asked host's platform ("Windows needs it", "on that computer"), `uptime`. |
| Core | `thermo-core/src/update_plan.rs` | the Mac's `UpdatePlan` with a **local platform**: a build is compared only with a host of the same platform (same feed). |
| Share | `thermo-share` server/client | `"signal"`: throttle → `busy`, otherwise `ShareSource::signal` on the blocking pool. A source without a handler (Thermo for Linux) still answers: `failed` with "Thermo on this host cannot quit processes" (`server::NO_SIGNAL_HANDLER`), never a dropped connection. The client validates signal replies; `RemotePeer::requester()` sends requests without holding the hosts lock. |
| Windows | `thermo-sys/src/windows/control.rs` | open + creation-time check on the same handle, then: `WM_CLOSE` to visible unowned non-tool top-level windows (`Failure::NoWindow` when there are none — never a silent kill), `TerminateProcess`, `NtSuspendProcess`/`NtResumeProcess`, details (path, parent if older than the child, user + SID, elevation, command line via `ProcessCommandLineInformation`, threads, handles, CPU time, private working set, suspended), bring to front, Explorer `/select`, `https://` open, UAC `ShellExecuteExW("runas")`. `ntinfo` now reads thread states: *suspended* = every thread waits with reason Suspended (as Task Manager shows it). |
| App | `app/src-tauri/src/process.rs`, `procmenu.rs` | menu facts, actions with the UAC fallback, the elevated helper, remote End Task through `signal`, and the asked side; `procmenu.rs` composes the entries, confirmations and banner lines in Czech and English (Task Manager's terms) and the page renders them generically (`ui/src/popup.ts`). |
| App | `app/src-tauri/src/center.rs`, `ui/src/center.ts` | the update center (state and round in Rust, the panel in the page, refreshed once a second like the Mac's popover). |
| App | settings, tray, Settings window | `remoteProcessControl` (off; the Mac's key name), the tray item and Settings → Updates / Hosts → **Update Computers…** open the center; the title bar has an update icon with a dot when a newer version is known. |
| App | `THERMO_CONFIG_ROOT` | settings, `thermo.log`, `Sharing\` and `History\` under one directory, as the CLI already does (test isolation next to an installed Thermo). |
| Swift | `RemoteProcessControl.supported` (+ tests), `UpdatePlan` (+ test) | Windows is asked from build 121 (`minimumPortBuild`), Linux never; `UpdatePlan.local/peer/candidates` take the local platform, default `.mac`, so the Mac behaves exactly as before. |
| Installer | `ports/installer/*`, `thermo-service` | the PawnIO feature, `INSTALLPAWNIO`, `ThermoHookPawnIO`, `msi-hook pawnio`, the `PAWNIO_SETUP_*` pins, the bundled `PawnIO_setup.exe`, its download/pin/Authenticode step and its notice line are gone (and the now unused `WinTrust` feature). The modules (`AMDFamily17.bin`, `IntelMSR.bin`, `COPYING`, `README.md`) and their notice stay. Exit page text; Welcome → Install. |
| App | adapter, dashboard, flyout | `portStatus.cpuTemperatureNeedsPawnIO` when the reason starts with `NEEDS_PAWNIO_DRIVER` (only a missing driver); the CPU card shows *Teplota: nainstaluj PawnIO ↗* / *Temperature: install PawnIO ↗*, which opens <https://pawnio.eu>; the flyout names the site. |

## Decisions

**Protected list (Windows).** Refused locally and remotely, whoever owns them: `System`, `Idle` /
`System Idle Process`, `Registry`, `Secure System`, `Memory Compression`, `smss.exe`, `csrss.exe`,
`wininit.exe`, `winlogon.exe`, `services.exe`, `lsass.exe`, `LsaIso.exe`, `dwm.exe`, `fontdrvhost.exe`,
`LogonUI.exe` (round 1) — ending any of them bugchecks, logs off or blanks the session — and Thermo: the
app's own PID, `Thermo.exe` (also matches the `thermo.exe` CLI: same name on NTFS), `thermo-app.exe`
(dev builds), `thermo-service.exe` (ThermoCollector) and the updater's copies of it,
`thermo-update-recover.exe` and `thermo-update-runner-<run id>.exe` (round 1, finding 3). Names compare
without case and with or without `.exe`. PIDs 0 and 4 are not application rows at all. Since round 1
every action except Resume also asks `IsProcessCritical` on the action's own handle and refuses a
critical process or an unanswered query (fail closed), which covers what a name list cannot (the
svchost instances of RPCSS / DcomLaunch). `explorer.exe`, ordinary `svchost.exe` instances and
`sihost.exe` are not refused by name: Task Manager allows ending them and Windows restarts the shell.

**Identity.** `OwnerIdentity.birth` on Windows is the creation time in Unix µs:
`filetime_to_unix_us(create_time)` = (FILETIME − 116444736000000000) / 10, from
`SystemProcessInformation` for the rows and from `GetProcessTimes` on the action's own handle. Every
action opens the process first and compares on that handle; an open handle keeps the PID from being
reused while the action runs.

**Quit semantics.** *End Task* = `WM_CLOSE` posted to the process's visible, unowned, non-tool
top-level windows on this desktop — what Task Manager's End task tries first; the app may ask to save.
A process without such a window (a console program's window belongs to the console host, a service, a
UWP app whose frame belongs to `ApplicationFrameHost`) is not ended: locally the confirmation offers
only *Force End*; remotely the reply is `noWindow`. *Force End* = `TerminateProcess(…, 1)`.
Suspend/Resume = `NtSuspendProcess`/`NtResumeProcess` (local only, as on the Mac).

**Remote reply `noWindow`.** A new reply state that only Thermo for Windows sends. Swift's `SignalReply`
keeps `state` a string precisely so a newer state still decodes; a Mac shows the `message` ("… has no
window to close, so it was not quit; Force Quit ends it", English like the Mac's own `strerror`
messages); since round 1 a Mac also knows and localises it. An elevated process of the same user is
answered `notOwned` by `decide` itself (its token's integrity level, read on the verified handle, must
be medium or lower), whatever token the sharing app runs with (round 1, finding 2).

**Elevation.** Local actions on another user's or an elevated process get `denied` from Windows; the
page then asks *“X” belongs to another user or runs as administrator — Continue…*, and the app starts
**the installed `Thermo.exe`** through `ShellExecuteExW("runas")` with exactly
`--process-action <quit|forceQuit|suspend|resume> --pid <n> --birth <µs>` (7 arguments or exit 2). That
is only ever `<ProgramFilesDir>\Thermo\Thermo.exe`, and only when it is the copy that runs (round 1,
finding 1); a development or copied build offers no UAC action. Since round 2 (finding 7) both
locations come from HKLM keys whose owner and DACL are checked on the open key, the value read on that
same handle, and **every object from the drive root down to the executable** is opened without
following links and without delete sharing, checked on its own handle (`thermo_core::trust`: the exe,
the install directory and Program Files writable only by SYSTEM, Administrators and TrustedInstaller;
every ancestor above them not renameable, deletable or re-permissionable by anyone else) and **kept open
until the elevated process exists** — the path the UAC prompt starts cannot be swapped after the
check. The install directory is the working directory and COM is initialised. The elevated instance
runs before Tauri (`helper_flow`): the process with that creation time must be alive; the live list
must name it and allow it — unreadable is refused with exit 9 before any privilege (round 2,
finding 10); then it enables SeDebugPrivilege in its own token (round 1, finding 6) and acts on a
freshly opened and re-checked handle that is also asked `IsProcessCritical` and whose image name, read
on that handle, must pass the same policy. Exit codes (`Docs/CLI.md`): 0 done, 2 usage, 3 gone,
4 refused (incl. critical), 5 no window, 6 denied with the privilege held (protected process or its
access rules), 7 failed (also a failed privilege call), 8 the approving administrator lacks
SeDebugPrivilege, 9 the name could not be verified. No settings, lock, window or log are touched by
it; the calling app logs the outcome. The ThermoCollector service is never used for this, and no
always-on privileged channel exists for it.

**Gate constants.** Mac: `RemoteProcessControl.minimumBuild = 119` (unchanged),
`minimumPortBuild = 121` (new), `supported` = Mac ≥ 119, Windows ≥ 121, everything else false. Rust:
`process_control::MINIMUM_BUILD_MAC = 119`, `MINIMUM_PORT_BUILD = 121`, same function. 121 assumes the
next shared release is build 121; if it gets another number both constants (one per side) change
together. Thermo for Linux stays excluded until it has a handler.

**Update center from Windows.** `HostPlatform::this()` = Windows; a Windows host is compared with the
`windows/` feed build, a Mac is "Thermo for Mac · checks its own update feed" (selectable, not ticked);
everything else (Update/Update Selected/Update All, remote first, this PC last, "updated to …" after a
reconnect with a newer build, 10 minutes of "started" lines across a reopen) is the Mac's. This PC
installs through the existing Windows updater (`updates::install`, exactly the build and SHA-256 its
own check found); the service then quits and restarts the app. Since round 4 the ThermoCollector
service is the only authority on "an update is running or pending here": its status counts its lock,
a runner it started that has not published its result while its process lives (also before it took
the lock) and its journal. A round that includes this PC starts only when the service answers that
nothing runs or is pending; a round without this PC also runs when the service cannot be asked, with
a one-line note (coordinator decision); the app's guard (`updates::reserve`) only keeps the app's own round, scheduled check, inbound
request and center check from overlapping and is held no longer than the round, or the check/`apply`
call. So nothing installs on this PC before the asked hosts answered, nothing in the app can stay
"busy", and a restart changes nothing (rounds 1–3 built up app-side ownership of runs instead; round 4
removed it — see "Round 4 fixes").

**PawnIO.** Thermo no longer redistributes or runs a third-party driver installer. The user installs
PawnIO from <https://pawnio.eu> (the PawnIO.Modules wiki asks to send users there,
`Reports/ports/pawnio-cpu-temperature.md`). The service's `CpuThermalReader` retries a missing driver
every **30 s** (`cputemp.rs`, `PawnIoFailure::NotInstalled → 30`), so no restart is needed; this is
what the exit page and the CPU card say. Upgrades: the old product (≤ build 120) is removed by the
major upgrade with its own tables; its `ThermoHookPawnIO` runs only when the feature is being
installed and its uninstall hook does not run for an upgrade (`UPGRADINGPRODUCTCODE`), and neither ever
uninstalled PawnIO, so an installed PawnIO stays.

**UI composition.** The menu's entries, confirmations and banner texts are composed in Rust
(`procmenu.rs`); the page renders a list, a dialog and a panel without process logic. Every decision
(refusals, ownership, elevation, gating) therefore has one implementation, and the page cannot offer
something the back end would refuse.

## Tests

Mac (Apple Silicon, macOS 27.2):

| Suite | Result |
| --- | --- |
| `swift test --filter 'ThermoCoreTests.(RemoteProcessControlTests\|UpdatePlanTests\|ProcessControlTests)'` | 21 passed |
| `cargo test --workspace` with `THERMO_REQUIRE_SWIFT=1` (both fixture directions), after the Linux merge | **310 passed, 0 failed** (285 before the merge) |
| `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --check` | clean |
| `npx tsc --noEmit`, `npm test` (UI) | clean, 5 passed |

New tests: wire `request_bounds_match_swift`, `reply_bounds_and_unknown_states`, fixtures
`signal_fixtures_decode` + 33 validation cases; core `the_asked_host_decides`, `mac_rules_match_swift`,
`what_the_menu_refuses`, `only_hosts_with_the_handler_are_asked`, `throttle`, `summary_lines`,
`uptime_text`, update plan ×6 (incl. `from_windows_a_mac_checks_its_own_feed`); share
`signal_requests_are_answered_and_throttled` (TLS loopback: 5 answered, 6th `busy` without reaching the
source, target-less signal drops the session), `signal_without_a_handler_is_answered_not_dropped` (a
source without a handler — Thermo for Linux — answers `failed` twice on one session); ntinfo `suspended_means_every_thread_waits_suspended`;
pawnio `only_a_missing_driver_links_to_pawnio`; service `parse_hook` refuses the old `pawnio` hook;
app `elevated_helper_command_line`, `disabled_says_nothing`, `remote_process_control_is_off_by_default`,
the TLS test of the app's sharing (`signal` busy before the handler, then the handler's answer), the
adapter's PawnIO flag; Windows-only `thermo-sys/tests/control_windows.rs` (acts only on child processes
it starts: a window helper and a windowless sleeper).

Known flaky, unrelated: `thermo-cli` `minutes_from_the_history_files` failed once on the Mac and passed
on rerun (it builds minute rows around the current minute, so a run across a minute boundary races).

## Live verification

### Mac ↔ Rust, on the Mac (done)

`signal_probe` (new `thermo-share` example) against the **real** Thermo 0.17.0 (build 119) on studio,
over TLS on 127.0.0.1:49286 with its pin, using a temporary account `rust-signal-probe` created and
removed with the Mac CLI (`thermo accounts add/remove`; the account list is back to the original four).
Target: a `sleep 600` started for the test.

```
reply {"state": "disabled"}  messageType "signal"  appVersion 0.17.0  appBuild 119  tokenRevoked true
summary "Quitting from other computers is off on studio: turn on Settings → General → “Let my other
        computers quit my processes here” there"
```

The Mac's own log: `gui: another Mac asked to forceQuit pid 77351 (sleep): disabled`. The `sleep` was
untouched and then ended by me. No Mac setting was changed (the Mac's `remoteProcessControl` stays
unset = off), no Mac app was restarted or updated.

### Swift client → Rust server, on the Mac (done)

A probe compiled from `Sources/ThermoCore/*.swift` (module `ThermoCore`, like the fixture tool) plus a
70-line `main.swift` (kept in the session scratchpad, not committed): Network.framework TLS 1.3 with the
pin check, Swift `Subscription` login → `token`, Swift `SignalRequest` → reply decoded as Swift
`ServerMessage`, `SignalReply.validate()`, `RemoteProcessControl.summary`, then `revoke`. Against the
Rust `serve` example (which answers every signal with the Windows-only `noWindow`):

```
login ok · state "noWindow" · knownToSwift null · name "synthetic.exe"
summary "synthetic.exe (PID 4242) has no window to close, so it was not quit; Force Quit ends it"
tokenRevoked true
```

So a Mac shows the new state through its message, as designed.

### Windows PC (windows-28) — run on 2026-11-13 (integration branch `integrate-0.18`)

Done by the coordinator once the PC came online, on a `git archive` of the integration branch
(Windows parity + Linux, all review rounds) in `D:\thermo-dev\p5`:

- **Step 2, build and tests:** `cargo fmt --check` clean; `cargo clippy --workspace --exclude
  thermo-linux --all-targets -- -D warnings` clean (first compile of all phase-4 Windows code; no
  error); `cargo test --workspace --exclude thermo-linux` with `THERMO_EXPECT_INSTALLED=1`: everything
  passes, including `acl_windows` (4, the installed chain checked) and the Swift↔Rust fixtures.
  `control_windows` fails only over SSH (session 0 has no desktop: "the helper window appeared"); run
  in the console session through an interactive scheduled task it passes 5/5 (WM_CLOSE exit 42,
  suspend/resume, recycled birth, windowless sleeper, exit-259 object). `thermo-linux` is Linux-only
  and must be excluded on Windows.
- **Step 3, MSI:** `build-msi.ps1 -Dev -Build 121` → `Thermo_0.17.1_x64.msi`; ICE exit 0 (only the
  dev ICE61 warning). Tables: `Feature` = MainProgram only; no PawnIO custom action; `File` has the
  four module files and no `PawnIOSetup`; `WIXUI_EXITDIALOGOPTIONALTEXT` = the Czech + English text;
  WelcomeDlg/Next → VerifyReadyDlg (Ordering 3).
- **Step 4, upgrade with PawnIO 2.2.0 installed:** from 0.15.1 build 117 (installed without the old
  PawnIO feature) with `msiexec /i … /qn`: status 0, `HKLM\SOFTWARE\Thermo` Build 121, PawnIO
  DisplayVersion 2.2.0.0 and its service unchanged, modules present, no `PawnIO_setup.exe`; service log
  "CPU temperature: PawnIO 2.2.0, module …AMDFamily17.bin". Note: a silent `msiexec` does not restart
  the running app (the old 0.15.1 window kept running against the new service); the updater's own
  path quits and restarts apps.
- **Step 5, remote quit Mac → PC (`signal_probe`, installed app, sharing and a test account enabled
  for the test and removed afterwards):** setting off → `disabled`; on: charmap (started for the test)
  with a wrong birth → `gone`, the process untouched; with its birth → `sent`, window closed; csrss
  (session 3) → `refused`; spoolsv (SYSTEM) → `notOwned`; both untouched. `ping -t` in a console
  window → `quit` = `sent` and the console closed (Windows attributes a conhost console window to the
  client process; under Windows Terminal it would be `noWindow`). The busy throttle was not reached
  this way (the PC's sign-in throttle limits parallel probes first; unit tests cover it). Each request
  is in the PC's `thermo.log` ("gui: another computer asked to …").
- **Not run:** steps 6 (GUI by hand), 8–15 and 17–30 (debugger breaks, fault injection, second
  accounts, test VM). They remain the native check list; their logic is covered by the unit tests.


Runbook for the verification that is still owed (only processes started for the test may be acted on):

1. Copy the tree: `git archive HEAD ports Config Docs Tools | ssh windows "cd /d D:\thermo-dev && mkdir p4 && tar -xf - -C p4"`.
2. In `D:\thermo-dev\p4\ports`: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
   `cargo test --workspace` (includes `thermo-sys/tests/control_windows.rs`: a window helper closed by
   `WM_CLOSE` with exit 42, suspend/resume seen in thread states, a windowless sleeper → `NoWindow`, then
   `TerminateProcess` exit 1, a recycled-PID birth → `Gone`; csrss only queried), `npx tsc --noEmit`.
3. MSI: `powershell -File ports\installer\build-msi.ps1 -Dev -Build 121`; check with the
   `WindowsInstaller.Installer` COM object: no `PawnIO` row in `Feature`, no `ThermoHookPawnIO` in
   `CustomAction`, no `PawnIOSetup` in `File`, the four module files present, `Property`
   `WIXUI_EXITDIALOGOPTIONALTEXT` = the Czech + English text, `ControlEvent` WelcomeDlg/Next →
   VerifyReadyDlg (Order 3). ICE output (`ice.txt`) without errors.
4. Upgrade with PawnIO 2.2.0 installed: record `HKLM\SOFTWARE\Thermo` Build and
   `HKLM\…\Uninstall\PawnIO` DisplayVersion, `sc query PawnIO`; `msiexec /i Thermo_0.17.1_x64.msi /qn
   /l*v up.log`; after it: PawnIO key and service unchanged, `C:\Program Files\Thermo\pawnio\PawnIO_setup.exe`
   gone, the modules present, the service log's `CPU temperature: PawnIO 2.2.0 …` line and `thermo
   sensors` with a CPU temperature. (The new requirement asked for this upgrade on the PC; it replaces the
   installed build with the dev build 121 — restore the previous official MSI afterwards through the
   updater's downgrade path, `/x {ProductCode} THERMO_UPDATE=1 THERMO_KEEP_GROUP=1` then `/i`, if the
   user wants it back.)
5. App, isolated next to the installed one: `THERMO_CONFIG_ROOT=D:\thermo-dev\p4\root` with
   `settings.json` `{"remoteProcessControl": true}`, a free port (`--sharing on`; the firewall rule covers
   49286 only), an account via `--account-add`. Then from the Mac:
   `signal_probe <pc> <port> <user> <pin> <pid> <birth> quit|forceQuit` and the Swift probe against a
   window helper and a `ping -t` started for the test (expect `sent` + window closed, `noWindow` for
   ping on quit, `sent` on forceQuit, `gone` with a wrong birth, `refused` for `csrss.exe`, `notOwned`
   for a SYSTEM process, `disabled` with the setting off, `busy` on the 6th request in 10 s), and the
   PC's `thermo.log` lines `gui: another computer asked to …`. From the PC to studio:
   `signal_probe` → `disabled` (as already seen from the Mac).
6. GUI in the console session (if one is available): the right-click menu, the UAC prompt for an
   elevated helper, the update center, the CPU card link and the exit page. Over SSH only WebView2
   DevTools renders (session 0), as in phase 1.

Native checks owed for review round 1 (the reviewer's "Likely compile/runtime issues on Windows" list,
folded in; same rule — only processes and files created for the test):

7. **Compile.** No compile error was found by inspection on either side; the `cfg(windows)` code
   (control.rs incl. the round-1 additions `owner`/`token_integrity`, `exited`/`refused_or_gone`,
   `not_critical`/`IsProcessCritical`, `enable_debug_privilege`, `Com`;
   process.rs `elevation_exe`/`helper_act`; the WiX changes) must build and pass clippy on the PC.
8. **Finding 1 (UAC launcher).** In a disposable directory run a copied `Thermo.exe` and request an
   administrator action: it must refuse **before** any UAC prompt ("only offered by the installed
   Thermo"). Replace that copy's path with a harmless marker exe and confirm nothing runs elevated.
   With the installed build: a junction/reparse point or a user-writable ACE planted on a disposable
   copy of the chain is refused by `admin_only`; the real installed copy performs exactly one action on
   a test child (UAC approved by hand), with `%ProgramFiles%\Thermo` as working directory.
9. **Finding 2 (elevated targets).** With `remoteProcessControl` on, run the app normally and elevated;
   ask quit/forceQuit from the Mac for a medium-integrity and a high-integrity (elevated) test child of
   the same user: the high one is untouched (`notOwned`) in both cases. Also: another user's test
   process, a SYSTEM process (query only) and a same-user process in another session (decided by SID:
   allowed if unelevated; End Task only reaches windows on the app's own desktop, so expect `noWindow`).
10. **Finding 3 (updater names).** In an isolated update simulation (`Tools/test-update-sim-windows.ps1`
    root), right-click / remote-ask a running `thermo-update-runner-<run>.exe`: refused before any OS
    action; the transaction lock and progress stay intact.
11. **Finding 4 (exited object).** `cargo test -p thermo-sys --test control_windows`
    (`an_exited_process_with_an_open_handle_is_gone`: exit 259 with the Child handle held; and the
    existing post-exit assertions). Also a Force End racing the child's own exit: `Gone`, no UAC offer.
12. **Finding 5 (updater reservation).** With a file:// feed in a simulation root, hold a peer's reply
    (a test peer that answers after 40 s), start a round with this PC ticked, trigger the scheduled check
    (`FIRST_CHECK` shortened in a dev build) and an inbound `update`: the inbound answer is `busy`, no
    second install starts, this PC installs only after the peer answered. Repeat with only the remote host
    ticked: no local install at all.
13. **Finding 6 (debug privilege).** A harmless child of a second test account with a DACL admitting only
    that account and SYSTEM: unelevated → `denied`; UAC approved → exactly that PID ends. With an account
    whose "Debug programs" right is removed (secpol, test VM only) → "may not debug programs" (exit 8),
    not "protected". A protected process (query `csrss.exe` only, never act) → refused by name before any
    privilege; `IsProcessCritical` refusal is covered by `refuse_as_critical` (injected facts) — never
    test it on a real critical process.
14. **WM_CLOSE limits.** Owned and tool-only windows are not closed; a multi-window test app gets
    `WM_CLOSE` on each top-level window; a hung test window accepts the message without exiting (`sent`
    means posted — the 4 s "still running" note then points to Force End); a window of an elevated test
    app from an unelevated app → UIPI `denied` → UAC path.
15. **MSI/exit page.** Besides step 3: the bilingual exit text in a real dialog (220 × 80 DLU, two
    paragraphs, no clipping); fresh install and upgrades from both an old build **with** and one
    **without** the old PawnIO feature selected — PawnIO itself stays installed in every case.

Native checks owed for review round 2 (`Reports/ports/review-phase4-windows-round2-sol.md`, its findings
7–10 and "Likely compile/runtime issues" list; same rule — only test processes, files and keys):

16. **Compile and the Windows-only tests.** The round-2 `cfg(windows)` code must build and pass clippy:
    `acl.rs` `security`, `hold`/`pin_chain`, `trusted_value`/`trusted_install_locations` (windows-sys
    feature `Win32_System_Registry`: `RegOpenKeyExW` + `GetSecurityInfo(SE_REGISTRY_KEY)` +
    `RegGetValueW` on the one key), `control::allowed_image` and `act(…, allow)`, process.rs
    `elevation_exe`/`helper_flow`. Then `cargo test -p thermo-service --test acl_windows` (folders in
    `%TEMP%` only): a held ancestor, install dir and exe cannot be renamed/deleted/written while reading
    still works; a junction is refused; a chain through the user's own folder is refused; the installed
    chain passes — run it with `THERMO_EXPECT_INSTALLED=1` and `-- --nocapture`, and record the
    "checked and held: […]" line (since round 3 a refusal on an installed PC fails instead of
    skipping; "skipped" in the output means the positive case did not run). And `cargo test -p thermo-sys --test control_windows` (exit-259 child released by a
    stdin barrier, no sleep; a refusing name policy leaves the child untouched).
17. **Finding 7, race after the last check (test VM).** In a throwaway harness (not committed) call
    `trust::launch_chain` + `acl::pin_chain` on the real install, then from a second, unelevated
    process try to rename `%ProgramFiles%\Thermo`, replace `Thermo.exe`, and create a junction in place
    of any directory in the chain while the pins are held: all fail; after release, as administrator,
    the same rename works (undo it). With UAC approved by hand, a marker exe dropped anywhere by a
    standard user never runs elevated.
18. **Finding 7, refusals before UAC (test VM, restore afterwards).** Each refuses with its reason and
    shows no UAC prompt: (a) `HKLM\SOFTWARE\Thermo` given an ACE allowing Users `SetValue`; (b) a
    reparse point (junction to the real folder) for an intermediate directory of a copied install with
    `InstallDir`/`ProgramFilesDir` pointing at it; (c) `ProgramFilesDir` pointed at
    `D:\UserOwned\ProtectedPF` whose objects are Administrator-owned but whose `D:\UserOwned` belongs to
    the user (the reviewer's case); (d) an ACL query failure (a folder whose DACL denies `READ_CONTROL`
    to Administrators). And the positive normal install: one action on a test child.
19. **Finding 10, unreadable name.** On a test child, make the list unreadable for the helper (a
    debugger break in `helper_flow` after `alive`, or a dev build whose `HelperOps::verify` returns
    `Unreadable`): exit 9, no privilege enabled (Process Monitor shows no `AdjustTokenPrivileges`), the
    child untouched. Positive control: a test child with an ordinary name ends; negative: a running
    `thermo-update-runner-<run>.exe` in an update-simulation root is refused (exit 4) before any action.
20. **Findings 8 and 9 (as redesigned in round 4), on the real updater (simulation root, file://
    feed).** (a) During a local install, open the update center: the feed check does not overwrite
    "Updating"; a round is refused with the service-busy text and an inbound `update` answers `busy`
    for as long as `thermo update status` shows "Running now: yes" or "Pending recovery: yes", and no
    longer. (b) Hold another operation of the app longer than 60 s and open the center: "Not checked:
    …" instead of a check. (c) An inbound `update` whose download fails (feed SHA-256 changed after the
    check) and one whose feed no longer offers the build: the PC answers `started`, then shows the
    error / idles, and a second request or a round is accepted at once. (d) Stop the simulation service
    (which this test started): a round **with** this PC ticked is refused with the "cannot be asked"
    text naming the reason; a round **without** this PC runs, asks the ticked hosts and shows the one
    line "This PC's update service is not answering; this PC is not part of this round." (Czech:
    "Aktualizační služba tohoto PC neodpovídá; tento počítač se tohoto kola neúčastní."). Start the
    service again: the next round with this PC starts — without restarting the app. With the service
    answering busy (step 24), both kinds of round are refused.
21. **Diagnostics of the helper.** A failed `AdjustTokenPrivileges` (not `ERROR_NOT_ALL_ASSIGNED`)
    followed by `denied` is exit 7, not 8 (fault-injected dev build); exit codes 2–9 match
    `Docs/CLI.md`.
22. **Elevation matrix (reviewer).** Medium, high and SYSTEM-integrity test targets, and a target
    whose token cannot be read (`elevated = None` → refused), each from an unelevated and an elevated
    sharing app; critical status only with injected facts (`refuse_as_critical`), never on a real
    critical process.

Native check owed for review round 3 (`Reports/ports/review-phase4-windows-round3-sol.md`, finding 11):

23. **Lost answer to the install request** (simulation root and simulation service only). In a debugger
    attached to the simulation service, break in `commit` after `start_runner` returned, before the
    `Started` reply is written; break the runner too, before its quit-app phase. Let the app's request
    time out (60 s). Expected: `thermo update apply` exits with the unchanged code and says "the install
    request of run <id> was sent, so it may have started"; the app shows that error and holds nothing;
    `thermo update status` shows "Running now: yes"; a round is refused (service busy) and an inbound
    `update` answers `busy`. Resume the runner: it quits the app for the install as usual (or ends
    with its result), after which "Running now" is "no" and a round starts. Repeat with the commit
    never processed (break before `commit`, let the request time out, end and restart the simulation
    service): no runner exists, "Running now: no", and the next round starts at once.

Native checks owed for review round 4 (`Reports/ports/review-phase4-windows-round4-sol.md`; simulation root
and processes started for the test only):

24. **A runner before its lock.** Break the simulation runner in `runner::main` before
    `Lock::acquire_within` (or suspend that runner process, which the test started): `thermo update
    status --json` has `"busy": true` ("Running now: yes"), a round is refused, an inbound `update`
    answers `busy`, and a second `thermo update apply` exits 5. End that runner process without a
    result: "Running now: no" (no journal was written), and the next round starts. Also break the
    service in `spawn_runner` after the request was written: status answers busy (the start counter).
25. **A pending journal.** A simulation install with `--test-inject crash-after:<point>` (the crash
    cases of `Tools/test-update-sim-windows.ps1`) leaves the journal pending: "Pending recovery: yes",
    rounds refused, `thermo update apply` recovers first; `thermo update status` as administrator
    recovers it, after which a round starts.
26. **Restart and launch recovery.** With the service busy (step 24) and with a pending journal and no
    runner: quit and restart the app — the round is refused exactly as before the restart (nothing is
    kept in the app); with pending and not busy the app's launch asks the service to recover, and
    status shows "Running now: yes" until that recovery has finished. A normal `--after-update` start
    after a successful install: the next round starts (nothing left busy).

Native checks owed for review round 5 (`Reports/ports/review-phase4-windows-round5-sol.md`; simulation root
and processes started for the test only):

27. **One read under the lock (15).** Break the simulation service in `activity::snapshot` right after
    it took the lock: a simulation runner waiting for the lock keeps retrying (it does not answer
    `busy`); an `apply` begun meanwhile retries for 1 s and then exits 5 only if the break lasts
    longer; resume — the status is answered. The reviewer's interleaving: a recorded runner held
    before its lock, a status request broken after taking the lock, the runner released (it cannot
    proceed), the status resumed: busy, naming the run. Then let the runner finish with a pending
    journal (`--test-inject crash-after:<point>`): the next status says pending, never idle.
28. **No gap at a start (14).** (a) Break the service in `commit` after `Starting::new()` and again after
    `drop(u)`: status busy ("a runner is being started") at both. (b) Break in `spawn_runner` after the
    child started and before its record is written, then end the simulation service process: the
    runner waits up to 30 s, logs "this runner's start was not recorded; it ends without acting", and
    its result is "failed … nothing was changed" — no app quit, no msiexec; after the service restart
    "Running now: no". (c) Make the record write fail (read-only attribute on the simulation's
    `runs` directory): `thermo update apply` gets an error, the runner ends without acting.
29. **The recovery entry records itself.** With the simulation service stopped and a pending journal,
    an administrator's `thermo update status` recovers it; while it runs (from a second console)
    status says "Running now: yes — run recover-…: runner pid …".
30. **A stalled runner (13).** Suspend the simulation runner after its record (it is the test's own
    process) and keep it suspended past every client wait: "Running now" keeps naming that run and
    pid; restarting the app or the simulation service does not clear it; both kinds of round are
    refused. Then the documented route: on a test VM restart Windows (in the simulation, end the
    simulation's runner and service processes, which stands for the restart): "Running now: no"; a
    pending journal is recovered by the service start or an administrator's status; "Pending
    recovery: no"; a round with this PC starts, and the simulation log shows no further step of the
    old run.

## Open items

- **Everything Windows-specific is unverified** (see Status and the runbook).
- `thermo-linux` and `thermo-service` both have an example named `update-sim` (a cargo
  output-filename collision warning since the Linux merge; not from this work).

- ~~Mac wording for a Windows host~~ — done in round 1 (78023cd): `RemoteProcessControl.summary(…,
  platform:)`, `SignalReply.State.noWindow` in Czech and English, Windows wording in the confirmation
  and the too-old note. It reaches users with the next Mac release.
- The gate constant 121 assumes the next shared release is build 121.

## Round 1 fixes

Review: `Reports/ports/review-phase4-windows-sol.md` (Codex GPT-6.1 Sol, 1 P1 + 5 P2, cherry-picked as
91aeaa9). All six accepted; none disputed. Each fix follows the review-round convention: test, minimal
fix, docs + CHANGELOG `[Unreleased]` in the same commit. "Failing first" = the test was written before
the fix and failed (assertion) or did not compile because the input the fix adds did not exist.

| # | Finding | Test (macOS unless marked) | Fix | Commit |
| --- | --- | --- | --- | --- |
| 1 | **P1** UAC launcher elevated `current_exe()`, possibly user-writable | `process_control::only_the_installed_copy_is_elevated` (did not compile first); Windows: runbook 8 | `elevation_target` (HKLM `InstallDir` = `<ProgramFilesDir>\Thermo`, running exe = that copy) + `acl::admin_only` on exe, dir and Program Files; launch that path, `lpDirectory` = install dir, COM initialised; dev/copied builds refuse | c0109b9 |
| 2 | P2 remote quit could reach an elevated same-user process when the app is elevated | `process_control::elevated_targets_are_never_quit_remotely` (did not compile first: elevation was no input); Windows: `control_windows` owner integrity, runbook 9 | `Target.elevated` from the target token's integrity level on the verified handle; `decide` answers `notOwned` unless known unelevated | 71932b5 |
| 3 | P2 updater runner/recovery copies not self-protected | `process_control::updater_runner_and_recovery_are_thermo` (failed first: `None` for `thermo-update-recover.exe`), `layout::updater_executables_are_protected_by_the_process_menu`; Windows: runbook 10 | exact `thermo-update-recover.exe`, strict `thermo-update-runner-<1–64 [A-Za-z0-9-]>.exe`; the runner name is built from the shared `RUNNER_PREFIX` | 4f1fd02 |
| 4 | P2 an exited process object counted as running | `ntinfo::still_active_needs_the_live_list_too`; Windows: `control_windows::an_exited_process_with_an_open_handle_is_gone` + the existing post-exit asserts, runbook 11 | `open_same` asks `SYNCHRONIZE` and refuses a signaled handle; query-only fallback: exit code, with 259 only counting while still listed; `alive` no longer treats `Denied` as running; refused actions re-check exit (`Gone`, no UAC) | 7cdc73c |
| 5 | P2 scheduled / inbound updates could bypass the round's remote-first order | `updates::a_center_round_reserves_the_updater` (did not compile first: no reservation); Windows: runbook 12 | one atomic `updates::reserve` held by the round (until this PC's install started), the scheduled check and an inbound request (busy otherwise) | 82786d3 |
| 6 | P2 UAC alone lacked SeDebugPrivilege for other users' processes | `process::elevated_helper_outcomes_are_distinct`, `ntinfo::critical_check_fails_closed`, `the_asked_host_decides` (`LogonUI.exe`) — all failed first; Windows: runbook 13 | the helper enables SeDebugPrivilege after its refusal checks (never the app/service), exit 8 = privilege not held vs 6 = protected; plus the reviewer's critical-process note: `IsProcessCritical` on the action handle (fail closed) for all actions but Resume, `LogonUI.exe` refused | ec42537 |
| — | P3 noted by the reviewer: Mac wording for Windows hosts | `RemoteProcessControlTests.testRepliesFromAWindowsHostAreWordedForWindows` (did not compile first) | platform-aware `summary`, `noWindow` localised, Windows wording in the confirmation and too-old note | 78023cd |

After round 1 on the Mac: `THERMO_REQUIRE_SWIFT=1 cargo test --workspace` **318 passed, 0 failed**;
`cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --check`, `git diff --check` clean;
`swift test --filter 'ThermoCoreTests.(RemoteProcessControlTests|UpdatePlanTests|ProcessControlTests)'`
**22 passed**, and the `Thermo` (ThermoApp) product builds with the `ProcessMenu.swift` change; UI
`tsc --noEmit` clean, `npm test` 5 passed. Windows: still not compiled or run (PC offline); every
round-1 native check is in the runbook above (steps 7–15).

## Round 2 fixes

Review: `Reports/ports/review-phase4-windows-round2-sol.md` (Codex GPT-6.1 Sol: round-1 findings 1 and 5
only partially closed; new 7 P1 and 8–10 P2; cherry-picked as 7585af0). All accepted; none disputed.
Same convention as round 1 (test written first, failing or not compiling; minimal fix; docs +
CHANGELOG `[Unreleased]` in the same commit).

| # | Finding | Test (macOS unless marked) | Fix | Commit |
| --- | --- | --- | --- | --- |
| 10 | P2 an unreadable process name permitted the elevated action | `process_control::verification_fails_closed`, `process::the_helper_fails_closed_before_any_privilege` (fault injection: neither privilege nor action reached), `process::denied_is_diagnosed_by_the_privilege_result` — did not compile first (no tri-state, no seam); Windows: `control_windows` refusing policy, runbook 19, 21 | `process_control::verify` → Allowed / Refused / Gone / Unreadable; the helper is `helper_flow` over `HelperOps`: alive → verify (unreadable = exit 9) → SeDebugPrivilege → act; `control::act` applies the name policy to the image name read on the action's own handle (unreadable = refused) for the menu, the helper and remote quit | aaef2e9 |
| 8 | P2 an unreserved center check could erase the active-install state (completes round-1 finding 5) | `updates::a_feed_check_never_clears_an_active_install` (apply and wait held by gates: Updating survives both checks, round and inbound stay busy until the result), `updates::the_center_check_reserves_and_gives_up_after_its_wait` — fake backend, did not compile first; runbook 20 | feed checks write their state only when no install runs (compare-and-set under the state lock); the center check reserves the updater, waits at most 60 s, then reports; `install` takes the caller's `Reservation` and keeps it in the run's watcher until the result | f4f5f53 |
| 9 | P2 a failed inbound update latched busy (completes round-1 finding 5) | `updates::a_failed_inbound_update_releases_the_updater` (error, Nothing, Started → rolled back), `updates::a_lost_run_is_reconciled_with_the_service` — fake backend, did not compile first; runbook 20 | the inbound request uses the same monitored install: errors and Nothing end in a terminal state and release; a failed wait asks the service (owned while it is busy, bounded 20 × 30 s, then error and release) | f4f5f53 |
| 7 | **P1** the trusted launch-path check stopped before the replaceable ancestors (completes round-1 finding 1) | `trust::ancestors_may_not_be_replaceable_and_leaves_not_writable`, `trust::registry_keys_must_be_admin_only`, `trust::the_launch_chain_covers_every_ancestor` (the reviewer's `D:\UserOwned\ProtectedPF` is in the chain and refused) — new module, did not compile first; Windows: `thermo-service/tests/acl_windows.rs` (held chain cannot be renamed/replaced, junction refused, user-owned chain refused, installed chain passes), runbook 16–18 | `thermo_core::trust` (`verdict` over owner + DACL with masks per object, `launch_chain` from the drive root); `acl::pin_chain`/`hold` (no link following, no delete sharing, a data right so share mode binds, kind check, verdict on the handle); `acl::trusted_install_locations` (key owner/DACL, value read on the same key); the UAC launch keeps the pins until the elevated process exists; the unchecked `control::installed_locations` is gone | 1e3545b, cf07702 |
| note | the exit-259 test raced a fixed 200 ms sleep against an 800 ms child | Windows: `control_windows::an_exited_process_with_an_open_handle_is_gone`, runbook 16 | stdin readiness barrier; the child exits only after the birth was read | 2d35b41 |
| note | a failed privilege call followed by `denied` was reported as exit 8 | `process::denied_is_diagnosed_by_the_privilege_result` | exit 7 | aaef2e9 |
| note | helper exit codes missing from `Docs/CLI.md` | — | separate `Thermo.exe --process-action` table (0, 2–9), not mixed with `thermo.exe`'s | aaef2e9 |

**Where the review's suggested test vehicle does not fit (evidence).** The review asks for fault cases in
`Tools/test-update-sim.py`. That simulator drives the Mac's Swift updater ("Needs Build/Thermo.app built
by Tools/build-app.sh", lines 6 and 16), and `Tools/test-update-sim-windows.ps1` builds only `thermo.exe`,
`thermo-service.exe` and the service's `update-sim` driver (lines 5 and 23); neither runs the Tauri app's
monitor (`ports/app/src-tauri/src/updates.rs`) that findings 8 and 9 are about, and the service engine
they exercise did not change behaviour in this round (its `admin_only` now calls the shared
`trust::verdict` with the same mask, `FILE_WRITE` = the former `WRITE_RIGHTS`, and the same rules). The orchestration cases the reviewer described as
Mac-testable are therefore unit tests behind a `Backend` seam with a fake that gates `apply`/`wait` and
scripts errors, on every OS; the app-plus-service behaviour on a PC is runbook 20.

After round 2 on the Mac: `THERMO_REQUIRE_SWIFT=1 cargo test --workspace` **328 passed, 0 failed**;
`cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --check`, `git diff --check` clean;
`swift test --filter 'ThermoCoreTests.(RemoteProcessControlTests|UpdatePlanTests|ProcessControlTests)'`
**22 passed** (no Swift change this round); UI `tsc --noEmit` clean, `npm test` 5 passed. Windows: still
not compiled or run (PC offline). Every `cfg(windows)` line of this round (`acl.rs` registry and chain
code, `control::allowed_image`, the two Windows-only test files) is desk-checked against the
`windows-sys` 0.61.2 / `windows` 0.62.2 sources only; runbook steps 16–22 are owed before release.

## Round 3 fixes

Review: `Reports/ports/review-phase4-windows-round3-sol.md` (Codex GPT-6.1 Sol, cherry-picked as 1af971e):
findings 1, 7, 8, 10 closed; 9's stale-busy defect closed; 5 still partially closed through one new
P2 (11); the fake-backend test vehicle accepted. Finding 11 accepted, not disputed.

| # | Finding | Test (macOS unless marked) | Fix | Commit |
| --- | --- | --- | --- | --- |
| 11 | P2 ambiguous service outcomes released the updater before inactivity was established (completes round-1 finding 5) | `updates::a_lost_install_answer_keeps_the_updater_until_the_run_resolves` (commit accepted, answer lost, runner held: a remote-only reservation is denied, inbound `busy`, the run is watched under its id `r9`, freed after the result), `updates::only_a_verified_idle_service_frees_a_lost_run` (settings failure, transport error, 25 busy looks — beyond the old limit — then idle), `updates::what_a_status_answer_proves`, client `a_lost_install_answer_names_its_run`. They did not compile first; with the round-2 release rule swapped back in, the first two fail (freed at once). Windows: runbook 20 (d), 23 | client: a failure after the commit was sent (transport, timeout, unexpected reply) is `ClientError::uncertain(run_id)` with the run id the client generated, the service's refusal stays definite, the CLI keeps its exit code; app: `Applied::Uncertain` is watched like `Started`; `watch_run` frees the updater only on the result or `ServiceState::activity() == Idle` (the service **answered** nothing running or pending) — `Unknown` (unreadable settings, unreachable, not asked) and `Active` keep it, no retry limit; one look 10 min (was 30) + 30 s pause | e2efb27 |
| note | `the_installed_chain_passes` skipped on any error, also a refusal on an installed PC | Windows: runbook 16 | skips only without an install (`THERMO_EXPECT_INSTALLED=1` or `Thermo.exe` under Program Files forces it), prints the held chain | e5e6a9d |
| note | reconciliation timing (`Real::wait` up to 1,800 s per look, 20 looks ≈ 10 h) | — | one look is now `RESULT_LOOK` = 10 min, then a status question and 30 s; there is deliberately no overall deadline for **release** (the reviewer's rule: only evidence frees it); documented in `Docs/UPDATES.md` | e2efb27 |

The round-2 row for finding 9 ("bounded 20 × 30 s, then error and release") is superseded by this.
Not changed, as the review found them fine or not a defect: the launch-chain pins, the ACL evaluator's
deliberate conservatism, the registry checks, the exit-259 barrier, the helper's 7/8/9 codes.

After round 3 on the Mac: `THERMO_REQUIRE_SWIFT=1 cargo test --workspace` **332 passed, 0 failed** (328 +
the four new tests); `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --check`,
`git diff --check` clean; `swift test --filter 'ThermoCoreTests.(RemoteProcessControlTests|UpdatePlanTests|ProcessControlTests)'`
**22 passed** (no Swift change); UI `tsc --noEmit` clean, `npm test` 5 passed. Windows: still not
compiled or run (PC offline). This round's `cfg(windows)` changes — `client::Conn::upload`'s commit step
and the installed-chain test — are desk-checked only; runbook steps 16, 20 (d) and 23 are owed.

## Round 4 fixes

Review: `Reports/ports/review-phase4-windows-round4-sol.md` (Codex GPT-6.1 Sol, cherry-picked as cf7ebb3):
5 and 11 still partially closed, new 12 and 13, all P2. All three accepted, none disputed. As asked,
this round does not add another layer of app-side ownership. It **replaces** it with the simplest design
I can show is safe.

**Why app-side ownership could not be completed.** Rounds 1–3 made the app's reservation follow an
install until its result (watcher, reconciliation, evidence rules), and each review found another
path around it. The reason is structural: the app is not the only one that starts update work on this
PC. `thermo update apply` in a terminal, Thermo in another user's session, the service's own start
(`on_start_once` recovers a pending journal) and an administrator's `thermo update status` all start
runners that no app reservation ever covered. App memory also ends with the process (12). The
ThermoCollector service, however, already serializes all of them: its update lock, its journal, and
`recover_first` (busy = exit 5, pending = recovered first) in every `apply`. Only its *status answer*
had a hole, a runner between commit and lock (11.1).

**The design now.**

1. **The service is the single authority.** `busy` = the update lock is held, a runner start is in
   progress in the service, or a runner it started has not published its result while its process
   (pid + creation time) lives — also before it takes the lock — or a run was handed to the SYSTEM
   task less than 90 s ago. `pending` = the journal. Code: `update::activity::runner_in_flight`;
   `spawn_runner` records every runner's identity in the existing `Accepted` marker. A request file
   alone never counts, so a runner that died without a result does not keep the PC busy.
2. **The app's guard is only an ordering guard for its own operations.** A round holds it until it
   handed this PC's install to the service. The scheduled check, an inbound request and the center
   check hold it until their check/`apply` call returned. It is never held longer, and it does not
   survive a restart.
3. **A round that includes this PC starts only on the service's answer** "nothing running or
   pending" (`begin_round`). The center keeps its behaviour: others first, this PC last. Otherwise the
   panel says why: another operation of this app, the service busy, or the service cannot be asked
   with the reason and what to do. A build without a local updater (code 15) has nothing to wait for.
   A round without this PC also runs when the service cannot be asked (see the decision below).
4. **Scheduled and inbound updates** ask the service through `apply`/`status` and get busy from it.
   The displayed state ("Updating", results) is display only.
5. **Way out (13).** No app state can latch. "When this PC stays busy" in Docs/UPDATES.md is the
   procedure, using commands that already exist: `thermo update status` (now with "Running now");
   as administrator it recovers a pending transaction, even without the service. For exit 17/11,
   start or repair the service. If the settings are unusable, fix the feed URL. No new command or exit
   code was added.

**Removed** (17a25bc):

- the reservation's transfer into `install()`;
- `watch_run` and its reconciliation (`RESULT_LOOK`, `RECONCILE_PAUSE`, the look loop);
- `Applied::Uncertain` and `ClientError::uncertain_run` (the CLI keeps only the wording "may have
  started");
- the displayed state as an input to `reserve()`, `busy()` and `center_check`;
- three tests of that machinery.

**Added:**

- `update::activity` (≈60 lines plus test);
- the runner marker and start counter in `service.rs`;
- "Running now" in `thermo update status`;
- `begin_round` and `Refusal` with Czech/English texts;
- `follow_run` (display only).

`updates.rs` production code is about as long as before (731 → 743 lines, mostly the refusal texts).
The lifecycle is what got simpler: nothing in the app outlives a call.

| # | Finding / path the review flagged | Now | Test (macOS unless marked) | Commit |
| --- | --- | --- | --- | --- |
| 11.1 | idle status beside a runner before its lock | **Service:** that runner is `busy` (marker alive, or the start counter) until its result or its end | `activity::a_started_runner_is_activity_until_its_result_or_its_end` (did not compile first); Windows: runbook 24 | d370f74 |
| 11.2 | a pending result ended the watcher (`Real::wait` dropped `pending`) | **Removed:** there is no watcher. `follow_run` only displays; the journal's `pending` refuses rounds | `a_round_starts_only_when_the_service_answers_idle` (busy covers `busy‖pending` from `Real::service`); runbook 25 | 17a25bc |
| 11.3 | recover-first errors escaped as definite and released the updater | **Removed:** nothing is released on any apply outcome, because nothing is held past the call. The recovery runner is the service's lock/marker/journal | `nothing_in_the_app_outlives_its_operation` (Started, lost answer: the round is refused while the service says busy and starts once it answers idle, without a restart) | 17a25bc |
| 12 | a fresh process starts free; launch recovery is not reserved | **Removed premise:** the app has nothing to restore. Every round asks the service (`begin_round`), and launch recovery is a service run that status counts | `a_round_starts_only_when_the_service_answers_idle` (the fixture is a fresh monitor: busy, settings unusable, unreachable, unasked → refused, nothing held; idle/absent → starts); runbook 26 | 17a25bc |
| 13 | an indefinite reservation with no documented way out | **Removed:** no app latch exists. A refusal names its cause and remedy; Docs/UPDATES.md "When this PC stays busy" | `a_round_starts_only_when_the_service_answers_idle` (`Refusal::text` for every case), `what_a_status_answer_proves`; runbook 20 (d), 24–26 | 17a25bc, d370f74 |
| 5 | competing local update during a round | this app's own: guard; any other: the service refuses a round while it runs or is pending, and refuses a second install | `a_center_round_reserves_the_updater` (adapted), the two tests above | 17a25bc |

**Known limitation (coordinator decision: accepted, no service lease).** An install that *someone
else* starts during a round (`thermo update` in a terminal, another user's Thermo) runs in the
service, and its runner quits this app like any install. No app-side mechanism ever covered those
actors; preventing it would need a service-side round lease, a protocol change, which was decided
against. The round's own order is unaffected (it installs this PC last, through the service, which
refuses while busy), and the asked hosts update on their own. Documented in Docs/UPDATES.md, "Who
decides that an update is running".

**Decision on a round without this PC (coordinator, after round 4).** First version of round 4: every
round was refused while this PC's service could not be asked. Decided instead, implemented in
a follow-up commit: a round in which this PC is **not** ticked runs when the service cannot be asked —
nothing is to be installed here, and refusing buys no safety, since an install started elsewhere is
not covered either way — and the panel shows one line, "This PC's update service is not answering;
this PC is not part of this round." A round that **includes** this PC is still refused unless the
service answers idle. Both kinds are refused while the service answers busy or pending: an update of
this PC is then under way and quits Thermo when it installs (unchanged; not part of the decision).
Test: `updates::a_round_without_this_pc_runs_when_the_service_cannot_be_asked` (settings unusable,
service unreachable, not asked: with this PC refused, without it runs with the note and holds the
guard; idle: no note; busy: both refused; did not compile first — `begin_round` had no "this PC"
input); `a_round_starts_only_when_the_service_answers_idle` keeps the with-this-PC cases. Runbook
20 (d).

Tests adapted to the new contract (same names, new assertions): `a_center_round_reserves_the_updater`
(uses `begin_round`; the scheduled check does not even check during a round),
`a_feed_check_never_clears_an_active_install` (display rule; guard free when `apply` returned),
`the_center_check_reserves_and_gives_up_after_its_wait` (no display-state shortcut),
`a_failed_inbound_update_releases_the_updater` (final state, nothing held). Removed with their code:
`a_lost_run_is_reconciled_with_the_service`,
`a_lost_install_answer_keeps_the_updater_until_the_run_resolves`,
`only_a_verified_idle_service_frees_a_lost_run`.

After round 4 on the Mac: `THERMO_REQUIRE_SWIFT=1 cargo test --workspace` **332 passed, 0 failed** (3
tests removed with the code they tested, 3 added); `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo fmt --check`, `git diff --check` clean; `swift test --filter
'ThermoCoreTests.(RemoteProcessControlTests|UpdatePlanTests|ProcessControlTests)'` **22 passed** (no Swift
change); UI `tsc --noEmit` clean, `npm test` 5 passed. Windows: still not compiled or run (PC offline).
This round's `cfg(windows)` changes are checked by hand only: the runner marker and start counter in
`service.rs`, the `busy` expression in `status_info`, and the "Running now" row in the Windows
`thermo update status`. Runbook steps 20, 23 and 24–26 cover them.

After the coordinator's decision (round without this PC), on the Mac: `THERMO_REQUIRE_SWIFT=1 cargo test
--workspace` **333 passed, 0 failed** (+1); clippy, `cargo fmt --check`, `git diff --check` clean;
Swift filter 22 passed; UI `tsc --noEmit` clean, `npm test` 5 passed. Windows still not compiled or run.
This change has no `cfg(windows)` code.

## Round 5 fixes

Review: `Reports/ports/review-phase4-windows-round5-sol.md` (Codex GPT-6.1 Sol, cherry-picked as 98fe80e): 12
closed by the redesign; 11.2/11.3 closed by removal; 5, 11 and 13 partially closed; new 14 and 15; all
P2. All accepted, none disputed. As asked, the fixes stay inside the service-authority model (no app
state) and make the service's answer **one consistent read**; nothing was added on the app side.

**The answer is one read under one lock (15).** `activity::snapshot` is the service's status answer:
it takes the update lock for the read. While it holds it, no runner can take the lock, so none can
start a transaction or change the journal (runners write the journal only under the lock). The
activity (a start in progress, a recorded runner without a result) and the journal it reports
therefore belong together. If the lock is held, the answer is busy and names the recorded runner if
there is one. The lock was already designed for momentary probes (`Lock::held` is acquire-and-release,
and runners retry for 5 s). `begin`, `rollback` and the administrator's recovery now retry for 1 s too,
so a status read refuses nothing.

**A runner nobody counts never acts (14).** Ownership is continuous from the lock to a recorded child:
the start counter is taken before `commit`/`rollback` release their lock, and it ends only after the
child's record (pid + creation time) is written. Recording failures (identity unreadable, write
failed) make the start an error instead of a logged success. Handshake: `runner::main` acts only once
its record names it (`activity::recorded`, waiting up to 30 s), and otherwise ends without acting and
says so. The recovery entry, which runs the runner in its own process, records itself first, as a
handed run already did. A service crash between spawn and record, a failed write or a zero creation
time therefore leave a runner that the status does not count *and* that does not act.

**A stalled runner has a supported way out (13).** Live-runner gating is unchanged (no expiry, no
"idle" by age). `thermo update status` now names what runs ("run <id>: runner pid <pid> since
<time>"; `--json` `activity`). Docs/UPDATES.md "When this PC stays busy" step 4: for a runner alive
without progress, **restart Windows**; never end processes by hand, delete store files, restart only
Thermo or the service, or repair while busy. A restart is a crash of the run at some step, which the
transaction recovers from: the lock is free, the record names no living process, and the service
recovers a pending journal at start (or an administrator's status). Then confirm "Running now: no" and
"Pending recovery: no".

| # | Finding | Fix | Test (macOS unless marked) | Commit |
| --- | --- | --- | --- | --- |
| 15 | the status could combine an old idle journal with new idle activity | `activity::snapshot`: one read under the update lock; `status_info` uses it; `begin`/`rollback`/admin recovery retry the lock 1 s | `activity::the_status_is_one_read_under_the_update_lock` (no runner can take the lock during the read; a published result does not hide a pending journal; held lock and start in progress are busy; the lock is given back) — did not compile first; Windows: runbook 27 | f7865b1 |
| 14 | runner activity lost across an incomplete start (gap before the counter, crash before the record, failed record or zero birth) | counter before the lock is released; record failure = start error; handshake: a runner acts only once its record names it; the recovery entry records itself | `activity::a_runner_acts_only_once_its_start_is_recorded` (no record, another pid, zero birth, unknown own birth: does not act; a record written while it waits: acts) — did not compile first; Windows: runbook 28, 29 | f7865b1 |
| 13 | no completion path for a live stalled runner | status names the run and pid; documented restart route and its post-checks; gating unchanged | `a_started_runner_is_activity_until_its_result_or_its_end` asserts the naming; Windows: runbook 30 | f56a1bc |
| 5, 11 | partially closed through 14/15 | closed by the two fixes above: every accepted run is busy or pending in one consistent answer from its acceptance to its end, and a run outside that answer cannot act | the tests above; the app tests unchanged (the app only asks) | f7865b1 |

**Considered and left unchanged.** The service's `ListApps`/`QuitApps` handlers (requests the runner
sends while it holds the lock) check `Lock::held`. That check is true during any probe, so a status
read now makes it true for milliseconds instead of microseconds. It was never a security boundary:
the pipe admits only the Thermo Users group, and the effect is limited to asking Thermo app instances
to quit. Tightening it (to "the requester is the recorded runner") would be a separate change.

After round 5 on the Mac: `THERMO_REQUIRE_SWIFT=1 cargo test --workspace` **335 passed, 0 failed** (+2);
`cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --check`, `git diff --check` clean;
`swift test --filter 'ThermoCoreTests.(RemoteProcessControlTests|UpdatePlanTests|ProcessControlTests)'`
**22 passed** (no Swift change); UI `tsc --noEmit` clean, `npm test` 5 passed. Windows: still not
compiled or run (PC offline). This round's `cfg(windows)` changes are checked by hand only: the start
counter's placement in `commit`/`rollback`, the record and its error in `spawn_runner`, `status_info`
on the snapshot, the lock retries, the handshake in `runner::main`, the recovery entry's own record
and the CLI row. Runbook 27–30 covers them. The decisions themselves (`snapshot`, `recorded`,
`runner_in_flight`) are cross-platform and tested here.
