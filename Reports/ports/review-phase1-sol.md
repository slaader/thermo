# Thermo Windows/Linux port — independent phase 1 review

Reviewed 2026-11-11 at `d155d2e`, branch `feat/windows`, worktree `/Users/sgdovin/git/thermo-windows`.
Scope: commits `b26677d` and `d155d2e`, diff `e44ddf9..d155d2e -- ports Tools Docs/PORTS.md`.
Read the architecture, repository rules, update threat model, three phase reports, and the corresponding Swift reference paths. No source changes or commits were made.

**Result: 4 P1 and 6 P2 findings.** Findings below distinguish executed reproductions from static verification. Proposed regression tests have not been added.

## Verification and scope

- `cargo test --workspace`: **104 tests passed** on macOS.
- `Tools/gen-wire-fixtures.sh --build-only`, then `THERMO_REQUIRE_SWIFT=1 cargo test -p thermo-core --test swift_interop -- --nocapture`: passed. This explicitly required the Swift verification step rather than accepting its documented missing-tool skip.
- The harness contains the claimed **46 typed fixtures, 183 validation verdicts, 15 envelope cases, and 142 Foundation probes**. The Rust-to-Swift test also checks the accepted-file count; it is not merely checking an exit code. Compared model fields, required/optional decoding, reference-date handling, validators, framing, account derivation, and envelope verification with the Swift sources. No additional normal Swift-encoder interoperability failure was established.
- The custom TLS verifier hashes the exact leaf DER, requires the expected pin, extracts that same certificate's public key, and verifies rustls's TLS 1.3 CertificateVerify message using ring. Scheme/key/curve matching is restricted; TLS 1.2 verification fails; client and server configurations offer TLS 1.3 only. No pin/signature bypass was found. This conclusion comes from code inspection and the successful v1-certificate loopback test, not exhaustive adversarial TLS testing.
- Share-server inspection confirmed the private-address filter, framed-input caps, authentication gate, bounded output slots, blocking-pool PBKDF2 limit, hashed incoming-client tokens, and persisted revocation path. Saved outbound peer invites necessarily contain their bearer tokens; the Windows file-protection finding below therefore matters.
- Ran a benign Windows named-pipe probe over `ssh windows`, using a unique disposable pipe name and the client's exact access mask/flags. No Thermo service, driver, persistent pipe, or system setting was installed or changed. No complete Windows build, GUI-session test, privilege-escalation exploit, or pending-I/O fault-injection test was run.
- Ran an ad-hoc Rust executable against the existing `thermo-sys` library to reproduce findings 3 and 4. Both erroneous frames still pass `check_frame`.
- The app's simulated source, unwired host/account/update settings, service/GUI integration, and future Linux collectors are explicitly deferred phase work and are not reported as accidental omissions. The synthetic fixture frames do not validate the eventual real ETW-to-core conversion, epoch mapping, or frame alignment.

## Findings

### 1. P1 — Pipe clients permit a squatting server to impersonate them

**Where:** `ports/crates/thermo-service/src/win/pipe.rs:94` (`CreateFileW`, especially flags at line 100); server first-instance protection in `ports/crates/thermo-service/src/win/server.rs:308`.

**Effect:** The client opens the well-known name with only `FILE_FLAG_OVERLAPPED`; it neither limits SQOS nor authenticates the server. When the real collector is absent, another process can create that name, accept a client's hello, and receive an impersonation-level token. The legitimate server's DACL and `FILE_FLAG_FIRST_PIPE_INSTANCE` protect its existing instances/startup, but do not protect a client connecting to a pre-existing counterfeit pipe. This can cross an elevation boundary when an elevated client connects, subject to Windows's impersonation privilege rules. The Windows probe verified the exact opening flags yield `Impersonation`; adding `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION` yielded `Identification`. A privilege-escalation exploit was not attempted.

**Fix (minimal):** Add `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION` to every pipe-client open. The collector only queries identity, so it does not need permission to execute operations as the client. Before privileged requests are introduced, also authenticate the service endpoint.

**Test:** With the collector stopped, create a fake pipe under a test-specific name and connect using `PipeConn::open`. Read the hello and inspect the impersonation token: its level must be `Identification`, and a protected operation as the client must fail. Also retain the existing server-side squatting/DACL tests. See [CreateFileW SQOS flags](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-createfilew).

### 2. P1 — Timed-out pipe writes release memory before overlapped I/O completes

**Where:** `ports/crates/thermo-service/src/win/pipe.rs:158`–170 and `:181`–189; analogous outstanding-connect teardown in `ports/crates/thermo-service/src/win/server.rs:364`–381.

**Effect:** A non-reading client can force `WriteFile` to remain pending. On timeout, `write_all` calls `CancelIoEx` and immediately returns. Cancellation does not mean completion: the borrowed output buffer can then be dropped, and `write_ov`/its event can be freed while the kernel still references them. `PipeConn::drop` drains only the read operation. The listener similarly abandons its stack `OVERLAPPED` when shutdown interrupts a pending connect. These are memory-lifetime violations in the privileged collector, not just lost packets. Verified statically against the Windows API contract; a runtime memory-corruption reproduction was not attempted.

**Fix (minimal):** For every issued operation, retain its buffer, `OVERLAPPED`, event, and handle until completion is observed. On timeout/error/shutdown, cancel and drain with `GetOverlappedResult(..., TRUE)` before returning or destroying/reusing anything. Track pending writes as well as reads, and apply the same discipline to pending connects.

**Test:** Fill a test pipe without draining it, force a write timeout, then immediately release the packet and connection. Instrument completion ordering and assert completion precedes every buffer/OVERLAPPED release; repeat with service shutdown during `ConnectNamedPipe`. Run with Windows Application Verifier/page heap where available. [CancelIoEx explicitly requires waiting for completion before freeing or reusing OVERLAPPED](https://learn.microsoft.com/en-us/windows/win32/api/ioapiset/nf-ioapiset-cancelioex).

### 3. P1 — Nested ISR/DPC events charge interrupt work to the application

**Where:** `ports/crates/thermo-sys/src/trace/accounting.rs:259`–273; caller `ports/crates/thermo-sys/src/windows/trace.rs:356`–362.

**Effect:** `interval` irreversibly accounts the running thread up to an interval's start, then clips later intervals to `accounted`. DPC/ISR events describe completed intervals, so an ISR nested inside a DPC is delivered before the enclosing DPC completes. Reproduced: application running over `[0,250)` ms; DPC `[50,150)`, ISR `[100,110)`; deliver ISR, then DPC. Actual output is **application 200 ms, ISR 10 ms, DPC 40 ms**. Correct output is **application 150 ms, ISR 10 ms, DPC 90 ms**. The missing 50 ms of DPC is charged to the application, while `check_frame` still passes. This affects the supported optional `--dpc` path.

**Fix (minimal):** Keep open-frame interval ownership editable and overlay completed DPC/ISR intervals, preserving nested ISR ownership while replacing the underlying application charge. Do not irrevocably attribute the enclosing interval before its end event can arrive.

**Test:** Add the exact nested interval sequence above, plus nested intervals crossing a 250 ms boundary. Assert owner totals, not only that shares sum to the frame length.

### 4. P1 — ETW loss recovery retains attribution that is no longer verified

**Where:** `ports/crates/thermo-sys/src/trace/accounting.rs:289`–302; `ports/crates/thermo-sys/src/windows/trace.rs:310`–314, `:369`, and cached identity lookup at `:246`–265.

**Effect:** `lost()` assumes the loss occurred after each CPU's last delivered event and charges the old running owner through `last_ts`. A thread/process event can have advanced that timestamp after a missing context switch; it does not prove the old thread kept running. Reproduced: switch to A at 0, omit a switch A→B at 50 ms, observe a non-switch event at 100 ms, report loss, then switch B→idle at 200 ms and close at 250 ms. Output is **A 100 ms, unassigned 100 ms, idle 50 ms**: A receives time it did not run. The uncertain interval must instead lose attribution. Separately, both loss paths leave `threads`, `procs`, and `unresolvable` intact: if thread end/start events were lost during TID reuse, the next switches resolve the new thread through the old cached PID/birth and can keep charging the wrong application indefinitely. The accounting output was executed; identity-cache persistence was verified statically.

**Fix (minimal):** Treat loss as an attribution-epoch discontinuity: invalidate uncertain open-frame ownership and identity caches, reseed verified process/thread identities, and leave time unassigned until synchronization is restored. Restarting/reseeding the trace with an explicit unknown gap is a simpler safe first implementation. Do not infer a precise loss boundary from an unrelated delivered event.

**Test:** Add the executed sequence above and a consumer test that seeds TID→A, loses end/start events, reuses the TID for B, and resumes switches. Require uncertain time to be unassigned and all subsequently resolved work to use B's verified birth. Test both RT-loss notifications and increases in queried session-loss counters.

### 5. P2 — Windows sharing secrets inherit permissions without validation

**Where:** `ports/crates/thermo-core/src/private_files.rs:113`–143; `ports/crates/thermo-share/src/identity.rs:49`–62.

**Effect:** `PrivateDir::prepare` and the private-file permission helpers do nothing to Windows ACLs. A pre-existing or redirected sharing directory with broader inherited access is accepted, and accounts, outbound bearer tokens, and the TLS private key are written there. The default user profile usually supplies restrictive permissions, but the code neither establishes nor checks the architecture's promised user-only Sharing directory. The phase report acknowledges this TODO; an installer that does not yet exist cannot enforce it for today's library/server entry points. Verified statically; no assertion is made that the test PC's default APPDATA ACL is permissive.

**Fix (minimal):** Create/check a protected Windows DACL granting the intended user and SYSTEM (and explicitly chosen administrator access), including identity staging and existing secret files. Fail closed when private storage cannot be secured; do not depend solely on inherited parent permissions.

**Test:** In a disposable Windows test directory with a broad inheritable ACE, run `prepare`, save config/accounts, and generate the identity. Inspect effective ACLs and verify another ordinary SID cannot read the key/tokens or replace these files. Cover an already-existing directory and existing files.

### 6. P2 — Synchronous settings changes can deadlock the tray sampler

**Where:** `ports/app/src-tauri/src/main.rs:106`–124 and `:221`–224; `ports/app/src-tauri/src/tray.rs:193`–202.

**Effect:** The sampler holds `state.tray` while calling Tauri `set_icon`/`set_tooltip`. In the pinned Tauri 2.12.5 implementation these calls dispatch to the main thread and synchronously wait for its response (`run_item_main_thread!`, `rx.recv()`). The synchronous `set_settings` IPC command runs on that thread and waits for the same mutex. If settings arrive while a tray update is awaiting dispatch, the UI waits for the sampler and the sampler waits for the UI. Windows IPC dispatch and the blocking Tauri implementation were checked in the locally resolved dependency sources. This is static lock-cycle verification; the race was not reproduced in a GUI session.

**Fix (minimal):** Make `set_settings` asynchronous so its lock acquisition does not block the event loop. Prefer moving tray mutation onto the main thread, with no shared tray mutex held across a blocking main-thread dispatch; audit other future synchronous tray-lock users too.

**Test:** Add a deterministic barrier around the sampler's first main-thread tray dispatch, invoke a settings change during that interval, and require both operations to complete. Also stress repeated language/tray-visibility changes while sampling at 4 Hz on Windows.

### 7. P2 — Client event queues grow without bound behind slow consumers

**Where:** `ports/crates/thermo-share/src/client.rs:400`–401, `:604`–607, and `:702`–705.

**Effect:** Both `RemoteConnection` and `RemotePeer` use unbounded event channels. The network reader continues decoding and enqueueing whole snapshots regardless of whether the UI drains events; the peer then forwards them into another unbounded channel. A slow or abandoned consumer accumulates every historical snapshot, and a pinned server can accelerate that growth because the client does not enforce a snapshot cadence. Bounded server send slots and a 1 MiB per-frame cap do not bound the client's total retained memory. Verified statically.

**Fix (minimal):** Use a latest-value/watch slot for snapshots and bounded channels for control/history events. Apply backpressure or close on control overflow, and stop the peer when its downstream event receiver is gone.

**Test:** Keep a connected client/peer alive while deliberately not draining events and publish many valid snapshots. Assert retained snapshots/memory remain bounded and resuming consumption yields the newest snapshot rather than the whole backlog. Drop the event receiver and verify the connection is released.

### 8. P2 — A stalled TLS handshake prevents token peers from reconnecting

**Where:** `ports/crates/thermo-share/src/client.rs:140`–143 and `:350`–385; reconnect loop at `:746`–750.

**Effect:** Only TCP connect is timed out. `RemoteConnection::connect` awaits TLS indefinitely before entering its five-second ready timeout, and the reconnecting peer has no timer around that attempt. An endpoint that accepts TCP and never finishes TLS leaves the peer stuck with no offline/retry transition. `fetch_pin` and `login` have outer deadlines, but the saved-token connection path does not. Verified statically.

**Fix (minimal):** Put a finite deadline around the whole connect/TLS/hello/ready sequence (and bound writes), mapping expiry to `ClientError::Timeout` so the normal retry policy runs.

**Test:** Use a loopback TCP listener that accepts a socket and sends no TLS response. With paused Tokio time where supported, require `RemoteConnection::connect` to time out and `RemotePeer` to report offline and attempt again without any subscription command.

### 9. P2 — ETW startup errors leak the session and possibly its consumer

**Where:** `ports/crates/thermo-sys/src/windows/trace.rs:580`–636 and `:651`–694, after successful `StartTraceW` at `:540`–554.

**Effect:** Both thread spawns end in `?` before a `SchedulerTrace` object exists. If consumer-thread creation fails, the already-started kernel logger remains active. If flusher-thread creation fails, the consumer `JoinHandle` is dropped/detached while its kernel session and sink remain live; the service reports startup failure and clears demand, but collection continues. Registering the name for process-exit cleanup does not clean up an ordinary returned error. Verified statically; thread-spawn failure was not injected on the PC.

**Fix (minimal):** Establish an RAII startup guard immediately after `StartTraceW`; until ownership transfers to the completed `SchedulerTrace`, every error must stop the session, close/drain its consumer, and unregister the name.

**Test:** Inject failure independently at consumer and flusher spawn. Require an error, no live session, no running/detached consumer or sink callbacks, and an empty registry; then verify a subsequent normal start succeeds.

### 10. P2 — Continuous tracing retains every process owner for the whole session

**Where:** `ports/crates/thermo-sys/src/trace/accounting.rs:134`–141; process starts at `ports/crates/thermo-sys/src/windows/trace.rs:344`–351.

**Effect:** Every unique process birth is interned into `owners` and `owner_ids`, and neither collection is ever pruned. Process starts intern even processes that never contribute a closed frame; the consumer also never handles process-end events to retire `procs`. With a window or remote live viewer left open, trace demand can remain active indefinitely, so repeated builds/process churn cause permanent growth even though the output frames and UI history are bounded. PID reuse does not reclaim old interned births. Verified statically; a multi-day memory run was not performed.

**Fix (minimal):** Reclaim owner metadata after no running CPU, open frame, or live process references it, reusing internal IDs safely; retire process records on end. Alternatively, rotate attribution epochs at a bounded lifetime with an explicit unknown transition.

**Test:** Feed tens of thousands of unique start/end identities through many closed frames while keeping a small fixed live population. Expose test-only retained-owner counts and require them to return to a fixed bound after old frames close, preserving correct PID/birth identity for the surviving owners.

## Resolution

### 1. Pipe clients and a squatting server — fixed

Verified: `PipeConn::open` passed only `FILE_FLAG_OVERLAPPED`, so any server of the name received an impersonation-level token, and the client never checked who served the pipe. Reproduced on the PC with the test below: the level read back was `SecurityImpersonation` (2) and a file open performed as the client succeeded.

- **Fix:** every client open adds `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION` (`win::pipe::CLIENT_FLAGS`). The server only queries identity, and `client_user` still resolves from the identification token, verified live. The client also authenticates the endpoint before sending anything: the pipe object's **owner** must be LocalSystem or BUILTIN\Administrators (`endpoint::trusted_pipe_owner`, read with `GetSecurityInfo` through the handle's READ_CONTROL). The collector now sets that owner explicitly (`O:BAD:P(…)`, `endpoint::pipe_sddl`). Only a SYSTEM or elevated-administrator token can assign owner `BA`. An ordinary user, or a non-elevated administrator (whose Administrators group is deny-only), can only own a pipe as its own SID. Server-side first-instance and DACL protection are unchanged.
- **Tests:** `endpoint::tests::only_system_and_administrators_may_own_the_pipe` and `the_real_server_assigns_a_trusted_owner_and_no_pipe_instance_right` (both OS). On Windows: `win::pipe::tests::client_grants_the_server_identification_only` (a test server reads the hello, impersonates, and must see `SecurityIdentification` and `ERROR_BAD_IMPERSONATION_LEVEL` on a file open as the client), and `client_refuses_a_pipe_not_owned_by_system_or_administrators` (pipe owned by the user SID, refused before any byte is sent). Mutation check on the PC: without the SQOS flags the first test fails (level 2), and without the owner check the second fails.
- **Live:** a squatter started **non-elevated** (`runas /trustlevel:0x20000`, PowerShell `NamedPipeServerStream`) served a test pipe name. `pipe-client --pipe` refused it ("owned by S-1-5-21-…-1001, not SYSTEM or Administrators"), and the squatter saw a connection with 0 bytes from the client. Against the real `thermo-service --console`, both `pipe-client` and `pipe-client --restricted` connect as before.
- **Open:** privileged requests (phase 3 updates) still need authentication beyond "owner is an administrator" if a less-than-admin service account is ever used; the exact owner policy is documented in `crates/thermo-service/src/endpoint.rs`.

### 2. Overlapped I/O released before completion — fixed

Verified: on timeout `write_all` called `CancelIoEx` and returned immediately; the caller then dropped the packet, and a dropped `PipeConn` freed `write_ov`/the event. `Drop` drained only reads. `listen` abandoned the stack `OVERLAPPED` of a pending `ConnectNamedPipe` when `stop` was set.

- **Fix:** new OS-neutral `overlapped::await_completion`. On timeout, abort or a failed wait it cancels **and drains** (`GetOverlappedResult(.., TRUE)`), and it returns only after completion was observed. If completion cannot be confirmed (`Internal` still `STATUS_PENDING`) it returns `Unconfirmed`. `PipeConn` keeps the bytes of an issued write (`write_all` now takes `&Arc<Vec<u8>>` and holds a clone until completion), the OVERLAPPEDs, events and read buffer in one `ManuallyDrop<IoState>`. It is freed only when nothing is outstanding; a poisoned connection leaks it rather than freeing memory the kernel may still write. `Drop` cancels and drains a pending read. `finish_read` no longer clears `reading` on `ERROR_IO_INCOMPLETE`. The listener's connect goes through `server::wait_for_client`: on shutdown it cancels and drains, with a boxed `OVERLAPPED` that is leaked in the `Unconfirmed` case.
- **Tests:** `overlapped::tests::timed_out_operation_is_drained_before_returning` (the fake kernel completes a cancelled operation only on a blocking result; this fails for the phase 1 cancel-and-return sequence), plus `timeout_is_the_total_across_slices`, `aborted_operation_is_drained_before_returning` (the connect at shutdown), `completion_by_itself_…` and `unconfirmed_completion_is_reported`. On Windows: `win::pipe::tests::write_timeout_drains_before_releasing_buffers` (a 4 MiB write to a client that never reads, 4 KiB pipe buffer: `Timeout` after ≥ 290 ms; at return no operation owns the buffers, `write_all` no longer holds the bytes, then packet and connection are dropped at once), and `win::server::tests::shutdown_during_connect_drains_the_pending_connect` (stop after 300 ms → `Stopped`, the OVERLAPPED is completed before release). Honest note: the Windows write test also passes with the old cancel-and-return code, because NPFS completes a cancelled write synchronously inside `CancelIoEx` on this build. It guards the behaviour; the fail-first evidence is the fake-kernel test. Application Verifier was not run.

### 3. Nested ISR/DPC charged to the application — fixed

Verified with the review's sequence: application 200 ms, ISR 10 ms, DPC 40 ms (correct is 150/10/90). A second defect was found while testing the boundary case: an ISR whose end passes a frame boundary closed that frame by the per-CPU rule, before its enclosing DPC (which started earlier) arrived.

- **Fix (`trace::accounting`):** DPC/ISR intervals are overlays on the thread timeline. Each interval claims only the part of `[start, end)` that no earlier-reported (more deeply nested) interval claimed, and it moves that time from the thread that ran then (`seg_owner`/`seg_start`: since `seg_start`, all base time went to `seg_owner`) into the interval owner in the open frames (`transfer` preserves every frame's sum). Nothing is attributed irrevocably before the enclosing interval arrives. Frame closing per CPU now uses `settled`, the newest **non-interval** event: only DPC/ISR events can be logged inside a still-open DPC, so an interval reported later never starts before `settled`. The slack rule is unchanged. An interval that ends before the origin is pre-origin and not late, matching switches.
- **Tests:** `nested_isr_inside_dpc_keeps_both_intervals_off_the_application` (review sequence → 150/10/90), `nested_intervals_crossing_a_frame_boundary` (ISR [240, 260) inside DPC [200, 300): the frame does not close on the ISR alone; frame 0 = app 200 / DPC 40 / ISR 10, frame 1 = ISR 10 / DPC 40 / app 200), `several_nested_intervals_are_claimed_once`, and `fuzz_nested_intervals_keep_exact_totals` (6 interleaved CPU streams, 1 500 switches each, DPCs with nested ISRs straddling boundaries: invariant, 0 late, ISR and DPC totals equal exactly what was generated). All four fail before the fix; the existing `dpc_interval_is_carved_out_of_the_running_thread` is unchanged.
- **Live (`--dpc`):** pinload on CPU 7 + DPC/ISR on CPU 7 = 99.98 %; DPC/ISR are now separate from pinload (CPU 7 0.021 %, CPU 19 0.094 %, mean of all CPUs 0.033 %). Nested intervals are too rare on this machine for a visible difference from phase 1.

### 4. ETW loss keeps unverified attribution and identities — fixed

Verified with the review's sequence (A received 100 ms it did not run) and by inspection of the consumer's caches.

- **Fix:** a loss has an unknown position. `Accountant::lost` no longer extends the old owner to the newest delivered event: all **thread** attribution still in open frames becomes Unassigned (DPC/ISR intervals stay), and so does each CPU's time until its next context switch. Closed frames are never rewritten (they carry the cumulative `lost_events`). Identity handling moved into the OS-neutral `trace::attribution::Attributor`; the Windows consumer only decodes `EVENT_RECORD`s and provides a `Kernel` for live lookups. A loss, whether an RT lost-event notification or an increase in the queried `EventsLost` / `RealTimeBuffersLost` counters, also clears the thread→PID, PID→owner, ended-process and unresolvable caches. Every identity is then re-verified from the live kernel on first use (`OpenThread`/`GetProcessIdOfThread`, creation time, PID-reuse-guarded name), so a reused TID resolves through the new process's birth. This is lazy re-verification rather than a full restart: no snapshot at the moment of the loss, and no session restart.
- **Tests:** `loss_does_not_extend_the_old_owner_to_an_unrelated_event` (review sequence: A 0, Unassigned 200, Idle 50) and `loss_unassigns_thread_time_already_accounted_into_open_frames`. `lost_events_reduce_coverage_not_increase_idle` was updated: an observe after a loss no longer proves idle. Attribution tests: `rt_loss_notification_invalidates_identity_caches` and `session_loss_counter_increase_invalidates_identity_caches` (TID 100 seeded for A; its end/start events are lost and the TID is reused by B; uncertain time is Unassigned, B gets exactly its 100 ms under B's birth, one cache reset; with cache invalidation mutated out, A gets the 100 ms).
- **Live:** 0 losses in every run, so no reset happened (`identity_cache_resets` = 0 is now reported in the trace summary). A real loss was not provoked.

### 5. Windows sharing secrets — fixed

Verified: `PrivateDir::prepare` and both identity `chmod600` helpers were no-ops on Windows; nothing checked or set a DACL, and loading never looked at file permissions (the Mac's directory 0700 is what protects its files; on Windows `Bypass traverse checking` means a directory ACL does not protect a file that carries its own broader ACL).

- **Fix:** `thermo-core::private_files` gains `ensure_private_dir`, `ensure_private_file`, `is_private` (Unix: chmod 0700/0600 exactly like the Mac; Windows: check → repair → re-check, fail closed). Windows private = owner is the current token user, DACL **protected** (no inherited entries), allow entries only for the current user and SYSTEM (full control; inheritable on directories). Administrators are deliberately not granted: the Mac's 0700/0600 does not give the admin group access either; SYSTEM (= root) and an administrator's take-ownership privilege cover recovery. Applied to: the Sharing directory on every `prepare` (each save / account change), `config.json` and `accounts.json` before every read and on every atomic write (the temporary file is protected *before* the data is written; rename keeps its DACL), the identity staging folder (before key generation), `identity-v4`, `key.pem` and `cert.der` on create and on every load. A repair that fails, or one that leaves anything foreign, is `PermissionDenied` and nothing is read or written.
- **Tests:** `private_files::tests::broad_existing_directory_and_files_are_made_private` (both platforms: pre-existing directory and files under a parent granting `BUILTIN\Users (OI)(CI)F` / mode 0777 are repaired on load/save, later files are private by inheritance; fails before on both platforms), `failed_repair_refuses_load_and_save` (Windows, fail-injection point `win::FAIL_REPAIR`: load, save and account change are refused, nothing written), `unrepairable_secret_file_is_refused` (Windows, `OWNER RIGHTS` entry removing the owner's implicit WRITE_DAC: refused, or — on an elevated token, as on the test PC — repaired before reading), `identity::tests::identity_in_a_broad_directory_is_made_private` (fresh and copied-in identity).
- **Windows evidence (`icacls`, D:\ test directory, `serve` example with the directory argument as override):** under a parent with `BUILTIN\Users:(OI)(CI)F` + the D:\ default `Authenticated Users:(M)`, a fresh Sharing directory shows only `WIN\sgdov:(OI)(CI)(F)` + `NT AUTHORITY\SYSTEM:(OI)(CI)(F)`, every secret `WIN\sgdov:(F)` + `SYSTEM:(F)` without `(I)`; after `icacls /reset /T` (all files back to the broad inherited ACL) the next start repaired the directory, `config.json`, `identity-v4`, `key.pem`, `cert.der` to the same two entries (`accounts.json`, not read in that 1 s run, is user + SYSTEM by inheritance from the repaired directory and gets its protected DACL on its next read). The user's real `%APPDATA%\Thermo` was not touched.
- Not covered: the `History` sibling directory (minute files, no secrets) keeps inherited permissions; the elevated-token case shows an elevated process repairs files a plain user could not (the owner of files an elevated admin creates is `BUILTIN\Administrators`; the check re-owns them to the user).

### 6. Synchronous settings changes vs. the tray sampler — fixed

Verified in tauri 2.12.5: `TrayIcon::set_icon`/`set_tooltip`/`set_visible` use `run_item_main_thread!` (dispatch + `rx.recv()`), so the sampler waited for the main thread while holding `state.tray`, and the synchronous `set_settings` (main thread) waited for `state.tray`. Other locks the sampler holds (`source`, `subscribers`, `settings`) are not held across a waiting call (`Channel::send` → `eval` is fire-and-forget without the `tracing` feature).

- **Fix:** the sampler only renders: `tray::TrayRenderer` (pure, no Tauri calls) produces a `TrayUpdate` that `TrayShared::sample` merges into a one-slot mailbox; only when the slot was empty does the sampler post one `run_on_main_thread` task, which takes the merged newest pixels/tooltips and applies them to the `Tray` handles inline. `state.tray` is now locked **only on the main thread**. `set_settings` is `async` (off the event loop), resets the renderer and posts the tray menu/visibility and glass changes to the main thread; nothing waits for it. Diagnostics read counters from the renderer, not the tray.
- **Tests:** `tray::tests::sampler_and_settings_never_wait_for_the_main_thread` (fake event loop blocked while holding the tray; 12 samples at 4 Hz content and a settings change must finish without it, exactly one coalesced task queued, the tray then shows what a fresh renderer makes of the newest frame, in English), `harness_detects_the_old_lock_across_dispatch_pattern` (negative control: the phase 1 lock-across-waiting-dispatch pattern is detected as a deadlock by the same harness), `repeated_settings_changes_while_sampling` (400 samples with language/icon-variant/visibility changes every 7, main thread also holding the tray; never more than one queued task), `updates_merge_newest_wins`.
- **Windows:** `npx tauri build --debug` builds (exe + both MSIs); the debug exe ran 30 s with `--background` in the SSH session: 3 tray icons created, 121 samples (4 Hz), 363 renders, 209 icon updates applied through the main-thread mailbox, no stall. **Not tested:** a real settings change through the WebView IPC — WebView2 still fails in this session (`0x80070578`), so the command path is covered by the harness only.

### 7. Unbounded client event queues — fixed

Verified: both channels were `unbounded_channel`; the reader enqueued every validated snapshot; a dropped peer receiver only made `send` fail silently, so the peer kept its connection.

- **Fix (mirrors the Mac's `pendingDelivery` + one scheduled delivery):** an internal `EventQueue` replaces both channels. It keeps **one replaceable latest snapshot** (the one being handled by the consumer is the one in flight; age is advanced to the delivery time, as the Mac computes age on delivery), one replaceable peer state (`Connected`/`Offline`), at most `EVENT_QUEUE_LIMIT` = 16 other events (history, pong, revoke replies), plus the final ones (denied, closed, signed out). Control overflow closes the connection (`event queue full`) or stops the peer — never grows. `RemotePeer::start` returns `PeerEvents` (`recv()`, `queued()`); dropping it stops the peer (it says `bye`). `RemoteConnection::queued_events()` added.
- **Tests:** `client::tests::event_queue_is_bounded` (10 000 snapshots → 1, overflow refused, close still delivered last), `peer_state_is_replaceable_and_receiver_drop_is_seen`; loopback `slow_consumer_keeps_only_the_latest_snapshot` (300 snapshots to a non-reading connection: ≤ 1 queued, draining yields only sequence 300 with its waited age), `peer_events_are_bounded_and_dropping_them_stops_the_peer` (≤ 2 queued, only the newest snapshot, dropping the receiver ends the host's session within 3 s while snapshots keep flowing, and it does not reconnect). Mutation checks: disabling replacement / receiver-gone fails these tests.

### 8. Stalled TLS handshake wedges token peers — fixed

Verified: only `TcpStream::connect` had a timeout; `RemoteConnection::connect` awaited the TLS handshake and the hello write without a deadline, and `peer_loop` raced it only against commands. Also the post-disconnect backoff `sleep` ignored commands (stop delayed up to 30 s).

- **Fix:** `CONNECT_DEADLINE` (5 s, the Mac's `ready` deadline from connection start) around the whole TCP + TLS + hello + ready sequence → `ClientError::Timeout` → `Offline` → normal 1 → 30 s retry. Every client write (`send`) is bounded by `WRITE_TIMEOUT` (5 s, the server's send timeout). One offline wait for both failure paths that answers stop and requests immediately (a request is answered None and no longer cuts the backoff short; a subscribe change reconnects at once, as before). `RemoteConnection::connect_within` takes another deadline.
- **Test:** loopback `stalled_tls_handshake_times_out_and_peer_retries`: a TCP listener that accepts and never answers; `connect` returns `Timeout` after ≥ 4.5 s (hung forever before), the peer reports `Offline { "timed out", retry 1 }` and opens a further TCP connection with no command sent.
- Paused Tokio time was not used: with real loopback sockets auto-advance can fire the deadline before the connect completes; the test uses real time (~6 s).

### 9. ETW startup errors leak the session — fixed

Verified: after a successful `StartTraceW`, both spawns returned with `?`. A failed consumer spawn left the kernel logger running; a failed flusher spawn detached the consumer, which kept delivering frames into the sink. The OpenTrace-timeout path also did not unregister the name.

- **Fix:** a `StartGuard` takes ownership right after `StartTraceW` (and the registry entry). Until `SchedulerTrace` takes over, every early return runs the same `shutdown` as `stop()`: flusher joined, session stopped by handle (falling back to the name), consumer joined (`CloseTrace` after 3 s), name unregistered. Spawns go through `spawn_thread`, which has a test-only fault-injection list (`FAIL_SPAWN`, keyed by session and thread name).
- **Test (Windows, elevated):** `windows::trace::tests::startup_failure_after_start_trace_leaves_no_session` injects a failure at the consumer spawn and then at the flusher spawn. Each requires an error, no live session (`ControlTrace(QUERY)`), no registry entry, and no sink callback during the 1.2 s after the error; then a normal start with the same name must produce a frame and stop cleanly. Mutation check on the PC: with the guard disarmed the test fails and the session stays running (it was then stopped by name).
- **Found on the way (not fixed):** every Thermo session uses the same `SESSION_GUID`. A second Thermo session under another name (for example `thermo-probe --trace` while the service traces) fails with 183 `ERROR_ALREADY_EXISTS`, and the stop-by-name recovery cannot clear it. That is harmless for one service per machine, but worth deriving the GUID from the name in phase 2.

### 10. Owner metadata retained for the whole session — fixed

Verified: `owners`/`owner_ids` only grew; Process End events were not handled at all.

- **Fix:** `Accountant::collect_owners(pinned)` reclaims every owner not referenced by a CPU's running/segment owner, an open frame or a caller-pinned id; freed ids go on a free list that `intern` reuses. Closed frames carry their own copies of owners (per-frame interning), so nothing already emitted can change. The attributor handles Process End: the record moves to `ended` for a 500 ms grace (above the 350 ms slack), so switches of the last threads still in other CPUs' buffers resolve correctly. It pins the live and ended processes plus System, and collects owners after every closed-frame batch. `unresolvable` is bounded (16 384). New summary fields: `processes_retired`, `owners_reclaimed`, `owners_retained`, `identity_cache_resets`.
- **Tests:** `trace::attribution::tests::process_churn_keeps_owner_metadata_bounded` (30 000 unique short-lived processes at 1 000/s with reused PIDs, 8 live processes, about 120 frames): the peak stays under 1 500 retained owners while churning and returns to exactly 4 specials + System + 8. That would be 30 013 without the fix (mutation check). The survivors keep their `(pid, birth)` and names. Also `ended_process_stays_resolvable_for_reordered_switches` and `accounting::tests::owner_ids_are_reclaimed_only_when_unreferenced` (no reuse while running or in an open frame; a reused id names the new identity in later frames only).
- **Live:** on the busy PC (about 100 processes retired per 20 s), 92–98 owners were reclaimed per 20 s run and the retained count stayed flat at 323–329 across all runs.

### Verification (findings 1–4, 9, 10)

- macOS: `cargo test -p thermo-sys -p thermo-service` → **54 passed** (thermo-sys 42, thermo-service 12), up from 36. `cargo clippy … --all-targets -- -D warnings` is clean.
- Windows (PC, elevated SSH, clean rebuild of both crates): **59 passed** (thermo-sys 43, thermo-service 16), none skipped; the same counts with `--release`. Clippy `-D warnings` is clean, and the release build (bins + examples) is OK.
- Live checks, the overhead comparison against `d155d2e` built side by side, and session cleanup: see [phase1-windows-collectors.md, "Review round 1"](phase1-windows-collectors.md#review-round-1-2026-11-11-findings-14-9-10). Every test-started ETW session was stopped; `logman query -ets` shows no Thermo session at the end, and no test process is left.
