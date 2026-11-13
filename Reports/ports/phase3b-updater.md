# Phase 3b — the Windows updater

Status: **implemented, uncommitted** on `feat/windows` (worktree `~/git/thermo-windows`, base `a9ff0aa`,
alongside phase 3a's concurrent, also uncommitted changes). Nothing was uploaded, no live Windows release
exists, the real `ThermoCollector`, `%ProgramFiles%\Thermo` and Windows Installer were never touched.

| Check | Result |
| --- | --- |
| Mac: `cargo test --workspace` (236 tests), `cargo clippy --workspace --all-targets -D warnings`, `cargo fmt --check` | pass |
| PC: `cargo test -p thermo-service` (engine matrix + Windows units), clippy `-D warnings` (service, cli, app) | pass |
| PC: Windows update simulation (`Tools/test-update-sim-windows.ps1`) | **29/29 pass** (and 28/28 twice before the last case was added) |
| Mac: `Tools/publish-windows-release.sh --dry-run` with a PC-built MSI (phase 3a's `Thermo_0.14.0_x64.msi`) | publishes `windows/` layout; every refusal path exercised |
| PC, real APIs without touching the installation (opt-in tests) | MSI database read of a copied package (UpgradeCode, ProductVersion `0.14.114`); WinHTTP fetch + byte cap + HTTP 404; read-only registry + SCM probe: installed `0.14.0 (build 114)`, `ThermoCollector` running |

## Design vs the Mac

| Mac | Windows | Why |
| --- | --- | --- |
| Ed25519 envelope `cz.sgdovin.Thermo.update-envelope` v1, ≤ 4 signatures | same envelope, same key, same code (`thermo_core::update::verify`) | one trust anchor for all platforms |
| manifest product `cz.sgdovin.Thermo`, `helpers` | product `cz.sgdovin.Thermo.windows`, required `platform: windows-x64`, no `helpers`, artefact = the MSI (`sha256`, `size` ≤ 256 MiB) | a Mac can never accept a Windows manifest and vice versa (both checks are structural); version/build must fit the MSI ProductVersion `major.minor.build` (phase 3a) |
| feed `<base>/stable.json` | `<base>/windows/stable.json` + `windows/releases/<build>/` | default base = `Config/UpdateFeedURL.txt`; override `--feed` / Settings (`updateFeedURL`) |
| user-level coordinator (launchd job) does everything; root only via `thermo-update-root` | user side fetches into `%LOCALAPPDATA%\Thermo\Updates`; **the service** verifies (admin-only keys), stores (SYSTEM-only), and its **runner** (copy of the service binary in the SYSTEM-only store) installs | no sudo on Windows; the service is the root installer |
| root installer reads candidate files by path (`O_NOFOLLOW`, regular, ≤ 32 MiB) | the service never opens a user path: the package is **streamed over the pipe** and written into the store while hashed, signed size as cap | removes every link/junction/hardlink/TOCTOU question for SYSTEM |
| `renamex_np(RENAME_SWAP)` of the bundle | `msiexec /i <store copy>`; downgrade = `/i`, else `/x {ProductCode}` + `/i` (both journaled) | the MSI is the unit of installation; phase 3a's package refuses downgrades |
| `Thermo-previous.app` (one previous copy) | store of ≤ 3 verified MSIs (active + this transaction's + newest); **seeded** from `releases/<installed>/` before the first update | the manually installed MSI is not in the store; without a seed a failed first update could not roll back (refused unless `--allow-no-rollback`) |
| `policy.json` (user) | `policy.json` in the SYSTEM-only store | the service is authoritative for stale-feed floor and quarantine |
| health: agent from new bundle, collectors, codesign, `Thermo version` | SCM running, pipe `status` reports the version and build, installed keys = manifest keys, same pid 5 s later, restarted apps alive | |
| agent bootout / bootstrap; app reopens main window (0.8.1) | `UpdateQuit` to connected apps (pid/session from the pipe), terminate stragglers by verified image; restart via `WTSQueryUserToken` + `CreateProcessAsUserW` (`Thermo.exe --background --after-update <run>`); reopen mark in `%LOCALAPPDATA%\Thermo\Updates\reopen.json` | |
| recovery: apply/rollback/status/app start | same, **plus** service start (first thing in `service_main`, so SCM restarts of a broken build recover), **plus** an administrator's `thermo update status` when no service runs (starts the runner from the newest runner copy) | the runner is a separate process; it can die between steps |
| exit 11 = no sudoers rule | 11 = service not installed / not in `Thermo Users`; 17 = service not running | documented in `Docs/CLI.md` |

## Files

New (phase 3b owns them):

- `ports/crates/thermo-wire/src/updates_windows.rs` — `WindowsManifest`, validation, decisions.
- `ports/crates/thermo-service/src/update/` — `mod.rs`, `proto.rs` (pipe requests), `txn.rs` (journaled
  transaction, faults, recovery, policy; platform-neutral, unit-tested on the Mac), `store.rs`, `layout.rs`
  (real/simulation layout, simulation-root rules), `fsutil.rs` (durable writes, lock), `version.rs`,
  `sim.rs` (simulated package/product), `fetch.rs` (file:// + WinHTTP), `client.rs` (user side for CLI and
  app: check, seed, download, upload, wait, unattended, remote, administrator recovery), and Windows-only
  `acl.rs`, `apps.rs`, `effects.rs` (SCM, msiexec, MSI database, session launch, simulated service),
  `service.rs` (pipe handlers, runner start, start-up recovery), `runner.rs`, `entry.rs`.
- `ports/crates/thermo-service/examples/update-sim.rs` — the simulation driver.
- `ports/crates/thermo-cli/src/update.rs` — `thermo update [apply]|check|rollback|status|_validate-feed|_sim-app`.
- `ports/app/src-tauri/src/updates.rs` — the app's update control.
- `Tools/publish-windows-release.sh`, `Tools/test-update-sim-windows.ps1`.

Minimal edits to shared files (phase 3a works in the same files):

| File | Edit |
| --- | --- |
| `thermo-service/Cargo.toml` | `rust-version = "1.89"` (`File::try_lock`), deps `thermo-core`, `thermo-wire`, `windows-sys` (own features), dev-deps `thermo-share`, `tokio`, `ring`, example `update-sim` |
| `thermo-service/src/lib.rs` | `pub mod update;` |
| `thermo-service/src/protocol.rs` | `ClientMessage::Update`, `ServerMessage::Update`, `ServerMessage::UpdateQuit` (rustfmt then expanded the three one-line variants) |
| `thermo-service/src/win/server.rs` | 5 hooks: `update::service::on_start()` after the first pipe instance; a `PipeSession` per client; app registration on `hello` as `thermo-app`; the `Update` arm; `apps::unregister` on disconnect |
| `thermo-service/src/main.rs` | `update::entry::dispatch` (runner, `--print-version`, simulated SCM) after `msi-hook`; `update::entry::console` (simulation root, own pipe) in console mode; `on_start()` early in `service_main` |
| `thermo-service/examples/pipe-client.rs` | ignore the two new server messages |
| `thermo-wire/src/{lib.rs,updates.rs}` | module; `UpdateDecision::evaluate_offer` (shared rules); design note → implemented |
| `thermo-core/src/update.rs` | `open_windows`, `verify_package`, `Sha256Stream` |
| `thermo-cli/{Cargo.toml,src/lib.rs,src/args.rs,tests/cli.rs}` | dependency on `thermo-service` for all targets; update command rows → handlers (Mac internals `_install-local`/`_run` → unsupported); `--after-update`; tests |
| `app/src-tauri/src/{main.rs,tray.rs,local.rs,sharing.rs,settings.rs}`, `app/ui/src/{bridge.ts,settings.ts,styles.css}` | `mod updates`, commands, menu item "update", `--after-update`, `UpdateQuit` arm, `ShareSource::update` → `updates::remote()`, settings `autoUpdate`/`remoteUpdates`/`updateFeedURL`, Settings → Updates wired |
| `Docs/UPDATES.md`, `Docs/CLI.md` | Windows sections (exit-code mapping 11/17) |

## Threat model (Windows)

| Actor | Can | Cannot |
| --- | --- | --- |
| Network / feed host | withhold; serve garbage (rejected, caps cut off oversize); replay an older signed release (`stale-feed`, exit 12) | make the service install anything not signed with a key in `%ProgramFiles%\Thermo\keys\UpdatePublicKeys.txt` |
| Same-user attacker in `Thermo Users` | change feed URL/settings/user cache; send any pipe request; stream any bytes; hold the lock (DoS); ask apps to quit while an update runs (DoS) | get SYSTEM: no user path is opened by SYSTEM, every byte is verified in the SYSTEM-only store, only a signed **newer** build or a kept verified package is installed, the runner and `msiexec` are admin-only images |
| A user pre-creating `%ProgramData%\Thermo\Updates` (any user may create folders in ProgramData) | plant a junction, a foreign tree, a hard-linked log | redirect SYSTEM writes: the store and each part are opened without following reparse points; foreign-owned or linked entries are **removed** before use; the root gets owner Administrators + protected DACL (SYSTEM, Administrators) and stays open without share-delete; `%ProgramData%\Thermo` is taken over with phase 3a's log-directory DACL |
| A user replacing the keys | — | the keys file, `keys\` and the install directory must be admin-only (owner SYSTEM/Administrators/TrustedInstaller, no write ACE for others) or every check fails (exit 12) |
| User not in `Thermo Users` | — | open the pipe (exit 11) |
| Release-key holder | install as SYSTEM on every PC (MSI custom actions) | — (key stays in the build Mac's Keychain; same key as the Mac) |
| Paired host / account | ask this PC to run its own update (≤ 1 / 20 s) | choose version, feed or keys; bypass `remoteUpdates` = off |

## Journal states

`prepared` → `apps_stopped` → `installing` → (`uninstalling` → `uninstalled`, downgrade only) → `installed` →
`started` → health → `committing` → `done` (`installed` / `restored`).
Undo: `undoing` → `undo_installing` → (`undo_uninstalling` → `undo_uninstalled`) → `undo_installed` →
`undo_started` → health of `from` → `done` (`rolled_back` / `aborted`), or `rollback_incomplete` (pending).

Crash points (after the step): `journal, stop-apps, install, uninstall, install-2, start, health, commit,
undo-stop-apps, undo-install, undo-uninstall, undo-install-2, undo-start`. Fail points: `stop-apps, install,
start, health, commit, undo-install, undo-start, journal-write[@phase]`. Recovery: `committing` → finish;
a journal that lags behind a finished commit (installed = `to`, store active = `to`) → finish; anything else →
undo, judged by what is installed.

**MSI downgrade.** Phase 3a's `MajorUpgrade` has `DowngradeErrorMessage` and no `AllowDowngrades`: an older
package over a newer product fails with 1603 and changes nothing. The runner tries `/i` first (a package with
`AllowDowngrades="yes"` would succeed in one MSI transaction), then removes the installed product
(`msiexec /x {ProductCode}` for every product related to the package's UpgradeCode, read from the MSI
database) and installs the older package. The uninstall half runs phase 3a's uninstall hook, which deletes the
`Thermo Users` group if the installer created it; the runner therefore saves the group members before the
uninstall and re-adds them after the install. `REINSTALLMODE=amus` is not needed (the updater never
reinstalls the installed build).

## Verification

* Mac: `cargo test --workspace` 236 passed (incl. the transaction matrix: every crash point × install/rollback ×
  healthy/unhealthy × downgrade allowed/refused, crashes inside recovery, every fail point, journal-write
  failures at each phase), clippy `-D warnings`, fmt.
* PC: `cargo test` for thermo-wire, -core, -service, -cli, -app; clippy `-D warnings` for those crates
  incl. the Windows-only simulation driver and the Tauri app (UI bundle rebuilt, `tsc` clean).
* Publish dry run in a throwaway clone (tags removed, Config 0.16.0/120 then 0.16.1/121 committed there, a
  copy of 3a's MSI, a throwaway key): `windows/releases/120/…msi`, `releases/120/stable.json`,
  `windows/stable.json` written and validated by `thermo update _validate-feed`; refused: same build again,
  a non-MSI, a key the previous Windows release does not trust, a receipt of another revision, no receipt
  without `--dry-run`, a throwaway key without `--dry-run`; the staged release verifies with the test key
  and is refused with `Config/UpdatePublicKeys.txt` (exit 12).

## Simulation

`Tools/test-update-sim-windows.ps1` → `cargo run --example update-sim`. Each case gets its own marked root
under `ports\target\update-sim` (here `D:\thermo-dev\upd\simwork`), a simulated product with a Program Files-like
ACL, its own simulated service on `\\.\pipe\thermo-collector-sim-<hash>`, a `file://` feed, throwaway keys;
teardown stops only processes whose image lies inside that root (pid + image re-checked).

| # | Case | Result |
| --- | --- | --- |
| 1 | check: newer build available (exit 10) | pass (1.8 s) |
| 2 | happy path: install, rollback package seeded, app quit, restarted and reopened | pass (5.9 s) |
| 3 | verification: bad signature, tampering, wrong product/platform, Mac manifest, caps (exit 12) | pass (2.1 s) |
| 4 | stale feed: a replayed older build is refused (exit 12) | pass (1.5 s) |
| 5 | size/hash mismatch, also from a hostile client (exit 12) | pass (1.5 s) |
| 6 | byte cap: oversized package and hostile overflow (exit 12) | pass (3.7 s) |
| 7 | MSI failure (msiexec 1603): aborted, old build healthy (exit 1) | pass (5.3 s) |
| 8 | health failure → automatic rollback (exit 13) + quarantine | pass (27.8 s) |
| 9 | downgrade refused by the old package: uninstall + reinstall | pass (18.8 s) |
| 10 | crash after journal → recovery by thermo update status | pass (10.3 s) |
| 11 | crash after stop-apps → recovery by thermo update status | pass (10.3 s) |
| 12 | crash after install → recovery by thermo update status | pass (10.3 s) |
| 13 | crash after start → recovery by thermo update status | pass (10.3 s) |
| 14 | crash after health → recovery by thermo update status | pass (12.0 s) |
| 15 | crash after commit → recovery by thermo update status | pass (8.3 s) |
| 16 | crash after undo-stop-apps → recovery by thermo update status | pass (21.3 s) |
| 17 | crash after undo-install → recovery by thermo update status | pass (20.6 s) |
| 18 | crash after undo-uninstall → recovery by thermo update status | pass (21.4 s) |
| 19 | crash after undo-install-2 → recovery by thermo update status | pass (20.9 s) |
| 20 | crash after undo-start → recovery by thermo update status | pass (20.8 s) |
| 21 | recovery at service start | pass (6.0 s) |
| 22 | runner killed during the health check → recovery | pass (6.9 s) |
| 23 | rollback command (both MSI downgrade paths), roll-forward rules | pass (21.6 s) |
| 24 | busy: second update/rollback while a runner holds the lock (exit 5) | pass (17.2 s) |
| 25 | no rollback package: refused unless --allow-no-rollback | pass (3.8 s) |
| 26 | unattended install (autoUpdate), no loop on a quarantined build | pass (66.0 s) |
| 27 | remote update request: started, then throttled; disabled/refused | pass (3.9 s) |
| 28 | planted junction / hard link in the store are removed, not followed | pass (3.4 s) |
| 29 | simulation refuses production locations and the real pipe | pass (1.1 s) |

Final run: **29 passed, 0 failed**. The 28 cases before the "planted" case was added also passed twice in a
row on the same work directory (idempotent reruns), and no simulation process was left afterwards. Each
crash case also checks that the original run gets its result from the recovery, that a second `status`
recovers nothing, and that an update afterwards works. Real installation during all runs: Thermo 0.14.0
build 114 (phase 3a) — read only by the opt-in probe below, never changed.

## Found and fixed while building the simulation

1. **Inherited handles kept callers hanging.** Rust's `Command` on Windows passes every inheritable handle to
   the child, so the detached runner (and the app it restarts) inherited the CLI's stdout pipe; a script
   running `thermo update status` waited until the restarted app exited. Fixed: `effects::no_inherit_std()`
   before every detached spawn.
2. **No recovery when the new build's service never runs.** A runner that dies after installing a broken
   build left nobody to recover it. Fixed: recovery is the first thing `service_main` does (SCM recovery
   restarts land there), and an administrator's `thermo update status` starts the runner itself with the
   service down.
3. **Downgrades.** With 3a's `DowngradeErrorMessage` a manual rollback could never work through `/i`; the
   forward step of a rollback now uses the same uninstall + install fallback as the undo (and the group
   members are restored).
4. **Planted store entries.** Taking over `%ProgramData%\Thermo\Updates` does not remove what a user planted
   inside it before the service first ran; such entries (junctions, foreign trees, hard-linked files) are
   now removed before use (simulation case "planted …").
5. Simulation-pipe name hash differed between `\\?\`-prefixed and plain paths; seed packages were resolved
   against the release copy's directory instead of the feed root; `wait` started a redundant second
   recovery at once; the service's own start-up recovery raced the tests' expectations (tests fixed, the
   behaviour is right).

## Interface requirements for phase 3a (MSI / service)

1. Keys at `%ProgramFiles%\Thermo\keys\UpdatePublicKeys.txt` (as authored), admin-only; the health check
   compares it with the manifest's `keys`.
2. `ServiceControl Start="install" Stop="both"` (as authored): the MSI stops and starts the service; the
   runner starts it if it is left stopped.
3. The installed build is read from `HKLM\SOFTWARE\Thermo` `Version`/`Build` (3a's MSI writes them); the
   fallback `thermo-service.exe --print-version` (added by 3b in `update::entry`) must stay in every build.
4. 3a's uninstall hook skips upgrades (`UPGRADINGPRODUCTCODE`), but the downgrade fallback's `msiexec /x` is
   a real uninstall: it removes the `Thermo Users` group (if the installer created it), the firewall rule and
   the login items, and the following install adds no member (`[UserSID]` = SYSTEM is never added). The
   runner restores the group members and the install hook recreates the rule; login items are lost. Ask:
   honour `THERMO_UPDATE=1` / `THERMO_KEEP_GROUP=1` (passed by the runner) in the uninstall hook and skip
   those removals.
5. A build receipt next to the MSI, `<msi>.receipt.json` = `{"revision","dirty","version","build","sha256"}`,
   written by `ports/installer/build-msi.ps1`; `publish-windows-release.sh` requires it without `--dry-run`.
6. The app executable is `%ProgramFiles%\Thermo\Thermo.exe` and accepts `--background --after-update <run>`
   (implemented in the app).

## Follow-ups (after the phase 3 commit 6b5a1c0 / merge 87ba2f5)

### `thermo status` / `thermo doctor`

`System::update()` (`thermo-cli/src/platform.rs`, `UpdateInfo::probe` via `update::client::status`,
read-only, never starts a recovery). `status` shows one line (feed, keys, last check, pending recovery,
quarantine), `status --json` the whole `update` object (`configured, feed, trusted_keys, keys_problem,
service_reachable, installed, last_check, last_result, pending_recovery, busy, quarantine,
highest_seen_build, kept, error`). `doctor` "update feed": `ok` when configured and the service answers,
`warn` when not configured or the service does not answer, `fail` for a pending `rollback_incomplete`.
Test `status_and_doctor_show_the_update_state`; phase 3a's firewall check is unchanged.

### Real end-to-end update on the PC (supervised, throwaway key)

Setup: throwaway key `RXY9h4bh…l1wA=` appended to `C:\Program Files\Thermo\keys\UpdatePublicKeys.txt`
after a byte-exact backup (`D:\thermo-dev\upd\e2e\UpdatePublicKeys.txt.bak`); feed published by
`publish-windows-release.sh --dry-run --config-keys` (manifest keys = `Config/UpdatePublicKeys.txt`,
envelope signed with the throwaway key) into a `file://` feed under `D:\thermo-dev\upd\e2e\`; every
command through the **installed** `C:\Program Files\Thermo\bin\thermo.exe` with `--feed` (the feed
setting was never changed).

**Attempt 1 (phase 3a's MSIs 116 → 117): aborted cleanly, found a real bug.** `msiexec` exited 1601:
during the nested removal of the old product (`RemoveExistingProducts`), Restart Manager tried to shut down
the waiting `thermo.exe` (a console process it cannot close) and then "Thermo Collector", and the Windows
Installer service terminated (System log 7031 "terminated unexpectedly", no crash report). The runner undid
correctly: 116 stayed installed, the service came back healthy, nothing else changed. Fix:
`MSIRESTARTMANAGERCONTROL=Disable` on every runner `msiexec` call (the runner stops/restarts the apps
itself, ServiceControl stops the service), and executables a user process still runs (`bin\thermo.exe` of
the waiting CLI, an unreachable app) are moved aside before msiexec, put back if it fails, deleted after
(or at reboot), repaired at the next runner start. Because the runner is a copy of the *installed* service,
the fix needs new packages: I built `-Dev` MSIs 116 and 117 with it (`build-msi.ps1 -Dev -Build 116/117`,
`D:\thermo-dev\upd\e2e\Thermo_0.15.1_11{6,7}_fix.msi`, SHA-256 `40323a42…c093` / `e5b21d02…eaf`),
installed 116 by hand (`msiexec /i … MSIRESTARTMANAGERCONTROL=Disable`, success, same build over 3a's
116) and removed the store entries of 3a's same-numbered packages (a build number is never reused in
production; the store rightly refuses different bytes for a stored build).

**Attempt 2 (fixed 116 → 117 → 116 → 117), each exactly once:**

| Step | Result | Evidence |
| --- | --- | --- |
| `thermo update --feed …` | `installed`, exit 0, 34 s | run `653626da`: seed 116 uploaded, `bin\thermo.exe is in use; moved aside`, `msiexec /i 117` (RM off) 0, health OK; registry `Build=117`, service new pid 21620 reporting 0.15.1 (build 117), CLI 117, keys = manifest keys (the 117 MSI reinstalled the original file), store `117 (active), 116` |
| `thermo update rollback --yes` | `restored`, exit 0, 33 s | run `f42ebb30`: stored 116 re-verified by integrity (signed by the throwaway key, no longer trusted after the upgrade — the key-rotation path); `/i 116` → **1603** (DowngradeErrorMessage) → `/x {117}` with 3a's uninstall hook in `--keep-shared` mode (`SetThermoHookUninstallUpdate`) → `/i 116` → "Thermo Users members restored" → health OK; 117 quarantined |
| `thermo update rollback --yes` (no `--to`) | refused, exit 3 | "the kept package (build 117) is newer than the installed build 116; use … --to 117" |
| `thermo update rollback --yes --to 117` | `restored`, exit 0, 30 s | run `25312fa2`: upgrade path; registry 117, service pid 14096 |

Kept across all three: `Thermo Users` = `sgdov`, firewall rule `Thermo (TCP 49286)` enabled inbound, login
item `HKCU\…\Run\Thermo = "C:\Program Files\Thermo\Thermo.exe" --background`, `accounts.json`
(`7917B95A…`), `config.json` (`09A76096…`), `settings.json` (`2523A218…`) byte-identical before and after.
Final state: **0.15.1 build 117** installed and running, keys file byte-identical to the backup
(`204D6402…6179`), feed setting untouched (default), `thermo status` shows the update line. One moved-aside
`bin\thermo.exe.update-25312fa2-….old` remains (it was the running CLI; deleted at the next runner start
or reboot).

Not exercised: the user's app in the console session (pid 30704, 0.14.0 build 114, started 20:26 before
3a's 116 install) cannot open the pipe — its sign-in token predates the recreated `Thermo Users` group — so
the service never knew it, the runner neither stopped nor restarted it, and it keeps running its old image.
The real `WTSQueryUserToken` relaunch therefore still has to be seen on a desktop after the user signs in
again (the simulation covers the protocol: quit, reopen mark, relaunch).

Policy change found here: a roll-forward with `--to` left the installed build quarantined (Mac rule). A
finished rollback now also **releases the restored, health-checked build** (unit test + simulation
assertion). The PC's `policy.json` from the run above still lists 117 and 116 (harmless: 117 is installed;
it will be released by the next restore or install of it).

### Other

- `publish-windows-release.sh`: receipt provenance (revision, dirty, version/build) only warns in
  `--dry-run`, the SHA-256 must always match; `--config-keys` (dry run only); new
  `Tools/test-publish-windows-release.sh` (14 checks, all pass).
- DNS: the PC resolves through public DNS (8.8.4.4) and cannot resolve `mini-server.home.sgdovin.xyz`;
  with the default feed `thermo update check` there exits 14. Documented in `Docs/UPDATES.md`.

## Review round 1 (Reports/ports/review-phase3-sol.md)

Findings 1–7 and 9 are fixed; each has a simulation case (`review 1` … `review 7`) or a unit test
(`update::policy` for 9, `txn` for 3 and 5), the source fix and the Windows sections of
`Docs/UPDATES.md`. Details, failing-before evidence and verification: the review's "## Resolution".
Also from that round: the instances a transaction restarts are journaled (`launched`) and stopped by a
later undo, the simulated MSI moves an in-use `bin\thermo.exe` aside like the real one, and a `status`
that ran a recovery which could not restore a working service exits with the recovery's code (16).

## Open items

- Real-mode update, rollback and roll-forward: **done** (see Follow-ups); the app relaunch in a user session
  (`WTSQueryUserToken`/`CreateProcessAsUserW`) is still unseen on a real desktop.
- The fix for the Restart Manager failure (msiexec 1601) is in the working tree, not in commit 6b5a1c0;
  any MSI built from that commit has the old runner.
- The PC uses public DNS and cannot resolve `mini-server.home.sgdovin.xyz`: with the default feed,
  `thermo update check` there exits 14 until DNS or `updateFeedURL` is set.
- An upload that never finishes holds the update lock until its connection closes (DoS by a same-user
  attacker, as on the Mac); an idle timeout per connection would bound it.
- A broken build whose binary cannot even start is recovered only by an administrator's `thermo update
  status` (or a reinstall); a SYSTEM scheduled task could automate that.
- MSI ProductVersion vs manifest version is checked after the install (health: the service reports version
  and build), not before; the Mac tool cannot read the MSI property table.
- The app's update UI was type-checked, built and compiled with clippy on Windows, but not exercised in a GUI
  session (no console session available to this agent; WebView2 in session 0 is broken).
- The review-round convention (finding → sim case → fix → docs) applies to the next external review.
