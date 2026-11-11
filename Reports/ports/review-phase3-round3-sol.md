# Windows updater — phase 3, review round 3 (Sol)

Reviewed 2026-11-11, `feat/windows`, HEAD `e5388d008ee660e7d777c3dbb8a0bd4791fe36ac`,
against `git diff 6cd3bf9..e5388d0`. Read `AGENTS.md`, the round-2 report and its
“Round 2 resolution”, and the Windows sections of `Docs/UPDATES.md`. Only this report
was written in the worktree; no source changes or commits. Windows experiments used
archived scratch sources and simulation roots under `D:\thermo-dev\review`.

## Verdicts

“Fixed” addresses the original finding. Findings 5 and 10 share one remaining defect,
reported once as 13 below. Native Task Scheduler integration was not exercised.

| Finding | Verdict | Verification and test discrimination |
| --- | --- | --- |
| **2 — recovery after downgrade uninstall** | **Fixed** | The retained entry point and absent-service status fallback now hand recovery to SYSTEM, including the previously omitted app relaunch. Independently ran the updated `review 2`: both status and direct-entry routes restore build 200, finish the journal and return one app without 1314. With the corrected identity model, removing the handoff makes the administrator fail relaunch and violates these assertions. The new completion race in 14 is a separate defect: another recovery has already restored the product and app, but the caller is not acknowledged. |
| **5 — quit before session persistence** | **Partially fixed** | The normal pre-notification write, forward write-failure handling and undo exclusion of newly unjournaled sessions are correct. Both new transaction tests pass. Their on-disk journal check at notification catches the original quit-everyone interleaving and undo's ignored write error. However, PID alone does not identify the saved registration; the replacement-session experiment in 13 still delivers a quit without durable restart information. |
| **10 — apps joining between list and quit** | **Partially fixed** | `QuitApps` carries selected PIDs and `apps::quit` filters the current registry. A later connection with a different PID is left for the next list/save/quit round, up to three rounds. The new two-session tests discriminate that transaction ordering. They do not cover PID recycling, and their mock implements targeting itself rather than testing the production registry filter. Independent scratch tests of both the transaction and the Windows registry filter expose 13. |
| **11 — administrator cannot relaunch user apps** | **Fixed** | The real identity check reads the process token SID and accepts S-1-5-18. Non-SYSTEM status/direct recovery creates and runs the SYSTEM task; the handed entry executes the runner without recursively handing off. The simulation's revised `review 2` exercises successful privileged recovery. `round 2 review 11` also passes: failed handoff produces 1314, pending/16, then service recovery finishes it. Removing handoff fails the positive case; treating 1314 as signed out fails the negative case. These checks validate the identity-dependent control flow, not actual `schtasks` execution. |
| **12 — ignored boot-backstop registration failure** | **Fixed** | Both uninstall implementations propagate `boot_backstop` failure before `/x`. Staging compares the complete recovery image with the running image; copy/read/compare errors propagate, as do scheduler spawn, timeout and nonzero exit. The four fault branches and successful task/action/removal assertions pass in `round 2 review 12`; ignoring the prerequisite result permits uninstall and contradicts its no-`/x` assertion. An additional Windows scratch test repaired a genuinely mismatched entry, compared it with the test process byte for byte, then held a mismatched entry against writes: `boot_backstop` failed without creating a simulated boot task. This independently checks actual copy failure, beyond the simulation's synthetic `image` fault. |

**Verdict counts: 3 fixed, 2 partially fixed, 0 wholly unfixed.**

## 13. P2 — A recycled PID can quit a replacement app whose session was never journaled

**Where:** `ports/crates/thermo-service/src/update/apps.rs:53–86`;
`ports/crates/thermo-service/src/update/proto.rs:110–117`;
`ports/crates/thermo-service/src/update/txn.rs:544–577,592–600`.

**Effect:** The saved snapshot describes app A, PID P, session 1. If A exits after
enumeration and app B registers in session 2 with the recycled PID P before the quit
request is handled, `apps::quit` matches B by PID and notifies it. Only session 1 is
durable. A crash after delivery loses B's session and cannot restart it. The later
listing cannot repair an app that has already exited, and `told`/`merge_apps` also
deduplicate by PID alone. Thus the central guarantee that every notified session is
already durable is still false. Windows documents a PID's validity only through the
process lifetime in [Process Handles and Identifiers](https://learn.microsoft.com/en-us/windows/win32/procthread/process-handles-and-identifiers).

**Verified test:** In a local archived scratch copy, extended the existing app model
to replace an exited registration when the late app has the same PID. Listed
`{pid:1, session:1}`, replaced it with `{pid:1, session:2}` between list and quit,
and used the existing `crash-after:quit-apps` point. The new test failed with
`session 2 told before it was journaled`. All 16 existing transaction tests still
passed with the extended model. No production transaction code was changed.

Also added a Windows-only test inside the scratch `apps.rs`, using its actual
private registry and production `list`/`quit`: snapshot registration id 1,
PID 4242/session 1; replace it with registration id 2, PID 4242/session 2; send the
saved PID list. The replacement's notification callback ran, failing the assertion
that an unlisted registration must not receive the quit. This is a deterministic
registration-lifetime model, not a claim that real Windows PID recycling was forced
during this review. No desktop app was stopped for either test.

**Fix (minimal):** Carry the service's existing unique registration `id` through
enumeration and targeted notification, and use that identity for the per-round
`told` set. Keep durable restart sessions independent of recycled PIDs. At minimum,
reject a target whose current session differs from the saved session; PID alone
must not authorize a quit. Preserve generation checks when waiting for or killing
a process as well.

**Test:** Add the replacement-registration interleaving above to the transaction and
production registry tests. Crash immediately after notification. No replacement
may be told using a stale registration, and every session actually told must be in
the on-disk journal and restarted once. Include undo with journal-write failure.

## 14. P2 — A handoff that finds recovery already finished never acknowledges its waiting caller

**Where:** `ports/crates/thermo-service/src/update/runner.rs:410–416,427–431,489–503`;
`ports/crates/thermo-service/src/update/client.rs:645–655`.

**Effect:** There is no lock spanning the pending-journal check and scheduled-task
execution. Another SYSTEM runner, the boot task or the restored service can finish
recovery while the on-demand task is queued. When that task enters with
`--update-run <id>`, the early no-pending branch deletes the task and exits 0, but
never writes `runs\<id>.json`. Its administrator caller waits for precisely that
file, so successful recovery is reported as “no result”/exit 1 after the wait.
Status's fallback likewise returns a run ID that will never acquire a result.
The normal runner already writes `nothing_to_do` when a recovery request finds
no pending journal; this new entry-point shortcut bypasses it.

**Verified test:** First ran the unmodified Windows entry point against a completed
scratch simulation, with a handed request and simulated task record. It returned 0,
removed the task, and left the handed result absent:
`handed_entry_exit=0 result_exists=False task_exists=False`.

Then added only a scheduling-order hook in the Windows scratch simulation: after
the on-demand task is registered, let another SYSTEM entry finish the pending
downgrade-uninstall recovery before starting the queued entry. The log confirms
`round3 competitor exit Some(0); pending false`, restored build 200 and an app
restarted. The queued entry prints `nothing to recover`, produces no result for
its handed ID, and the administrator entry fails the existing successful-recovery
assertion with `no result (another runner holds the lock?)`. Product installation,
service, app and scheduler operations remained simulated. No worktree mutation or
real scheduled task was involved.

**Fix (minimal):** Every accepted handed run must publish a terminal result,
including the already-recovered/no-op case. Route that case through the normal
locked recovery runner, or durably write an equivalent successful `nothing_to_do`
result for the handed ID before returning. Keep task removal after the result is
published. Do not use another run's lock as proof that this particular run started.

**Test:** Queue a handoff, complete recovery through a competing SYSTEM runner,
then release the queued task. Require its own successful result and prompt caller
completion, with no pending journal and one app per recorded session. Exercise
both the administrator entry and retained-CLI status paths.

## Task, identity and cleanup review

- **Creation and command:** The real code invokes `%SystemRoot%\System32\schtasks.exe`
  with `/Create /F /RU SYSTEM /RL HIGHEST /TN Thermo\UpdateRecoveryNow`, and `/TR`
  containing the absolute protected recovery image followed by
  `--update-recover --update-run recover-<uuid>`. The schedule is `/SC ONCE /ST 00:00`,
  followed by `/Run /TN Thermo\UpdateRecoveryNow`. It is not a downloaded MSI's
  executable or a user-cache script. The boot variant uses `Thermo\UpdateRecovery`,
  `/SC ONSTART`, and only `--update-recover`. Arguments generated here contain no
  arbitrary shell syntax; no command shell is used. With the installed PC's normal
  ProgramData location, the action executable is
  `C:\ProgramData\Thermo\Updates\bin\thermo-update-recover.exe`. The real action has
  no configured working directory; the simulation explicitly uses the store root.
  The reviewed transaction resolves its relevant paths through the absolute layout.
- **Who can manage it:** Requesting SYSTEM registration requires an elevated
  administrator or SYSTEM; `/RU SYSTEM` does not elevate an ordinary caller.
  Execution and modification rights come from the task's security descriptor.
  Microsoft documents creator access and administrator/SYSTEM management, with
  unrelated ordinary users limited to their own tasks by default in
  [Security Contexts for Tasks](https://learn.microsoft.com/en-us/windows/win32/taskschd/security-contexts-for-running-tasks).
  The code supplies no explicit task/folder SDDL and does not inspect an existing
  task's owner/DACL before `/F`. I therefore do **not** certify a pre-existing
  user-owned task/folder scenario from the simulated JSON record. Read-only PC
  inspection found no `\Thermo` task folder or recovery task to inspect; the root
  scheduler folder's descriptor includes Authenticated Users creation rights.
  No ordinary-user task takeover or privilege escalation was experimentally
  established, so none is asserted as a finding.
- **Deletion is not on every path:** Normal handed completion attempts deletion,
  and its no-pending branch also attempts deletion, although the latter drops the
  error. A `/Run` failure after successful creation, early failure, crash or parent
  timeout does not have a cleanup guard. Ordinary runner completion removes only
  the boot task. A second scratch probe left a simulated stale Now task, invoked
  the normal no-pending entry, and observed
  `normal_entry_exit=0 stale_task_exists=True`. A future handoff uses `/F` and can
  replace it; this one-time task is not a boot recovery retry. A persistent stale
  record alone did not demonstrate another P1/P2 functional or security effect.
  Also, `task_delete` treats any `/Query` error as absence, so a timeout/access
  failure there is not evidence of successful cleanup. The reported cleanup
  guarantees should be narrowed or the paths covered before claiming universal
  deletion/retry.
- **Simulation identity:** The service and task launcher explicitly set
  `THERMO_SIM_SYSTEM`; service-spawned runners inherit it, and administrator
  recovery spawned by the test driver lacks it. This distinguishes the reported
  1314 failure and is not consulted in real mode, which checks the token SID.
  It is a capability model, not actual token isolation: `task_run` grants the
  marker unconditionally rather than enforcing its recorded principal; user-app
  stand-ins also inherit their SYSTEM launcher's environment. The current tests
  do not use those stand-ins to initiate administrator recovery. The simulated
  scheduler also spawns a new process on every run, whereas Windows defaults to
  [IgnoreNew for concurrent task instances](https://learn.microsoft.com/en-us/windows/win32/taskschd/taskschedulerschema-multipleinstancespolicy-settingstype-element).
  Passing simulations therefore do not establish native principal/ACL, command
  parsing, concurrent `/Run`, trigger or deletion behavior.
- **Three-round shutdown bound:** Acceptable as the documented bound: each
  different-PID target discovered within it is persisted before notification,
  and a later unseen app is not sent a quit by this loop. It does not promise to
  exclude every concurrent app launch. Finding 13 is about notifying an unseen
  registration, not about requiring an unbounded shutdown loop.

## Acceptance of the agent's two remarks

1. **Code-only real `schtasks` check:** Accepted as an honest, scoped limitation
   under this review's read-only-system constraint. **Not accepted as an end-to-end
   Windows scheduler validation.** The control-flow fixes and simulation results
   stand, but actual task registration, stored action/principal/DACL, launch,
   default conditions and cleanup still need a separately authorized isolated
   Windows integration check before claiming those were verified. No live task
   was created in this review.
2. **Deferring CHANGELOG until first Windows shipment:** **Not accepted as
   compliance with the current project rule.** `AGENTS.md` says every external
   review finding gets a test, source fix and `Docs/UPDATES.md` + `CHANGELOG.md`
   update, “never the source fix alone.” It contains no unshipped-port exception.
   `e5388d0` updates the Windows documentation but no changelog entry for these
   fixes. Add pending Windows coverage without rewriting shipped Mac release
   notes; a future release entry does not satisfy the current landing convention.
   This is a documented process gap, not an additional numbered code defect.

## Verification and limits

- Worktree `ports/`: `cargo test --workspace` — **260 passed, 0 failed**. The Mac
  run covers the transaction tests but does not compile Windows-only effects,
  registry or runner implementations.
- Archived exact `e5388d0` into
  `D:\thermo-dev\review\sol-round3-e5388d0`; unmodified Windows
  `Tools\test-update-sim-windows.ps1 -Work <archive>\sim -Filter review` —
  **9 passed, 0 failed**. The agent's full 40-case run was not repeated.
- Scratch-only new negative cases: transaction PID replacement and actual Windows
  registry PID replacement both failed as described in 13; the Windows competing
  recovery ordering case failed as described in 14. The actual-byte/copy-lock
  staging probe passed. No real MSI, service registration or scheduler operation
  was used to induce these conditions.
- Installed Windows Thermo was inspected read-only: **0.15.1 / build 117**,
  `ThermoCollector` running. Scratch process cleanup was by PID with sandbox image
  checks; the installed collector/app were not stopped. The pre-existing untracked
  `AGENTS.md` was preserved.

**Final counts: 3 fixed, 2 partially fixed; 0 new P1, 2 new P2.**

**New headlines:** 13 — recycled PID can quit an unjournaled replacement session;
14 — already-finished handed recovery never acknowledges its waiting caller.

## Round 3 resolution

Phase 3b agent, 2026-11-11, uncommitted on `feat/windows` (base `e5388d0`). Each finding has a test, the
minimal fix, the Windows sections of `Docs/UPDATES.md` updated, and, per the accepted remark 2, a
`CHANGELOG.md` entry: a new `## [Unreleased]` → "Windows port (not yet released)" section covering
rounds 1–3. It leaves the shipped Mac notes as they are and is ignored by the release tools, which read
only `## [<version>]` (`Tools/test-publish-windows-release.sh` still 14/14). "Before" is a mutant of the
fixed tree that restores exactly the old behaviour: pid-only matching for 13, the round-2 no-pending
shortcut for 14. Each new test fails on its mutant and passes on the fix. This also completes 5 and 10,
which round 3 marked partially fixed.

### Finding 13 — a recycled pid could quit an unjournaled replacement session

**Test.** Production registry, Windows unit test
`update::apps::a_recycled_pid_does_not_receive_the_quit_of_the_listed_app`: registration 1 (pid 4242,
session 1) is listed, then replaced by registration 2 (pid 4242, session 2) before the quit; the saved
list must not notify the replacement, and does notify the listed instance. Transaction tests (the mock
matches with the production `AppSession::same_instance`):
- `a_recycled_pid_never_quits_an_unjournaled_session`: the replacement appears between the list and the
  quit; crash right after notification; no app is told before its session is on disk, the journal holds
  sessions 1 and 2, and recovery restarts each once.
- `undo_with_a_broken_journal_never_quits_a_recycled_pid`: undo with `fail:journal-write@undoing`; the
  restarted session-1 app is replaced by a session-2 app with its pid; only the forward app is ever
  told.

Before (pid-only matching): all three fail. On the PC the registry test panics at the "replacement was
told" assertion. After: pass, Mac and PC. **Fix.** `AppSession` carries the service's registration `id`
and the process creation time (`created`, serde-defaulted for older journals).
`AppSession::same_instance` matches pid **and** session, plus registration and birth wherever both sides
know them. `QuitApps { run_id, apps }` carries the instances; `apps::quit` notifies only registrations
matching one, and `apps::list` lists one entry per (pid, birth). The runner's per-round `told` set and
the journal merge use the same identity. `wait_apps` skips a listed instance whose (pid, birth) is gone,
and terminates only with the birth checked. **Docs.** Transaction table, `apps_stopped`; test notes.

### Finding 14 — a hand-off that found the recovery finished never answered its caller

**Test.** New sim case *round 3 review 14*, run via the entry point and via `thermo update status`. The
new hook `scm\task-hold` queues the hand-off's task. A competing SYSTEM recovery (the boot task's
command) then finishes the transaction, and the harness releases the queued task. The waiting caller
must exit 0 within 120 s, with the handed run's own result (exit 0), nothing pending, the run's task
removed, and exactly one app restarted with no 1314. Before (round-2 shortcut): `entry point: the
caller got no result within 120 s`. After: pass for both callers. **Fix.**
- A handed run (`--update-run <id>`) never takes the "nothing to recover" shortcut. It marks itself
  started (`runs\<id>.accepted`), waits while another runner holds the lock, and goes through the locked
  runner, which writes `nothing_to_do` (0) when there is nothing left. Only then does it remove its task.
- Tasks are per run (`\Thermo\UpdateRecoveryNow-<id>`), so a second hand-off never replaces a queued one
  with `/F`. The caller deletes the task if `/Run` fails.
- `wait_result` gives up after a minute without **this run's** marker instead of judging by anybody's
  lock. `client::wait` does not start another recovery while a handed run is in flight.

**Docs.** "Recovery", now with the narrowed cleanup claims: a crash between publish and delete can leave
a stale one-shot task, which never triggers again. Test notes.

### Remarks from this round's task review

The simulated scheduler grants SYSTEM unconditionally and starts a process on every run. It is a
capability model and does not establish native principal, ACL, command parsing, concurrent `/Run`
(IgnoreNew), trigger or deletion behaviour, as the review says. A real isolated Windows Task Scheduler
integration check is still open, and needs separate authorization: it creates SYSTEM tasks on a
machine. `task_delete`'s "`/Query` failed = absent" remains a documented limitation, not a proof of
removal.

### Verification

- Mac (`ports/`): `cargo fmt --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` clean;
  `cargo test --workspace` 262 passed, 0 failed; `Tools/test-publish-windows-release.sh` 14 passed.
- PC (`D:\thermo-dev\upd`, simulation roots only; installed build 117 untouched): `cargo test -p
  thermo-service --lib update::apps` 1 passed (failed on the pid-only mutant); full Windows update simulation **41 passed, 0 failed** (no
  simulation process left, no real `Thermo\*` task created); mutant run
  `-k "round 3"` failed as above; `cargo clippy -p thermo-service -p thermo-cli -p thermo-app
  --all-targets -- -D warnings` clean.
