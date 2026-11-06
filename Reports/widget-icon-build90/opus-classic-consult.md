Plan is sound. Pitfalls and confounds worth closing before you build:

**Build and metadata pitfalls (Thermo89)**
- **Inspect the final built Info.plist with `plutil -p`.** Don't trust the source file. With `GENERATE_INFOPLIST_FILE` or `INFOPLIST_KEY_*` settings, Xcode can still inject `CFBundleIconName`. Confirm that only `CFBundleIconFile=ThermoAppIcon` remains. The `.icns` extension is optional, but stay consistent with the control.
- **`Assets.car` may still appear.** Any remaining catalog (AccentColor, colors, images) produces one, and the `.icon` file compiles into it automatically if it's still in Copy Bundle Resources, a synced folder group, or the target's membership. If other assets must stay, accept `Assets.car` but verify it has no app icon: `assetutil --info Assets.car | grep -i icon`. This is also an extra difference from the control, so note it.
- **Check the script-phase order.** The copy must run after resource copy and before CodeSign. Then run `codesign --verify --deep --strict` on the app and confirm `ThermoAppIcon.icns` is listed in `_CodeSignature/CodeResources`. An unsealed or modified resource is a separate failure mode.
- **Use the same icns bytes in both bundles.** Compare `shasum` for the Thermo89 and control copies. Run `iconutil -c iconset` on it once and confirm the small reps (16, 32, @2x) exist. The gallery may pick a small rep that differs from the large ones you validated.

**Experimental confounds**
- **Install location differs.** The control is registered from DerivedData; Thermo is in /Applications. If the results diverge, location and registration path could explain it. The cleanest fix is to also run Thermo89 once from its DerivedData build, or copy the control into /Applications. At minimum, record which path each one ran from.
- **Per-bundle-ID icon caching.** Thermo89 keeps the same bundle ID and path, so a stale cached white icon could persist even if the format fix works. Bump both `CFBundleVersion` and `CFBundleShortVersionString`. If Thermo89 stays white but the control turns colored with the Thermo art, suspect cache or bundle state rather than art format. That still isn't proof.
- **Control changes in the other direction.** It is currently cached colored with the Shortcuts art. If it stays colored after the art swap, confirm the swap actually took effect: check the icon in Finder, its `NSWorkspace` icon, and the icns hash inside the bundle.
- **Keep observation conditions identical.** Use the same appearance and icon style (Default, Dark, Tinted, Clear), the same gallery session, and remove and re-add the widget in the gallery for both apps.

**Interpretation**
| Control (Thermo art) | Thermo89 | Reads as |
|---|---|---|
| colored | colored | supports the catalog/IconComposer path as the problem, with classic icns as a bypass |
| colored | white | Thermo bundle, location, or cache state, not the art |
| white | white | the art or icns content itself |
| white | colored | unexpected; recheck hashes and registration |

**Retiring the control**
- Remove the build and run `lsregister -u <path>` on that exact path.
- Confirm the extension is gone with `pluginkit -mAvvv -i <control ext id>`.
- Make sure Thermo's registration is untouched by checking that `pluginkit` still lists the Thermo extension.
