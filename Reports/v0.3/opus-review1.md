# Thermo 0.3: first post-implementation review

**Verdict:** I found no P0 issues: nothing crashes, leaks credentials, or breaks the exact per-core ledger. Five P1 issues remain. I'd treat P1-1 through P1-4 as blockers for the final install. P1-5 is a performance regression worth fixing in the same round. WidgetKit runtime behavior (gallery, timeline delivery, reload budget) is still unverified. This review does not claim it works.

These parts look correct for the stated design, so I'm not re-raising them:
- Frame bounds and the 16 KiB pre-auth limit
- The 2 s auth deadline
- The constant-time hash compare
- Leaf-certificate pinning on TLS 1.3
- The one-in-flight plus one-replaceable send path
- Exact 250 ms per-core sums through `RollingStore.ledger(seconds:5)`
- The root-owned parent-chain check in `trustedHelper`
- Helper lifetime tied to stdin EOF
- The fixed 5 s remote window, which is independent of the local `windowSeconds` because `RollingStore` keeps all four windows

---

## P1

### P1-1: Several unsynchronized copies of `ShareConfig` cause pairing data loss

Files: `Sharing.swift` (`ShareHub.config`, `setEnabled`, `revokeAll`, `exportInvite`), `HostsUI.swift` (`importPairing`), `CLI.swift`, `main.swift` (`AppDelegate.config`)

Three in-memory copies and five writers all save to the same `config.json`:
- `ShareHub` saves its launch-time copy from `setEnabled` and `revokeAll`. That copy never learns about peers imported later.
- `importPairing` and `exportInvite` load and save from the main thread, off `hub.queue`.
- The CLI writes while the app is running.

Concrete failures:
1. **Imported peer is lost.** Import a peer, then toggle sharing. The hub saves a config with `peers` from launch time, and the peer is gone after restart.
2. **CLI-exported token is ignored, then erased.** Running `--export-invite` while the app runs adds a client hash on disk only. The running hub rejects that token, and the failures count toward lockout. The next hub save erases the token.
3. **A revocation can be undone.** If `exportInvite`'s main-thread `load()` runs before `revokeAll`'s async save lands, `exportInvite` writes the old client hashes back.

Fix:
- Make `ShareHub` the single owner and perform every mutation on `hub.queue`. Expose synchronous `addPeer`, `addClient`, `setEnabled`, and `revoke` that each load, merge only the field they change, save, and adopt the result.
- Alternatively, split the file into `clients.json` (owned by the hub) and `peers.json` (owned by the app).
- In `ThermoCLI.run`, refuse mutating commands while `instance.lock` is held.

### P1-2: Re-importing a pairing doesn't take effect until restart

File: `HostsUI.swift` (`setupPeers`)

`setupPeers` skips any `hostID` that already has a `RemotePeer`. Re-importing an invite with the same `hostID` keeps the old peer running with the old token, pin, and hostname.

This breaks the normal recovery flow: revoke on the host, export again, import on the client. The client keeps failing auth with the old token until it gets rate-limited.

Fix: if the token, pin, hostname, or port differ, `stop()` the old peer and recreate it. Also clear `remoteSnapshots`, `remoteAt`, and `remoteStates` for that ID.

### P1-3: No application-level liveness check on either side

Files: `Sharing.swift` (`RemotePeer.tick`, `RemotePeer.connect`, `ServerPeer`)

**Client side:**
- At 250 ms cadence, a stalled stream only changes the status text to "Stará data". It never reconnects.
- At 30 s cadence there is no check at all.
- `pingSent` is never cleared if the pong doesn't arrive, so no further pings are sent and clock re-sync stops.
- `Int(now-started)%30==0` can skip a 30 s slot because the 1 s tick drifts.
- Recovery therefore depends on TCP retransmission giving up, which takes minutes. During that time the "live" 4 Hz view looks frozen.

**Server side:**
- Dead authenticated sessions hold slots (limit 8) until TCP fails.
- Clients that reconnect after Wi-Fi or path changes create new sessions alongside the old ones.

Fix:
- **Client:**
  - Disconnect if a ping goes unanswered for more than 10 s.
  - Disconnect if there's no snapshot for more than 5 s at 250 ms cadence, or for more than 75 s at 30 s cadence.
  - Schedule pings with `now - lastPing >= 30`.
- **Server:**
  - Track the last time each `ServerPeer` received data. Close authenticated sessions that have been idle for more than 90 s (clients ping every 30 s).
  - On a successful `hello`, close older sessions that authenticated with the same token hash.
- **Both:** set `NWProtocolTCP.Options` with `enableKeepalive` and a keepalive idle time of about 20 s.

### P1-4: Widget reload storm, and the healthy cadence also exceeds the budget

Files: `WidgetCache.swift` (`accept`), `Widgets.swift` (`Provider.timeline`)

- **Reload storm.** The condition `hosts.count != last.count` compares the persisted `hosts.json` (never pruned) with the set of hosts written by this process. A paired Mac that is asleep, offline, or removed stays in `hosts.json` and never reaches `last`. As a result, every 30 s local write calls `reloadAllTimelines()`, which is about 2,880 times per day. That drains the OS reload budget, and WidgetKit then throttles every Thermo widget.
- **Healthy path is also too frequent.** The app reloads every 900 s and the provider also requests `.after(now+900)`. That's roughly 2 × 96 reloads per day, above typical widget budgets.
- **"Expired" is the normal state.** A 900 s refresh combined with a 120 s expiry means widgets show the expired badge about 85% of the time. That isn't honest staleness; it's a threshold that doesn't match the refresh interval.

Fix:
- Keep the set of written host IDs and reload only when that set changes. Prune `hosts.json` to `config.peers` plus the local host.
- Use a single data-reload mechanism. Either use policy `.never` with app-driven reloads at about 30 minutes or more, or use the provider policy alone.
- Set the expiry to the refresh interval plus some slack.

The exact budget is controlled by the OS and isn't documented, so treat these numbers as targets.

### P1-5: Remote dashboard renders roughly twice as often as needed

File: `main.swift` (`AppDelegate.update`)

When a remote host is selected, every local 4 Hz sample still runs `latest = remoteSnapshots[selectedHost]` and calls `canvas.update` on every panel. Remote `onSnapshot` events (4 Hz) and `refreshAge` (1 Hz) add more. The result is about 9 dashboard pushes per second on the main thread, versus 4.

Fix: in `update(_:)`, only push to panels when `selectedHost == config.hostID`. Run `refreshAge` only when the last arrival is more than 1 s old.

---

## P2

### Clocks and windows

- **`RemotePeer` pong timing is skewed.** `serverContinuous` is stamped before the pong waits behind an in-flight snapshot in `controls`, which biases the midpoint. Fix:
  - Keep the `ClockReference` with the lowest round-trip time, and replace it only when the new RTT is no worse than about 1.5× the best.
  - Stop `ready`/`pong` from setting the status to "Živě · 4 Hz" on peers subscribed at 30 s.
- **`Telemetry.publishShared` uses two windows with one timestamp.**
  - The counter window is queried with a fresh `ContinuousTime.now` instead of the slice-end `continuousNow`, so coverage comes out at 0.99999… Pass `continuousNow` instead.
  - The attribution ledger ends at the last frame end on the absolute clock, typically 0.25–0.5 s before `sampleContinuous`, so the receiver underreports attribution age. Add the attribution end time, converted with the constant `continuous − absolute` offset (a minor-version field).
  - Publishing from the counter tick can duplicate or skip a trace frame when helper latency straddles the boundary. Either shift the timer phase by about 50 ms, or let the receiver detect duplicates by comparing frame ends.

### Protocol robustness

- **Early history reply drops the connection.** In `RemotePeer.receive`, `"history"` before the first snapshot throws and disconnects. Ignore it instead.
- **History requests are too frequent.** `RemotePeer.requestHistory` fires every 1 s, but the server's `≥1` limiter drops about half of those because of jitter, and the bins only change every 10 s. Request on selection change and at 10 s boundaries.
- **Redundant subscribes.** `subscribePeer` runs on every `state.onChange`, including sort and seconds changes, and sends a subscribe plus a history request to every peer. Send only when a peer's selection, cadence, or core actually changes.
- **No source-side validation.** Validator mismatches surface only on the receiver as a reconnect loop. Examples: a helper owner kind outside the whitelist in `SharedSnapshot.validate`, or unverified topology groups. Call `try result.validate()` in `publishShared` before publishing, and log failures at the source.

### Selection independence and widget cadence

- **Viewing a remote host changes local state.** `selectHost` calls `telemetry.setWindow(5)` when switching to a remote host, which changes local rolling values, menu-bar output, and tooltips. Keep the remote view's 5 s window in `RemotePresentation` only.
- **`RemotePresentation.snapshot` sparklines.**
  - Cost: each process does about 60 linear `history.first` scans per snapshot, on the main thread, at 4 Hz. Index by bucket instead.
  - Semantics: the last 250 ms sample in each second wins, while local sparklines use per-second averages.
- **Widget writes can slip to 60 s.** `WidgetCache.accept` uses a 30 s gate measured on a different queue from the producer's 30.0–30.25 s cadence, so jitter can push writes to 60 s. Use a gate of about 25 s.

### Data handling

- **`OwnerInfo` sanitizing is skipped on decode.** The synthesized `Decodable` bypasses `init`'s length cap and control-character filter. Sanitize in `validate` or in a custom `init(from:)`.
- **`PrivateFiles.load` silently resets.** Any decode failure returns a fresh `ShareConfig` with a new `hostID`, and `applicationDidFinishLaunching` immediately saves it. That breaks every paired client and erases all tokens. If the file exists but fails to decode, move it aside and don't overwrite it.

### TLS identity

- **Key and certificate aren't checked against each other.** `SecCertificateCopyKey(cert) != nil` doesn't confirm they match. Compare the external representations of `SecKeyCopyPublicKey(key)` and the certificate's key.
- **Generation isn't atomic.** It can run at the same time from `exportInvite` on the main thread and from `start` on the hub queue. Generate to temporary names and rename. Create the identity once on `hub.queue` and reuse its pin.
- **Confirm `SecIdentityCreate` is public.** Check that it's declared in the SDK's public `SecIdentity.h`; historically it was only in `SecIdentityPriv.h`. If it reaches Swift through any non-public path, it's SPI and can break on OS updates.

### Network surface

- **Unused Bonjour advertisement.** Clients connect to `invite.hostname`, so the Bonjour service in `ShareHub.start` isn't needed. Removing it stops broadcasting the Mac's name and avoids the `NSBonjourServices` requirement.
- **Port reuse.** Drop `allowLocalEndpointReuse`.
- **Frame size after auth.** Authenticated clients can send frames up to 1 MiB, but client messages are tiny. Cap them at 16 KiB.
- **Pre-auth failure tracking.** Key the failure map by IPv6 /64 so rotating addresses can't avoid tracking or fill the 256-entry map.

### Hostname

`Host.current()` blocks on resolver lookups. It's called in `ShareHub.start`, `configureHost`, and `exportInvite` on the main thread. Its `.name` can also return a non-mDNS name or `localhost`. Use `SCDynamicStoreCopyLocalHostName` plus `.local` for the invite, and `SCDynamicStoreCopyComputerName` for display.

### Consent visibility

- "Zapnout / vypnout sdílení" shows no on/off state. Set the menu item's state from `config.enabled`.
- `exportInvite` enables sharing without telling the user. State this in the save-panel message.

### Build and install

- **`build-app.sh`:** re-signing the app with `codesign --force --sign - "$APP"` drops the main app's entitlements and flags unless you pass `--preserve-metadata=entitlements,flags,runtime` or explicit `--entitlements`.
- **`install-local.sh`:**
  - `ditto` merges into the existing `/Applications/Thermo.app`, so leftover files break the bundle seal. Copy to a temporary location and `mv` it into place; the backup already exists.
  - After installing, compare the cdhash of the installed helper with the bundled copy.

---

## Hard constraints (accepted, not defects)

- **No Team ID.** This rules out an App Group, so the widget extension needs the read-only home-relative exception. Confirm the exception path ends with `/`. Reading from the `getpwuid` home directory is correct inside the sandbox.
  - No Team ID also rules out `SMAppService` and the privileged-helper install flow, so `sudo -n` with a root-owned helper is the right fallback.
  - Ad-hoc keychain items re-prompt on every rebuild because the designated requirement is the cdhash. That's why the TLS key and the outbound peer tokens in `config.peers` are stored as 0600 files in a 0700 directory. Note that the "plaintext tokens never retained" comment only applies to `clients`.
  - Because the designated requirement is the cdhash, permission grants such as Local Network may reset with each reinstall. Re-check after the final install.
- **WidgetKit refresh is controlled by the OS budget.** Widgets can't be live; the menu bar and panels are the 4 Hz surfaces. What the widget can do is show its age honestly, which requires the expiry to match the refresh interval (P1-4).
- **Gallery rendering and timeline delivery are still unverified.** Registration and valid signatures don't prove runtime behavior. A real-use check is still needed, for example watching `chronod` logs for timeline requests and throttling after fixing P1-4.