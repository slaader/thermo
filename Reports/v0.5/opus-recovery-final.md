**No blocking production issue found.**

Confirmed:
- Socket-mode generation bump in `stopTrace` drops stale EOF and data. Dev mode keeps the token, so `terminationHandler` still cleans up and restarts.
- `failTrace` → `scheduleSocketRetry` is idempotent through `socketRetryPending`. The BUSY/VERS paths share the same guard, so retries can't stack.
- `readTrace` buffer handling holds up. The invalid-data path clears the buffer and sets `consumed=0`, so `removeFirst` can't over-run. The timeline-failure path leaves the buffer intact, and the next session clears it.
- The `[-1e-7, 100+1e-7]` clamp is a sound fix for the roundoff corner.

Non-blocking hardening (peer is root-verified, so low risk):
- `shares.reduce(+)` and `frame.end_ns+1_000_000_000` trap on UInt64 overflow. A corrupt frame would crash the app rather than call `failTrace`. Use `addingReportingOverflow` or `&+` with a bound check, unless `Wire.decode` already caps `time_ns` and `end_ns`.
- After a timeline failure, the leftover buffer is only cleared lazily on the next start. That's fine, but an explicit `removeAll` would make it clearer.