**Review: actionable findings only**

1. **Legacy fallback can reproduce the original mismatch.** `sourceID ?? machine?.id` means a widget with a stale hidden `machine` (for example Studio) and a nil `sourceID` renders Studio, while the visible summary shows only `sourceID`, which is empty or default. That is the same "picker says X, timeline shows Y" class of bug. It also means clearing `sourceID` to get back to the local default silently restores the legacy host. These are new widget kinds, so there are probably no real legacy configurations to migrate. Drop the `machine`/`machines` fallback, or apply it only when `sourceID` has never been set, which you can't detect, so dropping it is the safer choice.

2. **Fleet: empty array blocks the legacy fallback, and resolution can duplicate rows.**
   - `c.sourceIDs ?? c.machines?.map(\.id)`: if `sourceIDs == []`, `??` never falls through, so the result is "all". This is moot if you drop the legacy fallback per #1.
   - `hostEntry($0)` runs each id through `resolvedHostID`. If a configured peer was removed, the fallback probably resolves to the local host, so you get duplicate local rows. The Divider check `row.host.id != …last?.host.id` then misfires. For Fleet, use the id directly and skip the local fallback. Also dedupe on the *resolved* id.
   - Dedupe happens after `prefix(16)`, so duplicates in the input reduce the row count. Use `filter` then `prefix`.

3. **Per-row file I/O in Fleet.** Each `hostEntry` call reads `hosts.json`, `local-host.json`, and `language.json`, plus a second `hosts()` read for the name. With 16 rows that is about 64 bounded reads per timeline. Read `hosts`, `localID`, and `language` once and pass them in. This is minor but cheap to fix.

4. **Palette index crash.** `widgetProcessPalette[row.color]` traps if `color >= 8` or is negative, and the data comes from a remote peer. Unless `validate()` enforces the range, use `widgetProcessPalette[abs(row.color) % widgetProcessPalette.count]`.

5. **Diagnostics flag is likely unreachable.** `UserDefaults.standard` in the extension reads the extension's own domain, not the app's. If you toggle it from the app, read it from the app-group suite instead. If you set it with `defaults write <ext-bundle-id>`, it's fine.

6. **Unthrottled reloads on first snapshot.** `firstSnapshot` calls `Self.reload()`, which reloads all 5 kinds with no throttle. With several peers connecting, or after `setPeers` deletes and recreates files, this burns WidgetKit's reload budget. `setPeers` also reloads unconditionally. Route both through a single throttle, for example coalescing to one reload per 60 seconds.

7. **Removed peers leave state behind.** `setPeers` doesn't clear `last`, `readyPower`, or `readyTop` for removed ids. The impact is small: a re-added peer is gated by the stale `last` for up to 25 seconds. Clear these entries for removed ids anyway, for hygiene.

**No issues found** in the timeline and expiry math, the stale-entry date, the 25-second snapshot gate, the `PowerHistory` offset logic, the process window rendering, or kind independence.