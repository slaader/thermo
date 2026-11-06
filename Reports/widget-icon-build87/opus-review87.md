**Verdict: no actionable blocker. Technically acceptable as packaging. The gallery is not visually confirmed.**

**Technical acceptance (met, per your evidence)**
- Removing icon keys and assets from the appex is the correct direction. Your LS record moved from a self-claimed empty icon to `iconDictionary{}` with `_is_canProvideIconResources=0`, and IconServices now resolves through the parent stack. That is the expected mechanism for the widget icon to inherit from the app.
- The scope is tight. There are no runtime, entitlement or AppIntents changes, the root helpers are hash-identical, deep-strict signing passed, and the version bump to 87 on both targets invalidates the widget descriptor cache keyed on version.

**Narrow checks worth adding (cheap, packaging-only)**
1. **Check the built appex Info.plist, not the source.** Run `plutil -p` on the built appex Info.plist and assert there is no `CFBundleIcons`, `CFBundleIcons~ipad`, `CFBundlePrimaryIcon`, `CFBundleIconFile` or `CFBundleIconName`. actool's partial Info.plist can re-inject `CFBundleIcons` even when the source keys are removed.
2. **Pin the extension's AppIcon setting to empty.** Confirm the extension target has `ASSETCATALOG_COMPILER_APPICON_NAME` unset or empty after the move. Also confirm `ASSETCATALOG_COMPILER_INCLUDE_ALL_APPICON_ASSETS` is not YES. A project- or xcconfig-level default could otherwise re-apply.
3. **Check for stale registrations.** Run `lsregister -dump | grep` for the app's bundle ID and the extension's bundle ID. Make sure no 86 copies remain registered, such as in DerivedData, the build dir, or mounted DMGs. A stale record could win plugin resolution.
4. **Packaging assertion (optional).** Fail the build if any `.icon` or `.icns` file, or an `Assets.car` containing AppIcon renditions, appears anywhere under `PlugIns/*.appex`. You already check for none. Make sure the check is recursive.

**Visual proof (not met)**
- None of the above proves the gallery renders correctly. Acceptance still needs the pending capture: open the gallery with logging running, and get a screenshot showing the 87 widget with the correct icon. Ideally also capture the chronod / IconServices log lines that resolve the parent icon.
- If the gallery is still white after that, the next suspect is the gallery's own descriptor or icon cache, not packaging. Report that as an open item; don't treat it as a packaging regression.

The LS/IS private-API diagnostics staying in workdir tools only is correct. Keep them out of the shipping bundle.
