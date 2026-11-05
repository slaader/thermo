**Verdict: the fix is correct. No infinite loop and no unbounded retry.** A few things are worth tightening.

**Retries and generations**
- The retry path is sound. `failTrace` sets `acceptingTrace=false` before scheduling, so the watchdog fires once per connection. The `socketRetryPending` flag prevents duplicate retries. Since `acceptedFrame()` is reached only by valid frames, repeated failures always back off toward 60 s, so the worst case is roughly one reconnect per second.
- **Stale callbacks can still run.** `stopTrace` doesn't bump `generation`. An EOF block already queued from the failed handle still passes `generation==token` in `socketEnded`. That's harmless for retries (pending guard), but it overwrites `traceStatus` with "Obnovování…" and hides the failure reason. **Fix:** add `generation &+= 1` in `stopTrace`.
- **Dev path can hang.** If the sudo child ignores stdin close after a watchdog failure, `trace` stays non-nil. `startTrace` then returns forever and attribution never comes back. **Fix:** schedule `terminate()` after about 3 s if the same generation is still alive.

**Sleep and stop**
- These races are fine. Pending retries hit the `sleeping`/`stopping`/`wantsTrace` guards in `startTrace` and clear the flag.
- If a retry is pending at `wake()`, `wake()` starts immediately. The later retry then no-ops because `socketTrace != nil`. That's correct.
- `setTrace(true)` while a retry is pending behaves the same way. Fine.

**Buffer handling**
- `readTrace` correctly exits after `failTrace` from `addTrace` via `guard acceptingTrace`.
- On the decode-catch path, `consumed=0` plus `removeAll` is consistent.
- The 4 MB path never calls `stopTrace` with a cleared buffer. The buffer is reset on reconnect anyway.

**CPU overhead**
- The watchdog costs a few comparisons per tick.
- `ProcessInfo.processInfo.environment` builds a dictionary on every `failTrace` and `startTrace` call. Cache it in a `let` (minor).
- The diagnostic JSON is encoded only on error #1 and every 240th error, so it's negligible.

**Privacy and diagnostic files**
- `.atomic` write followed by chmod leaves a window where the file has umask perms (usually 0644). It holds the host ID and process names. **Fix:** create `Diagnostics/` with `.posixPermissions: 0o700`. That covers `state.json` as well.
- `failTrace` captures `lastTraceEnd` after acceptance, so `gap_ns` is meaningful. For the watchdog path, consider also recording `now - lastTrace` and the handshake state, so the data can separate handshake stalls from stream stalls.

**Minor**
- `stoppedOnError` is unused on the socket path. Either drop it there or document why it's kept.