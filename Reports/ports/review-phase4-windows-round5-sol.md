# Windows phase 4 parity — round-5 review

Reviewed **759d5fc** on `review/windows-phase4-round5`, 2026-11-13, including
`git diff e98c1bd...759d5fc`, the round-4 report, the redesign report and runbook,
and `/Users/sgdovin/git/thermo/AGENTS.md`. Re-read center rounds, scheduled
check/auto-install, inbound update, client/CLI apply and rollback, service startup,
runner entry, post-update launch and administrator recovery end to end.

**Round 5: 3 findings**

**0 P1; 3 P2: retained finding 13 and new findings 14–15.** The redesign removes
several problematic ownership paths, but service activity still has gaps and the
stalled-runner procedure remains incomplete. This is source review and local Mac
verification, **not Windows compilation or runtime sign-off**. No source fixes,
installation, Windows PC/NAS/other-machine access, other agents or push. Only this
report is committed.

## Status of findings 5, 11, 12 and 13

| Finding | Status | Assessment |
| --- | --- | --- |
| 5 — competing update interrupts remote-first ordering | **Partially closed overall; original same-app scheduling race closed** | The round holds `OPERATION` across peer replies and its apply call; periodic and inbound operations use the same atomic guard. Existing activity is now checked before either kind of round. The remaining service evidence gaps in 14/15 still permit admission during unresolved work. Installs started elsewhere during a round are the explicitly accepted, documented limitation, not a finding here. |
| 11 — ambiguous outcomes release ownership without inactivity evidence | **Partially closed** | **11.2 and 11.3 are closed by removal:** no `watch_run`, reservation handoff into `install`, `Applied::Uncertain`, or `ClientError::uncertain_run` remains. Discarding `RunResult.pending` in `Real::wait` affects display only; a recover-first error no longer decides future admission. Each new round asks service status, combining `busy || pending`. **11.1 is fixed for a successfully marked runner in an uninterrupted start, but not all starts/status interleavings:** 14/15. |
| 12 — restart/startup recovery bypasses app ownership | **Closed at the redesign level** | The ownership premise is removed. A fresh app and `--after-update` do not need to restore a reservation: `begin_round` asks the service every time. Startup recovery remains a service run, covered normally by marker/lock/journal. The old unreserved-startup path is no longer an independent bypass. This closure depends on repairing the service evidence defects in 14/15. |
| 13 — indefinite busy lacks a safe documented way out | **Partially closed; retained P2** | The infinite Unknown watcher/app reservation is removed. Refusals identify the cause, settings/service repair is documented, and the approved remote-only Unknown exception has its panel note. The documented procedure still has no completion path for a live, permanently stalled runner; details below. |

The displayed `UiState` is not used as evidence that the service is idle.
`follow_run` holds no guard and only writes the monitor state. `center::refresh`
still consumes an Error to complete the panel round (`center.rs:205–223`), but
any new round then asks the service; that error cannot bypass its busy/pending
answer. CLI apply/rollback use service responses, not the app's remembered
run/result. Administrator fallback necessarily reads the
protected store when the service is unavailable; the retained exclusive lock is
still the serialization mechanism there. No additional local-state authority
problem was found in these paths. An accepted runner that refuses before quitting
the app produces Error and `refresh` clears the center round.

The approved policy for a round **without this PC** is implemented: Unknown
permits the round with the note, answered busy/pending refuses it. A round with
this PC requires answered idle. I do not treat that policy change, or the absence
of a service lease against a genuinely new external install, as a defect.

## 13. P2 retained — the procedure does not resolve a live stalled runner

**Where:** `ports/crates/thermo-service/src/update/activity.rs:45–50`;
`ports/crates/thermo-cli/src/update.rs:571–581`;
`ports/crates/thermo-service/src/update/client.rs:914–929`;
`Docs/UPDATES.md:984–997`.

**Effect:** Busy is no longer permanently latched by an absent request or an app
watcher, but it can remain true indefinitely for a live runner that never
publishes a result. For example, suspend a correctly marked runner before its
lock, as runbook 24 already proposes. There is no age/progress limit for that
marker, deliberately. Restarting Thermo or the service does not change the
runner's identity. Both kinds of round remain refused and apply exits 5.

The production recovery instructions say that the runner finishes or is detected
dead, but do not say what to do when neither happens. With no journal, `status`
does not start recovery at all; with a pending journal **and busy=true**, it only
reports `in_progress`. Running it as administrator does not change that. Starting
an already running service cannot help, and the direct recovery entry point
cannot safely cancel the still-live runner. The simulation runbook's instruction
to end a test-owned process is not a supported production recovery procedure.

**Fix (minimal):** Keep live-runner gating; do not expire its marker and call it
idle. Extend the production procedure to cover a verified stalled runner, with
enough identity/log information to distinguish it from Windows Installer and
other processes. Document a supported controlled termination/reboot route that
ensures the runner and any installer work can no longer act, then finishes any
pending journal through administrator recovery and verifies answered idle.
Do not prescribe deleting markers/journals, restarting only Thermo, or repairing
the product while an unresolved installer can still act.

**Test:** Keep a marked runner alive without a result beyond all client waits,
both before its lock and with a pending journal. Verify service/app restarts do
not falsely clear busy. Exercise the documented recovery route in a Windows
simulation and verify no old runner/installer can act after the next round starts.
The Mac probe confirmed that an old live marker remains activity independent of
its age; no native process was suspended or terminated here.

## 14. P2 — runner activity is lost across incomplete start publication

**Where:** `ports/crates/thermo-service/src/update/service.rs:266–288,334–358,705–709,819–823`;
`ports/crates/thermo-service/src/update/activity.rs:32–63`;
`ports/crates/thermo-service/src/update/runner.rs:207–231`;
`ports/crates/thermo-service/src/update/effects.rs:160–180`.

**Effect:** `STARTING` covers a normal `start_runner` call, but durable activity is
published **after** the detached child has started. An ordinary runner does not
write its own accepted marker or require it before acquiring the lock:

1. Hold the child before lock acquisition, then crash the service after `spawn`
   succeeds but before the accepted-marker write. The child survives; the service
   counter does not. On restart there is no journal yet and only a non-handed
   request. `runner_in_flight` ignores that request and status answers idle. The
   app admits a round, then resuming the already-started child can quit it.
2. A marker write failure is logged and `spawn_runner` still returns `Ok(())`.
   Once `Starting` drops, the same invisible-live-runner state exists without any
   service crash. A failed creation-time lookup likewise writes `created=0`;
   subsequent `alive(pid, 0)` does not establish that this actual child is alive.
3. There is also an earlier uncovered handoff: commit/rollback drop their lock
   **before** entering `start_runner` and incrementing `STARTING`. Pausing that
   request thread between these statements permits another status thread to
   answer idle while the accepted operation is still proceeding toward spawn.

These are gaps in work already being accepted/started, not the documented case
of someone initiating a new install during a round. The pure activity test
assumes a valid marker already exists and therefore does not cover them.

**Fix (minimal):** Make ownership continuous from the held upload/rollback lock
through a durably identified child. Increment the in-service start guard before
releasing that lock. Use a launch/publication handshake that survives service
death: a child must not proceed to effects without its durable identity being
recorded, and startup must reconcile an incomplete launch. Handle identity/write
failure by retaining authoritative activity or ensuring the child cannot act;
logging it and returning success is insufficient. Keep stale-request cleanup
based on actual liveness/reconciliation rather than counting every request forever.

**Test:** Add separate fail/crash barriers after lock release, after child creation
but before marker publication, and on marker-write/creation-time failure. Keep the
child before its lock, restart the service where applicable, and assert busy or an
explicit Unknown response until the child is safely reconciled. Resume it and
verify no admitted round is interrupted. The Mac probe used the production
`runner_in_flight` with manufactured missing/unusable/zero-birth marker states;
all were omitted. Native spawn/service-crash behavior remains source-inspected.

## 15. P2 — status can combine an old idle journal with new idle runner evidence

**Where:** `ports/crates/thermo-service/src/update/service.rs:368–384`;
`ports/crates/thermo-service/src/update/activity.rs:45–46`;
`ports/crates/thermo-service/src/update/runner.rs:291–305,320–323`;
`ports/app/src-tauri/src/updates.rs:188–201,316–321`.

**Effect:** `status_info` loads the journal **before** probing lock/start/runner
activity, without a consistent snapshot or retry. Consider an already-marked
runner held before its transaction, with the previous journal terminal:

1. Status loads the old terminal journal and pauses before its busy calculation.
2. The existing runner takes the lock, starts its transaction, fails with a pending
   journal (for example rollback incomplete), publishes its result, and releases
   the lock.
3. Status resumes: no lock/start counter is held and the result file suppresses
   runner activity. It returns **busy=false, pending=false**, using the old journal,
   although the current journal is pending.

The runner/start evidence or the pending journal covered the operation throughout,
but this combined response describes neither state. `begin_round` trusts it and
admits a round; subsequent startup/CLI recovery of the actual pending transaction
may still quit the app. This is not a new external install after an idle answer.
The load order predates the redesign, but is now part of its admission authority.

**Fix (minimal):** Establish a consistent idle observation across activity and the
current journal, using synchronization or a generation/retry protocol shared with
starts and completion. At least re-read the journal after idle activity is
observed rather than returning a cached pre-run terminal journal; account for
concurrent starts as in 14. Do not let an existing result hide a pending journal.

**Test:** Barrier the status request after its journal read, finish the existing
runner with `pending=true`, then resume status. It must report busy/pending or
retry, and both kinds of round must be refused. A deterministic Mac probe used
the production `Journal`, `Lock`, `runner_in_flight` and the same status read order:
the calculated answer was idle while reloading the disk journal proved pending.
The complete Windows `status_info`/pipe path was not compiled or run.

## Updated likely compile/runtime issues on Windows

- **No definite new Windows compile error established.** `Starting`'s RAII counter,
  the accepted-marker initializer and the CLI row have no identified type/API
  mismatch by inspection. These `cfg(windows)` branches remain **uncompiled and
  unrun**. Passing Mac tests does not validate them.
- A valid pid+creation-time marker rejects a stale marker after process death,
  reboot or ordinary PID reuse; an unstarted handed request expires after 90 s.
  Neither a plain stale request nor a dead identity inherently creates permanent
  busy. Creation-time/access errors are collapsed to absence, however, including
  the zero-birth publication case in 14; they are not positive evidence of death.
- The counter drops on ordinary errors/unwinding and does not acquire an app-lifetime
  owner. It cannot survive a service crash or cover calls to `spawn_runner` made by
  a different process. Normal administrator fallback has its pending journal as
  additional coverage; that does not repair the ordinary pre-journal launch gap.
- A live stalled marker or held lock can remain busy indefinitely (13). A pending
  journal can also remain pending when actual repair keeps failing (exit 16);
  retaining that evidence is correct. No app timeout should clear either.
- Native checks still owed include runner publication failures/service restart,
  status/completion ordering, the accepted-but-refused center path, the production
  stalled-runner recovery procedure, and existing runbook 7–26. Earlier unresolved
  platform checks remain: MSI/ACL behavior, registry/ancestor and held-path tests,
  ShellExecuteEx/UAC, birth/exit races, cross-user/UIPI and privilege diagnostics.
- **Native Mac behavior is unchanged by this diff:** no `Sources/`, Swift tests,
  Package.swift or Mac installer files changed. The edited CLI output is in its
  Windows implementation; service runtime changes are Windows-only. The Rust app
  is shared port code and its Mac-hosted tests do exercise the revised orchestration.

## Verification on this Mac

- `cargo test --workspace --offline`: passed. The app's eight update tests and
  the new service activity test passed; Windows-only integration targets ran zero
  tests here. The optional Swift interop fixture is not Windows runtime coverage.
- `cargo clippy --workspace --all-targets --offline -- -D warnings`: passed.
- `cargo fmt --check` and `git diff --check`: passed.
- `swift test --filter 'ThermoCoreTests\.(UpdateTests|UpdateTransactionTests|RemoteUpdateTests|UpdatePlanTests)'`:
  **42 passed, 0 failures**. An initial slash-based filter matched no tests and is
  not counted.
- A temporary probe outside the repo exercised the production activity/journal/lock
  primitives as described above. No production source was modified and no probe
  is committed.
- Existing duplicate `update-sim` example output-name warnings remain unrelated.
  No release/publish script or browser was used.
