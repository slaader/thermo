# Windows updater — phase 3, review round 4 (Sol)

Reviewed 2026-11-11, `feat/windows`, HEAD `01212a0e2c88445979aa97e832c30d19a48309a4`,
against `git diff e5388d0..01212a0`. Read `AGENTS.md`, the round-3 report and its
“Round 3 resolution”, and the Windows sections of `Docs/UPDATES.md`. Only this report
was written in the worktree; no source changes or commits. Windows execution used
an archived checkout and simulation roots under
`D:\thermo-dev\review\sol-round4-01212a0`; no real MSI, service registration,
scheduled task, or installed Thermo process was changed.

## Verdicts

“Fixed” addresses the original finding and its round-3 qualification. Finding 15
below is a different interleaving: the handed process crashes after accepting its
request, rather than running successfully after a competing recovery finishes.

| Finding | Verdict | Verification and test discrimination |
| --- | --- | --- |
| **5 — quit before session persistence** | **Fixed** | `stop_apps_journaled` merges and persists the fresh list before notifying it. A forward write failure aborts; undo excludes sessions absent from the durable journal. `app_sessions_are_journaled_before_the_apps_quit`, the late-session/undo tests and both new recycled-PID transaction tests pass. The notification mock independently reads the journal from disk: notifying the replacement under the old PID-only rule produces an unjournaled-session violation. Restoring the original persistence after the quit/wait step loses the session at the existing immediate-crash point. Independently ran Windows `review 5`, which checks the saved session and successful recovery after notification. |
| **10 — apps joining between list and quit** | **Fixed** | `QuitApps` carries the selected `AppSession` values; the actual registry filters current registrations with `same_instance`. A later registration is left for another list/save/quit round, including one reusing the PID. Both the per-round `told` collection and journal merge now compare instances. The late-session test requires two notifications and exactly one restart per session; the undo test checks that the unjournalable session is never notified. The Windows production-registry test separately checks the filter, so this verdict does not rely solely on the transaction mock. |
| **13 — recycled PID targets an unjournaled replacement** | **Fixed** | PID and session must match; known registration IDs and creation times must also match. Registration/list/quit carry those fields throughout. The new transaction tests cover forward crash and undo journal failure, and the Windows registry replacement test passed independently. With PID-only matching, their stale target reaches session 2 before that session is durable; the positive-control assertion also requires the original listed instance to receive notification. A separate scratch client checked each of the four identity fields independently and deserialized a full old-format journal with both new fields omitted. Known creation times are also checked before waiting/terminating a listed process. |
| **14 — already-finished handed recovery never answers its caller** | **Fixed** | A valid handed ID bypasses the no-pending shortcut, reaches the locked recovery runner, and receives its own `nothing_to_do` result before task deletion. Independently ran the new Windows simulation for both direct entry and retained-CLI `status`: both callers exit successfully, their own result exists, their task is removed, recovery is finished and one app is back. Restoring the old shortcut necessarily leaves that explicitly asserted result absent; the caller cannot complete successfully. The test therefore discriminates the original defect. |

**Verdict counts: 4 fixed, 0 partially fixed, 0 unfixed.** Test discrimination above
is established by control-flow/assertion analysis; this review did not repeat the
agent's reported before/after mutants.

## 15. P2 — A crashed handed runner's acceptance marker suppresses recovery for its waiting caller

**Where:** `ports/crates/thermo-service/src/update/runner.rs:410–412,504–515,520–532`;
`ports/crates/thermo-service/src/update/client.rs:1071–1088`.

**Effect:** `.accepted` proves that the handed process started once, not that it
still runs. The file contains a timestamp, no process identity or renewable lease,
and it survives a crash. `handed_in_flight` treats its existence as true regardless
of age or lock ownership. The newly added guard in `client::wait` consequently
suppresses every absent-service recovery attempt for that run, even after its
runner has died and released the lock. In the downgrade-uninstall gap there is no
service to rescue it: `thermo update status` can wait its configured 30-minute
deadline and fail while leaving the installation absent and the transaction
pending. The direct entry's `wait_result` likewise cannot distinguish this dead
accepted process and waits its full deadline.

This is not the accepted harmless leftover-task case after publishing a result:
here the crash happens **before** a result, with actual recovery still needed.
Starting a separate `status` can recover the product, but that new recovery writes
its own and the original transaction's results, not the abandoned handed ID's
result. The original caller is still unacknowledged.

**Verified test:** Added only a new case to the archived Windows simulation driver;
production sources/binaries remained unchanged. Started the existing unhealthy-201
rollback fixture and crashed it after downgrade uninstall, leaving no simulated
product/service. Created a recovery request for `recover-round4-dead` with the
existing `crash-after:undo-quit-apps` hook, registered its simulated per-run task,
and executed the recorded entry command synchronously as simulated SYSTEM to
observe its exit. The handed entry exited 70 after writing `.accepted`; its result
was absent and the update lock was free. Passed that ID to the production
`client::wait` with a 100-second test deadline, longer than both the normal
20-second recovery interval and 90-second request grace:

```text
answer=Err(ClientError { code: 1, message: "no result from the update run recover-round4-dead yet (the simulated ThermoCollector service is not installed); see 'thermo update status'" })
elapsed=100.1429589s in_flight=true pending=true tasks=true
fresh status recovered, old handed result exists=false
```

The fresh `status` exited 0, restored build 200, finished the journal and returned
exactly one app with no 1314. Thus the failure was not an unrecoverable fixture or
Task Scheduler assumption: the stale marker disabled the waiting caller's recovery
path. The 30-minute consequence follows from the CLI's production deadline; the
probe did not wait 30 minutes.

**Fix (minimal):** Record and validate the handed process's PID plus creation time,
or use another bounded liveness mechanism; an acceptance file alone must not keep
a dead run in flight. When it dies before publishing, retry the same handed ID as
SYSTEM, or explicitly reconcile its result when a replacement finishes. Preserve
serialization with a genuinely running competitor and the one-result-per-waiter
guarantee. Apply the liveness/termination handling to direct `wait_result` too.

**Test:** Add the scenario above as a regression requiring automatic recovery and
a terminal result for the waiting handed ID, without another CLI invocation or a
reboot. Also crash after acceptance but before taking the lock, while waiting for
a competitor, and during recovery with the service still absent. Keep a positive
case where a live accepted runner waits behind a lock for longer than the grace
period: it must not be mistaken for a dead run or replaced. Check the per-run task
and marker lifecycle after each terminal outcome.

## Identity, handoff and release-tool checks

- **Identity and old journals:** `AppSession` adds serde-defaulted `id` and
  `created`; the journal schema remains readable with legacy `{pid, session}`
  entries. The scratch full-journal load succeeded with both fields absent and
  yielded zeros. The separate identity checks rejected a change to any one of
  PID, session, known ID or known creation time. Zeros deliberately mean unknown,
  so old journals do not retrospectively acquire creation-time guarantees.
  Production fresh registrations supply the ID and attempt to capture birth;
  `wait_apps` skips a known-birth instance that is gone and passes its birth into
  verified termination. Restarts remain deduplicated by session.
- **Per-run tasks and competing runners:** Each generated recovery UUID names its
  own `Thermo\UpdateRecoveryNow-<id>` task, action and result. `/F` no longer
  replaces another caller's distinct queued task. The handed entry waits for the
  update lock, then the runner acquires it and re-evaluates the journal. A boot or
  service runner can finish first; the independently passed finding-14 case
  checks both callers' own completion. Separate callers can queue separate IDs;
  this is not a global one-handoff semaphore.
- **Creation, cleanup and timeouts:** The action still uses the protected recovery
  image and SYSTEM/highest privileges. A `/Run` error now attempts removal of that
  run's task; normal handed completion removes it after the runner returns and
  publishes the result. These are best-effort removals: `/Query` errors still
  count as absence, and early failures/crashes/timeouts do not provide universal
  task cleanup. Accepted markers remain until generic run-file pruning; normal
  results make `handed_in_flight` false despite the marker. Direct waiting stops
  after a minute without its own marker and at 30 minutes overall. A stale task
  left after a **completed** result has no demonstrated new P1/P2 effect here;
  the pre-result marker crash is finding 15.
- **Status while queued/running:** The new guard prevents the same absent-service
  waiter from starting another recovery during the initial 90-second grace or
  while its marker exists. With a live handed runner, its own eventual result is
  observed across service restoration, as the finding-14 status test confirms.
  A marker outliving that runner is precisely the missing case above.
- **CHANGELOG and Mac publishing:** The new section satisfies the pending Windows
  review-record requirement without changing a shipped Mac entry. Ran the exact
  `Tools/publish-release.sh:65` awk selection against the before/after changelogs
  for **all 19 numeric version headings**: every extracted release-note body was
  byte-for-byte identical. `## [Unreleased]` neither matches the configured numeric
  version nor changes its section boundary. No publish/build/tag was attempted.

## Accepted residual: native Task Scheduler integration

Accepted: the scheduler simulation is a capability model, not a real Task
Scheduler integration test. No new defect is inferred solely from that limitation.
A separately authorized disposable Windows integration check should cover:

1. The stored action's exact executable/argument parsing and working-directory
   independence, SYSTEM token/SID and privileges, and task/folder owner/DACL;
   ordinary users must not replace the protected action or control another user's
   privileged task. Include a path with spaces.
2. Real `/Create` and `/Run` acknowledgments versus actual launch/acceptance,
   delayed launch and launch failure, machine power/idle conditions, and the
   actual past-midnight one-shot trigger settings. Verify an abandoned one-shot
   does not unexpectedly trigger later under its stored settings.
3. Two distinct per-run tasks queued concurrently, a boot/service competitor, and
   repeated `/Run` of one task under the actual multiple-instance policy. Each
   waiting ID must get its own terminal result, including the no-op race.
4. Success deletion, `/Run` failure, deletion/query failures, caller timeout,
   crashes before acceptance, after acceptance and after result publication,
   scheduler/machine restart, and cleanup of surviving tasks/markers. Exercise
   finding 15's recovery requirement using harmless test processes first.

Use a disposable machine or isolated test tasks/actions and explicit cleanup;
none of these native SYSTEM-task experiments was performed on the in-use build
117 installation during this review.

## Verification and limits

- Worktree `ports/`: `cargo test --workspace` — **262 passed, 0 failed**.
- Exact archived Windows production code: `cargo test -p thermo-service --lib
  update::apps` — **1 passed, 0 failed**; includes the actual registry test omitted
  by a Mac-only build.
- Unmodified archived Windows simulation, `-Filter review` — **10 passed, 0
  failed**, including finding 14's direct-entry and status routes. The full
  41-case simulation was not repeated.
- Independent scratch client: four-field identity comparisons and legacy full
  journal deserialization passed.
- Scratch-only new crash probe: observed the verified failure in 15 and the
  successful fresh-status control. Only the driver example was extended; the
  existing production crash hook supplied the failure. The archived example was
  restored afterwards. Simulation teardown stops only sandbox processes by PID
  with image checks. Final inspection found **0 remaining sandbox processes**; the archived production `runner.rs` SHA-256 still matched the worktree.
- Pre-existing untracked `AGENTS.md` was preserved. No tracked source diff,
  commit, release, real scheduler operation or installed-process termination.

**Final counts: 4 fixed, 0 partially fixed, 0 unfixed; 0 new P1, 1 new P2.**

**New headline:** 15 — a crashed handed runner's acceptance marker suppresses
recovery for its waiting caller.

## Round 4 resolution

Phase 3b agent, 2026-11-12, uncommitted on `feat/windows` (base `01212a0`). Finding 15 has a simulation
case that fails before and passes after, the minimal fix, `Docs/UPDATES.md` (Windows) and a
`CHANGELOG.md` `[Unreleased]` line. The accepted residual (native Task Scheduler) is now a documented and
scripted manual check. That check was **not run**: it creates SYSTEM tasks, and that has not been
approved for the in-use PC.

### Finding 15 — a crashed handed runner's marker suppressed recovery for its caller

**Test.** New sim case *round 4 review 15*. Fixture: the downgrade-uninstall gap (no product, no service)
with a recorded app session. The one-shot hook `scm\handed-crash` makes the handed SYSTEM process die
(a) right after accepting, before the lock, or (b) during the recovery (`crash-after:undo-quit-apps`,
service still absent). The case runs via the entry point and via `thermo update status`, four runs in
total. Each caller must exit 0 within 240 s, with no other command and no reboot. The log must show the
same id handed again, and that run's own result must be 0. Its per-run task and its `.accepted` marker
must be gone, nothing pending, and the app back once with no 1314. Positive control: the handed task is
queued (`scm\task-hold`), the harness takes the update lock, then releases the task. The live handed run
accepts and waits behind the lock for 100 s, past the 90 s grace. The `status` caller must keep waiting,
the run must be seen as alive and never handed again, and after the lock is released it finishes with
its own result.

Before (mutant restoring the round-3 rule "marker exists = in flight"): `entry point: the caller got no
result within 240 s`. After: pass (214.5 s).

**Fix.**
- `.accepted` now holds `Accepted { pid, created, at }` for the handed process. `runner::handed_state`
  returns `Done` (result published), `Alive` (that pid with that creation time runs), `Starting` (handed
  less than 90 s ago, no marker yet) or `Dead`.
- Only requests marked `handed: true` take part, so service-started recoveries are unaffected.
  `recover_as_system` writes that fresh request.
- `client::wait` (the `status` path, with or without a service) and the entry point's `wait_result` hand a
  `Dead` run to SYSTEM again under the same id (`retry_handed`: marker removed, fresh request without test
  hooks, fresh per-run task, at most 3 times). `handed_in_flight` is `Alive | Starting` only.
- A handed process that finds its result already published (a late first launch) just removes its task:
  one result per run.
- After a published result, the handed run removes its task and its marker.

**Docs.** "Recovery" (liveness, same-id retry, lifecycle); test notes.

### Native Task Scheduler check (the accepted residual)

`Tools/check-task-scheduler-windows.ps1` implements the review's list with harmless probe tasks in their
own folder `\ThermoTaskCheck\`, deleted in a `finally`. It needs an elevated shell and
`-IUnderstandThisCreatesSystemTasks`, and it refuses where `ThermoCollector` is installed unless
`-AllowInstalledThermo` is also given. It checks:
1. Action parsing with a path with spaces and the updater's argument shape; the working directory;
   S-1-5-18 and SeTcbPrivilege; the folder and task security descriptors. The ordinary-user denial is a
   printed manual step.
2. `/Create` and `/Run` acknowledgement versus the actual start; `/Run` with a missing image; the stored
   one-shot settings; no unexpected re-start of an abandoned one-shot within an observation window.
3. Two per-run tasks run concurrently; a second `/Run` of a running task.
4. `/Delete`, plus `/Query` and `/Delete` of a missing task; a probe that accepts and dies, which the
   scheduler does not restart (finding 15's precondition).

Not covered: a machine restart and the updater end to end. Documented in `Docs/UPDATES.md`, "Manual Task
Scheduler check (Windows)". On the PC the script was only **parsed** (PowerShell parser: 0 errors) and
started **without** the approval switch, where it refused at once: no work directory and no task were
created. It was never run with the switch.

### Verification

- Mac (`ports/`): `cargo fmt --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` clean;
  `cargo test --workspace` 262 passed, 0 failed.
- PC (`D:\thermo-dev\upd`, simulation roots only; installed build 117 untouched): full Windows update simulation **42 passed, 0 failed** (no
  simulation process left); mutant run
  `-k "round 4"` failed as above; `cargo clippy -p thermo-service -p thermo-cli -p thermo-app
  --all-targets -- -D warnings` clean; no real `Thermo*` scheduled task exists afterwards.
