# Phase 4 — Thermo for Windows at the Mac's 0.16.0 / 0.17.0 / 0.17.1

Branch `t3/149a08a1` (worktree `~/.t3/worktrees/thermo/t3-149a08a1-…`), based on `main` cb8c47f
(0.17.1, build 120). Nothing was pushed, tagged, published or uploaded.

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
`wininit.exe`, `winlogon.exe`, `services.exe`, `lsass.exe`, `LsaIso.exe`, `dwm.exe`, `fontdrvhost.exe`
— ending any of them bugchecks, logs off or blanks the session — and Thermo: the app's own PID,
`Thermo.exe` (also matches the `thermo.exe` CLI: same name on NTFS), `thermo-app.exe` (dev builds) and
`thermo-service.exe` (ThermoCollector). Names compare without case and with or without `.exe`. PIDs 0
and 4 are not application rows at all. `explorer.exe`, `svchost.exe` and `sihost.exe` are not on the
list: Task Manager allows ending them and Windows restarts the shell; a `svchost` of another account is
refused remotely anyway (`notOwned`) and needs UAC locally.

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
messages). An elevated process of the same user is answered `failed` ("Windows refused: it runs as
administrator there"): a UAC prompt cannot be approved from another computer.

**Elevation.** Local actions on another user's or an elevated process get `denied` from Windows; the
page then asks *“X” belongs to another user or runs as administrator — Continue…*, and the app starts
**its own executable** through `ShellExecuteExW("runas")` with exactly
`--process-action <quit|forceQuit|suspend|resume> --pid <n> --birth <µs>` (7 arguments or exit 2). That
instance runs `preflight` before Tauri: it re-checks that the process with that creation time is alive,
the refused list by the process's current name, acts on a freshly opened and re-checked handle, and
exits (0 done, 3 gone, 4 refused, 5 no window, 6 denied even elevated, 7 failed). No settings, lock,
window or log are touched by it; the calling app logs the outcome. The ThermoCollector service is never
used for this, and no always-on privileged channel exists for it.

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
own check found); the service then quits and restarts the app.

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
| `cargo test --workspace` with `THERMO_REQUIRE_SWIFT=1` (both fixture directions) | see "Final numbers" |
| `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --check` | clean |
| `npx tsc --noEmit`, `npm test` (UI) | clean, 5 passed |

New tests: wire `request_bounds_match_swift`, `reply_bounds_and_unknown_states`, fixtures
`signal_fixtures_decode` + 33 validation cases; core `the_asked_host_decides`, `mac_rules_match_swift`,
`what_the_menu_refuses`, `only_hosts_with_the_handler_are_asked`, `throttle`, `summary_lines`,
`uptime_text`, update plan ×6 (incl. `from_windows_a_mac_checks_its_own_feed`); share
`signal_requests_are_answered_and_throttled` (TLS loopback: 5 answered, 6th `busy` without reaching the
source, target-less signal drops the session); ntinfo `suspended_means_every_thread_waits_suspended`;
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

### Windows PC (windows-28)

PENDING — the PC was unreachable (host down) from the start of the task.

## Open items

- **Mac wording for a Windows host** (needs a Mac release; this task changed only `supported` on the
  Swift side): the Mac's banner says "… macOS needs it" for `refused` and "quit it on that Mac" for
  `notOwned` whoever answered, shows `noWindow` only through its English `message`, and its menu note
  for a Windows host below build 121 is "This host's processes cannot be quit from here". Suggested:
  pass the host's platform into `RemoteProcessControl.summary` (as the Rust `summary` does) and add
  `noWindow` to `SignalReply.State`.
- The gate constant 121 assumes the next shared release is build 121.
