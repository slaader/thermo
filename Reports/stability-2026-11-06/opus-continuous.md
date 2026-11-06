**Verdict: no blocking issue.** The continuous path is sound. A few non-blocking points are worth fixing before the soak.

**Correct as claimed**
- **No overflow in continuous mode.** `flush_until` and `event` short-circuit on `continuous` before evaluating `begin+limit_ns`, so the default `seconds=30` never limits continuous runs. The timer is skipped. CLI gating to binary plus control-stdin is enforced, and the agent's argv is fixed.
- **Bounded memory.** Binary returns before the stats path. `max_frames=0` keeps both `qsort` calls guarded. The wire hash has 32768 slots for at most 16384 entries.
- **Lifecycle.** Parent close of the control pipe gives EOF, which calls `ktrace_end`. SIGKILL after 3s and the lock release on reap are correct. `sequence` is uint64 with no wrap concern.

**Non-blocking, recommended**
1. **Write-failure latch** (`ThermoTrace/main.c`, `binary_frame`): after a failed `fwrite` or `fflush`, `ktrace_end` is called, but the remaining loop iterations in `flush_until`, and any events already queued, keep calling `binary_frame`. Each retry can block the main queue for up to 1s on `SO_SNDTIMEO`, and `ktrace_end` is called repeatedly. Add `static int write_failed;`, return early when it is set, and call `ktrace_end` once. A partial write also desyncs the framing, so the GUI must treat a short frame as terminal. I assume it already does; verify this.
2. **Sticky flags:** `dropped`, `discontinuities` and `table_overflows` are cumulative, so the header flag bits stay set forever after one event. Over 24h, a single discontinuity marks every later frame. Send per-frame deltas, or confirm the GUI's intended semantics.
3. **Time-regression guard** only checks against `begin`. Hours in, an out-of-order timestamp passes, and `account` silently drops it while `running` still changes owner. Compare against `next_boundary-PERIOD_NS` instead.
4. **Cache reset stall:** each reset `memset`s about 6.8MB on the main queue. That is probably about 1ms; check `resolve_max_ns` under churn.
5. **Stdout buffering:** `stdout` on a socket is fully buffered. Consider `setvbuf(stdout,NULL,_IONBF,0)` so each frame becomes a single write from `wire_buffer`.

**Testing:** add a native test for the write-failure path, using a peer that stops reading, alongside the plan to run the logical clock past 3600s.