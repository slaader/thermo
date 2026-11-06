**Verdict: acceptable, with minor caveats.**

- **Timing:** Running after your instance lock and config setup in `applicationDidFinishLaunching` is right. The CLI branch returns earlier, so non-Aqua runs never register.
- **Threading:** `LSRegisterURL` and `NSWorkspace.icon(forFile:)` are documented thread-safe, and `UserDefaults` is thread-safe. A utility-QoS global queue keeps the work off the main and measurement queues.
- **Performance:** It is a one-shot per `CFBundleVersion`, with negligible cost.
- **Correctness:**
  - Writing the build marker only after `noErr` is correct, so a failure retries on the next launch.
  - `Int(status)` works because `OSStatus` is Int32.
  - The icon lookup result is discarded, which is fine as a warm-up.
  - Optional: also record a timestamp, or the failing build, alongside the status to make diagnostics easier.
  - Caveat: if the user runs a translocated or unmoved copy, you will register that path. Consider skipping when `bundleURL` is outside `/Applications`, or when it contains `AppTranslocation`.
- **Scope:** It registers only your own app, with no cache clearing or service restarts. Root/percore is untouched, so build 86's hash is unaffected.

Agreed: claim no visual fix until the gallery is confirmed.