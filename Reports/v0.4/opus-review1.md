# Thermo review: P0/P1/P2

I found no P0 blockers. The privilege boundary matches the accepted design: exact-UID peer, root-only parent directories, hash-pinned collector, fixed argv/env, and a root-private temp copy before hashing. The items below are things I would fix before shipping.

## P1: Security and correctness

**1. Root `zsh` may run the user's `~/.zshenv` (`bootstrap-remote.sh`).**
`sudo … /bin/zsh -c "$ROOT_BODY"` starts a non-`-f` zsh. macOS sudoers keeps `HOME` by default, so root zsh may source the user's `~/.zshenv` before running your "immutable" body. That breaks the guarantee that root only runs the embedded installer.
- Fix: use `/bin/zsh -f -c "$ROOT_BODY" …` in both `sudo` branches.
- Also add `-f` to the outer `/bin/zsh -c` in the SSH `command` (`Onboarding.swift`). That one is not a privilege issue, but it keeps the setup deterministic.

**2. A multi-user upgrade breaks other UIDs (`install-collector.sh`).**
The script replaces the shared `thermo-trace` and `thermo-agent` but only boots out and restarts `cz.sgdovin.Thermo.trace.$TARGET_UID`. Other users' agents keep running the old binary with the old embedded `THERMO_TRACE_SHA256`. They then reply `THRMFAIL`, which the app treats as permanent: `wantsTrace=false`, "reinstall".
- Fix: after the `mv`, loop over `/Library/LaunchDaemons/cz.sgdovin.Thermo.trace.*.plist` and run `launchctl kickstart -k system/<label>` for each.

**3. The `kern.osrelease` exact pin turns any point update into a permanent disable (`ThermoAgent/main.c`).**
`27.2.0`/`25.6.0` means 27.2.1 or 27.3 returns `THRMVERS`, and the app sets `wantsTrace=false` with no retry until relaunch.
- Fix one of two ways:
  - Pin on major version only, and let the trace frame validation you already have catch layout drift.
  - Or keep the exact pin, but make `THRMVERS` non-permanent in `startSocketTrace` (retry at the slow backoff) so an agent update recovers without an app restart.

**4. The widget still shows the studio after you pick the mini and tap Done (`Widgets.swift`).** I see three concrete causes, in order of likelihood:

- **a. The legacy parameter still auto-fills.** `@Parameter var host:ThermoHost?` is still declared, and `HostQuery.defaultResult()` returns `preferredHost()`. The system fills that hidden parameter with the preferred host (studio), and `selected = c.machineID ?? c.host?.id` falls back to it whenever `machineID` is nil. Fix:
  - Delete `HostQuery.defaultResult`.
  - Better: drop the legacy `host` parameter and `ThermoHost` entirely, and accept a one-time widget re-add.
  - Also remove `HostOptions.defaultResult`. Let a nil `machineID` mean local explicitly, so "preferred" can't mask a choice that didn't persist.
- **b. Nothing checks that the sample matches the selected host.** Enforce it in `entry()`:
  `sample = id.flatMap{WidgetFiles.sample(id:$0)}.flatMap{$0.host.id == id ? $0 : nil}`
  Also render `entry.hostName` from the resolved ID, not `sample?.host.name`. A misfiled cache then shows "no data for mini" instead of studio data.
- **c. A stale extension may still be registered.** Each ad hoc rebuild changes the cdhash. chronod can keep an older registered extension that still uses `AppEntity`. Check with `pluginkit -mAvvv -p com.apple.widgetkit-extension` and remove the duplicates (`pluginkit -r <path>`, or delete old `.app` copies, then `killall chronod`).

  To tell which cause it is, read your own `Thermo-selection-*-timeline-*.json` files:
  - `machineID=none` means persistence (a or c).
  - `machineID=mini` but `renderedHostID=studio` means resolution (b) or `WidgetFiles.resolvedHostID`.

**5. Exit 42 misreports install failures as wrong-password (`bootstrap-remote.sh`).**
Any non-zero exit from the root body (hash mismatch, `codesign`, `launchctl bootstrap`) becomes `SetupError.admin`.
- Fix: have the installer exit with distinct codes (for example 2 = validation, 3 = launchctl).
- In the `sudo -S` branch, map only sudo's own auth failure (exit 1 with no body output) to 42.

## P1: Performance (4 Hz paths)

**6. `sample()` rebuilds the history dictionary every tick.**
`bins = bins.filter{…}` allocates a new dictionary each tick, and `bins.values.sorted…suffix(30).map` copies 31 bins with per-core attribution maps.
- Fix: only prune when `now/10s` changes (`if id != lastPrunedID`).
- Rebuild `snapshot.history` only when a bin closes, `selectedCore` changes, or the open bin's scalars change. Otherwise patch the last element.

**7. Frame decode does two copies per frame (`readTrace`).**
It copies twice per frame: `Data(traceBuffer.prefix(size))` and `traceBuffer.subdata(in:)`.
- Fix: decode from the slice directly, and advance a read offset. Compact with `removeSubrange(..<offset)` once per `readTrace` call.

## P2

- **Widget debug writes on every timeline call.** The selection-report JSON is written twice per timeline/snapshot call into the extension's Caches folder. Gate it behind a debug default once bug #4 is closed.
- **All-user process names written with default permissions.** `writeDiagnostics` writes up to 10 process names from all users plus `uiState` to `~/Library/Application Support/Thermo/Diagnostics/state.json` with default 0644. Write it with 0600.
- **Fingerprint scan ignores custom SSH ports.** `ssh-keyscan` uses port 22 and writes a bare `host` line. If `ssh -G` reports a non-22 `port`, scan with `-p` and write `[host]:port`, or the retry fails as `hostKey`.
- **Slow-client writes can be interrupted mid-frame.** The agent sets `SO_SNDTIMEO=1s` on `peer`, and the collector inherits it as stdout. A stalled client gives the collector `EAGAIN`/partial writes, which can split a frame. Either clear the timeout before `fork` (set it back to 0 on the peer after `reply`), or confirm the collector exits cleanly on short writes.
- **Fingerprint wait reports "cancelled" on timeout.** After 120 s, `semaphore.wait` gives up while the sheet is still open, and the user later taps Trust for nothing. Dismiss the alert on timeout, or wait without a deadline (Cancel already exists).
- **Password copies stay in memory.** `Data(password.stringValue.utf8)` leaves `String` copies that you can't zero. Accept that and document it, or read `NSSecureTextField`'s field editor storage directly. Low value.