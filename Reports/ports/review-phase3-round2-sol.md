# Windows installer and updater — phase 3, review round 2 (Sol)

Reviewed 2026-11-11 on `feat/windows`, HEAD `6cd3bf9`, against `git diff 6ee768b..6cd3bf9`.
Read `AGENTS.md`, the round-1 report and its Resolution section, and the Windows sections of
`Docs/UPDATES.md`. Only this report was written in the worktree. No source changes, commits,
installation changes, task registrations, releases, or daemon interruptions were performed there
or against the installed Windows product.

## Findings 1–9: verdicts

“Fixed” assesses the reported defect, not every possible failure in the surrounding subsystem.
The two partial fixes have residual defects detailed below. Tests are independently checked by
source reasoning unless a scratch mutation or experiment is explicitly identified.

| Finding | Verdict | Fix and whether the regression test discriminates |
| --- | --- | --- |
| **1 — bootstrap log follows planted Updates** | **Fixed** | `prepare()` now sends the rejection diagnostic through the service logger, outside the rejected store, and validates the log leaf before store logging. The Windows `review 1` case passes for both the root junction and foreign-owned root/hard-linked log. With the old `l.log(...)` call, the first branch creates an external log and the second changes the victim; the assertions reject both. The new case reaches the root branch missed by the earlier planted-subdirectory case. |
| **2 — recovery after downgrade uninstall** | **Partially fixed** | Missing service (11) now enters the administrator fallback in status/wait. The simulated uninstall removes the binaries and models absent SCM registration; the retained entry point survives pruning. Both `review 2` recovery routes pass. Keeping the corrected absent-service model but removing the status guard produces the original exit-11 failure; removing the retained entry point fails its explicit existence assertion. However, the case has **no app session**, bypasses real WTS relaunch, and does not create a scheduled task. Administrator recovery with app sessions fails (**11** below), and task registration failure is ignored (**12**). |
| **3 — retained packages used without verification** | **Fixed** | The transaction checks the expected build/package before use; both real install/uninstall effects independently acquire a read-only-sharing handle and recheck store association, version, size, SHA-256 and envelope/metadata agreement before using it. The handle spans installer use. The protected-store allowance for packages signed before key rotation is retained. `review 3` passes for a corrupted old package, missing metadata and corruption before automatic undo. Without verification, the corruption fixture reaches the simulated installer and recovery completes instead of remaining pending/16. The unit test additionally counts installer invocations and verifies that no product was uninstalled. |
| **4 — launch failure passes health** | **Fixed** | Launch errors are retained separately from successful PIDs; health rejects either a launch error or a dead replacement. Sessions are deduplicated, and every attempted session contributes any error. Only ERROR_NO_TOKEN (1008) skips a signed-out session. `review 4` passes both missing-app rollback/quarantine and signed-out success. The old ignored-error implementation commits the missing-app release, contradicting the expected 13. Undo uses the same launch/error/health path; the administrator experiment below independently reaches pending/16 through it. |
| **5 — quit before session persistence** | **Partially fixed** | The initial `ListApps` snapshot is saved before notification. The new unit test and `review 5` pass. In a scratch copy, removing the pre-quit persistence makes the unit test fail with durable `apps = []` instead of the recorded session, so the test is discriminating despite lacking a failing-before run. It covers a stable app list, however: `QuitApps` still notifies a fresh list, and newly connected sessions are persisted only after notification/response. A deterministic scratch test loses that session (**10** below). Undo also uses best-effort persistence before notifying newly discovered apps. |
| **6 — confirmed offer can change** | **Fixed** | The GUI carries the displayed manifest's build and SHA-256 into `ApplyOptions.expect`; periodic, unattended and remote paths pin their own checked offers. `apply()` compares both fields before package seeding/download/upload. `review 6` passes. In a Windows scratch copy, disabling only this comparison makes that same case fail: “installed something although the offer changed.” Thus the new option is exercised, not merely populated. The case switches builds; the SHA comparison is separately verified in code. |
| **7 — rollback skips pending recovery** | **Fixed** | The CLI invokes shared `recover_first` before status, target selection and confirmation. `review 7` passes without an intervening status command. Removing that preflight sends the rollback request while its journal is pending, and the service's unchanged pending guard returns 5 instead of the expected successful recovery/rollback. Real busy holders remain exit 5. The lower-level `client::rollback` intentionally expects its caller to perform preflight; the CLI is the command path reviewed here. |
| **8 — missing VC runtime prerequisite** | **Fixed** | Target-specific `+crt-static` applies to the workspace; the Tauri config suppresses its hybrid-runtime override. The build script refuses environment RUSTFLAGS overrides and checks all three shipped executables with dumpbin. Independently ran the exact check function on newly built scratch service/CLI and the existing development app in `D:\thermo-dev\inst`: all passed. The unchanged installed build-117 service is a negative control: the checker rejected its VCRUNTIME140 and api-ms-win-crt imports. Config and check therefore address both the installed service and its relocated runner. No clean-VM first install or fresh app/MSI rebuild was performed in this review. |
| **9 — concurrent policy writes lose state** | **Fixed** | All check/finalization mutations use one locked read/modify/write operation; temporary names are unique per process/write; corrupt policy is preserved and rejects checks, and check write failures propagate. Workspace unit tests pass. In a scratch copy, removing only lock acquisition made `concurrent_changes_keep_the_floor_and_quarantine` fail (floor **197**, expected **200**). Its barrier is a contention test, not a deterministic ordering hook, but the observed negative control establishes discrimination. A separate Windows two-process probe confirmed exclusion and reacquisition after killing the holder by PID while `policy.lock` still exists. The lock is an OS-held handle, not a persistent sentinel; a crash does not leave it permanently locked. |

**Round-1 verdict counts: 7 fixed, 2 partially fixed, 0 wholly unfixed.**

## 10. P2 — Apps joining between ListApps and QuitApps can still lose their restart session

**Where:** `ports/crates/thermo-service/src/update/txn.rs:540–553`;
`ports/crates/thermo-service/src/update/apps.rs:55–97`;
`ports/crates/thermo-service/src/update/service.rs:463–486`.

**Effect:** Enumeration and notification are separate pipe requests. After the runner durably saves
snapshot A, another app can register in a second user session. `quit_all()` walks the current list,
so it notifies both A and B. B reaches the journal only after that request returns and the runner
merges its response. A runner crash, broken connection or power interruption after B's notification
but before that merge leaves B stopped and absent from the durable restart list. Recovery cannot
rediscover an exited app and never restarts B. This is the remaining form of finding 5; a single
user session test masks it because restarting A also supplies that session's one app.

Undo has an additional persistence hole for newly discovered sessions: `persist_soft()` is allowed
to fail, after which notifications still proceed. The newly added `quit-apps` fault point is after
the returned list has already been merged/persisted, so it cannot exercise notification before reply
or a failed best-effort write for that list.

**Verified test:** Added a test only in an archived scratch copy. Its Effects mock lists session A,
models session B connecting before QuitApps, delivers both quits, then panics to model runner death
before the response is consumed. Recovery finishes with **1** restarted session; the assertion
requiring **2** fails. The existing finding-5 test passes on the unmodified implementation. The
production service's independent `register` / `list` / `quit_all` operations establish the same
interleaving; no real desktop app was stopped for this test.

**Fix (minimal):** Make QuitApps target an exact, durably recorded snapshot (preferably stable
registration identities), rather than notifying any newly registered client. If late apps must also
stop, enumerate and persist them before a separate targeted notification. Apply the same durability
requirement in undo; do not notify a newly discovered session whose persistence failed.

**Test:** Add a deterministic barrier between enumeration and notification, register an app in a
second session, and crash immediately after delivery but before the response. Every session actually
notified must survive in the journal and return once. Repeat in undo and with a journal-write failure.

## 11. P2 — Administrator recovery cannot relaunch user apps and remains incomplete

**Where:** `ports/crates/thermo-service/src/update/runner.rs:379–415`;
`ports/crates/thermo-service/src/update/client.rs:599–650`;
`ports/crates/thermo-service/src/update/effects.rs:857–881,1030–1048,1234–1235`.

**Effect:** Both the documented direct recovery entry point and status's no-service fallback run the
recovery as the invoking administrator. Neither switches to LocalSystem. Relaunch still uses
`WTSQueryUserToken`, which requires LocalSystem with SeTcbPrivilege, not merely membership in
Administrators. Microsoft documents that requirement in
[WTSQueryUserToken](https://learn.microsoft.com/en-us/windows/win32/api/wtsapi32/nf-wtsapi32-wtsqueryusertoken).
The new launch-failure health rule therefore makes a normal administrator recovery with any recorded
app session fail with error 1314 and remain `rollback_incomplete`/16, even after restoring a healthy
collector. The app it stopped is not returned. A subsequent recovery run by the restored SYSTEM
service, or the SYSTEM boot task, can complete; the documented administrator command alone cannot.
This is an interaction between fixes 2 and 4, not a reason to accept failed launches as healthy.

**Verified tests:** A read-only Win32 probe under the PC's elevated `WIN\sgdov` account
(`IsAdministrator = True`) queried active console session **1**. `WTSQueryUserToken` returned false,
error **1314**. No user process was launched or stopped by that probe.

Also extended `review 2` only in the Windows scratch source: record a simulated app before the crash,
and route the recovery entry point's simulated launch through the unchanged real
`launch_in_session` function. All product/MSI/service operations remained simulated. The entry point
returned **16**, logging “restored build 200 is not healthy either … no user token … error 1314”.
That fixture's process session was 0; the independent active-console probe confirms the privilege
failure also occurs for the real signed-in session. The unmodified simulation masks this because
its launch branch uses ordinary `Command::spawn` under the invoking account, and its entry-point case
starts no app at all.

**Fix (minimal):** Arrange for the administrator entry point to start/wait for a protected SYSTEM
recovery job, or hand the remaining relaunch and health work to the restored SYSTEM service while
leaving the journal pending until it finishes. Preserve session-specific app health; do not classify
1314 as signed out or silently skip it.

**Test:** Cover elevated-administrator entry and retained-CLI recovery with a recorded active user
session and two user sessions. Use the real token-query path or an injected caller identity, require
all expected apps back and pending false, and retain separate SYSTEM and signed-out cases.

## 12. P2 — A failed recovery-task registration does not stop the destructive uninstall

**Where:** `ports/crates/thermo-service/src/update/effects.rs:289–318,1163–1174`;
`ports/crates/thermo-service/src/update/service.rs:281–286`.

**Effect:** `recovery_task(..., true)` returns `()` for every result. A spawn error, timeout or
nonzero `schtasks /Create` exit is logged, then `uninstall()` continues to the real `/x` operations.
Consequently, when Task Scheduler registration fails, an interruption in precisely the no-product,
no-service gap still has no boot recovery. This is the only new automatic boot backstop for that gap.
The stable recovery executable's copy is also best effort, so successful registration alone does not
establish that its action has a usable image. Logging a failed prerequisite does not establish the
recovery launcher promised before the product is removed.

**Verification:** Direct control-flow verification: no branch between the `run_bounded` result and
`msiexec /x` checks success, and the helper's return type cannot propagate it. The simulation returns
before both task registration and the real uninstall branch, so its passing `review 2` case supplies
no coverage for this prerequisite. Task Scheduler was not disabled, and no real task or uninstall was
created to induce this condition on the in-use PC.

**Fix (minimal):** Make registration return a checked `Result`, require exit zero, and ensure the
protected recovery image was successfully staged before crossing the uninstall boundary. Abort that
fallback while the current product remains installed if the backstop cannot be established. Report
cleanup failures and retry removal after success rather than discarding those errors silently.

**Test:** Inject registration spawn failure, timeout and nonzero exit, plus recovery-image copy
failure. Assert **no uninstall invocation** and that the current product/service remain available.
Then verify successful registration's SYSTEM principal, exact protected executable/arguments and
cleanup after a completed recovery. Use a test task namespace or a scheduler abstraction; the
current simulation's no-op cannot discriminate these outcomes.

## Verification and limits

- `cd ports && cargo test --workspace`: passed on the Mac. These tests do not compile the Win32
  implementations; Windows behavior above was assessed separately.
- Archived exact commit `6cd3bf9` to `D:\thermo-dev\review\sol-round2-6cd3bf9` and ran
  `Tools\test-update-sim-windows.ps1 -Work <that-directory>\sim -Filter review`: **7 passed, 0 failed**.
- Scratch negative controls for 5, 6 and 9 failed as described. Scratch reproductions of 10 and 11
  failed their required recovery assertions. No mutants were applied to the actual worktree.
- A Windows cross-process lock holder was terminated by its own PID; the existing lock file was
  immediately reusable. Corrupt-policy and persistence-failure unit tests passed. Status still uses
  default policy only for display on a read error; the check path fails closed and does not overwrite it.
- Ran the exact dumpbin check against the scratch service/CLI and an existing development app, with
  the installed dynamic-CRT service as a rejecting negative control. Inspected config and build-script
  application of flags. A clean-VM install and a fresh app/MSI build remain untested.
- Inspected recovery-store protection and task action construction: entry and runners reside under
  the protected SYSTEM/Administrators store, service-triggered execution copies the trusted service
  image, and successful terminal runner completion attempts to delete the task. No new ordinary-user
  privilege escalation is asserted. Actual task registration/DACLs, boot execution and deletion were
  not exercised because the installed system was restricted to read-only inspection.
- Reviewed package holding/reverification, offer pinning, deduplicated session health, launched-PID
  journaling and simulated in-use-binary moves. No additional verified defect is asserted for those
  changes beyond the findings above. The crash points verify completed steps; they do not exhaust
  every instruction between process creation and durable launched-PID persistence.
- Final read-only PC check: installed **0.15.1 / build 117**, `ThermoCollector` **Running**; **no processes
  from this review's sandbox remain**. The worktree's pre-existing untracked `AGENTS.md` was preserved.
- `6cd3bf9` updates the Windows update documentation but does not change `CHANGELOG.md`; the project's
  review-round convention still requires the corresponding changelog coverage when these fixes land.

**Final counts: 7 fixed, 2 partially fixed; 0 new P1, 3 new P2.**

## Round 2 resolution

Phase 3b agent, 2026-11-11, uncommitted on `feat/windows` (base `6cd3bf9`). Each finding has (a) a test,
(b) the minimal fix, (c) the Windows sections of `Docs/UPDATES.md` updated. "Before" is a mutant of the
fixed tree that restores exactly the old behaviour (the old code lacks the APIs the new tests need):
the round-1 quit-everyone `QuitApps` for 10, no SYSTEM hand-off for 11, an ignored task-registration
result for 12. Each new test fails on its mutant and passes on the fix. `CHANGELOG.md` is not touched:
it holds the Mac release notes and has no Windows section yet; the coordinator adds the entry when the
Windows updater ships.

### Finding 10 — apps joining between ListApps and QuitApps (completes round-1 finding 5)

**Test.** Unit tests in `update::txn` with a two-session app model whose `quit_apps` checks the journal
**on disk** at the moment each quit is delivered (a crash may follow at once):
`an_app_connecting_during_shutdown_is_journaled_before_it_is_told` (session 2's app connects right after
the first listing; crash after the quits; every app told was journaled first, recovery restarts sessions
1 and 2 exactly once) and `undo_never_tells_an_app_it_could_not_journal` (session 2's app connects
during the undo's listing while `fail:journal-write@undoing` breaks the journal: only the journaled
session's app is told). Before (round-1 `stop_apps_journaled` restored as a mutant: quit whoever is connected at
that moment): both fail their journal assertions. After: pass. A sim case cannot place a connection deterministically
between the two pipe requests, hence unit tests. **Fix.** `QuitApps { run_id, pids }`: the service
notifies exactly those connected apps (`apps::quit`), never one registered later. The runner lists,
journals new sessions durably, tells exactly the listed apps, and lists again (at most three rounds), so
a late app is journaled before it is told. A forward journal-write failure stops the update; in an undo
an app whose session could not be journaled is left running (its in-memory entry is dropped). **Docs.**
Transaction table, `apps_stopped`; test notes.

### Finding 11 — administrator recovery cannot relaunch user apps (completes round-1 finding 2)

**Test.** The simulation now models identity: only the simulated service and the simulated Task
Scheduler start "SYSTEM" processes (`THERMO_SIM_SYSTEM`); a simulated app launch from anything else fails
with 1314, as the real `WTSQueryUserToken` does. Sim case *review 2* now records an app session before
the crash in the downgrade-uninstall gap and requires, via `status` and via the entry point, nothing
pending, exactly one restarted app and no 1314 in the log. New sim case *round 2 review 11*: the
SYSTEM hand-off cannot be set up (`schtasks` exit 1) → the administrator's entry point restores the
product but exits **16**, pending, 1314 logged and not treated as signed out; then `thermo update status`
lets the restored service finish (0, nothing pending). Before (mutant without hand-off): *review 2*
fails (`an administrator's run tried to start the app`). After: both pass. The signed-out and
service-run (SYSTEM) cases remain in *review 4* and the crash loop. **Fix.** `effects::is_system` (real:
the token is S-1-5-18). When not SYSTEM, the entry point (`recover_entry`) and the `status` fallback
(`recover_without_service`) write the run request, register the one-off task
`\Thermo\UpdateRecoveryNow` (SYSTEM, highest) running
`thermo-update-recover.exe --update-recover --update-run <id>`, start it (`schtasks /Run`) and wait for
that run's result (giving up after a minute without a runner); the SYSTEM run deletes the task. Only if
the task cannot be set up does the administrator recover alone, which then stays pending (16) as above.
**Docs.** "Recovery"; test notes. **Not verified here:** a real `schtasks /Run` hand-off on the PC, which
would need a real interrupted transaction and an elevated SYSTEM task (the installed build 117 was not
touched). The real identity check and the task command line were checked by reading the code only.

### Finding 12 — a failed recovery-task registration did not stop the uninstall

**Test.** New sim case *round 2 review 12*. The simulated Task Scheduler records tasks in
`<sim>\scm\tasks\*.json` (never a real task), and the fault hook `scm\task-fault` makes it fail to start,
time out or exit 1, or makes the entry point unstageable. With each fault, `thermo update rollback --yes`
over a package that refuses the downgrade must fail with **no** `msiexec /x`, report "the boot-time
recovery could not be set up", and keep 201 installed and its service healthy. Then, without a fault, a
crash right after the uninstall leaves the task registered as SYSTEM, at start-up, running exactly
`Updates\bin\thermo-update-recover.exe --update-recover` (byte-identical to the runner image), and
`status` recovers and removes it. Before (mutant: result ignored): `rollback succeeded without a
backstop (spawn)`. After: pass. **Fix.** `effects::boot_backstop` returns a `Result`:
`stage_recover_entry` (copy of the runner image, checked byte for byte) and `task_create` (`schtasks
/Create`, exit 0 required; spawn failure and the 30 s timeout are errors). `uninstall` calls it before
`msiexec /x`, in the real and the simulated path, and fails without uninstalling; the transaction then
ends with the current product in place. Task removal (`remove_boot_task`) checks `/Query` first and logs
a failed `/Delete`, which the next runner retries. **Docs.** Transaction table, `uninstalling`; test
notes. **Not verified here:** real `schtasks` failures and the real task's principal (read in code only).

### Verification

- Mac (`ports/`): `cargo fmt --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` clean;
  `cargo test --workspace` 260 passed, 0 failed.
- PC (`D:\thermo-dev\upd`, simulation roots only; installed build 117 untouched): full Windows update simulation **40 passed, 0 failed** (38 earlier cases plus the two
  round-2 cases), no simulation process left, no real `Thermo\*` scheduled task created; mutant run
  `-k review`: 7 passed, 2 failed (*review 2*, *round 2 review 12*) as described above; `cargo clippy -p
  thermo-service -p thermo-cli -p thermo-app --all-targets -- -D warnings` clean.
