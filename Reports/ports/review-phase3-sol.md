# Windows installer and updater — phase 3 review (Sol)

Reviewed 2026-11-11 on `feat/windows`, HEAD `6ee768b6c96d2cb4305d32525db40a26306e782c`.
Scope: `git diff a9ff0aa..6ee768b -- ports Tools Docs`; the macOS-only merge is excluded.
Read the requested design/CLI/installation documents, AGENTS.md and the three implementation reports.
No source edits, commits, releases, or changes to the installed Windows product were made.

Verification:

- `cd ports && cargo test --workspace`: passed after rebuilding the local workspace artifacts. The
  initial cached run omitted the new PawnIO tests; the rebuilt run includes them. Mac tests do not
  compile or exercise the Win32 back ends.
- Read-only PC inspection confirmed build 117, a quoted LocalSystem service image path, and the
  expected ordinary-install ACLs on Program Files and the update store.
- Three isolated experiments used copies of the installed build-117 binaries and constructed
  simulation state, exclusively under `D:\thermo-dev\review\sol-*`. Findings 1, 3 and 4 describe
  their observations. These were not real MSI transactions or attacks against the installed service.
  The simulation service processes were stopped by their own PIDs; the real service remained running.
- Other findings are verified by the cited control flow, with unperformed platform experiments
  identified explicitly. The complete Windows simulation suite was not rerun.

## 1. P1 — Store bootstrap writes through a planted junction before removing it

**Where:** `ports/crates/thermo-service/src/update/service.rs:90–95`;
`ports/crates/thermo-service/src/update/layout.rs:116–117`;
`ports/crates/thermo-service/src/update/fsutil.rs:204–212`.

**Effect:** When `Updates` is foreign-owned or a reparse point, `prepare()` calls `l.log(...)`
*before* removing it. That logger follows `Updates\logs\update.log` using ordinary path opens and
even calls `create_dir_all` on its parent. A user who pre-creates the ProgramData tree therefore
gets a SYSTEM write through the very tree this check is supposed to reject. Securing
`%ProgramData%\Thermo` first does not make an existing junction point at a different target.
An attacker can also prearrange the nested log entry; there is no log-file validation on this path.
This contradicts the promised no-follow/no-uncontrolled-file boundary.

**Verified experiment:** In `sol-log-before-cleanup`, made the simulation's `Updates` a junction to
`outside-store`, then invoked the copied service in runner mode. The junction was removed, but
`outside-store\logs\update.log` had already been created and contained “removing a foreign … before
creating the update store”. The experiment ran as the SSH account; running this against SYSTEM or
writing a protected victim was deliberately not attempted. The same logger is used by the real service.

**Fix (minimal):** Send bootstrap diagnostics to the already secured service log/stderr, or defer
them until `Updates`, `logs`, and the log leaf have been secured and checked. Never use the store
logger while deciding whether the store is trustworthy.

**Test:** Add a Windows update-simulation case with a junction at **`Updates` itself**, plus a
foreign-owned ordinary root containing a linked log. Assert the external target remains completely
unchanged. The existing planted case only puts a junction at `Updates\store`, so it misses this branch.

## 2. P1 — An interruption after downgrade uninstall bypasses the documented recovery path

**Where:** `ports/crates/thermo-service/src/update/txn.rs:572–589`;
`ports/crates/thermo-service/src/update/client.rs:424–431,998–1004`;
`ports/crates/thermo-cli/src/update.rs:399–417`;
`ports/installer/wix/thermo.wxs:54–59,62–64`.

**Effect:** The downgrade fallback really removes the product before reinstalling it. If the runner
dies or power fails after `/x` succeeds, the SCM service, installed service image, app and on-disk
CLI have all been removed. No service can execute startup recovery. Even an administrator running
a separately retained CLI hits another obstruction: an absent SCM service becomes exit **11**, but
both `update status` and `wait()` call `recover_without_service()` only for exit **17**. Thus the
protected runner and pending journal survive, but the advertised status-based recovery is never
entered for this transaction state. An ordinary caller cannot recover through the pipe either.

This is verified from the actual uninstall and CLI branches; no real uninstall/interruption was
performed. The simulation hides the problem: its missing service always maps to 17, and
`sim::remove_product()` removes only `version.json` and the keys, retaining the CLI/service executables.

**Fix (minimal):** Try the protected, administrator-only recovery fallback for an absent service
when a pending journal exists, preserving exit 11 for a genuinely uninstalled product. Keep an
accessible recovery entry point outside MSI-owned files across the uninstall/install gap. If boot
recovery is promised for that gap, arrange a protected recovery launcher that also survives `/x`.

**Test:** Add a case that crashes after uninstall and models the real removal of both the SCM
registration and installed executables. Restart using only the documented surviving recovery entry
point, and verify restoration, group SID/members, firewall and login items. Include the real-mode
connection-error classification so “service absent” cannot silently become “service stopped”.

## 3. P1 — Recovery installs retained package bytes without rechecking their integrity

**Where:** `ports/crates/thermo-service/src/update/runner.rs:201–208`;
`ports/crates/thermo-service/src/update/txn.rs:458–465,546–551`;
`ports/crates/thermo-service/src/update/effects.rs:957–967`.

**Effect:** New transactions verify the target and check the old package's integrity, but the
pending-journal recovery branch goes directly into `Transaction::recover()`. Undo passes
`journal.from_package` straight to `install()`, and the real implementation immediately invokes
msiexec. Neither that path nor `install()` checks the retained envelope, recorded size/hash or the
package's association with the journaled build. A package corrupted after the original transaction
check is acted on as SYSTEM; a health check after executing its MSI custom actions cannot establish
that the executed bytes were verified. This does not itself give an unprivileged user write access
to a correctly secured store; it is a missing verification boundary on recovery and rollback.

**Verified experiment:** In `sol-recovery-integrity`, constructed an interrupted 200→201 journal
and a retained simulated build-200 package with recorded original size/SHA-256, then appended bytes
without changing that metadata. The recovery runner logged `simulated msiexec /i … (undo-install)`,
installed build 200 and returned `recovered`, exit 0, pending false. No envelope was needed on this
branch. This was a deliberately constructed corruption fixture, not a live-store modification or a
claim that a standard user can forge a production journal.

**Fix (minimal):** Before every install/uninstall use, including recovery and undo, resolve the
expected retained package and verify its recorded integrity and build association. Retain the
old-key rotation allowance for packages whose original verification is protected by the store.
Keep a handle denying writes/deletion across verification and msiexec if the exact-byte guarantee
is to cover the interval between checking and use.

**Test:** Add an interrupted-update case that modifies the retained old package after the initial
verification, then starts recovery. Assert exit 16/pending recovery and **no installer invocation**.
Also cover a missing/mismatched retained metadata/envelope and corruption between the forward
verification and automatic undo.

## 4. P1 — Failure to launch the replacement app still passes the health check

**Where:** `ports/crates/thermo-service/src/update/effects.rs:942–953,1080–1085`;
`ports/crates/thermo-service/src/update/txn.rs:331–340,488–496`.

**Effect:** `start_apps()` logs launch errors and returns no failure. `health()` checks only PIDs
successfully inserted into `launched`. If every `CreateProcessAsUserW` call fails, the list is empty
and app health succeeds. A release with an app that cannot even be created can therefore be committed
as healthy; recovery can likewise declare completion without restoring an app it stopped. This is
different from an app that starts and immediately exits, which the existing PID check can detect.

**Verified experiment:** Reused the isolated simulation with a recorded app session, made its simulated
app executable unavailable, and ran recovery. The log says “restarting the app in session 1: The system
cannot find the file specified”; the result is nevertheless `recovered`, exit 0, pending false.
The real WTS/CreateProcessAsUser failure was not induced; both real and simulated failures enter
the same ignored-error branch.

**Fix (minimal):** Track expected restart sessions and launch failures, and include them in health.
Explicitly handle a user who has logged out, but fail health for an active session whose replacement
app cannot start. Preserve restart outcomes across recovery as needed.

**Test:** Add launch failure before a PID exists, in both forward install and undo. A healthy
collector must not make an unlaunchable app pass. Separately test a logged-out session's intended policy.

## 5. P2 — App sessions are persisted only after the apps have already quit

**Where:** `ports/crates/thermo-service/src/update/apps.rs:55–67`;
`ports/crates/thermo-service/src/update/effects.rs:899–929`;
`ports/crates/thermo-service/src/update/txn.rs:317–324,519–527`.

**Effect:** `quit_all()` sends quit notifications before returning the session list. The transaction
does not persist that list until `stop_apps()` has returned, including its waits of up to 15 seconds
per process. A crash after the quit is delivered but before `AppsStopped` is written leaves the
durable journal's `apps` empty. Recovery queries the service again, but exited apps are no longer
registered, so their sessions are lost and they are never restarted. Code-verified interruption
window; not induced on the user's desktop.

**Fix (minimal):** Split enumeration from notification: obtain and durably journal the restart
sessions first, then notify/wait/terminate. Do the same when undo discovers additional app sessions.

**Test:** Add a fault point inside app shutdown, after delivering quit and before the effect returns.
Restart the runner and assert every previously recorded active session is restored exactly once.
The existing `crash-after:stop-apps` fires after the session list is persisted.

## 6. P2 — The GUI can install a different release from the one the user confirmed

**Where:** `ports/app/src-tauri/src/updates.rs:163–171,273–283`;
`ports/crates/thermo-service/src/update/client.rs:780–784,816–823`.

**Effect:** The confirmation dialog displays a particular `Checked` offer, but `install()` passes
only a display string onward. `client::apply()` performs a new check and uses that new manifest's
build for `expect_build`. If the feed changes while the dialog is open, Yes to build N installs
build N+1 with different notes, without another confirmation. The service's confirmed-build check
does not help: it receives the second check's build, not the user's confirmed one. Code verified;
the GUI/feed-switch experiment was not run.

**Fix (minimal):** Carry the confirmed manifest/build into `ApplyOptions` or apply the original
`Checked` offer. Abort and ask again if a recheck changes the selected release.

**Test:** Add a controlled two-offer case: show/confirm N, switch the entry point to N+1, then apply.
Assert N+1 is not installed under N's confirmation.

## 7. P2 — `update rollback` does not recover a pending transaction first

**Where:** `ports/crates/thermo-cli/src/update.rs:296–308,369`;
`ports/crates/thermo-service/src/update/client.rs:841–856`;
`ports/crates/thermo-service/src/update/service.rs:677–681`.

**Effect:** Unlike apply, rollback ignores `st.pending` after checking `st.busy`. With a dead runner,
an available service and an interrupted journal, it asks the service to begin a new rollback; the
service refuses with exit 5 and asks for `update status`. The runner's recover-first logic is never
reached. This contradicts the documented recovery-at-start-of-every-apply/rollback behavior and
reports busy even though nobody holds the lock. Code verified; no live rollback was requested.

**Fix (minimal):** Share apply's recover/wait/reprobe preflight with rollback, then choose and
confirm the rollback target against the recovered installation. Preserve exit 5 for a real lock holder.

**Test:** Add a crash case followed directly by `update rollback --yes`, without an intervening
status call. Assert recovery occurs first and target selection uses the restored current build.

## 8. P2 — The MSI omits the service's Visual C++ runtime prerequisite

**Where:** `ports/installer/build-msi.ps1:102–117`;
`ports/installer/wix/thermo.wxs:42–80`;
`ports/crates/thermo-service/src/update/service.rs:265–268`.

**Effect:** Read-only parsing of the installed build-117 service's PE import table confirms a
dependency on `VCRUNTIME140.dll`. The build script builds the service/CLI with ordinary MSVC cargo
settings, stages no VC runtime, and neither WiX file installs or checks a redistributable. A target
without that runtime cannot run the service binary, including its deferred install hook, so the
documented Windows-11-only prerequisites are incomplete. The development PC has build tools and
does not test this condition. Also, merely adding an app-local DLL beside the installed service
would leave the copied runner in `Updates\bin` without that dependency.

The import and missing packaging/check are verified; first-install failure on a clean Windows VM
is **unverified**. Microsoft's [runtime distribution guidance](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist)
requires the corresponding runtime to accompany applications that depend on it.

**Fix (minimal):** Statically link the supported runtime into the service/runner, or install and
validate the required x64 redistributable as a prerequisite. Check the app and CLI dependencies too;
the runner solution must work after it is copied out of Program Files.

**Test:** Add a packaging/import dependency check and first-install smoke test on a clean Windows VM
without VS Build Tools or a previously installed VC redistributable. Verify both the service hook
and the relocated runner start.

## 9. P2 — Concurrent checks can lose the stale-feed floor or quarantine policy

**Where:** `ports/crates/thermo-service/src/update/service.rs:183–198,349–353,418–423`;
`ports/crates/thermo-service/src/update/fsutil.rs:13–36`;
`ports/crates/thermo-service/src/win/server.rs:432–434`.

**Effect:** Each pipe client has a worker thread. `Check` performs an unlocked load/modify/save of
`policy.json`; runner/service finalization writes the same file. Two checks can read the same floor,
one save a higher build, and the other subsequently overwrite it with its lower build. Finalization
and check can similarly discard each other's quarantine changes. Concurrent writes within one
process also share the same `.policy.json.tmp.<pid>` temporary path; errors are ignored by
`save_policy()`, and an unreadable policy is silently replaced by defaults on the next load. Atomic
rename of a file is not atomicity of this read/modify/write operation. This undercuts the documented
monotonic replay protection. The interleaving is code verified; a timed concurrent-PC reproduction
was not performed.

**Fix (minimal):** Serialize policy read/modify/write across the service and runner with a dedicated
cross-process lock, use unique temporary files, and return/report persistence failures rather than
successfully answering a check whose floor was not saved. Preserve quarantine and take the maximum
seen floor while merging changes.

**Test:** Add a two-client check case with a barrier after both policy reads; deliberately let the
lower offer save last. Assert the larger floor survives. Interleave a quarantine finalization too,
and inject a policy-write failure; neither may silently clear policy.

## Coverage boundaries

The ordinary installed ACLs, pipe frame/chunk/total-size caps, Ed25519-before-manifest parsing,
product/platform checks, fixed MSI hook command construction, quoted login item and restricted
driver DLL lookups were inspected. PawnIO's pinned module bytes are hashed and loaded from the same
buffer; the explicit/environment/development search locations therefore do not permit substituting
different module code. The shipped COPYING/README and installer notice generation were inspected;
this review makes no independent legal-compliance determination. Intel hardware behavior, the
interactive MSI UI, a clean-machine installation and real interruption/reboot during an MSI
transaction remain unverified. No additional defect is asserted for those untested areas.

**Counts: 4 P1, 5 P2.**

## Resolution

### Finding 8 — Visual C++ runtime prerequisite (phase 3a agent)

**Fix (static CRT, no redistributable).** `ports/.cargo/config.toml` (new) sets
`rustflags = ["-C", "target-feature=+crt-static"]` for `x86_64-pc-windows-msvc`, so every Rust binary in
the workspace links the C startup files, the VC runtime and the UCRT statically: `thermo-service.exe`
(and thus the updater's relocated runner copy in `Updates\bin`, which needs nothing beside it),
`thermo.exe`, and `Thermo.exe`. For the app, Tauri's own default (`staticVCRuntime` = true) would have
switched it to the hybrid mode — static VC runtime, **dynamic UCRT** (`api-ms-win-crt-*`) — so
`tauri.conf.json` now sets `build.windows.staticVCRuntime: false`, which with `+crt-static` gives a fully
static CRT. (The hybrid would also have needed no redistributable on Windows 10/11, where the UCRT is an
OS component; full static keeps one simple rule and one strict check.) `build-msi.ps1` refuses to run
with `RUSTFLAGS`/`CARGO_ENCODED_RUSTFLAGS` set (they would replace the config's flags). No timestamps or
other non-reproducible inputs were added.

**Test.** `build-msi.ps1` `Assert-StaticCrt` runs `dumpbin /dependents` (found through vswhere) on the
staged `thermo-service.exe`, `bin\thermo.exe` and the built `Thermo.exe`, and fails the build (before the
MSI is written to `ports\target\installer`) if any imports `vcruntime*`, `msvcp*`, `ucrtbase`, `concrt*`,
`vccorlib*` or `api-ms-win-crt-*` (normal and delay-load imports). Verified both ways on the PC (dev build in
`D:\thermo-dev\inst`, the installed build 117 untouched): with `+crt-static` only, the check **failed** on
`Thermo.exe` (`api-ms-win-crt-math/runtime/stdio/locale…`, Tauri's hybrid mode); with
`staticVCRuntime: false` all three pass and import only system DLLs (`kernel32`, `advapi32`, `ntdll`,
`bcrypt`, `ole32`, `user32`, `comctl32`, `dwmapi`, `winhttp`, `ws2_32`, `pdh`, `msi`, `wintrust`, `wtsapi32`,
`userenv`, `api-ms-win-core-*` …; no `WebView2Loader.dll`, which Tauri links statically). The relocated
binaries run from a scratch folder outside Program Files (`thermo-service.exe --print-version`, `--console`
on a private pipe, `thermo.exe version`). `cargo test --workspace` on the PC with the new flags: 274 passed,
0 failed. Not done: a clean Windows VM without any VC++ runtime (none available); the import check is the
binding evidence that none is needed.

**WebView2** stays the only external prerequisite (app windows only); behaviour without it and the fix are
documented in Docs/WINDOWS-INSTALL.md, "Prerequisites". Files: `ports/.cargo/config.toml`,
`ports/app/src-tauri/tauri.conf.json`, `ports/installer/build-msi.ps1`, `Docs/WINDOWS-INSTALL.md`.

Findings 1–7 and 9: phase 3b agent, 2026-11-11, uncommitted on `feat/windows` (base `6ee768b`). Each has
(a) a test, (b) the minimal fix, (c) the Windows sections of `Docs/UPDATES.md` updated. "Before" is the
Windows simulation run against `6ee768b` with only the new cases added (five of the seven new cases
failed, plus the existing *crash after undo-uninstall* case); "after" is the full simulation with the
fixes (see Verification below). Findings 5, 6 and 9 needed a new fault point, a new option or a new
module to be testable at all, so no failing-before run exists for them; their tests target exactly the
window the review describes.

### Finding 1 — store bootstrap wrote through a planted junction

**Test.** Sim case *review 1: planted junction at Updates / foreign-owned Updates are not written
through*: a junction at `Updates` pointing outside the store, and a foreign-owned `Updates` with a
hard-linked log. Before: `written through the junction: [...\outside-store\logs, ...\outside-store\logs\update.log]`.
After: ok. **Fix.** `service::prepare()` reports the removal of a planted root through the service log
(`win::server::log`), not through `Updates\logs\update.log`, which lies inside the tree being rejected;
the root and every store part (including `policy.lock`, new) are removed if planted before anything is
created or written. **Docs.** "Flow (Windows)", store preparation paragraph.

### Finding 2 — interruption after the downgrade uninstall

**Test.** Sim case *review 2: crash after the downgrade uninstall is recovered (status, entry point)*,
both by an administrator's `thermo update status` and by the protected entry point alone
(`Updates\bin\thermo-update-recover.exe --update-recover`); the existing *crash after undo-uninstall*
case now really uninstalls the simulated service and CLI (`scm\not-installed`). Before: `status with
the service uninstalled: exit 11 (expected 0)` (`the simulated ThermoCollector service is not
installed`), and the same exit 11 for *crash after undo-uninstall*. After: ok. **Fix.** `status`
(and `wait`) also start the local recovery on exit 11, not only on 17; `recover_without_service`
prepares the store first and prefers a stable, admin-only entry point `thermo-update-recover.exe`
in `Updates\bin` (kept by the runner pruning, maintained by every runner start), which survives
`msiexec /x`; the runner registers a boot-time SYSTEM task `\Thermo\UpdateRecovery` right before the
uninstall and deletes it when nothing is pending. **Docs.** Transaction table (`uninstalling`) and
"Recovery".

### Finding 3 — recovery installed retained bytes without re-checking them

**Test.** Sim case *review 3: recovery and undo re-verify the retained package*: (a) runner crashes
after the health check of an unhealthy 201, `store\200`'s MSI is modified, then `status`; (b) the
same with `store\200\meta.json` deleted; (c) the MSI modified between the forward verification and
the automatic undo. Each must end `rollback_incomplete` (exit 16, still pending) with no msiexec on the
package; unit test `txn::unverified_old_package_is_never_installed`. Before: (a) `exit 0 (expected
16)` — the recovery installed build 200 from the modified file. After: ok. **Fix.** `Effects::verify`
before every use of a package (install, uninstall fallback; forward, undo, recovery): store entry of
exactly the expected build and version, same file, size + SHA-256 against the metadata, stored
envelope agrees with the metadata; the package is held with write/delete sharing denied from the check
until msiexec has read it. Also: when `status` ran the recovery itself and it could not bring a working
service back, `status` now exits with the recovery's code (16) instead of the missing pipe's 17. (The
case was restructured after the fix: with `crash-after:install` the broken build's own start-up
recovery finished first; with `crash-after:health` the runner's lock is held until the crash, so the
test reaches the store first.) **Docs.** "Every use of a package is verified first".

### Finding 4 — an app that cannot be launched passed the health check

**Test.** Sim case *review 4: an unlaunchable app fails the health check; signed-out skipped*: a
release whose `bin\thermo.exe` (the simulated app) is missing; and a signed-out session (sim marker
`User\signed-out`). Before: `a release whose app cannot start: exit 0 (expected 13)`. After: rolled back
(13) and quarantined; the signed-out session is skipped and the install succeeds. **Fix.** `launch()`
distinguishes "signed out" (`WTSQueryUserToken` error 1008: skipped) from a launch failure, which is
recorded and fails the health check (forward → rollback, undo → `rollback_incomplete`). **Docs.**
"Health of the apps".

### Finding 5 — app sessions journaled only after the apps quit

**Test.** Unit test `txn::app_sessions_are_journaled_before_the_apps_quit` (crash right after the quit
is delivered; the journal on disk holds the session; recovery restarts it exactly once) and sim case
*review 5: a crash after the apps quit restarts them exactly once*; the crash loop now includes the new
points `quit-apps` and `undo-quit-apps`. The fault point did not exist before (the old `stop_apps`
returned only after quitting and waiting), so there is no failing-before run. **Fix.** Enumeration is
split from notification: new pipe request `ListApps`; `stop_apps_journaled` lists the apps, persists
them durably (forward) or best effort (undo), only then sends `QuitApps`, merges whoever was told, and
waits. Found with the full run: an app instance that a crashed runner had restarted could not be
stopped by the recovery (service gone) and kept `bin\thermo.exe` busy, so the simulated reinstall
failed (`os error 32`). The instances a transaction starts are now journaled too (`launched`) and
stopped by a later undo (pid, creation time and image checked); the simulated install/uninstall move an
in-use `bin\thermo.exe` aside like the real path. Unit test
`txn::restarted_app_instances_are_journaled_for_a_later_undo`; the crash loop asserts at most one app
instance remains. **Docs.** Transaction table (`apps_stopped`, `started`).

### Finding 6 — the GUI could install a release other than the one confirmed

**Test.** Sim case *review 6: only the confirmed release is installed*: confirm build N, switch the
entry point to N+1, apply with N's expectation → refused, nothing installed; N+1 needs its own
confirmation. Needs the new option, so no failing-before run. **Fix.** `ApplyOptions.expect: Option<(build,
sha256)>`; `client::apply` refuses if its own check finds another build or hash. The app's
confirmation passes exactly the offer it showed; unattended and remote installs pass the build of
their own check; the CLI (`thermo update`, which shows nothing first) passes none. **Docs.** "App
(Windows)".

### Finding 7 — `update rollback` did not recover first

**Test.** Sim case *review 7: update rollback recovers a pending transaction first*: a crash mid-update,
then immediately `thermo update rollback --yes`. Before: `rollback right after the crash: exit 5
(expected 0)` (`an interrupted update must be recovered first`). After: the recovery runs, then the
rollback chooses its target from the recovered state. **Fix.** One shared `client::recover_first` used
by `apply` and `rollback` before status and target selection. **Docs.** "Recovery".

### Finding 9 — concurrent checks could lose the floor or a quarantine

**Test.** Unit tests in the new `update::policy`: `concurrent_changes_keep_the_floor_and_quarantine`
(24 threads behind a barrier raise the floor with the lower offers last and add quarantines
concurrently: the maximum and every quarantine survive), `unreadable_policy_is_an_error_and_never_replaced`,
`a_failed_write_is_reported_and_keeps_the_old_policy`. The old code was an inline, unlocked
read-modify-write in `service.rs`, with no seam to test, so no failing-before run. **Fix.**
`policy::update(path, lock, change)` performs every read-modify-write under a cross-process lock
(`policy.lock`, 100 ms retries); check evaluation and the floor raise happen in one locked step;
finalization uses the same path; a corrupt `policy.json` is an error (the check fails) instead of
defaults; a failed write fails the check; `write_durably` uses unique temporary names (pid + counter).
**Docs.** Policy paragraph of "Transaction and journal (Windows)".

### Verification (findings 1–7, 9)

- Mac (`ports/`): `cargo fmt --check` clean; `cargo clippy --workspace --all-targets -- -D warnings`
  clean; `cargo test --workspace` 258 passed, 0 failed.
- PC (`D:\thermo-dev\upd`, simulation roots only; the installed build 117 and its service untouched):
  full Windows update simulation (`examples/update-sim.rs`, debug build) **38 passed, 0 failed**,
  no simulation process left running; `cargo clippy -p thermo-service -p thermo-cli -p thermo-app --all-targets -- -D warnings`
  clean.
