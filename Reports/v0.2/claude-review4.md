# Thermo review: raster layer path (Views.swift / main.swift)

## Verdict

**No P0 or P1 findings.** I agree Thermo is ready as a local prototype, provided your runtime tests pass (the longer soak and the checks listed below). This verdict comes from reading the source only. I ran nothing.

## What I checked and found sound

- **Raster lifecycle.** There is one persistent `CGContext` per canvas (`Views.swift`, `renderedImage()`). It is recreated only when size or scale changes. Closing a window drops the controller, `contentView=nil` detaches the canvas, and no strong cycles remain:
  - `onCore`, `onClose` and `onPin` capture weakly.
  - Button targets are weak.
  - `NSTrackingArea` does not retain its owner.
  
  So the canvas and its bitmap are freed on close. The `segmented`/`freeze` references outliving the main window only touch orphaned controls, which is harmless.
- **Full overwrite each frame.** `render()` begins with an opaque `bounds.fill()` in every `Kind`. Stale pixels cannot survive, and the persistent context does not need clearing.
- **Graphics state hygiene.** Each frame is wrapped in save/restore. `textMatrix` is not part of the gstate, but `label()` sets `textMatrix` and `textPosition` on every call, so nothing leaks between frames.
- **Coordinates.** The flipped CTM (`translate(0,H)` then `scale(s,-s)`) matches `isFlipped=true`. The hit rects collected in `render()` are in the same view coordinates that `mouseDown` and `scrollWheel` use.
- **Invalidation.**
  - `update()` only invalidates canvases that are visible and not occluded.
  - `updateVisibility()` pauses telemetry when nothing is visible.
  - When a canvas becomes visible again, its frame is at most about 250 ms stale.
- **Native controls.** Buttons, segmented control and pop-up are subviews, so they get their own sublayers. Setting `layer.contents` on the canvas layer does not affect them.
- **Animations.** Disabling actions in `CATransaction` is redundant, because NSView already suppresses implicit actions on its backing layer. It is harmless.
- **Focus delta.** `show(activate:)` with `makeKeyAndOrderFront` correctly makes an explicitly opened widget key, despite `becomesKeyOnlyIfNeeded`. The guard in `applicationShouldHandleReopen` behaves as you described.
- **Data exactness.** The data path is unchanged by this delta. I found no regression in rows, sorting, coverage or history rendering.

## Copy-on-write and memory accounting (informational, not a defect)

`makeImage()` on a `data:nil` bitmap context produces a COW-shared image. The layer keeps the previous image alive, so the first write in each frame (the background fill) triggers a full buffer copy, and then the copy is overwritten anyway.

| Canvas | Size @2x | Per frame | At 4 Hz |
|---|---|---|---|
| Dashboard | 1960×1732×4 | about 13.6 MB allocated + memcpy | about 54 MB/s |
| Core detail | — | about 4.6 MB | — |
| Widgets | — | about 1.4–2.3 MB each | — |

In steady state, expect roughly 2–3 copies per visible canvas: the context buffer, the image retained by the layer, and Core Animation's commit-side copy. That is about 25 MB × 2–3 across all canvases, which fits your measured ~120 MB. Large allocations are VM-backed, so this churn should not cause fragmentation growth. The soak test is the real confirmation.

Avoiding the copy would need hand-managed buffers or an IOSurface. That is not worth the tearing and lifetime risk for a prototype.

## Recommended, non-mandatory (P2)

1. **Use the native pixel format and mark the layer opaque.** In `renderedImage()`, use `CGImageAlphaInfo.premultipliedFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue` (BGRA) instead of `premultipliedLast` (RGBA). This likely removes a format conversion at CA commit. Because every pixel is painted opaque, you can also set `layer?.isOpaque = true` (or use `noneSkipFirst`) so the compositor skips blending. This is still valid in non-opaque widget windows, since the canvas fills its whole bounds.
2. **Invalidate immediately on environment changes.** Add the following to `MonitorCanvas`:
   ```swift
   override func viewDidChangeBackingProperties(){super.viewDidChangeBackingProperties();needsDisplay=true}
   override func viewDidChangeEffectiveAppearance(){super.viewDidChangeEffectiveAppearance();needsDisplay=true}
   ```
   Today, moving between 1x and 2x displays (which also mismatches `contentsScale`) or toggling dark mode shows blurry or old-theme content until the next snapshot. That lasts at most about 250 ms, so this is cosmetic.
3. **`lastCPUms` under-reports.** It is measured only inside `render()`. That includes the COW copy, but excludes `makeImage()` and the `layer.contents` commit/upload. If you quote the self-reported draw-CPU figure, measure around the whole `updateLayer()` body instead.
4. **Make the redraw policy explicit.** Set `layerContentsRedrawPolicy = .onSetNeedsDisplay` in `init`. Windows are not resizable, so this is documentation more than a behaviour change.
5. **Optional memory trim.** Set `raster=nil` when a window becomes occluded or miniaturized. This saves about 14 MB per hidden dashboard. Only do it if the soak test shows this matters.
6. **Smoke test fidelity.** `smokeTest()` calls `renderedImage()`, which re-renders, instead of capturing `canvas.layer?.contents as! CGImage`. So it verifies the renderer, not what is actually displayed. Layer-level orientation or scale problems would not appear in it. Your CUA/window-screenshot pass covers this.
7. **Minor.** `updateControls()` invalidates occluded panels too, which is negligible. `NSApp.activate(ignoringOtherApps:)` is deprecated on macOS 14 and later. Both are out of scope.

## Runtime checks I'd treat as the gate

- **Soak:** 10 minutes or more with all 5 panels. Footprint should stay flat around 120–125 MB, with no upward drift.
- **Close/reopen cycle:** close and reopen the main window and core detail about 20 times. Footprint should return to baseline.
- **Window screenshot, not the smoke PNG:**
  - Content is upright and sharp.
  - Buttons sit over the correct regions.
  - Clicks hit the intended cores, rows and headers.
- **Display move:** move a window between 1x and 2x displays and toggle dark/light mode. Expect correct output within one frame (immediately if P2 #2 is applied).
- **Occlusion:** occlude all windows. Telemetry and rendering should pause, and CPU should drop accordingly.