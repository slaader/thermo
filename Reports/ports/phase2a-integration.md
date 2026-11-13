# Phase 2a — real data path, Windows host and viewer

Date: 2026-11-11 · Branch `feat/windows` · Worktree `~/git/thermo-windows` (head bb7a534) · **Not committed.**
Scope: `ports/app/**`, `ports/crates/thermo-service/**`, additions to `thermo-core`, `thermo-share`,
`thermo-wire`. `thermo-cli` (another agent) and `Sources/` were not edited. Test PC: `ssh windows`
(192.168.50.28, host name `win`, Ryzen 9 5900X 24 LP, RX 6900 XT, Windows 11 26200). This Mac: studio,
Thermo **0.14.0 (build 113)**.

## Result

| Check | macOS | Windows (PC) |
| --- | --- | --- |
| `cargo test --workspace` | all pass (thermo-app 16, thermo-core 33 + 15 fixture + 1 Rust→Swift, thermo-share 9 + 7 loopback, thermo-service 12, thermo-sys 47, thermo-wire 14 + 5, thermo-cli 4 + 16) | my crates all pass (`-p thermo-wire -p thermo-core -p thermo-share -p thermo-sys -p thermo-service -p thermo-app`: app 15 incl. the TLS loopback test with the protected-DACL files, service 16 incl. pipe tests). `--workspace` stops at **thermo-cli** `docs_command_rows_resolve` (the CLI agent's work in progress) |
| `cargo clippy --workspace --all-targets -- -D warnings` | clean | clean |
| `tsc --noEmit` | clean | clean |
| `npx tauri build` | — | ok: `thermo-app.exe`, `Thermo_0.15.0_x64_cs-CZ.msi` / `_en-US.msi` 5.27 MiB each |
| Mac 0.14 views the PC live (real Mac code) | **pass**: 300 snapshots in 75 s = 4.00 Hz, `sum_errors 0`, 298 with attribution, max age 86 ms | |
| Home Hub-style polling (Mac `hosts pull-test`) | **pass**: 154 readings, 0 gaps, 0 sequence breaks, minute rows with disks | 27 minute rows in `%LOCALAPPDATA%\Thermo\History\minutes-2026-11-11.jsonl` over 40 min |
| PC app views the Mac live | | **pass**: login → 15 validated snapshots in 15 s (studio samples at 1 Hz), 36 cores, attribution, token revoked on removal |
| "Update all Macs" from a Mac | **pass**: `unconfigured` — "updates are not set up there" | |
| Numbers vs `Get-Counter` | | CPU total 11.6 vs 11.5 %, per core within 1 pt, memory, GPU, top process match (table below) |

## Architecture as built

```
            ThermoCollector service (elevated / LocalSystem)              Thermo app (per user, Tauri)
 ┌──────────────────────────────────────────────┐              ┌──────────────────────────────────────────────────────────┐
 │ WindowsCollector ─ Sample @ 4/2/1 Hz ─────────┼─ frame ─────►│ local.rs feed thread                                     │
 │ ETW CSwitch (on demand) ─ TraceFrame 250 ms ──┼─ trace_frame►│   ├─ ingest_sample ┐                                     │
 │ trace_state, hello(topology)                  │              │   └─ ingest_trace  ┤   adapter.rs HostModel              │
 │ \\.\pipe\thermo-collector (owner SYSTEM/BA,   │◄─ subscribe ─┤        (Control:   │    RollingStore 1/5/10/30 s        │
 │  user ACE FILE_GENERIC_READ|FILE_WRITE_DATA,  │◄─ trace on/off│   hz, TraceDemand  │    CounterWindow, HistoryBins       │
 │  SQOS identification)                         │              │   +15 s linger)    │    ReadingsEngine ─► minute files   │
 └──────────────────────────────────────────────┘              │                    │    ProcessCounterWindow (top 30 s)  │
   no service? ─► in-process WindowsCollector (counters only) ─►│                    │    GpuPercentWindow, PowerAccum.    │
                                                                │                    └─► snapshot(View) ─► SharedSnapshot  │
                                                                │                                                          │
                                                                │ sampler thread (4/2/1 Hz):                               │
                                                                │   ui_json(window, selection) ─► tray icons, flyout,      │
                                                                │                                  main window (Channel)   │
                                                                │   visible window ─► Control.visible (trace demand)      │
                                                                │   selected remote host ─► Remotes (250 ms / 30 s)       │
                                                                │ after each sample: sharing.rs ─► ShareServer.publish     │
                                                                │   (5 s window, validated with Mac 0.14 or 0.15 rules)    │
                                                                │ ShareSource: history / samples / minutes / disks /       │
                                                                │   update(=unconfigured) / selections / live demand ──────┼──► TCP 49286 (TLS 1.3, pinned)
                                                                │ remote.rs: RemotePeer per ShareConfig.peers ◄────────────┼──── other Thermo hosts
                                                                └──────────────────────────────────────────────────────────┘
```

### Modules (new or rewritten)

| File | What |
| --- | --- |
| `app/src-tauri/src/adapter.rs` | `HostModel`: thermo-sys `Sample`/`TraceFrame` → thermo-core accumulators → wire `SharedSnapshot`. Port of `Telemetry.sample()` / `updateTop30()` / `publishShared()`: owners `(pid, birth)`, per-core shares (8 apps per core + selected, rest "Ostatní aplikace"), processes with live/rolling/gpuPercent/memoryBytes, idle/system/interrupt/unattributed, GPU total + per process + 1/5/10/30 s windows, temperatures, memory + breakdown, disks, trends, history, top 30 s (trace or counters), power. `ui_json` adds UI-only fields; `shared` validates before sending. 3 unit tests (counters-only, ETW-shaped off-grid frames, extended sources). |
| `app/src-tauri/src/local.rs` | Feed thread: `CollectorClient` → model; pipe gone → in-process `WindowsCollector` for 10 s, then retry the pipe. `Control`: rate, `TraceDemand` (always / visible / remote, 15 s linger), status line. |
| `app/src-tauri/src/sharing.rs` | `Sharing`: ShareServer lifecycle (on/off, started once the model has a topology), `ShareSource`, the Mac publish gate, accounts (add / change password / remove), devices (sign out), hosts (fetch pin → confirm → login → save; remove = revoke there + forget). TLS loopback test. |
| `app/src-tauri/src/remote.rs` | `Remotes`: one `RemotePeer` per saved host, live while shown, latest snapshot + age + state + version, core history. |
| `app/src-tauri/src/main.rs` | State, commands (`hosts_list`, `select_host`, `host_fetch_pin`, `host_add`, `host_remove`, `sharing_overview`, `sharing_set`, `account_set`, `account_remove`, `device_revoke`), sampler, `--simulate`, headless test flags, offline tools, `instance.lock`. |
| `app/ui/src/settings.ts` | **Hostitelé**: table (name, address, Thermo version, state), add form with the fingerprint step (pin shown, "Důvěřovat a připojit" sends the password), remove with the Mac's confirmation text. **Uživatelé a zařízení**: fingerprint + copy, sharing switch with live connection count, accounts table expandable into devices (last seen, connected from), add / change password / remove, device sign-out — the AccountsUI strings in CZ/EN. **Obecné**: "Měřit rozpad pořád" wired, "send power and GPU memory budget" switch. Screenshots (local only, `Reports/ports/**/*.png` is gitignored): `phase2a/settings-users.png`, `settings-hosts.png`, `settings-general.png` (browser preview with sample data). |
| `app/ui/src/main.ts`, `dashboard.ts`, `bridge.ts`, `wire.ts` | Host picker (this PC + saved hosts, "＋ Přidat hostitele…"), remote "<state> · stáří n s" (orange over 2 s), footer trace status from the source, version label naming the source. |
| `thermo-service/src/win/client.rs` | `CollectorClient`: the one correct way to open the pipe (via `PipeConn::open`), hello, `recv(timeout)` + `send` on one thread. Used by the app and the CLI. |
| `thermo-service/src/main.rs` | `--trace-linger` default **0** (the client owns the linger; see deviations). |
| `thermo-core/src/paths.rs` | `sharing_dir()`, `history_dir()` (`%LOCALAPPDATA%\Thermo\History` on Windows) for app + CLI. |
| `thermo-core/src/overview.rs` | `account_overview()` (Swift `accountsOverview`), for Settings and the CLI. |
| `thermo-core/src/monitoring.rs` | `PowerAccumulator` (Swift port), `GpuPercentWindow` (GPUProcessWindow for rate sources). |
| `thermo-core` `private_files` | `PrivateDir::lock_instance()` / `instance_lock_path()` (Mac `instance.lock`; the app holds it, CLI pairing changes refuse); `history_dir()` follows `paths` for the default root. |
| `thermo-core` `readings`, `rolling` | `Stat::mean` clamped to the smallest/largest averaged value (Mac 0.15.1 dca487b) — 1 s readings, minute rows, trends; `readings::percent()` for the counter window and GPU rolling mean (see "Mac bug found"). |
| `thermo-core/src/mapping.rs` | The one collector → wire mapping for disks and memory, used by the app and the CLI (review round 1, finding 8). |
| `thermo-core` `history` | `HistoryBins::add_gpu_interval`: a GPU rate over its measured interval (review finding 4). |
| `thermo-share` | `ShareServer::modify_config` (peers while the server owns config.json), `token_activity` (overview), `disable`; `revoke_invite`; client validates snapshots with Mac 0.15 rules. |
| `thermo-wire` | `Rules::{MAC_0_14, MAC_0_15}`, `source_label_valid` (Swift 0.15 `SourceLabel`), `validate_rules` on `SharedSnapshot`, `PowerSnapshot`, `MemoryBreakdown`; since review round 1 `validate()` = Mac 0.15 rules (origin/main), fixtures regenerated against origin/main's Sources. |

### Power and `gpuLimitSource`

`Settings.sendExtendedSources` (constant default `settings::SEND_EXTENDED_SOURCES = false`, switch in
Settings → Obecné). On: `power = {source: "rapl+adl", estimated: false, …}` (sources from the collector's
readings: `rapl`, `adl`, `nvml`, joined with `+`), `memoryBreakdown.gpuHeld/gpuLimit` = WDDM shared segment
used / budget with `gpuLimitSource: "wddm"`, and the outgoing snapshot is validated with the 0.15 rules
(identical to `SourceLabel` in Mac 0.15.0, 6373f3e). Off: neither is sent and the 0.14 rules apply. The
local UI always shows both. Flip the default once every Mac runs 0.15.

A power block exists only while **both** CPU and GPU power are measured (the wire needs every
component; `ane` = 0); a missing component is never a measured 0 W, the readings' total `power` is
omitted too, and a change of availability or source restarts the 5 s mean. A host with only one
measured component (e.g. GPU via ADL, no RAPL) shows it locally (`localPower`) and sends no power.

## Verified live (evidence)

All on the PC with `thermo-service --console --stats-every 30` (elevated, detached) and
`thermo-app --background` (headless; session 0 cannot create WebView2), both started by WMI and stopped by PID.

1. **Mac → PC, real Mac code, without touching the user's Thermo.** The Mac CLI refuses pairing changes while
   Thermo runs (it prints the Czech refusal and exits **2**, not 5 as Docs/CLI.md says). `CFFIXED_USER_HOME=<dir>`
   makes Thermo 0.14's CLI use a separate `Library/Application Support/Thermo/Sharing` (plain `HOME` is
   ignored), so the whole test ran against a throwaway Mac identity:
   `thermo hosts login 192.168.50.28 --username studio-test` → exit 3, fingerprint `4db94710…570f` = the PC's
   pin; `--accept-pin …` (password on stdin) → `Connected win 3A1B9A2B-…`.
   `thermo hosts test win --seconds 75`: **300 snapshots, 4.00 Hz, sum_errors 0, source_trace_samples 298,
   max age 0.086 s, core_history_responses 7**. A dumped snapshot: 24 cores in `CCD 0`/`CCD 1`, span = covered
   = 5 s, every core's shares sum to 5 000 000 000 ns, 68 owners (application/system/idle/unattributed/other),
   64 processes with live, rolling, GPU % and private working set, GPU 1.7 %, `gpuTemperature` 62 °C,
   `cpuTemperature` absent, memory + breakdown, 4 disks with NVMe temperatures, 30 s top from the trace,
   GPU windows 1/5/10/30, history 11 columns, trends. `--select-pid 4` ok.
   `thermo hosts pull-test win --seconds 20`: 154 readings, 0 gaps, 0 sequence breaks, 2 minute rows with
   power and 4 disks. (`disks: []` in its summary happens against a real Mac too — the CLI asks `disks` right
   after `minutes` and gets the 5/s pull limit's `busy`.)
   `thermo --ask-update <PC id>` → `{"state":"unconfigured","host_version":"0.15.0","message":"Thermo for Windows
   cannot update itself yet (not supported yet).","summary":"updates are not set up there"}`.
2. **Trace on demand (remote viewer).** Mac viewer from 16:39:18.57 for 10 s: service log `scheduler trace
   started` 16:39:19.389 (0.8 s incl. TLS), `stopped after 24.9 s` at 16:39:44.358 = viewer end + 15 s linger +
   one sample. Without a viewer: `trace off`, service 0.06 % of a core with no subscriber.
   `traceAlways: true` in settings → `trace demand: on` and `scheduler trace started` at app start with no viewer.
3. **Fallback.** Service stopped → app log `in-process collector started (no per-core attribution)` 0.3 s
   later; the Mac viewer then got `traceAvailable false`, 24 cores live, top 30 s with `source: "counters"`,
   `sum_errors 0`. Service started again → `collector service connected` within the 10 s retry.
4. **Non-admin app.** `runas /trustlevel:0x20000` (basic user token): pipe opened through the user ACE,
   sharing files (protected DACL, owner Administrators from earlier elevated runs = trusted) readable, server
   listening, Mac viewer got 31 snapshots with attribution.
5. **PC → Mac.** `rust-interop` account on this Mac (`thermo accounts add`, password on stdin), then on the PC
   `thermo-app --host-login 192.168.50.151 --username rust-interop --accept-pin 9165fc28…7303 --host-live
   192.168.50.151 --seconds 15 --then-remove --exit-after 30` (password on stdin): fetch pin = studio's,
   login → invite, live subscription, **15 snapshots in 15 s** (studio samples at 1 Hz), 36 cores,
   attribution, 64 processes, age 29 ms; removal revoked the token on studio (`token revoked there: true`).
   Then `thermo accounts remove rust-interop`; `thermo sharing info` = 4 clients, 4 accounts, 2 peers, as before.
6. **Minutes** accumulate: 27 rows in 40 min (gaps only while the app was stopped for tests), each with cpu,
   gpu, gpuTemp, memUsed, power, swap and 4 disks.
7. **Overhead** (QueryProcessCycleTime at 3.7 GHz base, upper bound, 60 s): no viewer — app 0.77 %, service
   1.15 % of one core; one 4 Hz live viewer with trace — app 1.99 %, service 1.61 %. App 19–28 MB working set.

### Numbers check (same 5 s, PC idle with a build running elsewhere)

| Quantity | Thermo snapshot | `Get-Counter` |
| --- | --- | --- |
| CPU total | 11.6 % (counters), 11.0 % (trace busy) | `\Processor(_Total)\% Processor Time` 11.5 % |
| cores 0/2/6/10 | 34.4 / 67.5 / 82.8 / 18.1 % | 33.4 / 67.9 / 81.5 / 18.6 % |
| memory | used 15.996 GB → available 52.64 GB | Available 52.58 GB, Modified 0.03 GB |
| GPU | 0.17 % | max engine 0.2 % |
| top process | MsMpEng 0.26 cores (trace, 5 s) | `\Process(msmpeng)` 0.29 (3 s) |

## Mac bug found (fixed on the Mac in 0.15.1)

**A Mac whose GPU runs at 100 % stops sharing for ten minutes.** studio's
`Diagnostics/state.json` counted `shared_validation_errors` up to 2713, with every sample failing for
stretches of minutes; mini, Home Hub and this port then receive nothing ("stream stalled"). The CLI agent saw
the same. `last-invalid-shared.json` fails Swift's validator (checked with `Build/wire-fixtures/
thermo-wire-fixtures verify`; removing only `trends` makes it pass): `trends[].gpuPeak = 100.00000000000001`,
the maximum of time-weighted one-second means of 100 % values. Fix on the Mac: clamp floating-point dust
when the mean is formed (`Stat.mean` for percentages / `SecondAggregator`, as `bounded_percent_mean` does for
history bins). The Rust validator accepted the same file because `serde_json` (without `float_roundtrip`)
parses `100.00000000000001` as `100.0`; outgoing Rust snapshots are validated before serialisation, so the
port's own output is checked exactly. thermo-core now clamps the same dust (`readings::percent`; a
fail-first test with real 4 Hz intervals reproduces `100.00000000000001` without it).

## Deviations from the Mac, and why

1. **The client owns the trace linger.** The app keeps asking for the trace (and keeps ingesting frames)
   for 15 s after the last window/viewer, then says off; the service stops ETW at once (`--trace-linger`
   default 0, was 15 — two lingers would keep ETW running 30 s).
2. **ETW frames are moved onto the 250 ms grid** by at most ±125 ms per trace run (frames start at the
   session origin; `RollingStore` and the 10 s columns need the grid). Totals are exact; the placement of a
   run's attribution in time is off by that shift.
3. **Remote update** answers `unconfigured` with a reason; `ready` sends `appVersion 0.15.0` and no
   `appBuild` (no Windows build scale yet; the CLI agent uses a constant 114 — decide in phase 3).
4. **Shared snapshot without trace lists no processes** (as the Mac); the local UI adds counter rows
   (live = cycle-time CPU) so the table is not empty.
5. **Memory breakdown** (`thermo_core::mapping`, same for the CLI): `used` = Task Manager "In use",
   `cached` = standby + modified, `compressed`, `free`, `swapUsed` = page file in use; no `wired` (the
   non-paged pool is only part of it — shown UI-only as `nonPagedBytes`), no `pressure` (Windows has no
   level; not derived). GPU-held fields only with extended sources.
6. **GPU per process** from PDH engine utilisation (a measured rate, 100 = whole GPU) through
   `GpuPercentWindow`, not the Mac's queue-time estimate.
7. **DPC** (only with `--dpc`) is its own owner `(-5, 0, "interrupt", "DPC")`, ISR `(0, 0, "interrupt")`;
   unassigned = `(-1, 0, "unattributed")`.
8. **History** in `%LOCALAPPDATA%\Thermo\History` (machine data does not roam), sharing in
   `%APPDATA%\Thermo\Sharing`.
9. `PowerAccumulator` keeps 64 readings (Swift 16 suits 1 Hz powermetrics; 4 Hz RAPL needs 24 for 6 s).
10. Hotspot temperature and the CPU-temperature reason are UI-only (`gpuHotspotTemperature`,
    `portStatus`), never on the wire.
11. Viewer side validates with the 0.15 rules (accepts `rapl+adl`/`wddm` from other PCs).
12. Disk rows (`thermo_core::mapping`, same for the CLI): the Mac `DiskSampler` rule — `name` = drive
    model, else volume label, else mount; one row per volume (two volumes of a drive share the name and
    differ in `mount`); `physicalDevice` = `PhysicalDriveN`; temperature only with a physical disk.
13. Add-host: the fingerprint is confirmed inline in the form (no modal sheet); removal and sign-out use the
    Mac's confirmation texts in a `confirm()` dialog.
14. Headless test entry points (not in the Mac): `--host-login/--host-live/--then-remove/--exit-after/
    --sharing`, offline `--account-add/--account-remove/--sharing-info`.
15. **GPU total** is a rate over the GPU scan interval: it enters the rolling window and the 10 s columns
    over `[scan − interval, scan)` (`add_gpu_interval`, single coverage), not sample-and-hold as on the
    Mac, whose IOKit reading is instantaneous. A scan counts once (a held copy is recognised by being
    less than half an interval after the last scan); `gpuRolling` ends at the last scan, is absent once
    that scan is over 2.5 s old, and restarts after a gap over 2.5 s.
16. A selected remote host without data shows "<host> · <state>" (pending), never the previous host.
17. The app takes `instance.lock` before touching config.json and exits (5 busy / 1 error) when it
    cannot within 30 s; headless duration flags are validated (exit 2 on NaN/inf/garbage).
18. Sharing starts in two steps (`ShareServer::prepare` → `PreparedServer::activate`): the identity
    is prepared off the lock, and only under the app's lifecycle lock does the server read
    `config.json`, save `enabled` and start listening — so "off" during a start leaves nothing
    listening and a device signed out meanwhile stays signed out (review round 2, findings 9, 10).

## Firewall (approved; the installer owns it in phase 3)

Exactly one rule was added on the PC, nothing else changed:

```powershell
New-NetFirewallRule -DisplayName "Thermo (TCP 49286)" -Direction Inbound -Protocol TCP -LocalPort 49286 -RemoteAddress LocalSubnet -Action Allow
```

(Profile: Any by default; Enabled; Riv5 is a Private network.)

## State left behind

- **This Mac:** nothing (temporary account removed, tokens revoked; the isolated `CFFIXED_USER_HOME` test
  home was in the session scratchpad and is deleted). The user's Thermo was never quit or reconfigured.
- **PC:** firewall rule above; `D:\thermo-dev\app` (sources, builds, `run\` scripts and logs);
  `%APPDATA%\Thermo\Sharing` (identity, `config.json` with sharing **off**, `accounts.json` without the test
  account), `%LOCALAPPDATA%\Thermo\History` (minute files), `%APPDATA%\cz.sgdovin.Thermo` (settings, log,
  diagnostics). No Thermo process running, no ETW session left (`logman query -ets`).

## Open TODOs

- **GUI on a real desktop** is still unverified (session 0; a user is logged in at the console now, but I did
  not put windows on their desktop). Settings panes were checked in the browser preview only; the Tauri
  commands behind them run the same `Sharing` functions the headless flags and the loopback test exercise.
  The "visible window" leg of the trace demand needs that session.
- ~~Mac fix for the percentage dust~~ — shipped in Mac 0.15.1 (dca487b); the Rust `Stat` mirrors it.
- ~~One mapping for app and CLI~~ — done in review round 1 (`thermo_core::mapping`).
- The CLI's own `instance.lock` code (`thermo-cli/src/share.rs`) could switch to
  `PrivateDir::lock_instance` (same file and semantics).
- Build number shared by app/CLI/share server (`appBuild`), decided with the updater (phase 3).
- App cost: 0.77 % of a core headless — the sampler renders the full UI snapshot at the sample rate even
  with no window (the tray needs a fraction); render only for open windows.
- `--sharing-info` shows a fresh random host ID when `config.json` does not exist yet (not saved).
- Consider `serde_json/float_roundtrip` in thermo-wire so Rust parses doubles exactly like Swift (validator
  parity on the viewer side).
- Settings → Hosts "Aktualizovat všechny…" (Update all) and the update switches stay disabled until phase 3.

## Focused process ended (mirror of Mac 0.15.2) — 2026-11-12

Bug (Mac and port): focusing a process (click a row) and letting it exit left the main window on the
dead PID for good — cards "—", banner "PID n · PID n". Now, as on the Mac:

1. **Confirmed end → whole machine + note.** A focus is dropped only when the shown host *confirms*
   the end by identity: the snapshot echoes the selection `(pid, birth)` in `selections` and no
   longer lists it (`Focus.memoryState == "gone"`). Not when the process is merely unreadable
   (protected / another user's: the row stays, memory "—", state `denied`), when its birth is not
   verifiable (`unverified`), or when the host is too old to echo selections or has no sample rate
   (`olderHost`). The confirmation must hold for ≥ 2 s **and** ≥ 2 snapshots
   (`ui/src/focusgone.ts`, `FocusWatch`); then the selection is cleared (also on the source, so a
   remote host stops following it) and the banner shows for 10 s:
   CZ "Proces <name> (PID n) skončil v HH:MM — zobrazuji celý počítač." / EN "Process <name> (PID n)
   ended at HH:MM — showing the whole PC." — "celý Mac" / "the whole Mac" when the shown host is a Mac
   (HH:MM = when the end was first seen). Works the same for this PC and for a remote host; a host
   switch clears a pending note.
2. **Name remembered at focus time.** `Selected.name` is set from the clicked row (process table and
   core-detail rows); the banner falls back to it, never to "PID n · PID n".
3. **Other owner-keyed selections.** The core-detail bubble's selected 10 s history column returns to
   live when the column ages out of the 30 shown; its process rows select with the remembered name like
   the table. (Cores themselves cannot disappear; a host switch already resets core and process focus.)

Backend (`adapter.rs`): a selected process that is still alive now **always** has a process row —
also with no CPU in the window, without the trace, and in the shared snapshot (Mac `publishShared`:
`info != nil || memory.status != -2`). Before, a quiet selected process had no row while the trace ran,
which a viewer would now have taken for an ended process. An ended selection keeps being echoed
without a row (unchanged), so Macs and PCs viewing this PC see the end the same way.

Tests: `node --test "ui/test/*.test.ts"` (`npm test`, 5 cases: grace + two snapshots, reappearing /
unreadable process resets the grace, a single late snapshot never drops, new selection resets, CZ/EN ×
PC/Mac texts); Rust `selected_process_row_means_alive` (fails without the backend change: a quiet live
selection had no row). Checks: Mac `cargo test --workspace` 263 passed, clippy clean, `tsc` clean;
PC `cargo test -p thermo-app`, clippy, `tsc`, `npm test` and `npx tauri build --no-bundle` in
`D:\thermo-dev\app` (`target\release\Thermo.exe`, not installed — the installed build 117 and its
ThermoCollector service own the pipe name and port 49286, so no live run was made). Not verified in a
real window (as before, no desktop session was used).
