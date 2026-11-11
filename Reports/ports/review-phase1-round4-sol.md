# Thermo Windows/Linux port — phase 1 review, round 4

Reviewed 2026-11-11 at `b78a930139c943159350788a9be887c5dacbb1df` on `feat/windows`, including `git diff 063227f..b78a930`, the prior reports and the “Round 3 resolution” section. Read `AGENTS.md` and its review-round convention. Only this report was written in the reviewed worktree; no source changes or commits. The pre-existing untracked `AGENTS.md` was left alone. Windows tests and mutations used an archived copy under `D:\thermo-dev\review\round4`.

## Verdicts

“Resolved” below describes the original production defect. The new regression-test defect is reported separately as 18.

| # | Verdict | Evidence and regression-test assessment |
| --- | --- | --- |
| 3 | **resolved** | The nested ISR/DPC accounting and its former 64-overlay residual remain fixed. This diff does not change `accounting.rs`. Intervals preserve inner claims without advancing `settled`; pruning uses the settled/horizon floor; overflow coalesces uncertain gaps into Unassigned and increments its counter. The nested, boundary, 65-ISR, overflow, pruning and exact-owner-total fuzz tests passed on both hosts. The explicit expected owner totals and retained-overlay assertions discriminate the old implementations, consistent with the executed counterfactuals recorded in rounds 2–3. Round 3 had already marked this finding resolved. |
| 5 | **resolved** | The earlier DACL enforcement, trusted-owner checks, same-handle reads, repair refusal and legacy-key sweep remain intact. Finding 17's temporary-file exposure is now fixed. Config/accounts and identity tests passed on Windows, including protected final files, copied-in/broad storage, migration, repair refusal and read substitution. The legacy repair-failure test still has the previously documented limitation: a global failure can fail later at staging, so that particular test alone does not prove the initial legacy sweep; the migration/leftover test and source establish it. |
| 15 | **resolved** | Production ownership events now use an Administrators/High-integrity private namespace, with protected SYSTEM/Administrators DACLs on the namespace and event. An actual separate non-elevated `runas /trustlevel:0x20000` process created the legacy global event but was refused the Thermo lock; an elevated process acquired that same session's Thermo lock while the squatter remained alive. Separate elevated processes also respected an existing lock before and after the namespace creator exited. A scratch mutation restoring the global lock made elevated acquisition fail on the squatted event. **The committed regression has an independent order/isolation defect: 18.** |
| 16 | **resolved** | Recovery, registered cleanup and shutdown validate the session GUID before stopping; recovery/cleanup use the queried logger handle, and shutdown checks its stored handle before using it. A foreign GUID is refused rather than stopped. Both new Windows regressions passed; teardown exercised logger-id reuse **37 → 37** in the restored serial run. A scratch mutation removing the GUID guards failed `foreign_live_session_with_same_name_is_refused` at “must refuse a foreign session”, and failed `teardown_does_not_stop_a_same_name_replacement` at “the replacement was stopped by our teardown”, with logger **34 → 34**. Genuine-orphan recovery, contention and coexistence passed. Accept the privileged replacement race discussed below. |
| 17 | **resolved** | Windows creates each new secret using `CreateFileW(CREATE_NEW)` with an explicit protected current-user/SYSTEM DACL and share mode 0, verifies the created handle before writing, closes it before rename, and preserves its protected DACL at the destination. Writers retain `PrivateDir::pin()` across their operations; directory opens omit delete sharing. Windows config/accounts and TLS-key regressions passed: the root swap was refused, no foreign read handle was obtained, temporary ACLs contained only user/SYSTEM without inherited entries, and final files remained private. A scratch mutation restoring inherited-DACL creation, subsequent repair and delete sharing let the retained reader read **182 bytes** of config, including its secret marker. The TLS regression also failed, at “key file not private when created”. |

**Verdict counts: 5 resolved, 0 partially resolved, 0 not resolved.**

## New verified finding

### 18. P2 — The squatting regression poisons its own process namespace and fails in isolation

**Where:** `ports/crates/thermo-sys/src/windows/trace.rs:1428–1448`, especially the boundary-less `CreatePrivateNamespaceW` at line 1445 and the loss of its handle at line 1448; interaction with `lock_namespace` at lines 65–138.

**Effect:** The simulated attacker impersonates a restricted token on another **thread of the test process**, then creates a different-boundary namespace using the production alias `ThermoEtwLocks`. The alias mapping belongs to that process. When this happens before the legitimate namespace has been initialized, the empty-boundary creation succeeds and leaves that alias mapped to the wrong namespace. The test retains neither the namespace handle nor the boundary descriptor for cleanup; it returns only a success boolean/error number. The later elevated `SchedulerTrace::start` in the same process fails with **`CreatePrivateNamespace: error 52` (`ERROR_DUP_NAME`)**, before it can test ETW collection.

This is a deterministic failure when the new regression is run alone, and can poison the default parallel suite. Conversely, if another ETW test initializes the legitimate namespace first, the empty-boundary attempt fails with 52 and the squatting test passes. A passing full run therefore depends on which test reaches namespace initialization first. This is a test-isolation defect, not evidence that an independent ordinary process can squat the legitimate namespace.

Executed against the unmodified archived commit:

```text
cargo test -p thermo-sys --lib windows::trace::tests::nonadmin_cannot_squat_the_ownership_lock -- --exact --nocapture

non-admin: acquire -> Some("Thermo lock namespace: access denied (needs administrator, High integrity)");
legacy Global event created: true; own namespace: (true, 0)
the squatter blocked the elevated trace: CreatePrivateNamespace: error 52
test result: FAILED. 0 passed; 1 failed
```

The first default Windows four-crate run also failed all **seven** ETW tests with error 52. In a serial run, earlier tests initialized the namespace; the same fixture then reported `own namespace: (false, 52)` and all 54 sys tests passed. The separate-process ownership probes succeeded, further distinguishing this fixture contamination from a production cross-process namespace failure.

**Fix (minimal):** Run the namespace-squatting participant in a separate child process and keep its handles alive while the parent attempts the legitimate start. This preserves the real adversarial ordering without sharing the parent's alias mapping or cached initialization. Retain and release the child's boundary/namespace resources and wait for that child to exit. Do not destroy the shared production namespace to reset a test, and do not merely pre-initialize it: pre-initialization masks the failing scenario.

**Test:** The exact isolated command above must pass on an elevated Windows host with no prior Thermo call in that process. The child should successfully retain its wrong-boundary namespace/legacy event, fail to acquire the real Thermo lock, and remain alive while the parent starts and collects. Also run it before another ETW test in the same harness and verify that the later test can initialize its namespace. Keep the cross-process live-owner contention check.

## Focused implementation checks and accepted residuals

- **Private namespace and lifetime:** The boundary descriptor is named consistently and contains Administrators plus the High integrity label; the namespace/event DACLs independently exclude ordinary callers. Different-boundary namespaces in other processes do not reserve this process's legitimate alias. Boundary/SD storage remains alive through each API call. Production deliberately keeps one successful namespace handle open for the process lifetime and caches only success; it never passes that handle to `CloseHandle` or calls `ClosePrivateNamespace(..., PRIVATE_NAMESPACE_FLAG_DESTROY)`. No destructive close can invalidate another live owner. An executed four-process probe acquired two different locks, refused a third process on the held lock, let the original namespace creator exit, and still refused a fourth process while the second owner remained alive. The owner event is retained through session shutdown. Microsoft documents the separate namespace identity/boundary rules in [Object Namespaces](https://learn.microsoft.com/en-us/windows/win32/sync/object-namespaces) and the explicit destroy flag in [ClosePrivateNamespace](https://learn.microsoft.com/en-us/windows/win32/api/namespaceapi/nf-namespaceapi-closeprivatenamespace).
- **Stop identity:** The remaining query→stop interval is not atomic; a privileged controller can replace the logger in between and obtain its id. Its duration was not measured here, so “a few microseconds” is an estimate, not a verified bound. Accept this residual within the stated trusted administrator/SYSTEM boundary: such a controller can already stop the target logger directly. No concrete ordinary-user exploit was established. This does not justify calling the GUID cryptographic ownership evidence; it is an identity discriminator combined with cooperative locking. Older foreign-GUID sessions are safely refused.
- **Creation and rename:** The explicit security descriptor is supplied at creation, with `SE_DACL_PROTECTED` set and no inherited ACEs. Its ACL/SID storage outlives `CreateFileW`; handle verification precedes bytes. `CREATE_NEW` refuses an existing path, and share mode 0 denies concurrent data access while writing. Closing before the existing same-directory rename avoids conflicting with that exclusive share mode. Both temporary and final protection were exercised by the Windows regressions; final privacy is not inferred merely from a creation-time check.
- **Directory pin:** The retained Windows directory handle prevents the tested Sharing rename/replacement throughout config/account writes and identity staging/rename. RAII retains it through error paths too. Unix retains a descriptor but still performs writes and renames by pathname; it is not an `openat`/`renameat` namespace pin. Accept that documented residual for this confidentiality finding: new secret files are still created exclusively, without following a final symlink, with mode 0600. The macOS regression actually performs the directory swap and still observes private temporary/final files. This is not a claim of full namespace integrity under an attacker-writable ancestor, and no concrete secret-disclosure exploit was verified.
- **Test hooks:** `test_hooks`, injection state, restricted-reader helpers and their implementations remain behind `cfg(any(test, feature = "test-hooks"))`. `test-hooks` has no default activation; its only requesting manifest edge is `thermo-share`'s dev-dependency. Resolver 2 and normal dependency feature trees for both host and Windows targets show no activation. A normal `cargo rustc -p thermo-core --lib -- --print cfg` also showed neither `test` nor `feature="test-hooks"`. Normal libraries compile the no-op hook/false failure branch; the injection module and foreign-reader harness are excluded. No environment-variable activation was found.

## Verification and limits

- macOS reviewed worktree: `cd ports && cargo test --workspace` — **146 passed**, no failures, including Rust-to-Swift interoperability.
- Windows archived `b78a930`, TEMP/TMP confined to the review directory: default `cargo test -p thermo-core -p thermo-share -p thermo-sys -p thermo-service --lib -- --nocapture` — **100 passed, 7 failed**, the error-52 contamination described in 18. The isolated squatting regression reproduced it independently.
- After restoring scratch mutations, the same four crates with `-- --test-threads=1` — **107 passed** (28 core, 9 share, 54 sys, 16 service), no skips. This passing run does **not** resolve 18; its ordering initializes the legitimate namespace first.
- A separate parallel sys run excluding the squatting test passed 52 and failed coexistence with `StartTraceW` error 1450. Its subsequent serial run passed. No separate production finding is inferred from this shared-resource failure.
- Scratch counterfactuals described in the table failed as stated. The core config attack stops its loop at the first failure, so the mutated accounts branch was not separately executed; the restored accounts branch passed and uses the same creation helper. No new mutation of the unchanged accounting/legacy-read fixes was needed; those counterfactuals are documented in prior rounds and their discriminating assertions remain present.
- Modified Windows scratch sources were restored byte-for-byte; SHA-256s matched the reviewed files. Final successful `Get-EtwTraceSession -Name 'Thermo*'` returned **zero sessions**, and there were **zero `squat-lock` processes**. Review-started helper processes exited on their own; none was killed. No services, drivers or machine settings were changed. No live Linux, GUI or long-duration ETW-loss test was performed.

**Verdict counts: 5 resolved, 0 partially resolved, 0 not resolved. New findings: 1 P2, 0 P1 — 18 squatting regression poisons its own process namespace and fails in isolation.**

## Round 4 resolution

### 18 — fixed (coordinator)

The fix agent's attempt to move the squatter into a restricted-token child process was stopped by a
safety check before it wrote anything, so the coordinator applied a smaller fix instead:

- `nonadmin_cannot_squat_the_ownership_lock` no longer creates a wrong-boundary namespace under the
  `ThermoEtwLocks` alias inside the test process; that step hijacked the process-wide alias mapping and made
  the legitimate start fail with error 52. The test still impersonates a medium-integrity token with
  Administrators disabled, and checks that Thermo's acquire is refused and that a pre-created legacy `Global\`
  event does not block the elevated trace. The cross-process wrong-boundary squatter remains covered by the
  live check with `examples/squat-lock.rs` under `runas /trustlevel:0x20000` (round 3 resolution, finding 15).
- The seven ETW tests now take a process-wide test mutex (`etw_serial()`), because system-logger slots are
  scarce and parallel runs hit `StartTraceW` error 1450.

Verified on the PC (`D:\thermo-dev\coord`): the exact isolated command from the review passes (1 passed); default
parallel `cargo test -p thermo-core -p thermo-share -p thermo-sys -p thermo-service --lib` passes
28 + 16 + 9 + 54; `--test-threads=1` passes 16 + 54; clippy `-D warnings` clean; `Get-EtwTraceSession -Name 'Thermo*'`
is empty afterwards.
