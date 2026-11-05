# Thermo build2: second review (8 findings)

The binary protocol, typed `OwnerKey`, aligned grid and sleep/EOF release look correct. These are the remaining concrete problems, ordered by risk. None of them changes 4 Hz sampling or 10 s bin semantics.

---

### 1. P1: Late trace frames are merged into already-compacted bins, breaking "top-12 + Ostatní"

**Where:** `Telemetry.swift:243-260` compacts every bin with `id < currentID` on the first sample after a 10 s boundary. But `readTrace` accepts frames up to 1 s late (`Telemetry.swift:177-178`), and the helper collects every 100 ms. So the 9.75–10.0 s frame usually arrives after its bin was compacted.

**Effect:** `addTrace` (`Telemetry.swift:207-208`) then adds rows for apps that were already folded into "Ostatní aplikace". That app appears as a separate row with only its 250 ms share, while the rest of its time stays in "other". Sums stay exact, but the per-app split in history is wrong and the 12-app cap is exceeded.

**Fix (minimal, keeps sums exact):** in `addTrace`, if `b.compacted` and an `application` key is not already in `b.attribution[core]`, add `share.time_ns` to the `OwnerKey(pid:-2,task:0,kind:"other")` row instead of inserting a new row.

**Optional:** also delay compaction until `lastTraceEnd >= (id+1)*10s || !acceptingTrace || now >= (id+1)*10s + 1.25s`.

**Test:** replay a frame sequence whose last frame of bin N is ingested after `sample()` crosses into N+1. Assert that every closed bin has ≤12 application rows per core and that per-core sums equal `traceDuration`.

---

### 2. P1: Restart/backoff can loop rapidly, and freshness is measured at queue time

Four related defects:

- **Backoff reset uses a cumulative counter.** `Telemetry.swift:181` resets `restartDelay` whenever the cumulative `snapshot.traceFrames % 240 == 0`. A session that produces a single frame can cross a multiple of 240 and reset the backoff.
  - Fix: add `sessionFrames`, zero it in `startTrace`, and reset the delay only when `sessionFrames == 240` (60 s healthy).
- **GUI-side rejections restart without backoff.** For rejections at `:167`, `:174`, `:179` and `:202`, the helper is healthy and exits 0 on EOF. Line `:140` then restarts after 0.2 s with no backoff, so a systematic GUI-side rejection becomes a sudo respawn loop at roughly 5 Hz.
  - Fix: set `stoppedOnError = true` on those paths and use backoff when `status != 0 || stoppedOnError`.
- **The stale check measures collector-queue latency, not helper lateness.** `received` (`:176`) is taken after waiting on a `.utility` serial queue (`:28`) that also blocks 60–75 ms per tick in SMC reads. Under 36-core load, starvation can exceed 1 s and trigger false "stale" stops exactly when attribution matters most.
  - Fix: capture `thermo_now_ns()` inside the readability handler (`:120`), pass it into `readTrace`, and keep the same 1 s threshold.
- **Hourly respawn may permanently disable tracing.** `--seconds 3600` (`:116`) forces a `sudo -n` respawn every hour. If authorization relies on a sudo timestamp rather than a NOPASSWD rule, the respawn fails with "password", and `:134-137` permanently disables tracing.
  - Fix: verify this in the pending 2 h test. Also log `sudo -n -l <helper>` at launch so diagnostics show which mode applies.

**Tests:**
- A fake helper that emits one stale frame per session: assert restart delays of 1, 2, 4… s.
- Run `thermo-load` on all 36 cores for 10 minutes: assert `trace_errors == 0` and cadence p95 still ~250 ms.

---

### 3. P1 (perf): SMC reads keys that can never contribute, and reads secondary groups at 4 Hz

**Unsupported key types:** `sensors.c:53` registers every Tp/Tg/Tm key regardless of type. `read_key` (`:30-34`) performs the IOKit call and then returns NaN for any type other than `flt`, `sp78`, `fpe2` or `ui32`.
- Fix: in `thermo_sensors_create`, register a key only if its `info.type`/`info.size` matches a decoded format. This is exactly equivalent; such keys can never produce a value.

**Secondary groups:** groups 2–5 (Tm 84 keys, 2 SSD keys, 2 fan keys; about 29% of 304) are not covered by the 4 Hz requirement.
- Fix: read them every 4th tick (1 Hz) and hold the value, keeping Tp/Tg at 4 Hz.
- Label the footer as "RAM/SSD/ventilátory 1 Hz". Do not silently present 1 Hz values as 4 Hz.

**Test:** per tick, read the full and the pruned key set back-to-back for 10 minutes. Assert bit-identical `cpu_temp`/`gpu_temp`, and report the new `smc_thread_cpu_ms` and wall time.

---

### 4. P2 (perf + bug): Status items are re-rasterized every tick, against the wrong appearance

**Wasted work:** `main.swift:244` allocates three `NSBitmapImageRep`s and reassigns `button.image` at 4 Hz even when the pixels are identical. The temperature item only changes when the integer °C or the history changes; the ring changes only at about 1° of arc.
- Fix: compute a render key per graph and skip the rasterization and assignment when it is unchanged. Suggested keys:
  - temperature: rounded temperature plus quantized history bar heights
  - ring: `Int(cpu*1.8)` and `Int(gpu*1.8)`
  - cores: per-core bar heights rounded to 0.5 pt
- Data collection stays at 4 Hz; only identical repaints are dropped.

**Appearance bug:** `.labelColor` (`main.swift:42`, `:50`, `:55`) resolves against the app's appearance, not the menu bar's.
- Fix: wrap `draw(bounds)` in `button.effectiveAppearance.performAsCurrentDrawingAppearance { … }` and include the appearance name in the render key.

**Test:** count skipped vs. rendered images per 60 s and compare `draw_cpu_ms`. Also watch `footprint` graphics categories for 2 h, since this churn is a candidate for the 339 MiB, though that is not yet measured.

---

### 5. P2 (perf): Full dashboard redraw allocates text attributes on every call

`text()` (`main.swift:8-11`) creates an `NSMutableParagraphStyle`, an `NSFont` and an attribute dictionary on every call: about 60+ calls per draw at 4 Hz. `update()` (`:101`) also invalidates the whole 760×820 view.

**Fix:**
- Cache attribute dictionaries keyed by `(size, weight, color)`.
- Invalidate only the regions that actually change: header values (y 96–286), the core grid (298–438), the detail card (450–738) and the footer.

**Test:** compare `draw_cpu_ms` in the diagnostics, using the same workload before and after.

---

### 6. P2: The readability handlers can spin at EOF

At EOF, `availableData` returns empty data and the handler fires repeatedly until the termination handler (`Telemetry.swift:129-130`) clears it. Each firing also enqueues a no-op `readTrace` (`:119-126`).

**Fix:** in both handlers, `if data.isEmpty { handle.readabilityHandler = nil; return }`.

**Test:** toggle tracing off and on 50 times. Assert no CPU spike between stop and termination, and that the queue depth stays bounded.

---

### 7. P2: History bars are not clickable when a core is selected

`chart()` resets `historyRects = []` (`main.swift:105`) and is called twice (`:129` temperature, `:164` core). Only the last chart's rects survive, so clicking the temperature history does nothing while a core is selected.

**Fix:** move the reset to the start of `draw` (next to `coreRects = []` at `:141`) and append in `chart()`.

**Test:** in CUA, select a core, click a temperature bar, and assert `selectedBin` is set.

---

### 8. P2 (semantics): Sensor readings are timestamped before they are read

`now` is taken at `Telemetry.swift:216`. The SMC/GPU read then takes 60–75 ms of wall time (`:224`), and `pieces(previousTime, now)` (`:231-237`) assigns that later reading to the interval that precedes it. For the interval that crosses a 10 s boundary, bin N's `tempMax` can include a reading taken up to about 75 ms into bin N+1.

**Fix:**
- Record `sensorTime` (the midpoint of the read).
- Assign `tempMax` to the bin `sensorTime / 10s`.
- Keep the duration-weighted averages as they are, or document their sample-and-hold semantics explicitly.

**Test:** stub sensor reads so they straddle a boundary with a spike value, and assert the spike lands only in the bin containing its timestamp.

---

### Not flagged

I'm not claiming any improvement in CPU or footprint from these changes; each fix comes with its own measurement. I also left out the `0x0105` interrupt event volume in the helper. It is probably its dominant cost, but reducing it would change the interrupt attribution semantics.