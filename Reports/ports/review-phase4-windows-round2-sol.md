# Windows phase 4 parity — round-2 independent review

Reviewed **4c98913**, `git diff dc46ef8...4c98913`, on
`review/windows-phase4-round2`, 2026-11-13. Read the canonical
`/Users/sgdovin/git/thermo/AGENTS.md`, round-1 report, fixes, mapping table and Windows runbook.

**Result: 1 P1 + 3 P2 additional findings (7–10).** Findings 1 and 5 are only partially
closed; the specific defects in 2, 3, 4 and 6 are closed by source inspection. This is not Windows
runtime sign-off. No Windows-only code was compiled or executed, no installation was performed,
and no Windows PC, NAS, other machine or other agent was accessed. Only this report is committed.

## Status of round-1 findings

| Finding | Status | Assessment |
| --- | --- | --- |
| 1 — UAC executes potentially user-writable Thermo | **Partially** | Normal development/copied builds refuse. The registered installed image, install directory and Program Files directory are checked for trusted ownership, writable ACEs and final-component reparse points. The unchecked ancestors and path-based launch still permit the conditional substitution in finding 7. |
| 2 — elevated sharing app can quit elevated same-user targets | **Closed** | `control::owner` reads SID and integrity from the target token on a birth-verified handle; `decide` requires the same nonempty SID and `elevated == Some(false)`. Missing token/integrity information refuses. High/system integrity refuses independently of the sharing app's own elevation. |
| 3 — updater runner/recovery names omitted | **Closed** | The recovery name and exact runner-name family are recognized by the common policy. The producer shares `RUNNER_PREFIX`; the layout test checks generated IDs. Local menus, remote decisions and helper name-policy checks use it. Finding 10 concerns failure to obtain a name, rather than another omitted executable name. |
| 4 — exited process object counted as running | **Closed** | `open_same` requests `SYNCHRONIZE`, tests the verified handle's signal, and reports `Gone`; denied actions re-check that handle. The query-only fallback checks exit code and live PID/birth, including 259. Native retained-handle tests were added but remain unrun. |
| 5 — automatic/inbound update bypasses remote-first round | **Partially** | Once a center round owns `Reservation`, scheduled and inbound operations cannot acquire it. Acquisition is atomic and ordinary early returns release it. The handoff relies on mutable presentation state that an unreserved center check can overwrite (8), and a failed inbound job can leave busy latched (9). |
| 6 — UAC helper never enables debug privilege | **Closed** | The one-action helper now enables its existing `SeDebugPrivilege`, checks `ERROR_NOT_ALL_ASSIGNED`, and distinguishes denied-with-privilege (6) from unavailable privilege (8). Token handles are owned. Actual restrictive-DACL/two-account/UAC behavior is still untested; diagnostic and contract notes below also apply. |

“Closed” above describes the particular round-1 defect, not a claim that every error path in that
area is correct. The new critical-process query closes the earlier name-list-only critical-process
concern: Close, Terminate and Suspend require a successful noncritical answer on the action handle;
Resume omits that query. `LogonUI.exe` is now refused by name.

## 7. P1 — The trusted launch-path check stops before the replaceable ancestors

**Where:** `ports/app/src-tauri/src/process.rs:253–283,298`;
`ports/crates/thermo-sys/src/windows/control.rs:720–729,758–780`;
`ports/crates/thermo-service/src/update/acl.rs:319–341,407–408`.

**Effect:** Checking only the executable, `Thermo` and the registered Program Files directory does
not prove that their pathname cannot be replaced. For example, let the registered Program Files
directory be `D:\UserOwned\ProtectedPF`, with a genuine Thermo and trusted owner/DACL on all three
checked objects. If `D:\UserOwned` is user-owned, its owner can give themselves delete-child access
and rename `ProtectedPF`. The current checks accept this configuration. After the final check, an
attacker can rename that tree and substitute a tree containing a marker executable at the original
path. `ShellExecuteExW` subsequently resolves that pathname and elevates the replacement after UAC
approval. A replaceable ancestor can also be substituted with a junction at that point.

The ACL function opens with `FILE_SHARE_DELETE` as well as read/write sharing and drops its handle
before returning. No checked-object/ancestor handles survive through the shell launch. Canonicalizing
the running path once does not pin future resolution. Static reparse checks of the three final
components do not protect an omitted parent against a later swap.

This is a **conditional remaining instance of finding 1**, not a demonstrated bypass of a normal
MSI install under an intact `C:\Program Files` tree. It requires a replaceable ancestor of the
registered location; no ordinary user's ability to change the default HKLM values is assumed.
The pure production `elevation_target` accepts the example pathname in a Mac probe; Windows ACLs,
the rename and elevated execution were not simulated or run. Microsoft documents that a rename can
be authorized by delete-child permission on the parent, independently of DELETE on the child:
[DeleteFileW remarks](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-deletefilew).

The related registry assertion is also unchecked: `installed_locations` only reads values.
HKLM is not itself proof that these particular keys have trusted owners/DACLs. An altered or
delegated key can select an unsafe location, although writable values **alone** do not defeat the
three file ACL checks. Registry security is per key:
[Registry key security](https://learn.microsoft.com/en-us/windows/win32/sysinfo/registry-key-security-and-access-rights).

**Fix (minimal):** Establish the trusted registry source and a protected, non-reparse directory
chain through a trusted volume/root, including every ancestor above Program Files. Refuse an
unverifiable, non-admin-owned or replaceable parent. Retain handles that prevent rename/replacement
and conflicting writes through launch, rather than returning only a pathname after isolated checks.
Retain the fixed working directory and refusal of portable/development copies.

**Test:** In an isolated Windows fixture, place trusted executable/install/Program Files objects
beneath a user-owned parent; refuse before UAC. Inject a barrier after the last ACL check and attempt
ancestor rename/junction substitution, asserting that the marker never runs elevated. Cover a
writable registry key, intermediate reparse point, file/directory ACL query failure and a positive
normal-install case. The existing Mac string-comparison test proves none of these properties.

## 8. P2 — An unreserved center check can erase the active-install state

**Where:** `ports/app/src-tauri/src/center.rs:123–142,326,441–444`;
`ports/app/src-tauri/src/updates.rs:100–106,179–195,207–226,306–318`.

**Effect:** The center's feed check does not own `Reservation`. Its preceding `busy()` observation
is unlocked, and after 60 seconds it calls `center_check` even if still busy. That check calls the
shared `check()`, which unconditionally writes Checking and then Available/Idle/Error over Updating.
The new reservation handoff assumes Updating survives after `install()` returns Started.

One possible interleaving is:

1. The center-opening worker observes `!busy()`, then is delayed before `center_check()`.
2. The scheduler acquires the operation, checks the feed, and enters `install()` (Updating).
3. The center check runs without reserving and finishes with Available, overwriting Updating while
   the scheduler's apply is still in progress.
4. Apply returns Started and the scheduled reservation drops. A local transaction is accepted, but
   the app's state is Available, so `reserve("update center")` now succeeds.
5. The user starts a remote-only round; the already-started local runner can quit Thermo before its
   peer replies arrive. The round should have been refused as busy.

The backend transaction lock can refuse a second installer; it does not prevent this lost
remote-first round. The underlying unreserved UI-state writer predates the fix, but the new
exclusion/handoff is incomplete in its presence. A scratch Mac harness using the production
`check`, `reserve`, `busy` and Drop bodies, with a fake check response and install-state injection,
confirmed that Updating is overwritten and the second reservation is admitted. No native install
or actual Tauri center round was run.

**Fix (minimal):** Reserve the center feed check atomically, or separate feed-check presentation
from authoritative operation/install state so a check cannot clear an active installation. Keep
ownership of an accepted local run until completion/process exit; do not derive it solely from a
UI enum that unrelated checks write. Recheck/reserve after the center's wait instead of falling
through after the deadline.

**Test:** A Mac-testable barrier after the center's last `busy()` observation should let a scheduled
check/install win; then finish the older center check while apply is held. Release apply as Started
without simulating app exit. A center round and inbound update must still answer busy, and no peer
requests may start. Also test a center check exceeding the 60-second wait. The current reservation
unit test never starts a center feed check or exercises the handoff to Updating.

## 9. P2 — A failed inbound update leaves the app busy after its reservation is released

**Where:** `ports/app/src-tauri/src/updates.rs:100–103,366–372`;
`ports/crates/thermo-service/src/update/client.rs:1008–1012`.

**Effect:** `remote()` sets Updating and starts a job whose return type is `()`. The production job
only logs an `apply` error; it never informs the monitor of failure, Nothing, or a started run's
eventual result. A download/verification failure, a changed confirmed feed or service refusal before
the app is quit therefore returns from the job and drops `Reservation`, while Updating stays set.
Subsequent inbound requests still answer busy, the scheduler skips every check, and the new
`reserve` gate refuses center rounds until this app is restarted. Opening the center normally sees
Updating and reports an install already running; it does not recover the state.

The stale Updating assignment existed in round 1; **the new center reservation inherits that stale
state as an authoritative veto**. This is not an on-disk reservation surviving a process crash.
In a scratch Mac harness with the production `remote`, reservation and busy bodies and a completed
fake job, the reservation became free, the state stayed Updating, the next remote request answered
Busy, and the center could not reserve. The real Windows download failure was not executed.

The local `install()` completion waiter also leaves Updating unchanged if `client::wait` itself
returns an error/timeout (`updates.rs:218–224`); reconcile that terminal path as part of this fix.

**Fix (minimal):** Give the inbound job a typed outcome or use the app's monitored install path.
Clear/report failure and Nothing, and monitor Started through a result or a bounded recovery/error
transition. Reconcile service status after job/wait failure before allowing another install; simply
clearing busy unconditionally after Started would reopen the overlap in finding 8.

**Test:** Inject apply error and Nothing after the initial Started reply; assert the job releases
ownership, publishes a terminal state, and permits a retry/center round when no backend run exists.
For Started, keep busy through completion; cover runner failure before UpdateQuit, wait error and
timeout. These orchestration tests can run on macOS with a fake client. The existing test covers
only acquisition, rejection while held and explicit Drop.

## 10. P2 — An unreadable process-name check permits the elevated action

**Where:** `ports/app/src-tauri/src/process.rs:174–185,209,354–367`;
`ports/crates/thermo-sys/src/windows/control.rs:194–196`.

**Effect:** `refused_now` returns `None` both for a known allowed name and when `entry()` cannot
obtain a snapshot/entry. Callers interpret both as permission. In the helper, the earlier `alive`
check can succeed on a process handle while the separate subsequent snapshot fails. The helper
then enables debug privilege and calls `act`; that function checks birth and critical status, but
not the Thermo name policy. A noncritical updater/recovery process can consequently be terminated
or suspended when its mandatory self-protection check could not be answered.

This fail-open behavior predates the fixes, but is newly consequential with enabled debug access
to other-account/SYSTEM processes and remains outside the updater-name regression tests. It is
not an assertion that `IsProcessCritical` itself fails open. A scratch Mac fault-injection harness
using the unmodified production `refused_now` and `helper_act` bodies, with alive=true, unavailable
entry and an allowed action stub, reached debug enablement and the action and returned DONE.
No real process was touched.

**Fix (minimal):** Distinguish allowed, refused, gone and unreadable verification. An unreadable
name must fail/refuse before debug enablement and before any action. Prefer deriving the verified
image/name policy from the pinned action process handle and keeping that identity through use.
Apply the same fail-closed rule to the unelevated local path.

**Test:** Inject snapshot/query failure specifically after successful liveness verification for an
updater runner. Assert that neither privilege enablement nor Close/Terminate/Suspend/Resume is
reached. Include a known-allowed ordinary process and known-protected names as positive/negative
controls. This control-flow fault injection can run on macOS; an actual SYSTEM runner is unnecessary.

## Likely compile/runtime issues on Windows and outstanding native checks

- **No definite new Windows compile error found.** Checked the new calls against cached
  `windows` 0.62.2 projections and enabled Cargo features: `IsProcessCritical`, token integrity/SID
  access, privilege structs/functions, COM HRESULT handling and the changed `run_elevated` signature.
  Mac compilation excludes these branches. A native app/service/test build and WiX/ICE checks remain
  mandatory before release; no Windows compiler result is inferred from the 318 Mac tests.
- The retained-handle regression test is now structurally appropriate, including exit 259. Its
  fixed 200 ms startup sleep versus the child's 800 ms lifetime can still be flaky under a loaded
  test host; use a readiness/exit barrier. It exercises the synchronize path, not a forced
  query-only fallback, wait failure or denied-action-after-exit interleaving.
- The integrity buffer has 8-byte alignment, a bounded allocation, checks the second API call, and
  reads the final subauthority of an OS-returned mandatory-label SID. Unknown integrity refuses.
  Native medium/high/system and unreadable-token cases are still required; comparing a same-token
  child to `own_elevated()` is not the full elevated-server/remote-target matrix.
- `IsProcessCritical` accepts the query-limited right included by `open_same`; no extra
  PROCESS_QUERY_INFORMATION requirement was found. Query failure maps to Critical/refused, and
  Resume remains available at this OS-action layer. Use injected critical=true/false/error tests
  and harmless own children; never validate protection by killing a real critical process.
  [IsProcessCritical contract](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-isprocesscritical).
- `AdjustTokenPrivileges` can succeed while reporting `ERROR_NOT_ALL_ASSIGNED`; the implementation
  checks that separately, consistent with the
  [Microsoft example](https://learn.microsoft.com/en-us/windows/win32/secauthz/enabling-and-disabling-privileges-in-c--).
  The helper currently maps **any** `Privilege::Failed` followed by Denied to code 8 too, although
  its text claims policy did not grant the privilege. Preserve that API/query error as failure 7
  rather than misdiagnosing it as NotHeld. This is a diagnostic follow-up, separate from the
  security/control-flow findings above.
- **Exit-code documentation:** the new 8 and the revised meaning of 6 are recorded at
  `Reports/ports/phase4-windows-parity.md:81–83`, the existing helper contract description, and
  implemented by the caller. They are absent from the canonical `Docs/CLI.md` exit-code reference;
  add a separately scoped `Thermo.exe --process-action` table there (0/2/3/4/5/6/7/8), or an explicit
  link to its authoritative contract, as required by the repo's exit-code rule. Do not conflate
  helper codes 3–5 with the `thermo.exe` CLI's different meanings. The string-only helper-outcome
  test does not validate exit selection or contract documentation.
- The installed-path protections need actual default-install ACL inspection, protected-parent and
  reparse/rename fault tests, and a real UAC launch. COM initialization now has balanced cleanup for
  successful/S_FALSE initialization and `lpDirectory` is fixed; shell errors and actual dialog
  behavior remain untested. Ordinary own-user End Task/Force End/Suspend/Resume must still pass
  native tests, including retained process objects, UIPI and non-windowed children.
- No new fault-injection cases were added to `Tools/test-update-sim.py` in this fix range. The new
  unit tests are useful policy checks, but do not meet the behavioral coverage implied by the
  report's six-finding mapping or the repo's review-round simulation convention. Add the relevant
  fake-client/failure cases alongside native runbook steps; the offline PC does not prevent the
  Mac-testable orchestration/error-path coverage described in 8–10.

## Checked and fine

- The new reservation mutex is held briefly; the reservation value itself owns no mutex guard.
  Reviewed lock order: reserve takes OPERATION then reads MONITOR.state; state setters release
  MONITOR.state before notifications, and no reverse held-lock path was found. Center peers run
  outside the operation mutex. Normal remote-only/no-manifest/error paths release their value,
  unwinding drops it, and process exit resets the in-memory static. No disk lock or reservation
  survives an app crash. Findings 8–9 concern authoritative state, not a demonstrated mutex deadlock.
- While a center round actually holds its reservation, inbound acquisition fails and the scheduler
  cannot install. Every peer request has a 45-second timeout and all join handles are awaited before
  that round's local install. Fixed build/hash confirmation is preserved.
- On the three objects it does inspect, `admin_only` rejects untrusted owners, null DACLs, relevant
  nontrusted allow-write ACEs, unknown ACE types, query failures and final-component reparse points.
  Inherit-only templates are excluded deliberately. Handles/security-descriptor allocations have
  cleanup paths. Registry reads use HKLM, not caller environment or HKCU. These improvements fix the
  simple portable-build case even though they do not establish the full chain in finding 7.
- Hardlinks are not rejected by `admin_only`, but are aliases of the same file and security, not
  independent user-writable copies. No hardlink-only bypass of an intact trusted file and protected
  ancestor chain was established; do not equate link count >1 with a demonstrated escalation.
  [Hard links and junctions](https://learn.microsoft.com/en-us/windows/win32/fileio/hard-links-and-junctions).
- Remote PID/birth validation, own-SID equality, off-by-default opt-in, authentication, throttle and
  quit/forceQuit-only protocol remain intact. No remote UAC route or collector process-action API
  was introduced. High/system-integrity targets and unreadable integrity are refused by policy;
  normal medium-integrity same-user targets still pass that policy. Windows high versus medium
  semantics agree with [Mandatory Integrity Control](https://learn.microsoft.com/en-us/windows/win32/secauthz/mandatory-integrity-control).
- Recovery/runner matching is case-insensitive, strips one `.exe`, bounds IDs to the producer's
  accepted characters/length and rejects misleading suffixes/substrings. Mac protected names are
  unchanged. Critical checks are on the handle used for the dangerous action, with birth/liveness
  checked before use; newly added token/process handles are owned and dropped.
- Mac source changes are confined to Windows-host wording and recognition of noWindow. Default
  Mac summary/confirmation paths retain their existing wording and behavior. The targeted Swift
  tests pass, and the Swift test build compiled the Thermo app sources. No macOS process-action or
  updater implementation changed in this range.

## Verification on this Mac

- `Tools/gen-wire-fixtures.sh --build-only`, then
  `THERMO_REQUIRE_SWIFT=1 cargo test --workspace --offline` from `ports`: **318 passed**, including
  the required Swift interoperability test. Windows integration-test binary: **0 tests** on Mac.
- `swift test --scratch-path /tmp/thermo-review-phase4-r2-spm --filter
  'ThermoCoreTests.(RemoteProcessControlTests|UpdatePlanTests)'`: **18 passed**.
- `cargo clippy --workspace --all-targets --offline -- -D warnings`, `cargo fmt --check` and
  `git diff --check`: passed. Existing `update-sim` example output-name collision warning remains;
  fixture Swift reports an unmutated variable, and the Swift dev build warns about its ungenerated
  ExpectedHelper header. None is a new Windows compile result.
- Temporary `/tmp` Rust harnesses compiled against the reviewed libraries and extracted unmodified
  control-flow bodies reproduced the state/decision results in 7–10 using fake dependencies. They
  validate those specific branches, not Win32 ACL operations, elevated execution, native critical
  status or a complete Tauri/server integration. No harness, build output or source fix is committed.

The Windows runbook remains useful future work. In particular its steps 8, 10–13 do not substitute
for a Windows build/run, and should be extended with the ancestor race, stale-state and unreadable
verification cases above before calling the phase complete.
