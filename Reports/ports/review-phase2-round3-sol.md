# Thermo Windows port — phase 2, review round 3

Reviewed `1a4b37c5a8cae3e2fbcd5b9cd76a40bb2a41c0c7`, diff `3232de7..1a4b37c`, on 2026-11-11. Read the round-2 findings and “Round 2 resolution.” Only this report was written in the repository; no source changes or commits. The pre-existing untracked `AGENTS.md` was left alone.

## Verdict table

“Fixed” describes the runtime defect. Remaining integration-test limits are explicit below; passing a helper test is not evidence that the process entry point or frontend delivery was exercised. Mutation checks used source assembled in memory and passed to `rustc` on stdin, with disposable binaries and the workspace’s matching dependencies. No mutation was applied to the worktree.

| Finding | Verdict | Fix completeness and regression sensitivity |
| --- | --- | --- |
| **1 — sharing start/off race** | **Fixed** | Preparation has no socket or config ownership. The generation/enabled check, synchronous activation, and installation all run under `life`; an off operation either invalidates preparation or disables the installed server. The existing off→on test also passes. Restoring the old `start_server` body makes the strengthened off test fail because a real TLS login succeeds after off returned, before the gate is resumed. See 9. |
| **4 — GPU interval placement** | **Partially fixed** | Normal 1/2/4 Hz scans are placed in their measured intervals, including across history boundaries; the existing three-rate regression passes and its exact column/window assertions discriminate the old held-forward behavior. Held-copy jitter and overlapping coverage are now addressed by 11. Recovery is still incomplete: the new gap-reset condition retains pre-outage total load for scan gaps just over 2.5 seconds, unlike the process window. See **14**. |
| **6 (app) — headless duration flags** | **Fixed; process-test gap remains** | `main` calls `preflight` before Tauri, and invalid numeric flags return exit 2. The new test exercises that composition, not just the parser; deleting `check_numeric_flags` from `preflight` makes its NaN/inf expectations fail. However, removing the `preflight` call from `main` still leaves both numeric tests passing: neither invokes the production process entry point. The claimed process-level integration gap is narrowed, not fully closed. No runtime regression found. |
| **7 — selected host without data** | **Fixed; delivery/frontend-test gap remains** | `sampler` uses `shown_for`; it sends the pending value to main-window channels and assigns it to `latest`. The frontend clears measurements on pending/selection changes. The new test now invokes the same selection helper as the sampler: restoring `snapshot_json` in that helper yields None and fails the pending assertions; returning local data also fails them. Reverting sampler dispatch/`latest` wiring or frontend clearing while leaving the helper intact still passes this test. No automated channel/frontend regression or real-window run is demonstrated. |
| **9 — pending server authenticates after off** | **Fixed** | `prepare` does not bind, accept, authenticate, or read/write `config.json`; only activation under `life` can start the server. The test attempts password login and pin fetching while the prepared start is still gated after off, and verifies disabled disk state with no issued token. Independently executed mutation restoring the prior startup body fails on successful post-off login. |
| **10 — startup restores revoked tokens** | **Fixed** | Activation reads the authoritative config after acquiring `life`; startup-time revocations and peer edits use the same lock. There is no stale server copy to merge. The regression checks disk, server memory, and TLS denial after revocation and off→on. Independently restoring the prior startup body fails its “not restored on disk” assertion. The peer-added-during-start regression remains green. CLI config writers are excluded by the app’s lifetime `instance.lock`; account writers modify a separate file under `accounts.lock`. |
| **11 — held GPU scan counted twice** | **Fixed for the reported timing jitter** | The half-interval identity threshold rejects the millisecond-jittered held copy; history additionally clips overlaps and rejects already-covered intervals. Independently restoring `at > last_gpu_scan` fails the jitter regression with total rolling **50.05**, even with coverage clipping retained. Independently removing history clipping fails `gpu_intervals_never_overlap`. Normal one-second GPU scans remain distinguishable at 1/2/4 Hz, as the existing cadence test verifies. The heuristic assumes timestamp reconstruction error is less than half the scan interval; the collector still supplies reconstructed timestamps rather than a stable scan ID. No additional verified threshold defect is claimed. |
| **12 — rolling GPU never expires** | **Partially fixed** | Unavailable GPU sections and held scans older than 2.5 seconds now suppress total rolling, matching the existing process freshness gate. Independently removing the new guard fails the regression with `(None, Some(100.0), false)` instead of `(None, None, false)`. Its recovery subcase also passes, but uses a four-second scan-to-scan gap and misses the incorrect reset boundary in **14**. |
| **13 — simulator exceeds frame budget** | **Fixed** | Loss is reserved before scaling app demand, and integer rows are reconciled before idle is added. Available room remains positive under the simulator’s bounded system/IRQ/loss generation. Restoring the entire old `frame` body while keeping `Simulator::at` and the new deterministic test makes that test fail. The current seeded sweep passes. An independent same-seed comparison of the generated snapshot and all core histories also passes. `at` makes generated state deterministic; live `next()` intentionally remains driven by elapsed wall time. |

**Verdict counts: 7 fixed, 2 partially fixed, 0 wholly unfixed.** The two fixed entries with remaining integration-test limits are 6 (app) and 7.

## New findings

### 14. P2 — GPU recovery retains old total load for scan gaps just over 2.5 seconds

**Where:** `ports/crates/thermo-core/src/history.rs:237–245` (`add_gpu_interval`); comparison with `ports/crates/thermo-core/src/monitoring.rs:163–169` (`GpuPercentWindow::add`); exposed by `ports/app/src-tauri/src/adapter.rs:853–858`.

**Effect:** The new total-GPU reset compares **the incoming interval’s start** with the previous scan’s end. The per-process window and freshness policy instead use **scan-end to scan-end** distance. With a normal one-second interval ending three seconds after the previous scan, the uncovered interval gap is only two seconds, so total rolling does not reset even though the source crossed its 2.5-second freshness boundary. After recovery, old busy load reappears in the dashboard and shared `gpuRolling`, while the process window correctly starts over at idle.

**Executed evidence:** Production adapter and accumulators, synthetic collector samples at each of **1, 2, and 4 Hz**. Busy scans end at 50 s and 51 s; intervening GPU queries are unavailable; an idle one-second scan ends at 54 s. At each rate:

```text
1 Hz recovery: total=Some(66.66666666666667), process attributed=Some(-0.0), consumers=Some([])
2 Hz recovery: total=Some(66.66666666666667), process attributed=Some(-0.0), consumers=Some([])
4 Hz recovery: total=Some(66.66666666666667), process attributed=Some(-0.0), consumers=Some([])
```

The assertion requiring recovered total rolling to be `Some(0.0)` fails at all three rates. The old two busy seconds and new idle second remain in the total’s five-second window. The committed regression’s nominal “3 s outage” actually places its final busy scan at `t0 + 1 s` and recovery at `t0 + 5 s`: four seconds between scans, leaving a three-second uncovered gap, which happens to trigger the incorrect comparison.

**Fix (minimal):** Decide continuity from the new scan end versus the previous accepted scan end, using the same `> 2.5 s` rule as `GpuPercentWindow`, before clipping coverage. Reset only the rolling accumulator; retain historical columns. Keep the overlap rejection and clipping.

**Test:** Extend `gpu_rolling_ages_out_and_restarts` to exercise scan-end gaps exactly at, just below, and just above 2.5 seconds, plus 3 seconds, at 1/2/4 Hz. Following an idle recovery after a gap over 2.5 seconds, require total rolling 0 and empty/zero process load. Include held available-but-aging samples as well as unavailable sections. Preserve the existing long-outage and overlap cases.

## Lifecycle, locking, and compatibility review

- **Before activation:** `prepare` performs TLS identity filesystem work and builds the acceptor, but never creates a socket or touches config. “Side-effect-free” in its comment should be understood in that narrower sense; identity files may be created. Dropping a prepared value cannot leave a listener.
- **Double activation:** `activate(self, ...)` consumes a non-Clone `PreparedServer`; safe Rust cannot activate that same value twice.
- **Off during activation:** the app holds `life` across config loading/saving, bind, task spawning, and installation. Off cannot return between activation and installation. It either wins before that section or takes and disables the installed server afterward. Activation may accept before assignment to `self.server`, but the same lock prevents off from completing in that interval.
- **Error paths:** config read/save, bind, and address lookup failures occur before task spawning. A created local listener is dropped on an early return. Saving `enabled=true` before a bind failure preserves the previous `start` behavior; in the app it also reflects the wanted state, with the error recorded and retry delayed. There is no new detached accept task on these errors.
- **Lock order:** startup takes/relinquishes the model lock before taking `life`. Activation/installation and configuration changes use `life` → server mutex → hub state as applicable. Running-server revocation/account sweeping does not acquire `life` while retaining the server mutex. I found no new inverse acquisition cycle in these paths. No asynchronous await occurs while the lifecycle guard is held.
- **Concurrent CLI edits:** production `open_local` obtains `instance.lock` before config creation and retains it for the app lifetime; CLI pairing/config writers require the same exclusive lock and fail busy while the app owns it. CLI account changes use `accounts.lock` and atomic replacement of `accounts.json`, without rewriting config. Activation itself does not load accounts; login/authentication and account sweeps read that separate authoritative file. Consequently activation does not need to merge a concurrent CLI config write in the supported app lifecycle. Standalone library callers remain responsible for exclusive config ownership, as before.
- **Existing `start` callers:** `start` immediately composes prepare and activate. Identity, default dual-stack bind, enabled persistence, hub construction, accept/sweep tasks, wire messages and authentication behavior are retained. Config I/O now runs synchronously on the invoking runtime thread rather than inside the identity’s blocking task; this is a scheduling change, not evidence of a protocol or correctness regression. Existing TLS loopback and Swift interop tests pass. No live Mac-to-Windows session was rerun in this review.

An additional disposable loopback probe passed: prepare with no config left config absent and the port closed; config written after preparation was adopted by activation; pin fetching worked after activation; disable closed the listener and persisted off; an occupied-port activation returned an error without retaining a listener after the occupying socket was dropped; malformed-config activation failed without binding.

## Process remark

I agree that the Mac updater simulation is not a meaningful regression harness for these Windows sharing, GPU, UI, and simulator defects, and that these findings do not require publishing a Mac release. Rust regressions and this port’s resolution records are the appropriate technical evidence.

I do **not** agree that `AGENTS.md` literally states that scope exception: its review-round paragraph says **“Every finding from an external review”** and explicitly requires the simulation case plus `Docs/UPDATES.md` and `CHANGELOG.md`. The fix agent’s narrower reading is a reasonable interpretation of the surrounding Mac updater rules, but it is not an explicit exemption in the text. Thus the technical choice is justified; the literal workflow discrepancy noted in round 2 remains until the project rule is clarified. This is a process observation, not a new P1/P2 runtime finding or a reason to add irrelevant Mac simulation cases.

## Verification

- `cd ports && cargo test --workspace`: **201 passed, 0 failed**, including the strengthened sharing races, GPU regressions, seeded simulator sweep, TLS loopback and Swift interop.
- `cd ports/app && npm run typecheck`: passed.
- `git diff --check 3232de7..1a4b37c`: passed.
- Six independently executed fail-first mutations: old sharing startup body against each of 9 and 10; old GPU scan identity; removed GPU freshness guard; removed history overlap clipping; old simulator frame accounting. Each named regression failed. Main/preflight and selection-helper sensitivity is established by control-flow/assertion comparison; no claim of process/frontend integration mutation coverage.
- Additional probes: the three-rate recovery failure above, lifecycle/error-path loopback checks, and deterministic same-seed snapshot/history comparison.
- No Windows connection, services, drivers, settings, logged-in console windows, or installed Thermo state were touched. No source files or commits were made; disposable harness binaries/configs were removed.

**Final counts: 7 fixed, 2 partially fixed; 0 new P1, 1 new P2. New finding: 14 — GPU recovery retains old total load for scan gaps just over 2.5 seconds.**

## Round 3 resolution

### 14 — fixed (coordinator); completes 4 and 12

`HistoryBins::add_gpu_interval` (`ports/crates/thermo-core/src/history.rs`) now decides continuity from the new
scan's **end** versus the previous accepted scan's end, with the same `> 2.5 s` rule as `GpuPercentWindow`,
before clipping. Only the rolling accumulator restarts; the 10 s columns keep their data. Overlap rejection and
clipping are unchanged.

Test: `gpu_rolling_restarts_on_scan_end_gap_over_two_and_a_half_seconds` — busy scans ending at 50 s and 51 s,
then an idle scan whose end is 2.4 / 2.5 / 2.6 / 3.0 s after 51 s, each with 250 ms / 500 ms / 1 s intervals
(the 4 / 2 / 1 Hz cases). Gaps above 2.5 s must give rolling 0, gaps at or below must keep the busy load, and
history keeps the busy seconds. With the old start-based comparison restored the test fails (gap 3.0 s,
interval 1 s keeps 66.7 %); with the fix it passes.

On the process note: agreed with the fix agent — the AGENTS.md rule about `Tools/test-update-sim.py`,
`Docs/UPDATES.md` and `CHANGELOG.md` covers the Mac updater/root installer; phase 2 findings do not touch it.
It will apply to the Windows updater in phase 3.
