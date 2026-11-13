# Linux headless v1 — round 3 review (Sol)

**Round 3: 4 findings** — **1 P1, 3 P2** (12–15).

Reviewed 2026-11-13, head `4a1ca6d`, diff `de8d727...4a1ca6d`, on
`review/linux-phase4-round3`. Read the canonical, untracked
`/Users/sgdovin/git/thermo/AGENTS.md`, both earlier reviews, the round-2 fix mapping and
real-system evidence in `phase4-linux-headless.md`, and the affected implementation/documents.
No source fixes, version changes, release, push, or other agents. Only this report is committed.

The new registration survives package removal when **the new updater prepared it**. Its
contents and executable do not acquire an unprivileged input path. The remaining problems are
the transition from the old registration and distinguishing an updater's removal from an
administrator's removal.

## Verification and limits

- Mac, unchanged production source: `cargo test -p thermo-linux -p thermo-sys -p thermo-core
  -p thermo-service -p thermo-cli`: **227 passed, 0 failed**. The equivalent selected-package
  `cargo clippy ... --all-targets -- -D warnings` passed. This includes both same-count CPU
  replacement cases and the same-comm exec regression, plus shared transaction/policy tests.
- Debian 13 `thermo-debian`: ran the unchanged `Tools/test-update-sim-linux.sh` from a fresh
  archive of exactly `4a1ca6d`, as `dev`: **19 passed, 0 failed**. This exercises all three added
  recovery cases, normal updates/rollback, bad health, corrupt cache repair, policy finalization,
  opt-out, and crash recovery. It extracts packages rather than running their maintainer scripts.
- Separate **actual dpkg** tests used temporary `--root` directories inside the container,
  minimal packages, copied shell/runtime utilities, and the exact current or `de8d727` `prerm`.
  They verified cancellation with an unset flag, inherited `1` and `0`, an old maintainer script,
  and a contended lock. The timeout case shortened only the fixture's flock wait to zero; it did
  not wait 20 minutes or change production source.
- An actual isolated dpkg upgrade used the exact old recovery-unit payload and the exact new
  `postinst`. Its systemd/sysusers/install commands were logging stubs inside the chroot;
  dpkg's obsolete-payload removal and the script's removal of the old enablement link were real.
  This establishes the persistent registration gap, not a live reboot or real systemd execution.
- An external Rust harness reused the simulation fixture helpers and linked the production Linux
  libraries built from `4a1ca6d`. It ran the maintainer-script logic with paths translated into
  fixture roots, modeled a deliberate package removal, and invoked the **actual retained CLI**.
  It verified restoration after the flag bypass and after removal by the older script, with a
  normal-cancellation control. No repository source was modified for the harness.
- No live package upgrade/remove/purge, reboot, CPU offlining, or power-loss experiment was
  performed. No NAS-host or other-machine access. Only fixture processes were stopped; none
  remained at final inspection. The installed package/configuration/accounts were unchanged.
- Final live state: `thermo` **0.17.1-120**, `thermo.service` **active/running** with the same
  daemon PID as at entry, `thermo-update.path` **active/waiting**, no pending transaction or
  generated recovery files. `thermo doctor` passed its checks (the existing firewall-not-checked
  warning remains).

## Status of earlier findings

| Finding | Status | Verification |
| --- | --- | --- |
| 2. P1 automatic crash/boot recovery | **Partially closed** | Retained runner, boot timer, failure handoff and remote pending/busy path work with the new registration. The removal/reboot, orphan-marker and invalid-feed simulations pass. An update initiated by the previous updater loses its registration when installing this package (12). |
| 6. P2 stale process metadata across exec | **Closed** | `03b750e` compares a previously readable executable link every scan and bounds other name/detail refreshes to 10 s. The regression covers shared 15-byte prefixes, identical basenames in different directories and an unreadable link; identity and CPU deltas survive. Existing changed-comm, UID and delayed-details coverage passes. |
| 8. P1 package removal/downgrade deletes recovery units | **Partially closed** | `d826206` solves the reviewed uninstall-fallback and downgrade problem for transactions started by the new updater: generated units are outside dpkg's payload, and its own dpkg commands preserve recovery. The old-to-new registration transition still loses the launcher (12). The new deliberate-removal promise also has separate P2 gaps (13–15). |
| 9. P2 orphan marker keeps remote updates busy | **Closed** | `288aca0`: absent journal clears the orphan marker and registration; repeated recovery succeeds and remote updates resume. Present corrupt/unreadable journals remain pending and fail closed. Both branches pass the simulation. |
| 10. P2 same-count CPU replacement mixes histories | **Closed** | `d3c7dfe`: the daemon uses `replace_topology` on every measured CPU-set change. Both single-group and same-group cross-cluster replacements start a new session and reset per-core accumulators; valid snapshots resume. |
| 11. P2 invalid feed blocks local recovery | **Closed** | `51fdae7`: invalid file-configured feeds become `feed_problem`; the retained runner restores the previous build without a usable feed. Both default-file and conffile cases pass. Feed-dependent operations still refuse; malformed explicit `--feed` remains a usage error. |

## 12. P1 — Upgrading from the previous updater removes its only recovery registration

**Where:** `ports/installer/linux/build-deb.sh:71–74`;
`ports/installer/linux/debian/postinst:20–23`;
`ports/crates/thermo-linux/src/update/run.rs:491–495,534–573`;
the previous `de8d727` updater's `prepare_recovery` and packaged
`thermo-update-recover.{service,timer}`.

**Effect:** An update is prepared by the CLI installed **before** that update. When a round-1
installation updates to this package, its old CLI retains the runner/marker but relies on the
old, package-owned `thermo-update-recover.*` units. The new package omits both files, so dpkg
deletes them as obsolete payload. Its `postinst` additionally purges their enablement and removes
the wants link. Nothing creates `thermo-recover.*`: `register_recovery` runs only in a transaction
started by the new CLI, not in installation/migration of that CLI.

A crash during unpack or after installation but before the old transaction finishes therefore
leaves a pending journal and runner without boot recovery. The new update service's `OnFailure`
also names a nonexistent `thermo-recover.service`. This is the first update into the fix, not a
transaction started with the fixed updater; all current simulation fixtures start with the latter.

**Verified experiment:** Isolated dpkg installed an old-unit-carrying fixture, then upgraded it
to a fixture with the new payload layout and exact new `postinst`, while an out-of-payload
marker/journal/runner existed. Afterwards:

```text
marker=true journal=true runner=true
old_service=false old_timer=false old_wants_link=false
new_service=false new_timer=false new_wants_link=false
```

The script's command log confirms `daemon-reload` and purging the old timer enablement, with no
creation/enablement of a replacement. No live reboot was needed to establish the missing files.

**Fix (minimal):** Preserve or migrate the previous updater's registration **before unpack can
delete it**, whenever an old transaction may still own the marker. For example, keep a compatible
old launcher through the migration release, or establish the independent registration in a
pre-unpack migration. A `postinst`-only replacement still leaves the unpack crash window. Keep
the retained pre-update runner as the executable and avoid cancelling the in-flight transaction.

**Test:** Start with the previous package and previous CLI, perform the signed upgrade into the
redesign, and interrupt after obsolete-file removal and after configuration. Require boot/failure
recovery to run the retained CLI and reach a terminal journal. Assert the persistent registration
at each boundary; a test using the new updater on both sides does not cover this transition.

## 13. P2 — An inherited environment flag bypasses deliberate-removal cancellation

**Where:** `ports/installer/linux/debian/prerm:30–33`;
`ports/crates/thermo-linux/src/update/effects.rs:41–48`.

**Effect:** `prerm` trusts any nonempty `THERMO_UPDATE_TRANSACTION`, without checking that a live
Thermo updater owns this dpkg invocation or even that the value equals `1`. A manual root dpkg/apt
invocation which inherits it through sudo environment policy, an administrative wrapper, or an
apt hook skips cancellation. `THERMO_UPDATE_TRANSACTION=0` also skips it. A pending marker,
journal and enabled root recovery survive a successful `remove`; the timer can reinstall the
package which the administrator just removed. Default sudo environment filtering can prevent
this particular input route, but the maintainer script itself has no safeguard once it arrives.
This is an administrative correctness problem, not an unprivileged code-execution claim.

**Verified experiments:** Actual isolated dpkg removal with the exact new `prerm`:

```text
flag unset: exit=0 marker=false journal=false cancelled=true  unit=false
flag 1:     exit=0 marker=true  journal=true  cancelled=false unit=true
flag 0:     exit=0 marker=true  journal=true  cancelled=false unit=true
```

The external runtime harness interrupted 100→101 after install, ran the translated `prerm`
with inherited `1`, modeled the deliberate removal, then invoked the retained recovery CLI:
`installed=None, pending=true` became **installed=100, pending=false**, exit 0. The unset-flag
control remained **installed=None** after the same recovery entry point. The actual-dpkg test
supplied the environment directly; sudo `env_keep` and apt hooks were not reconfigured/tested.

**Fix (minimal):** Treat the environment value only as a hint. Require independent proof of the
live transaction/lock owner before exempting an updater-owned dpkg removal, such as a validated
transaction identity tied to that owner or an inherited transaction handle. Otherwise cancel as
a deliberate removal. Merely comparing the string with `1` does not address inherited `1`.

**Test:** Pending update plus manual removal with unset, `0`, `1`, and unrelated nonempty values;
require cancellation and no restoration without a genuine live updater owner. Retain coverage
that the updater's own downgrade-fallback removal preserves its recovery and does not self-wait
on the lock. Include a controlled sudo-preserved/wrapper-provided environment case.

## 14. P2 — Removal after rollback to an older package cannot cancel the new recovery

**Where:** `ports/crates/thermo-linux/src/update/run.rs:938–1058` (rollback and retained runner);
`ports/crates/thermo-linux/src/update/run.rs:638–711` (recovery);
`ports/installer/linux/debian/prerm:12–38`, versus the `de8d727` `prerm`.

**Effect:** The new cancellation code is itself package-managed. A rollback/undo can install a
retained package predating it, leaving that older package's maintainer scripts in dpkg's database.
If the updater dies after installation, the independent **new** registration correctly survives.
However, a subsequent deliberate `apt remove`/`dpkg --remove` executes the **older** `prerm`, which
knows only the old timer and never cancels the marker/journal or the new units. At the next timer
tick, the retained new runner restores the pre-rollback build, reversing the administrator's
successful removal. No inherited flag is needed. Moving the launcher out of the package exposed
this mismatch between its lifetime and that of the only cancellation mechanism.

**Verified experiments:** Actual isolated dpkg removal with the exact `de8d727` `prerm` and an
unset flag returned 0 while retaining the marker, pending journal and new unit. The runtime
harness installed 101, interrupted rollback to 100 after install, ran that older script, modeled
the deliberate removal, then invoked the retained new CLI. **installed=None, pending=true**
became **installed=101, pending=false**, exit 0. The separate actual-dpkg and runtime tests are
not a claim of a live interrupted rollback/removal.

**Fix (minimal):** Make cancellation/deliberate-removal detection survive installation of an
older package too, or explicitly gate rollback targets lacking this support. Recovery needs a
durable way to distinguish an administrator's removal from its own journaled uninstall fallback;
the newest package's `prerm` alone cannot provide it after a downgrade. Keep automatic recovery
of the genuine uninstall gap intact.

**Test:** New updater → retained old package with its actual older scripts → interrupt after
install → deliberate apt/dpkg remove with no flag → timer/reboot. Require the package to remain
removed. Also retain the inverse case: the transaction's own uninstall gap must still restore.

## 15. P2 — Cancellation lock failure still lets package removal succeed

**Where:** `ports/installer/linux/debian/prerm:15–27`.

**Effect:** `flock -w 1200 ...` failure is converted to a successful `echo`. Consequently `set -e`
does not stop removal if waiting expires or flock cannot acquire/open the lock. The marker,
pending journal and unit files remain. Stopping the timer is only best effort and does not
disable its persistent wants link; it also does not stop an already-running recovery. dpkg can
report successful removal while recovery is still authorized, with restoration later in the
same boot or at reboot. The advertised serialization guarantee must include the failure path.

**Verified experiment:** Actual isolated dpkg held the fixture update lock and ran the exact
new `prerm`, with a fixture wrapper shortening flock's 1200-second budget to zero. It printed
`could not take the update lock; a pending recovery was not cancelled` but returned **0**;
dpkg removal succeeded with **marker=true, journal=true, cancelled=false, unit=true**. No live
service or actual 20-minute wait was involved. Subsequent reinstatement follows the same
uncancelled-journal recovery path exercised in 13–14.

**Fix (minimal):** Propagate cancellation/lock failure as a nonzero maintainer-script result and
leave package removal uncompleted, rather than claiming successful removal without cancellation.
Keep a bounded wait and an actionable error. Do not solve it by waiting indefinitely while dpkg
holds its own locks.

**Test:** Force the cancellation lock to time out/fail and require dpkg removal to fail before
removing the package payload; release the lock and require a retry to cancel cleanly. Cover an
active recovery, and verify no successful remove can retain an enabled pending recovery.

## Checked and fine

- Generated unit text is compiled-in, uses fixed absolute paths and fixed `update _recover`
  arguments, and interpolates no feed URL, username, journal value or request contents. The
  request file remains a trigger only. Neither ordinary `dev` nor the daemon's `thermo` account
  can change these unit directories or the updater tree in the inspected installation.
- The runner source is the installed regular CLI, explicitly checked for root ownership and
  absence of group/other write permission. The copy is placed under the root updater directory,
  with a 0700 `bin`, 0755 executable and atomic replacement. Inspected system parent directories
  and `/usr/bin/thermo` are root-owned 0755. Downloaded/user-writable executables are not selected
  as this runner. No unprivileged unit-content or runner-substitution exploit was found.
- Root system commands use absolute programs, a cleared environment and null stdin. Only the
  updater's dpkg wrapper explicitly adds the transaction flag. Both install and uninstall use
  that wrapper, so the current script does not self-deadlock in the covered fallback. Finding 13
  concerns other callers presenting the same flag, not leakage into generated unit text.
- Rust's update lock and maintainer-script flock use the same Unix lock mechanism. Recovery
  obtains the update lock nonblocking, checks dpkg's frontend POSIX lock and returns pending
  instead of waiting while holding the update lock. The actual dpkg install/remove effects do
  not add an unbounded frontend-lock wait. No permanent lock cycle was established; 15 is the
  separately verified failure to honor cancellation-lock errors. Concurrent live apt/recovery
  stress was not performed.
- Normal successful finalization and recovery remove the marker and generated registration;
  the 19-case simulation includes removal/downgrade and verifies this cleanup. A crash before
  marker creation or between marker deletion and unregistering can leave **inert** registration
  behind: systemd's marker condition prevents execution, so its own timer cannot clean it up.
  A later root recovery/update invocation cleans it. This bounded housekeeping residue alone
  is not counted as a P1/P2 finding; there is no accumulating per-transaction unit name.
- A deliberately corrupt/unreadable journal keeps recovery pending rather than guessing that
  nothing changed. Feed configuration is independent of local journal/store recovery. Policy
  finalization, stale-feed/quarantine behavior and remote opt-out regressions remain covered
  and passing. Same-count topology replacement is confined to the Linux daemon's change path;
  ordinary shared `set_topology` callers keep their previous behavior.

**Round 3: 4 findings** — 12 P1; 13, 14 and 15 P2. Findings 2 and 8 remain partially closed;
6, 9, 10 and 11 are closed.
