# Phase 1 — Windows data collection (thermo-sys, thermo-service)

Date: 2026-11-11 · Branch `feat/windows` · Worktree `~/git/thermo-windows` · Not committed (coordinator commits).
Scope: `ports/crates/thermo-sys`, `ports/crates/thermo-service`. Nothing else edited; root `ports/Cargo.toml`
untouched (dependencies are declared per crate, like the other phase-1 crates). Test PC: `ssh windows`
(Windows 11 Pro 25H2, build 26200.9974, Ryzen 9 5900X 12C/24T, RX 6900 XT, 64 GB, 3 NVMe), build in
`D:\thermo-dev\sys\ports`. No driver, service, firewall rule or system setting was installed or changed;
every ETW session started was stopped (`logman query -ets` shows no `Thermo*` session at the end).

## Result

| Check | macOS (aarch64) | Windows 11 (x86_64-pc-windows-msvc) |
| --- | --- | --- |
| `cargo test -p thermo-sys -p thermo-service` | **36 passed** (31 + 5) — after review round 1: **54** (42 + 12) | **36 passed** — after review round 1: **59** (43 + 16) |
| `cargo clippy … --all-targets -- -D warnings` | clean (OS-neutral code) | clean (incl. all Win32 code) |
| `cargo fmt --check` (default rustfmt) | clean | — |
| `cargo build --release` (bins + examples) | — (Windows-only bins print "Windows only") | ok |
| Pinned-thread attribution | — | **99.9997 %** of the pinned CPU to the pinned pid (CCD0 and CCD1) |
| Counter numbers vs `Get-Counter`/`typeperf` | — | CPU, GPU, memory match (table below) |
| Service `--console` + pipe client, ACL tests | — | pass (4 Hz frames, trace frames, allow/deny) |

## What was built

### thermo-sys — platform-neutral (compiles and is tested on every OS)
| Module | Contents |
| --- | --- |
| `model` | `HostTopology` (model, board, CPU, OS, logical CPUs, `LogicalCpu{group, number, core, smt_siblings, efficiency_class, l3_domain}`, `CoreGroup{name, kind, ids, physical_cores, l3_bytes}` ≈ Mac `CoreGroupInfo`), `CpuTimes`, `CoreLoad`/`CpuLoad`, `ProcessInfo` (pid, **birth = creation time in Unix µs**, same unit as Mac `OwnerIdentity.birth`, name, exe, user, cumulative CPU, cycle CPU, private WS/WS/commit), `GpuSection/GpuAdapter/GpuProcess`, `Memory`, `Disk`, `Sensor{id,label,kind,celsius,source}`, `SensorGap{kind,label,reason}`, `Fan`, `Power{cpu,gpu: Avail<PowerReading>}`, `Sample`, `SampleOptions`, **`Collector` trait**, trace frames (`TraceFrame/TraceOwner/TraceShare`, `OwnerKind` application/system/idle/interrupt/dpc/unassigned). Missing data is `None` or `Avail::Unavailable(reason)` — never a number. |
| `trace::accounting` | `Accountant`: per-CPU, per-frame (250 ms) accounting of switch/interval/lost events into owners; DPC/ISR as overlays (nested intervals arrive innermost first); frame closing rule for per-CPU-ordered, globally unordered real-time streams; owner reclamation (`collect_owners`); `check_frame` invariant. |
| `trace::attribution` | `Attributor`: decoded `Event`s → thread/process identity → `Accountant`, with a `Kernel` trait for live lookups (fake in tests). Seeded from the pre-start snapshot; caches invalidated on any loss; Process End retires records (500 ms grace) and unreferenced owners are reclaimed. |
| `trace::payload` | Decoders for MOF kernel payloads: CSwitch, Thread_TypeGroup1, Process_TypeGroup1 v3/v4 (SID skipping, 32/64-bit), DPC/ISR `InitialTime`; provider GUIDs/opcodes. |
| `ntinfo` | Byte-level decoders: `SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION`, `SYSTEM_PROCESS_INFORMATION` + thread array (pointer-relative image names, bounds-checked), `SYSTEM_PAGEFILE_INFORMATION`, `GetLogicalProcessorInformationEx` → dense ids, SMT siblings, CCD groups; `cpu_load` (no value on counter regressions/zero intervals). |
| `gpu` | PDH instance-name parsers (`pid_*_luid_*_phys_*_eng_*_engtype_*`, adapter/process memory) and the Task-Manager aggregation. |
| `sensors` | `STORAGE_DEVICE_DESCRIPTOR`, `STORAGE_TEMPERATURE_DATA_DESCRIPTOR`, `VOLUME_DISK_EXTENTS`, ADL PMLog table + sensor-index map. |
| `pacing` | Deadline pacer (`start + k·period`, skips rather than bursts) with measured interval/lateness distributions. |

Unit tests (31 in phase 1, 42 after review round 1): frame accounting (single/multi CPU, before-first-switch, silent CPU closed by slack,
discontinuity → unassigned, lost events → unassigned not idle, DPC/ISR carve-out, late events never rewrite
closed time, pre-origin events, first-switch attribution, fuzz of 8 interleaved streams × 2000 switches;
review round 1: nested ISR-in-DPC incl. across a frame boundary, nested-interval fuzz with exact totals,
loss semantics, owner-id reuse), attribution (TID reuse after an RT loss / a session-counter loss, 30 000-process
churn with bounded owners, reordered switches of an ended process),
payloads, NT structures (incl. out-of-range pointer rejection), topology of a synthetic 5900X, PDH names,
GPU formula, storage descriptors, PMLog, pacing.

### thermo-sys — Windows back end (`src/windows/`, `windows` 0.62)
| Module | Source used |
| --- | --- |
| `nt`, `topology` | `NtQuerySystemInformation` (classes 5, 8, 18; per-group `NtQuerySystemInformationEx` path for > 64 CPUs), `GetLogicalProcessorInformationEx(RelationAll)`, registry (CPU/BIOS/CurrentVersion), `RtlGetVersion` |
| `process` | delta per `(pid, birth)`; exe (`QueryFullProcessImageNameW`) and user (token → `LookupAccountSidW`) once per new process, after verifying the creation time (PID-reuse guard); CPU % from **process cycle time** (TSC-calibrated) |
| `counters` | one long-lived PDH query per sample: memory page lists, pool sizes, `\Energy Meter(*)\Power` (RAPL), thermal zones |
| `gpu` | long-lived PDH query: `GPU Engine(*)\Utilization Percentage`, `GPU Adapter Memory`, `GPU Process Memory`; DXGI for names/LUID/memory sizes |
| `adl` | `atiadlxx.dll` loaded from **System32 only** (`LOAD_LIBRARY_SEARCH_SYSTEM32`), ADL2 + `ADL2_New_QueryPMLogData_Get` (OD8), OverdriveN fallback |
| `nvml` | `nvml.dll` (System32 only), v2 entry points; fails cleanly here |
| `d3dkmt` | `KMTQAITYPE_ADAPTERPERFDATA` (the WDDM source of Task Manager's GPU temperature) — cross-check + vendor-neutral fallback |
| `disks` | fixed volumes (`GetDiskFreeSpaceExW`, `GetVolumeInformationW`), volume → physical disk (`IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`), model/bus and NVMe temperature (`IOCTL_STORAGE_QUERY_PROPERTY`, `StorageDeviceTemperatureProperty`) on its own 5 s thread |
| `cputemp` | detection only: PawnIO service/library, WinRing0, WMI `ROOT\LibreHardwareMonitor` / `ROOT\OpenHardwareMonitor` |
| `trace` | ETW scheduler session (below) |
| `collector` | `WindowsCollector: Collector` — fast parts every sample, slow parts sample-and-hold with their age in `ages_ms` |

Binaries/examples: `thermo-probe` (one JSON document, `--watch`, `--bench`, `--trace`), `examples/pinload`
(pinned busy thread / context-switch storm), `examples/gpuload` (D3D11 compute load, dev-only D3D features).

### thermo-service (`src/`, `windows-service` 0.8)
`--console` runs the collector + on-demand trace and serves `\\.\pipe\thermo-collector`; without `--console`
it is the SCM entry point of service `ThermoCollector` (never installed in phase 1; refuses to start without
`HKLM\SOFTWARE\Thermo\Collector\AuthorizedUserSid`). Example `pipe-client` stands in for the GUI. Protocol,
trace-demand policy, the pipe-owner policy (`endpoint`) and the overlapped completion discipline (`overlapped`)
are OS-neutral and unit-tested (5 tests in phase 1, 12 after review round 1; plus 4 Windows-only pipe tests).

## Decisions (and why)

1. **ETW system logger, not the NT Kernel Logger.** `EVENT_TRACE_SYSTEM_LOGGER_MODE` (Windows 8+) gives Thermo
   its own named session (`Thermo Scheduler Trace`) with the same SystemTraceProvider events and documented
   MOF payloads. The NT Kernel Logger is a machine-wide singleton that WPR/xperf/Process Explorer also use —
   Thermo would fail or stop someone else's trace. The Win11 "system providers" (SYSTEM_SCHEDULER_PROVIDER)
   would tie us to build ≥ 20348 for no gain. Flags: PROCESS | THREAD | CSWITCH (+ DPC | INTERRUPT with
   `--dpc`). Timestamps raw QPC (`ClientContext = 1` + `PROCESS_TRACE_MODE_RAW_TIMESTAMP`), same clock as the
   counters. CPU = `BufferContext.ProcessorIndex`.
2. **Frame closing on Windows** differs from the Mac's sorted ktrace stream: real-time ETW delivers per-CPU
   buffers ordered per CPU only. A frame closes when every CPU's stream passed its end, or when any event is
   `slack` (350 ms) past it; slack > flush period (explicit `ControlTrace(FLUSH)` every 200 ms) guarantees every
   CPU's earlier events were delivered (FIFO flushes). Measured: **0 late events** in every run, incl. 70 k
   switches/s. A late event would be counted and never rewrite closed time.
3. **Start-up attribution.** A CPU's first CSwitch names `OldThreadId`, the thread that has run since before the
   origin, so `[origin, first switch]` is attributed to it exactly (not Unassigned). To make that happen at once,
   a time-critical thread hops across all CPUs right after the start and once after the first boundary ("kick",
   < 1 ms). Result: unassigned ≤ 0.0003 % of all CPU time; first frame 0.46–0.66 s after `start()`.
   Before: a CPU running one thread without switching (seen: CPU 2 at 100 %) was 100 % unassigned.
4. **Accounting rules** (Docs/SPEC.md): every ns of every CPU goes to exactly one owner; System = threads of
   PID 4; Idle = TID 0; Interrupt/DPC only with `--dpc` (then carved out of the interrupted thread);
   Unassigned = unknown thread, lost events (`RT_LostEvent` class `{6a399ae0-…}` or session `EventsLost`/
   `RealTimeBuffersLost` increase), discontinuity (switched-out TID ≠ the one we believed ran), before the first
   switch. Lost events never become idle. *Review round 1:* a loss has no known position — all thread attribution
   still in open frames becomes Unassigned (closed frames are never rewritten), plus each CPU's time until its next
   switch, and the identity caches are dropped and re-verified from the live kernel. DPC/ISR intervals (reported
   at their end, nested ones first) are overlays that claim only what no inner interval claimed, and a frame closes
   per CPU only on a non-interval event past its end. Owners: `(pid, birth)` seeded from one process+thread snapshot just
   before the start, then Process/Thread Start events; a thread whose start event is still in another CPU's
   buffer is resolved with `OpenThread`/`GetProcessIdOfThread` (1–5 per run).
5. **GPU formula (Task Manager's):** engine = sum over processes of the instance values (processes time-share an
   engine); adapter = **max over its engines**, capped at 100 (engines run in parallel — summing would exceed
   100 % while one saturated engine already means "busy"); total = max over adapters; process "GPU" = max over
   engines of its own value; per engine type = max over that type's engines. The counters are rate counters:
   the first collection is a baseline (no utilisation reported, memory is).
6. **CPU % is time-based**, like the Mac and `\Processor\% Processor Time`. Task Manager shows
   `\Processor Information\% Processor Utility` (scaled by frequency; reads ~4–5 points higher on a boosting
   Ryzen). Thermo must not mix the two.
7. **Process CPU from cycle time.** Windows charges user/kernel time per 15.6 ms clock tick: a bursty process
   reads 0 or double. Process cycle time / calibrated TSC (3700.0 MHz here) agrees with the trace within ~1 %.
   `ProcessInfo.cpu_percent` uses cycles (`cpu_source: "cycles"`), ticks only without a calibrated TSC.
8. **Memory**: `in_use` = total − available − modified (the "In use" segment of Task Manager's composition bar;
   the closest analogue of the Mac "Memory Used"); `cached` = standby + modified; `compressed` = working set of
   "Memory Compression"; commit from `GlobalMemoryStatusEx`; pools from PDH. `GetPerformanceInfo` was dropped: it
   walks every process (~0.5 ms) for totals we do not need.
9. **Process scans default to 1 Hz** (sample-and-hold, real interval) while CPU/memory/power/sensors run at the
   sample rate: the `SystemProcessInformation` call itself costs 2.1–2.5 ms in the kernel (≈ 190 processes,
   ≈ 3000 threads), which at 4 Hz alone is 0.85 % of a core. `processes_every_ms = 250` is available.
10. **Pipe security**: owner `BA` + protected DACL `O:BAD:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x0012008b;;;<user SID>)`
    (owner added in review round 1; clients refuse a pipe not owned by SYSTEM/Administrators and open it with SQOS
    *identification*, so a squatting server can neither pass as the collector nor act as the client); the user gets
    FILE_GENERIC_READ | FILE_WRITE_DATA — **not FILE_APPEND_DATA (= FILE_CREATE_PIPE_INSTANCE)**, so the user can
    never create a server instance and impersonate the collector to an elevated client. First instance with
    `FILE_FLAG_FIRST_PIPE_INSTANCE` (squatting → refused, verified), `PIPE_REJECT_REMOTE_CLIENTS`. A deny ACE for
    NETWORK (S-1-5-2) was tried and **removed**: processes of an OpenSSH session carry that SID, which would break
    the `thermo` CLI over SSH (a Mac workflow). Client identity is logged from the impersonation token.
11. **On-demand trace**: runs while any client sent `trace {on:true}`, stops 15 s (configurable) after the last
    one — the Mac 0.13 rule. A dedicated trace-manager thread starts it within milliseconds of the request.

## Measurements (test PC)

### Collector cost and jitter (`thermo-probe --bench`, 20–30 s, cycle-accurate CPU)
| Rate | CPU (% of one core) | Interval p50 / p99 / max | Lateness p99 | In SPEC band | Working set / private |
| --- | --- | --- | --- | --- | --- |
| 4 Hz (processes 1 Hz, default) | **0.66 %** | 250.08 / 250.28 / 250.33 ms | 0.50 ms | 100 % | 20.3 / 8.7 MiB |
| 4 Hz (processes 4 Hz) | 1.11 % | 250.08 / 250.30 / 250.31 ms | 0.51 ms | 100 % | 20.1 / 8.3 MiB |
| 2 Hz | 0.47 % | 500.14 / 500.37 / 500.37 ms | 0.51 ms | 100 % | 19.9 / 8.1 MiB |
| 1 Hz | 0.38 % | 999.99 / 1000.42 / 1000.42 ms | 0.50 ms | 100 % | 20.0 / 8.5 MiB |

No skipped slots in any run. Per part (mean wall µs): CPU counters 18–31; process snapshot 2 100–2 600 (of which
the kernel call 2 000–2 500); memory + RAPL PDH 500 (spikes to ~1 800); sensors (ADL PMLog + D3DKMT) 550–850;
GPU PDH 290–345 at 1 Hz; volumes 350 every 15 s; NVMe temperature ~24 ms wall every 5 s on its own thread
(drive firmware latency; never delays a sample). JSON of one full sample ≈ 78–90 KB, serialising it ≈ 0.03 % of
a core at 4 Hz. Initialisation 245 ms (225 ms is the first PDH open loading the perf providers).
GetProcessTimes-based self-measurement read 0 % or 5.4 % for the same runs (tick charging), hence cycles.

### Service (`thermo-service --console --stats-every 10`, one pipe client)
| State | CPU (whole service process) | Working set |
| --- | --- | --- |
| 4 Hz subscriber, trace off | 0.59–0.68 % of one core | 20.5 MiB |
| 4 Hz subscriber + trace | 0.74–0.79 % | 24 MiB |
| no subscriber, trace off | 0.035 % | 21 MiB |

Frame arrival at the client: p50 250.0 ms, p99 252–253 ms; sample `interval_ns` p50 250.08 ms. First trace frame
**408 ms** after the client's `trace on`. Linger: trace stopped 3.2 s after the last client left (`--trace-linger 3`).

### ETW scheduler trace (`thermo-probe --trace`)
| Load | Events/s | Trace CPU (probe process, % of one core) | Lost / late / discontinuities | Unassigned |
| --- | --- | --- | --- | --- |
| idle desktop | 3 900–4 600 | 0.15–0.21 % | 0 / 0 / 0 | 0.0000 % |
| idle, `--dpc` (DPC + ISR events) | 4 000 | 0.15 % | 0 / 0 / 0 | 0.0001 % |
| 48-thread context-switch storm | 70 800 | 1.01 % (≈ 140 ns per event) | 0 / 0 / 0 | 0.0002 % |
| storm, `--dpc` | 70 500 | 0.99 % | 0 / 0 / 0 | 0.0000 % |

`StartTraceW` + snapshot + consumer start: 54–66 ms. First frame: 0.46–0.66 s (probe), 0.41 s (service).
Explicit flush 115–240 µs each. Invariant (per CPU shares = 250 000 000 ns exactly) held for every frame of every
run (0 violations; checked in the consumer, in `thermo-probe` and in the pipe client). Crash recovery verified: a
probe killed with `Stop-Process -Force` leaks the session; the next start finds it by name, stops and restarts it.
DPC/ISR on this idle machine are ≈ 0.01 % of CPU time, so `--dpc` stays off by default (without it, DPC/ISR time
is inside the interrupted thread's share — System PID 4 reads ~7 % higher than its cycle counter).

**Attribution validation** (`examples/pinload` pinned with `SetThreadAffinityMask`):
| Test | Result |
| --- | --- |
| one thread pinned to CPU 7, 5 s | CPU 7: pinload **100.0000 %** of 4.75 s (99.99984 %), 0 unassigned |
| CPU 7 (CCD0) and CPU 19 (CCD1) at once, 6 s | 99.9997 % and 99.9999 %; trace 1.0000 cores each vs cycle counters 0.9993 / 0.9982 |

**Per-process trace vs counters** (core-equivalents over the window; idle run unless noted):
| Process | Trace | Cycle counters | Tick counters (user+kernel) |
| --- | --- | --- | --- |
| nordvpn-service.exe | 0.02486 | 0.02481 | 0.02888 |
| lsass.exe | 0.00758 | 0.00765 | 0.00289 |
| MsMpEng.exe | 0.00289 | 0.00360 | 0.00289 |
| thermo-app.exe (GUI agent's build) | 0.00305 | 0.00292 | 0 |
| System (PID 4) | 0.0738 | 0.0680 | 0.0736 |
| pinload storm (70 k switches/s) | 0.525 | 0.497 | 0.534 |

Cycle counters and the trace agree within ~1–2 % for ordinary processes; the trace is higher for System (DPC/ISR
inside its share) and under a switch storm (+5.6 %: the dispatcher path between the CSwitch timestamp and the new
thread's first cycle is charged to the incoming thread). Tick counters are off by up to −60 %/+16 %.

### Comparison with typeperf / Get-Counter (the counters Task Manager reads)
Task Manager's GUI itself was not inspected (headless SSH session); its numbers come from these counters / WDDM.
| Quantity | thermo-probe | Reference | Note |
| --- | --- | --- | --- |
| CPU total, 4 pinned threads | 21.0–22.5 % | `\Processor(_Total)\% Processor Time` 20.9–22.5 % | match |
| same, Task Manager definition | — | `\Processor Information(_Total)\% Processor Utility` 25.8–27.0 % | frequency-scaled, deliberately not used |
| pinned CPUs 3/9/15/21 | 100.0 % each | `\Processor(n)\% Processor Time` 100 % | match |
| pinload process CPU | 100.0 % (100 = one core) | `\Process(pinload)\% Processor Time` 97.4–100.7 % | match |
| GPU, compute load "100 %" | 85.2–85.5 % (3D engine 0) | max engine from `\GPU Engine(*)` 85.2–85.5 % | match (driver gaps between dispatches) |
| GPU, ~50 % duty | 45.2–45.7 % | 45.1–45.6 % | match; per-process value = adapter value |
| available | 55.37 GB | `\Memory\Available Bytes` 55.37 GB | match |
| committed / limit | 7.94 / 77.92 GB | 7.93 / 77.92 GB | match |
| modified / standby / free | 0.061 / 53.48 / 1.885 GB | 0.061 / 53.48 / 1.886 GB | match |
| compressed | 30 MB | Memory Compression WS 32.7 MB | match |
| paged / non-paged pool | 2.10 / 1.165 GB | 2.10 / 1.165 GB | match |
| page files | 14.0 GiB total, 0 used | Win32_PageFileUsage 4 096 + 10 240 MB, 0 | match |
| CPU package power | 38–82 W | `\Energy Meter(RAPL_Package0_PKG)\Power` 36–85 W | same source; `AverageCount64` = ΔEnergy/ΔTime of each collection interval |
| GPU temperature | ADL edge 50 °C | D3DKMT perf data 50 °C (Task Manager's source) | match (also 55 = 55 earlier) |

### Review round 1 (2026-11-11, findings 1–4, 9, 10)
Re-measured on the same PC with `d155d2e` ("base") and the fixed tree ("new") built side by side and run
interleaved (3 rounds for the trace, 2 for the service). The PC was busier than in the phase 1 runs: an idle
trace now sees ~29 500 events/s (was 3 900–4 600), ~100 process exits per 20 s, ~45 threads/s that exit before
resolution (Unassigned 0.18 % in **both** builds), and Defender was scanning freshly built binaries. Absolute
numbers are therefore higher than the tables above for both builds; the differences are what the fixes cost.

| Measurement | base | new | Δ |
| --- | --- | --- | --- |
| trace, idle (≈ 29.5 k ev/s), % of one core | 0.461 / 0.491 / 0.487 | 0.501 / 0.506 / 0.508 | +0.025 pp |
| trace, 48-thread storm (≈ 100 k ev/s) | 1.403 / 1.380 / 1.395 | 1.473 / 1.450 / 1.493 | +0.08 pp (≈ +8 ns/event: 139 → 147 ns) |
| trace, storm `--dpc` (≈ 102 k ev/s) | 1.423 / 1.388 / 1.412 | 1.486 / 1.503 / 1.508 | +0.09 pp |
| collector `--bench 20 --hz 4` (unchanged code) | 1.079 / 1.082 % | 1.096 / 1.030 % | none (noise) |
| service, 4 Hz subscriber, trace off (3 × 10 s windows, 2 runs) | 1.126–1.194 % | 1.143–1.216 % | none |
| service, 4 Hz subscriber + trace | 1.572–1.637 % | 1.581–1.692 % | +0.025 pp |

Every run: 0 lost / 0 late / 0 discontinuities / 0 invariant violations (consumer, probe and pipe client), first
frame 0.46 s (probe), 420 ms (service, from `trace on`). New summary fields per 20 s run: 96–100 processes retired,
92–98 owners reclaimed, 323–329 owners retained (flat across runs); `identity_cache_resets` 0 (no loss occurred).

Pinned attribution (new build; another process can still preempt a pinned thread, so on this busier PC the
remainder is other applications on that CPU, not Unassigned): CPU 7 pinload **99.979 %**, CPU 19 **99.979 %**,
Unassigned 0 on both (base in the same session: 99.999 / 99.999 %, then 99.68 / 99.41 % when WhatsApp ran on CPU 7).
With `--dpc`: CPU 7 pinload 99.964 % + DPC/ISR 0.021 %, CPU 19 99.511 % + 0.094 % — interrupt time is carved out of
the pinned application, not charged to it; mean DPC/ISR over all CPUs 0.033 % (base 0.034 %).

Service live: `--console` + `pipe-client --seconds 20 --hz 4 --trace`: 80 frames, arrival p50 249.9 ms, 79 trace
frames, 0 violations, `client_user` resolved through the identification-level token; `--restricted` connects. A
non-elevated squatter (`runas /trustlevel:0x20000`) serving a test name was refused by the client before any byte
was sent. `logman query -ets` showed no Thermo session at the end; every started process was stopped by PID.

## Sensor inventory found on this PC

| Sensor | Value seen | Source | Status |
| --- | --- | --- | --- |
| GPU edge | 50–63 °C | ADL PMLog #8 | ✔ |
| GPU hotspot (junction) | 57–76 °C | ADL PMLog #27 | ✔ |
| GPU ASIC power | 34 W idle, 50 W half load, 253–255 W full | ADL PMLog #23 | ✔ (chip/TGP-level, not total board) |
| GPU fan | 0 rpm idle (zero-RPM mode), 638–722 rpm / 25 % under load | ADL PMLog #14/#15 | ✔ |
| GPU activity, clocks, bus | activity %, memclk 1988 MHz, PCIe gen/lanes (#40/#41) | ADL PMLog | diagnostics |
| GPU memory (VRAM) / VRM temperature | — | ADL PMLog #9/#10/#11 | **not reported by this driver** (32.0.21013.1000) |
| GPU temperature (vendor-neutral) | 50 °C | D3DKMT `ADAPTERPERFDATA` | ✔ fallback, cross-check |
| NVMe composite temperature | WD SN… 2 TB (C:, D:) 54–56 °C, Samsung 980 PRO (E:) 44–45 °C (+ sensors 45/51 °C), WD_BLACK SN850X (G:) 52–54 °C, with warning/critical thresholds | `StorageDeviceTemperatureProperty` | ✔ no admin-only tool needed |
| CPU package power | 38–88 W | PDH Energy Meter `RAPL_Package0_PKG` (Windows EMI) | ✔ |
| Per-core power | 12 rails (`RAPL_Package0_Core0…13_CORE`, CCD1 numbered 8–13) | PDH Energy Meter | diagnostics (`power.extra`) |
| **CPU temperature** | — | — | **unavailable: needs PawnIO driver** |
| ACPI thermal zones | — | `\Thermal Zone Information(*)` | **PDH_NO_DATA** (none on this board) |
| Motherboard/chassis fans, board temps | — | SuperIO | unavailable without a driver |
| NVIDIA NVML | — | `nvml.dll` | not present (no NVIDIA GPU) — loads cleanly with a reason |
| LibreHardwareMonitor / OpenHardwareMonitor WMI | — | `ROOT\LibreHardwareMonitor`, `ROOT\OpenHardwareMonitor` | namespaces not present |
| PawnIO / WinRing0 | — | service registry / `C:\Program Files\PawnIO` | not installed |

## Unavailable, and why
- **CPU temperature (Ryzen)**: the SMU/thermal values are read via PCI config space / SMN, which needs a kernel
  driver; Windows exposes no driver-free API and this board has no ACPI thermal zone. The collector detects
  PawnIO, WinRing0 and an LHM/OHM WMI namespace and reports `SensorGap{kind: cpu, reason: "needs PawnIO driver …"}`.
- **Chassis/CPU fans, board temperatures**: SuperIO chip, same driver requirement.
- **GPU VRAM/VRM temperatures**: the AMD driver does not populate those PMLog slots on this card/driver.
- **Thermal state** (macOS `ProcessInfo.thermalState`): no Windows equivalent; not derived (per Docs/PORTS.md).

## Pipe protocol v1 (for the GUI / CLI agents)
- Name `\\.\pipe\thermo-collector`. **Open with `FILE_GENERIC_READ | FILE_WRITE_DATA` (0x0012008B) and
  `FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION` — not `GENERIC_WRITE`**, which includes
  FILE_CREATE_PIPE_INSTANCE and is refused for the user (by design). Byte mode. Before sending anything, check the
  pipe's owner (`GetSecurityInfo`, OWNER) is `S-1-5-18` or `S-1-5-32-544`; `PipeConn::open` does both.
- Framing: 4-byte big-endian length + UTF-8 JSON (as FrameCodec), cap **4 MiB** (a sample with all processes is
  ~80–90 KB). Oversized or malformed frames close the connection.
- Client → server: `{"type":"hello","version":1,"client":"…"}` (must be first), `{"type":"subscribe","hz":0|1|2|4}`,
  `{"type":"trace","on":true|false}`, `{"type":"ping"}`.
- Server → client: `hello` (server, version, pid, `client_user` from impersonation, full `topology`),
  `frame` (`sample`: one `thermo_sys::Sample` at the subscribed rate; per-client decimation from the fastest
  subscriber), `trace_frame` (`frame`: one 250 ms `TraceFrame`, owners interned per frame), `trace_state`
  (`running`, `wanted`, `reason`), `pong`, `error`. Slow clients: bounded outbox (64), oldest dropped and counted;
  a write blocked for 5 s drops the client.
- Code: `thermo_service::protocol` (OS-neutral), `thermo_service::win::pipe::PipeConn::open` (client side).

## Caveats / known limitations (phase 1)
- `kick` and the multi-group CPU paths only cover processor group 0 (≤ 64 CPUs); the dense-id mapping assumes
  contiguous active masks. Untested on > 64 CPUs.
- Process identity in the trace uses the creation time from `GetProcessTimes`; a process that exits before its
  Process-Start event is consumed gets birth 0 and its image name from the event.
- GPU engine counters are read at 1 Hz (sample-and-hold). The PDH engine instance list grows with every GPU
  client; its collect cost (~0.3 ms) should be re-measured with a game running.
- `ADL2_New_QueryPMLogData_Get` was used from an elevated SSH (session 0-like, no desktop on the adapter): all
  ADL adapter indices report "inactive" there, so `Active_Get` is not used as a filter. To re-verify from the
  real LocalSystem service in phase 2.
- ~~All Thermo sessions share one `SESSION_GUID`~~ — fixed in review round 2 (finding 14): the GUID is derived
  from the session name, an ownership lock (round 3: in Thermo's admin/High-IL-bounded private namespace
  `ThermoEtwLocks`, not `Global\`) tells a live owner (refused, never stopped) from an orphan (stopped only if it
  carries Thermo's GUID, through the queried session handle; a foreign same-name session is refused), and `thermo-probe --trace` uses its own session
  "Thermo Probe Trace" (`--session NAME`), so it runs alongside the collector's "Thermo Scheduler Trace".
- DPC/ISR overlays: held until the CPU's next non-interval event proves no enclosing interval can follow; hard
  bound 1 024 per CPU, beyond which the uncertain gap is Unassigned and counted (`overlay_overflows`; round 2,
  finding 11).
- After an ETW loss every thread/process is re-verified lazily from the live kernel (one `OpenThread` + one
  `OpenProcess` per distinct thread/process seen next); a thread that exited meanwhile is Unassigned.
- `TraceSetInformation(TraceSystemTraceEnableFlagsInfo)` is applied in addition to `EnableFlags` (both succeed
  on build 26200); which one a given Windows build honours for system loggers was not isolated.
- The ETW consumer resolves unknown threads/processes with `OpenThread`/`OpenProcess` on the consumer thread
  (rare: 1–5 per run). Under a fork-bomb this would add latency; a bounded cache/queue is phase-2 work.
- The service in `--console` mode authorises the user running it; service mode needs the installer to write
  `AuthorizedUserSid`.

## TODO (phase 2+)
1. Map `Sample`/`TraceFrame` into `thermo-wire` `SharedSnapshot`/core readings (with the core/share agents): owner
   kinds, `OwnerKey` (`kind="application"`, pid, birth µs), `topProcesses30` with `source: "counters"` when the
   trace is off.
2. Service hardening: verify the client SID against the configured SID/BA after `ImpersonateNamedPipeClient`
   (DACL already enforces); mandatory label for low-IL processes; per-client rate limits; protocol version
   negotiation; structured logging to the Event Log/file instead of stderr.
3. Run the collector as LocalSystem from the SCM (install only in the phase-3 MSI); re-verify ADL, NVMe, PDH and
   ETW from session 0; stop ETW on service stop/shutdown/crash (registry of session names already in place).
4. Trace on > 64 CPUs (per-group kick, group-relative `ProcessorIndex` verification).
5. GPU: optionally switch to `D3DKMTQueryStatistics` per-node running time (exact, lower overhead than PDH),
   10 s/30 s windows in thermo-core (GPUProcessWindow equivalent), NVIDIA validation on a real NVIDIA host.
6. Fan/board sensors and CPU temperature via PawnIO **if the user decides to install it** (decision below).
7. Disk temperature in `DiskSpace.temperature` mapping (done per volume in `Disk`); hub `disks` pull reuse.
8. Linux back end (`/proc`, sched_switch via perf/eBPF, hwmon) — later phase per Docs/PORTS.md.

## Decision needed from the user
**CPU temperature on the Ryzen PC requires a kernel driver.** Options: (a) leave CPU temperature "unavailable"
on Windows (current behaviour, honest, no driver); (b) the user installs **PawnIO** (signed driver used by
LibreHardwareMonitor) and Thermo adds a Ryzen SMN temperature module (also enables chassis fans via SuperIO);
(c) read it from a running LibreHardwareMonitor's WMI namespace when the user already runs LHM. Detection for
(b) and (c) is implemented; reading is not. The CPU temperature bar of the menu-bar/tray icon depends on this.

## Reproduce
```bat
rem on the PC, elevated, in D:\thermo-dev\sys\ports
cargo test --release -p thermo-sys -p thermo-service
target\release\thermo-probe.exe                         & rem one JSON document
target\release\thermo-probe.exe --bench 30 --hz 4       & rem cost + jitter
start /b target\release\examples\pinload.exe 7 7
target\release\thermo-probe.exe --trace 5 --watch-pid <pid>
target\release\thermo-service.exe --console --trace-linger 3 --stats-every 10
target\release\examples\pipe-client.exe --seconds 20 --hz 4 --trace [--restricted]
logman query -ets                                       & rem no "Thermo Scheduler Trace" left
```
Note for other agents driving the PC: in `cmd.exe`, `if not exist sys mkdir sys && tar …` runs tar **only** when
the directory did not exist (use `(if not exist sys mkdir sys) & tar …`); `powershell -Command -` reads stdin
line by line and silently drops multi-line blocks (copy the script and use `-File`).
