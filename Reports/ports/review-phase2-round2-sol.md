# Thermo Windows port — phase 2, review round 2

Reviewed `3232de74f81bf4b443e330e1ea1fd4d6c2fc4269`, diff `7e453a5..3232de7`, on 2026-11-11. Read `AGENTS.md`, the previous report and its Resolution sections. This report is the only repository file written; no source changes or commits. The pre-existing untracked `AGENTS.md` was left alone.

## Verdicts on findings 1–8

Regression sensitivity below is established by control-flow/assertion comparison, not by independently rerunning the earlier agent's mutation campaign. Additional executed probes are described under the findings.

| Finding | Verdict | Fix and regression-test assessment |
| --- | --- | --- |
| **1 — sharing start/off race** | **Partially fixed** | The lifecycle lock and generation prevent an overtaken start from remaining installed. Off→on discards the old generation, and peers changed after startup loaded config survive the normal handoff. The three new sharing tests pass; removing the generation/install check or peer adoption would fail their assertions. However, `ShareServer::start` already accepts and authenticates before installation, and off cannot reach that server. The current off test resumes startup **before** checking connection refusal. It misses the successful post-off login reproduced in **9**. Peer-only adoption also misses token revocation (**10**). |
| **2 — interactive password echo** | **Fixed** | Interactive suppression failure returns before reading stdin; redirected input still works. Both Windows console and Unix termios implementations save the prior mode, disable echo, verify the result, and return an RAII guard restoring the saved state. The verification-error return drops that guard too. `read_secret` drops it after success, EOF or read error. The refusal test would fail the old implementation on consumed bytes/exit status; the success/EOF/error test checks guard restoration. These are fake-console tests, not independent Windows API fault injection. |
| **3 — missing power becomes measured zero** | **Fixed** | Both finite, nonnegative components are required for complete power values and the unqualified reading total. Missing components remain null in UI-local `localPower`; measured zero remains present. Losing either component clears `power_sources` and resets the accumulator; changing the recognized source vector also resets it, so the five-second mean cannot bridge that transition. `missing_power_component_is_not_zero_watts` would fail the old zero-fill behavior and an omitted reset. Source-switch/recovery coverage is less extensive than availability coverage, but the reset control flow is correct. |
| **4 — GPU interval placement** | **Partially fixed** | Normal scans now enter rolling/history over the preceding measured interval; temperature remains sample-and-hold. The 1/2/4 Hz boundary test passes and would fail the old held-forward GPU path. However, its held copies reconstruct an exactly identical scan instant. Real collector timestamps do not guarantee that. An unchanged held scan can be ingested again, and the new `add_gpu_interval` double-counts its overlapping interval: **11**. The new last-scan query also introduces stale output: **12**. |
| **5 — instance.lock fail-open** | **Fixed** | `open_local` acquires the same exclusive file lock as CLI pairing changes before config access or History creation; busy waits up to 30 seconds and then exits 5, acquisition error exits 1. The file is retained in `AppState` before the collector/sharing lifetime proceeds. The CLI still fails immediately with 5 while the app owns it. There is no dependency cycle between the CLI mutation and app startup. The lock test would fail if startup proceeded while busy or config creation moved before acquisition. It exercises the helper; actual cross-session GUI startup/exit codes were inspected, not run. |
| **6 — CLI numeric flags** | **Fixed** | Finite/range/integer checks precede peer lookup/runtime/network work. Test seconds: 5–600; pull-test seconds: 5–3600 and interval: 0.5–60; selected PID: 1–i32::MAX; sample limit: 1–600. Legacy spellings reach the same checks. `numeric_options_are_validated_before_any_network` would fail the old NaN panic and default-on-malformed behavior. `Docs/CLI.md` promises usage exit 2 and gives no conflicting numeric bounds or clamping guarantee. Existing minutes/port validation remains intact. |
| **6 (app) — headless duration flags** | **Fixed; integration-test gap** | `main` checks finite positive seconds ≤3600 and exit-after ≤86400 before offline tools/Tauri setup, exits 2 on error, and headless code uses the same parser. The parser test fails if the old permissive parsing is restored **inside the checked helper**. It would still pass if the call to `check_numeric_flags` in `main` were removed. Thus source inspection verifies the wiring; the test alone does not prove the claimed process-level regression. |
| **7 — selected host without data** | **Fixed; integration-test gap** | The sampler sends `shown_json`, stores the pending value in `latest`, and the frontend clears measurements on selection/pending messages. Existing stale remote data remains associated with its own host and age/state. The new test verifies pending content and connection-state changes. It would **not** fail if the sampler, `latest` assignment and frontend were reverted while retaining the helper: its assertion that old `snapshot_json` returns None also passes before the fix. Add a delivery/frontend regression test to protect the actual original failure. No real-window verification is claimed. |
| **8 — disk/memory mapping drift** | **Fixed** | App snapshot, pull disks and CLI delegates use the shared mapping. Device→label→mount precedence, invalid/empty disk filtering, physical-disk temperature association, memory-used clamping and omission of `wired` are consistent. Nonpaged bytes remain UI-only; WDDM fields require opt-in. The mapping/app assertions would fail the prior label-first naming and wired field. The dependency is acyclic: thermo-sys does not depend on thermo-core/wire; Windows backend/dependencies are cfg-gated. macOS compilation passed. Linux compatibility was inspected, not independently compiled. |

**Verdict counts: 7 fixed, 2 partially fixed**, counting “6 (app)” separately. Findings 6 (app) and 7 have the regression-test limits stated above.

## Newly identified issues

### 9. P1 — Sharing off returns while an in-flight server can still issue tokens

**Where:** `ports/app/src-tauri/src/sharing.rs:249–287`, `:293–315`; `ports/crates/thermo-share/src/server.rs:949–1012`. Residual of finding 1.

**Effect:** The generation check protects installation, but `ShareServer::start` has already enabled its private config and launched its accept loop. Until the returned server is installed, `set_enabled(false)` sees `server=None`, only saves the disk flag, and returns success. The uninstalled server still permits password login and saves its enabled config back to disk. Discarding it when startup resumes does not undo a token already issued after the off operation.

**Executed evidence:** Reused the production `before_install` gate. Start with a valid account; pause after server creation; call `set_enabled(false)` to completion; perform a real loopback TLS login **before resuming startup**:

```text
login after off returned=true, UI enabled=false, disk enabled=true
```

Startup subsequently discards the server as intended. The assertion requiring post-off login refusal fails. No timing/authorization decisions were changed in the probe; only the existing scheduling gate was used.

**Fix (minimal):** Defer accepting/authentication and config ownership until generation-checked activation under the lifecycle lock. Off must gate pending servers as well as installed servers. Preparing identity/config asynchronously is compatible with this; exposing an independently enabled server before committing ownership is the gap.

**Test:** Extend `off_during_start_leaves_nothing_listening` to attempt login and pull access after off returns and **while startup remains gated**. Require refusal, no new token and disk enabled=false throughout; then resume and assert final cleanup. Retain off→on coverage.

### 10. P1 — Startup's peer-only merge resurrects a revoked device token

**Where:** `ports/app/src-tauri/src/sharing.rs:268–275`, `:400–409`; `ports/crates/thermo-share/src/server.rs:1076–1096`.

**Effect:** During startup, the app still sends token revocations to disk because no server is installed. The server has already loaded its own earlier `clients` map. Final adoption copies only `peers`, then `modify_config` saves the server's complete stale config. A successful “sign out device” is reversed in both memory and persistent config; the old token is again in the authentication allowlist. The lifecycle lock serializes the final write but does not reconcile the security state.

**Executed evidence:** Seed a valid client token; gate startup after it loaded config; call `revoke_device`; confirm the token is absent on disk; resume and wait for installation:

```text
revoked token restored to disk=true; in server=true
```

The post-installation assertion requiring the token to remain absent fails. No remote login or disk fault is required to cause the restoration.

**Fix (minimal):** Establish one config owner before accepting clients. Route startup-time security mutations through that owner, or adopt the authoritative security configuration atomically before activation. Preserve the peer fix, but do not treat peers as the only mutable fields or blindly replace live login changes with a disk copy.

**Test:** Gate startup, revoke a pre-existing token, resume, and require absence from disk/server plus denial of that token on TLS. Also retain the peer-survives-login test. Exercise off→on with a revocation during the pending generation.

### 11. P2 — Held GPU scans can be counted twice in total rolling/history

**Where:** `ports/app/src-tauri/src/adapter.rs:375–388`; `ports/crates/thermo-core/src/history.rs:225–236`; timestamp producers in `ports/crates/thermo-sys/src/windows/collector.rs:343`, `:401–432`.

**Effect:** The adapter identifies a new scan with `sample.t_ns - age_ms`. The collector captures `t_ns` at the CPU query, while GPU age is measured against a later `now` after process/memory work. Variation in that intervening work changes the reconstructed timestamp even for the **same held GPU section**. A small forward change passes `at > last_gpu_scan`. The new total-GPU path then adds the entire measured interval again; `add_gpu_interval` clips neither duplicate nor overlapping coverage. This biases both rolling load and ten-second history. The process GPU window clips overlap, so total and sole-consumer averages diverge again.

**Executed evidence:** Production adapter, one 100% scan, its unchanged held copy, then one 0% scan. Inputs `(t_ns, gpu age ms)` were `(9_990_000_000, 0)`, `(10_240_000_000, 249)`, `(10_990_000_000, 0)`, with one-second GPU intervals. These represent a 10 ms then 9 ms CPU-to-GPU-clock delay, without a second busy scan:

```text
total rolling=66.66666666666667, process rolling=50.05000000000024
```

One busy interval plus one idle interval should be approximately 50%. The assertion fails. The history sums receive the same duplicate busy interval through the same method.

**Fix (minimal):** Give each GPU scan a stable identity/time, or calculate its age against the same timestamp used by the adapter. Additionally clip/reject overlapping GPU intervals before adding them to rolling/history, as the per-process window already does.

**Test:** Add the held-copy timing-jitter sequence above and require approximately 50% total/process load and single coverage in history. Also test unequal adjacent scan intervals and overlap at a ten-second boundary. The current test's exact whole-second ages conceal this case.

### 12. P2 — GPU rolling load never expires after GPU queries become unavailable

**Where:** `ports/app/src-tauri/src/adapter.rs:843–851`; compare the existing freshness guard at `:765–771`.

**Effect:** Total rolling GPU is now queried at `last_gpu_scan` unconditionally. When later samples report the GPU unavailable, that timestamp and its interval remain frozen, so the query keeps returning the old percentage indefinitely. Current GPU and process GPU correctly become unavailable, but the dashboard's main GPU value uses `gpuRolling`, and the stale percentage also remains shareable. This is introduced by the change from querying at current sample time to querying at the last scan.

**Executed evidence:** Feed one valid 100% GPU interval, then 160 unavailable-GPU samples at 4 Hz:

```text
GPU failed for 40 s: now=None, rolling=Some(100.0), consumers=None
```

The assertion requiring an unavailable rolling value fails.

**Fix (minimal):** Apply the existing GPU availability/2.5-second freshness condition to total rolling as well. Continue ending a fresh window at the scan instant; return None when that scan is no longer current. Reset appropriately on recovery/gaps.

**Test:** Valid busy scan → unavailable samples beyond 2.5 seconds → recovery with idle scans. Require unavailable total/process rolling while offline and no stale busy load after recovery.

### 13. P2 — Simulator loss injection can exceed the per-core frame budget

**Where:** `ports/app/src-tauri/src/sim.rs:854–883`; failing test at `:1469–1482`. Pre-existing, unchanged by `3232de7`; this explains the specifically reported flaky test.

**Effect:** App demand is scaled to leave only 0.5% spare capacity after system/interrupt time. Simulated loss then **adds** another 2–8% as `UNATTRIBUTED`. On a busy core this exceeds 250 ms. Clamping the local `used` variable does not reduce any row in `row`; history and rolling shares therefore contain more time than elapsed. Randomly seeded saturation/loss causes the closed-bin assertion to fail. This is an accounting defect in simulator output, not a ten-second boundary rounding problem or test interference.

**Executed evidence:** The unmodified test passed 100 isolated invocations. A disposable compilation with only `unix_now()` fixed deterministically, retaining the production generation/accounting logic, reproduced the same assertion at time `1800000000.000510`:

```text
seed_offset=510 bin=179999996 sum=10017337041
```

That closed core-3 bin contains 17,337,041 ns beyond ten seconds. The search stopped at this first failing seed; no claim is made about the reported 1/6 frequency.

**Fix (minimal):** Reserve injected unattributed time before scaling app demand, or carve it from already assigned time. Make the actual integer rows sum to `FRAME_NS`; clamping only a derived total cannot enforce that invariant.

**Test:** Keep this deterministic seed as a regression and add a saturated frame with forced loss. Assert each generated core's rows sum to exactly 250,000,000 ns and every closed bin sums to exactly ten seconds. Keep a bounded deterministic seed sweep alongside the ordinary simulator tests.

## Verification and remaining checks

- `cd ports && cargo test --workspace`: **194 passed**, including all named regressions, Swift file interop, wire fixtures and TLS loopback tests.
- `cd ports/app && npm run typecheck`: passed.
- Five additional assertions reproduced issues 9–13. Rust source was supplied to `rustc` on stdin with temporary binaries, using production modules and matching compiled dependencies. Temporary directories were removed. Sharing probes reused the existing gate; adapter probes supplied synthetic collector samples. The simulator probe replaced its wall clock only.
- **Wire split confirmed by inspection and passing tests:** incoming snapshot/power/memory validation defaults to Mac 0.15; source labels use exactly 1–32 ASCII characters from `[A-Za-z0-9+._-]`, either `estimated` value is accepted, and `ane` remains required. `THERMO_SWIFT_SOURCES` selects the alternate Swift source tree and forces rebuilding the fixture tool. The regenerated label cases agree with Rust.
- **Default outgoing compatibility confirmed:** `SEND_EXTENDED_SOURCES=false`; the sole app publication path calls `HostModel::shared(false)`. It omits extended power/WDDM source fields and requires `SharedSnapshot::validate_rules(..., MAC_0_14)` before publishing. That validator explicitly propagates the old rules to nested power and memory blocks. UI-local extended fields use a separate JSON path. Consequently the incoming-rule relaxation does not allow a default-config host to emit a snapshot rejected by the mirrored Mac 0.14 rules. Invalid generated snapshots are dropped. No live Mac 0.14 interoperability run was performed here.
- `Stat::mean` tracks bounds of averaged inputs, including `add_average`, and matches the Mac `dca487b` clamp; maxima remain separate. The deterministic constant-input/readings/minutes/trends regression passes and its exact-equality assertions would fail without the clamp.
- The shared mapping adds a dependency on the whole thermo-sys crate, not a separately packaged model. This increases coupling but creates no cycle or observed portability defect: its model/decoders are platform-neutral and Win32 code/dependencies are cfg-gated. macOS workspace compilation passed; Linux and Windows builds were not independently rerun. No Windows session, service, driver or settings were changed.
- The commit adds Rust regression tests and report resolutions, but does **not** modify `Tools/test-update-sim.py`, `Docs/UPDATES.md` or `CHANGELOG.md`; it therefore does not literally satisfy the three-file review-round convention in `AGENTS.md`. This is recorded as a workflow discrepancy, separately from the verified runtime findings.

**Newly identified issue counts: 2 P1, 3 P2** (9 is a residual of finding 1; 13 is the requested pre-existing simulator flake).

## Round 2 resolution

Fixed by the phase 2a (app) agent, uncommitted on top of `3232de7`. Each regression test was run
against a mutation that restores the old code path (for 9/10 the round-1 `start_server` body; for
11/12 the old scan test, the unclipped interval and the unconditional rolling query; for 13 the
unfixed simulator) and **failed** there, then passed. Checks: macOS `cargo clippy --workspace
--all-targets -- -D warnings` clean and `cargo test --workspace` **201 passed, 0 failed in each of 6
consecutive full runs**, plus the former flaky test 40× in a row without a failure; Windows (PC)
clippy clean and `cargo test --workspace --no-fail-fast` green (`docs_command_rows_resolve` needs
`Docs/CLI.md`, which is now copied next to `ports/` on the PC); headless live re-check on the PC
(below).

### Partially fixed verdicts, completed

- **1** → findings 9 and 10 below: no server accepts anything before the generation-checked
  activation, and activation reads the authoritative `config.json` at that moment.
- **4** → findings 11 and 12 below: one count per GPU scan, single coverage, and no stale value.
- The two test gaps were closed as well: **6 (app)** — `preflight()` is now the process entry check
  `main` calls; `preflight_exits_2_on_bad_numbers` fails if it stops calling `check_numeric_flags`.
  **7** — the sampler's choice is `shown_for()`; `selected_remote_never_shows_local_data` fails if a
  selected remote without data falls back to the local snapshot (the TypeScript side, which clears
  the dashboard on a pending message, has no automated test; `tsc` only).

### 9. Sharing off while a start was pending still allowed sign-ins — fixed

`thermo-share`: `ShareServer::start` is now `prepare()` + `PreparedServer::activate()`.
`prepare` only loads/creates the TLS identity (async, no socket, no config read or write);
`activate` reads `config.json`, saves `enabled = true`, binds and starts accepting. `Sharing::
start_server` (app) prepares, then takes the lifecycle lock, and activates only if the generation is
unchanged and sharing is still wanted; otherwise the prepared server is dropped — it never listened.
`start()` keeps its old behaviour for other callers. Test `off_during_start_leaves_nothing_listening`
now signs in and fetches the pin **while the start is still gated after "off"**: both refused, disk
`enabled = false`, no token issued; then the final cleanup assertions.

### 10. Startup restored device tokens revoked meanwhile — fixed

Same change: the server's configuration is read at activation, under the lifecycle lock that every
startup-time config change (`revoke_device`, peers, enable) also takes, and before any client is
accepted. There is no merge of a stale copy any more (the round-1 peer adoption is gone, the disk is
authoritative). Test `device_revoked_during_start_stays_revoked`: a real login's token, revoked
while a start is gated, with off→on during the same pending start; afterwards the token is absent on
disk and in the server and a TLS hello with it is `Denied`. `peer_added_during_start_survives`
still passes.

### 11. Held GPU scans could be counted twice — fixed

`adapter.rs`: a GPU section is a new scan only when its reconstructed time is at least half an
interval after the last one (held copies jitter by milliseconds, new scans come one interval later);
this gates the total, the per-process window and the 1 s reading. `HistoryBins::add_gpu_interval`
(thermo-core) keeps single coverage: a start before the previous end is clipped to it, an interval
inside covered time is dropped. Tests: `held_gpu_scan_with_jittered_age_counts_once` (the review's
sequence: total 50 %, process within 0.1 of it, 2.0 s of history coverage), thermo-core
`gpu_intervals_never_overlap` (re-timestamped copy, unequal adjacent intervals, overlap across the
20 s column boundary).

### 12. GPU rolling load never expired — fixed

`gpuRolling` is reported only while the GPU source is current (`gpu_fresh`: GPU section available and
the last scan ≤ 2.5 s old — the condition the per-process rows already used), otherwise absent;
`add_gpu_interval` restarts the rolling window after a gap over 2.5 s (as the Mac's
`GPUProcessWindow`), so the first values after an outage do not average in the old load. Test
`gpu_rolling_ages_out_and_restarts`: busy → 40 s of failed GPU queries (now, rolling, consumers all
absent) and busy → 3 s outage → idle scan (rolling 0, not 50).

### 13. Simulator loss injection exceeded the frame budget — fixed

`sim.rs`: an injected loss is reserved before the apps on that core are scaled (`room` subtracts it),
and the integer rows are forced to sum to exactly 250 000 000 ns (rounding excess comes off the
largest row). `Simulator::at(now)` makes the simulator deterministic for tests (`new()` =
`at(unix_now())`). Test `closed_history_bins_sum_to_ten_seconds_deterministic`: the review's start
time 1800000000.000510 (a loss on saturated core 3, previously 10 017 337 041 ns in a closed bin)
plus a sweep of 40 further start times; every retained frame row sums to one frame and every closed
bin of every core to 10 s.

### Live re-check (PC, headless, only processes started here)

ThermoCollector `--console` + `thermo-app --background --sharing on` (release builds of this tree):
the server came up through prepare/activate (`sharing: listening …`); the Mac 0.14 CLI from an
isolated `CFFIXED_USER_HOME` signed in and streamed 48 snapshots at 4.00 Hz, `sum_errors 0`,
attribution in 46, `gpuRolling` present and consistent with the 10 s columns; `pull-test` 0 failed,
0 gaps, 0 sequence breaks. Then the test account was removed (token swept), sharing turned off, both
processes stopped by PID, no ETW session left. The pending-start races (9, 10) and GPU query failures
(12) cannot be forced on a live system; they are covered by the gated/synthetic tests above.

### Workflow note

The `AGENTS.md` review convention (a `Tools/test-update-sim.py` case + `Docs/UPDATES.md` +
`CHANGELOG.md` per finding) is written for the Mac update/root path; none of findings 1–13 touches
the updater, the root installer or a shipped Mac release, so those files are unchanged. Each finding
instead has a Rust regression test and a resolution entry here; `phase2a-integration.md` is updated.
