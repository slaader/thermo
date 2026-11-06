# Final review: no blocking code issues found

**Verified in code:**
- **Continuous mode:** `--continuous` is rejected unless `--binary` and `--control-stdin` are also set. The 1-hour limit is skipped only on the `continuous` paths. Memory stays bounded because the stats arrays are not allocated in binary mode.
- **Write-failure latch:** a short `fwrite` or a failed `fflush` sets `write_failed` and calls `ktrace_end` once. `binary_frame`, `event` and the `flush_until` loop all check the latch. Completion exits non-zero. The agent's 1 s `SO_SNDTIMEO` carries over to the child through `dup2`, so a stalled reader blocks at most one frame.
- **Per-core guard:** `t<c->accounted` after `flush_until` fails closed rather than misattributing time. Correct by design.
- **Native test:** it exercises the real `binary_frame` against a real full socket. It also checks one `end` call, no loop advance, the finite-vs-continuous hour boundary, and the exec/collision cache case.

**Not a blocker, but unproven:**
1. **The per-core guard is new since build 83.** Build 83's clean soak doesn't exercise it. If libktrace ever delivers a cross-CPU event out of order beyond a 250 ms boundary, the guard will now end the session with `abi_errors`. The build 85 soak with 10×16k thread churn is the real test. Treat any `abi_errors>0` there as a release blocker.
2. **Build 85 results are pending:** installer, pause fault tests, 20-minute soak and TLS validation. None of these are reported yet.
3. **Icon is still unconfirmed.** Build 79 was last seen white; build 83 is unverified.

**Minor, not blocking:** a dropped-events or signal path can call `ktrace_end` a second time after the latch. This is harmless.

**Verdict:** ship-ready pending clean build 85 soak and pause/fault tests (`0 abi/drop/sourceEnds`) plus icon confirmation.