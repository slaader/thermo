# Phase 4 — Thermo for Linux, headless v1

Status: **implemented and verified on the test container, committed; review rounds 1–4 fixed** (see
"Round 1 fixes" … "Round 4 fixes" at the end; the table below is the original
phase result, each round's section has its own numbers) on the worktree branch
`t3/linux-headless-deb` (base `main` at `cb8c47f`, Release 0.17.1 build 120). Not pushed, not tagged,
nothing published or uploaded; the real feed and the production keys were never used. Version and
build are unchanged (no release in this phase).

| Check | Result |
| --- | --- |
| Mac: `cargo test --no-fail-fast --workspace` (incl. the Tauri app), `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all --check` | **287 pass**, clean, clean |
| Debian 13 container (native): same, workspace minus `thermo-app` (Tauri needs webkit2gtk) | **264 pass**, clean, clean |
| Linux update simulation `Tools/test-update-sim-linux.sh` (container, normal user) | **12/12** cases (8 crash points inside one), ~100 s, no process left behind |
| Publisher test `Tools/test-publish-linux-release.sh` (Mac) | **20/20** |
| Swift `ThermoCore` decodes + validates what the Linux daemon sent (`Tools/gen-wire-fixtures.sh --verify`) | **5/5** (SharedSnapshot, 3 Readings, MinuteRow) |
| lintian on the `.deb` | clean (one documented override) |
| Real install, purge, reinstall, remote and CLI update N→N+1, rollback, quarantine (container) | pass (below) |

New tests: 24 unit tests (Linux collector 16 with a fixture tree shaped like the test container,
Linux manifest 3, thermo-linux 5), the 12-case simulation, the 20-case publisher test; `HostModel`'s 9
tests moved with it; CLI tests adjusted for Linux (`update` on Linux uses an empty simulation root,
unsupported-command wording).

## What was built

| Piece | Where |
| --- | --- |
| Linux collector (`Collector` impl) | `ports/crates/thermo-sys/src/linux/` — `parse`, `topology`, `hwmon`, `gpu`, `power`, `disks`, `collector` (cfg(unix): fixture-tested on the Mac too) |
| `HostModel` (samples → `SharedSnapshot`, history bins, readings ring, minute files, pull API) | moved from `app/src-tauri/src/adapter.rs` to `ports/crates/thermo-core/src/host.rs` (the app re-exports it; behaviour unchanged, `power_source` learnt `amdgpu`) |
| Daemon `thermod` | `ports/crates/thermo-linux/src/daemon.rs`, `bin/thermod.rs` |
| Linux updater | `ports/crates/thermo-linux/src/update/` on the shared `thermo_service::update::txn` |
| Linux manifest | `ports/crates/thermo-wire/src/updates_linux.rs`, `thermo_core::update::{open_linux, verify_deb}` |
| CLI on Linux | `ports/crates/thermo-cli/src/linux.rs` (routing via `System::linux_host()`; fakes keep the Windows paths) |
| https feeds on Linux | `thermo_service::update::fetch` → `/usr/bin/curl -q`, cleared env, https-only redirects |
| Packaging | `ports/installer/linux/` (`build-deb.sh`, units, sysusers, maintainer scripts, `update.conf`, lintian override) |
| Release tooling | `Tools/publish-linux-release.sh`, `Tools/test-publish-linux-release.sh`, `Tools/test-update-sim-linux.sh` |
| Docs | `Docs/LINUX-INSTALL.md` (new), `Docs/UPDATES.md` "Linux", `Docs/CLI.md` "Linux", README platform row, CHANGELOG `[Unreleased]`, `Docs/PORTS.md` |

## Design

### One daemon, one unprivileged user

Headless means there is no per-user app: the Windows split (privileged collector service + per-user
app that builds snapshots and shares) collapses into one process, `thermod`, run by systemd as the
dedicated system user **`thermo`** (`systemd-sysusers`, no shell). It runs the collector, `HostModel`,
the minute history and the TLS share server (`thermo-share`, unchanged) and writes
`/run/thermo/status.json` every 2 s. A dedicated user rather than `DynamicUser=`: the CLI (as root)
must create files the daemon owns (accounts), and the remote-update trigger file needs a stable owner.

Sampling is **adaptive**: 1 Hz while nobody watches live, 4 Hz (sensors 250 ms) as soon as an
authenticated viewer subscribes at 250 ms (`ShareSource::demand_changed`), back to 1 Hz when it stops.
`sampleHz` in the snapshot says which. Publishing follows the app's rule (every sample while live,
otherwise the first 24 and one per 30 s).

### Privilege of every reading

Every source is a world-readable file; nothing needs a capability.

| Reading | Source | Readable by `thermo`? |
| --- | --- | --- |
| Per-core load | `/proc/stat` (USER_HZ ticks; busy = user+nice+system+irq+softirq; steal is neither busy nor idle) | yes |
| Processes: CPU, memory, name, user | `/proc/<pid>/stat` (+`statm`; `cmdline` once per process for names `comm` truncates; `status` Uid once) | yes for every process (default `hidepid=0`; the unit does **not** set `ProtectProc=invisible`) |
| Process exe path | `readlink /proc/<pid>/exe` | only the daemon's own processes (needs ptrace access) — `None` otherwise, never guessed |
| Process birth | boot time (`btime` if it agrees with `CLOCK_REALTIME−CLOCK_BOOTTIME` ±2 s, else the clock difference) + `starttime`/USER_HZ, Unix µs | yes |
| Memory | `/proc/meminfo` (used = total − MemAvailable; cached = Cached+Buffers+SReclaimable−Shmem; swap; Zswap) | yes |
| Disks | `/proc/self/mountinfo` + `statvfs`; model via `/sys/dev/block/M:m` | yes (`ProtectHome=read-only`, not `yes`, so a separate `/home` is still seen) |
| Temperatures, fans | `/sys/class/hwmon/*` (0444) | yes |
| GPU busy, VRAM, GTT | `/sys/class/drm/card*/device/gpu_busy_percent`, `mem_info_*`, `gpu_metrics` header | yes (amdgpu) |
| GPU power (discrete amdgpu) | hwmon `power1_average`/`power1_input` | yes |
| CPU package power (RAPL) | `/sys/class/powercap/intel-rapl:*/energy_uj` | **no**: 0400 root since Linux 5.10 (PLATYPUS, CVE-2020-8694). Reported as unavailable with that reason; Thermo does not loosen the mitigation |
| Host model, board | `/sys/class/dmi/id/{sys_vendor,product_name,board_*}` | yes |

### Unit hardening (`thermo.service`)

`User=thermo`, `NoNewPrivileges`, empty `CapabilityBoundingSet`/`AmbientCapabilities`,
`ProtectSystem=strict` (writable only `StateDirectory=thermo` 0750 and `RuntimeDirectory=thermo` 0755),
`ProtectHome=read-only`, `PrivateTmp`, `PrivateDevices`, `DevicePolicy=closed`,
`ProtectKernelTunables/Modules/Logs`, `ProtectControlGroups`, `ProtectClock`, `ProtectHostname`,
`RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6`, `RestrictNamespaces`, `RestrictRealtime`,
`RestrictSUIDSGID`, `LockPersonality`, `MemoryDenyWriteExecute`, `RemoveIPC`, `KeyringMode=private`,
`SystemCallArchitectures=native`, `SystemCallFilter=@system-service ~@privileged @resources`,
`UMask=0077`. `systemd-analyze security thermo.service`: **2.0 OK**. Kept on purpose: all of `/proc`
(processes of every user), network. In the Incus test container the manager's drop-in
`zzz-lxc-service.conf` relaxes `NoNewPrivileges`, `ProtectKernelTunables` and `ProtectControlGroups`;
on a real host the unit applies as written (not verified on bare metal).

### Root and the update path

* `sudo thermo update` runs the transaction in the calling root process (no detached coordinator),
  shielded from SIGHUP/SIGINT/SIGTERM; non-root → exit 11 before anything changes.
* Remote "update" from another computer: the **daemon never gets root**. It checks the feed itself
  (unprivileged) and, only for an installable newer build, writes `/var/lib/thermo/update-request`.
  `thermo-update.path` (`PathChanged=`, `TriggerLimitBurst=3`/60 s) starts the root oneshot
  `thermo-update.service` = `/usr/bin/thermo update apply --unattended`, which uses only the system
  feed and the package's keys and never reads the request file. A path unit instead of the polkit
  rule suggested in the brief: equally narrow (one fixed unit, fixed arguments), no polkitd
  dependency, no D-Bus permission for the daemon.
* Nothing user-writable is executed as root: absolute system binaries (`/usr/bin/dpkg`,
  `dpkg-deb`, `dpkg-query`, `systemctl`, `curl`) with a cleared environment; the package is the root
  store's verified copy (re-verified before every use: size, SHA-256, `Package/Version/Architecture`);
  the keys file must be root-owned and not group/other-writable.

### Readings coverage vs Mac and Windows

| Value | Mac | Windows | Linux v1 |
| --- | --- | --- | --- |
| Per-core load | yes | yes | yes (`/proc/stat`; in a container: the CPUs lxcfs shows) |
| Per-core breakdown by app (trace) | ktrace, on demand | ETW CSwitch, on demand | **no** (counters only, `traceCapability: noSource`); eBPF later |
| Core groups | P/E clusters | CCD (L3) | CCD (L3 `shared_cpu_list`), Intel hybrid P/E, else one group |
| Processes CPU / memory | yes | yes (cycles) | yes (ticks, 10 ms resolution; memory = resident − shared ≈ RssAnon) |
| GPU busy | yes | yes (PDH) | amdgpu only |
| GPU per process | estimate | PDH | **no** (DRM fdinfo needs ptrace access) |
| GPU memory | unified | dedicated/shared | VRAM + GTT (amdgpu) |
| Memory, swap | yes, pressure | yes, no pressure | yes, no pressure level (Linux PSI not mapped yet) |
| Disks + temperature | yes | yes (NVMe) | yes (NVMe and SATA via hwmon, bound to their block device) |
| CPU temperature | SMC | PawnIO only | k10temp Tctl / coretemp package / cpu_thermal |
| GPU temperatures | SMC | ADL/NVML | amdgpu edge/junction/mem |
| DRAM temperature | — | — | spd5118/jc42 (`SensorKind::Dram`, local only) |
| Fans | SMC | ADL/NVML | any hwmon `fan*_input` |
| CPU power | powermetrics | RAPL (PDH/PawnIO) | RAPL **only if readable** (not on ≥ 5.10 as non-root) |
| GPU power | powermetrics | ADL/NVML | discrete amdgpu; APU PPT shown as "APU package", never as GPU |
| Thermal state | yes | no | no |
| `HostInfo.os` | "Version …" | "Windows 11 …" | `PRETTY_NAME` ("Debian GNU/Linux 13 (trixie)"; "(Linux)" appended if absent) → Macs classify it as Linux |
| Remote quit (`signal`) | yes | being added | **not served** |

## Live evidence (Debian 13 trixie container `thermo-debian`, Ryzen 9 7900, 4 of 24 CPUs, 2026-11-13)

* **Topology**: lxcfs shows `cpu0 cpu6 cpu11 cpu21`; dense ids 0–3 grouped from each CPU's L3 list:
  `CCD 0 [0]`, `CCD 1 [1,2,3]`. Model `Micro-Star International Co., Ltd. MS-7D73` (DMI).
* **Sensors read** (15): k10temp Tctl/Tccd1/Tccd2, amdgpu edge, NVMe composite + sensors for
  `nvme0n1` and `nvme1n1`, spd5118 DIMM, drivetemp for `sda`–`sdd`, two NIC PHY sensors. No gaps.
* **Ground truth**: a busy loop pinned with `taskset -c 6` showed in a remote viewer's snapshot as
  core 1 = 100 % (others 4–20 %), the loop's `sh` first in the counter-based top processes; CPU
  temperature 77.5 °C = raw k10temp `temp1_input` 77500; memory total 4 GiB = `/proc/meminfo`; pid 1's
  birth matches `ps -o lstart` (11:38:55).
* **Power**: CPU unavailable (RAPL root-only), GPU unavailable (APU), "APU package (PPT)" 21–53 W.
* **Overhead** (`/proc/<pid>/stat` utime+stime of the installed service): **0.217 %** of one core
  over 120 s idle (1 Hz); **0.783 %** over 60 s with a live 4 Hz viewer streaming to the Mac; RSS
  5.3 MB, 5 threads; `systemctl status`: 2.8 MB memory.
* **Package**: `thermo_0.17.1-120_amd64.deb` 2.09 MB, `Depends: libc6 (>= 2.34), systemd, curl`
  (glibc 2.39 refs are WEAK: `pidfd_spawnp`, `pidfd_getpid`). Install → `thermo.service` active as
  uid 988, `thermo-update.path` active/waiting, `thermo doctor` all ok except "no accounts" and the
  informational firewall line.
* **Interop from this Mac** (user's apps untouched): the Mac's own `thermo` 0.17.0 (Swift):
  `hosts login 192.168.50.218 --username macview` → exit 3 with the fingerprint, then `--accept-pin …
  --test` → `Connected thermo-debian 65A969BF-… (test, not saved)`. Rust `thermo` with a scratch
  `THERMO_CONFIG_ROOT`: login + `hosts test --seconds 12` → 44 snapshots at **4.01 Hz**, 0 errors,
  3.8 KB each, core-history reply; `hosts pull-test` → 89 readings, a minute row, disks, no gaps or
  sequence breaks; `samples --host` table. The dumped snapshot, readings and minute row pass the Swift
  decoder + validator.
* **Real update N→N+1** (throwaway key `CTKDgoULKy4nn1y+R7320uljVK93E3CqJnSgP4Ub/ZY=` built into both
  test packages; feed published by `Tools/publish-linux-release.sh --dry-run` in a throwaway clone,
  served as `file:///srv/thermo-feed/linux/`): `thermo update check` → exit 10; a **remote** `update`
  from the Mac (`thermo-share` example `mac_interop --update`) → `started`; `thermo-update.service`
  seeded build 120 into the store, verified and installed 121 with dpkg, health check passed, committed
  — 12:41:02 → 12:41:10. Then `sudo thermo update rollback --yes` → `restored` 120, 121 quarantined;
  `sudo thermo update` → `nothing_to_do` (quarantined); `--allow-quarantined` → `installed` 121.
  Non-root `thermo update rollback` → exit 11, nothing changed. A first remote attempt with the feed
  under `/home/dev` was answered `failed: … Permission denied` — correct: the unprivileged daemon cannot
  read a private home directory; production feeds are https.
* **Purge**: `apt purge thermo` removed `/var/lib/thermo`, `/var/lib/thermo-update`, `/run/thermo`,
  `/etc/thermo`, the binaries, the units and the user/group; port 49286 closed. Reinstall: new user,
  new identity, `doctor` green.

## Findings during the work

1. **Ignored signals survive `exec`** (found by the simulation): the transaction ignores
   SIGHUP/SIGINT/SIGTERM so a dropped SSH session cannot kill dpkg; a daemon the simulated "systemd"
   started inherited that and could not be stopped by the next restart (an early simulation run left
   such daemons behind in the container; they were killed with SIGKILL by their exact command line).
   Simulated daemons now get default dispositions, are killed if they ignore SIGTERM, and a recorded
   pid is signalled only while its command line still names its simulation root. The real daemon is
   started by systemd and never inherits them. dpkg and its maintainer scripts do inherit the ignored
   SIGHUP/SIGINT/SIGTERM — intended.
2. **lxcfs**: `/proc/stat`, `/proc/meminfo`, `/proc/uptime` and `/sys/devices/system/cpu` are
   virtualized in the container (4 CPUs, 4 GiB) while sysfs topology, hwmon and DMI are the host's. The
   collector measures what `/proc/stat` lists and groups those CPUs by their own L3 lists. `btime` was
   not virtualized here; the clock cross-check covers containers where it is.
3. **glibc floor**: a naive `objdump -T` scan said 2.39; the 2.39 version needs are WEAK, so the
   package depends on 2.34 (computed from non-weak `readelf -V` needs).

## Open items

* **Not verified**: bare-metal Debian/Ubuntu (only the Incus container, whose drop-in relaxes three
  hardening options); Ubuntu at all; Debian 12 (the package was built on Debian 13 — build releases on
  the oldest supported distribution); an https feed on Linux (only `file://` was exercised; the curl
  path is unit-free); a discrete amdgpu (GPU power), coretemp/Intel hybrid groups, NVIDIA, SuperIO fans;
  the Mac **app's** view of the Linux host (only the Mac CLI and the Swift decoder were used, to leave
  the user's app untouched); Home Hub itself polling the host (the Home Hub-style pull test passed).
* **Later phases**: desktop GUI (Tauri + AppIndicator tray); per-core breakdown by app via eBPF
  `sched_switch` in a small root helper started on demand; per-process GPU (DRM fdinfo, needs ptrace
  access); NVIDIA via NVML; Linux memory pressure (PSI) on the wire; arm64 packages
  (`build-deb.sh` warns); automatic scheduled updates (a timer; today only CLI and remote requests).
* `signal` (remote quit) is not handled by the Linux daemon. When the parallel Windows work adds it to
  `thermo-wire`/`thermo-share`, the share server's default must answer it as unsupported for Linux
  (no handler is registered here), and Macs/Windows must not offer it for hosts classified as Linux.
* Purge removes the `thermo` user and group (the brief asked for a clean purge; Debian convention
  usually keeps system users).
* The `Maintainer` field defaults to `Thermo developers <thermo@example.org>` (`THERMO_DEB_MAINTAINER`
  overrides it).
* The test container keeps the dev package (build 120, throwaway update key) installed with the account
  `macview`; `/srv/thermo-feed` and `~/debs` hold the test feed and packages.

## Round 1 fixes

Review: `Reports/ports/review-phase4-linux-sol.md` (Codex GPT-6.1 Sol, 4 P1 + 3 P2, cherry-picked as
`f39160b`). All seven findings were accepted; none is disputed. Each fix follows the review-round
convention: a regression test that failed before the fix (run and observed failing first), the
minimal source fix, and `Docs/UPDATES.md` (Linux) / `Docs/LINUX-INSTALL.md` / `CHANGELOG.md`
`[Unreleased]` in the same commit.

| # | Finding | Test (failed before the fix: observed) | Fix | Commit |
| --- | --- | --- | --- | --- |
| 1 P1 | Repairing a damaged rollback cache kept the damaged bytes | sim **"damaged rollback cache is repaired before an update"** (seed 100, damage it, unhealthy 102 → must roll back, exit 13). Before: `rollback_incomplete` 16, 102 left installed, "stored package of build 100 was modified". Unit `update::store::tests::put_replaces_a_damaged_entry_with_the_verified_download` | `Store::put` keeps an entry only if its **bytes** verify, otherwise replaces it atomically (aside → rename in → remove); `seed()` re-verifies the retained package before the update counts as rollback-safe | `77404bd` |
| 2 P1 | No automatic recovery of an interrupted update | sim **"interrupted update recovered by the boot/failure entry point, not a manual call"**: crash after `install` and after `undo-install`, new daemon and new CLI both unlaunchable; runs the shipped `thermo-update-recover.service`'s own `ExecStart` when its conditions hold. Before: the remote request answered `upToDate`; no runner or marker existed | Before changing anything: root-owned copy of the CLI at `/var/lib/thermo-update/bin/thermo-recover` + durable `recovery-needed` marker (cleared only when terminal and policy saved). New `thermo-update-recover.service` (`update _recover`: lock, wait for dpkg, recover only) started by `thermo-update-recover.timer` (boot + every 5 min) and by `OnFailure=` of `thermo-update.service`. A pending journal makes a remote request answer `busy` and trigger the root side, which recovers first | `ac512fe` |
| 3 P1 | A terminal journal could lose its quarantine | sim **"terminal journal keeps its quarantine (crash or failed policy write)"**: Linux-only hooks `crash-after:policy` (after a failed-health undo and after a manual rollback) and `fail:policy-write`. Before: 101 offered as `available` after the crash | The last journal's terminal policy is applied again (idempotent, under the policy lock; in memory for unprivileged readers) before every offer evaluation, at recovery and before a rollback; `finish()` reports a failed write, which blocks a new transaction until the policy can be saved | `39fd2ca` |
| 4 P1 | An unreadable remote-update opt-out enabled remote installs | sim **"remote opt-out fails closed (unreadable/invalid conf), unattended honours it"**: unreadable (0000), oversized, non-UTF-8, invalid value; `--unattended` with readable `remote-updates = no`; manual apply. Before: unreadable opt-out answered `started` and wrote the trigger. Unit `update::config::tests::settings_from_a_simulation_root` | Absent file = defaults; present but unreadable/unparsable (incl. a value that is neither yes nor no) = `config_problem`, remote updates refused with the reason; `apply --unattended` enforces `remote-updates` as root; manual apply unaffected; `thermo doctor` check | `5821f71` |
| 5 P2 | Offlining one CPU suppressed every CPU reading | `thermo-sys linux::collector::tests::cpu_offline_and_online_rebuild_the_topology` (0,6,11,21 → 0,11,21 → back), `thermo-linux daemon::tests::cpu_set_change_reaches_the_model`. Before: no topology change reported, model kept 2 cores | The collector rebuilds the topology for the CPUs `/proc/stat` lists, re-baselines (no zero-filling) and reports the change; the daemon passes it to `HostModel` (new session); `HostModel::set_topology` also resets when the groups change at an equal count | `d05e9d9` |
| 6 P2 | Process names/details stale across `exec()` | `thermo-sys linux::collector::tests::exec_refreshes_name_and_details_but_keeps_identity` (comm `sh` → `database`, exe link changed, details enabled later). Before: `exe` stayed `None` once details were enabled (and, per the review's reproduction, the name stayed `sh`) | Name and executable refresh when `comm` changes; user = owner of `/proc/<pid>` (effective uid, one `stat` per process per scan); details fetched when enabled later; identity and CPU baseline unchanged. Limitation: an `exec` of a binary with the same 15-character `comm` and the same owner is not detected until the process restarts | `c2c37b8` |
| 7 P2 | RAPL `psys` counted as CPU-package power | `thermo-sys linux::power::tests::psys_and_children_are_not_cpu_package_power` (package-0 50 W, package-1 30 W, psys 75 W, child core 10 W). Before: 155 W "CPU package" | Package zones = top level **and** named `package-N`; `psys` ("RAPL psys (platform)") and child zones are extra readings | `bf201af` |
| — | Example name collision after the merge | `cargo build --examples` no longer warns | thermo-linux's example is now `linux-update-sim` (`Tools/test-update-sim-linux.sh` updated) | `2eec49b` |

Also in `ac512fe`: the simulation's `Case` stops its daemon on drop, so a case that fails early
leaves no process behind. An earlier pre-fix run had left four such fixture daemons in the
container; they were killed by their exact simulation-root command line.

### Round 1 verification (2026-11-13)

* Mac: `cargo test --no-fail-fast --workspace` **292 pass** (287 + 5 new), clippy `-D warnings`
  and `cargo fmt --check` clean; `Tools/test-publish-linux-release.sh` **20/20**.
* Container (native, workspace minus `thermo-app`): `cargo fmt --check` and clippy `-D warnings`
  clean, **269 tests pass** (264 + 5); `cargo build --examples` without the name-collision warning;
  `Tools/test-update-sim-linux.sh` **16/16** (12 + 4 new cases), no simulated daemon left behind.
* Final container state: purged (the new timer and service, the runner, `/var/lib/thermo-update`,
  `/etc/thermo` and the user removed), the round-1 package 0.17.1-120 (throwaway update key)
  installed fresh with the default `update.conf`, `thermo doctor` 13 ok (warnings: no account
  before `macview` was added again; firewall not checked); the Mac's Swift `thermo hosts login
  --test` connects.
* Packages 120 and 121 rebuilt from the fixed tree (`--dev`, throwaway key), lintian clean, 120
  reinstalled: `thermo-update-recover.timer` enabled and active; idle overhead unchanged at
  **0.217 %** of one core, 5.1 MB RSS (the per-process `stat` of finding 6 is not measurable).
* **Real interrupted update, timer only**: `sudo thermo update` 120 → 121 killed with SIGKILL right
  after dpkg installed 121 (phase `installed`). dpkg listed 121, the marker existed, and the runner
  was the 120 CLI (different from the installed 121 one). Nothing was invoked by hand. At 13:40:10 the
  timer started `thermo-update-recover.service`, which ran `thermo-recover update _recover`: undo,
  dpkg reinstalled 120, health check passed, `aborted`, marker cleared, unit "Deactivated
  successfully".
* **Real interrupted update, remote**: the same kill (phase `started`), then `update` from the Mac
  (`mac_interop --update`). The 121 daemon answered `busy` ("an interrupted update is being
  recovered first"); `thermo-update.service` recovered (undo to 120) and then installed 121 cleanly
  (13:40:43 → 13:41:00).
* **Real opt-out**: `/etc/thermo/update.conf` made 0600 → the Mac's `update` got `disabled`
  ("…: Permission denied (os error 13); remote updates are refused until it is readable and valid");
  no trigger written; `thermo doctor` FAIL for update.conf; restored to 0644.
* `systemd-analyze verify` of `thermo-update-recover.service` notes that its `ExecStart` binary does
  not exist on a host that has never updated. This is expected: the runner is created before the
  first update, and `ConditionFileIsExecutable=` skips the unit until then (the journal shows "skipped,
  unmet condition").

## Round 2 fixes

Review: `Reports/ports/review-phase4-linux-round2-sol.md` (cherry-picked as `6bd9140`): findings 1, 3,
4, 5 and 7 closed; 2 and 6 partially closed; new 8 (P1), 9–11 (P2). All accepted; none disputed.
Finding 2's remaining gaps are exactly 8, 9 and 11, so those three commits close it. Every test
below was run before its fix and failed as described.

| # | Finding | Test (observed failing first) | Fix | Commit |
| --- | --- | --- | --- | --- |
| 6 rest | An exec that keeps `comm` stays invisible | `thermo-sys linux::collector::tests::exec_with_the_same_comm_refreshes_exe_and_name` (15-byte-prefix names A→B, same basename in another directory, unreadable link with a changed command line). Before: exe stayed `/opt/a/abcdefghijklmno_A` | A readable executable link is compared every scan (only the daemon's own processes; others are not readable anyway); name and details are read again at least every 10 s (bounded); identity and CPU baseline unchanged | `03b750e` |
| 10 | A same-count CPU replacement mixed histories | `thermo-linux daemon::tests::cpu_replacement_with_the_same_count_starts_over` (`[0,1]→[0,2]` single group; `[0,2]→[1,2]` same groups across two L3 clusters). Before: session unchanged | `HostModel::replace_topology` always starts over (session, rolling ledger, counter window, bins); the daemon uses it on every change of the measured CPU set | `d3c7dfe` |
| 11 | An invalid feed blocked recovery | sim **"recovery does not need a valid feed (default or update.conf)"**: crash after install, then an `http://` feed in the package default or `update.conf`; the retained runner must restore 100, an ordinary check must still reject the feed. Before: runner exit 2 | An invalid feed from a file is recorded (`feed_problem`, feed unset): check/apply/remote refuse with exit 2 and the reason, doctor fails it; recovery never needs a feed. An invalid `--feed` stays a usage error | `51fdae7` |
| 9 | An orphan marker kept remote updates busy | sim **"orphan recovery marker cleared; corrupt journal keeps it"** (hook `crash-after:marker` on a fresh install; the runner run twice; corrupt and unreadable journals). Before: entry point exit 1 every time, marker kept, remote `busy` | No journal file = nothing was changed (a transaction writes its journal before any effect): recovery clears the marker (and an inert registration). A journal that exists but cannot be read keeps the marker: `recovery_failed` (16), pending, updates blocked (fail closed) | `288aca0` |
| 8 | Removal/downgrade deleted the recovery units | sim **"recovery survives the package's removal (downgrade fallback) and reboot"** (the rollback target refuses the downgrade; crash right after the uninstall fallback removed the CLI and daemon; boot from the units in the root's `/etc/systemd/system`), and the boot case now reads those generated units. Before: no refusal path / "the recovery service is not registered" | The updater owns the units: `/etc/systemd/system/thermo-recover.{service,timer}` + `timers.target.wants` link, written before the marker (daemon-reload, timer started), removed with it; the package ships none (postinst drops round-1 enablement). The updater's dpkg runs carry `THERMO_UPDATE_TRANSACTION=1`; `prerm remove` cancels a pending recovery only for a deliberate removal, under the update lock (`flock`, journal set aside as `journal.cancelled.json`); purge removes everything | `d826206` |

### Round 2 verification (2026-11-13)

* Mac: `cargo test --no-fail-fast --workspace` **294 pass**, clippy `-D warnings` and fmt clean;
  `Tools/test-publish-linux-release.sh` **20/20**.
* Container: fmt, clippy clean, **271 tests pass**; `Tools/test-update-sim-linux.sh` **19/19** (16 + 3
  new), no simulated daemon left; final package lintian clean.
* **Real, removal + reboot (finding 8):** a test-fixture build of 0.17.1-120 whose `preinst`
  refuses a downgrade, as the rollback target. `sudo thermo update rollback --yes` from 121: dpkg
  refused ("thermo test fixture: refusing the downgrade"), the transaction ran `dpkg --remove`, and
  I SIGKILLed it right after. dpkg `rc`, no `/usr/bin/thermo`, but
  `/etc/systemd/system/thermo-recover.{service,timer}` present, the timer enabled and active,
  marker and runner present. Rebooted the container at 14:25:27. At 14:26:40 (`OnBootSec`)
  `thermo-recover.service` reinstalled 121 from the root store, passed the health check, finished
  `aborted`, and removed its units.
  - An earlier run of the same test rebooted only 6 s after the kill. The 14:20 timer tick had
    already started a recovery; the shutdown stopped `thermo.service` during its health check,
    the shutdown waited for it (≈ 60 s), and the next boot finished it ("attempt 2"). Correct
    behaviour, documented.
* **Real, deliberate removal (finding 8):** a rollback killed after the refused install (journal
  pending, units present), then `sudo apt-get remove thermo`. Marker gone, journal moved to
  `journal.cancelled.json`, units and timer gone; still removed (`rc`) after the next 5-minute
  tick (the recovery unit was skipped, its condition unmet). Purge afterwards removed
  `/var/lib/thermo-update`, `/etc/thermo` and the units.
* **Real, timer only:** `sudo thermo update` 120→121 killed during its health check. At the next
  tick the timer's recovery undid it through the refusal → `undo-uninstall` (`dpkg --remove`) →
  `undo-install-2` path; the updater-owned units survived that removal and were removed only at
  the end.
* **Real, remote:** the same kill, then `update` from the Mac. The daemon answered `busy` ("an
  interrupted update is being recovered first"); the root oneshot recovered, then installed 121.
* Final container state: purged, then the final round-2 package 0.17.1-120 (throwaway update key)
  installed fresh with the default `update.conf`; no test feed; `thermo.service` and
  `thermo-update.path` active; no recovery units; `thermo doctor` 14 ok (firewall not checked);
  account `macview` re-added and the Mac's Swift `thermo hosts login --test` connects. Idle
  overhead **0.225 %** of one core, 4.0 MB RSS.

## Round 3 fixes

Review: `Reports/ports/review-phase4-linux-round3-sol.md` (cherry-picked as `5d0d421`): 6, 9, 10
and 11 closed; 2 and 8 partially closed; new 12 (P1), 13–15 (P2). As asked, before patching I
evaluated the proposed simplification: **it holds, and it was adopted**. Findings 13 and 15 are
closed by removing the code they were about, 14 and the rest of 8 by a rule that no longer depends
on maintainer scripts, and 12 is answered with "no released predecessor". All accepted; none
disputed.

### Why the simplification holds

* **dpkg installs a lower version with a plain `dpkg -i`.** Its `downgrade` force is on by default
  (`dpkg --force-help` marks it `[*]`); dpkg only warns. A downgrade can be refused only by a
  maintainer script of one of the two packages. Thermo's scripts are `prerm`, `postinst` and
  `postrm`, and they succeed in every upgrade and downgrade branch (`prerm upgrade|failed-upgrade`,
  `postrm upgrade|failed-upgrade|abort-upgrade`, `postinst abort-upgrade`; a new test runs each
  one). There is no `preinst`, and `build-deb.sh` now refuses to build one. In round 2 the only
  refusal ever seen came from a test-fixture `preinst`.
* **A failed or killed `dpkg -i` never leaves "not installed".** It leaves half-installed,
  unpacked or half-configured (`iH`, `iU`, `iF`), or an installed but wrong version. That was
  observed for real below (`iHR` and `iFR` after SIGKILL). So once the updater's own `dpkg --remove`
  fallback is gone, the updater can never produce `not installed` or `rc` itself. Those states can
  only come from a deliberate removal, and dpkg's state alone tells the two cases apart.
* What a flag or a lock was compensating for, "was this removal ours?", therefore no longer needs
  an answer. `prerm` keeps only a best-effort early disarm, and correctness does not depend on it.

### What was removed and what was added

| | Removed | Added |
| --- | --- | --- |
| `52d28af` | The Linux uninstall + reinstall downgrade fallback: `LinuxEffects::uninstall` ran `dpkg --remove`; it now only returns an error. The simulation's downgrade-refusal hook. | `Effects::uninstall_fallback()` in the shared transaction (default true for the Windows MSI; false on Linux). `verify()` refuses a lower-build target that ships a `preinst`, journaled, before dpkg runs. `build-deb.sh` refuses a `preinst`. New `tests/packaging.rs`. |
| `148ba5f` | `THERMO_UPDATE_TRANSACTION` (`layout::TRANSACTION_ENV`) on the updater's dpkg runs. `prerm`'s cancellation under `flock -w 1200` with the flag exemption. The round-1 migration lines in `postinst`/`postrm`. The sim case "recovery survives the package's removal (downgrade fallback)", whose premise is gone. | `PackageState`/`classify`/`dpkg_state` and the recovery rule: `Removed` cancels (`cancel_after_removal`: the journal becomes `journal.cancelled.json`, the marker and units are removed, the result is `cancelled`, nothing is reinstalled). `Unfinished` and a wrong version are restored; `Unknown` stays pending. `install()` refuses a removed package. `prerm remove` gets a best-effort disarm with no flag and no lock. The docs say pre-release builds must be purged. |
| `146daa1` | — | `cancel_if_removed`: the same rule runs again when an update, rollback or recovery returns unfinished, so a removal made **while** it ran cancels it in that run (found by the real checks; see 15). |

### Per finding

| # | Finding | Test (observed failing first) | Why it is closed | Commit |
| --- | --- | --- | --- | --- |
| 13 P2 | An inherited flag bypassed cancellation | Sim **"deliberate removal with a pending update stays removed (rc and purged)"**. Before (against `52d28af`, same harness): the recovery reinstalled. Real **T2**: `apt-get remove` with the flag unset, `0`, `1` and `yes` → stays removed. | **By removal.** No code reads the flag any more. Cancellation is decided by the recovery from dpkg's state, which no environment, sudo policy, wrapper or hook can change. | `148ba5f` |
| 14 P2 | Removal after a rollback to an older package | Sim **"rollback to an older package, then removal: stays removed"**. Before: reinstalled. Real **T3**: the actual round-2 package (env/flock `prerm`) as the rollback target, with `THERMO_UPDATE_TRANSACTION=1`. | **The rule no longer depends on whose scripts run.** The retained runner (the CLI that started the transaction) reads dpkg's state; an older `prerm` that cleans up nothing changes nothing. | `148ba5f` |
| 15 P2 | A lock failure let removal succeed while armed | Sim **"removal under update-lock contention stays removed"**. Before: reinstalled. New sim case **"removal while an update or its recovery runs is cancelled by that run"**. Before (against `148ba5f`): `rollback_incomplete`, journal pending. Real **T4** (lock held during `apt remove`) and **T5** (active recovery). | **By removal.** `prerm` has no lock, so there is nothing to fail; correctness lies in the recovery. A held update lock only defers the recovery: it answers `nothing_to_do`, and the next tick cancels. An active run that the removal interrupts cancels itself (`146daa1`). | `148ba5f`, `146daa1` |
| 8 rest P1 | Removal/downgrade inside a transaction | Sim **"rollback target with a preinst is refused, journaled, dpkg untouched"**. Before: restored through the uninstall fallback. `tests/packaging.rs`: no `preinst`, and the version-change branches succeed. | **There is no self-removal any more.** A downgrade is a plain `dpkg -i`. A target that could refuse it is refused before dpkg runs. | `52d28af` |
| 2 rest P1 | Recovery across the first update into the fix | (see 12) | Its remaining gap was exactly 12. | — |
| 12 P1 | Upgrading from the previous updater loses its registration | None. This is a documentation answer, as agreed. | **No released predecessor.** Thermo for Linux has never been released. The only packages with the older recovery layouts are development builds. `Docs/LINUX-INSTALL.md` ("Pre-release builds") says to purge them (`sudo apt purge thermo`) before installing the first public package; there is no migration. The test container was purged and reinstalled (below). | `148ba5f` |

The reviewer asked for a case covering a sudo- or wrapper-preserved environment for 13. Real T2 ran
`apt-get remove` under sudo through `env THERMO_UPDATE_TRANSACTION=<v>`, i.e. a wrapper-provided
environment. The sim cannot model a maintainer script's environment, so its cases run the
recovery with the `prerm`'s cleanup lost, which is the worst case for any flag value.

### Round 3 verification (2026-11-13)

* Mac: `cargo test --no-fail-fast --workspace` **297 pass** (294 + 3: `update::effects::tests::dpkg_states_classify_for_recovery` and the two in `tests/packaging.rs`); clippy `-D warnings` and fmt
  clean. `Tools/test-publish-linux-release.sh` **20/20**.
* Container: fmt and clippy clean, **274 tests pass** (271 + 3), `Tools/test-update-sim-linux.sh`
  **24/24** (19, with round 2's uninstall-fallback case replaced, plus 5 new), no simulated daemon left, final package lintian clean. Cargo 1.100 in the
  container prints a manifest warning for the `publish = false` in `[workspace.package]` that is
  already on `main`; it is not a lint.
* **Real, interrupted at several dpkg states, then reboot or timer (no manual call).** A test
  fixture 121 whose `preinst upgrade` and `postinst configure` each sleep 6 s was used, so that a
  SIGKILL of the whole `sudo thermo update` process group lands in a chosen dpkg state.
  - **T1a `iH`** (half-installed, `iHR 0.17.1-120`): rebooted at 15:17:29. At 15:18:45 the boot
    recovery (`thermo-recover.service`) ran `dpkg -i` of 120, the health check passed, and it
    finished `aborted`. Result: `ii 0.17.1-120`, daemon 120, units removed.
  - **T1b `iF`** (half-configured, `iFR`): killed at 15:20:23. The 15:25 timer tick (15:25:04)
    restored 120 (`aborted`).
  - **T1c installed wrong version** (`ii 0.18.0-121`, killed during its health check, phase
    `started`): rebooted immediately. The boot recovery at 15:28:29 restored 120.
* **Real, `apt remove` with a pending update (T2, T4).** Each run: a fresh 120, then an update
  killed during the health check (`ii 0.18.0-121`, journal, marker and units present). Then
  `sudo env THERMO_UPDATE_TRANSACTION=<v> apt-get remove -y thermo` for unset (`env -u`), `0`, `1`
  and `yes`. Every time: exit 0 within 4–5 s, `rc`, and `prerm` set the journal aside and removed
  the marker and units.
  - To test the rule itself, with the `prerm` cleanup lost (as with an older package's `prerm`),
    the pending journal, marker and units were put back and the timer was started. **Unset**: the
    timer started the recovery, which reported `cancelled` ("the package was removed (dpkg state
    rc: removal requested) while the Install 120 → 121 was unfinished").
  - **`0`**: cancelled.
  - **`1` with the update lock held by another process during `apt remove` (T4)**: the removal
    completed in 4 s, so `prerm` does not wait on the lock. The first recovery answered
    `nothing_to_do` (lock held). The next 5-minute tick (15:35:09) reported `cancelled`.
  - **`yes`**: `prerm`'s disarm alone; nothing armed afterwards.
  - Always: no `/usr/bin/thermo`, daemon stopped, nothing reinstalled.
* **Real, finding 14 (T3).** A feed whose 120 is the round-2 package (env-exempt `flock` `prerm`):
  - The round-3 120 updated to round-3 121 (healthy). Then `sudo thermo update rollback --yes` to
    the retained round-2 120 was killed during its health check: `ii 0.17.1-120` with the old
    scripts, a pending `rollback`, the marker, the units, and the runner = the round-3 121 CLI.
  - `sudo env THERMO_UPDATE_TRANSACTION=1 apt-get remove -y thermo`: the old `prerm` skipped its
    cancellation, leaving the journal, marker, units and active timer.
  - The 15:40 tick (15:40:24) reported `cancelled` ("Rollback 121 → 120"). Still `rc`, nothing
    armed.
* **Real, removal during an active recovery (T5).** Found by this verification and fixed in
  `146daa1`.
  - *Before* (`148ba5f` packages): an update was killed during its health check, then
    `thermo-recover.service` was started. At 15:47:05 its undo had reinstalled 120 and started
    the daemon, and `apt-get remove` ran (exit 0, `rc`). The recovery's health check failed
    60 s later: `rollback_incomplete`, the unit failed.
  - It had written `journal.json` back as pending (`undo_started`) after `prerm` had set it aside
    and removed the marker and units. Nothing would recover it, but when 121 was then installed by
    hand, `sudo thermo update status` "recovered" it to 120.
  - *After* (final `146daa1` package, same sequence): `apt-get remove` at 16:01:30, exit 0, `rc`.
    When the recovery's health check failed (16:02:30), the same run applied the rule:
    `cancelled` ("the package was removed (dpkg state rc: removal requested) while the Install
    120 → 121 was unfinished"), and the unit was "Deactivated successfully".
  - No `journal.json` was written back, the marker and units were gone, and `last-run` reads
    `cancelled`, not pending. 121 installed by hand afterwards stays 121 through `sudo thermo
    update status`.
* Final container state (finding 12's answer applied to the test box):
  - **Purged** (`/var/lib/thermo-update`, `/etc/thermo`, the units, the user; nothing of the
    development layouts left), and the test feeds `/srv/feedA` and `/srv/feedB` removed.
  - The final round-3 package 0.17.1-120 (`146daa1`, throwaway update key, `~/debs-final`) is
    installed fresh with the default `update.conf`. `thermo.service` and `thermo-update.path` are
    active, and there are no recovery units.
  - `thermo doctor`: 14 ok (firewall not checked). Account `macview` re-added; the Mac's Swift
    `thermo hosts login --test` connects. Idle overhead **0.225 %** of one core, 4.0 MB RSS.

### Residual limits (not fixed; for the next review)

* After a removal during a health check, that check keeps polling until its deadline (60 s in
  a recovery) before the run cancels. This is correct, only slow.
* `install()` reads dpkg's state and then runs `dpkg -i`; these are two steps. `dpkg -i` refuses
  to start while apt holds dpkg's frontend lock, so a removal could slip between them only by
  starting **and** finishing inside that gap of milliseconds. Closing even that would mean holding
  `/var/lib/dpkg/lock-frontend` around both, with `DPKG_FRONTEND_LOCKED=1` for the child, as apt
  does. That is not done, to keep the simplification simple.

## Round 4 fixes

Review: `Reports/ports/review-phase4-linux-round4-sol.md` (final round, cherry-picked as `dcc040e`):
0 P1, 2 P2. Findings 2, 8, 13, 14 and 15 closed; 12 closed by first-release scope. New: 16 and 17.
Both were accepted and fixed in the standard, minimal way that was asked for:
* dpkg's frontend lock is taken before the state check and held through `dpkg -i`;
* every later decision that could reinstall, roll back or commit acts only while the installed
  package is still exactly what this run installed.

| # | Finding | Test (observed failing first) | Fix | Commit |
| --- | --- | --- | --- | --- |
| 16 P2 | A removal between the state check and dpkg's lock acquisition is reinstalled | New sim case **"removal racing an install: serialized by dpkg's frontend lock, never reinstalled"**. A sim-only test barrier holds the run right before its "dpkg" (after its state check), and the harness takes the root's `lock-frontend` as apt does. Four races: install first (update/remove, recovery/purge) and removal first (update/purge, recovery/remove). Before (the barrier added to the round-3 code, no lock yet): **all four failed**. Install-first: removal done in the gap, then reinstalled. Removal-first: the run never waited. Real, before: reinstalled (below). | `FrontendLock`: the classic fcntl write lock on `/var/lib/dpkg/lock-frontend`, as apt takes it. It is acquired **before** the state is read and held until dpkg exits; dpkg runs with `DPKG_FRONTEND_LOCKED=1` (dpkg(1)). It waits up to 300 s for another package operation. `dpkg_busy()` never opens the file while it is held, because closing any descriptor would release a POSIX record lock. | `d14a2e3` |
| 17 P2 | A removal during health polling is forgotten when the administrator reinstalls promptly | New sim case **"removal and a prompt reinstall during a health check cancel the run"**. Variants: the update's health check with another build seen by a poll (the reviewer's reproduction); the same build reinstalled before the next poll; the recovery's health check with another build. Before (`d14a2e3`), each failed: `rolled_back` over 102, `installed` (it committed the administrator's reinstall), `rollback_incomplete` (journal written back). New shared unit test `txn::tests::a_superseded_run_is_cancelled_without_undo_commit_or_policy`. Real, before: rolled back, quarantined, "recovered" (below). | **The marker** `ownership.json` is written under the lock right before each `dpkg -i` and again as soon as dpkg exits. It holds dpkg's status and version plus the identity (inode, modification and change times, size) of dpkg's file list `/var/lib/dpkg/info/thermo.list`. dpkg writes that file anew on every unpack, even of the identical package (verified), and deletes it on removal. A run acts only while the package is exactly what it started from (no dpkg yet) or what its last `dpkg -i` left; if that dpkg died with the run, an unfinished state or the build before or being installed also counts. **Shared hook** `Effects::superseded` (Windows: always `None`) is checked after the health check, before an undo, after a failed undo install or undo health check, before the commit and when a recovery starts. A superseded run ends terminal **`cancelled`**: no undo, no commit, nothing installed over the package, and `apply_policy` changes nothing. Linux: `install()` re-checks under the lock; health polling stops at once; `run.rs` sets the cancelled journal aside and removes the marker, units and ownership record. The round-3 removed-state pre-check is now this same rule. | `e974fe8`, `6b7de8f` |

`6b7de8f` comes from the package's own lintian run. `thermod` had reached the file-list `stat` through
`installed()` and got `uses-dpkg-database-directly`. The daemon and `dpkg_state()` now use
`dpkg-query` only. The identity read (metadata, never content) lives in the updater's snapshot
alone, and the CLI's existing documented override explains it. The identity also gained the change
time: control files keep the archive's mtime, so for them only the inode changes, and inodes can
be reused. The file list is written with the current time.

The partial-state sim case now writes what a `dpkg -i` killed together with its run leaves: the
unfinished status, and an ownership record without the state after dpkg. Before, it set only the
status, which would now be read as someone else's change.

### Round 4 verification (2026-11-13)

Builds and sims ran in the container with `CARGO_BUILD_JOBS=2` and a disk-backed `TMPDIR`. Its
`/tmp` is tmpfs, which counts against the 4 GiB limit that the review's run hit. Peak use was
well under the limit.

* Mac: `cargo test --no-fail-fast --workspace` **298 pass** (297 + the shared `txn` test); clippy `-D warnings` and fmt clean;
  `Tools/test-publish-linux-release.sh` **20/20**.
* Container: fmt and clippy clean, **275 tests pass** (274 + 1), `Tools/test-update-sim-linux.sh`
  **26/26** (24 + 2 new cases), no simulated daemon left. The final package is lintian clean.
* **Real races on dpkg, with a deterministic barrier.** For these checks only, `/usr/bin/dpkg` was
  diverted (`dpkg-divert --local --rename`) to a wrapper that holds a `dpkg -i` while
  `/run/thermo-hold-dpkg` exists. That is the moment after the updater's state check and before dpkg
  starts and could take a lock, as in the review. Everything else passed straight through. The
  diversion was removed afterwards; `dpkg --verify dpkg` and `dpkg --audit` are clean. "Before" =
  the round-3 package (`146daa1`); "after" = the round-4 package. Each run started from a fresh
  120, updating to the slow 121 fixture of a `file://` feed.
  - **16, install first.** *Before*: with the updater's `dpkg -i` held, nobody held
    `lock-frontend`, and `apt-get remove` succeeded ("Removing thermo (0.17.1-120)"). Released,
    the updater's dpkg installed 121 again: "installed — build 121 (0.18.0) installed and
    healthy". **The removal was undone.**
    *After*:
    - `lock-frontend` was held by "pid 37418 (thermo)". `apt-get remove` returned exit 100: "E:
      Could not get lock /var/lib/dpkg/lock-frontend. It is held by process 37418 (thermo)".
    - `apt-get -o DPkg::Lock::Timeout=300 remove` waited. The barrier was released at 17:07:59,
      and the updater's install finished and released the lock.
    - apt then removed 0.18.0-121 (17:08:20). The update's health check stopped at once
      ("health: stopped: the package was removed (dpkg state rc: removal requested)"), result
      `cancelled` (exit 1).
    - Final: `rc`, journal set aside, nothing armed.
  - **16, removal first** (after). A holder took `lock-frontend` the way apt does (fcntl). The
    update logged "waiting for dpkg's frontend lock (another package operation is running)". The
    holder ran `DPKG_FRONTEND_LOCKED=1 dpkg -r thermo` (exit 0) and released. The update was
    `cancelled` with **0** installs, leaving `rc 0.17.1-120`.
* **Real, removal and a prompt reinstall during a health check (17).**
  - **Update; the administrator removes 121 and installs a 120.** *Before*: `rolled_back` (exit 13,
    "build 121 failed its health check: dpkg reports 0.17.1 (build 120); restored build 120"). 121
    was **quarantined** "failed its health check", and `journal.json` was written back. *After*:
    `cancelled`; the administrator's 120 untouched; quarantine empty; no journal; a later
    `thermo update status` changes nothing.
  - **Recovery** (update killed during its health check, `thermo-recover.service` started; during
    its undo's health check the administrator removes 120 and installs a 121). *Before*:
    `rollback_incomplete`, with a pending `journal.json` written back without a marker. A later
    `thermo update status` "Recovering an interrupted Install 120 → 121" then **reinstalled 120 over
    the administrator's 121**. *After*: `cancelled`; the administrator's 121 stays, also through a
    later status.
  - **The same version reinstalled, no removal** (`dpkg -i` of another 0.18.0-121 build during
    the update's health check; dpkg status and version are identical before and after). *Before*:
    "installed — build 121 (0.18.0) installed and healthy", claiming the administrator's reinstall
    as its own. *After*: `cancelled` ("the package was changed by another package operation (dpkg:
    ii 0.18.0-121)"): the new file list was noticed. (`apt-get install ./x.deb` of the installed
    version does nothing, "already the newest version"; an explicit reinstall is `dpkg -i` or
    `apt-get install --reinstall`.)
* Final container state:
  - Purged, with no development layout left. The test feed `/srv/feedA` and the dpkg diversion
    are removed.
  - The final round-4 package 0.17.1-120 (`6b7de8f` code, throwaway update key, `~/debs-r4`) is
    installed fresh with the default `update.conf`. `thermo.service` and `thermo-update.path` are
    active, and there are no recovery units.
  - `thermo doctor`: 14 ok (firewall not checked). Account `macview` re-added; the Mac's Swift
    `thermo hosts login --test` connects. Idle overhead **0.225 %** of one core, 4.1 MB RSS.

### Residual limits (documented, not fixed)

* If a run is killed in the moment between its dpkg finishing and the "after" record being
  written (still under the lock), and someone then installs exactly the build it was installing
  (or the one before) before the recovery runs, the recovery takes that install for its own.
* A cancelled run changes no policy. A build whose health check genuinely failed before an
  administrator's removal is therefore not quarantined, and may be offered again.
* The updater waits up to 300 s for dpkg's frontend lock. If the lock is still held, the step
  fails: a forward install is aborted, and an undo stays pending and is retried.
