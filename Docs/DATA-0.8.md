# Thermo 0.8 data layer

## UI API

`Snapshot` arrives at the collector rate (since 0.9: 4, 2 or 1 Hz, `Telemetry.setRate(hz:)`; the trace
breakdown stays on 250 ms frames). All new fields default empty/nil for an old peer.
The single local `Telemetry.setWindow(seconds:)` selects 1/5/10/30 seconds for GPU
processes as well as existing CPU and GPU rolling values. Memory is an instantaneous
sensor reading, disk capacity refreshes every 15 seconds, and trends are independent
of the selected rolling window.

Since 0.13 the scheduler trace runs on demand (`TraceDemand` in ThermoCore): only while a panel of this
Mac is visible, a remote viewer holds a 250 ms subscription, or `traceAlways` is set; it stops 15 s after
the last of them. While it is stopped `traceAvailable` is false, the per-core `shares` are empty and the
10 s history bins carry no attribution. `topProcesses30` then comes from per-process CPU counters
(`ProcessCounterWindow`, one scan every 5 s) and carries `source: "counters"`: own-user processes only,
`unattributedNS` 0. An absent `source` means the scheduler trace, as before. The pull API (`samples`,
`minutes`, `disks`) never used the trace and is unchanged. Diagnostics: `trace_wanted`, `trace_enabled`,
`trace_always`, `trace_demand_visible`, `trace_demand_remote`, `trace_idle_stops`, `top30_source`.

Since 0.21, macOS sends an optional `SharedSnapshot.sustainedProcesses` to authenticated snapshot
subscribers, including Home Hub at 30 s cadence. It appears after a full minute of observations.
The object contains `windowSeconds` (60–70), `memory` and `cpu`, each list sorted largest first with
at most three entries. Both lists include `pid` and executable `name`. No paths or arguments are sent.

- `memoryBytes` is the smallest physical footprint measured across the window. An idle process
  can rank first. A missing footprint excludes that process from this list.
- `percent` is average CPU time as a percentage of one core (200 means two cores). Every interval
  between scans must average at least 25%. A single spike in a long-lived process does not qualify.

Thermo reads the process counters and footprints available to its user about every 5 s, independently
of the scheduler trace. A process must have the same PID, start time and name throughout. A gap over
8 s, a failed scan or a wake starts a new window. Scanning continues for up to 45 s after disconnect
to cover reconnects. Turning sharing off clears the window immediately. Neither pull responses nor saved charts include this summary.

Since 0.17 an authenticated session may send the request `signal` (`Subscription.signal`:
`SignalRequest {pid, birth, action}`, action `quit` or `forceQuit` only) and gets a reply of type
`signal` (`ServerMessage.signal`: `SignalReply {state, name?, message?}`, state `sent`, `gone`,
`notOwned`, `refused`, `disabled`, `busy`, `failed`). The asked Mac answers `disabled` unless Settings →
General → "Let my other computers quit my processes here" (`remoteProcessControl`, off by default) is on; then
it checks that the PID still has that start time (`sysctl KERN_PROC_PID`), belongs to the logged-in user
(never root or another user) and is not `kernel_task`, `launchd`, `WindowServer`, `loginwindow` or
Thermo; at most 5 requests per 10 s per Mac (`busy`). An app gets `NSRunningApplication.terminate` /
`forceTerminate`, anything else SIGTERM / SIGKILL. Each request is logged in
`~/Library/Logs/Thermo/update.log` on both Macs and shown in the asked Mac's dashboard banner. A Thermo
older than 0.17 (build 119) drops the connection on the unknown type, so the client asks only a Mac
(`HostInfo.os`) whose `ready` reported build ≥ 119 (`RemoteProcessControl.supported`).

**Thermo for Windows answers `signal` from build 121** (`RemoteProcessControl.minimumPortBuild` /
`thermo_core::process_control::MINIMUM_PORT_BUILD`, the first shared build with the handler; 0.17.1 =
build 120 drops the connection like an old Mac). Thermo for Linux has no handler and is never asked;
a port server without a handler still answers a `signal` (state `failed`, message "Thermo on this host
cannot quit processes") and keeps the connection. The
asked PC applies the same order (`process_control::decide`): `disabled` unless Settings → General →
"Moje ostatní počítače tu smí ukončovat moje procesy" (`remoteProcessControl` in the app's
`settings.json`, off by default); `gone` unless the PID's creation time (FILETIME → Unix µs, the same
value as `OwnerIdentity.birth` of its snapshots) equals `birth`; `refused` for the processes Windows needs
(`System`, `Idle`/`System Idle Process`, `Registry`, `Secure System`, `Memory Compression`, `smss.exe`,
`csrss.exe`, `wininit.exe`, `winlogon.exe`, `services.exe`, `lsass.exe`, `LsaIso.exe`, `dwm.exe`,
`fontdrvhost.exe`, `LogonUI.exe`, names compared without case and with or without `.exe`; and any
process Windows marks critical, checked with `IsProcessCritical` on the action's handle, failing closed) and Thermo itself (the app's
PID, `Thermo.exe`, the `thermo.exe` CLI, `thermo-service.exe` = ThermoCollector, and the updater's copies
of it, `thermo-update-recover.exe` and `thermo-update-runner-<run id>.exe` with a run id of 1–64 ASCII
letters, digits or `-`); `notOwned` unless the
process token's user SID is the app's own **and** its integrity level is at most medium (not elevated),
read from the target's own token on the verified handle — so another computer never gets more than an
unelevated user could do, even when the Windows app itself runs elevated (review round 1, finding 2). Then `quit` posts `WM_CLOSE` to the process's visible, unowned
top-level windows (what Task Manager's End task tries first; the app may ask to save), and `forceQuit`
calls `TerminateProcess`, both on a handle opened and checked for the creation time first. A process with
no such window is **not** force-ended instead: the reply is the Windows-only state **`noWindow`** with a
`message` ("… has no window to close, so it was not quit; Force Quit ends it"). A Mac from the next
release knows the state (`SignalReply.State.noWindow`) and words it in Czech and English, as it words
`refused` / `notOwned` for the asked host's platform (`RemoteProcessControl.summary(…, platform:)`); an
older Mac shows the `message` as is (an unknown `SignalReply.state` is shown through `message`). An elevated process of the same
user is therefore answered `notOwned`, since nobody can approve a UAC prompt remotely. At most 5 requests per 10 s (`busy`); each is logged in the app's `thermo.log`, and
one that was carried out is shown in its dashboard banner. A Windows app asks a Mac from build 119 and a
Windows PC from build 121 ("End Task on <host>…" / "Force End on <host>…").

| New Snapshot field | Type / unit | Meaning / update |
| --- | --- | --- |
| `gpuConsumers` | `[GPUConsumer]` | Positive GPU-time consumers for the selected window, sorted descending. Driver scans nominally 1 Hz, sample-and-hold between scans. |
| `gpuAttributedPercent` | `Double?`, percent | Sum of all attributed consumer GPU-time percentages, including consumers beyond the 256-row display cap. nil for unavailable/stale source. |
| `gpuWindowSeconds` | `Int`, seconds | Window used by `gpuConsumers` and process-row `gpuPercent`. |
| `gpuWindows` | `[GPUWindowReading]` | Precomputed 1/5/10/30-second views, also sent to remote hosts. |
| `gpuSampleMS` | `Double`, ms | Last GPU-process scan wall time, separate from existing sensor timing. |
| `memoryBreakdown` | `MemoryBreakdown?` | Memory detail from the latest hardware read (4 Hz); nil after sensor age exceeds 2 s. |
| `trends` | `[TrendPoint]` | Up to 60 points covering the newest ten-minute interval; refreshed as completed 1-second readings arrive. |
| `disks` | `[DiskSpace]` | Physical-device capacity and allocation rows from the existing disk-sharing sampler; refreshed every 15 s. |

`GPUConsumer` has `key: OwnerKey`, `pid: Int` (computed), `name: String`,
`color: Int` (the existing `processColor` palette index), and `percent: Double`.
Its OwnerKey uses `kind="application"`, PID and process start time in microseconds,
exactly like the CPU trace/fallback. `ProcessMetric.gpuPercent: Double?` and
`ProcessRow.gpuPercent: Double?` carry the same window's measured percentage.
Nil means no observed positive GPU work in the window; do not substitute CPU load.
Fallback UI code constructing a new ProcessMetric should forward ProcessRow.gpuPercent.

`MemoryBreakdown` exposes bytes as `total: UInt64`, `used: UInt64`,
`gpuHeld`, `gpuActive`, `gpuLimit`, `swapUsed`, `compressed`, `wired`, `cached`,
`free` (all `UInt64?`). It also has `pressure: Int?` (0/1/2),
`pressureName: String?` (normal/warning/critical), and `gpuLimitSource: String?`.
Derived properties are `appsAndSystem: UInt64? = max(0, used - gpuHeld)`,
`available: UInt64 = total - used`, and
`gpuAvailable: UInt64? = max(0, gpuLimit - gpuHeld)`. Unknown inputs stay nil.

`TrendPoint`: `t: Double` is the Unix start of a ten-second bucket; `seconds: Int`
is the count of completed seconds observed (1...10). `cpu`, `gpu` are optional
percent averages; `cpuPeak`, `gpuPeak` are maxima of the **1-second averages**,
not the maxima of the original 250 ms samples. `memoryUsed`, `gpuHeld`,
`gpuActive: UInt64?` are means of their observed per-second byte values. A partial
current bucket is included; missing buckets are omitted, so plot by `t`, not array
index. Startup has fewer than 60 points. Duplicate seconds are ignored; backward
clock steps and wake reset the trend accumulator. Forward gaps do not invent data.

`DiskSpace` retains `name`, `mount`, `fs`, `total`, `free`, `used` (bytes, with
`used == total-free`). New optional fields: `physicalDevice: String?` (BSD disk
name), `dataUsed: UInt64?`, `systemUsed: UInt64?`, `temperature: Double?` (Celsius).
`dataUsed + systemUsed == used` when the split is available. Disk-space pull replies,
minute-row disk snapshots and Snapshot.disks reuse the same sampler/result cache.

## GPU process source and caveats

Verified locally without sudo using `ioreg -r -c AGXDeviceUserClient -l` on
2026-11-08: IOAccelerator's IOService descendants include AGXDeviceUserClient
objects with IOUserClientCreator (`pid N, name`) and AppUsage arrays containing
accumulatedGPUTime. The native reader traverses that subtree directly with IOKit;
there is no ioreg subprocess or privileged helper. It differences individual
registry-entry IDs and AppUsage slot indexes, then sums deltas by verified PID
and process birth (PROC_PIDTBSDINFO). A new client, new process birth, decreasing
counter or scan gap over 2.5 seconds establishes a fresh baseline. Removed queues
cannot subtract another queue's work. Exited consumers retain already observed
work until it ages out of the selected window. Work occurring after the last scan
before a client exits is not recoverable. PID birth lookup failures are omitted.

Percentage = delta accumulated GPU nanoseconds / elapsed wall nanoseconds * 100.
100% means one GPU-second per wall second. These are driver queue-time estimates,
**not verified against Activity Monitor** or a documented GPU occupancy contract.
Overlapping driver queues may sum above 100%; neither the consumer percentages nor
their attributed total are normalized to device utilization or falsely capped.
The separate existing IOAccelerator `Device Utilization %` remains the GPU card's
compute utilization. The source may include graphics/video GPU work, not just
compute kernels. Intel/non-AGX hosts report this source unavailable. New/short-lived
clients lose their first interval; the attribution list is not a complete accounting
of the GPU card. Array-slot replacement that starts above the prior counter cannot
be distinguished with the exposed registry fields. Window boundaries within a
scan interval prorate its delta uniformly, an estimate at roughly 1-second resolution.

The reader caps scans at 8192 queue entries and rejects a truncated scan. UI/wire
lists are capped at 256 consumers; attributed total includes all measured consumers.
Snapshots carry all four GPU windows so remote presentation can use its own switch
without changing the legacy five-second sharing subscription or older fields.

## Memory sources

Used memory remains `thermo_memory_used_pages(&vm)` (anonymous minus purgeable,
plus wired and compressed), matching the existing Activity Monitor Memory Used
formula. It includes GPU-held unified memory. GPU holds comes from IOAccelerator
PerformanceStatistics `Alloc system memory`; active comes from `In use system memory`.
Active is capped at held for the nested card breakdown; raw hardware/legacy readings
remain the original sensor values. Held is capped at physical memory for arithmetic.
GPU holds is an attribution estimate and is not added to used a second time.

The GPU budget uses nonzero `iogpu.wired_limit_mb` first (MiB converted to bytes;
`gpuLimitSource="sysctl"`). If zero/unavailable, use
MTLDevice.recommendedMaxWorkingSetSize (`metalRecommended`), queried once. If Metal
is unavailable, use the approximate 75% physical-memory fallback
(`default75Percent`). The budget is capped at physical memory. The available GPU
budget is an estimate, not a promise that an allocation will succeed.
Since 0.15 a receiving Mac accepts any `gpuLimitSource` of 1–32 ASCII letters, digits or `+ . _ -`
(and likewise any power `source`, `estimated` true or false), so a host running Thermo for Windows or
Linux can name its own source (for example `wddm`, `rapl+adl`); every byte and number bound is unchanged. On the tested
256 GiB Mac, sysctl was zero and Metal recommended 240 GiB.

Compressed and wired use compressor_page_count and wire_count times host page size;
cached is file-backed external_page_count, **not** Activity Monitor's broader Cached
Files aggregate; free is free_count. These detail counters are overlapping views,
not additive components of Memory Used. Pressure maps kernel 1/2/4 to 0/1/2;
unknown stays nil. Swap stays vm.swapusage. Presence flags distinguish a measured
zero GPU-memory counter from an absent key; zero was already valid in legacy wire
fields. Existing memUsed, memTotal, gpuMem, gpuMemAlloc and other pull-field names,
units and meanings are retained.

## Trends and compatibility

The new lightweight TrendRing consumes the already completed SecondAggregator
readings. It stores only aggregate stats for 60 ten-second bins; it does not retain
per-process/core attribution. This avoids doubling the expensive legacy attribution
history and leaves Snapshot.history / CoreHistory / SharedSnapshot.history at their
existing 30-bin wire limits, which 0.7.x validators require.

SharedSnapshot minor is 4, major remains 1. All additions are optional:
`memoryBreakdown`, `trends`, `gpuConsumers`, `gpuAttributedPercent`,
`gpuWindowSeconds`, `gpuWindows`, `disks`. ProcessReading adds optional `gpuPercent`.
GPUProcessReading carries `owner: OwnerIdentity`, `name`, `percent` independently
of the legacy owners array, whose indices are unchanged. GPUWindowReading carries
`seconds: Int`, `consumers: [GPUProcessReading]`, `attributedPercent: Double`.
Older peers ignore additions; new peers decode absent fields. Existing subscription,
CPU/GPU/card, memory-reading and Home Hub pull/minute field semantics remain intact.
GPU queue times and trend points are not added to the persisted minute format.

RemotePresentation is in SharedMapping.swift, outside this sub-agent's ownership.
Immediately before its `return v`, the lead must add:

```swift
v.applyMonitoringData(s)
```

The helper populates memory/trends/disks/GPU and the existing CPU metrics' GPU column.
To apply a remote viewer's selected GPU window, pass its switch value:
`v.applyMonitoringData(s, seconds: viewSeconds)`. That selection can be applied to
any cached SharedSnapshot; no network round trip is needed. The lead must keep the
remote CPU averaging-window selection/label consistent; existing remote presentation
hardcodes five seconds. A 0.7 peer has no new data and remains nil/empty.

## Diagnostics and verification

`thermo sensors --json` (or `Thermo --sensors`) includes memoryBreakdown and memoryBreakdownDerived.
`Thermo --sensors --gpu-processes` adds a two-scan, one-second GPU attribution diagnostic
(the extra flag intentionally takes about one second). `thermo --disks` exposes the
same physical rows without starting telemetry. GPU scan CPU/wall time is also written
to diagnostics as gpu_process_cpu_ms / gpu_process_wall_ms. The normal human-readable
`sensors` table is implemented in unassigned Commands.swift; adding these rows or
a subcommand GPU flag there is optional lead integration.

Native scan benchmark on this Mac (40 AppUsage counters, 30 scans): mean wall
4.002 ms, max wall 5.323 ms, mean CPU 3.997 ms. A subsequent full Swift scan reported
1.385 ms wall / 1.384 ms CPU. The conservative 4 ms CPU at 1 Hz is ~0.4% of one core.
A CLI physical disk scan with one device took 0.47 s wall / 0.31 s process-tree CPU,
including process startup and diskutil metadata, on its separate 15-second utility
cadence. Cost scales with attached disks and AppUsage queue count.

Physical APFS allocation uses diskutil apfs list -plist (deadline 4 s), Disk Arbitration
identity/media sizes and APFS PhysicalStores. It merges visible containers on one
physical device, accounts Data/user volumes by CapacityInUse, and places metadata,
System, Recovery and other allocated space in System and other. Mounted disk images,
CoreSimulator, cryptex/system-only volumes and non-device mounts are filtered.
Optional NVMe SMART TEMPERATURE from diskutil info -plist (3 s per device) is converted
from Kelvin only when present and plausible. No unverified SMC-to-external-disk
mapping is attempted. External USB/Thunderbolt devices are rediscovered each scan.
Multi-store/Fusion APFS layouts cannot be split reliably by this source: the current
fallback is a container row rather than an invented per-spindle split. If APFS
metadata is unavailable, mount capacity remains the fallback with physicalDevice
and data/system split omitted. Unpartitioned capacity is added to free when
diskutil reports WholeDisk FreeSpace; otherwise it remains in System and other.
Per-volume quotas/purgeable capacity may differ from Finder.

Final validation in the shared checkout: `swift build -c release --scratch-path
.build-data` succeeded; `swift test -c release --scratch-path .build-data` passed
83 tests, including nine MonitoringTests for GPU deltas/windows/PID reuse/reset,
trend retention/peaks and memory arithmetic. `python3 Tools/test-native.py`,
`Tools/test-rolling.py` and `Tools/test-wire.py` passed. Xcode project regenerated
with the unchanged Config/BuildNumber.txt.

`python3 Tools/test-data-smoke.py` builds in .build-data and compiles a standalone
collector harness. It stubs power/helper connections, disables trace before start,
uses a temporary PrivateFiles root and diagnostic directory, and validates shared
snapshots plus remote mapping and all four GPU windows over twelve seconds. On the
tested Mac it passed with 48 snapshots, 12 shared snapshots, trends and one physical
disk. It neither launches a second app instance nor modifies the running app's state.
