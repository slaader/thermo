# Linux headless, packaging and updater — phase 4 review (Sol)

Reviewed 2026-11-13, `95210485d27287fadd6043afa2ed7b3f28789175` against `cb8c47f`, on
`review/linux-phase4`. Read the canonical, untracked `/Users/sgdovin/git/thermo/AGENTS.md`, the
implementation report, the requested design/installation/wire/CLI documents and the earlier Windows
review rounds. Source code and the installed test package were left unchanged. Only this report is
committed; nothing is pushed or released.

Verification:

- Mac: targeted `cargo test` for `thermo-linux`, `thermo-sys`, `thermo-core`, `thermo-share` and
  `thermo-cli`: **188 passed**. Shared updater tests, `cargo test -p thermo-service update::`:
  **29 passed**. These do not execute the Windows back ends.
- Debian 13 `thermo-debian`: the unchanged Linux update simulation, compiled against an isolated
  archive of exactly `9521048`: **12 passed, 0 failed**. Additional external Rust harnesses exercised
  the production libraries and the simulation's package/daemon fixtures. They changed only their own
  temporary roots. Collector reproductions used `LinuxCollector::with_roots` and `Rapl::discover`
  against synthetic proc/sysfs trees on the Mac.
- Read-only inspection confirmed the installed root-owned CLI, daemon, keys and conffile; private
  `thermo`-owned sharing directory and TLS key; root-owned updater directory; enabled daemon/path
  units. Unprivileged real `update apply` and `update rollback --yes` returned **11**, and
  `accounts list` returned **1**. The installed daemon remained active; only fixture processes
  started by this review were stopped.
- No real dpkg upgrade, reboot, CPU offlining or Intel RAPL hardware experiment was performed.
  Findings below distinguish fixture results from inspected production control flow.

The existing simulation passing does not cover the new failure windows below. Resolutions should
follow the repository's review-round convention: regression case, source fix, and corresponding
`Docs/UPDATES.md` / `CHANGELOG.md` update together.

## 1. P1 — Repairing a damaged rollback cache discards the good download

**Where:** `ports/crates/thermo-linux/src/update/store.rs:118–121`;
`ports/crates/thermo-linux/src/update/run.rs:304–331,486–488`.

**Effect:** `seed()` detects a damaged retained package and downloads a fresh, signed, hash-checked
copy. However, `Store::put()` compares only the existing **metadata** with the manifest, deletes the
fresh download and returns the damaged existing file. `seed()` then claims to have stored a verified
rollback package and permits the new installation. If the new build is unhealthy, undo rejects the
damaged old bytes and leaves the unhealthy new build installed. `--allow-no-rollback` is not needed.
This is a loss of the promised rollback precondition, not an assertion that an unprivileged user can
write the root store.

**Verified experiment:** Seeded build 200 and recovered a transaction stopped at `crash-after:journal`.
Appended bytes to the retained 200 `.deb`, leaving its metadata and the feed's good package intact.
Applied a signed 201 whose daemon reports the wrong build. Observed:

```text
before repair old integrity=Err("stored package of build 200 was modified")
Stored a verified package of the installed build 200 for rollback
after repair/update result=rollback_incomplete exit=16 pending=true installed=Some(201)
old integrity=Err("stored package of build 200 was modified")
```

**Fix (minimal):** Verify existing bytes before reusing a same-build store entry. Atomically replace
a corrupted entry with the freshly verified copy, or refuse before installing anything. Revalidate
the actual retained rollback package before accepting the rollback precondition.

**Test:** Add a Linux simulation case that corrupts the cached installed build while retaining a
valid feed copy, then applies an unhealthy update without `--allow-no-rollback`. Require either a
pre-install refusal with the old build untouched, or successful cache repair followed by rollback
to the old healthy build, exit 13. Assert that the good download is not discarded for bad bytes.

## 2. P1 — Interrupted updates have no automatic recovery launcher

**Where:** `ports/installer/linux/systemd/thermo-update.service:11–16`;
`ports/installer/linux/systemd/thermo-update.path:6–13`;
`ports/crates/thermo-linux/src/update/run.rs:441–446,774–795`;
`ports/crates/thermo-linux/src/daemon.rs:188–214`.

**Effect:** Recovery runs only when somebody explicitly invokes root `update status`, `apply` or
`rollback`. The root oneshot has no restart/recovery arrangement; the path unit watches only a new
change to the daemon's request file; daemon startup does not schedule recovery. There is no boot
recovery unit or retained recovery executable outside the package being replaced. If the runner
dies or the machine loses power after installing an unstartable build, no running component can
restore the old package automatically. Even a surviving share server's next update request can
return `upToDate` without triggering recovery because dpkg already records the offered build.
An interrupted unpack can also leave the only recovery CLI unavailable. This loses the Mac/Windows
recovery guarantees described in `Docs/UPDATES.md`, particularly for a remotely managed headless host.

**Verified experiment:** With an isolated signed 200→201 update, injected `crash-after:install` and
used a 201 daemon that exits immediately. Starting that installed fixture daemon exited 3. The
journal remained pending, dpkg's simulated record was 201, and `run::remote()` returned `upToDate`
without creating `update-request`. An explicit `run::recover()` then returned `aborted` and restored
200. Inspection of the shipped units and startup code confirms the absent automatic launcher; the
machine itself was not rebooted.

**Fix (minimal):** Before mutation, retain a root-owned recovery runner outside dpkg-managed product
files and arrange recovery after runner failure and at boot, independently of the new daemon/CLI
starting. Recovery must take the existing update lock, wait for dpkg, and recover only. A remote
request must not call a pending interrupted transaction simply up to date.

**Test:** Add crash cases after install and during undo, with the new daemon and installed CLI
unlaunchable. Exercise the registered recovery entry point/startup arrangement, without manually
calling `update status`, and require restoration and a terminal journal. Include simulated reboot
and the pending-journal/unchanged-feed remote request. A test that explicitly calls recovery after
each crash does not prove this guarantee.

## 3. P1 — A terminal journal can permanently lose its quarantine

**Where:** `ports/crates/thermo-linux/src/update/run.rs:380–384,406–410,528–529`;
`ports/crates/thermo-service/src/update/txn.rs:747–769`.

**Effect:** The shared transaction durably writes `phase=done` before Linux's separate `finish()`
applies quarantine. A crash between those operations leaves the failed build unquarantined.
Every subsequent recovery skips a completed journal, so it never repairs that policy. `finish()`
also silently ignores a policy-write failure, with the same lasting result. The next unattended
update can reinstall the build already known to have failed. The Mac/Windows implementations
explicitly reapply terminal journal policy at startup to cover this window.

**Verified experiment:** An external harness exited its update child with code 91 from the final
`transaction …: rolled_back` log callback. That callback runs after the durable terminal journal
write and before `run::finish()`. No policy or journal was manually rewritten. Results:

```text
crash exit=Some(91) durable journal phase=Done result=Some("rolled_back") installed=Some(200)
recover completed journal: None, pending=false, quarantine=[], next check=available
```

**Fix (minimal):** Idempotently apply the last journal's policy under the policy lock before the
completed-journal shortcut and before evaluating another offer. Report persistence failure and
retain a retry path instead of overwriting the sole terminal evidence with a new transaction.

**Test:** Add a fault point after the terminal journal write but before policy finalization, for
both failed-health undo and manual rollback. Restart through status/recovery and apply; require the
failed/rolled-back build to remain quarantined. Also inject a policy-write failure, restore storage
and verify that the next invocation repairs the policy before offering/installing that build.

## 4. P1 — An unreadable remote-update opt-out silently enables remote installs

**Where:** `ports/crates/thermo-linux/src/update/config.rs:93–97,154–160`;
`ports/crates/thermo-cli/src/linux.rs:583–600`;
`ports/installer/linux/systemd/thermo-update.service:13`.

**Effect:** All conffile read/UTF-8/size errors become an empty configuration, whose default is
`remote_updates=true`. For example, an administrator can set `remote-updates = no` in a root-only
0600 conffile; the unprivileged daemon cannot read it and instead accepts an authenticated peer's
update request using the package default feed. The triggered root command can read the opt-out,
but `--unattended` changes only the reason string and the apply path never enforces it. Root then
installs despite the administrative opt-out. This requires a conffile unreadable by the daemon;
the shipped 0644 conffile does not exhibit it.

**Verified experiment:** In an unprivileged simulation with a valid newer signed offer, wrote
`remote-updates = no`, loaded settings, then removed read permission from that fixture file and
loaded settings again:

```text
readable opt-out remoteUpdates=false remote=disabled
unreadable opt-out remoteUpdates=true remote=started request_exists=true
```

The installed conffile was not changed. The privileged continuation is established by the fixed
unit and CLI/apply control flow, not by performing a real root installation.

**Fix (minimal):** Distinguish an absent optional file from a present unreadable/invalid one; fail
closed for remote requests on the latter. Independently enforce the system opt-out in the root
unattended entry point, while still permitting recovery of an existing transaction and deliberate
manual updates.

**Test:** Add a remote-update simulation with a valid feed and `remote-updates=no` in an unreadable
conffile; require refusal and no trigger. Cover oversized/invalid-UTF-8 configuration too. Separately
exercise the privileged unattended entry point with readable `remote-updates=no`, and require no
new installation; explicit manual apply should remain available.

## 5. P2 — Offlining one CPU suppresses every CPU reading

**Where:** `ports/crates/thermo-sys/src/linux/collector.rs:224–229,271–290,399–406`;
`ports/crates/thermo-linux/src/daemon.rs:211–215`.

**Effect:** The collector fixes its measured kernel CPU IDs at construction. `loads()` uses `?` for
every ID, so one missing CPU returns `None` for the **entire** load sample on every later pass.
Offlining a CPU therefore removes all per-core/total CPU data until the CPU returns or the daemon
restarts. Newly online CPUs are instead silently omitted. The daemon also sets HostModel's topology
only at startup. This is a real input transition: the
[kernel's `/proc/stat` implementation](https://github.com/torvalds/linux/blob/v6.12/fs/proc/stat.c#L129) emits per-CPU rows only for online
CPUs.

**Verified experiment:** Initialized a fixture with CPU 0 and CPU 1 and established a valid second
sample. Removed CPU 1's row while advancing CPU 0's counters. Both following samples had
`cpu_present=false`; `cpu_times` had one element while topology still reported two CPUs.

**Fix (minimal):** Handle changes in the measured CPU-ID set explicitly: rebuild/baseline topology
and propagate it to HostModel, or preserve stable slots with unavailable values per affected core.
Keep valid measurements for unaffected CPUs and never substitute zero load for a missing source.

**Test:** Add fixture sequences for 0,1→0→0,1 and for adding a CPU absent at startup. Check surviving
core load, total semantics, topology/groups, session/history reset where required, and wire
validation after each transition.

## 6. P2 — Process names and details remain stale across exec

**Where:** `ports/crates/thermo-sys/src/linux/collector.rs:117–118,126–148,155–157`.

**Effect:** The Linux tracker caches the name, executable and user once per `(pid,birth)` and never
refreshes them while that identity survives. Linux `exec()` preserves that identity while replacing
the executable and command name; credential changes can preserve it too. A shell/launcher sampled
before exec can consequently appear as `sh` for the entire lifetime of a busy database or compiler.
Subsequent CPU and memory are attributed to stale display metadata even though the current `stat`
already contains the new name. Windows' process tracker refreshes the name from each raw sample;
copying its once-per-identity executable cache is insufficient on Linux.

**Verified experiment:** Scanned fixture PID 4242 with command `sh`, then changed its `stat` command
to `database` and advanced CPU ticks without changing starttime. The second scan retained the same
birth, correctly, but still reported `name=sh`.

**Fix (minimal):** Refresh the cheap command-name metadata every scan and invalidate/refresh
executable/user details when their underlying state changes. Preserve the wire `(pid,birth)`
identity and CPU baseline across exec; creating a fictitious new birth is not the fix.

**Test:** Add a same-PID/same-starttime fixture that changes `comm`, executable link and credentials
between scans; assert current metadata and continuous CPU deltas. Include details initially disabled
then enabled. A live control can sample a delayed shell followed by `exec` of a distinctly named
long-running executable.

## 7. P2 — RAPL platform energy is counted again as CPU-package power

**Where:** `ports/crates/thermo-sys/src/linux/power.rs:45–54,118–120,133–136`.

**Effect:** Every top-level `intel-rapl:N` zone is classified as CPU-package energy solely by its
colon count. Intel's `psys` platform zone is also registered at the top level, independently of the
package zone
([kernel registration code](https://github.com/torvalds/linux/blob/v6.12/drivers/powercap/intel_rapl_common.c#L1272)). Summing it
with package energy double counts overlapping consumption and labels the result `CPU package
(RAPL)`. This affects readable RAPL configurations, including root `thermo sensors`; the default
unprivileged daemon's root-only RAPL restriction usually hides it.

**Verified experiment:** Created readable top-level zones named `package-0` and `psys`. Their energy
deltas represented 50 W and 75 W over one second. `Rapl::read()` returned CPU-package **125 W** and
no extra readings.

**Fix (minimal):** Classify package zones by their semantic name/domain, not just hierarchy depth.
Sum only CPU-package zones and expose `psys` separately with its platform scope. Retain the existing
unavailable behavior for unreadable counters.

**Test:** Add a RAPL fixture with package-0, package-1, psys and child zones. Assert that CPU power is
the sum of the two packages, psys is a separate reading, child energy is not counted twice, and
wrap/baseline/permission behavior still passes.

## Checked and fine

- The normal remote trigger passes no daemon-controlled URL, key, argument or executable to root;
  root never reads the request's contents. Its state/cache/store are outside the daemon-writable
  tree. Ordinary installed ownership/modes support that boundary. Finding 4 concerns opt-out
  enforcement, not unsigned-package execution.
- Envelope signatures are checked before interpreting manifest fields; Linux product/platform,
  package, architecture, build/version rules and size caps are enforced. Package bytes/control
  fields are checked before dpkg and retained bytes are rehashed on use. Root system commands use
  absolute paths, cleared environments and null stdin; curl suppresses user configuration and
  restricts transport/redirects to HTTPS. Damaged rollback bytes are rejected before execution;
  finding 1 concerns proceeding without a usable rollback package.
- Shared policy updates use a cross-process lock and keep the maximum stale-feed floor. The
  transaction journal's ordinary forward/undo paths and explicit recovery pass the existing
  tests. Findings 2 and 3 concern how Linux launches recovery and finalizes policy around them.
- Packaging stages root-owned executables/keys, declares the update configuration as a conffile,
  creates an unprivileged service user, and uses fixed maintainer-script commands. Purge's recursive
  removal does not traverse nested symlinks. Daemon hardening grants no capabilities or sudo path.
  Bare-metal enforcement of all systemd sandbox settings was not independently tested.
- The Linux daemon uses the unchanged share server: TLS 1.3, private/local-address checks including
  mapped IPv4, auth/session/frame/rate limits and hub-wide update throttling. Identity/token files
  use the existing checked-handle private-file code. The inspected live TLS key was 0600 under
  0700 sharing/identity directories.
- Ordinary private-data CLI dispatch drops supplementary groups, gid and all uid slots before
  opening the daemon's data. The installed unprivileged refusal codes match the Linux CLI contract.
- Process starttime is converted from ticks to Unix microseconds; CPU deltas use the measured
  interval, guest time is not added twice, and PID reuse receives a new identity. Missing hwmon
  inputs are skipped, temperatures/power use the expected milli-/micro-unit conversions, and the
  normal collector fixtures/HostModel validators pass. Findings 5–7 cover the observed exceptions.
- Compared the old `adapter.rs` directly with `thermo_core::host`: the behavioral addition is the
  `amdgpu` power-source recognition; the rest is module qualification, formatting and fixture/test
  relocation. Existing Windows source names retain their mapping. Windows disks initialize the
  new optional `physical_name` to `None`, preserving `PhysicalDriveN` mapping. The moved HostModel
  tests pass. No Windows runtime test or GUI interop session was performed in this review.

**Counts: 4 P1, 3 P2.**
