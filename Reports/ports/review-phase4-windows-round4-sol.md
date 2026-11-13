# Windows phase 4 parity — round-4 confirmation review

Reviewed **e98c1bd**, `git diff 4627676...e98c1bd`, on
`review/windows-phase4-round4`, 2026-11-13. Read the canonical
`/Users/sgdovin/git/thermo/AGENTS.md`, round-3 report, fixes e2efb27/e5e6a9d,
"Round 3 fixes", runbook step 23, and the complete reservation lifecycle:
center check/round, scheduled check, inbound update, apply, watcher, launch recovery
and after-update launch.

**Round 4: 3 findings**

There are **0 P1; 3 unresolved P2: retained finding 11 and new findings 12–13**.
Finding 5 remains partially closed. This is source review and Mac verification,
not Windows compilation or runtime sign-off. No Windows PC, NAS, other machine or
other agent was accessed; nothing was installed. No source code was changed.
Only this report is committed, without pushing.

## Finding status

| Finding | Status | Assessment |
| --- | --- | --- |
| 5 — competing local update interrupts remote-first ordering | **Partially closed** | Atomic reservation and transfer through the install watcher work within one process. Remaining release-evidence gaps in 11 and restart/startup recovery in 12 still admit a remote-only round while local work can subsequently quit Thermo. |
| 11 — ambiguous outcomes free the updater before inactivity is established | **Partially closed** | The reported install-commit/reply-loss path now preserves the generated run ID and reservation. Settings failure, unreachable/unasked status and busy beyond the old retry limit retain it. However, the service's idle flags do not cover every starting runner; pending results lose their pending flag; recover-first errors can still escape as definite failures. Details below. |
| 12 — launch/recovery bypasses the reservation | **New P2** | A fresh app starts free even when the service has unresolved work, and launch recovery starts without taking or transferring a reservation. |
| 13 — indefinite reservation lacks a safe documented recovery procedure | **New P2** | Permanent Unknown leaves Updating and blocks all center rounds indefinitely. The docs describe waiting forever but do not explain a safe way to recover or deliberately retire an unavailable updater. Restart alone bypasses the safety gate (12). |

The prior closures of 1, 7, 8 and 10, and 9's original definite-failure stale-busy
bug, remain consistent with this diff. Findings 2, 3, 4 and 6 are not reopened.

## 11. P2 retained — release still has paths without adequate inactivity evidence

**Where:** `ports/app/src-tauri/src/updates.rs:218–224,249–265,438–457`;
`ports/crates/thermo-service/src/update/service.rs:275–325,328–348,669–673,819–843`;
`ports/crates/thermo-service/src/update/client.rs:919–934,960–964,1088–1100`;
`ports/crates/thermo-service/src/update/runner.rs:141–153,216–237,291–305`.

**Effect:** The transport classification fix is correct for the install commit, but
these remaining cases still violate the stated release rule:

1. **An idle status can coexist with a starting runner.** Commit releases its upload
   lock, writes a run request and spawns the runner, without waiting for the runner to
   take the update lock. `status_info` derives busy only from that lock and pending
   only from the journal. Meanwhile `result(run_id)` explicitly reports a request
   file as `Pending { phase: "starting" }`. Hold the spawned runner before its lock
   acquisition for longer than `RESULT_LOOK`: the result look times out, status
   answers busy=false/pending=false, and `watch_run` releases. The runner can then
   resume and quit Thermo during a newly admitted remote-only center round. A status
   answer is genuine, but its two flags do not prove the absence of queued work.
2. **A result is not always terminal.** The wire `RunResult` can have pending=true,
   including `rollback_incomplete`. `Real::wait` discards pending and keeps only
   result/message; any Ok immediately ends the watcher without a service query.
   That frees the app gate with a transaction still pending, even while the writer
   is finishing under its lock. Later service recovery may still stop/restart apps.
   Repeatedly reading the same pending result must not be mistaken for resolution.
3. **Recover-first can start work before returning a supposedly definite apply error.**
   `apply` invokes `recover_first` before generating/sending the install commit.
   `recover` starts a service-generated recovery run before answering. A lost Recover
   answer, or a failed wait after its acknowledged Started, returns an ordinary
   `ClientError` with no uncertain run. `Real::apply` therefore returns Err and
   `install` releases immediately, though recovery may still be running. This is the
   same uncertainty issue as 11 at a second request boundary; the new install-commit
   annotation does not cover it.

**Fix (minimal):** Keep the new commit annotation, but make release depend on an
activity contract that also accounts for accepted/starting runners and pending
recovery. Preserve `RunResult.pending` through the backend. Reconcile pending results
and recovery-start uncertainty under the existing reservation; obtain an authoritative
activity/run identity when the recovery reply is lost. Do not merely count request
files forever: stale requests need reconciliation with runner identity/liveness or an
explicit resolved/cancelled state. Definite pre-start failures must remain retryable.

**Test:** Add monitor/backend cases for Pending(starting) with busy=false/pending=false,
a result with pending=true, and recovery accepted/reply lost or recovery wait failure.
Assert that a remote-only reservation remains denied until authoritative resolution,
then becomes available. Extend the simulation runbook with a runner held **before lock
acquisition**, a pending result, and a lost Recover reply; step 23's break before quit
alone does not cover these distinctions.

A temporary Mac probe extracted the unchanged production `reserve`, `install`,
`watch_run` and activity classification, with notification/logging and backend I/O
stubbed. Both the starting-run status case and the pending-result projection admitted
`reserve("remote-only center")`; the latter made zero service queries. This validates
the monitor decisions, not a native suspended Windows runner or lost pipe reply.
The recover-first path above is source-inspected, not natively fault-injected.

## 12. P2 — app restart and launch recovery bypass unresolved-operation ownership

**Where:** `ports/app/src-tauri/src/updates.rs:44–46,85–108,472–490,678–717`;
`ports/app/src-tauri/src/center.rs:309–327`;
`ports/app/src-tauri/src/main.rs:1227–1230`.

**Effect:** Reservations and Updating are process-local. Quit/crash and reopen while
an accepted/uncertain run is held before its quit phase: the new process has Idle and
OPERATION=None, with no persisted run identity or startup reconciliation barrier.
`start` queries status on a detached worker, but even a successful busy/pending answer
never establishes ownership. If pending and not busy, it calls `recover`, discards the
run ID and never watches that recovery under a reservation. A remote-only center round
can reserve and ask peers while the old runner or new recovery subsequently quits the
app. This persists after the startup status query completes; it is not only a brief
startup race. `after_update` waits for a result for notification purposes without
reserving either.

**Fix (minimal):** Establish a startup reconciliation gate before update operations
are exposed. Restore an unresolved app run or adopt service activity, retain ownership
while activity is unknown/active/pending, and transfer launch recovery into the same
monitored lifecycle. Release once activity is positively resolved; successful normal
post-update launch must not remain busy forever. An explicit service-side activity
identity would avoid relying solely on app-local persisted state.

**Test:** Start a fresh monitor with a busy service, pending idle service, and an
unreachable service after a saved uncertain run. Gate launch recovery before quit and
try center check, a remote-only round, scheduled work and inbound update. None may
bypass unresolved activity; a later resolved answer must permit them. Include normal
`--after-update` launch so the new barrier has a tested release path.

The temporary probe initialized the production monitor's fresh-process values with an
active backend. `reserve("remote-only center")` succeeded without querying that backend.
The launch worker's failure to reserve/adopt activity was verified by source inspection;
no app or service process was restarted for this review.

## 13. P2 — permanent uncertainty leaves no safe documented way out

**Where:** `ports/app/src-tauri/src/updates.rs:438–467,546–559,601–612`;
`Docs/UPDATES.md:960–970`; runbook steps 20(d) and 23 in
`Reports/ports/phase4-windows-parity.md`.

**Effect:** With unreadable settings or a permanently unreachable/uninstalled service,
no readable result and no recoverable pending journal, every look ends without proof
and the watcher retains its reservation forever. The app keeps showing Updating;
inbound requests answer busy, scheduled checks skip, and even remote-only center rounds
cannot run. The failure/reason/run ID goes to the log, not a recoverable user-facing
state. The documented indefinite wait is intentional, but the documentation provides
no procedure for this permanent case. Simply restarting the app clears the gate and
is unsafe as an unconditional remedy (12).

Existing Windows recovery documentation does explain starting a stopped service,
admin `thermo update status`, and the protected recovery entry point for a **pending
transaction**. Those are useful when recovery can restore a working service. They do
not establish a safe reset for permanently absent/unreachable service with no pending
transaction, or unreadable settings. The runbook only tests eventual restoration.

**Fix (minimal):** Preserve fail-closed ownership but expose a stalled/unknown outcome
with run ID and actionable diagnostics. Document a supported recovery sequence: repair
settings/access or restore the service, recover pending work, and reconcile to confirmed
inactivity. Cover deliberate service removal too: require authoritative confirmation
that no runner or queued/recoverable work can later act before clearing ownership or
restarting as a reset. A timeout or an unconditional Cancel/restart is not that proof.
The user need not be able to override unresolved active work; they do need a safe,
documented route to a resolved state.

**Test:** Keep settings failure, service-not-installed and service-unreachable permanent
across many looks; assert the reservation stays held but a stalled explanation and
recovery instructions are available. Then exercise the documented repair/retirement
procedure and assert the gate becomes usable without admitting a still-live runner.
A fake-backend case can cover the monitor; service restoration/removal needs the future
Windows simulation fixture.

## Explicit liveness answers

| Scenario | Current behavior | Safe, documented way out? |
| --- | --- | --- |
| Service temporarily unreachable | Result looks retry; gate remains held until readable result or answered idle. | Existing service-start/pending-recovery instructions can restore progress. |
| Service permanently unreachable or uninstalled, no readable result | Current process can stay reserved indefinitely; fallback recovery helps only if a pending journal is available and accessible. | No complete permanent-failure/reset procedure; finding 13. |
| Settings stay unreadable | Every look/status classification is Unknown; retained indefinitely. | Repairing settings can restore progress, but the stalled state and reset conditions are not explained to the user. |
| Run ID never known to a reachable service | `client::wait` returns an error after over 90 s of Unknown observations; a subsequent answered idle releases with an unknown-result error. | This case is not inherently an infinite latch. That idle evidence has the queued-run limitation in 11. |
| App restarted while reserved | Reservation disappears; startup recovery does not replace it. | Restart is not a safe general escape; finding 12. |

## Updated likely compile/runtime issues on Windows

- **No definite new Windows compile error established.** The changed upload closure
  borrows the optional run ID immutably and is reusable for send/reply errors; `Purpose`
  supports the equality check. `ClientError` construction remains through its constructor;
  no missing struct-field initializer was found. All Windows-only branches remain
  **uncompiled and unrun** on this Mac.
- The installed-chain positive test now skips only when no install is detected.
  `THERMO_EXPECT_INSTALLED=1` makes location/security rejection fail, and successful
  execution prints the held chain. This closes the earlier misleading-skip note by
  inspection. Runbook 16 must still record the non-skipped result and actual UAC launch.
- Earlier native risks remain: default MSI ACL compatibility with the conservative
  evaluator, registry/ancestor fault cases, held-path rename/write denial, ShellExecuteEx
  while pins are retained, process birth/exit races, cross-user/UIPI behavior, and helper
  privilege diagnostics. Mac tests cannot establish these. No new evidence reopens
  the prior source-level security closures.
- The remaining lifecycle/runtime defects are 11–13 above. The existing new backend
  tests prove handling of the observations they script; they do not prove the service's
  idle flags include a spawned runner or preserve the wire result's pending flag.
- `RESULT_LOOK=600 s` is a nominal per-look loop deadline, not a hard end-to-end bound:
  nested pipe requests/status/recovery can consume time before that loop rechecks its
  clock. There is deliberately no total retry bound. The old 20-look/~10-hour bound
  is gone; do not restore it as a substitute for safe inactivity evidence.
- Windows runbook steps 7–23, MSI/ICE and real upgrade checks remain owed. Add the
  above recovery, pre-lock and restart cases before claiming parity runtime sign-off.

## Verification on this Mac

- `cargo test --workspace --offline` from `ports`: passed, no test failures.
  Windows-only integration targets ran **0 tests** here. Existing optional Swift
  interoperability fixture behavior is not additional Windows coverage.
- `cargo clippy --workspace --all-targets --offline -- -D warnings`: passed.
- `cargo fmt --check` and `git diff --check`: passed.
- Temporary extracted-production-code probe: confirmed starting-run idle release,
  pending-result release, fresh-process admission without service reconciliation,
  and retention through 40 Unknown observations followed by release on an idle answer.
  The probe is outside the repository and is not committed. It uses accelerated fake
  waits; it makes no elapsed-time or native pipe/installer claims.
- Existing duplicate `update-sim` example output-name warnings remain unrelated.
  No Swift source changed; no additional Swift build, release/publish script, browser,
  installation or machine connection was used.
