# Review: revised Thermo power agent, installer and widgets

The previously reported P0 and P1 items look resolved in the code shown. The local widget path no longer depends on sharing, Top30 is computed at 1 Hz, and the shebang, batch timestamps, uninstall glob and rollback are in place. The items below are what remains.

## P1

**1. The installer can commit while sockets from the old install are still on disk (`install-collector.sh`, final wait loop).**
- The commit test only checks that each socket exists and has owner `uid:600`.
- An old agent leaves its socket behind if it was SIGKILLed, crashed, or was an older build without inode-checked unlink.
- In those cases the loop passes immediately and sets `COMMITTED=1`, even if the new agent later fails to bind. Rollback never runs.
- **Fix:**
  - After the bootout loop has confirmed both old PIDs are gone, run `rm -f "$SOCKETS/$TARGET_UID.sock" "$SOCKETS/$TARGET_UID-power.sock"` before `bootstrap`.
  - Better still, also require `launchctl print` to report a `pid` for both labels before committing.

## P2

**2. The rollback directory can leak.**
- `BACKUP=$(mktemp -d …)` and the backup `cp` loop run before `trap cleanup EXIT` is installed.
- The `[ ! -L "$ROOT/$NAME" ] || exit 2` inside that loop leaves `.rollback.*` behind.
- **Fix:** install the EXIT trap immediately after `mktemp -d`. `CHANGED=0` already makes it safe that early.

**3. Rollback leaves other users' jobs on the new binary.**
- Before commit, the script runs `kickstart -k` on every other user's job, so they start running the new `thermo-agent`.
- If the final wait then fails, cleanup restores the old binaries but does not restart those jobs.
- **Fix:** in cleanup, repeat the `kickstart -k` loop over the other labels after restoring the binaries.

**4. Top30 thresholds disagree (`WidgetCache.swift` vs `ProcessWindow.knownMinimum`).**
- The reload fires at `coveredNS >= 29.75 s`, but `knownMinimum` stays true until coverage reaches 30 s.
- With 250 ms frames and an in-flight frame excluded, coverage can sit at 29.75 s permanently.
- In that case the one-time reload shows a widget that still says "≥ known minimum".
- **Fix:** use one shared threshold constant in `ThermoCore`. Also add a test asserting that `ledger(seconds:30).covered` reaches exactly 30 s, or that both thresholds tolerate one frame.

**5. The `readyPower` and `readyTop` sets are never cleared (`WidgetCache.swift`).**
- After a source loss followed by recovery, for example a reinstall or wake, no prompt reload happens. The widget waits up to 30 min.
- **Fix:** `remove(s.host.id)` whenever the metric is not ready, so the next gain fires a reload again.

**6. The stale power footer is mislabelled (`PowerWidgetView`).**
- The status text ends with "Last reading:" and nothing follows it.
- The footer below says "Snapshot <relative>", but it is passed `updatedAt − ageSeconds`, which is the time of the last reading.
- **Fix:** when values are nil, render "Last reading" followed by `Text(date, style:.relative)` inline, and keep the footer as the true snapshot time.

**7. The Fleet widget's stale entry is anchored to now (`FleetProvider.timeline`).**
- It uses `Date()+2400`, while `hostTimeline` uses `updatedAt+2400`.
- A host whose sample is already 35 min old stays "fresh" for another 40 min.
- **Fix:** use the minimum `updatedAt` across the rows, clamped to at least now+1 s.

## P3

**8. `connect()` in `PowerSampler` is blocking.**
- If the agent's listen backlog of 4 is full while it is stuck before `accept`, the power queue stalls.
- This is bounded in practice, but setting `O_NONBLOCK` before `connect` and clearing it afterwards costs nothing.

**9. `uninstall-collector.sh` still uses `#!/bin/zsh` without `-f`.**
- This is a root script, so the user's `.zshenv` is sourced under sudo when it is invoked by path.
- **Fix:** use `#!/bin/zsh -f`, matching the installer.

**10. Top30 stays published while trace is unavailable (`updateTop30`).**
- After trace becomes unavailable, the last window keeps being published with a growing `ageSeconds`. The footer shows this correctly.
- However, after more than about 60 s the snapshot carries data that is effectively stale but still looks like attribution.
- **Fix:** consider dropping it (`top30 = nil`) once its age exceeds the 40-minute widget expiry or the trace session generation changes.

## Verified OK

- **Agent:** power-mode `close(3)`, and fds 4 and above are closed in the child. The heartbeat (`last_ping` seeded at spawn) and the 8/s cap both behave correctly with 1 Hz pings.
- **`PowerSampler`:** backward stamping plus the `max(start, lastEnd)` clamp in `ingest` cannot double-count. `diagnostics()` uses `queue.sync` from the telemetry queue, and since the power queue only calls back with `async`, this cannot deadlock.
- **`PowerAccumulator`:** history is anchored at `max(end, now)`, so empty bins shift in correctly, and the relative `combined_power` tolerance is correct.
- **Widgets:** keeping raw String options with a nil default is a sound way to preserve the WidgetKit fix you described, and the process `Link` is now built with `if let`.