# Thermo widget icon: Spotlight shows it, the widget gallery doesn't

Below is my best reading of the evidence, followed by three narrow tests. I can't inspect your machines, and macOS 27 IconServices internals aren't documented. Treat everything marked **hypothesis** as unproven until a test confirms it.

## What the evidence already shows

1. **The installed package is fine for any lookup by URL or current design generation.** NSWorkspace, ictool, a direct asset render, Spotlight and ISIcon with designGeneration 27 all produce the colored icon.
2. **A bundle-ID lookup with the default descriptor (generation 0) fails for *every* newly registered bundle.** That includes a real, unrelated Aqua app. So the failure doesn't depend on how the package is built. It depends on the lookup key: bundle ID, plus a descriptor that isn't generation 27, plus a bundle registered recently.
3. **Repackaging didn't change the result.** You tried a classic appiconset, icns only, and Icon Composer. This rules out a missing rendition as the main cause.

## Most plausible reason Spotlight and the gallery differ (hypothesis)

Spotlight asks for the icon by **bundle URL or LaunchServices record, using the current design generation**. The gallery's host process (NotificationCenter, the widget gallery view service or chronod) most likely asks by **bundle identifier**. It probably resolves either the extension's containing app or the extension record itself. It also probably uses a descriptor whose generation or appearance doesn't match 27. Two common causes for that:

- the descriptor is built with a default
- the descriptor asks for a variant such as tinted, dark or clear

That path then hits the same placeholder result your CLI showed with generation 0, a white or empty template. The placeholder appears for any new registration and has nothing to do with Thermo's assets.

Apple's own and older apps would look correct because their cache entries for that key already exist. Shortcuts ships both icon keys, so it's a weak comparison point.

Under this hypothesis, no packaging change will fix the gallery, which fits everything you've tried. The real question is *which* key and descriptor the gallery sends. Test 1 answers that.

## Test 1: Capture what the gallery actually requests (read-only, highest value)

Start a log stream for the icon and LaunchServices subsystems:

```zsh
log stream --level debug --style compact --predicate \
 'subsystem BEGINSWITH "com.apple.iconservices" OR subsystem == "com.apple.launchservices" OR process == "iconservicesagent"' \
 | tee ~/thermo_gallery_icons.log
```

With the stream running, open the widget gallery, select Thermo, then open Thermo's edit sheet. Afterwards, search the log:

```zsh
grep -n -i -E 'sgdovin|Thermo' ~/thermo_gallery_icons.log
```

Check these points:

- **Requesting process:** which process makes the request.
- **Lookup key:** bundle ID or URL, and whether it targets the parent (`cz.sgdovin.Thermo`) or the extension (`.widgets`).
- **Descriptor:** generation, size, scale and appearance or variant.
- **Result:** whether it reports a cache hit or a generic or placeholder fallback.

If debug detail is hidden as `<private>`, the request process, the key and the cache-miss or fallback lines usually still show. Attaching a debugger to Apple processes isn't possible under SIP, so the log is the practical tool here.

**How to read it:** whatever descriptor appears is the one to replay with your CLI probe. Run the replay against Thermo and against an old, known-good third-party widget app. If the old app renders and Thermo doesn't under the same descriptor, you have the exact key and generation mismatch.

## Test 2: Controlled baseline with a stock Xcode project (reversible)

1. Create a new project from the Xcode template: macOS App plus Widget Extension.
2. Use a throwaway bundle ID, for example `cz.sgdovin.IconProbe` and `cz.sgdovin.IconProbe.widgets`.
3. Use an Icon Composer `.icon` file, ad-hoc signing, and install it to `/Applications`.
4. Launch it once and add nothing.

How to read the result:

- **Gallery shows white:** the cause is in the system. It's either the new-registration and descriptor path, or something tied to ad-hoc signing. Re-sign the probe with an Apple Development identity to separate those two; that only takes a minute.
- **Gallery shows color:** the cause is in Thermo's package. Diff the two builds:

```zsh
for b in /Applications/Thermo.app /Applications/IconProbe.app; do
  plutil -p "$b/Contents/Info.plist"; plutil -p "$b/Contents/PlugIns/"*.appex/Contents/Info.plist
  assetutil --info "$b/Contents/Resources/Assets.car" | grep -E '"(Name|AssetType|Appearance|Idiom)"'
  codesign -dvv --entitlements - "$b" 2>&1 | grep -v '^Executable'
done
```

Look in particular at:

- `LSApplicationCategoryType`
- `NSExtension` and `NSExtensionAttributes`
- the `AssetType` value: IconImageStack versus MultiSized Image
- whether the appex carries its own `Assets.car` or relies on its container

## Test 3: Isolate whether the extension or the parent supplies the icon (reversible packaging change)

Build 87, and change only the extension: remove `CFBundleIconName` and `CFBundleIconFile` from the appex. Most third-party widgets ship this way. Then bump `CFBundleVersion` in both bundles, because cache keys typically include the version, and rerun `lsregister`.

- **Gallery switches to the parent's colored icon:** the gallery was resolving the extension record, and that record's icon entry is the bad one.
- **Gallery stays white:** the gallery resolves the parent by bundle ID. Use the descriptor from Test 1 to find out why that entry is a placeholder.

Revert by restoring the two keys.

## Leave unchanged

Leave the 4 Hz trace code, the bundle IDs, the user's widgets and the global caches as they are. Treat the CLI result at generation 0 as a property of the lookup path, not evidence of a bad package.

If you paste the relevant lines from Test 1's log, I can help pin down the exact descriptor and build a matching probe.
