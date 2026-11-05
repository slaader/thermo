# Review: Thermo power agent and 4 new widgets

## P0

**1. Top30 and power never reach widgets unless sharing is on (`Telemetry.swift`, `sample()` → `publishShared()`).**
- Top30 aggregation, `result.power` and `onShared` (which feeds `WidgetCache.accept`) all run inside `publishShared()`.
- That function only runs when `shareEnabled && (shareFast || sequence<=24 || ≥30 s)`.
- With sharing off, the local Power and Top Processes widgets (and, if `onShared` is the only path, Monitor and BigNumbers too) receive no local snapshot.
- With sharing on but not fast, Top30 is recomputed every 30 s, not at 1 Hz as specified.
- **Fix:**
  - Move the Top30 ledger computation into `sample()`, gated by `sequence % 4 == 0`. That keeps it an exact 1 Hz integer ledger.
  - Store it in `snapshot.topProcesses30`.
  - Build the local widget snapshot from a path that does not depend on `shareEnabled`. `WidgetCache` already throttles to 25 s, so the OS budget is unaffected.
  - Keep `publishShared` only for network peers.

**2. Confirm the rolling store keeps 30 s when the UI window is shorter.**
- `rolling.setWindow(seconds)` follows the dashboard (1/5/10 s).
- If retention follows the window, `rolling.ledger(seconds:30)` returns about 10 s of coverage.
- The widget then permanently shows "≥ known minimum" and `topReady` never fires.
- **Fix:** add a test: with `setWindow(5)`, `ledger(seconds:30).covered` should reach 30 s after 30 s of frames. If retention is window-bound, pin it to `max(window, 30)`.

## P1

**3. The installer has no shebang but depends on zsh (`install-collector.sh`).**
- It uses `trap … ZERR`, `<->`, `{1..60}`, `${other:t:r}` and `setopt nullglob`.
- Under `sh` or `bash` it fails in the middle of the install, after the old jobs were booted out. The machine is then left with no agent.
- **Fix:** add `#!/bin/zsh -f` and invoke it explicitly with `/bin/zsh -f`, matching the uninstaller.

**4. Readings that arrive in the same read are dropped (`PowerSampler` → `PowerAccumulator.ingest`).**
- Every reading decoded from one `availableData` chunk gets the same `received` timestamp.
- After the first, `end<=lastEnd` rejects the rest, so after a stall, coverage silently drops.
- **Fix:** when a batch contains several readings, assign `end = received - interval·(n-1-i)`, or end time = previous end + `elapsed_ns`, clamped to `received`.

**5. Uninstall checks the wrong plists before deleting shared binaries (`uninstall-collector.sh`).**
- It only checks for remaining `trace.*.plist` files.
- If another user has a power plist but no trace plist (partial install or failed migration), `thermo-agent` is deleted under a running KeepAlive job, which then crash-loops.
- **Fix:** glob both `{trace,power}`.

**6. A stalled power source is labelled as "collecting" (`PowerWidgetView`).**
- `values` becomes nil once `ageSeconds > 3`, but `ageSeconds` is non-nil.
- So a dead source shows "Collecting full interval…" indefinitely.
- **Fix:**
  - Show "collecting" only when `coveredSeconds < 4.5 && ageSeconds <= 3`.
  - Otherwise show "last reading N s ago" and let the footer age speak.
  - Do not make this "unavailable" for 15 s staleness, which matches your constraint.

**7. Migration path for existing installs.**
- An old install has no `-power.sock`, so `PowerSampler` backs off to 60 s retries. That is fine.
- However, the widget says "Power data unavailable on this host" with no hint to reinstall.
- **Fix:** surface a reinstall hint in the app UI (not the widget) when connecting returns `ENOENT` and the trace socket exists.

## P2

8. **`combined_power` tolerance (`PowerReading`).** The ±0.02 W check against `combined_power` may reject valid samples on firmware that rounds each rail separately. Use a relative tolerance, for example `max(0.02, 1% of total)`, and add a fixture test.

9. **The power child inherits `power.lock` as fd 3.** `dup2(lock,3)` also runs for powermetrics. It is harmless, but for least privilege, only do it for the collector.

10. **Short power history after a source stop.** `PowerAccumulator.snapshot` anchors its history to `lastEnd`, not `now`. When the source stops, the bars freeze instead of shifting in empty bins. Anchor `last = UInt64(now/10)` and emit nil bins.

11. **No power counters in diagnostics.** Add sampler reconnects, decode failures, last-reading age, and dropped (coalesced) readings to `writeDiagnostics`. These are needed to validate the "bounded 3 s kill" claim in the field.

12. **Tie order in the Top30 sort.** Rows are sorted by `cpuNS`, then pid. Pid reuse across `birth` is already handled by `OwnerKey`, which is fine. Add a test that rows sum ≤ `cores·coveredNS` together with `unattributedNS`, so validation can't reject a legitimate snapshot on a 64-core host.

13. **Option labels are Czech-only.** `BigOptions` and `ProcessOptions` return Czech strings, which English users see, and the stored values are compared by Czech literal. Use an `AppEnum` with stable raw values; nil still defaults correctly.

14. **Force-unwrap in the process row link.** `ThermoRoute.url(...)!` is safe today because of `ProcessWindow.validate`, but a future validation change would crash the extension. Use `if let`.

## Verified OK (no change needed)

- **Agent:**
  - The `getpeereid` uid check on accept.
  - The socket `chown`/`0600` after a bind under `umask 0077` (no exposure window).
  - Inode-checked unlink, own `power.lock`, `THRMBUSY` serialization.
  - Fixed argv/env `execve`, and fds ≥ 4 closed in the child.
  - `SO_NOSIGPIPE`/`SNDTIMEO` inherited by the child stdout.
  - The 5 s heartbeat deadline, the 8/s rate limit, and the SIGTERM → 3 s SIGKILL bounds.
  - No `setsid`, and `AbandonProcessGroup=false`.
- **Installer:**
  - The private 0600 copy, then hash and codesign checks, then a 6 s wait per old job, then the atomic `mv`.
  - Symlink checks on parents and plists.
- **DTOs:** `power` and `topProcesses30` are optional, so old peers and old on-disk samples decode. The 64 KiB bound is enforced on both write and read.
- **Widgets:**
  - The 30 min timeline policy with a 40 min expired entry; no 30 s refresh.
  - Nil entity defaults and a plain `HostEntry`.
  - The process deeplink carries pid+birth+host and is resolved in-app with host membership checked.