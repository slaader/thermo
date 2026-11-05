# Verdict: ready, no P0/P1 remaining

I reviewed the pasted source only. I did not build or run anything, so the runtime claims (64 MiB footprint, the longer memory/CPU runs, build 6) are still yours to confirm. On the code alone, I agree this local prototype has no remaining P0/P1.

## The three P1 fixes are confirmed

1. **Core detail** (`Views.swift:260-266`)
   - When trace is off and no history bar is selected, the title reads "rozpad nedostupný" and the caption is the honest text.
   - `entries` is `[]` because `snapshot.traceAvailable && snapshot.selectedCore==coreID` gates it, so no stale `selectedRows` leak through.
   - The historical path stays independent of `traceAvailable`, uses the fixed `denominator=10`, and includes the "Chybějící interval" padding (`Rolling.swift:158`).
   - The open-interval caption is explicit.
2. **Main coverage caption** (`Views.swift:313`) is gated and falls back to "Bez rozpadu · čítače CPU nyní".
3. **CPU widget title** (`Views.swift:317`) is gated. `coreBar` falls back to counter bars because `metric` is nil when trace is off, so the widget no longer mixes a rolling title with live data.

The stale-but-not-stopped case is also covered. `Telemetry.swift:278` drops `traceAvailable` after 1 s with no frames, and every rolling consumer I checked keys off that flag.

## The P2s look correct

- **Finalization** (`Telemetry.swift:281-285`): it finalizes once when trace is stopped and after +1.25 s when trace is active. If a late frame arrives, `addTrace` simply recomputes the same `closedHistory`, so there is no double counting.
- **Fallback sort**: effective sort is `.live`, the header arrow follows it, and the compact widget shows `CPU 1 s` with `liveCores`.
- **Deduplication**:
  - The `pid` dedupe in the fallback list works.
  - `uniquingKeysWith` plus sorting over `unique` keeps `prior`'s `uniqueKeysWithValues` safe, because `keys` can no longer contain duplicates.
- **Close path**: setting `delegate=nil` before `contentView=nil` is correct. The guard against identity mismatch after reopen is retained.

## Optional items (not blockers)

1. **Dashboard subtitle** (`Views.swift:303`) always says "\(state.seconds) s rolling", even when trace is off. It is cosmetic, but it is the one remaining "rolling" wording in fallback mode.
2. **Selected process colour.** `selectedColor` and the selected-process name (`Views.swift:192, 309`) read the stale `snapshot.rolling.processes` when trace is off. Only the colour or name can be stale; no number is shown, and the label already says the per-core breakdown is unavailable.
3. **Non-compact `N s¹` column** in fallback mode shows "—" for every row and is still clickable. That is honest, but you could hide the column or relabel it.
4. **History bar after `rolling.reset()`** (wake or core-count change). `closedHistory` then returns empty per-core arrays. The bin is marked `compacted` with 0.00 coverage, but `attribution.indices.contains(coreID)` fails, so the detail view shows a historical title with an empty list instead of an explicit 10 s "Chybějící interval" row. Not misleading, just less explicit than the normal padded path.
5. **Test coverage.** The trace-off gating is only checked visually or in smoke tests. A small snapshot test with `traceAvailable=false` and a non-empty `rolling` would lock it in.

## Bottom line

No mandatory issues remain in the shown code. Readiness depends only on your pending long-run memory/CPU tests on build 6 passing.