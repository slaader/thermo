# Thermo v0.2: design and performance review

## 1. The 417 MiB opened-panel footprint (highest priority)

About 339 MiB unmapped graphics is far too much for a 760×820 view. A 2× backing store is about 10 MiB, or about 30 MiB triple-buffered. Something is allocating GPU or IOSurface memory. Suspects, in order:

1. **Metal or IOAccelerator client creation.**
   - Check whether anything calls `MTLCreateSystemDefaultDevice()` or `MTLCopyAllDevices()`. Common reasons are getting the GPU name or core count, or opening an IOAccelerator user client.
   - On an 80-core part this alone can map hundreds of MiB attributed to your process.
   - Read `gpu-core-count`, model and `PerformanceStatistics` from the IORegistry only, with `IORegistryEntryCreateCFProperty`. Never open a Metal device or a user client.
   - Test: cold menu-only process plus one GPU sample, with no window. If footprint jumps, this is the cause.
2. **Per-draw image creation.**
   - Look for `NSImage` or `CGImage` created inside `draw(_:)`, such as gradients rasterised to images or `NSImage(size:)` with `lockFocus`.
   - `NSImage` caches representations, and IOSurface-backed caches show up as graphics memory.
3. **Layer configuration.**
   - Check for `wantsLayer` together with `canDrawSubviewsIntoLayer`, `layerContentsRedrawPolicy = .onSetNeedsDisplay` and large `layer.contentsScale` mismatches.
   - Also check `NSVisualEffectView` blur. Each blur adds offscreen passes.
4. **Close does not free memory.**
   - Verify that closing tears down the content view, or at least `orderOut` plus `contentView = nil` for a heavyweight panel.
   - Measure footprint after close returns to roughly the cold value. If it doesn't, you are retaining a view or layer tree.

**Measurement setup:**
- Use `footprint -v <pid>` and `vmmap --summary` to split IOSurface, IOAccelerator and CG image memory.
- Use `ioreg -l | grep -c IOSurface` deltas for the IOSurface count.
- Run your empty, buttons and custom-draw probes with the GPU sampler disabled, then enabled. Disable the sampler first: it is the cheapest way to bisect.

**Rendering approach.** Don't jump to a CPU bitmap canvas. That gives you a fixed about 10 MiB and full CPU redraws.
- Draw the static chrome once: frames, labels, grid.
- Make dynamic bars and cells plain `CALayer`s with `backgroundColor` only and no `contents`. These cost no backing store.
- Keep text in one or a few `draw(_:)` views.
- Wrap updates in `CATransaction.setDisableActions(true)`.

## 2. GUI CPU

At 4 Hz, 100 paths is cheap. Text is usually the cost.

- Cache `CTLine` or `NSAttributedString` per distinct string, keyed by (string, style). Static labels should never re-layout.
- Use `setNeedsDisplay(_ rect:)` for changed regions only, and skip the redraw when the formatted value is unchanged.
- Resolve process names and icons once per (pid, birth) and cache them. Never call `proc_pidinfo` or `NSRunningApplication` per tick.
- Reuse buffers inside the snapshot. Keep the published Snapshot to value-type arrays of top-K data, not dictionaries, to avoid ARC and COW churn.
- Run Time Profiler separately on GUI and helper. Your 14–16% is combined, so find out which side owns it before optimising.

## 3. Collector and helper (same results, cheaper)

**SMC.**
- Cache `getKeyInfo` (type and size) for all 304 keys at startup. Per tick, issue only `readBytes`. This roughly halves the user-client calls.
- Pre-build the `SMCParamStruct` per key and reuse it.

**Queue separation.**
- Run SMC (60–75 ms wall) on its own queue so a slow read never delays assembly of a ledger frame.
- Give each source a timestamp in the Snapshot and show staleness instead of blocking.

**Timer.**
- Use `DispatchSourceTimer` aligned to absolute 250 ms boundaries with small leeway, about 5 ms.
- Compute the next deadline from the epoch, not "now + 250", or the timer will drift.

**Helper parsing.**
- Parse the ktrace buffer zero-copy into preallocated arrays.
- Avoid Foundation in the hot loop.

**Helper robustness pitfalls:**
- Kernel trace buffer overflow must mark the affected frames *incomplete*, with a coverage value, never silently.
- The pipe needs backpressure. If the GUI stalls, a blocking `write` stalls the helper, which overflows ktrace. Use a nonblocking write, drop whole frames, and increment a drop counter carried in the next frame.
- Tie helper lifetime to the parent with a kqueue `NOTE_EXIT` on the parent pid, plus pipe EOF.
- On helper startup, detect and reset a stale trace session. Install cleanup on SIGTERM.
- Add a frame header with version, sequence number, start ns and duration ns. Sequence gaps are your ground truth for missing data.
- Validate the peer, and make the helper accept no commands beyond start and stop.

## 4. Rolling model: simplifications

- **Slot index instead of interval clipping.** Frames are already aligned to 250 ms, so index a ring of 40 slots by `seq % 40`.
  - Interval clipping is only needed if a frame can be short. Keep that code path, but it should be rare.
  - A missing sequence number is an explicit gap slot.
- **Exact integer arithmetic.**
  - Owner keys are a packed `UInt64` (pid, birth), with reserved keys for idle, system, IRQ and unknown.
  - Rolling sums use `Int64` nanoseconds. Add new, subtract evicted, and delete the entry when it reaches 0. This keeps the map bounded and the arithmetic exact.
  - Assert per-core sum == covered ns every frame in debug builds.
- **Denominator.**
  - Use wall-window length for "core occupied". Show gap and unknown as a hatched segment.
  - Don't rescale by coverage silently. Display "coverage 92%" when it is below 100.
  - At startup, the window is younger than 10 s. Show actual coverage rather than extrapolating.
- **Units.**
  - Process 10 s CPU should be shown as % of one core (up to 3600% on this machine), or also as % of machine.
  - Label the column explicitly, because users misread this constantly.
- **Sparklines.**
  - Keep 60×1 s history for *every* owner active in the last 60 s, evicting after 60 s idle. About 500 owners × 60 × `UInt32` is about 120 KB.
  - Restricting history to visible rows creates fake "missing" history whenever a process scrolls or sorts into view. That costs more complexity than it saves memory.
  - With exact ledgers, absent-and-covered means genuinely 0. Only sequence gaps are missing.
- **Selected PID across all cores.** Compute it at publish time from the rolling map, which is 36 lookups. Don't maintain a separate structure.

## 5. Process table (Procesy): stable ordering

- Identity is always (pid, birth), never row index. Selection, hover and click survive re-sorts and PID reuse.
- **Freeze and refresh rules:**
  - Freeze rank order while the pointer is inside the table or within about 1 s after a click.
  - Otherwise re-rank every 5 s.
  - Values still update at 4 Hz in place.
- **Hysteresis.** At re-rank, only move a row if its sort key differs from its neighbour's by more than about 2% relative. Ties break by birth, then pid.
- New processes are appended at the bottom until the next re-rank, so rows never jump in mid-read.
- Live-load sort is inherently jumpy. Apply the same 5 s rank cadence to it.

## 6. Topology

- Your count-matching plan is right. Also cross-validate the mapping empirically:
  - Spin one thread, which will migrate, and confirm that the ktrace CPU IDs and `host_processor_info` indices both attribute the load to the same logical-cpu-id set.
  - The tick counter order *may not* equal `logical-cpu-id`. Verify; don't assume.
- Store the cluster ID per core as well. On Ultra (two dies), a per-cluster subgroup is often more useful than per-type alone.

## 7. Status icon

- **The bug.** With `pixelsWide = 2×` and `rep.size = logical`, `NSGraphicsContext(bitmapImageRep:)` already scales logical points to pixels. Your extra `scaleBy(2)` doubles it, which explains the large cropped icons.
- **Better fix.** Use `NSImage(size: logical, flipped: false) { rect in … }`. It renders lazily at each screen's scale, including mixed 1× and 2× displays, with no manual reps.
- **Image size.**
  - Height ≤ `NSStatusBar.system.thickness - 4`, about 18 pt.
  - Use `imageScaling = .scaleProportionallyDown`.
  - Set a fixed `statusItem.length` to prevent menu-bar jitter.
- Cache the image per rendered value and only assign `button.image` when it changes.
- **Test.** Render at 1× and 2× and assert that the non-transparent pixel bounds fit within the expected rect.

## 8. Pinning and widgets

**Why pinning likely fails.** Level `.floating` alone doesn't fix it. The usual culprits are:
- `NSPanel.hidesOnDeactivate` defaults to **true**.
- Your own dismissal path (`windowDidResignKey`, a global click monitor, or `NSPopover.behavior = .transient`) closes the panel.

When pinned, disable *all* dismissal paths and set:
- `hidesOnDeactivate = false`
- `collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]`
- Note that `.canJoinAllSpaces` and `.moveToActiveSpace` are mutually exclusive.
- If the panel is an `NSPopover`, replace it with an `NSPanel` for pin mode.

**Widget panels.**
- Use `styleMask: [.nonactivatingPanel, .borderless]`, `isMovableByWindowBackground = true` and `becomesKeyOnlyIfNeeded = true`. Dragging then never activates the app.
- Desktop level: `CGWindowLevelForKey(.desktopIconWindow) + 1` with `[.canJoinAllSpaces, .stationary, .ignoresCycle]`.
- Desktop-level windows are hidden by "click wallpaper to reveal desktop" and by Stage Manager in some configurations. Test both, and document the behaviour.
- **Position persistence.**
  - `setFrameAutosaveName` is simplest and only saves on move or resize.
  - On restore, clamp to the `visibleFrame` of any current screen. A disconnected display otherwise leaves the widget off-screen and unrecoverable.
  - Add a "Reset widget positions" menu item.

**Updates.**
- One main-thread latest-value coalescer, as you planned.
- Widgets read only their slice of the Snapshot.
- Hidden widgets get no updates, and closed widgets are deallocated.

## 9. Measurement additions

- Record `phys_footprint` from `TASK_VM_INFO` at 1 Hz to a CSV during your 3-minute runs. Also record the IOSurface count.
- Pass criteria:
  - The open → close sequence returns to within about 5 MiB of cold.
  - With 4 widgets open, memory grows by less than 1 MiB over 3 minutes, showing nothing accumulates.
- Track frame-arrival jitter p95/max, helper drop counter, ktrace overflow count and SMC wall p95 separately.

## What to bring next round

- `footprint -v` output for the empty, buttons and custom probes, with the GPU sampler off and on.
- The Time Profiler split between GUI and helper.
- The dismissal code path that is still active when pinned.