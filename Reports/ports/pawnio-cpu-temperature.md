# CPU temperature via PawnIO (Windows port)

Date: 2026-11-11 · Branch `feat/windows` (worktree `~/git/thermo-windows`) · Not committed.
Scope: `ports/crates/thermo-sys` only, plus `ports/third_party/pawnio-modules/`. Test PC: `ssh windows`
(Ryzen 9 5900X, family 19h model 21h, CPUID(1).EAX `0x00A20F10`; Windows 11 26200; **HVCI on**).

**Result.** The ThermoCollector service can now read the Ryzen CPU temperature (Tctl, which goes on the
wire as `cpuTemperature`), the per-CCD die temperatures (Tccd1 and Tccd2) and the RAPL package power. It
does this through the official signed PawnIO driver, using our own IOCTL client. The values are
plausible, consistent with each other and stable at 4 Hz. One pass costs about 0.1 ms, or about 0.04 % of
one core at 4 Hz. An unprivileged process gets "unavailable (needs the Thermo service and PawnIO)". The
Intel path is implemented and unit-tested but **unverified on hardware**.

## 1. Installed PawnIO

| Item | Value |
| --- | --- |
| Installer | `PawnIO_setup.exe` **2.2.0** (latest, published 2026-03-15), <https://github.com/namazso/PawnIO.Setup/releases/download/2.2.0/PawnIO_setup.exe> |
| Installer SHA-256 | `1f519a22e47187f70a1379a48ca604981c4fcf694f4e65b734aaa74a9fba3032` (matches GitHub's asset digest and the hash on the PC) |
| Installer signature | `Get-AuthenticodeSignature`: **Valid**. Signer `CN=namazso.eu, O=namazso, L=Debrecen, C=HU`, issuer `GLOBALTRUST 2015 CODESIGNING 1`, thumbprint `F380DCC9F706E2756A5047B832FFE719E1BC35F5`, valid 2024-08-02 to 2027-08-05, Microsoft RSA timestamp. FileVersion 2.2.0.0 |
| Install command | `PawnIO_setup.exe -install -silent` (official edition; `-unrestricted` was not used). Exit code **0**, no reboot. The switches come from the installer's own usage text: `[-install] [-uninstall] [-unrestricted] [-debuginfo] [-silent]`. 2.2.0 returns DOS errors and `ERROR_SUCCESS_REBOOT_REQUIRED` (3010) in silent mode |
| Driver | `C:\Windows\System32\DriverStore\FileRepository\pawnio.inf_amd64_a72a2f969b8b7496\PawnIO.sys` 2.2.0, SHA-256 `FCA6E7D58B0CF38DBB913A2B9E532F48629145D395F454B16A9F58E97B8D3940`, signed by **Microsoft Windows Hardware Compatibility Publisher** (WHQL / attestation) |
| Device / service | PnP device `ROOT\PAWNIO\0000` (SoftwareDevice, OK); kernel service `PawnIO`, **Running**, start type Manual (demand-started by PnP) |
| Files | `C:\Program Files\PawnIO\` holds `PawnIOLib.dll` (SHA-256 `D71F6262…F4443`, **not used by Thermo**), `PawnIOLib.h`, `PawnIOUtil.exe` and `uninstall.exe`. The uninstall entry is `HKLM\…\Uninstall\PawnIO` (DisplayVersion 2.2.0.0) |
| **HVCI** | Memory Integrity was on before and after the install (`Win32_DeviceGuard.SecurityServicesRunning` contains 2, VBS status 2, the vulnerable driver blocklist is on). **The driver loads and works under HVCI.** Modules are interpreted bytecode, so loading one creates no new kernel code |

Nothing else was installed (no LibreHardwareMonitor, no WinRing0). To uninstall:
`"C:\Program Files\PawnIO\uninstall.exe" -uninstall -silent` (this is the QuietUninstallString).

## 2. Protocol, in our own words

The protocol was learned from the public interface header `PawnIO/include/pawnio_um.h` (device type,
function codes and device name) and from the driver's IOCTL dispatch, which shows the buffer rules. It is
re-implemented independently in `pawnio_proto.rs` (OS-neutral) and `windows/pawnio.rs`. Thermo does not
link, load or port PawnIOLib or any PawnIO code.

- **Device.** Thermo opens `\\?\GLOBALROOT\Device\PawnIO`; the deprecated `\\.\PawnIO` is a fallback.
  Every IOCTL is `METHOD_BUFFERED` and `FILE_ANY_ACCESS` on device type 41394 (0xA1B2). The device ACL
  allows **Administrators and SYSTEM** only. As LOCAL SERVICE, opening it fails with error 5.
- **One module per handle.** `LOAD_BINARY` (`0xA1B22084`) takes the whole module file: a u32 signature
  length, a 512-byte RSA signature, then the AMX image. The official driver checks the signature against
  its built-in key, then runs the module's `main()`, which can refuse the CPU. Closing the handle unloads
  the module.
- **Calls.** `EXECUTE_FN` (`0xA1B22104`) takes a 32-byte, NUL-padded name (it must start with `ioctl_` and
  be at most 31 characters), then the inputs as little-endian u64 cells. The output is an array of u64
  cells whose length the caller sets. The function's NTSTATUS becomes the IOCTL status.
- **Version.** `VERSION` (`0xA1B22184`) returns 4 bytes, `major<<16 | minor<<8 | patch`. On the PC it
  returns 2.2.0.
- **Serialisation is the caller's job.** The `AMDFamily17` SMN read writes the index at PCI 0:0.0 offset
  0x60 and then reads the data at 0x64. If another tool runs the same pair at the same time, the two
  interleave. Thermo therefore holds the system-wide **`Global\Access_PCI`** mutex around its SMN reads,
  the convention LibreHardwareMonitor, HWiNFO and others use. It waits **10 ms**, the same as LHM. If the
  mutex exists, Thermo opens it. Otherwise it creates it with `D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100001;;;AU)`.
  Plain users cannot create `Global\` objects, so they cannot squat on it first. An abandoned mutex counts
  as acquired. MSR reads need no mutex.

Behaviour measured with `thermo-probe --pawnio-selftest`:

| Case | Result |
| --- | --- |
| Pinned `AMDFamily17.bin` | loaded in 0.41 ms |
| One image byte flipped / one signature byte flipped | refused, `0x80090006` "Invalid Signature" (STATUS_INVALID_SIGNATURE) → `signature_rejected` |
| `IntelMSR.bin` on the AMD CPU | refused, error 50 (`main()` returns STATUS_NOT_SUPPORTED) → `unsupported_cpu` |
| Second load on the same handle | error 1247 (already initialised) |
| Unknown function / wrong arity / MSR not on the module's allow-list | error 2 / 87 / 5 |
| 1000 × `ioctl_read_smn` | 1000 ok, **24.6 µs per call** |

## 3. Decoders and their sources (`src/cputhermal.rs`, OS-neutral, 9 tests)

| Value | Register | Decoding | Source |
| --- | --- | --- | --- |
| **Tctl** (→ `cpuTemperature`) | SMN `0x00059800` `THM_TCON_CUR_TMP` | bits 31:21 × 0.125 °C; −49 °C if bit 19 (`CUR_TEMP_RANGE_SEL`) is set or bits 17:16 = 0b11 (`TJ_SEL`). A raw 0 or 0xFFFFFFFF counts as no data | Linux `drivers/hwmon/k10temp.c` (`get_raw_temp`) |
| **Tccd n** | SMN `0x00059800 + ccd_offset + 4n` | valid only if bit 11 is set, and never on 0xFFFFFFFF; bits 10:0 × 0.125 − 49 °C | k10temp `ZEN_CCD_TEMP*`, `k10temp_get_ccd_support` |
| CCD layout | offsets 0x154 (Zen/Zen+/Zen 2/Zen 3), 0x300 (Mendocino, Rembrandt, Genoa), 0x308 (Zen 4 Raphael/Phoenix, Zen 5 Granite Ridge), 0x1F0 (Zen 5 Turin); 4–16 slots, probed once for the valid bit | table in `zen_ccd_layout` | `k10temp_probe` |
| Tdie | Tctl − offset: 1600X/1700X/1800X 20 °C, 2700X 10 °C, Threadripper 19xx/29xx 27 °C (family 17h only). **The 5900X has none** | `zen_tctl_offset` | k10temp `tctl_offset_table` |
| AMD package power | `C001_0299` ESU bits 12:8 (J = 2^−ESU; 2^−16 here), `C001_029B` 32-bit counter, wrap-safe delta over the real interval | `rapl_*` | AMD PPR 19h (#56214), Linux `arch/x86/events/rapl.c` |
| Intel (**unverified on hardware**) | `1A2h` TjMax bits 23:16 (50–130 °C accepted); `1B1h` package readout bits 22:16, needs CPUID.06H:EAX[6]; `19Ch` core readout with bit-31 valid; RAPL `606h`/`611h` | `intel_*` | Intel SDM vol. 4 |
| CPUID family/model | extended family only when the base family is 0Fh; extended model for 0Fh (and 06h on Intel) | `cpu_family_model` | AMD/Intel CPUID docs |

**Verification status.** Only family 19h model 21h is marked `verified_on_hardware`. Every other Zen
layout comes from the k10temp table and is reported, but flagged unverified in diagnostics. Tctl is the same
register on every Zen. A value outside −20…125 °C is reported unavailable with the raw value, not passed on.

## 4. Implementation (`ports/crates/thermo-sys`)

| File | What |
| --- | --- |
| `src/pawnio_proto.rs` | IOCTL codes and the `CTL_CODE` function, the execute buffer encoder, cell decoder, module layout check, the two **pinned modules** (file, size, SHA-256, release 0.2.11), Win32 error → `PawnIoFailure` (`not_installed`, `access_denied`, `unsupported_cpu`, `signature_rejected`, `module_file`, `other`). 6 tests, including one that checks the committed `.bin` files match the pins |
| `src/cputhermal.rs` | decoders (above) |
| `src/windows/pawnio.rs` | `PawnIo` (open, version, `load_pinned`: size and SHA-256 via CNG `BCryptHash`, hashed and sent from the same buffer, so the file cannot change in between; `execute`), `GlobalMutex` (open-or-create, timed lock, guard), `module_dirs` |
| `src/windows/cputemp.rs` | `detect()` (diagnostics only) and **`CpuThermalReader`**: CPUID → vendor/family → module → CCD probe → passes. Retries the open every 30 s while PawnIO is absent and every 60 s on a module-file or other error, so a PawnIO install is picked up without a restart. Access denied, an unsupported CPU and a rejected signature are not retried. Three consecutive failed passes drop the handle and re-open later. If the mutex is busy, the last reading is held for ≤ 2 s and then reported as a gap with the reason |
| `src/windows/collector.rs` | `CollectorConfig { pawnio, pawnio_modules }` with `WindowsCollector::with_config`; `new()` = PawnIO on. In each sensor pass (250 ms): Tctl → `Sensor{id:"cpu.tctl", kind: Cpu}`; Tccd → `cpu.tccd1…` with label "CPU CCD 0 (Tccd1)", kind **`CpuDie`**; Tdie (offset models) → `cpu.tdie`, `CpuDie`. Timing key `timing_us.cpu_thermal`. Power: PDH Energy Meter stays `power.cpu`; the PawnIO value is added to `power.extra` ("CPU package (PawnIO RAPL MSR)") and becomes `power.cpu` only when PDH has none. Diagnostics key `cpu_thermal_pawnio` |
| `src/model.rs` | new `SensorKind::CpuDie` (so `cpuTemperature` = max over `Cpu` = Tctl, never a Tccd); `#[serde(other)]` on `Other` so a future kind cannot break an older reader of the pipe |
| `src/bin/thermo-probe.rs` | `--cpu-temp SECONDS [--hz] [--lines]`, `--pawnio-selftest`, `--no-pawnio`, `--pawnio-modules DIR`; the default document shows the sensors and `cpu_thermal_pawnio` |
| `examples/allcore.rs` | an all-core load (one thread per logical CPU, prints its PID, exits after N s) |
| `ports/third_party/pawnio-modules/` | `AMDFamily17.bin`, `IntelMSR.bin` (official signed, unmodified), `COPYING` (LGPL-2.1), `README.md` (source, version, hashes, shipping rule) |

**Module lookup order** (the SHA-256 pin makes every location equally safe): explicit directory, then
`%THERMO_PAWNIO_MODULES%`, then `<exe dir>\pawnio\`, then `<exe dir>\`, then the source tree's
`third_party/pawnio-modules` (development builds).

**Quality.** `cargo test -p thermo-sys`: 61 tests pass on the Mac and 71 on the PC (the extra ones are
CNG SHA-256, the committed-module hashes and mutex timeout). `cargo clippy --all-targets -D warnings` and
`cargo fmt --check` are clean on both. `thermo-cli` still builds.

## 5. Measurements on the PC

There was **no truly idle window**. Other agents were compiling on the PC the whole time: about 15 % total
CPU and roughly 95 W package power, mostly on CCD 0. A wait of up to 10 min for less than 5 % CPU never
succeeded. The "before load" numbers are therefore light load. The unloaded CCD reads 45–49 °C, which is a
fair proxy for idle die temperature.

| Phase (thermo-probe `--cpu-temp`, 4 Hz) | Tctl °C (min / mean / max) | Tccd1 (CCD 0) | Tccd2 (CCD 1) | PDH pkg W | PawnIO pkg W |
| --- | --- | --- | --- | --- | --- |
| background only (other agents' builds), 17 s | 75.9 / 76.7 / 77.4 | 73.7 | **48.7** | 99.4 | 101.1 |
| `allcore 40` (24 threads), steady 30–59 s | 86.4 / **87.1** / 87.4 | 87.0 | 83.8 | 166.8 | 169.6 |
| cool-down 62–80 s (background resumed) | 79.4 / 81.2 / 85.6 | 76.3 | 57.8 | 117.3 | 119.8 |
| repeat load, probe AboveNormal priority | mean 86.5, max 87.3 | 86.5 | 83.3 | 167.0 | 170.0 |
| only CCD 0 loaded (affinity 0xFFF, 12 threads) | 90.1 | **90.0** | 64.7 | 141.6 | |
| only CCD 1 loaded (affinity 0xFFF000) | 82.4 | 66.8 | **81.9** | 129.6 | |

- **Plausibility.** 87 °C at 167 W PPT under an all-core load is in the expected range for a 5900X; PPT
  above stock 142 W means PBO is on. The unloaded CCD at about 48 °C is also typical.
- **Consistency.** Under steady load Tctl equals max(Tccd) to within 0.1 °C on average (single-CCD load:
  90.12 vs 90.0 and 82.35 vs 81.94). In transients Tctl leads by 3–5 °C, because it is the SMU's filtered
  control value. Loading one L3 domain at a time showed that **topology "CCD n" = SMN slot n = Tccd n+1**,
  which is why the label reads "CPU CCD 0 (Tccd1)".
- **Stability at 4 Hz.** 0 read errors and 0 gaps across all runs (more than 700 passes). The step between
  consecutive Tctl samples averages 0.01 °C (max 0.125) under steady load and 0.06–0.13 °C (max 0.5) during
  ramps. The Tctl LSB is 0.125 °C.
- **Power cross-check.** PawnIO RAPL reads **1.7–2.1 % above** the PDH Energy Meter in every phase (for
  example 169.6 vs 166.8 W). Per sample the difference ranges from −9 % to +25 %, because the two read over
  different intervals during transitions. Both read the same RAPL counter, so the steady offset is probably
  a scaling or interval difference inside Windows EMI (not investigated). PDH stays the primary source.
- **Cost.** One pass (3 SMN reads under the mutex plus 1 MSR) takes **97 µs at p50, 127 µs at p95, 177 µs
  at max**. Open, module load and CCD probe take about 1.0 ms once. `--bench 60 --hz 4` (processes at 1 Hz),
  two runs each:

  | | self CPU, % of one core | `cpu_thermal` part |
  | --- | --- | --- |
  | with PawnIO | 1.192, 1.194 | 94–101 µs mean, p99 119–136 µs |
  | `--no-pawnio` | 1.167, 1.183 | 0.6 µs |

  That is **+0.01 to +0.03 percentage points**, consistent with 4 × 0.1 ms/s ≈ 0.04 %, and within run-to-run
  noise. Memory is unchanged.
- **Contention.** A PowerShell process held `Global\Access_PCI` for 4 s during a 4 Hz run. Thermo held the
  last value for 2 s, then reported "PawnIO SMN read skipped: Global\Access_PCI held by another monitoring
  program…", and recovered on the first pass after release. 12 timeouts, 0 errors, no deadlock. Sample
  lateness stayed at 0.5 ms or below. A timed-out wait costs up to about 25 ms (Windows timer granularity
  around the 10 ms timeout) inside the 250 ms budget.
- **Privilege.** As **SYSTEM** (one-shot scheduled task, `nt authority\system`) and as an elevated
  admin, the reader works. As **LOCAL SERVICE** (not an administrator) it reports
  `failure: access_denied` with the reason "unavailable (needs the Thermo service and PawnIO): the PawnIO
  device is restricted to Administrators and SYSTEM".
- **Through the service.** I built HEAD's `thermo-service` (the working tree's copy was mid-edit by another
  agent) with this thermo-sys and ran it as `--console --pipe \\.\pipe\thermo-collector-pawnio-test`.
  `pipe-client` received "CPU (Tctl) 78°C", "Tccd1 74°C" and "Tccd2 48°C", and `cpu_power_w` 100 W, at
  4 Hz. The service used 1.1–1.3 % of one core with one 4 Hz subscriber. I did not touch the installed
  service, its pipe or `%ProgramFiles%\Thermo`.
- **Cadence under full load (not a PawnIO issue).** During the 24-thread load the normal-priority probe
  missed 25 of 321 slots, with lateness up to 0.53 s. At AboveNormal priority it missed 6. The sensor read
  itself never failed. See the service recommendation below.

## 6. Licence compliance

- **PawnIO driver (GPL-2.0-or-later with exception).** Thermo is an independent program that talks to
  PawnIO **solely through the device IO control interface**: `CreateFileW` and `DeviceIoControl` with our
  own encoder. We do not link, load or ship PawnIOLib, and we do not copy or port any PawnIO code. The
  protocol summary above is in our own words, and the constants are interface facts. The driver is not
  bundled; the user installs the official signed setup.
- **Installer redistribution.** The installer itself says "This installer can be redistributed
  unmodified". The PawnIO.Modules wiki also says official binary editions may be redistributed and
  recommends sending users to pawnio.eu. Bundling `PawnIO_setup.exe` unmodified in the MSI as an opt-in
  therefore looks permitted. I still recommend asking the author before shipping it, as the coordinator
  had already noted.
- **Modules (LGPL-2.1-or-later).** These are the official signed `AMDFamily17.bin` and `IntelMSR.bin` from
  release 0.2.11, unmodified (modifying one would break its signature anyway), and pinned by SHA-256. They
  are committed under `ports/third_party/pawnio-modules/` with `COPYING` and a README giving the source URL,
  tag, sizes and hashes. They total 16 KB, so committing them is cheaper and more reproducible than
  downloading at build time, and well under the repo's large-file line. They run inside the driver and are
  not linked into Thermo; we ship them next to Thermo as separate files. LGPL obligations: ship the licence
  text and a pointer to the corresponding source (the README links tag 0.2.11), and do not restrict
  replacing them. A user who swaps in another module fails the hash pin, which only disables the feature;
  it does not prevent the replacement itself.
- **k10temp, Intel SDM, AMD PPR.** Only register addresses and formulas (facts) were taken from these; the
  code and tables were written fresh.

## 7. What the other agents must change

- **Installer.**
  1. Install `ports/third_party/pawnio-modules/{AMDFamily17.bin, IntelMSR.bin, COPYING, README.md}` to
     **`%ProgramFiles%\Thermo\pawnio\`**, the `pawnio` subfolder next to `thermo-service.exe` that the
     collector searches first.
  2. Optionally, behind a checkbox that is **off by default** ("Install the PawnIO driver for CPU
     temperature"), run the official `PawnIO_setup.exe -install -silent`. Verify its Authenticode signature
     and the pinned SHA-256 first. Treat 0 and 3010 as success. If `HKLM\…\Uninstall\PawnIO` already
     exists, skip it.
  3. Never uninstall PawnIO with Thermo: other tools share it.
  4. The service does not need a restart after PawnIO appears; it retries every 30 s.
- **Service.**
  - No change is required: `WindowsCollector::new()` enables PawnIO, and as LocalSystem it can open the device.
  - Recommended: log `collector.cpu_thermal().reason()` once at start, so the service log says why there is
    no CPU temperature.
  - Recommended: run the sampling thread at `THREAD_PRIORITY_ABOVE_NORMAL`. Under an all-core load a
    normal-priority sampler loses 4 Hz cadence; this is independent of PawnIO.
  - `--no-pawnio` / `CollectorConfig{pawnio:false}` can be exposed as a service flag if wanted.
- **App and wire.**
  - `cpuTemperature` already equals the max over `SensorKind::Cpu`, which is now exactly Tctl. No mapping
    change is needed, and the tray's CPU temperature bar starts working.
  - The pipe carries `SensorKind::CpuDie`. The app, CLI and service must use a thermo-sys that includes the
    new variant. They share the workspace, but a pre-change binary would fail to decode such a sample.
  - Optional UI: show `cpu.tccd*` in the CPU card details, and show `portStatus.cpuTemperatureReason`
    unchanged.
  - The power source string "PawnIO RAPL package energy MSR" contains "rapl", so `power_source()` maps it
    to `rapl`.
- **CLI.**
  - `needs_service()` appends "; read by the ThermoCollector service" to any reason containing "PawnIO". For
    the new access-denied reason, which already says "needs the Thermo service", that is redundant. Use the
    reason verbatim when it contains "Thermo service".
  - `thermo sensors` could list the `CpuDie` sensors.
- **Docs.** `Docs/PORTS.md`'s temperature row is still accurate. Once this lands, add that the PawnIO
  path is implemented: AMD Zen verified on the 5900X, Intel unverified.

## 8. Open items

- Intel `IntelMSR` path: unverified on hardware; it needs a test on any Intel PC. Per-core
  `IA32_THERM_STATUS` would need thread affinity per read and is not implemented; package only.
- Zen 2, Zen 4 and Zen 5 CCD offsets (and Tdie offsets) come from the k10temp table and are unverified here.
- True idle temperature: re-measure on a quiet PC (`thermo-probe --cpu-temp 60 --hz 4`).
- The 1.7–2 % RAPL gap between PawnIO and the PDH Energy Meter is unexplained.
- **Fans and board temperatures:** later, via the `LpcIO` module (SuperIO, Nuvoton/ITE). That needs the
  `Global\Access_ISABUS.HTP.Method` mutex and chip detection, and is a separate task.
- Ask the PawnIO author whether bundling `PawnIO_setup.exe` in the MSI is fine, despite the installer's
  "can be redistributed unmodified" string.

## Reproduce (on the PC, elevated, `D:\thermo-dev\pawn\ports`)

```bat
cargo test --release -p thermo-sys
cargo build --release -p thermo-sys --bins --examples
target\release\thermo-probe.exe --pawnio-selftest
target\release\thermo-probe.exe --cpu-temp 30 --hz 4 [--lines]
target\release\thermo-probe.exe --bench 60 --hz 4 [--no-pawnio]
start /b target\release\examples\allcore.exe 40     & rem prints its PID, exits after 40 s
```

Scripts used: `D:\thermo-dev\pawn\scratch\*.ps1` (install, measure, unpriv, contend, ccdmap, prio). Raw
results are in `D:\thermo-dev\pawn\scratch\m\` and are not committed.
