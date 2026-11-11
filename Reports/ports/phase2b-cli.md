# Phase 2b — `thermo` command line for Windows (Rust)

Date: 2026-11-11 · Branch `feat/windows` · Worktree `~/git/thermo-windows` (base bb7a534) · **Not committed.**
Scope: `ports/crates/thermo-cli` only (plus the `Cargo.lock` entries it adds). Other crates were used through
their public APIs and not edited. Contract: `Docs/CLI.md`, reference `Sources/ThermoApp/{CLI,Commands}.swift`,
`Sources/ThermoCore/CommandLine.swift`.

## Result

| Check | macOS (aarch64) | Windows 11 (x86_64-pc-windows-msvc, `D:\thermo-dev\cli`) |
| --- | --- | --- |
| `cargo test -p thermo-cli` | **20 passed** (4 unit + 16 integration) | **21 passed** (5 unit incl. firewall port parsing + 16 integration) |
| `cargo clippy -p thermo-cli --all-targets -- -D warnings` | clean | clean (incl. all Win32 code) |
| `cargo fmt -p thermo-cli --check` | clean | clean |
| `cargo build -p thermo-cli --release` | ok | ok, `thermo.exe` 4.5 MB |
| Real invocations on the PC | — | `version`, `sensors`, `disks`, `status`, `doctor`, `minutes`, `sharing info`, `accounts` (temp root), `update check` → 15, `widgets reload` → 2: all as specified |
| Live interop PC → this Mac (studio, Thermo 0.14.0 b113) | — | `hosts login` (fingerprint, exit 3) / wrong pin (exit 2, password not sent) / `--test` (exit 0, nothing saved) / saved login + `samples` + `hosts pull-test` + `hosts remove`: **pass**. `hosts test`: **0 snapshots (exit 3) — Mac-side, see Findings** |
| Real profile on the PC | — | unchanged by the CLI (checked before/after; the folders that exist now were created later by the app agent's `thermo-app` at 16:11) |
| State left on the Mac | none: `cli-interop` removed; the app's 15 s sweep dropped its tokens (authorized clients back to 4, accounts as before) |

The 16 integration tests (`tests/cli.rs`) never touch a real profile: every test gets its own temp root and a
fake `System` (service, pipe, firewall, app mutex, PATH), so they give the same result on any machine.

## Command matrix

Implemented = same name, flags, output keys and exit codes as the Mac. Adapted = same command, Windows
equivalent of what it inspects or a documented difference. Unsupported = parsed strictly (usage errors are
still exit 2 first), then a clear message.

| Command | Status | Exit codes | Windows notes |
| --- | --- | --- | --- |
| `thermo version [--json]`, `--version`, `-V` | implemented | 0 | `Thermo 0.15.0 (build 114)`; version from the workspace, build = constant `BUILD` (TODO). JSON keys `build, bundle, executable, version` (bundle = exe directory) |
| `thermo status [--json]` | adapted | 0 | installed app (uninstall registry `DisplayName == "Thermo"`, fallback `%ProgramFiles%` / `%LOCALAPPDATA%\Programs`), this binary, `ThermoCollector` (SCM, read-only: state, pid, program, start type), collector pipe (owner-checked open + hello), app running (mutex + `instance.lock`), sharing, firewall, update (not configured), CLI on PATH. JSON keys: `app, binary, firewall, installed, launcher, pipe, service, sharing, update` (`service`/`pipe`/`firewall`/`app` replace the Mac's `agent`/`helpers`) |
| `thermo doctor [--json]` | adapted | 0 / **1** on any `fail` | checks: app installed, collector service, collector running, collector pipe (fail only while the service runs), sharing configuration, sharing identity (when enabled), firewall rule (blocking rule = fail, missing = warn), update feed (warn: not configured yet), thermo on PATH (warn). Same `{ok, checks:[{check,detail,fix,result}]}` shape and ✓/!/✗ + `→ fix` output |
| `thermo sensors [--json]` | adapted | 0, 1 (collector init failed) | one unprivileged in-process read via thermo-sys (baseline, 1 s, sample; ~1.4 s). Mac keys kept: `gpuPercent, gpuMem` (dedicated VRAM used), `gpuMemAlloc` (null, no counterpart), `memPressure`/`memPressureKernel` (null: Windows has no pressure level, never guessed), `swapUsed` (page file in use), `memUsed` (Task Manager "In use"), `memTotal`, `memoryBreakdown`, `memoryBreakdownDerived`. Windows-only values under one distinct key `windows` (CPU %, temperatures, ADL/NVMe sensors, sensor gaps with reasons, fans, CPU/GPU power, adapters, commit/standby/modified, `elevated`, `needsService`). Human output ends with what needs the service: CPU temperature (PawnIO driver), per-core attribution (ETW), other users' process details (unelevated only) |
| `thermo disks [--json]` | adapted | 0, 1 | `DiskSpace` exactly as Home Hub receives it, per fixed volume (`C:\`, `D:\`…; the Mac groups per physical disk): `name` = model, else label, else mount; `physicalDevice` = `PhysicalDrive<n>`; `temperature` = that disk's NVMe sensor; `dataUsed`/`systemUsed` omitted. Table adds a °C column |
| `thermo minutes [--last <min>] [--limit <n>] [--json]` | implemented | 0, 2 (non-positive / NaN) | thermo-core `MinuteStore::rows` on `thermo_core::paths::history_dir()` = `%LOCALAPPDATA%\Thermo\History` (verified against the running app's files). Times in local time |
| `thermo samples --host <id\|name> [--limit <n>] [--json]` | implemented | 0, 1 (no reply in 15 s), 2 | `RemotePeer` + pull API; a `busy` reply (server's 5 req/s limit) is retried |
| `thermo hosts list [--json]` | implemented | 0, 1 | keys `fingerprint, host_id, hostname, name, port` |
| `thermo hosts add <hostname> --username <u>` | **unsupported** | **2** | SSH onboarding not ported yet; message points to `hosts login` |
| `thermo hosts login <host> --username <u> [--accept-pin] [--label] [--test]` | implemented | 0, **3** fingerprint, 2 any failure (Mac legacy code), **5** app running (not with `--test`) | password from stdin, or a no-echo console prompt when stdin is a terminal (`SetConsoleMode` without `ENABLE_ECHO_INPUT`); pin compare ignores case and spaces; default label `thermo-<computer name>` / `login-test`. Extra hidden `--port <n>` (tests, non-default ports) |
| `thermo hosts remove <id\|name>` | implemented | 0, 2 unknown host, **5** app running | as the Mac: local only, token stays valid on the host |
| `thermo hosts test <id\|name> [--seconds] [--select-pid] [--dump-last] [--subscription-cycle] [--bad-token] [--bad-pin] [--verbose]` | implemented | 0, **3** no snapshots, 2 | same report keys as `--network-test`; `--verbose` logs peer states to stderr; `--dump-last` writes with `write_private` |
| `thermo hosts pull-test <id\|name> [--seconds] [--interval]` | implemented | 0, **4** failed/gap/break, 2 | same report keys as `--pull-test`; polls sequentially every interval |
| `thermo accounts list [--json]` | implemented | 0, 1 | |
| `thermo accounts add <u>` | implemented | 0, 2 no password, 1 invalid username/password or write failure | `accounts.lock` + protected DACL (thermo-core `PrivateDir::set_account`); safe while the app runs; the username is lower-cased like the Mac |
| `thermo accounts remove <u>` | implemented | 0, 1 no such account | |
| `thermo sharing info [--json]` | implemented | 0, 1 (2 with `--json`, Mac legacy) | keys `accounts, authorized_clients, enabled, fingerprint, host_id, peers`; does **not** create a TLS identity (the Mac's does) — empty fingerprint until the app made one |
| `thermo sharing enable` | implemented | 0, 2, **5** | |
| `thermo sharing export-invite <file> --hostname <h> [--client-id]` | implemented | 0, 2, **5** | creates the identity if missing (thermo-share `TlsIdentity::load_or_create`), token hash in `clients`, enables sharing, invite written private |
| `thermo sharing import-invite <file>` | implemented | 0, 2, **5** | 64 KiB bounded read, `PeerInvite::validate`, never our own host id, ≤ 15 peers |
| `thermo sharing revoke-legacy` | implemented | 0, 2, **5** | |
| `thermo widgets reload` | **unsupported** | **2** | "not available on Windows (WidgetKit is macOS only)" |
| `thermo debug askpass-self-test` | **unsupported** | **2** | askpass broker is macOS only |
| `thermo update [apply] / check / rollback / status` (+ hidden `_validate-feed`, `_install-local`, `_run`) | **not configured** | **15** (after strict argument checking: `update chekc` = 2) | "Updates are not configured: the Windows updater … arrives in a later phase" |
| `thermo help [<cmd>…]`, `<cmd> --help`, `-h` | implemented | 0, 2 unknown | unsupported commands say why in their help |
| no arguments | adapted | 0 | prints the overview (the Mac starts the GUI; on Windows the app is `thermo-app.exe`) |

### Legacy flags

`--sensors`, `--disks`, `--list-accounts`, `--add-account`, `--remove-account`, `--sharing-info`,
`--enable-sharing`, `--export-invite … --hostname …`, `--import-invite`, `--revoke-legacy-pairings`,
`--login-host`/`--login-test … --username …`, `--network-test`, `--pull-test` map to the subcommands with the
Mac's legacy conventions: compact sorted JSON, any failure **exit 2** (3 and 4 kept), `--remove-account` of a
missing account prints "No such account" with exit 0, `--add-account` reads stdin without a prompt.
`--reload-widgets`, `--askpass-self-test`, `--add-host` → 2 (unsupported). App modes `--background`,
`--no-widgets`, `--smoke-test`, `--lifecycle-test`, `--verbose` → 2 ("the app is thermo-app.exe"). `--ask-update`
→ 2 (not ported). Unknown flags → 2.

## Windows-specific notes

* **Paths** come from the app agent's new `thermo_core::paths` (`%APPDATA%\Thermo\Sharing`,
  `%LOCALAPPDATA%\Thermo\History`). `THERMO_CONFIG_ROOT=<abs dir>` replaces both with `<dir>\Sharing` and
  `<dir>\History` (tests, copies). On **macOS the variable is required**: the Rust CLI refuses to default to the
  Mac app's own `~/Library/Application Support/Thermo`.
* **App-running guard (exit 5)**, two signals, either one refuses a pairing change:
  1. the Tauri single-instance mutex `cz.sgdovin.Thermo-sim` (tauri-plugin-single-instance 2.5 creates
     `"{identifier}-sim"`), opened with `OpenMutexW(SYNCHRONIZE)`; access-denied counts as present. It is in the
     **session** namespace, so a CLI in another logon session (e.g. a console app + SSH CLI) cannot see it.
  2. an exclusive lock on `%APPDATA%\Thermo\Sharing\instance.lock` (`File::try_lock` = `LockFileEx`), the Mac's
     `instance.lock` flock. The CLI holds it for the whole pairing change. **Coordination needed:** the app must
     take this lock for its lifetime (it does not yet — `status` showed `instance_mutex: true, instance_lock:
     false` against the running app). That makes the guard work across sessions and serialises CLI and app.
  `accounts …` deliberately take only `accounts.lock` (safe while the app runs, as on the Mac).
* **Collector pipe check** uses the app agent's `thermo_service::win::client::CollectorClient::connect` (owner
  must be SYSTEM/Administrators, identification-level SQOS, hello within 3 s). Verified live against the app
  agent's `thermo-service --console` (pid 27812): `reachable (thermo-service 0.15.0)`.
* **Firewall** via COM `INetFwPolicy2` (enumerates all rules; read-only): an enabled inbound allow rule with TCP
  or any protocol whose local ports admit 49286 (lists, ranges, `*`), or an app rule for `thermo-app.exe` without
  ports. Enabled matching block rules are reported separately (`doctor` fails on them). The installer's rule
  name is not fixed yet; `doctor` suggests
  `netsh advfirewall firewall add rule name="Thermo sharing" dir=in action=allow protocol=TCP localport=49286 profile=private`.
* **JSON** matches the Mac's Foundation output byte-for-byte in style: keys sorted at every level (done
  explicitly, so serde_json's `preserve_order`, which another workspace crate may enable, cannot reorder them),
  `"key" : value`, two-space indent, empty containers `[\n\n]`, integral doubles without `.0`, slashes unescaped.
  Subcommands print pretty JSON as Docs/CLI.md says. The Mac prints **compact** JSON for `sensors --json`,
  `sharing info --json` and `hosts test` (they run its legacy handlers); the port prints those pretty and keeps
  compact for the legacy flags — same data, valid JSON either way.
* **Exit codes of legacy-backed subcommands:** on the Mac `hosts login/test/pull-test`, `sharing
  enable/export-invite/import-invite/revoke-legacy` (and `sensors --json`, `sharing info --json`) run the legacy
  handler, so any failure is 2. The port reproduces that (a `Codes::Legacy` marker in the command table) but keeps
  **5 for app running** as Docs/CLI.md specifies. Note for the Mac: its own `hosts login` returns 2, not 5, when
  the app runs (the legacy mutation lock) — a docs/implementation mismatch on the Mac side.
* No-echo prompt and local-time formatting are the only console/time APIs; `out::time` uses
  `SystemTimeToTzSpecificLocalTime` (Windows) / `localtime_r` (Unix).

## Findings outside this crate

1. **studio sends no live snapshots to Rust clients right now.** `hosts test` against studio (from the PC and
   from this Mac via 127.0.0.1) connects (`Connected (Thermo 0.14.0 build 113)`), then `Offline: stream stalled`,
   0 snapshots. thermo-share's own `examples/mac_interop.rs` fails the same way (`only 0 snapshots`), also when
   built from the committed HEAD in a scratch copy, so it is neither the CLI nor the in-progress thermo-share
   edits. The pull API (samples/minutes/disks) works. On the Mac,
   `~/Library/Application Support/Thermo/Diagnostics/state.json` shows `shared_validation_errors: 1095` and
   `last-invalid-shared.json` was rewritten at 16:08 during these tests: studio's Telemetry rejects its own shared
   snapshot (Swift `validate(expectedHost:)`) and so publishes nothing. The Rust validator accepts that same file,
   so the failing rule is Swift-only. The host reports `traceCapability: noSource`, and core groups `Super` (12) +
   `Performance` (24) on `Mac17,15`. Phase 1's streaming check passed earlier the same day. Needs a look on the
   Mac side; not touched here.
2. `PrivateDir::history_dir()` in thermo-core still says `%APPDATA%\Thermo\History`, while the new
   `thermo_core::paths::history_dir()` (which the app writes to) is `%LOCALAPPDATA%\Thermo\History`. The CLI uses
   `paths`. One of the two should go.

## TODOs

APIs implemented locally in thermo-cli that belong in shared crates (`// TODO(move to thermo-core)` in the code):

| Local item | Where | Proposed home | Why |
| --- | --- | --- | --- |
| `BUILD = 114` | `lib.rs` | thermo-core (generated from `Config/BuildNumber.txt`) | app, service, share server (`app_build`) and CLI must agree; the updater orders by build |
| `mapping::disk_space` / `disk_spaces` (thermo-sys `Disk` → wire `DiskSpace`) | `mapping.rs` | thermo-core | `ShareSource::disks` (Home Hub) and `thermo disks` must send identical rows |
| `mapping::memory_breakdown`, `mem_used` (thermo-sys `Memory` → `MemoryBreakdown`, "In use") | `mapping.rs` | thermo-core | the snapshot's `memoryBreakdown` and readings' `memUsed` need the same definition |
| `INSTANCE_LOCK` + `mutation_lock` | `share.rs` | thermo-core `private_files` (`PrivateDir::instance_lock()`) | the app must hold the same lock (see above) |
| `APP_MUTEX`, `SERVICE_NAME`, `APP_EXE`, `PRODUCT` | `platform.rs` | thermo-core (constants) | shared with the installer / app |
| `resolve_host`, `login_label`, `save_peer` (Mac `resolveHost`, `HostFormController.label`, `importPeer`) | `share.rs` | thermo-core | the app's Hosts UI does the same |
| uninstall-registry lookup, SCM state, firewall enumeration | `win.rs` | keep here until the installer (phase 3) fixes the rule name and install path, then share with it | |

Still open in the CLI itself:

* `hosts add` (SSH onboarding of a Mac from Windows) and `--ask-update`.
* `update …` (phase 3); `status`/`doctor` update fields are placeholders (`configured: false`).
* `status.installed.build` is null (the MSI carries only the semver); add the build to the installer's registry
  entry or the exe's version resource.
* The no-echo prompt was not exercised interactively (SSH sessions have no console); stdin paths are tested.
* `doctor` firewall check should match the installer's rule by name once phase 3 defines it.
* Re-run `hosts test` against a Mac once finding 1 is resolved (the client path itself is covered by the
  in-process server test: ≥ 3 snapshots, `gpu_max` 20, bad token → exit 3).

## Files

`ports/crates/thermo-cli/` — `Cargo.toml` (lib `thermo_cli` + bin `thermo`), `src/lib.rs` (context, command
table, help, dispatch), `args.rs` (CLIArgs/CLISpec/ExitCode port), `out.rs` (Swift-style JSON, tables, units,
local time), `legacy.rs`, `local.rs` (version/sensors/disks/minutes), `mapping.rs`, `share.rs`
(hosts/accounts/sharing/samples/tests), `status.rs` (status/doctor), `platform.rs` (System trait), `win.rs`
(Windows probes), `tests/cli.rs`.
