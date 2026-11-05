# Thermo second review (Opus 5.5)

## Review 1: status

All items you listed check out against the code you pasted:

- **Installer:** zsh `-f` root and SSH, `ZERR`→43 split from sudo 1→42, kickstart of other per-UID agents, nullglob loop.
- **Agent:** exact-OS pin with 60 s retry, fixed collector argv, global flock, `SO_SNDTIMEO`.
- **History:** dirty-bin cache and 10 s prune.
- **Decoder:** slice plus one compaction.
- **Diagnostics:** 0600 plus umask 077.
- **SSH:** custom-port keyscan, cancellation-aware fingerprint wait.
- **Memory safety:** locked `ByteBuffer`, locked master detach.
- **Widgets:** same-host-ID check in `WidgetFiles.sample`, legacy entity kept, `machineID` wins.

I found no regressions in these areas. There is **no P0 left** in what you pasted.

## P1

**1. Cancel can still finish as success** (`HostForm.swift` `connectAction`, `Onboarding.swift` `perform`)
- After the last `check()`, the 18 s live probe runs and the function returns `.success` without checking again.
- If the user presses Cancel during "Checking live telemetry…", `onComplete` still runs. `importPeer` then silently adds the host after the window has closed.
- Fix: call `try check()` after `probe.stop()`. In the completion handler, ignore the result if `runner !== task`, which you already set to nil on cancel.

**2. A failed stdin write leaks the process and skips the timeout** (`Onboarding.swift` `run`)
- `try stdin.fileHandleForWriting.write(contentsOf:input)` throws before the deadline is scheduled and before `waitUntilExit`. The ssh process keeps running and nothing kills it.
- If remote ssh has already exited, the write raises **SIGPIPE**. An AppKit app does not ignore SIGPIPE by default, so this can terminate Thermo.
- Fix:
  - Call `signal(SIGPIPE, SIG_IGN)` once at startup. Alternatively, set `F_SETNOSIGPIPE` on the stdin pipe's write fd.
  - Schedule the deadline before writing.
  - Wrap the write in `do/catch` so it terminates the process and waits on failure.

## P2

**3. `coreHistory` can leave the caller waiting forever** (`Telemetry.swift`)
- `guard (0..<Int(count)).contains(core) else{return}` never calls `completion`.
- A remote history request for an out-of-range core (topology changed, or a bad client) gets no reply.
- Fix: call `completion(CoreHistory(core:core,bins:[]))` in the guard's else branch. Alternatively, have the caller send an error.

**4. Inconsistent clamp can drop the whole shared snapshot** (`publishShared`)
- In the selection loop, `rolling:` is not clamped with `min(Double(count), …)`, while the top-64 loop is clamped.
- `validate` rejects any `rolling > host.cores`, so one rounding overshoot turns into a dropped snapshot plus `sharedErrors`.
- Fix: apply the same clamp in both loops.

**5. Strict attribution sum can reject snapshots on a gap** (`SharedSnapshot.validate`)
- When `attributionIncluded && traceAvailable`, each core requires `sum == spanNS`.
- If `rolling.ledger` ever reports `covered < span` (a frame gap inside the 5 s window), every snapshot is rejected until the gap ages out.
- Fix: confirm the ledger always fills gaps with `unattributed`. If it does not, compare against `traceCoveredNS` instead.

**6. Widget selection reports are debug output in production** (`Widgets.swift` `entry`)
- Every snapshot and timeline call writes one or two JSON files into Caches. The count is bounded, but this is debug instrumentation.
- Fix: once the real-install test finishes, gate it behind a defaults flag or `#if DEBUG`.

**7. Install backups grow without bound** (`install-local.sh`)
- Each install adds `Thermo-previous.app` and `Thermo-replaced-<ts>.app` to `~/Library/Caches/ThermoBuildTests`. Remote onboarding runs this too.
- Fix: keep only the newest replaced copy, for example `ls -t … | tail -n +2 | xargs rm -rf`, or skip backups when `THERMO_HELPER_PREINSTALLED=1`.

**8. Root installer can be cut off mid-way** (`Onboarding.swift`)
- The root install command has a 120 s timeout. On a slow Mac, ditto, deep codesign and sudo can approach that limit.
- A SIGTERM to the mux client during `install-collector.sh` can leave the plist booted out but not yet bootstrapped. The binary moves themselves are atomic.
- Fix: raise the timeout to around 300 s, or have bootstrap ignore HUP/TERM during the root section.

**9. Agent replies OK before `fork`** (`ThermoAgent/main.c`)
- `reply(peer,"THRMT001")` is sent before `fork()`. If `fork` fails, the client sees a successful handshake followed by EOF and logs a generic recovery instead of a clear failure.
- Fix: send the reply in the parent after a successful fork, before `close(pipes[0])`. Alternatively, send `THRMFAIL` on failure.

**10. Temp file leak on early `mktemp` failure** (`install-collector.sh`)
- The `EXIT` trap is installed after all three `mktemp` calls. If the second or third fails, the earlier temp files stay behind (`$ROOT/.trace.*` or `/Library/LaunchDaemons/.thermo.*`).
- Fix: install the `EXIT` trap before the first `mktemp`, using `${TRACE_TMP:-}` and similar.

**11. Askpass nonce is readable by same-UID processes** (FYI, no change needed)
- Same-UID processes can read `THERMO_ASKPASS_NONCE` from the ssh child's environment (`KERN_PROCARGS2`).
- This is within the same-UID trust boundary, and the single-use socket in a 0700 mkdtemp directory limits exposure.
- Keep the code as it is, but don't describe it as protection against same-user processes.

## Worth verifying during the two-Mac test

- **`removeHost`:** `revoke{ finish() }` mutates main-thread state. Confirm that `RemotePeer.revoke` calls back on main.
- **Known-hosts edge case:** a `HostKeyAlias` in the user's `~/.ssh/config` would make the keyscanned known_hosts line not match. The result is a rejection rather than a bypass, so this is acceptable if you document it.
- **Hour rollover:** collector sessions end after 3600 s. Confirm that `scheduleSocketRetry` after a clean `socketEnded` doesn't apply a failure backoff. The code always calls `afterExit(failed:true)`, so the gap depends on `TraceRestartPolicy` resetting after accepted frames.