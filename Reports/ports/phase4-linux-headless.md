# Phase 4 — Thermo for Linux, headless v1

Status: **implemented and verified on the test container, committed** on the worktree branch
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
