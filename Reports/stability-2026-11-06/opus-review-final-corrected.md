## Review: build 82

**Exec-name invalidation is safe, with two caveats.**

- **Probe and sentinel are correct.** The probe uses the same hash, linear-probe sequence and bound as `resolve`. Nothing is removed, so there is no tombstone hole. `frame=SIZE_MAX` can never equal `frames`, so the next `resolve` must miss. Exec kills sibling threads, the TID survives, and PID/birth are preserved, so key stability is correct.
- **Ordering dependency.** You rely on libktrace updating its execname map before your next sched event is processed. That held on build 81. Add a debug-only assert: if a re-resolve right after an invalidation returns the same name, count it.
- **Stale `c->running` until the next switch.** The exec'ing thread keeps its old name for the rest of its quantum. RollingStore merges by key and renames, so this is cosmetic. Leave it.

**Additional paths: none needed.**

- `pthread_setname_np` and `setprogname` don't change `p_comm`.
- Forks get fresh TIDs, and 64-bit TIDs aren't reused.
- The 45k reset is a backstop.
- No periodic syscalls were added. Good.

**Other observations:**

- The exec handler bypasses the `cpuid`/ABI guard. That's acceptable, since it only reads `threadid`. A one-line comment would help.
- In `ingest`, the rename path recomputes color every time the name differs. With the `thermo-trace` special case, a renamed process can flip to yellow. That's intentional, but worth noting.
- 4 Hz, the 50 ms drain, `coproc=false` and fail-on-drop/discontinuity are all preserved. No freshness weakening found.
- Don't claim soak until generation is stable and the end counters are 0, as you said.

**Icons: targeted fix, no private API.**

1. On first launch per `CFBundleVersion`, call `LSRegisterURL(Bundle.main.bundleURL as CFURL, true)` once and store the version in `UserDefaults`. This is public and per-user.
2. Then request `NSWorkspace.shared.icon(forFile: Bundle.main.bundlePath)`, which warms the cache for this bundle only.
3. **Likely cause of the white placeholder: duplicate registrations.** Run `lsregister -dump | grep -B2 -A8 <bundle-id>`. Stale copies in build or DerivedData paths often win the icon lookup. Unregister those specific paths with `lsregister -u <path>`. That is targeted, not a global reset.
4. Verify that `Assets.car` contains the compiled `.icon` (`assetutil --info`) and that `CFBundleIconName` matches. Tahoe shows a placeholder when `actool` output is missing even if the `.icon` source is valid.
5. Keep the native `imageForSize` path for in-app rendering. Don't depend on IconServices from the CLI.

**Widgets:** Editor chrome is OS-owned. Only the configuration display strings you already verified are yours to control. Nothing further is actionable there.