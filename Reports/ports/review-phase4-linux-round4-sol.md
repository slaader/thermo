# Linux headless v1 — round 4 review (Sol)

**Round 4: 2 findings** — **0 P1, 2 P2** (16–17).

Reviewed 2026-11-13, head `5a54aaa`, on `review/linux-phase4-round4`.
Reviewed `4a1ca6d...5a54aaa` and made a final pass over the Linux implementation and
shared-code changes in `cb8c47f...5a54aaa`. Read the canonical, untracked
`/Users/sgdovin/git/thermo/AGENTS.md`, all three earlier reports, and the author's
round-3 mapping and container evidence. No source fixes, version changes, release,
push, NAS-host access, or other agents. Only this report is committed.

The dpkg-state classification is sound for the inspected package states. It does
not establish the stronger claim that a deliberate removal can never be undone:
the classification and install are not atomic, and a later installed state loses
the history of a removal. Both gaps have concrete reproductions below.

## Status of requested earlier findings

| Finding | Status | Assessment |
| --- | --- | --- |
| 2. P1 automatic crash/boot recovery | **Closed for supported v1 installations** | The retained runner and updater-owned boot/timer/failure registration survive replacement of package files. There is no self-uninstall gap now. The remaining migration concern is disposed of by the scope decision in 12. The separate concurrent-administration defects below are P2. |
| 8. P1 package removal/downgrade deletes recovery units | **Closed for the original failure** | Linux overrides `uninstall_fallback()` to false; rollback/undo use direct `dpkg -i`, and the independent registration survives downgrade. A removed state cancels recovery regardless of whose maintainer scripts ran. The absolute deliberate-removal promise still has 16–17. |
| 12. P1 transition from the round-1 recovery layout | **Closed by release scope, not by a migration fix** | Accept the stated fact that Linux has no released predecessor. `Docs/LINUX-INSTALL.md` requires purging pre-release development packages. The old-layout transition remains unsupported; this is acceptable for the first public Linux release and must not later be described as a supported upgrade. |
| 13. P2 inherited `THERMO_UPDATE_TRANSACTION` bypass | **Closed** | The variable and its exemption are gone. Cleared command environments and the dpkg-state decision do not depend on inherited unset/0/1/other values. |
| 14. P2 older `prerm` cannot cancel after rollback | **Closed for the reported remove-and-stay-removed case** | The retained new runner recognizes `rc`/purged/removal-selected states itself. Old scripts no longer have to know the new recovery unit names or implement cancellation. |
| 15. P2 `prerm` lock failure permits armed removal | **Closed for the reported lock-failure path** | There is no `prerm` flock acquisition or flag exemption to fail. `146daa1` cancels an unfinished active run when it still observes removal at return. It does not cover removal followed by reinstallation before that check (17). |

## 16. P2 — Removal between the state check and dpkg lock acquisition is reinstalled

**Where:** `ports/crates/thermo-linux/src/update/effects.rs:498–528`
(`LinuxEffects::install`).

**Effect:** `package_state()` can return installed, then another administrator's
removal can complete before this invocation of `dpkg -i` acquires its frontend
lock. The subsequent install treats the now-removed package as a fresh install.
Neither the update lock nor `prerm`'s deletion of the journal/marker invalidates
the live transaction's in-memory authorization to execute this step.

This is the author's residual (b), graded **P2**, not an acceptable implementation
of “never reinstall after deliberate removal.” The interval has no millisecond
upper bound: the updater, its new child, or its executable loading can be delayed
by scheduling, memory pressure, I/O or an administrative process suspension. The
dpkg frontend lock prevents overlapping dpkg operations; it does not reject a
fresh install after a removal that has already finished.

**Verified reproduction:** An external Rust harness linked the unchanged Linux
libraries built from `5a54aaa` and called production `LinuxEffects::install` inside
an isolated chroot/dpkg database. Both `dpkg-query` and dpkg were real. A fixture
wrapper paused the dpkg child immediately before executing real dpkg, modeling
preemption before lock acquisition. After the production state check had passed,
actual `dpkg --root=<fixture> --remove thermo` completed, running the exact current
`prerm`. Releasing the child produced:

```text
after manual remove: Removed("dpkg state rc: removal requested")
install=Ok(())
after=Installed(InstalledVersion { version: "0.18.0", build: 121 })
ii  0.18.0-121
```

Only the scheduling barrier was synthetic; the removal, reinstallation and
production install effect were real. This was not a live-package removal or a
claim about the random occurrence rate of the race.

**Fix (minimal):** Acquire dpkg's actual fcntl frontend lock before reading the
package state, retain it until the child exits, and use the supported
[`DPKG_FRONTEND_LOCKED` handoff](https://manpages.debian.org/trixie/dpkg/dpkg.1.en.html#DPKG_FRONTEND_LOCKED)
for that child. Check again under that lock and
refuse/cancel if removed. Apply this to every forward/rollback/undo install.
An additional unlocked check merely moves the race.

**Test:** Use a deterministic barrier before child lock acquisition. Race both
remove and purge against forward install and undo/recovery. If removal wins,
the old run must cancel without installing; if install owns the lock first,
removal must serialize after it and remain effective. Include a delayed/suspended
child, rather than relying on a lucky tight loop.

## 17. P2 — Removal during health polling is forgotten if the administrator reinstalls promptly

**Where:** `ports/crates/thermo-linux/src/update/effects.rs:574–597`;
`ports/crates/thermo-service/src/update/txn.rs:361–373,475–505`;
`ports/crates/thermo-linux/src/update/run.rs:767–783`;
`ports/installer/linux/debian/prerm:14–20`.

**Effect:** The health loop does not latch cancellation on removal. It waits out
its timeout and then the transaction may undo against whatever is installed at
that later time. Consider an update 100→101 whose new daemon fails health:

1. During polling, the administrator removes Thermo. The current `prerm` sets
   aside the journal and disarms the marker/units.
2. Before the default 60-second health deadline, the administrator installs a
   replacement build 102, for example while repairing the failed installation.
3. The old updater observes installed 102, fails health for 101, and reinstalls
   its cached 100. Its own final state is installed, so `cancel_if_removed` cannot
   detect the intervening removal; a completed undo also bypasses that function's
   pending-only check. It recreates `journal.json` after `prerm` set it aside.

This is a concrete consequence of residual (a), **P2**. Delay alone would be an
acceptable bounded latency. Losing an already-observed removal and overriding
the administrator's replacement is a correctness defect. Holding the frontend
lock only around individual installs (16's fix) does not preserve this history.

**Verified reproduction:** An external harness reused the existing simulation
fixture helpers and linked the unchanged production libraries. It ran the real
`run::apply` 100→101 with a wrong-build daemon and a 15-second timeout, waited for
phase `started`, modeled removal, performed the exact existing `prerm_cleanup`
fixture operation, left the package absent for one second, then installed a
healthy 102 through `install_initial`. The update thread continued normally:

```text
REMOVED installed=None, journal_exists=false
MANUAL REINSTALL installed=Some(102)
RUN undo: build 101 failed its health check: dpkg reports 0.19.0 (build 102)
FINAL result=rolled_back installed=Some(100) pending=false journal_back=true
```

This is the production transaction/health/cancellation path with simulated dpkg
and daemon effects, not a claim of a real apt remove/reinstall experiment.

**Fix (minimal):** Make cancellation monotonic for the active transaction.
Recognize a durable cancellation record scoped to its run ID (the current
`prerm` already leaves the matching `journal.cancelled.json`), stop health polling
on removal/cancellation, and carry that outcome through undo and commit so the
old run cannot write itself back or change a later reinstall. Latch any observed
removed state as well. Keep cancellation independent of older scripts for the
ordinary removed-state recovery case; checking only the final current state
cannot reconstruct a remove/reinstall sequence.

**Test:** Remove during forward and recovery health checks, run the current
`prerm`, reinstall a different build before the deadline, then let the old run
finish. Require `cancelled`, the administrator's build unchanged, no resurrected
journal/registration, and no stale recovery on a later status/timer invocation.
Also cover reinstall before the next poll, using the durable per-run record.

## Checked and fine

- The meanings of `n/c/H/U/F/W/t/i`, hold, removal/purge selections and the error
  flag agree with the [Debian dpkg documentation](https://manpages.debian.org/trixie/dpkg/dpkg.1.en.html)
  and [dpkg-query status abbreviations](https://manpages.debian.org/trixie/dpkg/dpkg-query.1.en.html).
  Production classification of actual fixture states was verified: `iU`, `hU`,
  `iF`, `iHR`, `it`, `iW` → unfinished; `ii`, `hi` → installed; `ri`, `rc`, and a
  purged/absent record → removed. No legitimate interrupted upgrade state tested
  was mistaken for removal. Unknown/query errors stay pending at recovery entry.
- Actual `dpkg --configure -a` completed unpacked, held-unpacked, trigger-pending
  and trigger-awaited fixture packages. Hold remained `hi` after configuration;
  direct explicit `dpkg -i` permitted downgrade and selected install. An unpack
  file-conflict failure unwound to the old `ii`; an upgrade killed in `iHR` was
  restored by direct installation. Thus failed unpack need not always leave a
  partial state, but neither observed outcome resembled removal. The killed
  fixture used a sleeping `preinst` solely to expose that dpkg state.
- Trigger states enter the unfinished path, not cancellation. Recovery can
  reinstall/repair them; an independently running configure/trigger operation is
  deferred by the transaction's installer-busy check or dpkg's own locking. A
  trigger/dependency failure can remain pending for administrator repair; it
  does not authorize a remove/reinstall fallback or cancel as deliberate removal.
- Remove retains updater data; purge removes it. An older script that leaves
  data behind is still handled by the removed-state check. Genuine uncertainty
  about dpkg is not interpreted as absence at recovery entry. The remaining
  problems concern interleavings/history, not additional status letters.
- No remaining P1 found in the full-change-set pass: signed manifests, capped
  downloads, verified rollback store and policy finalization; fixed root trigger
  and fail-closed unattended opt-out; retained recovery runner/registration;
  root/service-user separation, packaging and systemd confinement; Linux
  collectors and wire mapping; and the shared HostModel/Windows default behavior.
  The HostModel move was compared directly against the original adapter, including
  the topology-reset changes. No new privilege-crossing or unsigned execution
  path was found.

## Verification and limits

- Mac: selected-package `cargo test -p thermo-linux -p thermo-sys -p thermo-core
  -p thermo-service -p thermo-cli`: **230 passed, 0 failed**. Matching clippy with
  `--all-targets -- -D warnings` passed. Publisher regression: **20/20**.
- Container: exact `5a54aaa` archive, separate build with `cargo build -j2`;
  standalone harnesses linked its unmodified production libraries. Actual dpkg
  tests used isolated roots/databases and minimal packages. Systemd execution
  inside those roots was intentionally absent; live systemd/reboot results in
  the author's round-3 evidence were reviewed, not repeated here.
- Container: unchanged `linux-update-sim` **24 passed, 0 failed**, using the
  separately built debug example and stripped CLI. No fixture processes remained;
  the review's build, fixture roots and harnesses were deleted afterwards.
- Final live state: **thermo 0.17.1-120 installed**, `thermo.service`
  **active/running**, `thermo-update.path` **active/waiting**, no pending journal
  or recovery registration. `sudo thermo doctor` passed all 14 checks; the
  existing firewall-not-checked warning remains. The daemon's final PID was 198
  following the coordinator's container restart.
- The first container simulation attempt used unstripped debug CLI copies under
  `/tmp`, which is tmpfs in this container. The coordinator confirmed a 4-GiB
  cgroup OOM killed the dev session and stopped the container, then restarted it.
  That incomplete attempt is not counted as a passing suite. Subsequent work used
  disk-backed fixture/build directories, a stripped CLI, and one job at a time.
  The installed Thermo package, configuration, accounts and service settings were
  not modified by this review. No NAS-host or other-machine access occurred.

**Round 4: 2 findings.** Neither is P1; both invalidate an unconditional claim
that current dpkg state alone fully implements cancellation under concurrent
administration.
