## Diagnosis

**The bundle is fine. The render path is the problem.** Your own data shows this:

- `NSWorkspace iconForFile`, `ictool` and `iconResource.imageForSize` all produce the correct color image.
- `ignoreCache:YES` returns *transparent* for **every** new bundle ID: icns-only, catalog, or modern stack. Only Apple's already-cached icons work.

A packaging fault would not affect icns-only test bundles the same way. So ISIcon rasterization is failing in your probe's context, which is a CLI process with no Aqua/WindowServer session (your bootstrap log says so). The cached white is most likely a placeholder written during an earlier failed render, possibly by an agent in the same bad state. Treat CLI `CGImageForDescriptor` results as invalid evidence.

## Distinguishing the two causes

1. Run the probe as a real `.app` via `open` (Aqua session) with `ignoreCache:YES` on Thermo and on a fresh dummy ID.
   - Color result: the cache is stale.
   - Still transparent: iconservicesagent's render is broken. Check `log stream --predicate 'subsystem BEGINSWITH "com.apple.iconservices"'` during the request.
2. Run `lsregister -dump | grep -B2 -A40 cz.sgdovin.Thermo` and check that `icons:`/`iconName` and the containing-app linkage on the extension record point to the `/Applications` URL.

## Targeted invalidation (no global reset)

Cache keys include the bundle URL, version and modification date. You can keep the same bundle ID:

- Bump `CFBundleVersion` in both the app and the extension.
- Run `touch` on the `.app` and the `.appex`.
- Run `lsregister -f -R -trusted /Applications/Thermo.app`.
- Log out and back in. This restarts iconservicesagent, chronod and NotificationCenter inside a proper Aqua session, which is cleaner than KILL from a CLI.
- Then reopen the widget gallery.

## LSUIElement

It is plausibly relevant but secondary. Gallery app grouping and icon lookup go through the containing app's LS record, and agent apps are second-class in some SpringBoard-style UIs. To test cheaply, temporarily set `LSUIElement=false`, bump the version, re-register and check the gallery. If the icon appears, keep the app as a normal `APPL`, the way Weather is, and hide the Dock icon at runtime with `NSApp.setActivationPolicy(.accessory)` instead.