# Thermo v0.2 review

**No P0 blockers.** I found nothing that crashes, corrupts the 4 Hz per-core attribution, or breaks the privilege and session model. The findings below are two P1 correctness/performance issues and several P2 refinements. I reviewed the pasted source, not the files on disk.

**Verified correct (no action needed):**
- **Rolling window bookkeeping.** Incremental add/subtract (`Rolling.swift:114`) uses the same `start >= activeStart` predicate as `rebuild()` (`Rolling.swift:80`), so the `precondition` at `:74` holds across window switches.
- **Retention.** The retention rule (`:117–118`) never evicts a frame inside a 30 s window. Subtraction runs before eviction, and the refcounted owner eviction is consistent.
- **Generation and pipe handling.** The generation token guards cover stdout, stderr and termination. Stdin EOF ownership is correct, and `wake()` racing a still-exiting helper is handled by the termination-handler restart.
- **Identity keys.** The PID+birth `OwnerKey` matches between the helper (`main.c:195`) and the fallback (`Telemetry.swift:323`), so selection survives trace/fallback transitions.
- **Main-thread coalescer.** `Telemetry.swift:364–373` is correct.
- **Icon bitmap CTM.** Drawing once into a rep with `rep.size = size` is correct.

---

## P1-1: Core-group averages and "highest core" freeze on stale rolling data when trace is unavailable

**Where:**
- `Views.swift:193–196` uses `snapshot.rolling.cores` with no `traceAvailable` gate.
- `Views.swift:145` uses `snapshot.rolling.cores.map(\.busy).max() ?? snapshot.cores.max()`. The `??` never triggers because the rolling array is non-empty.
- `RollingStore` is not reset on `toggleTrace`/`setTrace`, on error stop, or on staleness (`Telemetry.swift:121–130, 202–221, 274`).
- `render()` keeps returning the last frame's numbers every tick (`Telemetry.swift:332`).

**Effect:** With trace off, stale, or restarting, the dashboard's per-group percentage and "Nejvyšší jádro" show frozen values from the last accepted frame. Meanwhile `coreBar` (`:149`) correctly falls back to live counters, so the same screen shows two inconsistent numbers.

The CPU card has a related labelling problem. When `!traceAvailable` it displays the live `snapshot.cpu` under the heading "Rolling N s" (`Views.swift:142–144`).

**Fix:**
- Gate both reads on `snapshot.traceAvailable`. In fallback, use `snapshot.cores` filtered by group ids.
- Label the fallback value "nyní" instead of "Rolling", or compute a fallback rolling value from the existing `HistoryBin.cpu`/`cpuWeight`.

## P1-2: Second full attribution store per frame that the UI never consumes

**Where:**
- `Telemetry.swift:248` calls `HistoryBin.merge` (`Models.swift:57–67`) for every share on every core at 4 Hz. It does String-keyed dictionary upserts and builds a `BreakdownRow` with the name, holding up to 2048 rows per core in the current bin.
- `Telemetry.swift:278–295` compacts and sorts every closed bin.
- `Telemetry.swift:298–302` copies bins into `snapshot.history` with selected-core attribution.
- `Telemetry.swift:303–313` builds and sorts `snapshot.processes` every 250 ms while trace is active.

**Consumers:** `history` is read only through `.temp` and `.gpuAverage` (`Views.swift:271,275`; `StatusIcons.swift:14,35–38`). `snapshot.processes` is read only when `!traceAvailable` (`Views.swift:118`), which is exactly when lines 303–313 don't run. Neither `history[].attribution` nor trace-built `processes` reaches any view.

**Side effect:** When the trace goes stale, `snapshot.processes` still holds 10 s trace averages. The table shows them under the "CPU 1 s" header until the next fallback refresh at `:314`.

**Fix:**
- Delete the `merge` call, the compaction loop, and the trace branch at `:303–313`.
- Clear `snapshot.processes` when switching into trace mode.
- Replace `attribution_sum_max_error_ns` (`:375`) with a counter maintained in `RollingStore.ingest`, which already proves each core totals 250 ms.

This removes measurable per-frame CPU and retained RAM without changing semantics.

## P2-3: `ProcessOrder` comparator is not a strict weak ordering

**Where:** `Rolling.swift:218–220`. Within one 0.02-core bucket, two keys that both have a `prior` index compare by prior; any other pair compares by `task`/`pid`.

**Effect:** With A(prior 0), B(new), C(prior 1), the comparisons can form a cycle: B<A and C<B by task, A<C by prior. Swift's sort won't crash, but the result is unspecified. The visible symptom is occasional reshuffles at the 5 s rerank, which is the jitter you're trying to remove.

**Fix:** Compare a single tuple:
```swift
(bucket, prior[key] ?? Int.max, key.task, key.pid)
```
Apply `ascending` only to the bucket component.

## P2-4: GUI per-tick work for canvases that don't need it

**Where:**
- `Views.swift:118–119`: `ProcessOrder.rows`, which builds a dictionary, filters and sorts every 5 s, runs on every `update` for all canvas kinds. That includes the cpu, gpu and temperature widgets and the core panel, which never draw a table.
- `main.swift:201`: `setUIState` builds a dictionary with `NSStringFromRect` per widget every tick and hops queues, but it's only written every 30 s (`Telemetry.swift:330`).
- `main.swift:200`: `setDrawCPU` also hops queues every tick.

**Fix:**
- Run the ordering only for `.dashboard` and `.processes`.
- Push UI state and draw CPU on change or at diagnostics cadence. For example, send when `value.sequence % 120 == 0`, or have the collector request it.

## P2-5: Collector `render()` and sparkline cost scale with distinct apps seen in 60 s, every tick

**Where:**
- `Telemetry.swift:332` calls `render()` every 250 ms even when no frame arrived or selection changed. This is always the case while trace is off; see P1-1.
- `Rolling.swift:160–174` builds the sparkline at N×60 two-level dictionary lookups with String-containing `OwnerKey` hashing. Only the current second's column changes between frames.
- `Rolling.swift:127–128` rebuilds three dictionaries via `filter` on every frame, though buckets roll once per second.
- Shares are validated three times after `Wire.decode` already enforced per-core totals and bounds (`Wire.swift:39,43`): at `Telemetry.swift:216`, at `Rolling.swift:85–90`, and again at `Rolling.swift:98`.

**Fix:**
- Memoize the render result on `(acceptedFrames, selectedProcess, selectedCore, seconds)`.
- Cache closed-second spark values per key and recompute only the current column.
- Prune only when `bucket` changes.
- Drop the `:98` re-check; `:85–90` already performs it. Keep one validation layer in `ingest` so the unit tests still hold.

This is small at today's ~3–4 % collector cost, but it grows with app churn such as builds or browsers.

## P2-6: `traceBuffer.removeFirst(size)` may retain the consumed prefix (needs verification)

**Where:** `Telemetry.swift:207`.

On `Data`, `removeFirst(_:)` resolves to the `SubSequence == Self` slicing path, so `startIndex` advances (a known `Data` index behaviour). Whether subsequent `append`s keep the dead prefix in the backing storage depends on Foundation internals.

At roughly 10–40 KB per frame × 4 Hz, retained storage would show as slow RSS growth over a 3600 s session. Your memory measurement may not have run long enough to reveal it. **I have not verified this.**

**Check:** Log `traceBuffer.startIndex` and `RSS` after ~30 min.

**Cheap insurance either way:** Keep an integer read offset, and compact with `traceBuffer = traceBuffer.subdata(in: offset..<traceBuffer.endIndex)` when the buffer drains.

## P2-7: Pin persistence gaps and widget click/drag interaction

**Core panel pin isn't restored.** `showCore` hardcodes `pinned: true` (`main.swift:147`), but `togglePin` persists `pin.core` (`main.swift:71`). Read `defaults.object(forKey:"pin.core") as? Bool ?? true`.

**Pinned widgets can't appear over full-screen apps.** Pinned widgets use `.floating` without `.fullScreenAuxiliary` (`main.swift:60`). If "always on top" should include full-screen Spaces, as it does for the main panel at `:63`, add it when pinned. If not, the current behaviour is fine; this is a requirement question.

**Verify on device:** Widgets set `isMovableByWindowBackground = true` (`main.swift:32`) and return `mouseDownCanMoveWindow = true` (`Views.swift:108`). AppKit may start a background drag before `mouseDown` delivers row, core or header hits. You already fall back to `performDrag` (`Views.swift:288`). If clicks are ever swallowed, set `mouseDownCanMoveWindow` to false and `isMovableByWindowBackground` to false; dragging still works through that fallback.

## P2-8: Sparkline scale and selection colour fallback are misleading

**Sparkline scale.** `sparkline` normalizes each row to its own maximum, with a floor of 0.05 (`Views.swift:62`). A 0.06-core process and a 4-core process render identically tall. If that isn't intended, pass a shared maximum, such as the maximum over visible rows, into `sparkline`.

**Selection colour fallback.** When the selected process ages out of `rolling.processes` (60 s), `selectedColor` (`Views.swift:177`) and the status icon (`StatusIcons.swift:54`) fall back to `processPalette[0]`. That is the yellow reserved for `thermo-trace`, so the bars falsely suggest the tracer's identity. Fall back to `processColor(state.process!, name:"")`, or use the neutral accent instead.

---

## Summary

| Priority | Finding | Type |
|---|---|---|
| P1-1 | Stale rolling values in group averages and "highest core" when trace is off | Correctness (visible) |
| P1-2 | Dead per-frame `HistoryBin` attribution and process sorting | Performance + RAM, minor stale-label bug |
| P2-3 | Non-strict sort comparator | Ordering stability |
| P2-4 | Per-tick work in non-table canvases and UI-state plumbing | GUI CPU |
| P2-5 | Unmemoized `render`, spark recompute, redundant validation | Collector CPU |
| P2-6 | `Data.removeFirst` buffer retention | **Unverified**; one-line check |
| P2-7 | Core pin not restored; widget full-screen and click/drag policy | Lifecycle/UX |
| P2-8 | Per-row spark autoscale; yellow fallback colour | Presentation |

P1-1 and P1-2 are worth doing before calling v0.2 done. Everything else is optional polish, and none of it changes the 4 Hz cadence, the 250 ms source ledger, or the privilege model.