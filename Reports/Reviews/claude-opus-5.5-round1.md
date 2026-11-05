# Thermo 0.1.0 Performance Review

## Budget framing

At 4 Hz, each tick is 250 ms:

| Mode | Target | CPU per tick |
|---|---|---|
| Basic | 2% of one core | ≤ 5 ms |
| Attribution | 4% of one core | ≤ 10 ms, across app + sudo + helper |
| Today | 0.16 + 0.11 ≈ 0.27 core | ≈ 68 ms |

That is roughly a 7× reduction. Micro-tuning won't get there. Three structural levers will: the SMC read set and cadence, the trace wire format and aggregation data structures, and the helper's per-event path. Your per-process numbers also leave out some real costs: WindowServer (3 status windows at 4 Hz), fseventsd/mds (diagnostics writes), sudo (if it relays I/O), and kernel tracing overhead, which is charged to the threads being traced.

---

## P0: blocks the target or breaks continuous monitoring

### P0-1 Measure the right binary and split by phase
- **Use release builds.** `swift build` defaults to debug, which means `-Onone` for Swift and `-O0` for CThermo. JSON decoding and Dictionary-heavy Swift code is often 5–20× slower in debug. If the 0.16/0.11 numbers came from a debug build, re-baseline with `-c release` before doing anything else.
- **`sensorMS` is wall-clock time** (`Telemetry.swift:204-206`). The 72 ms may be mostly waiting on SMC firmware rather than CPU.
- **Add thread-CPU timing per phase.** Use `clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID)` around each of:
  - CPU ticks
  - SMC loop
  - GPU property
  - vm/sysctl
  - trace read and decode
  - `addTrace`
  - bins and snapshot
  - main-thread update and draw

  Emit these into diagnostics, and collect them separately for basic and attribution modes. Every decision below depends on this split.

### P0-2 SMC sensor cost (`sensors.c:49-53, 63-68`)
Each key is one `IOConnectCallStructMethod` round-trip, and there is no batch read path. Options, in order of preference:

1. **Prune at create time.** The code only matches by prefix (`Tp*`, `Tg*`, `Tm*`), so "physical only" is not actually enforced. Keys that fail, return NaN, or fall out of range are re-read every tick and then discarded at `sensors.c:65`, which is pure cost. Read each candidate key about 20 times over 5 s and drop failed, NaN, constant-zero, or out-of-range keys. Log the kept count and warn if the 512 cap is hit (`sensors.c:16, 49`); today it truncates silently.
2. **Tier the reads.** `Tm*`, `TH0a/TH1a` and `F0Ac/F1Ac` only feed the dashboard footer (`main.swift:176-177`). Read them at 1 Hz, and only while the dashboard is visible. Keep `Tp`/`Tg` at 4 Hz.
3. **Measure each key's native update rate.** Count value changes over 60 s at 4 Hz. Reading a key faster than the firmware updates it buys nothing; read such keys at their native rate.
4. **Only if still over budget, a semantic change that needs your sign-off.** Use a "hot set": read the keys that were the maximum within the last ~10 s on every tick, and sweep the full set over 1 s (¼ of the keys per tick). Validate the max-error against full reads (see Validation).
5. **Move constant or unused work out of the 4 Hz path:**
   - `hw.memsize` (`sensors.c:77`) and `host_page_size` (`sensors.c:80`) are constant; read them once at create.
   - `vm.swapusage` (`sensors.c:85`) is never displayed; drop it or read it at 1 Hz.
   - `PerformanceStatistics` (`sensors.c:70-76`) serializes a whole dictionary from the kernel on every call; time it separately.

If per-key CPU really is on the order of 0.1–0.3 ms (consistent with 72 ms wall for a few hundred keys), then "all Tp/Tg/Tm at 4 Hz" and "<2% of one core" may be mutually exclusive. The measurement decides.

### P0-3 Trace transport and aggregation (app-side attribution cost and memory)

**What is expensive now:**
- **Encoding.** Every share on every core is printed as JSON every 250 ms with `%.6f` formatting (`main.c:116-117`).
- **Decoding.** A new `JSONDecoder` is created per line (`Telemetry.swift:163`). Each share decodes 2 Strings, and `share.key` is interpolated twice per share (`Telemetry.swift:11, 188`).
- **Line splitting.** `firstIndex(of:10)` rescans from the start of the buffer on every chunk (`:161`). The `prefix(upTo:)` slice followed by `removeSubrange` (`:162`) copy-on-writes the remaining buffer for every line.
- **Copy-on-write of the attribution maps.** `var b = bin(id)` (`:176-177, 185, 212`) copies the bin out of `bins`. The first write to each `attribution[core]` duplicates that entire dictionary, because `bins` still references it, and so does `snapshot.history`, which is published to main (`:223, 252`) and held by 3 graphs plus the dashboard. The net effect is that **every frame copies all 36 current-bin dictionaries**.
- **Memory.** Storage is 31 bins × 36 cores × distinct tasks. Each entry holds a String key, a duplicate String `id`, and a name. This is unbounded under process churn such as builds, and it threatens the 80 MiB limit.

**Fixes:**
1. **Binary, interned protocol with one `write()` per frame.**
   - Frame header: `magic, version, core_count, seq, start, per-frame dropped/discontinuity flags`.
   - Task records are sent only on first sight: `task_index:u32, pid, task_id, kind:u8, name_len, name`.
   - Per core: `n:u16`, then `n × (task_index:u32, ticks:u32)`.
   - Measure bytes per frame before and after; expect roughly an order-of-magnitude drop.
2. **Read the fd directly.** Use a `DispatchSource`/`DispatchIO` on the collector queue into a reusable buffer, replacing `readabilityHandler` + `availableData` (`:128-135`). Parse with `loadUnaligned` and strict bounds checks: counts ≤ cores, n ≤ MAX_ENTRIES, lengths ≤ 64. Parsing stays in the unprivileged process.
3. **Keep aggregation state private to the queue.**
   - For the open bin, store `[UInt32: UInt64]` per core, plus per-bin app totals updated at ingest time.
   - Mutate in place: `bins[id, default: …]`, or `removeValue` then reinsert.
   - When a bin closes, compact each core to top-N (≥ the 6 rows the UI shows) plus "other", keeping idle/system/irq/unattributed as separate entries. Sums stay exact.
4. **Publish a render model, not the state:** `[BinSummary]` (temp, gpu, per-core load, traceDuration), the process top-K, and the top rows for the selected core only.
5. **Evict interned names** that are no longer referenced by any retained bin, at each bin close.

### P0-4 Attribution stops permanently

**Causes:**
- **Cumulative error counters.** `dropped` and `discontinuities` are never reset (`main.c:53, 172, 181`), and the app requires both to be 0 on every frame (`Telemetry.swift:166`). The first discontinuity of the session disables attribution for the rest of the session.
- **Startup race.** An IRQ END seen before its START on any of the 36 cores at trace start counts as a discontinuity (`main.c:181`). On this many cores that is likely. Treat each core as unsynchronized until its first SCHED event.
- **Dropped events end the session.** Drops call `ktrace_end` (`main.c:209`), the helper exits with 1, and nothing restarts it. This is most likely under heavy load, which is exactly when monitoring matters.
- **One-hour cutoff.** With `--seconds 3600` (`Telemetry.swift:125`), the helper exits 0 after an hour, the app shows "Rozpad je vypnutý" (`:142-143`), and attribution never resumes.
- **Toggle desync.**
  - `guard trace == nil` (`:120`) silently ignores an enable request while the old helper hasn't yet been reaped.
  - `AppDelegate.tracing` (`main.swift:197, 212`) drifts from the real state, so the first click after the helper exits on its own does nothing.
- **Frames accepted after stop.**
  - After `stopTrace()` at `:169`, the loop continues and the next valid line sets `traceAvailable = true` again (`:171`).
  - Late data from an old pipe is not distinguished from the current session.

**Fixes:**
- **Per-frame validity instead of cumulative stop.**
  - Emit per-frame delta counters.
  - Treat an invalid frame as a coverage gap. `traceDuration` counts only valid frames, so percentages stay exact over the covered time.
  - Keep fail-closed behavior on ABI errors.
- **Restart policy owned by `Telemetry`.**
  - `Telemetry` owns a `desiredTrace` flag.
  - The termination handler restarts the helper with backoff (1 s → 60 s) when desired and not stopping.
  - Do not respawn on permanent failures: 77, 78, or sudo's "password" message.
- **Generation token.** Capture it in the read and termination handlers, and check it in `readTrace`.
- **Button state** is derived from the snapshot. The restart uses the same `sudo -n` rule, so there is no change to privileges.

### P0-5 Sleep and wake
- **Bins ignore sleep time.** `thermo_now_ns` and the dispatch timer use `mach_absolute_time`, which does not advance during sleep. Bin IDs (`Telemetry.swift:181, 221`) continue after wake as if no time had passed, so pre-sleep bins appear as the most recent "5 min". The `previousProcesses` delta (`:242`) can also span a sleep.
- **Trace across sleep** will likely produce drops or discontinuities and fall into P0-4.
- **Fix:**
  - On `NSWorkspace.willSleepNotification`, suspend the timer and stop the helper. Root is then released for the duration of sleep.
  - On `didWake`:
    - Reset all baselines (`previous`, `previousTime`, `previousProcesses`, `intervals`).
    - Insert a gap or clear history.
    - Restart the trace.

---

## P1

### P1-1 Make the 10 s bins exact by aligning to a 250 ms grid
- **Current behavior.**
  - The helper sets `begin` to the first event's timestamp (`main.c:128`), so frames straddle 10 s boundaries.
  - The app then prorates them with a uniform-ownership assumption and Double truncation (`Telemetry.swift:189-191`).
  - That breaks exact app-to-core accounting at every bin edge.
- **Helper fix.** Set `begin = (t/PERIOD_NS + 1) * PERIOD_NS`, in the same ns domain. Earlier events still set `running`, and `account()` already ignores time before `accounted`.
- **App fix.** Assert `start_ns % 250_000_000 == 0` and drop `pieces()` for trace frames.
- **Align the app timer to the same grid:**
  ```swift
  let n = DispatchTime.now().uptimeNanoseconds
  source.schedule(deadline: DispatchTime(uptimeNanoseconds: (n/250_000_000+1)*250_000_000),
                  repeating: .milliseconds(250), leeway: .milliseconds(3))
  ```
- **New invariant to check:** per-bin trace sum == traceDuration × cores, exactly.
- **Optional: work in ticks.** At the 125/3 timebase, 250 ms is exactly 6,000,000 ticks. Emitting ticks removes two 128-bit divides per event (`main.c:164-165`, `metrics.c:19`).

### P1-2 Helper per-event path (0.11 core)
- **`account()` linear search.** It scans up to 256 entries per event (`main.c:87-90`) on every SCHED event and every IRQ start/end. Cache the entry index for the current owner and for the IRQ owner per core, and reset the cache at `frame()`.
- **Per-event `thermo_now_ns()`** (`main.c:165`). Compare raw ticks against a precomputed `mach_absolute_time()` bound, refreshed every N events.
- **Owner-cache cliff** (`main.c:133-158`).
  - The cache has 65,536 slots and no eviction, and thread IDs are never reused.
  - An hour of a build workload easily exceeds 64k threads.
  - After that, every miss scans all 65,536 slots (`:136`) and the result is not cached (`:158`), so per-switch cost explodes under heavy load.
  - Fix: clear the table when it is ~70% full. Re-resolving is cheap.
- **UNKNOWN owners are never cached** (`:158`), so they are looked up again on every switch. Cache them negatively until the next frame.
- **Output.** Use one buffered `write()` per frame. If you stay on JSON, drop `percent` and `published_ns`.
- **Event volume (needs measurement).**
  - The kdebug typefilter is class/subclass-granular, so registering three `0x0140` codes likely enables the whole DBG_MACH_SCHED subclass, which is copied and merged by libktrace before your filter runs.
  - Measure events delivered versus events used.
  - Try a collection interval (`main.c:208`) of 100–125 ms instead of 50 ms. That roughly halves wakeups and is still well inside the app's 1 s staleness window. Confirm there are no drops under full load.

### P1-3 Basic-mode process fallback (`Telemetry.swift:235-249`, `metrics.c:53-79`)
- **Gate it on dashboard visibility.** It enumerates every process with `PROC_PIDTASKALLINFO` at 1 Hz (one syscall each, aggregated over threads), even when nobody is looking. Show "měření…" for the first second after the window appears.
- **Stale baseline.**
  - When switching from trace to fallback, `previousProcesses` can be hours old, so the first rows are multi-hour averages labeled "odečet 1 s".
  - The old trace rows remain on screen until then.
  - Fix: clear processes and baseline on any mode change, and reject deltas larger than ~1.5 s.
- **Cheaper syscall.** `proc_pid_rusage(RUSAGE_INFO_V0)` returns user/system time plus `ri_proc_start_abstime` in one call; fetch the name only for new PIDs. Validate the time units the same way your test validated taskinfo.

### P1-4 Rendering and WindowServer
- **Status items.**
  - All 3 graphs are invalidated (`main.swift:216`) and 3 tooltips are reassigned (`:217-219`) every tick, even when nothing changed.
  - Each status item is its own window, so this costs WindowServer time that your per-process numbers don't show.
  - Quantize to rendered pixels (a 16 pt bar is 32 px at 2×; temperature is an integer) and redraw or set only on change.
- **Dashboard visibility check.** `isVisible` (`main.swift:85`) stays true when the window is occluded or on another Space. Use `occlusionState.contains(.visible)` and redraw on the occlusion-change notification.
- **Dashboard drawing.**
  - The full 760×820 view is invalidated every tick.
  - About 45 `text()` calls each create a font and a paragraph style (`main.swift:7-10`).
  - Invalidate per card with `setNeedsDisplay(_:)` and cache the attribute dictionaries.
  - Set `tracing.title` (`:84`) only when it changes.

### P1-5 Diagnostics file (`Telemetry.swift:251, 255-258`)
A pretty-printed atomic write every 2 s forever creates a new inode each time, which drives fseventsd, Spotlight and Time Machine work in other processes. Make it opt-in, or every 30–60 s.

### P1-6 Process list and selection semantics
- **Sliding window for the process list.** The list currently uses the current calendar bin (`Telemetry.swift:227-233`):
  - It collapses to a 0.25 s average at every 10 s boundary.
  - It shows the previous bin's rows when the new bin has no trace data yet.

  Use a sliding window of the last 40 valid frames instead. Integer sums stay exact: add the incoming frame, subtract the outgoing one. Keep calendar bins for the history chart.
- **Frozen detail view.** `selectedApp` stores a copy of the row (`main.swift:136-138, 185`), so the detail view shows the value from click time forever. Store the ID, look it up on each update, and show "ukončeno" when the process is gone.

### P1-7 Topology
- **Core index mapping.**
  - "Jádro N" pairs the `host_processor_info` index (`Telemetry.swift:202`) with the ktrace `cpuid` (`main.swift:144-148`). These are likely the same numbering, but nothing guarantees it.
  - Add a continuous per-bin check: compare (1 − idle share) from the trace with tick-based load for each core.
  - This also validates exactness end-to-end.
- **Inconsistent core-count sources.**
  - Three sources disagree in principle: the helper uses `hw.logicalcpu_max` (`main.c:198`), the app uses the `host_processor_info` count, and the status width uses `processorCount` (`main.swift:204`).
  - The app also ignores the helper's metadata `core_count`.
  - Compare them once at startup and fail with a clear status message instead of rejecting every frame.
- **Crash on count change.** Bins created with the old count crash on index (`Telemetry.swift:177, 188, 213`). Reset bins when the count changes.
- **Layout.**
  - The grid is 18 columns × 2 rows in a 140 pt card (`main.swift:121, 126-127`), so more than 36 cores overflow.
  - P and E cores are not labeled; use `hw.perflevelN.logicalcpu`.
- **Tick quantization (hypothesis).** `CPU_LOAD_INFO` is typically 100 Hz-tick based. That gives 25 ticks per 250 ms, or 4% steps per core. If per-core values cluster at multiples of 4%, this is the reason. With attribution on, the trace's ns idle share is the precise per-core value.

### P1-8 Shutdown
- **SIGPIPE in the helper.**
  - The helper doesn't ignore SIGPIPE (`main.c:223`).
  - The app quits right after closing the control pipe (`Telemetry.swift:110-112`, `main.swift:229`).
  - The completion-handler `printf` (`main.c:216`) then raises SIGPIPE, killing the helper before `ktrace_session_destroy`. The same happens if the app crashes mid-frame.
  - Fix: add `signal(SIGPIPE, SIG_IGN)` and treat a failed write as `ktrace_end`.
- **Verify, don't assume, kernel cleanup.** Confirm that kdebug ownership is released when the helper dies from SIGKILL.
- **sudo I/O relay.** Run `lsof -p <helper>` and confirm stdin/stdout are your pipes and not a pty relayed by sudo (`use_pty`). If sudo relays, it copies every trace byte (CPU missing from your numbers), and EOF propagation needs re-verification.

---

## P2
- **Small per-tick waste in `Telemetry.swift`:**
  - `intervals.removeFirst()` (`:209`): use a ring buffer.
  - `var current = previous` copies 1024 entries every tick (`:200`): size the buffer to `count`.
  - `bins.filter` plus sort every tick (`:222-223`): use a 31-slot ring indexed by `id % 31`. Note that 31 bins are retained but the chart shows 30.
- **Separate sensor queue.** Put SMC reads on their own serial queue so the 72 ms block doesn't delay trace ingestion or snapshot publishing. This improves latency, not CPU.
- **QoS and App Nap.** With the collector at `.utility` QoS (`Telemetry.swift:66`), check cadence p95 and missed samples with the window closed for 30 min and under an all-core ThermoLoad. Raise QoS or take a `ProcessInfo` activity only if you see throttling.
- **Product options:**
  - A single combined status item (fewer windows).
  - Attribution only while the dashboard is visible, plus a grace period. This is the biggest lever on average attribution cost, and it also minimizes root time.

---

## Validation
1. **Overhead.**
   - Use release builds, measured over 10+ minutes per scenario: idle, all-core ThermoLoad, and thread churn (a parallel build for 2 h).
   - Record CPU-time deltas for Thermo, sudo, thermo-trace, WindowServer, fseventsd and mds_stores.
   - Also run fixed-work ThermoLoad throughput with tracing on and off to capture kernel tracing overhead.
2. **Per-phase thread CPU** in diagnostics, against a target table of ≤5 ms per tick (basic) and ≤10 ms per tick (attribution).
3. **Memory.** Run `footprint <pid>` every minute during the 2 h churn run; the peak must stay under 80 MiB.
4. **Exactness.**
   - Existing per-frame sum check.
   - New per-bin sum == traceDuration × cores check.
   - Per-core trace-busy vs tick-busy agreement.
   - `--watch-pid` CPU delta for ThermoLoad vs the attributed sum.
5. **Sensors.**
   - Per-key CPU and wall time, plus native update cadence.
   - If you adopt the hot set, measure max |hot − full| over hours.
6. **Lifecycle matrix:**
   - `kill -9` the app: the helper exits within 1 s and a new ktrace session can start.
   - `kill -STOP` the app for 30 s, then CONT.
   - Toggle tracing 20× rapidly.
   - The 3600 s rollover.
   - Induced drops.
   - `pmset sleepnow` / wake ×10.
   - Exit-78 path: no respawn loop.
7. **UI.** Time Profiler plus WindowServer CPU with the window hidden, occluded and visible.

None of this changes the security model. The helper keeps its fail-closed ABI guard, its time bound and EOF release. Parsing moves further into the unprivileged app, and restarts reuse the same `sudo -n` rule.