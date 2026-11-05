# Thermo widget metric fix: review

**Verdict:** The resolution logic is sound and the evidence (`display=CPU`, `legacy=overview`, rendered `cpu`) confirms the fix works for new and re-edited widgets. Remaining risk is migration.

## P0
- **`MetricOptions.defaultResult()` returns `"Přehled"`, which can override legacy configs.** When macOS materializes the new `display` parameter on an existing widget (legacy `metric=.cpu`), it may fill in the default. `resolve` then sees `"Přehled"` and never reaches the legacy fallback, so old CPU/GPU widgets silently become Overview. Fix: remove `defaultResult` (or return `nil`) so `display == nil` falls through to `legacy`. Also drop `default:.overview` from the legacy `@Parameter` if possible, though that matters less.

## P1
- **The stored value is a localized display string.** Use `IntentItem("cpu", title: "CPU jádra")` with an `IntentItemCollection`, matching what you already do in `HostOptions`. That keeps stable IDs (`overview/cpu/gpu/temperature`) and lets titles follow `language.json` later. Keep the Czech and English string cases in `resolve` for configs already saved with the current build.
- **Diagnostics flag:** `UserDefaults.standard` in the extension is the extension's own domain, not the app's. Confirm you can actually toggle it (e.g. via `defaults write <widget-bundle-id>`) or use the app group suite.

## P2
- **The stale entry can be unreachable.** `policy: .after(+1800s)` reloads before the stale entry at `updatedAt+2400` fires. That's harmless, but the expired badge then depends only on the age check in `entry()`. This is intentional, so just document it.
- `scale: metric == .temperature ? 100 : 100` is dead code.
- The English metric-title ternary is duplicated twice in `WidgetView`. Extract it to `Metric.title(language:)`.
- `language.json` is read on every entry. That's cheap and bounded, so it's fine.

## Draft widgets (not implemented)
- **Top process every 30 s isn't achievable.** The WidgetKit budget is roughly 40–70 reloads per day. Show a "last snapshot" rolling summary instead.
- **All-Macs temperature:** read samples in a single pass and cap the host count (the 15-peer limit).
- Use a separate `kind` for each new widget so these configs never touch `ThermoMonitor` migration.