# Linux headless v1 — round 2 review (Sol)

Reviewed 2026-11-13, head `de8d727138510b16256781dfb078bb47d5753662`, diff
`9521048...de8d727`, on `review/linux-phase4-round2`. Read the canonical, untracked
`/Users/sgdovin/git/thermo/AGENTS.md`, the round-1 review, the fix mapping in
`phase4-linux-headless.md`, and the relevant implementation and update/installation documents.
No source fixes, version changes, push, release, or other agents. Only this report is committed.

**Result:** five original findings closed; findings 2 and 6 partially closed. New findings:
**1 P1 and 3 P2** (8–11). The residual part of original finding 6 is described under its original
number and is not counted again as a new finding.

## Verification and limits

- Mac: `cargo test -p thermo-linux -p thermo-sys -p thermo-core -p thermo-service -p thermo-cli`
  in `ports`: **225 passed, 0 failed**. The equivalent selected-package
  `cargo clippy ... --all-targets -- -D warnings` passed. These tests do not exercise Windows
  back ends or establish Linux systemd/dpkg lifecycle behavior.
- Debian 13 `thermo-debian`: ran the unchanged `Tools/test-update-sim-linux.sh` from a fresh,
  isolated archive of exactly `de8d727`: **16 passed, 0 failed**. This includes the added repair,
  policy-finalization, recovery-executable and opt-out cases, plus normal apply, rollback,
  roll-forward and crash/undo paths. The script uses extraction and child daemons, not actual
  package maintainer scripts or a reboot.
- External harnesses used the production Rust libraries against synthetic proc/sysfs and updater
  roots on the Mac. A Debian harness reused the simulation's signed-feed/package fixtures and
  actually invoked the copied recovery CLI. No production source was edited for these tests.
- An unprivileged `dpkg --root=<temporary-root> --force-not-root` experiment used a minimal
  package containing the exact two recovery unit files, without maintainer scripts. It verified
  payload removal separately from the inspected real scripts' timer-stop behavior (finding 8).
- Read-only container checks confirmed root-owned 0755 `/`, `/var`, `/var/lib` and updater state,
  the installed recovery unit/timer, and the unchanged installed package. The live updater
  directory was empty before and after these tests. No live upgrade/remove/purge, reboot, CPU
  offlining, or power-loss/filesystem-durability experiment was performed. No other machine was
  accessed. Only fixture processes started by this review were stopped.
- At final verification: `thermo` **0.17.1-120** installed, `thermo.service` **active**, recovery timer
  **enabled**. The installed package, configuration, feed, daemon and account data were unchanged.

## Original findings 1–7

| Finding | Status | Verification |
| --- | --- | --- |
| 1. P1 damaged cache repair discarded the verified download | **Closed** | `77404bd`: `Store::put` rehashes existing bytes and replaces damaged entries; `seed` revalidates the retained rollback package. Unit test and damaged-cache simulation pass, including unhealthy-update rollback. Conflicting retained metadata refuses before installation. |
| 2. P1 no automatic crash/boot recovery | **Partially** | `ac512fe`: retained CLI, marker, timer, OnFailure and remote pending/busy path now exist. The registered executable recovers the covered interrupted install/undo cases with a broken installed CLI. Recovery still loses its launcher during remove/downgrade (8), cannot resolve a first-run orphan marker (9), and unnecessarily depends on a valid feed setting (11). |
| 3. P1 terminal journal could lose quarantine | **Closed** | `39fd2ca`: terminal journal policy is reapplied before offers and before another transaction replaces the journal. Recovery finalizes terminal journals; failed persistence blocks a new apply/rollback. Crash-before-policy and failed-policy-write simulations pass. A policy-write error is reported and the marker retained. |
| 4. P1 unreadable config bypassed remote opt-out | **Closed** | `5821f71`: read, UTF-8 and size errors disable remote updates; invalid nonempty remote-update values are rejected. Root unattended apply independently enforces the opt-out after recovery. The unreadable/invalid configuration and unattended/manual simulations pass. Missing optional configuration still deliberately uses defaults. |
| 5. P2 one offline CPU suppressed all readings | **Closed** | `d05e9d9`: collector detects the measured kernel-ID set, rebuilds topology and baselines, then resumes surviving CPUs; daemon passes topology to HostModel. Both collector and daemon tests pass for count changes. A separate same-count remapping regression remains (10). |
| 6. P2 metadata stale across exec | **Partially** | `c2c37b8`: changed `comm` refreshes name/exe; enabling details later fetches them; effective UID is rechecked. The test passes and CPU identity/baseline survives. An exec with unchanged `comm` still leaves name/exe stale; reproduction and required extension below. |
| 7. P2 RAPL psys double counted as CPU power | **Closed** | `bf201af`: only top-level `package-*` zones contribute to CPU-package power. The package-0/package-1/psys/child fixture passes: CPU 80 W, separate platform 75 W and child 10 W. Baseline/wrap/permission tests pass. |

### Residual finding 6 — identical or truncated `comm` does not identify an exec

**Where:** `ports/crates/thermo-sys/src/linux/collector.rs:139–155`.

**Effect:** Cache invalidation compares only `(pid,birth)`, `comm`, and whether details were enabled.
Different executables can have the same basename or the same first 15 command-name bytes. For
example, exec from `/opt/a/abcdefghijklmno_A` to `/opt/b/abcdefghijklmno_B` keeps
`comm=abcdefghijklmno`. Both the long display name and executable path then remain the old ones
for the process's lifetime. Credential refresh alone does not refresh executable details.

**Verified experiment:** A production `LinuxCollector` fixture retained PID 4242/starttime and
`comm=abcdefghijklmno`, changed `cmdline` and `exe` from A to B, and advanced CPU ticks. Output:

```text
before name=abcdefghijklmno_A exe=/opt/a/abcdefghijklmno_A
after  name=abcdefghijklmno_A exe=/opt/a/abcdefghijklmno_A
same_birth=true; CPU delta remained present
```

**Fix (minimal):** Refresh executable identity independently of `comm`, and refresh the expanded
name when its command-line source changes. Keep `(pid,birth)` and cumulative CPU baselines intact.
If expensive details are refreshed periodically, make that interval bounded rather than caching
until exit.

**Test:** Extend the exec regression with identical basenames in different directories and with
two long names sharing the same 15-byte prefix. Require the new path/full name, preserved birth
and continuous CPU deltas; retain details-disabled/then-enabled coverage.

## 8. P1 — A transaction can remove its own automatic recovery launcher

**Where:** `ports/installer/linux/build-deb.sh:71–72`;
`ports/installer/linux/debian/prerm:7–10` and `postrm:6–7`;
`ports/crates/thermo-service/src/update/txn.rs:607–685` (`place` uninstall fallback);
`ports/crates/thermo-linux/src/update/effects.rs:436–450` (`uninstall`);
`ports/crates/thermo-linux/src/update/run.rs:438–487` (`prepare_recovery`).

**Effect:** Only the executable and marker survive outside dpkg's payload. Both recovery units
remain ordinary files owned by the `thermo` package. If a downgrade is refused, the shared
transaction falls back to `dpkg --remove thermo` before reinstalling the retained package. The
real `prerm remove` explicitly stops the recovery timer, dpkg deletes both unit files, and
`postrm` reloads systemd. A crash in that gap leaves a pending journal and retained runner, but
no timer or installed recovery service to start it at boot. With the package removed there is
also no installed daemon/CLI or update unit to rescue it. This is precisely an interrupted
rollback path for which the retained runner is intended.

A direct rollback to a retained package predating `ac512fe` also removes the new unit files
because the older package does not ship them. A reboot before rollback finalization therefore
loses automatic recovery even without the uninstall fallback. Keeping an older root-owned
runner is safe from the user-write boundary, but insufficient without persistent registration.

**Verified experiment:** In the isolated dpkg root, installed a minimal package carrying the exact
recovery service/timer payload; created the out-of-payload runner and marker; removed that
package. Observed:

```text
marker=true runner=true recovery_service=false recovery_timer=false
```

This verifies actual dpkg payload lifetime, not a real interrupted host rollback. Timer stopping
and the reachable transaction fallback are established by the production source above. The
existing simulation does not model package-file deletion/maintainer scripts, so its passing
`crash-after:uninstall` cases cannot establish boot recovery here.

**Fix (minimal):** Make pending-transaction recovery registration survive package replacement,
transaction-owned removal and rollback to a pre-recovery build, alongside the protected runner.
Do not stop the only recovery timer during the transaction's remove/install fallback. Serialize
explicit administrative removal/purge with recovery and distinguish it from transaction-owned
removal, so deliberate purge can still cancel and clean up without resurrection.

**Test:** Exercise actual package lifecycle in an isolated systemd/dpkg environment: force a
downgrade refusal, stop the runner immediately after package removal, then reboot and require
automatic restoration using only retained root-owned components. Also interrupt rollback to a
package without recovery units. Separately require intentional remove/purge to remain removed
with no surviving root recovery job and no reinstall race.

## 9. P2 — A crash before the first journal leaves remote updates busy indefinitely

**Where:** `ports/crates/thermo-linux/src/update/run.rs:485–487,525–526,609–623,711–715,1004–1020`.

**Effect:** On the first transaction, `prepare_recovery` durably writes the marker before
`Transaction::run` writes its first journal. A crash between these operations leaves a marker
and runner but no journal. Recovery immediately returns from `Journal::load(...)?`; the entry
point then treats the surviving marker as a policy failure and exits 1 without clearing it.
Every timer retry repeats that outcome. Every authenticated remote request returns `busy`
because of the marker, and a root request that finds no newer offer also leaves it behind.
No package mutation was necessary to wedge remote updates. A deliberate later manual apply of
an available update can replace this state; automatic recovery alone cannot resolve it.

**Verified experiment:** Created exactly the reachable pre-first-journal state in a temporary
layout and called the production recovery entry point and remote handler twice:

```text
exit=1 result=failed message=the update policy could not be saved yet; retried
marker=true journal=false remote=busy
exit=1 result=failed message=the update policy could not be saved yet; retried
marker=true journal=false remote=busy
```

**Fix (minimal):** Define and recover the marker-before-intent state. Either publish the marker
after a durable prepared journal and before any mutating effect, or safely clear a genuinely
absent-journal marker under the update lock. Distinguish an absent journal from an unreadable or
corrupt one; do not discard potentially necessary recovery evidence on a generic parse failure.

**Test:** Add a crash point immediately after marker publication on a fresh install with no prior
journal. Invoke the registered recovery path repeatedly; require a resolved marker and subsequent
remote `upToDate`/`started`, never permanent `busy`. Include unreadable/corrupt journal cases to
prove the orphan repair does not fail open after mutation.

## 10. P2 — A same-count CPU replacement mixes different CPUs in one history/session

**Where:** `ports/crates/thermo-sys/src/linux/collector.rs:431–441`;
`ports/crates/thermo-linux/src/daemon.rs:188–209`;
`ports/crates/thermo-core/src/host.rs:286–296`.

**Effect:** The collector detects changes in actual kernel CPU IDs, but HostModel decides whether
to reset solely from the count and wire group names/dense IDs. Replacing one measured CPU with
another in the same cluster leaves both identical: `[0,1] → [0,2]` can still be one group
`CPU: [0,1]`. The collector starts a new baseline while HostModel retains rolling counters,
history bins and session for dense core 1, which now denotes a different physical CPU. Clients
therefore see one continuous per-core history spanning two CPUs. This matters for CPU-set changes
in a container as well as two hotplug operations occurring between samples.

**Verified experiment:** A production collector/HostModel fixture changed the measured rows from
kernel CPUs `[0,1]` to `[0,2]`, using a single CPU group. The collector reported the topology change
and updated its IDs, but passing its topology to HostModel left the session unchanged:

```text
collector_changed=true ids=[0,2] model_session_changed=false
```

The intended reset behavior is explicitly described by the new HostModel comment, but comparison
of dense group IDs cannot detect this case.

**Fix (minimal):** Propagate measured CPU-set identity or an explicit reset/generation signal to
HostModel. Reset its accumulators/session for every physical-to-dense remapping, including when
count and display groups stay the same.

**Test:** Extend the daemon integration fixture with `[0,1] → [0,2]` in a single group and a
same-group swap within a multi-cluster topology. Require a new session, empty prior per-core
accumulators/bins, one fresh baseline, and correct valid snapshots thereafter. Keep the existing
count-change tests.

## 11. P2 — Recovery-only execution is blocked by an invalid feed setting

**Where:** `ports/crates/thermo-cli/src/linux.rs:540–543,623–633`;
`ports/crates/thermo-linux/src/update/config.rs:130–135`.

**Effect:** `_recover` calls the ordinary settings loader, which rejects a malformed/non-HTTPS
feed before entering `run::recover_entry`. Recovery needs only the local journal and retained
packages, yet an invalid `feed=` setting or an invalid package-supplied default prevents all
timer/boot recovery. Retaining the old executable does not isolate it from a newly installed
package's broken default-feed file. The marker/journal remain pending and the unhealthy installed
build stays in place until someone repairs configuration. Opt-out enforcement can remain strict
without making local undo depend on a usable network-feed URL.

**Verified experiment:** With the signed simulation fixtures, interrupted 100→101 immediately
after install; 101 had an unstartable CLI and crashing daemon. Changed only the simulated
package-default feed to `http://invalid-feed/linux/`, then actually launched the retained CLI:

```text
interrupted: installed=101 pending=true
retained runner: exit=2 (feed must be an https:// or file:// URL)
after attempt: installed=101 pending=true marker=true
restore valid feed, invoke same retained runner: exit=0 installed=100 pending=false
```

This injects the bad installed configuration directly in a fixture; it is not a claim that an
unprivileged peer can edit the real root-owned feed file.

**Fix (minimal):** Give recovery a settings path that does not require valid feed configuration.
Keep local package integrity checks and the protected layout; validate the feed only when an
operation actually checks/downloads an offer. Recovery must still work with remote updates off.

**Test:** Add a registered-entry-point crash/undo case with a malformed installed default feed
and another with malformed `feed=` in the conffile. Require local restoration without network
access or config repair; ordinary apply/check must continue rejecting the same invalid feed.

## Checked and fine

- The installed `/var/lib/thermo-update` and all inspected ancestors are root-owned and not
  writable by the daemon or ordinary users. Package postinst establishes root:root 0755 state;
  new `bin` is created by the privileged updater and set to 0700. The copy source must be a
  regular root-owned CLI without group/other write permission; the copied file is flushed and
  renamed in that private directory. The marker is durably replaced in root state. No new
  unprivileged symlink/hardlink substitution path was found under this normal installed layout.
  Root-controlled/pre-compromised filesystem trees are not evidence of an unprivileged bypass.
- Recovery's fixed ExecStart names the protected copy, and the request file still supplies no
  executable, arguments, feed, key or content to root. The new surface does not execute a file
  from the daemon-writable state tree. Replacing a runner pathname by rename cannot modify an
  executable inode already opened by another process. Full power-loss durability of the runner
  rename/subdirectory creation was not tested.
- A retained older CLI is intentional during an interrupted update; it uses the journal and
  retained packages rather than treating its compiled-in build as the installed version. Recovery
  has no offer/download/new-transaction path. A leftover runner without a marker does not satisfy
  the unit's start condition. This does not resolve the registration/configuration lifetime
  findings above, or establish compatibility with future journal-schema changes.
- Updater, manual rollback and recovery take the same update lock. A timer activation while that
  lock is held returns without touching the transaction. `Transaction::recover` checks the dpkg
  frontend's fcntl lock before recovery effects and leaves a busy installer pending for retry;
  actual installs/removals also use dpkg's own locking. This is a point-in-time busy check, not a
  lock held across the whole Thermo transaction. No concurrent real apt/dpkg stress test was run;
  administrative purge/removal coordination still needs the coverage specified in finding 8.
- Quarantine is reconstructed for read-only offer evaluation as well as persisted root checks;
  a terminal-policy persistence failure cannot be bypassed by starting another apply/rollback.
  Normal successful finalization clears the marker, and existing quarantine/stale-feed-floor
  and explicit `--allow-quarantined` behavior passes the simulation.
- Root unattended opt-out enforcement does not suppress recovery of an existing transaction.
  The unreadable-config tests exercise the unprivileged side rather than relying on root being
  unable to read a 0000 file. Manual updates remain available with remote updates disabled.
- Count-changing hotplug resumes surviving CPU measurements after a fresh baseline and produces
  valid model snapshots. Process CPU identity and deltas are preserved across the tested exec;
  new effective-UID refresh and delayed details loading do not reset that baseline. A live
  non-dumpable dev-owned fixture process remained correctly attributed to dev; it was not a
  confirmed UID regression. Missing/unreadable RAPL sources retain their unavailable behavior.

**Counts: 1 new P1, 3 new P2; original finding 2 remains partially open (P1), original finding 6
remains partially open (P2).**
