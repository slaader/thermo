# Windows phase 4 parity — round-6 final review

Reviewed **5352b86** on `review/windows-phase4-round6`, 2026-11-13:
`git diff 759d5fc...5352b86` and a final source pass over the Windows phase-4
changes in `git diff 9521048...5352b86`, excluding the Linux implementation/merge.
Read `/Users/sgdovin/git/thermo/AGENTS.md`, the preceding review reports,
"Round 5 fixes", production recovery instructions and runbook steps 27–30.

**Round 6: clean**

**0 P1; 0 P2.** No new finding 16 is established. Findings 5, 11, 13, 14 and
15 are closed at source-review level. This is **not Windows compilation or
runtime sign-off**: Windows-only code, tests, the service and MSI remain uncompiled
and unrun here. Native verification below remains necessary before claiming
Windows parity is verified.

No source fixes, installations, Windows PC/NAS/other-machine access, other agents,
release or push. Only this report is committed.

## Status of findings 5, 11, 13, 14 and 15

| Finding | Status | Assessment |
| --- | --- | --- |
| 5 — competing update interrupts remote-first ordering | **Closed for the reported defect** | The center round retains the app's atomic operation guard through peer replies and its own apply call. Scheduled and inbound operations share that guard. Each new round asks the service, whose busy/pending evidence now covers the reported start and completion interleavings. An install newly initiated elsewhere during a round remains the explicitly accepted no-lease limitation. |
| 11 — ambiguous outcomes free admission without inactivity evidence | **Closed** | Admission no longer follows a watcher, UI error or projected result. Every round queries service activity; `Real::service` combines `busy || pending`. The previous 11.2/11.3 watcher/uncertainty ownership paths remain removed. The remaining 11.1 service-evidence defects are addressed by 14 and 15 below. |
| 13 — live stalled runner has no supported completion path | **Closed by documentation and diagnostics; native exercise owed** | CLI status now identifies the run, runner pid and timestamp when available. `Docs/UPDATES.md`, "When this PC stays busy", step 4 specifies restarting Windows, recovering any pending journal and checking both Running now and Pending recovery are no. It preserves live-runner gating and warns against deleting store files, manual process termination or repairing while busy. This is a usable route for the previously uncovered permanently live runner, including one stalled before its journal exists. |
| 14 — runner activity lost across incomplete start publication | **Closed by inspection** | Commit and rollback acquire `Starting` before releasing their update lock. `start_runner` also counts its own work. Spawn identity/record failures return errors. The child must match its own nonzero pid/creation-time record before acquiring the transaction lock or entering `run_locked`; missing/unusable publication leads to bounded waiting and exit without transaction effects. The direct recovery entry publishes its own identity too. |
| 15 — old idle journal combined with new idle runner evidence | **Closed** | An idle answer reads activity and journal while retaining the same update lock. A runner cannot change the journal between these observations. Failure to obtain that lock produces busy, including lock-check errors. A result file suppresses that runner's activity but cannot suppress the independently loaded pending journal. |

## Final lifecycle pass

The relevant implementation points are
`ports/crates/thermo-service/src/update/activity.rs:50–145`,
`service.rs:266–391,710–715,827–830`, and
`runner.rs:212–252,490–565`.

For the round-5 start cases, the coverage is continuous across the upload or
rollback lock, the in-service start counter and the identified child. If the
service dies before publication, losing its counter does not authorize the child
to act: the handshake still fails. If it dies after publication, the durable
identity remains visible to the restarted service. An unreadable own creation
time or zero record fails the child's handshake. A record-write error is no
longer reported as a successful start.

The recovery entry's marker writes still use best-effort error handling, but
their failure is followed by the same handshake; it cannot fall through into a
transaction merely because the write was attempted. Normal administrator
fallback and service-start recovery additionally have the pending journal as
admission evidence. A recovery request delayed until another runner has already
finished rechecks the journal under its lock and returns nothing-to-do rather
than starting a new install from that old pending observation.

For 15, `_read` remains alive through both activity evaluation and `Journal::load`.
If the lock is unavailable, the journal may change while read, but the answer
already says busy and cannot admit a round. The successful-lock branch is the
one that must establish a consistent idle answer, and it does. The added unit
test verifies the lock is still held during the read and that a published result
does not hide a pending journal.

`begin`, rollback and administrator fallback now retry transient lock contention;
the runner already retries. These are bounded retries, not a guarantee against
an arbitrarily stalled status reader or sustained competing requests. Such a
case safely refuses work and does not establish another P2.

The app's `follow_run`, startup recovery and `--after-update` path remain display
or recovery clients; none grants later admission from its remembered UI result.
Restarting the app therefore does not bypass an answered service busy/pending
state. The approved remote-only Unknown policy remains implemented with its panel
note. It deliberately permits a round when the service cannot answer; I have not
reclassified that accepted policy or a genuinely new external install as a defect.

## ListApps / QuitApps side effect

**No new finding.** `service.rs:505–527` already authorizes these requests on
`Lock::held`, not on the caller being the recorded runner. A successful status
snapshot now holds that lock while reading files and checking process identities,
so a concurrent request can pass this check during a longer interval than the old
acquire-and-release probe. There is no strict millisecond upper bound on file or
process queries.

That increases the opportunity to use the existing gate; it introduces neither
a broader pipe audience nor a new privileged operation. Thermo Users members
could already hold the upload lock and reach these handlers. The effect remains
listing/notifying Thermo app instances and asking them to close, including an
interrupted panel, not arbitrary process control or MSI execution. Within this
review's stated threat model, this is not a new P1/P2. Authenticating the runner
would be a separate hardening change, not a required parity fix.

## Whole phase-4 P1 pass

No remaining P1 was established in the complete Windows phase-4 change set.
Rechecked these paths beyond the round-5 delta:

- **Elevation:** only the registered installed executable is selected; registry
  owner/DACL checks and the entire pinned path chain remain in place. Directory
  pins omit delete sharing, the executable also omits write sharing, and the
  vector survives shell launch/wait. Arguments contain a fixed action and numeric
  identity; the protected working directory is explicit. The one-action helper
  runs before Tauri/settings, rechecks names and birth, and scopes debug privilege
  to that helper. Prior P1 findings 1/7 stay closed by inspection.
- **Process actions and remote signal:** birth-verified handles, live/exit checks,
  action-handle image policy and critical-process refusal remain intact. Remote
  action requires the same nonempty user SID and known unelevated target integrity;
  it never offers UAC. Default-off settings, authentication, request validation,
  throttling and platform/build gates remain connected through the share handler.
- **Update orchestration:** center, scheduled and inbound paths share the operation
  guard; peer request handles permit awaiting replies without holding the remote
  registry lock; this PC is applied after those replies. Service locking still
  serializes transaction effects, and runners recheck requests under that lock.
- **Installer and interop:** PawnIO setup execution/payload/feature references are
  removed together; signed modules remain. Rust/Swift signal types and fixtures,
  Windows reply wording, and same-platform feed comparison are consistent. New
  menu/panel text is inserted as text, not executable HTML.

## Verification on this Mac

- `cargo test --workspace --offline`: **335 passed, 0 failed**, including the three
  activity tests and app orchestration. The Swift-interop test can skip its decoder
  step; this invocation did not require it, so actual Swift decoding is not claimed.
  Windows-only integration targets ran **0 tests** here.
- `cargo clippy --workspace --all-targets --offline -- -D warnings`: passed.
- `cargo fmt --check` and `git diff --check`: passed.
- `swift test --filter 'ThermoCoreTests\.(RemoteProcessControlTests|UpdatePlanTests|ProcessControlTests|UpdateTests|UpdateTransactionTests|RemoteUpdateTests)'`:
  **54 passed, 0 failed**.
- `node --test 'ui/test/*.test.ts'` in `ports/app`: **5 passed**. These existing
  focus tests do not exercise the new popups/update center. TypeScript checking
  was not run: this worktree has no installed UI dependencies; none were installed.
- Spot-checked changed Windows imports/call shapes against the locally cached
  `windows` 0.62.2 bindings. This is inspection, not cross-compilation.
- Existing duplicate `update-sim` example output-name warnings remain unrelated.
  No release/publish or live-daemon test was run for this report-only task.

## Likely compile/runtime issues on Windows — final runbook list

1. **No definite Windows compile error identified; compilation remains outstanding.**
   Build/clippy/test all Windows workspace targets, including `control_windows`
   and `acl_windows`, and build the real Tauri app/MSI. Mac checks exclude the
   native service/runner/client, Win32 control, UAC and Windows CLI implementation.
   Confirm feature-gated binding imports and actual linker/SDK availability there.
2. **Start publication and identity:** run 28(a–c), plus creation-time lookup
   failure, zero/foreign records and delayed publication on both sides of the
   30-second wait. Prove the intended write failure actually occurs in 28(c);
   do not infer it solely from the chosen filesystem attribute. Verify the child
   performs no quit/MSI action without its own usable record, and a crash after
   publication remains busy across service restart. Process-query/access failures
   are still collapsed to false by native `effects::alive`; native tests must
   establish ordinary SYSTEM/admin runner identities are readable as assumed.
3. **Snapshot and contention:** run 27 with actual pipe concurrency, a runner held
   before its lock, pending completion and simultaneous begin/rollback. Assert
   no idle answer hides pending work. Brief contention should retry successfully;
   a deliberately long pause may return busy. The busy branch is conservative,
   not a coherent snapshot of every other status field.
4. **Recovery and reboot:** run 29 for both SYSTEM-task handoff and administrator
   fallback, including failed marker publication. Run 30 before and after journal
   creation. The real reboot route needs a disposable Windows VM: ending only
   simulation processes is a useful model, not proof of Windows Installer/SCM/boot
   task behavior. Verify pending recovery completes, both flags become false and
   no pre-reboot runner/installer can subsequently act.
5. **ACL/UAC compatibility:** retain runbook 8, 13 and 16–19. Record a non-skipped
   installed-chain positive test (`THERMO_EXPECT_INSTALLED=1`) and actual UAC launch
   while all pins remain open. Check default MSI ACLs, registry security failures,
   writable/reparse ancestors, rename/write denial, restrictive cross-user DACLs,
   privilege absence versus API failure, and cancellation. Conservative ACL refusal
   can reject unusual valid installations; it must not silently become a skip.
6. **Process/desktop behavior:** run 9–14 and 21–22 against test-owned children.
   Cover exit 259 with retained handles, birth/exit races, query-only fallback,
   critical/name-query refusal, WM_CLOSE/noWindow, suspension/resumption, UIPI,
   cross-session windows and remote refusal even when the sharing app is elevated.
   Never exercise destructive actions on actual protected system processes.
7. **MSI/PawnIO/UI and end-to-end updates:** retain 3–6, 15 and 20–26. Check WiX/ICE,
   welcome/back navigation, bilingual exit-text layout, and upgrades from old builds
   with/without the PawnIO feature. Confirm only the bundled setup disappears and
   the independently installed driver remains usable. Exercise native menus,
   confirmations, restart/reopen, remote-first rounds, accepted-but-refused runs,
   lost replies, settings/service repair and the approved remote-only Unknown note.
   Local unit tests do not substitute for these checks.

**Round 6: clean**
