# Candidate 88 review: ThermoAppIcon rename

**Verdict:** I don't see an actionable blocker in what you've described. It is reasonable to ship 88 to the two authorized Macs as a cache-identity test. Do not present it as a fix.

## Items worth confirming (no blockers found)

1. **Which `ThermoAppIcon.icns` ends up in the bundle.** With a `.icon` source, actool can emit its own `<AppIconName>.icns` into Resources. Your script copies the original `AppIcon.icns` to the same name.
   - Confirm the copy runs before signing. Deep strict verification passing suggests it does.
   - Confirm which file actually wins, using the hash of the shipped file compared with the original.
   - Confirm there's no silent duplicate-output warning in the build log.
   - If actool's generated file is the one shipped, it's still valid, but it's a different artifact than you think you're testing.

2. **Assets.car renditions.** Check `assetutil --info` for ThermoAppIcon:
   - Are the light, dark and tinted appearances present where the old car had them?
   - Do the rendition sizes match the old primary?

   A rename that silently drops appearance variants would confound the gallery result.

3. **Fallback chain is consistent.** Info.plist has `CFBundleIconName` set to `ThermoAppIcon`, which exists in the car. `CFBundleIconFile` is also `ThermoAppIcon`, which resolves to `.icns`. There are no `CFBundleIcons` or `CFBundlePrimaryIcon` dicts that still reference `AppIcon`. Grep both the app and extension Info.plists to confirm.

4. **Stale LaunchServices records.** This is the more likely confounder than the asset itself. If older Thermo bundles are still registered (DerivedData copies, older installs), the gallery may resolve through a different bundle record. Before testing, run:
   ```sh
   lsregister -dump | grep -B2 -A8 <bundleID>
   ```
   Note every registered path and version. After install, make sure only the installed 88 path is current. Re-registering that single path with `lsregister -f` is a targeted step, not a cache wipe.

5. **`git mv`.** This working directory reports as not a git repo. Make sure the rename was committed in the actual source repo, so the 88 build is reproducible.

## What is proven vs. pending

| Proven | Not proven |
|---|---|
| Compiled asset identity changed: CAR hash changed, old primary is gone, the new name resolves, both fallbacks are valid | Gallery renders colored |
| Source art is valid at 16/32/64 and larger | Why 87 rendered white (the OS root cause remains open) |
| Signature, entitlements and bundle ID unchanged; trace and agent are byte-identical | Whether the "Returning stale placeholder" log is causal or just correlated |

Also record that the root-owned `iconservicesd` (395) was not restarted. A TERM that returned 0 with an unchanged PID is not a restart, so any result is under the existing store state.

## Shipping and checks

Ship 88 to the two authorized Macs. On each one:

1. **Before install:** record the `lsregister` entries for the bundle and the current PIDs of 9186, 395 and 652.
2. **Install 88:** launch once, then open the gallery cold.
3. **Gallery result:**
   - Colored on both Macs means the stale cache was keyed on the old icon identity. This is supporting evidence, not proof.
   - Still white means the asset name isn't the cache key, so look at LaunchServices or the gallery's own snapshot cache next.
   - Capture the log around gallery open either way: is there a stale placeholder, and does a request for ThermoAppIcon appear?
4. **Short TLS 4Hz check:** confirm the cadence holds and there are no errors. Since nothing at runtime changed, any deviation points to the environment, not the build.

No cache wipes, no KILL to the store, no signing, bundle ID or SIP/TCC changes are needed for any of this.
