**No confirmed P0. One P1 candidate to verify, plus a few P2s.**

### P1 candidate: inherited send timeout on the collector's stdout
`Sources/ThermoAgent/main.c` sets `SO_SNDTIMEO={1,0}` on `peer`, then `dup2(peer, STDOUT_FILENO)` in the child. Socket options belong to the socket, not the descriptor, so the collector inherits the 1 s send timeout. Any backpressure longer than 1 s (slow SSH tunnel, a stalled client UI, a sleeping laptop) makes `write()` return a short count or `-1/EAGAIN`.

- If thermo-trace treats that as fatal, the stream drops.
- If it retries without tracking partial writes, binary framing corrupts mid-frame.

**Fix:** before `fork()`, reset the timeout with `struct timeval zero={0,0}; setsockopt(peer,SOL_SOCKET,SO_SNDTIMEO,&zero,sizeof zero);` after sending `THRMT001`. Alternatively, confirm the collector's writer loops on partial writes and EAGAIN. If it already does, downgrade this to P2.

### P2s (none block release)
1. **`run()` read threads can outlive their descriptors.** If `group.wait(timeout:3)` expires, you close the read handles while reader threads may still be blocked in `read`. The fd numbers can then be reused by the next `run()`'s pipes, and a stale thread could steal bytes. That needs a grandchild holding the pipe open, which shouldn't happen with `ControlMaster=no`. Still, don't close while readers are live: skip the close on timeout, or close only after `group.wait` succeeds.
2. **Unused stdin `Pipe()` when `input==nil`.** It allocates two fds per call that live until deallocation. Create it only when `input` is set.
3. **`onboardingWindow` isn't cleared on cancel or close.** In `addHost`, nil it in `windowWillClose` or `cancelAction` via a callback. This only retains the controller.
4. **`install-local.sh` merges into the existing backup.** `ditto` into an existing `Thermo-previous.app` merges, so stale files accumulate. Use `rm -rf` before `ditto`.
5. **`ssh -G` runs without `common`.** That's fine for resolution, but the user's `ProxyJump` or `ProxyCommand` configuration can make `ssh-keyscan` (which ignores proxies) scan a different endpoint than ssh connects to. In that case it fails closed with `.hostKey`. Consider a clearer error message for that case.

### Checked, no issues found
- Runner identity guard and cancel ordering in `HostFormController`
- Fingerprint semaphore and the main-thread `approved` handoff
- Askpass: peer uid check, one-shot, constant-time nonce compare, unlink
- Master auth-method selection and broker stop after `-O check`
- Agent: lock fd inherited as fd 3, waitpid/close/unlock sequencing, the `poll` descriptor count when `client<0`, and BUSY/VERS/FAIL replies preceding any fork
- `install-collector.sh`: digest-before-chmod, `mv` after bootout, `plutil` lint, owner/mode recheck, sibling kickstart
- Invite validation: size cap, `validate()`, `hostID != clientID`
- Remote temp-dir cleanup `defer` with `allowCancelled`