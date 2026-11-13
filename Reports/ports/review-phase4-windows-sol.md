# Windows phase 4 parity — independent security and correctness review

Reviewed **dc46ef8**, `9521048...dc46ef8`, on `review/windows-phase4`, 2026-11-13.
Read the canonical `/Users/sgdovin/git/thermo/AGENTS.md`, the author's phase-4 report,
phase-3 review, Mac reference implementations and the protocol/install/update documentation.
Linux-only implementation is outside this review; shared Windows changes are included.

**Result: 1 P1, 5 P2.** No source fixes. No Windows compilation, MSI build, installation,
privileged process experiment or access to the Windows PC, NAS or live Thermo peers.
Native consequences below are reasoned from the source and documented Win32 behavior,
not presented as observed Windows test results.

## 1. P1 — The UAC launcher trusts a potentially user-writable copy of Thermo

**Where:** `ports/app/src-tauri/src/process.rs:250–255`;
`ports/crates/thermo-sys/src/windows/control.rs:525–538`.

**Effect:** The launcher passes `current_exe()` directly to `ShellExecuteExW("runas")`.
It never establishes that the executable and its containing path are administrator-owned,
non-writable by the caller and free of replaceable reparse points. Running an otherwise
unmodified development/copied Thermo from a user-writable directory therefore elevates code
from that directory. A same-user attacker who can rename/replace that image or a parent path
can substitute the executable that the pending process action launches. The replacement runs
with administrator rights after the user approves the prompt; the seven-argument parser and
PID checks in the original image do not constrain replacement code. This violates the repo's
explicit rule against executing user-writable code with elevated rights. This finding requires
a writable launch location; it does **not** claim that an ordinary user can replace the normal
protected MSI installation, or bypass UAC without consent.

The repository already accounts for renaming running Windows images in its update effects.
Rust also documents that a renamed executable's returned path may be its original path and
warns against trusting this value across privilege boundaries. See
[current_exe security and platform behavior](https://doc.rust-lang.org/std/env/fn.current_exe.html).

**Fix (minimal):** Elevate only a verified helper in the protected installation, checking the
file and directory chain against non-administrator writes/reparse substitution. Refuse this
feature for portable/development copies unless they use that protected helper. Set an explicit
protected working directory; `lpDirectory` currently defaults to the caller's directory. Do not
treat a hash check followed by an unprotected path-based launch as closing the replacement race.

**Test:** On a disposable Windows test directory, start an original copy and substitute its
launch pathname with a harmless marker executable before requesting elevation. The application
must refuse before UAC and the marker must never execute elevated. Include a replaceable parent
directory/reparse point and verify the installed protected helper still performs one action.

## 2. P2 — Remote quit can act on elevated processes when the sharing app is elevated

**Where:** `ports/app/src-tauri/src/process.rs:493–537`;
`ports/crates/thermo-core/src/process_control.rs:145–186`;
`Docs/DATA-0.8.md:52–54`.

**Effect:** The promised refusal of elevated targets is implemented only by assuming Windows
will deny the action. `answer()` checks the target's SID, birth and name, then calls `act()`;
neither the decision nor action checks the target's elevation/integrity. Start the full Thermo
application as administrator with the existing `remoteProcessControl` setting enabled, and a
paired client can terminate an ordinary elevated child of that same user. Both processes now
have sufficient integrity and matching SIDs, so there need not be an access-denied result.
The persistent opt-in silently acquires a stronger scope than the documented non-elevated-only
permission. No SYSTEM service is involved; the sharing app's own elevated token is sufficient.

A scratch Rust probe against the reviewed library confirms that the same-SID target passes
`decide`; elevation is not even an input. The native high-integrity execution was not run.
Windows distinguishes user SID from integrity, and gives elevated users high integrity:
[Mandatory Integrity Control](https://learn.microsoft.com/en-us/windows/win32/secauthz/mandatory-integrity-control).

**Fix (minimal):** Enforce the remote target's permitted elevation/integrity explicitly on its
verified process handle, independently of the server token. Alternatively, refuse remote process
control whenever the full server app is elevated. Keep UAC confined to the local one-action child.

**Test:** With remote control enabled, run the full server both normally and elevated; request
quit/forceQuit of same-SID medium- and high-integrity test children. A high-integrity target must
remain untouched in both cases. Also cover another user's SID, SYSTEM, and the same user's other
session so that the intended session policy is explicit.

## 3. P2 — Thermo's updater executables are missing from its self-protection

**Where:** `ports/crates/thermo-core/src/process_control.rs:64–65,89–95`;
`ports/app/src-tauri/src/process.rs:172–185,301–309`.
Executable evidence: `ports/crates/thermo-service/src/update/service.rs:274–286` and
`ports/crates/thermo-service/src/update/layout.rs:27`.

**Effect:** The list protects `thermo-service.exe`, but that executable is copied and run as
`thermo-update-runner-<run>.exe` and `thermo-update-recover.exe`. Neither name matches.
The menu and elevated helper consequently offer/permit force end and suspend for the very
transaction and recovery processes that should be protected as Thermo itself. In particular,
the administrator recovery fallback starts a runner under that administrator's token
(`update/client.rs:660–670`), making this actionable without assuming access to a SYSTEM process.
Suspending that runner can leave the transaction lock held and recovery blocked; terminating it
interrupts installation/recovery. The same-user remote rule also fails to recognize such a
user-token fallback runner as Thermo. Ordinary SYSTEM runners may separately be denied by Windows;
that is not the application's promised self-protection.

Scratch execution of the actual `refusal(4242, birth, "application", name, 100, Windows)` returns
`Some(Thermo)` for `thermo-service.exe` and `None` for both updater names.

**Fix (minimal):** Include the fixed recovery name and strictly recognized runner-name family
in the common refusal policy, applied by menus, remote handling and the elevated helper.
Prefer verified image identity where available; do not protect arbitrary names by a loose substring.

**Test:** Add policy tests for the recovery executable and generated runner names, including case
and suffix normalization. In an isolated updater simulation, attempt local and remote actions on
a test runner and assert refusal before an OS action; its lock and progress must remain intact.

## 4. P2 — An exited process object is treated as a running process

**Where:** `ports/crates/thermo-sys/src/windows/control.rs:122–130,146–153,165–173,237–244`;
`ports/crates/thermo-sys/tests/control_windows.rs:169–173,190–192`.

**Effect:** `open_same()` accepts a handle solely because `GetProcessTimes` returns the expected
creation time; `alive()` treats every such handle as running. A terminated process object can
remain accessible while its parent/debugger retains a handle. The creation time still matches,
so the four-second check can say an already closed app is still running. A second force-end can
instead become `Denied`, causing a pointless UAC prompt and eventually the misleading assertion
that the process is protected. Microsoft explicitly documents both the retained process object
and `TerminateProcess` returning access denied after termination:
[process termination](https://learn.microsoft.com/en-us/windows/win32/procthread/terminating-a-process),
[TerminateProcess](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-terminateprocess).

The new Windows tests retain their `Child` handles across the post-exit assertions, so those
assertions are particularly likely to expose this immediately. This is a native-test prediction,
not a claim that those tests were executed here.

**Fix (minimal):** Check that the verified process handle is not signaled before reporting it
alive or issuing an action; request `SYNCHRONIZE` where necessary and distinguish wait errors.
Re-check liveness when an action returns access denied, since exit can race the action. Do not
equate exit code 259 alone with liveness: a process can actually exit with that code.

**Test:** Retain the original process handle after a test child exits, then assert `alive == false`
and subsequent actions return `Gone`, without UAC. Include an access-denied-after-exit interleaving
and a child exiting with 259. Keep the existing post-exit assertions.

## 5. P2 — The automatic updater can bypass the update center's remote-first ordering

**Where:** `ports/app/src-tauri/src/center.rs:320–329,356–392,419–423`;
`ports/app/src-tauri/src/updates.rs:79–80,228–239,300–323`.

**Effect:** An update-center round marks only `Center.running`. While it waits up to 45 seconds
for peers, `updates::busy()` still sees `Available`/`Idle`, so the scheduled `periodic()` check can
run and, with `autoUpdate` enabled, immediately start this PC's installation. That installation
quits Thermo before the round has collected the peer replies, even when the user selected only
remote hosts. An inbound remote update can start a competing local install during the same
window. The join-before-install code is correct for the round's own installer but does not reserve
the updater against these other entry points. This violates the documented remote-first contract
and can lose the round's replies/progress. The interleaving is code verified, not induced live.

**Fix (minimal):** Reserve a shared update-operation state for the whole center round. Defer
scheduled installs and answer inbound update requests as busy until the remote requests finish;
then hand the reservation to the selected local installer or release it. Make acquisition atomic
rather than adding another unlocked `busy()` check.

**Test:** Hold a peer reply behind a barrier, start a round, then trigger the scheduler and an
inbound update. Neither may start the local installer before the barrier releases. Cover a
remote-only selection and a selected-local round, and assert one local installer at most.

## 6. P2 — UAC approval alone does not enable the access needed for other-user actions

**Where:** `ports/app/src-tauri/src/process.rs:301–314,263–265`;
`ports/crates/thermo-sys/src/windows/control.rs:146,237–249`.

**Effect:** The elevated helper goes directly from its checks to `OpenProcess` and never enables
`SeDebugPrivilege`. An ordinary non-PPL process belonging to another user whose DACL grants only
that user/SYSTEM remains inaccessible after UAC, despite the UI offering administrator approval
as the way to act on it. The caller then labels the failure a protected process, which is false:
the helper simply never enabled its available privilege to get past that DACL. This does not
affect an elevated same-user target whose DACL already grants the helper the requested access.
The missing privilege operation is source-verified; the two-account experiment was not run.
See Microsoft's [OpenProcess access rules](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-openprocess)
and [Debug Privilege](https://learn.microsoft.com/en-us/windows-hardware/drivers/debugger/debug-privilege).

**Fix (minimal):** For the one-action elevated helper only, deliberately enable its existing
debug privilege when the requested cross-user access requires it, checking privilege assignment
and reporting policy denial accurately. Complete the critical-process and Thermo refusal checks
before using it. Do not enable it in the ordinary sharing application or route the action through
ThermoCollector. Preserve a distinct error for real PPL/access-policy refusal.

**Test:** Use a harmless child of a second test account with a restrictive process DACL. Confirm
that the unelevated attempt is denied, approving UAC allows the single requested action, and no
other PID is touched. Also test missing debug privilege and a mocked protected-process refusal;
neither should be incorrectly described as the same condition.

## Likely compile/runtime issues on Windows and remaining native checks

- **No definite Windows compile error found by inspection.** The new `windows` 0.62.2 projections,
  feature flags, callback ABI and handle ownership were checked against the cached crate sources.
  This does not establish that the Windows app, tests or WiX compile. The Mac checks exclude those
  platform branches.
- The retained-handle post-exit tests are likely runtime failures (finding 4). The cross-user UAC
  case needs its own privilege test (finding 6); the existing test only queries `csrss`, never
  exercises elevation or another user's action.
- **Critical-process protection is not established.** The refusal list deliberately omits
  `svchost.exe` and also omits `logonui.exe`; there is no `IsProcessCritical` check. Microsoft lists
  logonui and the RPCSS/Dcom/PnP svchost instances as
  [critical system services](https://learn.microsoft.com/en-us/windows/win32/rstmgr/critical-system-services).
  Treating all svchost instances as restartable ordinary processes is incorrect. Actual access
  depends on token, DACL and process protection, so this review does not claim it reproduced a
  bugcheck or that every instance is terminable here. Before extending privileged access, add a
  fail-closed critical-process query on the action handle and test the refusal with injected facts;
  never test by killing a real critical service. PPL denial is not proof that the name list covers
  every critical process.
- `WM_CLOSE` intentionally reaches only qualifying windows on the caller's desktop, not other
  sessions/desktops, owned/tool-only windows or console hosts. A hung window can accept a queued
  message without processing it; `sent` means posted, not exited. No force-kill fallback was found.
  Test those limits with owned test windows, including UIPI, multi-window and hung-window cases.
- `lpDirectory` is unset for elevation and the shell call runs on a worker without an explicit COM
  initialization here. Fix the trusted launch context with finding 1 and exercise the actual shell
  launch on Windows. No specific installed-binary DLL hijack or shell failure was established.
- MSI generation, ICE validation and native upgrades remain required. The bilingual exit text
  needs a real dialog-layout check. No WiX authoring defect or evidence that the new uninstall
  removes the independently installed PawnIO driver was found.

## Checked and fine

- The one-action helper runs before Tauri, settings, logs and single-instance startup. Its emitted
  arguments contain only a fixed action and parsed integers. Fresh creation-time checks occur
  after UAC and on the handle used by terminate/suspend/resume; no ThermoCollector command was added.
  The raw Nt calls use the system ABI, narrow process rights and signed NTSTATUS success checking.
  Process/token/child handles and converted SID storage have corresponding cleanup paths.
- Remote control defaults off, survives settings serialization under `remoteProcessControl`, and
  an old settings file remains off. The handler checks allowed, request validity, birth, protected
  name and SID, failing closed for an unreadable/empty SID. SYSTEM and other-account services fail
  ownership; another session of the same user is not excluded by SID. That distinction should be
  deliberate in the native tests. The higher-integrity exception is finding 2.
- Signal requests require authentication, validate PID/birth/action bounds, allow only quit and
  forceQuit, and are throttled across the server to five per ten seconds. Accepted requests and
  outcomes are logged, successful requests emit a banner. A source with no handler answers
  `failed` with its nonce and keeps the connection; the Linux-compatible TLS loopback test passes.
- Swift/Rust signal fixtures and validation tests pass in both directions. Swift preserves unknown
  state strings, validates `noWindow`, and displays its supplied message. Rust and Swift agree on
  Mac build **119**, Windows build **121**, and Linux/unknown exclusion. Build 121 is a release
  assumption, not a build-number bump in this branch; keep the two constants aligned if it changes.
- Confirmed the author's Mac wording gaps at `RemoteProcessControl.swift:102–103` and the generic
  old-Windows menu note. These are **P3 presentation/localization issues**, not P1/P2 wire failures:
  a refusal mentions macOS, notOwned says “that Mac,” and noWindow falls back to English. The new
  state does not drop the connection or turn an unsuccessful quit into success.
- The center compares feed builds only within the local platform, keeps other platforms selectable
  without preselecting them, and excludes offline/old peers. Its own round asks peers concurrently,
  awaits all replies/timeouts, then installs locally with the confirmed build and hash. Competing
  entry points are finding 5.
- PawnIO removal is consistent across the Tauri feature reference, WiX feature/component, setup
  download/pins, hook parser and custom action. MajorUpgrade removes the old product before new
  files are installed; the old action requires the PawnIO feature's install state and not full
  removal. Removing that feature does not itself uninstall the separately installed driver.
  The signed/pinned modules, COPYING, README and module notice remain. Fresh install and upgrades
  from both selected/unselected old feature states still require native execution.

## Verification on this Mac

- `THERMO_REQUIRE_SWIFT=1 cargo test --workspace`: **310 passed**, including TLS signal/no-handler
  and both fixture directions. The first attempt stopped because this fresh worktree had no Swift
  fixture tool; after `Tools/gen-wire-fixtures.sh --build-only`, the full run passed. Cargo warns
  about the existing Linux/service `update-sim` output-name collision; not a phase-4 finding.
- `swift test --filter 'ThermoCoreTests.(RemoteProcessControlTests|UpdatePlanTests)'`:
  **17 passed**.
- `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --check` and
  `git diff --check`: clean.
- A temporary Rust executable linked against the reviewed library reproduced the omitted updater
  names and same-SID decision described above. No test helper or generated output is committed.

Any implementation response should follow the repository's review-round convention: a targeted
regression/fault-injection case, source fix, and corresponding update docs/changelog changes.
