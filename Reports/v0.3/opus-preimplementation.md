# Thermo 0.3 pre-implementation review

This review is based only on the proposal and the source you pasted. Nothing was built or run. Items marked **[spike]** are claims I can't confirm from documentation alone. They must be checked on both OS versions before you depend on them.

## Verdict

The overall shape is sound and fits two Macs:

- one collector per Mac
- a pinned-TLS LAN share
- a widget that reads a coarse cache
- no cloud, no daemon

There are **12 mandatory changes**. The first three change the build plan and the order of work.

---

## Mandatory changes

### 1. Prove the widget works first, with a half-day throwaway spike

Signing is the biggest unknown in the plan, so test it before writing any networking code.

**What the spike is:**
- A minimal Xcode project: a host app plus `ThermoWidgets.appex`.
- One static widget and one `AppIntentConfiguration` widget with a dummy entity.
- Ad-hoc signed (`CODE_SIGN_IDENTITY=-`).
- The extension has `app-sandbox=true`, `network.client=false`, and your read-only temporary-exception entitlement.
- Installed to `/Applications`, launched once, then checked in the gallery and on the desktop on **Studio (macOS 27.2) and Mini (macOS 26.6.2)**.

**Pass criteria:**
- `pluginkit -m -v -i <ext-id>` shows exactly one registration, under `/Applications`.
- The widget appears in the gallery.
- The configuration UI lists the entities.
- The widget renders a value read from `~/Library/Application Support/Thermo/WidgetSnapshots/` via the `getpwuid` home path.
- A deliberate read outside that directory fails.

**Entitlement format [spike]:** the home-relative-path values are written with a leading slash, e.g. `/Library/Application Support/Thermo/WidgetSnapshots/`. Confirm the exact form against the sandbox denial log (`log stream --predicate 'sender == "Sandbox"'`).

**If ad-hoc registration or rendering fails, try in this order:**

a. **The widget reads its own container.** The non-sandboxed app writes into `~/Library/Containers/<ext-id>/Data/Library/Caches/…`. macOS's app-data container protection may show a user-approval prompt. That is a legitimate user approval, not a bypass. Note that with ad-hoc signing the prompt may come back after every rebuild.

b. **Stop and ask the user for a specific account setup.** That means a free Personal Team or a paid Team in Xcode, and you should state exactly which capability is missing.

Do not build the networking layer until the spike either passes or has a chosen fallback.

### 2. Build the app and widget with Xcode; SwiftPM is not enough

- SwiftPM cannot produce an `.appex`.
- Hand-assembled extensions won't get the App Intents metadata (`Metadata.appintents`), which only Xcode's build step extracts. Without it, `AppIntentConfiguration` shows no configurable parameters.

**Recommended layout:**

| Component | Built by | Notes |
|---|---|---|
| `ThermoCore` (new) | SwiftPM | Swift 6 language mode, Foundation only. Contains the DTOs, the rolling-window math, the wire codec, the widget cache format, and invite parsing. Has a real test target. |
| `CThermo`, probe/trace/load tools | SwiftPM | Unchanged. |
| `Thermo.xcodeproj` | `xcodebuild` | Small and checked in. App target (existing ThermoApp sources + `ThermoCore` + `CThermo`) and widget target (`ThermoCore` **only**). |

The widget must never link `CThermo`, IOKit, or the sampler code.

**Signing order:** sign from the inside out. First helpers, then the appex with its own entitlements, then the app. **Never use `codesign --deep`**, because it replaces the appex's entitlements. Afterwards, verify with:
- `codesign -d --entitlements - …` on each binary
- `codesign --verify --strict` on the app

**Build once, deploy everywhere:**
- Build once on Studio with deployment target ≤ macOS 26, and check API availability against 26.
- Copy to the Mini with `ditto` over SSH and re-verify the signature there.
- Don't keep separate per-machine builds.

**Install hygiene:**
- Use one canonical install at `/Applications/Thermo.app`.
- Bump `CFBundleVersion` on every install.
- Unregister DerivedData copies with `lsregister -u`. Stale duplicate registrations are the most common reason a widget shows an old build.

### 3. Compute CPU rolling from tick counters, not only from the trace

On the Mini, the scheduler trace stays disabled until the ABI check passes. In the current code:

- The only per-core rolling window is in the **trace** `RollingStore`.
- Tick-based CPU feeds only the 10 s `HistoryBin`s.

So the Mini would have no 5 s rolling CPU at all.

**What to add:**
- A tick-based per-core ring, weighted by the actual `dt` of each sample. This is the primary rolling CPU on every host.
- Trace attribution layered on top, with **attribution coverage** reported separately from **sample coverage**.

**Exactness:**
- "Exactly 20 integer frames" is only true on the trace path.
- Tick samples jitter, because the timer has leeway and the Mac can sleep.
- Report the actual `spanSeconds` and coverage, using the newest samples whose total `dt` is ≥ 5 s.

**Quantization:** `host_processor_info` counts in 10 ms ticks. At 250 ms, a single core's reading is quantized to about ±4 %, and the UI should not imply more precision than that. The 5 s window brings this down to about ±0.2 %.

### 4. Make rolling windows independent of the UI

Today the UI controls the window size:
- `RollingStore.setWindow` accepts only 1, 10 and 30 s and falls back to 10.
- `Telemetry.setWindow` rejects 5.
- `gpuRolling` uses the **local** `windowSeconds`.

**Change:**
- Keep one incremental accumulator per window in a fixed set {1, 5, 10, 30}. Each has its own `sums`, `covered` and `activeStart`, updated on ingest. This costs O(shares) per frame per window, which is cheaper and simpler than re-scanning the 120 retained frames per query.
- The memo key must include the window.
- Compute GPU and temperature rolling for 5 s separately, and include their coverage and the sensor age. `ScalarRolling.average(end: sensorMidpoint)` currently hides staleness when the sensor stalls.
- The share and widget paths read the fixed 5 s window. The local panel keeps its own setting.

Your proposal already says this. The point here is that the current code would need these specific edits to do it.

### 5. The DTO cannot contain NaN, infinity, or −1 sentinels

`JSONEncoder` **throws** on non-finite values by default. Both `thermo_hardware` (`.nan`) and `hardwareAge` (`.infinity`) would hit this.

**Change:**
- In `ThermoCore` DTOs, map every non-finite or sentinel value to `nil`.
- Make capabilities an explicit enum, e.g. `available`, `unsupportedOS`, `needsPrivilege`, `noSource(reason)`.
- Add a test that encodes a snapshot where every sensor is missing.

GPU per-core is shipped as `noSource("no public per-core GPU occupancy source")`. Don't spend time looking for one in this release.

### 6. Make the network encoding cost almost nothing when nobody is connected

- Encode **once per tick, only when at least one authenticated client exists**, on a separate share queue and not on `cz.thermo.collector`.
- Send the same `Data` to every client.
- Set the encoder budget well below the 2 MiB transport cap:
  - Top N segments per core plus an "other" row, e.g. N = 8.
  - Top 64 processes.
  - Target under 64 KiB per frame.
  - If the cap is exceeded, aggregate into "other". Never silently drop rows.
- If the client's highlighted process isn't in the top N, show "below top-N on this host". Don't show 0.
- **History:** send the 30 aggregate 10 s bins once on connect, then one bin each time a bin closes. Per-core attribution history should only be sent on request, using one bounded request type, rate-limited to 1/s, with nothing else accepted.
- **Measure** encode CPU with the existing `thermo_thread_cpu_ns` pattern. Budget ≤ 1 ms per tick on the Studio.

### 7. Network protocol and security details to lock down now

**TLS and identity**
- **TLS 1.3 minimum.**
- **Pinning:** the client's `sec_protocol_options_set_verify_block` must complete `true` **only** when the leaf certificate's SHA-256 matches the pin. Don't chain to default trust evaluation, and don't "allow if the default passes".
- **PKCS12 import:** on macOS, `SecPKCS12Import` historically imports into the login keychain. Use `kSecImportToMemoryOnly` (macOS 15+) **[spike: confirm on both]**, and check that no new keychain items appear.
- **Certificate generation:** generate the self-signed EC P-256 certificate with `/usr/bin/openssl`, which is LibreSSL. The legacy PKCS12 encryption it produces imports cleanly with `SecPKCS12Import`, whereas OpenSSL 3's default often doesn't. Use a random non-empty passphrase stored in a sibling 0600 file and passed via `-passout file:`, never on argv.

**Tokens**
- Use one token **per client**. The server stores only `SHA256(token)` plus a client label.
- Compare tokens in constant time.
- Revoking a token must **close live connections within one tick**, not just reject new ones.

**Connection limits**
- Cap pre-auth connections separately (e.g. 4) from authenticated ones (8).
- TLS handshake plus hello must complete within 2 s.
- Apply per-source-address backoff after authentication failures.

**Framing**
- Use a 4-byte length prefix and check the length **before** allocating. A hello frame larger than 16 KiB closes the connection.
- Version the protocol with a major/minor number. Reject an unknown major version.
- Once authenticated, the server accepts only `subscribe(window)`, `historyRequest(core)`, and `bye`.

**Slow clients**
- Keep at most one send in flight plus one newest-snapshot slot per client.
- Disconnect a client whose send hasn't completed in 5 s, so a stalled peer can't pin socket buffers.

**Exposure**
- Don't advertise on Bonjour until sharing is enabled.
- Bonjour is for addresses only. The TXT record may carry the host UUID, nothing else.
- Defense in depth: in `newConnectionHandler`, reject remote addresses outside loopback, link-local, RFC 1918 and ULA ranges, and prohibit cellular and other unexpected interface types.

**Invites**
- The invite file is a secret. Write it 0600 and copy it with `scp` into a 0700 directory.
- Delete it after import. The importer must treat it as untrusted input: validate the schema and sizes.
- Use `<name>.local` plus the last-known IP as endpoints. The pin makes the address untrusted-but-safe.

**Session identity**
- On a new session UUID, the client resets all state.
- Within a session, drop any frame whose sequence is ≤ the last one seen.
- A wake from sleep or a reset of the rolling windows on the host must set a `discontinuity` flag, so the client shows reduced coverage instead of blending.

### 8. macOS will ask the user for permissions; plan for it

- Add `NSLocalNetworkUsageDescription` and `NSBonjourServices` (`_thermo._tcp`). Without them, browsing and connecting fail, sometimes silently.
- Show a distinct "Local Network permission denied" status rather than "offline".
- Expect the Local Network and Application Firewall prompts **to come back after ad-hoc rebuilds**, because the designated requirement is the cdhash.

**Optional:** a self-signed code-signing identity on the Studio would make the designated requirement stable across rebuilds. The Mini already has one. Creating it needs your action in Keychain Access, so it's your call and not something I'd do silently. It does not help with WidgetKit or App Groups.

### 9. Only one Thermo instance per user

With both the LaunchAgent and manual launches, two instances could run: two collectors, two `sudo` trace helpers, and a port conflict.

- Take a `flock` on `~/Library/Application Support/Thermo/instance.lock` at startup. A second instance should signal the first to show its UI, then exit.
- LaunchAgent settings: `LimitLoadToSessionType=Aqua`, `RunAtLoad=true`, `KeepAlive=false`, `AssociatedBundleIdentifiers`.
- `ProgramArguments` should point at `/Applications/Thermo.app/Contents/MacOS/Thermo` and must not contain any secrets.

### 10. Fix where the root helper is allowed to run from

The current `sudo -n` targets `Bundle.main/Contents/Helpers/thermo-trace` inside an **admin-writable** app bundle. That was already a local privilege escalation risk. Now the same process also runs a network listener, so it has to be fixed:

- Install the helper **root:wheel 0755** at a root-owned path, e.g. `/Library/PrivilegedHelperTools/cz.thermo.trace`, with every parent directory also root-owned.
- Make the sudoers rule list that exact path with exact arguments, ideally with a `sha256:` digest.
- Reinstall on each version bump.
- Check the current sudoers rule on **both** Macs. If the Mini's `sudo -n` works because of a broad NOPASSWD, don't rely on that, and narrow it.

### 11. The `thermo://` URL handler is open to any app or web page

Anything can call it, so treat it as untrusted input.

- `thermo://host/<uuid>` may **only** select which host is shown.
- Validate the UUID and ignore anything unknown.
- No pairing, sharing toggles, or invite import through URLs.

### 12. Be honest about widget staleness, and write the cache safely

**Cache format**
- One file per host, plus `hosts.json` (UUID and display name only) for the `EntityQuery`.
- Write atomically (temp file, then rename in the same directory).
- The widget reads with a 64 KiB cap and checks the schema version.
- Write every ≥ 15–30 s, and only when the content changed.
- The viewer writes remote hosts' entries only while connected, so `updatedAt` stays accurate.

**Refresh**
- `WidgetCenter.reloadTimelines` is budgeted by the OS. Expect the widget to show data that is **minutes** old. Don't promise 15–30 s.
- Render the age with `Text(updatedAt, style: .relative)`.
- Add a future timeline entry at about `updatedAt + 120 s` that switches to a stale appearance. Without it, the view can't change between OS refreshes.

**Limits**
- Keep the widget light: about 60 sparkline points maximum, and no per-core segment lists in the Small size.

---

## Smaller corrections

- Freshness on the client = `(local monotonic now − receipt) + declared sourceAge`. Keep `sampleUnixDate` for display only.
  - Use `mach_continuous_time` or `ContinuousClock` on the client so local sleep counts as elapsed time.
  - Your rule of never comparing the remote uptime clock with the local one is correct.
- Never take the core count from local hardware for a remote host. Send the host's topology from `sysctl hw.perflevel*` in the DTO; the Mini is 10P+4E.
- Diagnostics `state.json`: add a test that greps it, and every log line, for the token and pin patterns.
- The sharing UI should state plainly that process names and PIDs will be visible to the paired Mac. Consider an "aggregate only" toggle.

---

## Order of work

| Step | Work |
|---|---|
| 0 | Widget spike on both OS versions (gates everything else) |
| 1 | Extract `ThermoCore`: DTOs, rolling math, codec; unit tests |
| 2 | Tick-based ring and window accumulators; wire 5 s into Telemetry |
| 3 | Share server and client; security and robustness tests |
| 4 | Widget cache and real widget; host picker; legacy panels optional |
| 5 | Root helper relocation; LaunchAgent; install on both Macs |
| 6 | Two review-and-fix rounds against the test matrix below |

## Tests that must exist

**Accounting**
- 5 s = 20 trace frames.
- An 80/20 split on one core stays exact across a window shift.
- A gap shows up as unknown, not idle.
- Tick-path span ≥ 5 s, with jittered `dt`.
- Total = Σ ns / (span × cores), never a mean of percentages.

**DTO**
- Round-trip with all sensors missing.
- Encoded frame size under the cap with 36 cores and 500 processes.
- Unknown major version rejected.

**Network (negative)**
- Wrong pin.
- Wrong or revoked token, including revocation mid-session.
- No hello within the 2 s deadline.
- Length prefix of 2³¹.
- Garbage after TLS.
- Pre-auth flood.
- A non-reading client: server RSS stays flat for 60 s.
- Server restart: new session UUID, client resets.
- Host sleep: client shows stale, then offline, never zero.

**Per host (Studio and Mini)**
- Cadence p95.
- Collector + encode CPU with 0, 1 and 8 clients.
- RSS bounded over 1 h.
- GPU per-core reported as `noSource`.
- Mini trace correctly gated.

**Widget**
- `pluginkit` shows a single registration.
- Renders in S, M and L.
- Each instance shows its own host.
- Stale entry appears after cache writes stop.
- Sandbox denies reads outside the cache directory.
- Deep link selects the right host and does nothing else.