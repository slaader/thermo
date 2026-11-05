# Thermo 0.3: targeted final verification

**Verdict: the code blockers are resolved, and I found no new P0 or P1.** I reviewed the source you posted, not a running build. What remains is runtime evidence (the test gates below) plus one small optional cleanup.

## Last blockers

| Item | Status | Basis |
|---|---|---|
| **P1-A false stall on selection** | **Resolved** | `subscribe` sets `started=ContinuousTime.now` before changing `cadence`. The tick then uses `max(lastArrival, started)`, so the 5 s stall clock starts at the cadence change. When the peer isn't ready yet, the hello carries the current cadence, so no transition is missed. |
| **P1-B listener gives up** | **Resolved** | Both `.failed` and `.waiting` route to `retryListener`. The generation guard prevents double scheduling. The backoff is 2→4→…→60 s and resets on `.ready`. The retry closure checks `config.enabled` and the generation. `stop()` and `setEnabled(false)` bump the generation, so pending retries die. A quick disable/enable is also safe because `start()` bumps the generation again. A TLS-identity failure in the `catch` path retries too. |

## Cited P2 fixes

- **Resolved:** lock before load/save, the 600 s clock refresh, history validation before reply, keepalive 20/5/3, failure-map update and prune, 15-peer replace parity, and the revoke confirm (taken from your description, since it isn't in the posted code).
- **Corrupt-config alert:** functionally fixed. One caveat: the app has already switched to `.accessory` when `runModal()` runs, so the alert can open behind other windows under the LaunchAgent. If that shows up in the gate test, call `NSApp.activate(ignoringOtherApps:true)` before `runModal()`. This is not a blocker.
- **P2-9 install leftovers:** not addressed. `Thermo-replaced-*.app` and `Build/Thermo-previous-*` still accumulate. This only affects disk usage and is not a blocker.

## Root helper (`main.c`): first review, boundary only

The helper is acceptable as a sudo target.

- **Argument surface:** the only options are `--seconds`, `--watch-pid`, `--control-stdin`, `--aligned-boundaries` and `--binary`. Anything else exits 2. Both numeric options are fully parsed. `seconds` is limited to the finite range (0, 3600] and the pid to 0…INT32_MAX.
- **Files and processes:** the helper takes no path argument, never opens a file, writes only to stdout and stderr, and has no exec, `system` or environment-driven behaviour. The completion handler destroys the session and exits.
- **Memory bounds:**
  - The binary buffers are sized from `core_count*256` and capped at 16384 entries.
  - `wire_shares` and `wire_tasks` indices stay within that cap.
  - The task hash (32768 slots) is at most half full.
  - The owner cache probe is bounded, and the cache resets above 45000 entries.
  - `cpuid` is checked against `core_count` before indexing.
- **Lifetime:** the session is bounded by `seconds+0.4`, by stdin EOF when `--control-stdin` is set, and by SIGINT/SIGTERM. Dropped events and ABI violations fail closed.
- **Residual exposure (accepted by design):**
  - Exec names and pids of all running threads are inherent to the feature.
  - `--watch-pid` exposes the total CPU time of any pid.
  - Neither matters for a caller who can already run sudo.
- **Harmless dead branch:** `resolve()` has a duplicate `else if(priority==0)` that can never be reached. Remove it at your convenience.
- **JSON mode on a closed pipe:** `printf` to a closed pipe is ignored, so the helper keeps tracing until `seconds` runs out. The GUI uses `--binary --control-stdin`, which stops on write failure or EOF. This only affects manual JSON use.

I did not ask for any sudoers or global policy change.

## Optional cleanup, not a blocker

- **"Stará data" flash on selection:** in `tick`, the condition `cadence==250, lastArrival>0, now-lastArrival>2` still uses the old 30 s-cadence `lastArrival`. As a result, the status can show "Stará data" for about 1 s after selection, until the first 4 Hz snapshot arrives. It no longer disconnects, which was the actual P1-A failure.
  - Fix: use `now - max(lastArrival, started) > 2`.

## Remaining test gates (runtime only)

1. **Listener recovery.** With a client connected, run `install-local.sh`. Then:
   - check `lsof -iTCP:49286 -sTCP:LISTEN` at about 5 s and again after 60 s;
   - confirm the status reads "Sdílení · port 49286";
   - confirm the client returns to 4 Hz without a manual toggle.
   - If possible, also force a port collision (hold 49286 with `nc -l 49286`, then release it) and confirm the backoff recovers.
2. **P1-A selection toggle.** With a peer at 30 s cadence, select and deselect it 10 times in the GUI. Expect 0 transitions to "Offline". The CLI stream test doesn't cover this.
3. **Ten background→live cycles in both directions.** Check for 0 sum errors, about 4 Hz after the first snapshot, and source error counters at 0.
4. **Final performance baseline on the build that ships.** Measure app plus helper CPU and footprint at idle, at local 4 Hz, and while serving one 4 Hz client, on both Macs. Compare against your ~102 MB / ~10+15 % figures.
5. **Widget on the Mac mini.** After the user selects a host and taps Done, check that `configuredHostID`, `resolvedHostID` and `renderedHostID` all match the selected host. The Studio has passed. The Mini is still pending, as you stated.
6. **Local Network permission** after the final ad-hoc install, since the designated requirement is tied to the cdhash.
7. *(Over time)* Run `log stream` on chronod to confirm roughly 30-minute widget refreshes with no throttling.

If gates 1–5 pass, I have no remaining code objections to shipping.