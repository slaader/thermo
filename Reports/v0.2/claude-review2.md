# Second v0.2 review: closed history, ordering, pin/widget lifecycle

**Verdict: Not ready yet. There is one P1, and the fix is small and local.** Once it is fixed, I agree v0.2 is ready for the requested local prototype build. There are no P0s.

## Review 1 P1s: status

| Item | Status |
|---|---|
| Duplicate per-frame history work | **Resolved.** `addTrace` (`Telemetry.swift:240-254`) now only calls `rolling.ingest` plus one `closedHistory` per 10 s boundary. `HistoryBin.merge` is dead code; delete it or leave it. |
| Fallback process freshness on transitions | **Resolved.** `stopTrace`, the first accepted frame (`:226`) and the stale timeout (`:278`) all clear `previousProcesses`/`processes`. Fallback needs two fresh reads before it shows rows, and never maps processes to cores. |
| Stale aggregates gated by `traceAvailable` | **Partially resolved.** See the new P1 below. |

## P1: stale trace breakdown still shown as live in three places

After `stopTrace`, an error stop or the 1 s stale timeout, `RollingStore` is not reset. `render()` keeps returning the memoized last-frame snapshot because `acceptedFrames` stops changing. These call sites read it without checking `traceAvailable`:

1. **`Views.swift:259-265`, core detail live branch.** It shows `snapshot.rolling.selectedRows` titled "Jádro N · 10 s rolling" with "Časové pokrytí 100 %". That is the old trace's per-core owner breakdown, frozen, presented as current. This is exactly the "no mislabeled old-trace rows" requirement.
2. **`Views.swift:312`, dashboard.** "Interval 100 % · přiřazeno 100 % · 10.0 s" stays frozen while the dashboard is in fallback.
3. **`Views.swift:316`, CPU widget.** The title says "CPU · N s rolling", but in fallback the bars are instantaneous 250 ms counters.

Minimal fix:

```swift
// detail(), live branch
guard snapshot.traceAvailable || historical != nil else {
  label("Rozpad nedostupný · \(snapshot.traceStatus)", r.minX+16, r.minY+42, 11, theme.muted, width: r.width-32)
  /* still draw the counter history strip below */ ...
}
// coverage subtitle: only when traceAvailable
// :312  → if snapshot.traceAvailable { label(String(format:"Interval …")) } else { label("Bez rozpadu · čítače CPU nyní", …) }
// :316  → snapshot.traceAvailable ? "CPU · \(state.seconds) s rolling" : "CPU · nyní (čítače)"
```

Calling `rolling.reset()` in `stopTrace` also works, but it discards the 30 s retention you need for closing a bucket after resume. Gating at the view is the better fix.

## Closed history export: boundary conservation

**This part is correct.**

- **Boundary membership.** The export runs exactly when `frame.end_ns % 10 s == 0`. Frame membership uses `start ≥ id·10s ∧ end ≤ (id+1)·10s`. A frame `[9.75, 10.0)` belongs to bin 0, since `(end-1)/10s == 0` is enforced at `:246`, and `[10.0, 10.25)` belongs to bin 1. No frame can appear in two bins.
- **Data availability.** Retention is 30 s and eviction requires `end ≤ latestEnd − 30 s`, so every frame of the closing bucket is still retained.
- **Conservation per core.** `ingest` guarantees each frame's shares sum to 250 ms, so the per-core share sum equals `coverage`. Top-12 apps plus "Other" preserves that sum, and adding `unattributed = 10 s − coverage` makes it exactly 10 s. Non-application kinds are never folded. The test's startup 9/10 s case and 7.2 s for the 80 % owner match the math.
- **Display-side condensing (`detail` `:266-274`).** Categories, the top `8−categories` apps, and "Ostatní procesy" add up to exactly 9 rows and conserve the sum. "Nepřiřazeno" is a category, so it is never folded into apps. The denominator 10 is correct for closed bins.
- **Ties.** `sorted{$0.ns>$1.ns}` is a valid strict weak order. Ties only make the 12th-place choice arbitrary, which is cosmetic.
- **Resets.** `wake()` and topology change reset both `bins` and `rolling` together, so the export cannot pair a new store with old bins.

## Ordering strictness

- **`.rolling`/`.live`.** The comparator is a lexicographic tuple: (quantized bucket in the sort direction, prior index or `Int.max`, task, pid). Quantization by `rounded()` is an equivalence relation, so the order is strict and total for distinct (task, pid). PID reuse is handled by task. Values are always finite, because `denom > 0` past the guard and fallback rolling is 0.
- **`.name`/`.pid`.** `ascending ? cmp : !cmp` is strict only because the early `a.key == b.key` exit plus distinct (pid, task) makes `cmp` antisymmetric. The keys differ only by `kind` in theory, and all inputs are `"application"`, so this holds in practice.
- **Frozen path and new-key append.** Both are deterministic.

## Pin and widget lifecycle

- **Main panel.** Pinned gives `.floating`, all Spaces and fullScreenAuxiliary. Unpinned gives `.normal` with behavior `[]`. `hidesOnDeactivate` is false in both states. This matches your CUA result.
- **Widgets.** They sit at `desktopIcon + 1` when unpinned and `.floating` + fullScreenAuxiliary when pinned. Both `mouseDownCanMoveWindow` and `isMovableByWindowBackground` are false. `performDrag` runs only when no hit target matched, so row, header and core clicks are not swallowed.
- **Close paths.** They remove the controller asynchronously, nil the content view and recompute visibility. The `onVisibility` call during `windowWillClose` may see `isVisible == true`, but the async `onClose` recomputes it afterwards.
- **Core panel.** Close clears the telemetry core selection. Between `showCore` and the next snapshot, the historical attribution for a newly selected core is `[:]` for at most 250 ms. That is acceptable.

## P2 (optional; all real and cheap)

1. **Open or unclosed bins look like zero-coverage history.** Clicking the current bar, or any bucket where the trace stopped mid-bucket, shows "historický interval · Pokrytí 0.00 / 10 s" with no rows. Two fixes:
   - In `detail`, if `!historical.compacted`, show "Interval ještě neuzavřen / bez rozpadu".
   - Optionally, in `sample()`, call `closedHistory` for any past `id` with retained frames that is not yet compacted. Conservation still holds, because missing time becomes "Chybějící interval".
2. **Fallback sort is meaningless.** The default `.rolling` sort sees every `rollingCores == 0` and orders by prior index, then birth. The compact processes widget also shows only "—".
   - In `update()`, sort by `.live` when `!traceAvailable && state.sort == .rolling`.
   - In the compact fallback, show `liveCores`.
3. **Possible crash on duplicate fallback keys.** `ProcessOrder.rows` uses `Dictionary(uniqueKeysWithValues:)`. If `thermo_read_processes` can ever return the same pid twice (listpids races), the fallback path traps. Dedupe on the `next[p.pid]` pass, or switch to `Dictionary(_:uniquingKeysWith:)`.
4. **Window delegate after close.** Set `window.delegate = nil` in each `onClose` before dropping the controller. This guards against a late occlusion or move callback if the window outlives the controller during AppKit teardown.

## Agreement

Fix the P1: gate the detail live branch, the dashboard coverage line and the CPU widget title on `traceAvailable`. Then I agree this is ready for the local prototype build. Nothing else in scope is mandatory, and I'm not asking for new scope.