## Thermo review (Opus 5.5)

### Trace / Wire

**1. `main.c` `ktrace_set_completion_handler`: binary and JSON exit codes disagree (Low).** The binary path fails on `discontinuities`. The JSON path does not. Pick one policy, otherwise JSON soaks report success where binary would not.

**2. `main.c` `account()` overflow path (Low, fail-closed).** On overflow, `entries[MAX_ENTRIES-1]` is relabeled "Unattributed overflow". Any time the real owner already accumulated in that slot gets reported as overflow, and an `app_entry`/`irq_entry` cached at 255 keeps matching the old owner, which is now gone. Because flag 8 rejects the frame in `Wire.decode`, the visible output is never wrong. Still, reserve slot 255 by capping real entries at 254 so diagnostics stay truthful.

**3. `main.c` `binary_frame()`: three private getters run every frame (Info).** This is cheap, but it means a private call happens inside the publication path at 4 Hz. Caching the values once after `ktrace_start` would remove that dependency. The V4 metrics already show the values are 50/false.

No other blocking issues. The 250 ms sums, the strict `totals==250_000_000` check, the freshness window, and the version/size table (48+96=144) are all consistent.

### Coprocessor tracing semantics
I know of no documented contract, so this is not proven either way. Host scheduler events (`0x0140xxxx`) and host interrupt events (`0x0105xxxx`) come from the AP kernel and should not depend on coprocessor streams. The way to show that is an A/B over identical workloads comparing the event rates per debugid class and the interrupt share per core. Equal rates support "no semantic loss". A drop would disprove it.

### 50 ms vs 250 ms
Build 77 changed two variables relative to the failing baseline, so the improvement cannot yet be attributed to disabling coprocessor tracing. Run the isolated **250 ms + coproc=false** soak.
- If it matches build 77 (zero errors and similar publication max), return to 250. That means fewer wakeups and no stated benefit for 50.
- Keep 50 only if 250/false measurably regresses.

### Cost reporting
"~10% app CPU" understates the cost. State that the trace helper uses about 47% of one core at roughly 800k events/s under that workload.

### Widget picker (`WidgetHostPicker`, `WidgetCache.persistHosts`)
- **Low:** `resolve` returns any well-formed UUID, including ones never in the registry. This is acceptable for legacy configs. If you want it to fail closed, require membership in `choices` or the known hosts.
- **Low:** if the persistent file is missing but the projection exists, the code rebuilds from the 0600 projection, which the widget can only read. That is fine, but log it as a recovery event.
- Migration, collision handling (case-insensitive uniqueness, " (n)" suffixes, retired labels kept), the cap, and the serial queue look correct. I see no deletion race: removed hosts keep their labels and only their data files are deleted.

### Icon packaging checks (not a claim that the icon is fixed)
- `CFBundleIconName` must exactly match the `.icon` asset name in both app and widget. Confirm with `assetutil --info Assets.car` that the icon stack and its renditions are present.
- Make sure no stale `CFBundleIconFile`/`.icns` overrides the asset after the switch, or keep both deliberately.
- Codesign after the asset compile. Run `codesign --verify --deep --strict`.
- Re-register with `lsregister -f` on the installed path, and make sure only one copy of the bundle ID is registered. Duplicate registrations from DerivedData are a common cause of a stale or blank gallery icon.
- The gallery result still needs your visual confirmation.