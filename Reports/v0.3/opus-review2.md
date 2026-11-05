# Thermo 0.3: second post-implementation review

**Verdict: ship after two small fixes (P1-A and P1-B).** All five P1s from the first review are resolved in the code as written. I found no P0 issues. Two new P1s remain. Both are small and deterministic, and neither was caught by the live tests because of how those tests were run.

One limit on this review: I tried to audit `Sources/ThermoTrace/main.c` (the root helper's argument handling), but I could not read the file usefully. **The helper's CLI surface is not reviewed here.** See "Verification still owed".

## Previous blockers: status

| Item | Status | Basis |
|---|---|---|
| P1-1 config ownership | **Resolved** | All hub mutations run on `hub.queue`. `importPeer` returns the hub's copy. `AppDelegate.config` is never saved after launch. The CLI refuses mutations while `instance.lock` is held. One residual race is listed as P2-1. |
| P1-2 peer replacement | **Resolved** | `setupPeers` compares token, pin, hostname and port, then stops and clears all four maps. |
| P1-3 liveness | **Resolved, with a regression (P1-A)** | 10 s ping timeout, 5/75 s stall timeout, elapsed-time pings, 90 s server idle expiry. |
| P1-4 widget budget | **Resolved** | No reloads in `accept`. Reloads happen only at `init` and `setPeers`. Refresh is 30 min with a 40 min expiry, and the write gate is 25 s. |
| P1-5 double render | **Resolved** | `update(_:)` pushes to panels only for the local host. `refreshAge` is gated on more than 1 s since the last arrival. |
| P2 items from the first review | Mostly resolved | Remaining exceptions are listed below. |

## P1

### P1-A: Selecting a remote host often triggers a false "Přenos se zastavil" reconnect

Location: `RemotePeer.subscribe` and `RemotePeer.tick`.

How it happens:
1. A non-selected peer runs at 30 s cadence, so `lastArrival` is usually between 5 and 30 s old.
2. `subscribe(active:true)` sets `cadence=250` immediately.
3. The next 1 s `tick` evaluates `now - max(lastArrival, started) > 5`. That is true until the first 4 Hz snapshot arrives.
4. The first 4 Hz snapshot needs a round trip, the `onDemand` → `setShareDemand` hop, and up to 250 ms for the next sample.

As a result, a noticeable fraction of host selections disconnect, briefly show "Offline", and reconnect about 1 s later. The same window also makes the status flash "Stará data".

Your CLI test didn't catch this because `--network-test` calls `subscribe(active:true)` before the connection is ready. The hello is therefore already sent at 250 ms, and the 30 s → 250 ms transition never happens.

Fix: in `subscribe`, when `cadence` changes, set `started = ContinuousTime.now`. That one line resets the stall baseline.

Verify: start the app with a peer at 30 s cadence, select it 10 times in a row, and count status transitions to "Offline".

### P1-B: The listener gives up permanently after one bind failure

Location: `ShareHub.start`, specifically `stateUpdateHandler` in the `.failed` case.

On `.failed`, the code sets `listener=nil` and never retries. Since `allowLocalEndpointReuse` was dropped (which I recommended, so this is partly on me), binding port 49286 can fail with `EADDRINUSE`. That happens while the previous instance's accepted connections are still in TIME_WAIT, which is about 30 s on macOS. The server is the side that actively closes those connections when it quits, so the TIME_WAIT sockets are on the host.

`install-local.sh` triggers exactly this case: it runs `pkill` and then bootstraps the new instance immediately. Any reinstall or relaunch while a client is connected leaves sharing dead until someone toggles it manually. The live tests likely started from a clean state.

I'm confident about the missing retry. I'm less certain that Network.framework surfaces this condition as `.failed` rather than `.waiting`, so please confirm it.

Fix: on `.failed` (and on `.waiting` with `EADDRINUSE`), retry `start()` with backoff, for example 2, 4, 8 and then capped at 60 s, while `config.enabled` is true. Keep SO_REUSEPORT off.

Verify: connect the client, run `install-local.sh`, and within 5 s check `lsof -iTCP:49286 -sTCP:LISTEN` and the "Sdílení · port 49286" status. Check again after 60 s.

## P2

1. **Config save before the instance lock.** `applicationDidFinishLaunching` calls `PrivateFiles.save(config)` before `flock`. If a second launch (LaunchAgent plus a manual start, or `open -n`) overlaps a CLI mutation, it can write back a stale copy. Acquire the lock first, then save.

2. **The clock reference never refreshes.** In `RemotePeer.receive` (`ready`/`pong`), replacement requires `rtt <= bestRTT*1.5` and `bestRTT` never decays. If the hello RTT was unusually low, the reference stays frozen for the whole connection. Crystal drift between two Macs, typically 10–40 ppm, then makes the age drift by about 1–3.5 s per day of continuous connection. That eventually shows a false "Stará data", or the `max(0, …)` clamp hides real staleness when the drift goes the other way. Fix: also accept a sample when the reference is older than about 10 minutes, or multiply `bestRTT` by about 1.05 on each ping.

3. **Validation failures at the source are silent.** If `result.validate` fails in `publishShared`, it only increments `sharedErrors`. The receiver then hits the 5 s stall and reconnects every 5 s indefinitely with a generic message. `CoreHistory` is also never validated at the source. `closedHistory` keeps every non-application row uncapped, while the receiver's limit is 64 owners and 64 shares, so a failed `h.validate` disconnects the session. Validate history before replying, and drop the reply on failure.

4. **TCP keepalive doesn't bound stale slots as claimed.** Only `keepaliveIdle=20` is set. The system defaults for interval (75 s) and count (8) mean detection takes about 10 minutes. The 90 s app-level idle timer is what actually bounds stale slots, which is fine. Either set `keepaliveInterval=5` and `keepaliveCount=3`, or stop citing keepalive as the bound.

5. **The failure map freezes when full.** In `ShareHub.removed`, `if failures.count<256` also blocks increments for addresses already in the map. Once 256 addresses are present, rate limiting stops for everyone. Prune by age before checking the bound, and always update existing keys.

6. **Corrupt config exits invisibly.** `PrivateFiles.load` calls `exit(2)` with only a stderr message. Under the LaunchAgent (`KeepAlive false`), the menu bar just never appears. Show an `NSAlert` in the GUI path before exiting.

7. **Inconsistent CLI import guard.** `--import-invite` uses `c.peers.count<15`, which rejects replacing an existing peer when 15 peers are stored. `importPeer` allows that. Make them match.

8. **Revoke without confirmation.** "Odvolat všechna párování" (`revokePairing`) immediately invalidates every client. Add a confirmation dialog.

9. **Install leftovers.** `install-local.sh` keeps both a `Thermo-previous.app` copy and a `Thermo-replaced-<ts>.app` on every run, and `build-app.sh` accumulates `Build/Thermo-previous-*`. Prune these to the last one or two.

## Your question: IPv6 /64 keying and same-token session closing

**Not a ship blocker for a home LAN. I agree with your call.**
- Tokens are 256-bit and random, so brute force is infeasible no matter how the rate limiter keys addresses. The limiter is only defense in depth.
- The realistic LAN attack is denial of service on sharing (holding 4 pre-auth slots). Neither change prevents that.
- Not closing earlier sessions with the same token is justified by the CLI-alongside-app use. With 8 authenticated slots and 90 s idle expiry, a client would need more than 8 reconnects within 90 s to lock itself out. That is unlikely with two Macs.

Related environment risk: `ShareHub.local` rejects global IPv6 addresses (2000::/3). If a client ever reaches the host over a global address, the connection fails in a loop. RFC 6724 normally prefers `fe80` for `.local` names, so this probably won't happen on your network. If you ever see "Offline" on an IPv6-enabled network, check this first.

## Verification still owed

These are not claimed as working:
- **Root helper argument surface (`main.c`).** I could not review it. Because the helper runs through `sudo -n`, confirm the sudoers rule pins the exact argument vector (`--seconds * --control-stdin --aligned-boundaries --binary`) and not the binary path with arbitrary arguments. Also confirm the helper accepts no option that writes to a caller-chosen path.
- **Widget host fix on the installed build.** On the Studio, read the sandbox-local `Thermo-selection-systemSmall.json` and confirm `configuredHostID`, `resolvedHostID` and `renderedHostID` agree. Then repeat on the Mac mini, where the gallery hasn't been verified yet.
- **WidgetKit refresh cadence in practice.** Check `log stream --predicate 'subsystem == "com.apple.chronod"'` over a few hours to confirm roughly 30 min refreshes and no throttling.
- **Final performance and resource baseline after both reviews.** Not yet measured. Run it after P1-A and P1-B: app CPU and RSS idle, at 4 Hz local, and while serving one 4 Hz client, plus helper CPU. Rerun the 60 s stream test in both directions. Also run the P1-A selection-toggle test, which the existing stream test doesn't cover.
- **Local Network permission** after the final ad-hoc install, since the designated requirement is the cdhash.