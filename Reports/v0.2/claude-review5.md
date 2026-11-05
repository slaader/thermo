# Thermo final review (source and reported evidence only)

I reviewed only the pasted `Views.swift`, `main.swift` and `Telemetry.swift` and your measurements. I did not build, run, sample or test anything. Everything about runtime below is your reported evidence, not my verification.

## Verdict: **Ready** as a local prototype, conditional on the gates you already listed as pending

I found no P0/P1 correctness, performance or lifecycle defect in this source. The changes since review4 match what you described:
- `updateLayer` wraps the full render in the draw-CPU measurement.
- Both queues are `.userInitiated`.
- The sRGB bitmap and `window.colorSpace` are set.
- Backing and appearance changes invalidate the view.
- The layer is opaque with `.onSetNeedsDisplay`.

**Correction to review4 accepted.** `dashboardVisible` only gates the fallback `thermo_read_processes` branch in `sample()`. Hardware, CPU counters, rolling render and trace ingest keep running at 4 Hz with all windows closed. There is no hidden sampling pause.

## Remaining items worth acting on (all minor, none blocking)

1. **System font obtained by name round-trip** (`Views.swift`, `TextLayout.init`). `CTFontCreateWithName(face.fontName…)` is not a supported way to get the system UI font. On some macOS versions, dot-prefixed system names lose their weight or fall back to Times, and Console logs a "CoreText note". Your screenshots suggest it renders correctly on the test OS. The fix is one line and costs nothing: `let font = face as CTFont`, since NSFont and CTFont are toll-free bridged.

2. **Menu-only run: also check timer cadence, not just CPU.** With every panel closed, the app is an accessory app with only status items, so App Nap or timer coalescing becomes possible. I can't tell from source whether status-item windows keep the app counted as "visible". In the pending menu-only test, also confirm `missed == 0`, `cadence_p95_ms ≈ 250` and `hardware_missed == 0`. If cadence degrades, hold `ProcessInfo.processInfo.beginActivity(options: .userInitiatedAllowingIdleSystemSleep, reason:)` for the app's lifetime. If cadence passes, no change is needed.

3. **Widget drag could not be verified by automation.** The code path (`performDrag` in `mouseDown` for non-dashboard kinds) looks correct, and process selection in widgets shows that `mouseDown` arrives. As cheap hardening against a first click being swallowed while the app is inactive, override `acceptsFirstMouse(for:) -> true` on `MonitorCanvas`. A manual physical drag of each widget is still the real gate. Report it as untested until someone does it.

## Gates still open (from your list, not new scope)

- Build11 steady 90 s result.
- Separate menu-only CPU test, plus the cadence check from item 2.
- Final-build lifecycle test: 50 trace toggles, simulated sleep/wake, 8 s rollover.
- Packaging and signature.
- Real 1x/2x display moves and OS appearance changes. These are covered by source and pixel tests only; report them as such.

## Optional polish (not defects)

- **Per-frame copy-on-write copy.** `raster.makeImage()` hands its buffer to Core Animation, so the next render copies it. For main at 2x that is about 13.6 MB per frame, roughly 54 MB/s, plus a texture upload. That's acceptable at 4 Hz. Double-buffered contexts or IOSurface-backed contents would remove it if the build11 GUI CPU number needs to drop.
- **Widget windows are non-opaque but their content is fully opaque.** `isOpaque=false` / `.clear` on widget windows adds blending with no visual effect, because the canvas fills its whole bounds. Set the window opaque, or drop the background fill if rounded transparent corners were intended.
- **No escalation for a hung helper.** `stopTrace` only closes stdin. If the root helper ever ignores EOF, `trace` stays non-nil and `startTrace` never restarts. A timed `terminate()` fallback would close that gap. Lifecycle tests have not shown this happening.
- **Scroll clamp mismatch.** `scrollWheel` clamps to `rows.count-8`, but the dashboard shows 9 rows. This leaves a one-notch dead zone when scrolling back up.
- **Hatch overflow edge case.** In `coreBar`, the hatch rect height `min(h, y-graph.minY)` can go negative if segments plus unknown exceed 100%. Clamp it to 0.
- **Label cache key.** The key uses `color.hash`, and a hash collision would reuse the wrong text color. Keying on color components is safer.
- **Device RGB colors.** Theme and palette colors are `deviceRed:`, drawn into an sRGB context. Use `NSColor(srgbRed:…)` for an exact match. The per-color conversion cost is negligible.
- **Stale control references.** `segmented` and `freeze` keep pointing at the old controls after the main window closes. This is harmless.

## Reporting notes

- **Hardware gate.** Report the Build10 utility-QoS hardware miss as a failed gate fixed in build11. Note that the build11 confirmation was a 35 s stress run, not 10 minutes.
- **CPU comparison.** Keep the CPU claim scoped: "lower total footprint than v1". Do not claim "always lower CPU than v1", because the extra four widgets cost CPU.