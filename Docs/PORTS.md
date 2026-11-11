# Thermo for Windows and Linux — architecture and plan

Status: **working plan, 2026-11-11.** Branch `feat/windows`, worktree `~/git/thermo-windows`.
The Mac app (Swift, `Sources/`) is the reference implementation. The Windows and Linux builds are a
port of it, not a different product: the same features, the same wire protocol, the same CLI tree,
exit codes, update trust model and the same look (dark rounded cards, purple CPU, teal GPU).

## Goals

1. **Interoperability first.** A Windows Thermo is a host the Mac app can add (`Přidat hostitele` /
   `thermo hosts login`), view live, and update via *Update all Macs*; Home Hub v2 can poll it with the
   existing `samples` / `minutes` / `disks` pull API on TLS port **49286** without any hub change.
   A Windows Thermo can in turn add and view Macs.
2. **Feature parity** with the Mac app (list below), with honest "unavailable" states where Windows has
   no verified source — exactly the Mac rule: never substitute a guess for a measurement.
3. **One repo, three installers**, built on GitHub Actions and published to GitHub Releases
   ([GITHUB-DISTRIBUTION.md](GITHUB-DISTRIBUTION.md)).

## Technology decision

| Layer | Choice | Why |
| --- | --- | --- |
| Core, collectors, service, CLI | **Rust** (stable, MSVC on Windows, GNU on Linux) | One codebase for Windows and Linux; small static binaries; first-class Win32 access via Microsoft's `windows` crate; no runtime to install; low overhead matters (the Mac targets a few % of one core). |
| TLS | `rustls` with the **`ring`** provider | TLS 1.3 only, matches the Mac's pinned self-signed P-256 certificate; `ring` avoids the cmake/NASM build of aws-lc on Windows. |
| GUI | **Tauri 2** + a framework-free TypeScript/Vite front end | System tray, windows, single-instance, autostart and MSI/NSIS/deb/rpm/AppImage bundling in one tool, on both Windows and Linux. WebView2 ships with Windows 11. The webview is created only while a window is open; tray icons are rendered natively in Rust (`tiny-skia`) so a closed window costs no webview. Tauri's own updater is **not** used — Thermo keeps its own signed-envelope updater. |
| Dependencies | Few, pinned, `Cargo.lock` and `package-lock.json` committed | The Mac build has zero external packages; the port cannot, so each crate must earn its place. No telemetry or analytics crates. |

The Mac app stays Swift and is not rewritten. Shared behaviour is kept in sync by **golden fixtures**:
JSON produced by the Swift encoder (`Tests/Fixtures/wire/*.json`) that the Rust decoder must accept and
re-encode equivalently, plus a live interop test against a real Mac.

## Layout

```
ports/                              Cargo workspace (Windows + Linux)
  crates/thermo-wire/               wire types = serde mirror of Sources/ThermoCore/{Models,Readings,…}.swift,
                                    FrameCodec (4-byte big-endian length + JSON, 1 MiB cap), validate()
  crates/thermo-core/               platform-neutral logic: rolling windows 1/5/10/30 s, 10 s history columns,
                                    1 s samples ring + minute files (Home Hub), accounts (PBKDF2-SHA256 as
                                    AccountCrypto), tokens + throttle, update envelope/manifest verification
                                    (Ed25519), trace-on-demand state, formatting, CZ/EN strings
  crates/thermo-share/              TLS 1.3 share server + client (port 49286, pin = SHA-256 of the cert DER,
                                    private/local addresses only), login, subscribe 250/30000/0 ms, pull API,
                                    remote "update" request
  crates/thermo-sys/                Collector trait + platform back ends:
    src/windows/                    per-core + per-process CPU, memory, disks, GPU engines (PDH), ETW
                                    CSwitch scheduler attribution, sensors, power
    src/linux/                      /proc, sched tracepoints (perf/eBPF), hwmon, amdgpu/nvidia (later phase)
  crates/thermo-service/            privileged collector = Mac's thermo-agent + thermo-trace + power daemon.
                                    Windows: service `ThermoCollector` (LocalSystem). Linux: systemd unit.
                                    Talks to the per-user app over a named pipe / UNIX socket restricted to
                                    the authorised user's SID / UID; on-demand trace start/stop (0.13 rule).
  crates/thermo-cli/                `thermo` — same command tree, flags, output and exit codes as Docs/CLI.md
  app/                              Tauri 2 app (src-tauri + ui/): tray, flyout, main window, settings,
                                    hosts, accounts & devices, update UI
  installer/                        WiX fragments / NSIS hooks (service install), Linux packaging metadata
```

## Platform mapping (Windows)

| Mac feature | Mac source | Windows source | Notes |
| --- | --- | --- | --- |
| Per-core load 4/2/1 Hz | `host_processor_info` | `NtQuerySystemInformation(SystemProcessorPerformanceInformation)` (idle/kernel/user per logical CPU) | Core groups from `GetLogicalProcessorInformationEx` (CCD / SMT siblings); Ryzen 9 5900X = 2 CCDs × 6 cores × 2 threads. |
| Per-core breakdown by app (exact) | `thermo-trace` ktrace | **ETW kernel `CSwitch`** (system trace provider, `SYSTEM_TRACE_CONTROL_GUID`, Win11 system loggers) in the service; 250 ms frames; on demand only | Same accounting rules: idle, system (PID 4/DPCs/ISRs), unassigned; nothing double counted. DPC/ISR events optional. |
| Per-process CPU, memory | `proc_pid_rusage` | `NtQuerySystemInformation(SystemProcessInformation)` (CPU times, working set / private bytes) | Service sees all users. "Memory" = private working set, like Task Manager. |
| GPU total + per process | IOKit / driver queue-time estimate | PDH `GPU Engine(*)\Utilization Percentage` per `pid_*_engtype_*`, `GPU Adapter Memory`, `GPU Process Memory` | Windows has a verified per-process GPU source — better than the Mac estimate; label it accordingly. |
| Memory, pressure, swap | `host_statistics64` | `GlobalMemoryStatusEx`, `GetPerformanceInfo`, commit charge, page file usage, compressed memory (PDH `Memory\Compressed…` where present) | |
| Disks | `statfs` | `GetDiskFreeSpaceExW` per fixed volume; NVMe temperature via `IOCTL_STORAGE_QUERY_PROPERTY` (`StorageDeviceTemperatureProperty`) | |
| Temperatures | SMC | GPU: AMD ADL (`atiadlxx.dll`, PMLog: edge/hotspot/memory, fan RPM, power) and NVIDIA NVML when present; disks: NVMe; **CPU: only via PawnIO** (signed driver used by LibreHardwareMonitor) when the user has installed it — otherwise "unavailable", never a guess. ACPI thermal zones are absent on the test PC. | CPU temperature needs a kernel driver on Ryzen. Installing PawnIO is the user's decision. |
| Power (CPU/GPU) | `powermetrics` | GPU: ADL/NVML board power. CPU: PDH `Energy Meter(*)` (RAPL) if exposed, else PawnIO RAPL MSR, else unavailable | |
| Thermal state | `ProcessInfo.thermalState` | none native → derived bands are **not** shown as OS state; field omitted | |
| Fans | SMC | GPU fan via ADL/NVML; chassis/CPU fans need SuperIO (PawnIO) — later | |
| Menu bar: 5 temp bars, CPU/GPU ring, all-cores graph | `NSStatusItem` ×3 | three notification-area icons (each 32×32 @ DPI), rendered in Rust; click opens the flyout (= popover) above the tray | Windows tray icons are square, so the all-cores graph packs 24 columns at 1 px + gaps; tooltip has the numbers. |
| Main window, cards, process table, focus, core detail, rolling 1/5/10/30 s, 10 s history | SwiftUI | Tauri window, same layout and strings | Mica backdrop for the glass look (`glassDisabled` opt-out kept). |
| Widgets | WidgetKit | **Windows 11 Widgets Board** needs a packaged (MSIX) app with identity and an Adaptive Cards provider — **later phase**; until then a pinnable compact always-on-top mini window | |
| Multi-host, accounts, devices, sharing | ShareHub | `thermo-share`, config in `%APPDATA%\Thermo\Sharing` (ACL = user only), same files and JSON | |
| Add host via SSH | ssh + askpass + bootstrap | Windows has OpenSSH client; adding a **Mac** from Windows works the same (account login needs no SSH). Bootstrapping a remote **Windows** host = later | |
| Login item | LaunchAgent | HKCU `Run` key (Tauri autostart) | |
| Updates | signed envelope + `thermo-update-root` | same envelope + Ed25519 keys; the **service** is the root-installer equivalent: it copies the downloaded MSI into a SYSTEM-only directory, verifies SHA-256 and signature there, then runs `msiexec` — nothing user-writable runs as SYSTEM | Keys in `%ProgramFiles%\Thermo\keys` (admin-only). Feed on GitHub Releases. |
| CLI | `thermo` | `thermo.exe` on PATH (installer adds it) | Same exit codes; `update` codes 11/17 map to "service missing / not running". |

Linux mapping (later phase): `/proc/stat`, `/proc/<pid>/stat`, `sched:sched_switch` via perf_event or
eBPF (root, on demand), hwmon (`k10temp`, `amdgpu`, `nvme`), RAPL powercap, systemd unit +
`AppIndicator` tray.

## Phases

| Phase | Content | Exit criteria |
| --- | --- | --- |
| **1 Foundation** | workspace; `thermo-wire` with Swift golden fixtures; `thermo-core` accounts/rolling/history; `thermo-share` server + client; Windows collectors (counters, processes, GPU, memory, disks, sensors that exist); ETW scheduler prototype; Tauri app skeleton with tray icons + main window on mock and live data | builds on the Windows PC; unit tests green on Mac + Windows; a Rust client logs in to a Rust server; Windows numbers sane vs Task Manager |
| **2 Parity** | service + named pipe + on-demand trace; full UI (cards, table, focus, core detail, settings, hosts, accounts & devices, CZ/EN); CLI; minute files + pull API; interop with the Macs and Home Hub | Mac app adds the Windows PC and shows it live; Windows app shows the Macs; Home Hub polls the PC |
| **3 Ship** | MSI (service + CLI + app), updater (service-side install, rollback, health check), update simulation for Windows, GitHub Actions for all three platforms, release feed on GitHub | clean review round; update sim green; install/upgrade/rollback verified on the PC |
| **4 Extras** | Windows 11 Widgets Board (MSIX), PawnIO CPU temps/fans, Linux collectors, remote Windows bootstrap | per item |

Each phase ends with a review by GPT-6.1 Sol (high) and follows the review-round convention in
AGENTS.md (finding → test → fix → docs).

## Test machine

`ssh windows` (192.168.50.28, DESKTOP-P9D6A8S, user `sgdov`, Windows 11 Pro 26200, Ryzen 9 5900X 12C/24T,
Radeon RX 6900 XT, 64 GB). Build directory on the PC: `D:\thermo-dev\<agent>` — copy the tree with
`git archive` / `tar` over ssh; never edit sources on the PC. Toolchain there: rustup (MSVC), VS 2022 Build
Tools + Windows 11 SDK, Node LTS, Git.
