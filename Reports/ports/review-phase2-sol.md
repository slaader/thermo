# Thermo Windows/Linux port — phase 2 independent review

Reviewed 2026-11-11: `7e453a5`, `git diff bb7a534..7e453a5`, branch `feat/windows`, worktree `/Users/sgdovin/git/thermo-windows`.

Read `AGENTS.md`, `Docs/PORTS.md`, `Docs/CLI.md`, both phase 2 handoffs, the four phase 1 review reports and the relevant Swift reference paths. Checked the source-label change in Mac commit `6373f3e`. Only this report was written in the worktree; no source edits or commits. The pre-existing untracked `AGENTS.md` was left alone.

## Verification and limits

- `cd ports && cargo test --workspace`: **179 passed**, including the Swift file-interop test and TLS loopback tests.
- `cd ports/app && npm run typecheck`: passed.
- Five additional isolated Rust checks reproduced findings 1–4 and 6 below using the existing compiled dependencies and production modules. Compiler input and temporary binaries were disposable; no test/source file was added to the repository. For finding 1 only, the compiler input added a synchronization gate immediately before installing the new server into `Sharing.server`; this controls scheduling without changing the production decisions being tested.
- Findings 5, 7 and 8 are verified by source/control-flow comparison; their proposed end-to-end regression tests were **not** executed. No Windows console/GUI run, Windows API fault injection, live Home Hub test or real-daemon test was performed in this review. Earlier agents' live results are background, not claimed as independently rerun evidence.

## Findings

### 1. P1 — Turning sharing off can leave the share server accepting connections

**Where:** `ports/app/src-tauri/src/sharing.rs:243–248`, `:253–274`.

**Effect:** `start_server` checks `enabled` before acquiring the mutex to install the server. If the off command runs between that check and the assignment, it sets the atomic to false, finds no installed server and saves `enabled=false`. Startup then installs its still-enabled server. Both the UI's `enabled` and `config.json` say off, but the TLS listener remains open, with the running server's older enabled configuration. The off operation therefore fails to enforce the user's access decision. The next account login can also save that older enabled configuration back to disk.

**Executed evidence:** Pause startup immediately after the final enabled check, call `set_enabled(false)` to completion, resume startup, and fetch the pin over a real loopback TLS connection. Result:

```text
off race: UI enabled=false, disk enabled=false, listener running=true, TLS pin length=64
```

The server's login gate uses its own `st.config.enabled` (`thermo-share/src/server.rs:281`), which is still true in this schedule. No firewall bypass or public-address bypass is asserted.

**Fix (minimal):** Serialize the desired-state transition and final server installation under the same lifecycle lock, with a generation check covering asynchronous startup. An off operation must invalidate an in-flight start and shut down any server it produces. Use the same serialization for handing config ownership to the server, so peer changes during startup cannot be superseded by its old config copy.

**Test:** Gate startup at the check/install boundary; turn sharing off; finish startup. Require no installed server, saved enabled=false, and refusal of new TLS connections. Also mutate a peer during startup and require it to survive server installation and a subsequent token save. Cover off→on while an earlier start is still pending.

### 2. P1 — Interactive password input proceeds when disabling echo fails

**Where:** `ports/crates/thermo-cli/src/share.rs:123–137`; Windows implementation `ports/crates/thermo-cli/src/win.rs:355–369`.

**Effect:** `quiet = interactive && set_echo(false)` conflates redirected stdin with failure to protect an actual terminal. When stdin is a terminal and `GetConsoleMode`/`SetConsoleMode` fails, `quiet` is false but `read_line` still runs. The password is then entered with the terminal's existing echo state, potentially appearing on screen or in console recordings. There is no error or explanation. This affects the normal `accounts add` and confirmed `hosts login` paths and violates their no-echo password contract.

**Executed evidence:** Call the production `read_secret` with `interactive=true`, a `System` whose `set_echo(false)` returns false, and a tracked input stream. It consumes and returns the password; stderr is empty. The branch is reproduced; a real Windows console API failure was not induced.

**Fix (minimal):** For interactive input, refuse to read if echo cannot be disabled. Return a diagnostic recommending redirected stdin. Restore the exact previous console mode with a guard on all exit paths, rather than unconditionally turning echo on.

**Test:** With an interactive fake console that refuses echo suppression, require no input consumed, no account/network operation and a nonzero error. Keep redirected-stdin coverage, and test successful suppression plus restoration on read failure.

### 3. P1 — Unavailable power components become measured zero watts

**Where:** `ports/app/src-tauri/src/adapter.rs:409–430`, `:457–459`, `:904–906`; consumer `ports/app/ui/src/dashboard.ts:240`.

**Effect:** When either CPU or GPU power exists, the adapter creates a complete `PowerValues`, substituting `0.0` for the missing component and labeling the block `estimated=false`. A common GPU-only ADL/NVML host therefore reports CPU power as measured **0 W**. The local UI always requests extended sources, so this occurs even with the default-off sharing switch. When extended sharing is enabled, Mac 0.15 receives the same false CPU measurement. Pull readings/minutes also get a partial sum in their unqualified `power` field. The inverse happens on a CPU-only host. Availability and coverage changes are averaged together as if the missing readings were real zeros.

**Executed evidence:** Feed more than five seconds of valid samples with CPU power unavailable and GPU power 120 W. Production snapshot:

```text
missing CPU power: source=adl, estimated=false, cpu=0 W, gpu=120 W
```

**Fix (minimal):** Preserve component availability. With the current all-components wire shape, omit complete power values/total when the required measurements are unavailable; expose a measured partial component through an explicitly optional local field if desired. Reset or separate accumulation when component availability/source changes. Do not use a source label as a substitute for availability.

**Test:** GPU-only, CPU-only, both available, and a source disappearing halfway through the five-second window. Missing CPU/GPU must render unavailable and must not become zero in shared values, history or the unqualified total. Genuine measured zero must remain distinguishable.

### 4. P1 — GPU rolling load and history put a measured interval in the following interval

**Where:** `ports/app/src-tauri/src/adapter.rs:332–338`, `:374–403`, `:832–834`; `ports/crates/thermo-core/src/history.rs:184–217`.

**Effect:** Windows GPU percentages are rates over `GpuSection.interval_ms` ending at the GPU scan. Per-process GPU correctly enters `GpuPercentWindow` over that preceding interval. Total GPU instead goes through `HistoryBins::add_sensor`, which holds the previous value forward until the next sample. This shifts total rolling/history accounting relative to the measured work and relative to the process GPU values. It is especially clear at the supported 1 Hz rate: a fully busy measured second can show a 0% one-second GPU average. The same placement error moves work across ten-second column boundaries. Temperature sample-and-hold is appropriate; copying it for an interval rate is not.

**Executed evidence:** At 1 Hz, feed a zero GPU interval followed by an interval whose total and sole consumer are both 100%. Query the one-second view:

```text
1 s GPU: total now=Some(100.0), total rolling=Some(0.0), process 1 s=100
```

**Fix (minimal):** Ingest total GPU once per new GPU scan over its actual `[scan_time - interval, scan_time)` interval, into both rolling and ten-second GPU bins. Keep temperature's sample-and-hold path separate and avoid counting held copies as new rate observations.

**Test:** Step 0→100→0 at 1/2/4 Hz, including a transition across a ten-second boundary. Require total rolling values and integrated history to match the supplied intervals; a single consumer with the same rate should agree with the total over each window.

### 5. P2 — App startup continues after failing to acquire `instance.lock`

**Where:** `ports/app/src-tauri/src/main.rs:1022–1037`, `:1047–1078`; config initialization `:930–940`; CLI guard `ports/crates/thermo-cli/src/share.rs:35–56`.

**Effect:** A busy lock or lock error is only logged; startup continues with `_instance=None` and starts the collector/sharing path anyway. The lock therefore does not serialize app startup against a CLI pairing mutation or an app in another logon session. For example, a CLI can hold the file while logging in; an app starting in another session ignores the failed acquisition, loads config and starts a server, then the CLI saves its peer against that running app. The app's later token/config save can lose the CLI change. Even successful startup initializes/saves config before taking the lock. The session-local single-instance mutex does not close the cross-session gap, as the CLI handoff itself explains.

**Fix (minimal):** Acquire the shared file lock before any config initialization or mutation. On WouldBlock, exit/report busy or wait and retry; on an I/O error, fail closed. Do not start config-owning subsystems without the lifetime lock. Share this acquisition implementation with the CLI.

**Test:** Hold the CLI mutation lock and start the app using a separate session or a startup harness without the Tauri mutex shortcut. Require no config access/mutation and no share server until the lock is released. Test an acquisition error too, plus two app instances sharing the same data directory.

### 6. P2 — `NaN` duration options panic instead of returning usage exit 2

**Where:** `ports/crates/thermo-cli/src/share.rs:298–302`, `:318`, `:466–486`; related app test flag `ports/app/src-tauri/src/main.rs:537–540`.

**Effect:** Rust accepts `NaN` as `f64`; `clamp` preserves it. `Duration::from_secs_f64` then panics. `hosts test <saved-host> --seconds NaN` exits through Rust's panic path rather than the contractual usage error. `hosts pull-test` has the same problem for seconds and interval. Other malformed strings silently select defaults, so a typo can start a long network test instead of being rejected before network access.

**Executed evidence:** Run the actual CLI dispatcher against an isolated valid saved peer, with `hosts test test --seconds NaN`, inside `catch_unwind`. It panics at duration conversion:

```text
cannot convert float seconds to Duration: value is either too big or NaN
hosts test --seconds NaN panics=true
```

**Fix (minimal):** Parse present numeric options strictly, reject nonfinite values and invalid ranges with `CliError::Usage`, and validate before peer/network setup. Apply the same finite/range checks to the app's headless durations.

**Test:** `NaN`, infinities, malformed strings, zero and negative values for each numeric option. Assert exit 2, no panic and no network/peer setup; retain valid boundary-value tests.

### 7. P2 — Selecting a host without a snapshot leaves the previous host's dashboard visible

**Where:** `ports/app/src-tauri/src/remote.rs:172–175`; `ports/app/src-tauri/src/main.rs:754–775`, `:785–788`; `ports/app/ui/src/main.ts:202–210`.

**Effect:** On selection of a saved host that has never supplied a snapshot, `snapshot_json` returns None. The sampler sends no replacement and retains the old `latest`; the settings event changes the host picker and refreshes the existing frontend snapshot. The screen can consequently keep showing this PC or another host indefinitely under the newly selected entry, without that new host's connecting/offline status. The dashboard's small source-name line still names the old host, but there is no explicit pending-state transition. A newly opened window can also receive that stale global `latest`. The Mac explicitly replaces its view with `Snapshot()` when the selected remote has no snapshot (`Sources/ThermoApp/HostsUI.swift:21`).

**Fix (minimal):** Clear the displayed snapshot on host selection and deliver a host-specific connecting/offline state when there is no data. Clear/update backend `latest` as well. Preserve a stale snapshot only when it belongs to the selected host, with its age/state visible.

**Test:** Start with local data, select a saved unreachable host with no cached snapshot, then open another main window. Both must show that host's unavailable/connecting state and no previous-host measurements. Also cover switching between two remotes and a selected-host reconnect.

### 8. P2 — Duplicated app/CLI disk and memory mapping already produces different results

**Where:** `ports/app/src-tauri/src/adapter.rs:478–500`, `:854–891`; `ports/crates/thermo-cli/src/mapping.rs:16–55`.

**Effect:** The same collector disk is named by volume label/mount in the app and Home Hub API, but by drive model first in `thermo disks`. A disk with device `Samsung SSD`, label `Data`, mount `D:\` therefore has different names across the two supposedly equivalent interfaces. The app also emits nonpaged kernel memory as `memoryBreakdown.wired`, while `sensors --json` omits it for the same `Memory`. This is present observable drift, not merely a hypothetical duplication concern; both handoffs acknowledge portions of it. Separate truncation/filter policies will make further divergence easy.

**Fix (minimal):** Put collector→wire disk and memory conversion in one shared module and call it from both paths, with a deliberate option for extended source fields. Pick and document one Windows disk naming policy.

**Test:** Feed identical synthetic Disk/Memory values to the app snapshot/pull API and CLI mapping. Require identical common wire fields, including device/label precedence, nonpaged pool, missing values and invalid-row filtering.

## Focused checks without new findings

- The share listener deliberately binds dual-stack `[::]:49286`; `Hub::accept` applies the private/loopback/link-local source-address check before TLS/session work, including canonical IPv4-mapped addresses. This is an address-class restriction, not proof that an interface is a trusted private Windows network. Installer firewall scope still belongs to phase 3. The CLI firewall probe enumerates rules rather than establishing effective reachability; profile, address and interface applicability are not proven by its current success message.
- The settings host form has a distinct pin-display/confirmation step. It calls only `host_fetch_pin` first; password-bearing `host_add` uses a fresh TLS connection pinned to the confirmed DER fingerprint. The CLI similarly compares `--accept-pin` before reading/sending the password. No password logging or plaintext password persistence was found on those paths. Account forms clear password inputs before submission; host-login inputs are cleared when the login resolves, rather than immediately on submission.
- The capability file grants the three local windows core/event/window operations, with no shell, filesystem or privileged service-command plugin. All registered custom commands are available to the local webviews; none invokes a root installer or executes an arbitrary supplied program. Renderer-driven pairing/account changes are expected application authority. No remote-content IPC grant or data-to-HTML path for host/process names was found. This is inspection, not a renderer exploit test.
- App and CLI both use `CollectorClient`, which opens via the reviewed `PipeConn::open`: identification SQOS, trusted SYSTEM/Administrators owner check through the handle, then hello. Existing protected-DACL, same-handle secret reads and private-at-creation writes remain in use. Windows-specific enforcement was not rerun here.
- Unlike the initial prompt's warning, this commit **does** add `Rules::MAC_0_14` / `MAC_0_15` and the 1–32-byte ASCII source-label mirror. Shared output defaults to the old rules with extended sources omitted; the viewer validates with the new rules. The source-label predicates match `6373f3e`; no default emission of `rapl+adl`/`wddm` to old Macs was found. The unresolved power defect is availability, not source-label validation.
- CPU percentages retain 100% per core, process CPU converts percent to core equivalents, and fallback core shares remain empty with `traceAvailable=false`. Trace linger is client-owned, with the service default changed to zero to avoid double linger. Existing cursor/minute/rolling fixtures passed. No additional verified cursor or sequence contract break was found.
- The two history-directory definitions have already been reconciled for the default path: `PrivateDir::history_dir` delegates to `paths::history_dir` for that root. The old APPDATA/LOCALAPPDATA discrepancy in the CLI handoff is stale at this commit. Build-number/updater, Linux collector and installer omissions are explicit later-phase scope, not new findings here.

**Counts: 4 P1, 4 P2.**

## Resolution — finding 2 (P1, interactive password with echo on)

Fixed in `ports/crates/thermo-cli` (uncommitted, on top of `7e453a5`).

- `System::set_echo(bool) -> bool` was replaced by `System::suppress_echo() -> Result<EchoGuard, String>`. It saves the current mode, clears echo, **reads the mode back to verify** that echo is off, and returns a guard. The guard restores the **exact saved mode** when dropped, on every path including EOF and read errors. Windows: `GetStdHandle`/`GetConsoleMode`/`SetConsoleMode` (`ENABLE_ECHO_INPUT`) in `win.rs`. Unix: termios `ECHO` in `platform.rs`.
- `share::read_secret` now returns `Result`. When stdin is a terminal and suppression fails, it reads **nothing** and returns a usage error (exit 2): `cannot turn off echo on this terminal (<reason>); the password was not read. Pass it on stdin instead …`. Redirected stdin (not a terminal) is read as before, with no console call. `hosts login` reaches this point only after the fingerprint check, so no password-bearing connection is made. Legacy `--add-account` now also goes through `read_secret`. It previously read a terminal line with echo on, as the Mac's `readLine` does.
- Tests (`tests/cli.rs`):
  - `terminal_password_is_refused_when_echo_cannot_be_disabled`: interactive fake console that refuses suppression. Covers `accounts add`, `--add-account` and `hosts login --accept-pin` against an in-process share server. It requires exit 2, **0 input bytes consumed**, no accounts.json, no saved peer and no new server token, while redirected stdin still works. **Failed before the fix** (the password was read and the command exited 0) and passes after.
  - `terminal_password_with_echo_off_and_restored`: suppression succeeds. It checks the prompt on stderr and the log `off → restored` for a normal read, for EOF and for a failing reader.
- Real checks on windows-28:
  - Refusal: stdin was a named pipe `\\.\pipe\msys-…-pty9-from-master`. Rust's `is_terminal` reports a Git Bash/mintty pipe like this as a terminal, yet it is not a console. `GetConsoleMode` genuinely failed (`0x80070006`) and the result was exit 2 with the message above. The writer got "Pipe is broken" because thermo never read the password, and no accounts.json was created.
  - Success: `ssh -tt` (ConPTY console). The prompt appeared, the typed password was not echoed, and the account was saved, then removed with the temp root.
- Mac + Windows: `cargo test -p thermo-cli` (19 integration tests), clippy `-D warnings` and fmt clean.

## Resolution — finding 6 (P2, `NaN` durations panic)

Fixed in `ports/crates/thermo-cli` (uncommitted).

- New `Args::number(name, default, lo, hi)`, `Args::positive(name, default, hi)` and `Args::integer(name, default, lo, hi)`. A present option must parse, be finite and lie in range; otherwise it is `CliError::Usage` (exit 2), e.g. `--seconds must be a number from 5 to 600 (got 'NaN')`. These checks run **before** the saved peer is loaded or any runtime/connection starts:
  - `hosts test`: `--seconds` 5–600, `--select-pid` 1–2³¹−1
  - `hosts pull-test`: `--seconds` 5–3600, `--interval` 0.5–60
  - `samples`: `--limit` 1–600
- The legacy flags `--network-test` / `--pull-test` map to the same code. `minutes --last/--limit` and `hosts login --port` already rejected non-finite, zero, negative and malformed values and are unchanged.
- Deliberate difference from the Mac: an out-of-range value is now rejected instead of clamped to the range. Malformed values were previously replaced by the default silently.
- Test `numeric_options_are_validated_before_any_network`: 55 cases. Each option gets `NaN`, `nan`, `±inf`, `infinity`, `1e400`, malformed text, empty, zero, negative and just-out-of-range values. The saved peer points at a closed port. Every case must exit 2 with a `thermo:` message, without a panic (`catch_unwind`) and within 2 s (no network test started). The legacy spellings are included, and valid boundary values of `minutes` are accepted. **Failed before the fix** (panic `cannot convert float seconds to Duration` on `hosts test mini --seconds NaN`) and passes after. A real run on windows-28 (release build) gave exit 2 for the NaN/inf/abc cases.
- Not changed here (other crate, owned by the app agent): the app's headless duration flags (`ports/app/src-tauri/src/main.rs:537–540`), which the review also mentions.

## Resolution

Fixed by the phase 2a (app) agent, uncommitted on top of `7e453a5`. Every regression test below was
run against a mutation restoring the old behaviour and **failed** there, then passed with the fix
(finding 7: the pre-fix path is asserted inside the test). Checks after the fixes: macOS
`cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` clean; Windows
(PC `D:\thermo-dev\app`) clippy clean and every crate's tests pass except thermo-cli
`docs_command_rows_resolve`, which reads `Docs/CLI.md` and the PC copy holds only `ports/`
(environment, not code); `tsc --noEmit` clean; `npx tauri build` on the PC.

### 1. Sharing off during an in-flight start — fixed

`Sharing` (`app/src-tauri/src/sharing.rs`) has a lifecycle lock with a generation (`life`). Every
on/off bumps the generation under it; every config change made while no server is installed runs
under it (`change_config` → `change_config_locked`); a started server is installed only under it and
only if the generation is unchanged and sharing is still wanted. A start overtaken by "off" is
`disable()`d (saves `enabled=false`, closes the listener); one overtaken by off→on is `shutdown()`
and the next sample starts a fresh server. Before installation the server adopts the peers on disk
(`modify_config`), so a peer saved during startup is not replaced by its stale copy.
Tests (gate = test hook between "started" and "installed"): `off_during_start_leaves_nothing_listening`
(no server, disk off, TLS refused), `off_then_on_during_start_ends_with_one_running_server`,
`peer_added_during_start_survives` (peer survives installation and a token save from a real login).

### 3. Missing power component reported as measured 0 W — fixed

`adapter.rs`: a power block (and the readings' unqualified `power` total) is formed only while CPU
**and** GPU power are both measured; a missing component is never 0 W. A change of availability or
source resets the 5 s `PowerAccumulator`. A single measured component is shown locally only
(`localPower` UI field, dashboard header falls back to it); the wire never carries it. Genuine 0 W
stays a measurement. Test `missing_power_component_is_not_zero_watts` (GPU-only, CPU-only, CPU lost
mid-window, measured 0 W).

### 4. GPU rolling/history shifted into the following interval — fixed

New `HistoryBins::add_gpu_interval(start, end, gpu)` (thermo-core) puts a rate measured over
`[scan − interval, scan)` into the rolling GPU window and the 10 s columns over exactly that interval.
The adapter calls it once per new GPU scan and no longer passes GPU % through `add_sensor`
(temperature keeps sample-and-hold); `gpuRolling` ends at the last scan, like the per-process
window; 1 s readings count each scan once instead of every held copy. Test
`gpu_total_lands_in_its_measured_interval`: 0→100→0 at 1/2/4 Hz across a 10 s boundary — 1 s
rolling = 100 for a busy second, 5 s = 80, process 1 s = 100, column 9 = 0, column 10 = 4/7 busy.

### 5. Startup continued without `instance.lock` — fixed

`main.rs` `open_local` takes `instance.lock` (`PrivateDir::lock_instance`, the Mac's/CLI's file)
**before** config.json is read, created or saved, waits up to 30 s for a CLI pairing change, and
otherwise the app exits (5 = busy, 1 = lock error) without starting the collector feed or sharing.
Test `local_host_waits_for_the_instance_lock`: lock held → `Busy` after waiting, config.json and
History untouched; second instance on the same directory refused; host ID stable; lock error (path
is a file) fails closed. Live: the running app's lock is held (`FileStream.Lock` from another process
refused). The CLI keeps its own acquisition code in `share.rs` (not mine to edit): it could call
`thermo_core::private_files::PrivateDir::lock_instance`, same file and semantics.

### 6 (app). NaN/inf duration flags panicked — fixed

`main.rs` `duration_flag` / `check_numeric_flags`: `--seconds` (0, 3600] and `--exit-after`
(0, 86400] must be finite numbers in range; anything else (NaN, inf, 1e400, garbage, 0, negative,
missing value) is refused with a message and **exit 2** before anything starts. Test
`duration_flags_are_checked`; live on the PC: `--seconds NaN` and `--exit-after inf` → exit code 2.

### 7. Selecting a host without data kept the previous dashboard — fixed

The sampler sends, for a selected remote host, its snapshot or `Remotes::pending_json` (`pending`,
host id/name, connection state, no measurements) and stores that in `latest` for new windows. The UI
drops the shown data on host change and on a pending message (`Dashboard.clear`, "<host> ·
<state>"); a stale snapshot is shown only for its own host, with age and state. Test
`selected_host_without_data_is_pending` (never-reached host, just-added host, state turning
"Unreachable…"). Not run in a real window (session 0, see phase2a report).

### 8. App and CLI disk/memory mappings diverged — fixed

One mapping, `thermo_core::mapping` (thermo-core now depends on thermo-sys' platform-neutral model):
`disk_space`/`disk_spaces` (Mac `DiskSampler` rule: drive model, else label, else mount; 128
characters; `physicalDevice = PhysicalDriveN`; temperature only with a physical disk; invalid or
empty rows dropped; ≤ 32), `mem_used` (Task Manager "In use"), `memory_breakdown` (no `wired`,
no `pressure`, no GPU split) and `memory_breakdown_with_gpu` (opt-in WDDM fields). The app's snapshot,
pull API and minute rows and the CLI's `thermo disks`/`sensors` call it; the app shows the non-paged
pool UI-only (`nonPagedBytes`). CLI files touched: **`ports/crates/thermo-cli/src/mapping.rs` only**
(its four functions now delegate). Tests: `thermo-core` `mapping::tests`, app
`disks_and_memory_use_the_shared_mapping` (failed with the old app naming: "Data" vs "Samsung SSD").

### Also in this round (coordinator requests)

- **thermo-wire = Mac 0.15 rules by default.** `validate()` now mirrors origin/main (6373f3e,
  0.15.x): power `source` and `gpuLimitSource` = 1–32 of `[A-Za-z0-9+._-]`, `estimated` either,
  `ane` required, all bounds unchanged. `Rules::MAC_0_14` stays for the outgoing self-check while
  `send_extended_sources` is off (still the default). Fixtures regenerated against origin/main's
  Sources (`THERMO_SWIFT_SOURCES=<tmp>/Sources Tools/gen-wire-fixtures.sh`, a new option; this
  branch's `Sources/` untouched) with 9 new source-label cases (`rapl+adl` measured, 32/33 chars,
  empty, space, slash, non-ASCII, `wddm`, `wddm:x`); Rust matches every Swift verdict.
- **Float dust at the producer (Mac 0.15.1, dca487b).** `readings::Stat::mean` is clamped to the
  smallest/largest averaged value exactly like Swift, which covers 1 s readings, minute rows and
  trends for CPU/GPU %, temperatures and power. Test `constant_inputs_give_exactly_that_mean`
  (fails without the clamp: 99.99999999999999 / 100.00000000000001). `readings::percent` remains for
  the counter window and the GPU rolling mean.
