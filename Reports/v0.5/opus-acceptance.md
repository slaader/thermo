**No blocking issue.**

Checked against the stated fixes:

- **Selection:** `sourceID` is the only input to `resolvedHostID`. The legacy entity parameters are never read, and `nil` is the only path to the local Mac. This matches your confirmed configuration and timeline diagnostics.
- **Fleet:** One `WidgetHostContext` is shared across rows, and dedup runs before `prefix(16)`. Configured IDs pass through without local fallback. Rows are keyed by `\.offset`, and since IDs are deduped, the `Divider` comparison is sound.
- **Process color:** The palette index is guarded by the validated `0..<8` range, and nothing calls `abs` on it.
- **Reloads:**
  - On the first `requestReload` in `init`, `delay` is `max(0, -inf) = 0`, so it reloads immediately and leaves no pending work item. After that, all calls stay on `queue`.
  - Gain cooldown is 300 s per kind.
  - `setPeers` clears `last`, `readyPower` and `readyTop`, so a re-added peer correctly counts as `firstSnapshot` again.
- **Expiry:** A missing sample counts as expired, and so does a future timestamp (more than 5 s ahead). The stale entry is never dated in the past.
- **Power history:** Bar heights are bounded by the total and its maximum, and the 30-bin offset is safe because history is validated to at most 30 entries.

One non-blocking note: the diagnostics filename includes the raw `sourceID`. It is UUID-shaped from the options provider, and diagnostics only run when the flag is set, so this does not block acceptance.