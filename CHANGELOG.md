# Changelog

All notable changes to Thermo. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/);
versions follow [Semantic Versioning](https://semver.org/) as described in [Docs/VERSIONING.md](Docs/VERSIONING.md).
Each entry names the build number (CFBundleVersion) it was first released with. `Tools/publish-release.sh`
uses the body of the matching `## [x.y.z]` section as the release notes in the update manifest.

## [Unreleased]

### Changed
- **Quitting a process on a Thermo for Windows host is worded for Windows on the Mac.** The banner
  says "… Windows needs it", "belongs to another user or runs as administrator there; quit it on that
  computer", and the new Windows reply "has no window to close, so it was not quit; use Force Quit" is
  shown in Czech and English (`SignalReply.State.noWindow`). The confirmation and the menu note for a
  Windows host below build 121 name Windows too. Replies from a Mac read as before.

### Linux (headless v1, not yet released)
- **Thermo for Linux, headless** (Docs/LINUX-INSTALL.md, `Reports/ports/phase4-linux-headless.md`):
  a Debian package (`ports/installer/linux/build-deb.sh`, plain `dpkg-deb`, lintian clean) with the
  daemon `thermod` as the hardened systemd service `thermo.service` running as the system user
  `thermo`. It samples per-core load (`/proc/stat`), processes (`/proc/<pid>/stat`, birth = start
  time in Unix µs), memory, mounted file systems, hwmon temperatures and fans (k10temp/coretemp, NVMe,
  SATA drives, DDR5, amdgpu), amdgpu load and VRAM, and power only where a measured source is
  readable (RAPL is root-only on current kernels; an APU's amdgpu PPT is reported as package power,
  never as GPU power). It serves the same TLS share protocol on 49286 as the Mac and Windows: Macs
  sign in with `thermo hosts login`, Home Hub polls `samples`/`minutes`/`disks`. 1 Hz idle, 4 Hz
  while a viewer watches live (0.22 % / 0.78 % of one core measured). Remote quit is not offered.
- **`thermo` on Linux**: `status`, `doctor`, `sensors`, `disks`, `accounts`, `samples`, `minutes`,
  `hosts login --test`, `update check|apply|rollback|status` with the documented exit codes; as root it
  becomes the `thermo` user before touching the daemon's private data.
- **Linux updater**: the signed feed `<feed>/linux/` (product `cz.sgdovin.Thermo.linux`, platform
  `linux-x64`, `.deb`, minimum glibc), installed by `sudo thermo update` with dpkg, health check,
  automatic rollback and quarantine on the shared journaled transaction. Another computer's "Update
  all" reaches a root install only through `thermo-update.path` → `thermo-update.service`, which uses
  the system feed and keys and nothing from the daemon. `Tools/publish-linux-release.sh` (+ test) and
  `Tools/test-update-sim-linux.sh` (12 cases incl. a crash after every step).
- **Linux review round 1** (`Reports/ports/review-phase4-linux-sol.md`; fixes, tests and commits in
  `Reports/ports/phase4-linux-headless.md`, "Round 1 fixes"):
  - RAPL: only `package-N` zones are CPU-package power; the `psys` platform zone and child zones
    (core, uncore, dram) are separate readings instead of being added to it (finding 7).
  - Processes: after `exec()` (same pid and start time) the name and executable follow the new
    program instead of keeping the launcher's; the user is the current effective uid; details
    enabled later are fetched then (finding 6).
  - CPU hot-plug: a CPU going offline (or coming online) rebuilds the topology for the CPUs
    `/proc/stat` lists, starts a new baseline and a new session; the other CPUs keep their readings
    instead of every CPU reading disappearing until a restart (finding 5). `HostModel` also starts
    over when the CPU groups change at an equal count.
  - Remote-update opt-out fails closed: an `update.conf` that exists but cannot be read or parsed
    (permissions, over 64 KiB, not UTF-8, `remote-updates` neither yes nor no) refuses remote
    requests instead of falling back to "allowed"; the root `thermo-update.service` checks
    `remote-updates` itself (`--unattended`); `thermo doctor` reports such a file (finding 4).
  - Rollback package repair: a damaged retained package of the installed build is replaced by the
    feed's verified copy instead of being kept because its metadata matched, and the retained bytes
    are re-verified before an update counts as rollback-safe (finding 1).
  - Quarantine survives a crash: the last journal's terminal policy (quarantine of a build that
    failed its health check or was rolled back) is applied again before any offer is evaluated, at
    recovery and before a rollback; a failed policy write is reported and blocks a new transaction
    instead of being ignored (finding 3).
  - Interrupted updates recover on their own: before changing anything the updater keeps a
    root-owned copy of the CLI (`/var/lib/thermo-update/bin/thermo-recover`, outside the files dpkg
    replaces) and a `recovery-needed` marker; `thermo-update-recover.service` runs it at boot, every 5
    minutes (`thermo-update-recover.timer`; since round 2 the updater's own `thermo-recover.*`) and when `thermo-update.service` fails, and only
    recovers. A remote request meanwhile answers `busy` (and asks the root side, which recovers
    first) instead of `upToDate` (finding 2).
  - The Linux simulation example is now `linux-update-sim` (it collided with the Windows
    `update-sim` after the merge).
- **Linux review round 2** (`Reports/ports/review-phase4-linux-round2-sol.md`; mapping in
  `Reports/ports/phase4-linux-headless.md`, "Round 2 fixes"):
  - Processes: an `exec()` that keeps `comm` (same basename elsewhere, or long names sharing their
    first 15 bytes) is seen too: a readable executable link is compared every scan, and names and
    details are read again at least every 10 s (finding 6, rest).
  - CPU replacement at an equal count (`[0,1]` → `[0,2]`, or a same-group swap across clusters)
    starts a new session and per-core history too; the daemon resets the model on every change of
    the measured CPU set (`HostModel::replace_topology`), not only on a changed count or groups
    (finding 10).
  - Recovery no longer depends on the feed setting: an invalid feed in the package default or
    `update.conf` is recorded (check/apply refuse with exit 2 and the reason, `thermo doctor`
    fails it) instead of stopping every update command, so `update _recover` restores an
    interrupted update with any feed configuration (finding 11).
  - An orphan recovery marker (a crash after it was written, before the transaction's first
    journal — nothing changed) is cleared by the recovery instead of failing every 5 minutes and
    keeping remote updates `busy`; a journal that exists but cannot be read keeps the marker and
    blocks updates (`recovery_failed`, 16) (finding 9).
  - Recovery survives the package: its units are now the updater's own
    (`/etc/systemd/system/thermo-recover.{service,timer}`, written before the marker, removed with
    it), not package files, so the downgrade fallback's `dpkg --remove` or an older package without
    them cannot delete them; the updater marks its own dpkg runs (`THERMO_UPDATE_TRANSACTION=1`),
    and only a deliberate `apt remove`/`purge` cancels a pending recovery, under the update lock
    (finding 8).
- **Linux review round 3** (`Reports/ports/review-phase4-linux-round3-sol.md`; mapping in
  `Reports/ports/phase4-linux-headless.md`, "Round 3 fixes") — a simplification:
  - Rollback, undo and recovery are a plain `dpkg -i` of the retained package; the Linux updater
    never removes the package (no uninstall/downgrade fallback). Thermo packages ship no `preinst`
    (`build-deb.sh` refuses one; tested), and a downgrade target that ships one is refused inside
    the journaled transaction before dpkg runs.
  - The dpkg state decides recovery: a package that is not installed, has only its configuration
    left, or whose removal was requested was removed deliberately — recovery cancels the unfinished
    update (journal set aside, marker and units removed) and never reinstalls; unfinished dpkg
    states and a wrong installed version are restored. The install step refuses to reinstall a
    removed package, and an update, rollback or recovery that a removal interrupted while it ran
    (e.g. during its health check) is cancelled by that same run instead of leaving a pending
    journal behind. Removed: the `THERMO_UPDATE_TRANSACTION` flag and the `prerm` cancellation
    under `flock`; `prerm remove` only disarms a pending recovery as a best-effort courtesy
    (findings 13, 14, 15, rest of 8).
  - Pre-release development packages must be purged before installing the first public package
    (no migration from their recovery layouts; finding 12).
- **Linux review round 4** (`Reports/ports/review-phase4-linux-round4-sol.md`; mapping in
  `Reports/ports/phase4-linux-headless.md`, "Round 4 fixes"):
  - Every `dpkg -i` of the updater runs under dpkg's frontend lock (`/var/lib/dpkg/lock-frontend`,
    the lock apt takes), taken before the package's state is checked and held until dpkg exits
    (`DPKG_FRONTEND_LOCKED=1`): a removal can no longer finish between the check and the install
    and be undone (finding 16).
  - A run acts only on its own package: dpkg's status, version and the identity of
    `/var/lib/dpkg/info/thermo.list` (new on every unpack) are recorded under that lock before and
    after each `dpkg -i` (`ownership.json`). A removal or any install by someone else since then
    cancels the run — at every health-check poll (no more waiting out the deadline), before an
    undo, a commit, a recovery and every install — instead of rolling back over, committing, or
    later "recovering" the administrator's package; a cancelled run changes no policy (finding 17).
- Shared code: `HostModel` (collector samples → `SharedSnapshot`) moved from the Windows app into
  `thermo_core::host`; `thermo_sys::model::Disk.physical_name` and `SensorKind::Dram`; https feeds
  on Linux through `/usr/bin/curl`.

### Windows port (not yet released)
- **The Mac's 0.16–0.17.1 features on Windows** (`Reports/ports/phase4-windows-parity.md`):
  - **Update center**: the new update icon in the main window's title bar (also the tray item and
    Settings → Updates / Hosts → **Update Computers…**) lists this PC and every paired host with its
    version, ticks the ones behind the feed and updates them with **Update / Update Selected (n) /
    Update All (n)**: other hosts first, this PC last through the Windows updater, each line with its
    progress and "updated to …" once the host is back. Builds are compared only within one platform's
    feed: from Windows a Mac "checks its own update feed" (offered, not ticked). Replaces the Yes/No box.
  - **Right-click menu in the process table**: Show Details… (path, parent, user, start time and
    uptime, command line, threads, total CPU time, memory), Highlight / Show All Processes, Copy (name,
    PID, path, command line), Open File Location, Bring to Front (windowed apps), End Task… (asks the
    app's windows to close, as Task Manager does first), Force End…, Suspend… / Resume, with the Mac's
    confirmations and a "still running after 4 s" note. Every action checks that the PID still has the
    creation time of the row. A process of another user or an elevated one is offered only through the
    UAC prompt (an elevated `Thermo.exe --process-action …` that checks the creation time again); the
    ThermoCollector service is never used for it. Processes Windows needs (System, Registry, smss, csrss,
    wininit, winlogon, services, lsass, LsaIso, dwm, fontdrvhost, …) and Thermo are never offered.
  - **Quit a process on another computer**: **End Task on <host>… / Force End on <host>…** for a Mac
    from 0.17 (build 119) and a Windows PC from build 121. A PC answers only if Settings → General →
    **Let my other computers quit my processes here** is on (off by default), and only for its user's
    own, non-elevated processes; a process without a window is not ended by End Task (reply `noWindow`).
    Logged in `thermo.log` and shown in the asked PC's banner. The Mac's gate accepts Windows from build
    121 (`RemoteProcessControl.minimumPortBuild`), and the Mac's update plan compares builds only within
    the local platform (no change on a Mac).
  - Wording: "computers" for anything that covers every paired host.
- **Thermo no longer ships or runs the PawnIO driver setup.** The MSI's optional "PawnIO" feature
  (`INSTALLPAWNIO`, `ADDLOCAL=PawnIO`, the bundled `PawnIO_setup.exe` and its install hook) is gone:
  Thermo does not redistribute or run third-party driver installers; the user installs PawnIO from its
  own site, <https://pawnio.eu> (as its author asks). The installer's last page and the main window's
  CPU card (*Temperature: install PawnIO ↗*, a link) say so when the driver is missing; Thermo picks it
  up within 30 s, without a restart. The signed PawnIO modules Thermo loads into the driver are still
  installed. An upgrade from a build with the feature keeps an installed PawnIO (only the old copy of the
  setup goes). The setup pages are now Welcome → Install (one required feature).
- `THERMO_CONFIG_ROOT=<dir>` also isolates the app (settings, `thermo.log`, Sharing, History), as it
  does for the CLI, so a development build runs next to an installed Thermo.
- **Review round 1 of the Windows parity work fixed** (`Reports/ports/review-phase4-windows-sol.md`):
  - The UAC prompt of the process menu only ever starts the installed, administrator-protected
    `%ProgramFiles%\Thermo\Thermo.exe`, and only from that copy: locations from HKLM, ACLs and links
    checked first, a fixed working directory. A development or copied build no longer offers it
    (finding 1, P1).
  - The process menu and remote quit also refuse the updater's own processes
    (`thermo-update-recover.exe`, `thermo-update-runner-<run>.exe`), like the service (finding 3).
  - Remote quit never reaches an elevated process of the same user, also when Thermo itself runs
    elevated: the target's integrity level is checked on its own token (finding 2).
  - A process that has exited while something still holds its handle counts as ended: End Task's
    "still running" note no longer appears for it, and a second Force End says it is gone instead of
    offering UAC (finding 4).
  - The update center's round reserves this PC's updater: while it asks the other hosts, a scheduled
    automatic install or an update request from another computer cannot start this PC's install
    first (they wait or answer busy); at most one local install starts (finding 5).
  - The UAC-approved helper enables the debug privilege (needed for another user's process) only
    after its refusal checks, never in the app or the service, and says when the administrator lacks
    it; every action except Resume refuses a process Windows marks critical (checked on its handle,
    failing closed), and `LogonUI.exe` joins the refused list (finding 6 and the reviewer's notes).
- **Review round 5 of the Windows parity work fixed** (`Reports/ports/review-phase4-windows-round5-sol.md`):
  the service's "is an update running or pending here" is one read taken under its update lock, so
  the activity and the journal it reports always belong together (finding 15); a runner start is
  counted from before the upload or rollback lock is released, and a runner acts only once its own
  start is on record — a start that cannot be recorded fails, and a runner without a record ends
  without acting — so no runner can act unseen by the status (finding 14; completes 5 and 11).
  `thermo update status` names what runs ("run <id>: runner pid <pid> since <time>"), and Docs/UPDATES.md
  "When this PC stays busy" now covers a runner that stays alive without progress: restart Windows,
  then confirm "Running now: no" and "Pending recovery: no" (finding 13).
- **Review rounds 3 and 4 of the Windows parity work fixed** (`Reports/ports/review-phase4-windows-round3-sol.md`,
  `-round4-sol.md`): whether an update runs on this PC is now only the ThermoCollector service's answer.
  Its status counts a runner it started as busy until the runner published its result or its process
  ended — also before the runner holds the update lock — and an interrupted transaction as pending.
  The update center starts a round that includes this PC only when the service answers that nothing
  runs or is pending here, and otherwise says why and what to do (a round without this PC also runs
  when the service is not answering, with a note); the app's own guard only keeps its own operations from
  overlapping and is never held after they returned, so Thermo can no longer stay "busy" by itself,
  and a restart changes nothing. `thermo update status` shows "Running now"; as administrator it
  recovers a pending transaction (Docs/UPDATES.md, "When this PC stays busy"). A lost answer to the
  install request says that the run may have started (findings 11–13; completes round-1 finding 5).
  Known limitation: an install started elsewhere during a round (`thermo update`, another user's
  Thermo) is not prevented.
- **Review round 2 of the Windows parity work fixed** (`Reports/ports/review-phase4-windows-round2-sol.md`):
  - The UAC launch path is trusted end to end: the registry keys it comes from are checked, every
    directory from the drive root down is checked (an ancestor someone else could rename refuses), and
    the whole chain is held open — nothing in it can be renamed or replaced — until the elevated
    process exists (finding 7, P1; completes round-1 finding 1).
  - A process whose name cannot be read is never acted on: the process list is checked before any
    privilege (unreadable = refused, exit 9) and the name is checked again on the action's own handle,
    for the menu, the elevated helper and remote quit (finding 10). A failed privilege call is reported
    as a failure, not as a missing "Debug programs" right; the helper's exit codes are in Docs/CLI.md.
  - A feed check (also the update center's own, which now waits for Thermo's other update operations)
    can no longer clear the "Updating" display of an install in progress (finding 8). An update
    requested by another computer that fails, or finds nothing to install, ends with a clear state
    instead of leaving this PC "busy" until a restart (finding 9; since round 4 the service decides
    what is running, see above).
- **Updater: phase 3 review rounds 1–3 fixed** (`Reports/ports/review-phase3-sol.md`,
  `-round2-sol.md`, `-round3-sol.md`; details in Docs/UPDATES.md, "Windows"). Round 1: no writes through
  a planted store root; recovery after the downgrade fallback's uninstall (protected entry point,
  boot-time task); every use of a retained package re-verified; an app that cannot be restarted fails
  the health check; app sessions journaled before the apps quit; only the confirmed release installed;
  `rollback` recovers first; policy changes serialized; the VC++ runtime linked statically. Round 2:
  only journaled app instances are told to quit; an administrator's recovery hands off to SYSTEM so the
  apps come back; no uninstall without the boot-time backstop. Round 3: app instances are identified by
  registration, pid, session and creation time (a recycled pid cannot quit an unjournaled session); a
  hand-off that finds the recovery already finished still answers its caller.
- **Updater: phase 3 review round 4 fixed** (`Reports/ports/review-phase3-round4-sol.md`): a handed
  SYSTEM recovery that dies before its result is detected by its process identity and handed again
  under the same run id, so its waiting caller still gets an answer; new manual native Task Scheduler
  check `Tools/check-task-scheduler-windows.ps1` (creates SYSTEM test tasks: approved machines only).

## [0.17.1] - 2026-11-13 (build 120)

### Changed
- **Settings and messages say "computers" where they meant every paired host, not only Macs**, because
  Thermo for Windows (and later Linux) hosts appear in the same lists: Settings → General → "Let my other
  computers start an update here" and "Let my other computers quit my processes here", Settings → Hosts →
  "Computers this Mac watches" and **Update Computers…**, and the matching replies and banners. Only the
  wording changed; the settings keep their values.
- **One repository for every platform.** The Windows/Linux port (`ports/`: Rust collectors, service, CLI
  and the Tauri app, the MSI installer and the Windows updater) is now part of `main` and shares the
  Mac's version and build numbering: one release, one tag, a separate installer and update feed path per
  platform (macOS at the feed root, `windows/`, later `linux/`). See README → Platforms and installers.

## [0.17.0] - 2026-11-13 (build 119)

### Added
- **Quit a process on another Mac.** When the main window shows another Mac, the process right-click menu
  now has **Quit on <Mac>…** and **Force Quit on <Mac>…** (confirmed first). It works only if that Mac
  allows it: Settings → General → **Let my other Macs quit my processes here**, **off by default**. That
  Mac decides everything itself: it checks that the PID still has the start time you saw, that the
  process belongs to the user logged in there (never root or another user: nobody can type its
  administrator password from here), and refuses `kernel_task`, `launchd`, `WindowServer`,
  `loginwindow` and Thermo. An app gets the same Quit / Force Quit as from its Dock (it may ask to save
  documents on that Mac's screen); another process gets SIGTERM / SIGKILL. At most 5 requests per 10 s.
  Both Macs log each request in `~/Library/Logs/Thermo/update.log`, and the asked Mac shows it in its
  main window. The reply appears in your main window's banner, including "turned off on <Mac>" with
  where to turn it on. Needs Thermo 0.17 on both Macs; an older Mac is not asked (it would drop the
  connection), and Thermo for Windows or Linux hosts are not offered it. Suspend and Resume stay local.

### Fixed
- **The process table header read "Processs" in English.** Every label is passed through the Czech →
  English table again, which turned the already English "Process" into "Processs". A translation whose
  English text starts with the Czech one ("Proces" → "Process") no longer applies to its own result.

## [0.16.0] - 2026-11-13 (build 118)

### Added
- **Update center: one place to update this Mac and the other Macs.** The update icon in the main window
  (also the app menu's Check for Updates… and Settings → Hosts → Update Macs…) now checks the feed and
  opens a panel with this Mac and every paired host, each with its Thermo version and whether it is
  behind the newest build. Macs that need the update are ticked; tick or untick each one, and the button
  says **Update**, **Update Selected (n)** or **Update All (n)** when every Mac that needs it is ticked.
  The other Macs are asked first (each installs only signed builds from its own feed, as with Update All
  Macs in 0.14), this Mac installs last because its restart closes the window. Each line shows its
  progress and turns into "updated to …" when that Mac comes back with the new build. A Thermo for
  Windows or Linux host has its own feed, so it is offered but not ticked; a Mac older than 0.14 or one
  that is offline is listed but cannot be ticked. This replaces the Yes/Cancel question for this Mac
  alone and the separate Update All Macs menu item with its summary alert.
- **Right-click menu in the process table.** Right-click (or Control-click) a process: **Show Details…**
  (path, parent, user, start time and uptime, arguments, threads, total CPU time, memory, app bundle),
  **Highlight Process**, **Copy** (name, PID, path, command line). For a process of this Mac also
  **Bring to Front** and **Hide** for apps, **Show in Finder**, **Sample Process (3 s)** (`/usr/bin/sample`,
  the report is saved in `~/Library/Logs/Thermo` and opened), **Quit…**, **Force Quit…** and
  **Suspend…** / **Resume**.
  - An app gets the same Quit and Force Quit as from the Dock; any other process gets SIGTERM, SIGKILL,
    SIGSTOP or SIGCONT. Quit, Force Quit and Suspend ask first. If a quit process is still running after
    4 s, the banner says so and points to Force Quit.
  - Every action first checks that the PID still has the start time the row was recorded with, so a PID
    reused by another process is never hit.
  - A process of another user (root, `_windowserver`, …) can be signalled only after the administrator
    password, as in Activity Monitor; the command checks the start time again after the password is
    entered. Thermo's root update helper and its sudoers rule are not used for this.
  - `kernel_task`, `launchd`, `WindowServer`, `loginwindow` and Thermo itself are never offered (quitting
    them logs you out or hangs the Mac).
  - A remote Mac's processes get details, highlight and copy only; quitting them from another Mac is not
    possible.

## [0.15.3] - 2026-11-13 (build 117)

### Fixed
- **Desktop widgets show current readings instead of a snapshot up to half an hour old.** Thermo has
  always written a fresh snapshot for the widgets about every 25 s, but macOS redrew a widget only when
  its timeline ran out, every 30 minutes, so a widget could say "Snapshot 8 min" (or 29 min) while the
  data on disk was seconds old. The running app now asks macOS to redraw the widgets after each new
  snapshot, at most once per 25 s. A widget of this Mac is then at most about half a minute behind;
  a widget of another Mac up to about a minute, because that Mac sends a snapshot every 30 s while
  nobody watches it live. This has nothing to do with the on-demand per-core breakdown of 0.13: the
  widgets never used the scheduler trace, except "Top processes · 30 s", which says when it reads CPU
  counters instead.
  - Cost: one redraw of three widgets takes about 0.2 s of CPU (0.14 s in the widget extension, 0.05 s
    in `chronod`, measured on macOS 27.2), under 1 % of one core at the default pace. The periodic
    redraw is not requested while the display sleeps or when no snapshot changed, and goes out about a
    second after the display wakes; widget kinds that are not on the desktop cost nothing.
  - `defaults write cz.sgdovin.Thermo widgetRefreshSeconds -float 60` sets the minimum gap between
    redraws (10–1800 s); `0` turns the periodic redraw off and leaves the system's 30-minute schedule.
    A redraw goes out with the first new snapshot after the gap, and snapshots come about every 25 s
    per Mac, so 60 means about 75 s with one Mac and values under 25 matter only with several Macs.
    The change takes effect within half a minute.
  - macOS counts these requests against a per-widget budget. On macOS 27.2 it honoured a request every
    15 s for 25 minutes without delaying one; a full day at this pace has not been observed yet. If
    widgets ever stop updating, `log show --predicate 'process == "chronod"'` shows why.
  - With Thermo not running the widgets keep the last snapshot, show its age and mark it stale after
    40 minutes, as before.

## [0.15.2] - 2026-11-12 (build 116)

### Fixed
- **The main window no longer goes blank when the focused process exits.** With a process selected,
  its exit (for example killed when the Mac ran out of memory) left the CPU, GPU, Memory and Cores
  cards on "—" and 0 % with "The process is no longer running.", and the banner lost the name
  ("PID 80980 · PID 80980"). Once the source confirms that exactly this process (PID and start time,
  so a reused PID is another process) is gone in two snapshots at least 2 s apart, the dashboard
  returns to the whole Mac and the banner shows for 10 s "Process <name> (PID n) ended at HH:MM —
  showing the whole Mac." / "Proces <name> (PID n) skončil v HH:MM — zobrazuji celý Mac." The same
  applies to a process focused on another host. A process whose memory merely cannot be read
  (another user, unverified identity, older host) stays focused.
- The focus keeps the process name from the row you clicked, so the banner and cards never fall back
  to "PID n" once the process has left every list.

## [0.15.1] - 2026-11-11 (build 115)

### Fixed
- **A Mac under full GPU or CPU load stopped sharing.** A second's average is weighted by the time each
  sample covers, and with jittered sample times a fully busy second could come out as
  100.00000000000001 %. The 10-minute trend peak built from it then failed the Mac's own snapshot check,
  so it sent nothing to other Macs or Home Hub (diagnostics: `shared_validation_errors`) until the load
  dropped. The same rounding could make a second or minute reading invalid for `thermo` clients and
  history. Averages are now kept within the smallest and largest value they average; received data is
  checked as strictly as before.

## [0.15.0] - 2026-11-11 (build 114)

### Added
- **Hosts running Thermo for Windows or Linux.** A Mac now accepts snapshots, widget data and history
  from such a host instead of rejecting them as invalid, including their power source (for example
  measured CPU package power plus GPU board power, `rapl+adl`) and their GPU-memory budget source
  (for example `wddm`). Any source name of 1–32 ASCII letters, digits or `+ . _ -` is accepted, and a
  power source may be measured rather than estimated; every size, range and finite-number check stays
  as it was. A Mac before 0.15 still rejects such a host, so update every Mac before adding one.

### Changed
- The power panel and the power widget name another host's source as it sends it ("Power · rapl+adl ·
  measured" / "Příkon · rapl+adl · měřeno") and show ANE only for a Mac (or a host that reports a
  nonzero value). A Mac's own power keeps its wording ("Chip power · estimate").

## [0.14.0] - 2026-11-10 (build 113)

### Added
- **Update All Macs.** A new command in the app menu and in Settings → Hosts asks every paired Mac
  to run its own update, shows what each one answered (updating to which version, up to date, not
  reachable, …) and then updates this Mac last. Each Mac checks its own feed and installs only
  releases signed with a key it trusts, exactly as a click on its own update control would; the
  request carries no version, address or key. Settings → General → "Let my other Macs start an update
  here" (on by default) turns answering off on a Mac.
  A Thermo older than 0.14 does not know the request, so this release still has to be installed on
  each Mac once the old way (`thermo update` or the update control). Such a Mac is listed as
  "update it once on that Mac" and is not asked.
- **Automatic install, opt-in.** Settings → General → "Install new versions automatically" (off by
  default): the scheduled check (2 minutes after launch, then every 4 hours) installs a newer version
  without asking. A check you start yourself still asks.
- Settings → Hosts shows the Thermo version and build of each paired Mac.
- `Thermo --ask-update <hostID>`: test hook that sends the request to one host and prints its reply.

### Changed
- An install started without a click (automatic, or asked by another Mac) reopens the main window
  after the restart only if it was open.

## [0.13.0] - 2026-11-10 (build 112)

### Changed
- **The per-core breakdown is measured on demand.** The scheduler trace (`thermo-trace`, which tells
  which app runs on which core) now runs only while something shows it: a visible Thermo panel of this
  Mac, or a live viewer on another Mac. It stops 15 s after the last of them and starts within a second
  when a window opens. Until now it ran all the time and took 10–25 % of one core on the studio,
  against about 4 % for the app itself. The sampling rate (4 / 2 / 1 Hz) never changed that: the
  kernel hands the collector every thread switch and interrupt (170,000–310,000 events per second on
  the studio; about a third are interrupts, three quarters of those core-to-core wake-ups), and that
  cost follows the number of events, not how often the sums are published.
  What changes for you:
  - The per-core history has no breakdown by app for the time nobody was watching. Per-core load,
    totals and everything Home Hub pulls are measured as before, from counters.
  - After opening the window the 1 / 5 / 10 / 30 s windows fill from that moment.
  - A Thermo that shows another Mac now watches it live only while one of its own panels is visible.
    Before, a remote Mac selected in the host picker was streamed at 4 Hz even with every window
    closed. A Mac on 0.12 or older still does that and keeps the other Mac's trace running while that
    host is selected, so update all three.
  - **Settings → General → Keep measuring the breakdown when nobody is watching** restores the old
    behaviour (off by default). From a script: `defaults write cz.sgdovin.Thermo traceAlways -bool true`.
- **The "Top processes · 30 s" widget reads CPU counters while the trace is stopped.** macOS lets an
  app read CPU time only of the signed-in user's own processes, so system processes (WindowServer,
  kernel_task, daemons) are missing from the list in that mode; the widget says "CPU counters · without
  system processes". The listed processes are exact. With the trace running the widget is as before.
  `topProcesses30` gains an optional `source` (`"counters"`); older Thermo versions ignore it.

### Added
- `Diagnostics/state.json`: `trace_wanted`, `trace_enabled`, `trace_always`, `trace_demand_visible`,
  `trace_demand_remote`, `trace_idle_stops`, `top30_source`.
- `Tools/test-trace-recovery.py` keeps the trace running for the test and restores the setting.

## [0.12.2] - 2026-11-09 (build 111)

### Fixed
- **The process breakdown no longer stops under heavy load.** When one core ran more than 256
  different processes within 250 ms (a build, many short-lived processes), the collector marks its
  owner table as overflowed, and Thermo then rejected every following frame: "Rozpad přerušen:
  neplatná data", a reconnect, and the same again a little later (the breakdown stopped 23 times in
  one hour on the studio; the failure it recorded was this one).
  Such frames are valid: the collector books the excess as unattributed time and every core still
  sums to exactly 250 ms. They are now accepted, and the affected cores show a slightly lower
  "attributed" share for that moment. Dropped events, discontinuities and ABI errors stop the
  breakdown as before. `Diagnostics/state.json` gains `trace_overflow_frames` and
  `trace_failure_counts` (how often each reason stopped the breakdown).
- **Two consumers with the same account and label no longer sign each other out in a loop.** Each
  sign-in replaced the label's previous token, so two Home Hubs sharing `homehub` / `home-hub` took
  turns invalidating each other on every poll. Every round cost a 600,000-iteration PBKDF2
  derivation and a rewrite of `config.json` on each Mac, every few seconds (about 2.6 % of one core in
  Thermo on the studio). A sign-in now replaces only the same consumer's older token: the one last
  used from the same address, or one not used since Thermo started. Up to four devices may share an
  account and label; beyond that the least recently seen goes. Settings → Users & devices lists each.
- A valid token that arrived while eight consumers were connected was answered with "denied", the
  reply for a revoked token: another Thermo then stayed signed out until it was restarted, and Home
  Hub fell back to its password. The connection is now closed without that reply and the client
  simply retries.

### Changed
- The `minutes` pull reads a day file from its end and stops at the caller's cursor, instead of
  decoding the whole day on every poll: about 11 ms → under 1 ms per poll late in the day. A backfill
  (cursor older than the file) reads forwards as before. Results are identical.
- The power stream decoder no longer searches its whole buffer again for every chunk `powermetrics`
  writes (roughly two thirds of that queue's CPU time).
- `.build-data/` (the data smoke test's build directory) is ignored by git, so running
  `Tools/test-data-smoke.py` no longer leaves the tree dirty for a publish.

## [0.12.1] - 2026-11-09 (build 110)

### Fixed
- Settings could not be resized and the account buttons (Remove) were cut off at the right edge. The
  window is wider (760 pt) and can be made wider still; tables and right-hand buttons follow.

### Changed
- Settings has three tabs: **General**, **Hosts** and **Users & devices**. The separate "Linked devices"
  tab is gone. Its information now sits in the Users tree, where each account already expands into its
  devices:
  - **Connected from:** a connected device shows its IP address.
  - **Without account:** a group for devices that belong to no account (a pairing file, or an account
    that was removed), each with Remove.
- Per-device "Sign out" is now called "Remove", the same as everywhere else.

## [0.12.0] - 2026-11-09 (build 109)

### Added
- **Settings** window (Thermo menu → Settings…, ⌘, or the Settings… button in the main window), with
  four panes:
  - **General:** this Mac's sampling rate (4 / 2 / 1 Hz) and the language.
  - **Hosts:** the Macs this one watches, with their address and connection status, Add host and a
    Remove button per host (no longer only for the host currently selected).
  - **Users:** the connection accounts (formerly the "Accounts…" sheet).
  - **Linked devices:** every device that can sign in to this Mac, with the account it uses (or
    "pairing file" / "deleted account" for older tokens), when it was last seen, the address it is
    connected from right now, and a Remove button.

### Changed
- The main window's top bar keeps only the host picker, Settings…, the average window and the update
  control. Add host, Accounts…, Remove, sampling and the language moved to Settings.
- Sampling in Settings always sets this Mac's own rate, also while the dashboard shows another host
  (that host's rate is still shown in the line under the top bar).

## [0.11.0] - 2026-11-09 (build 108)

### Removed
- "GPU · who uses it" card. The process table's sortable GPU column replaces it; a process that uses
  the GPU but is not in the CPU list (remote hosts send the top 64 by CPU) still gets a table row.

### Changed
- Disks card moved into the freed middle slot and is taller (276 pt): up to four disks get full rows in
  one column, more switch to two columns, the rest scroll.
- Memory card spans both rows. New line under the bar: **wired**, **compressed** and **file cache**,
  i.e. what "used" is made of; compressed takes the pressure badge's color when pressure is elevated.
  The 10-minute memory chart is about 2.5× taller (also for a selected process).

## [0.10.0] - 2026-11-09 (build 107)

### Added
- Process table: a **Memory** column (physical footprint now, like Activity Monitor's "Memory"). Click
  its header to sort by it. "—" means macOS does not let Thermo read that process (another user's or a
  system process). Remote hosts send memory for every listed process from this version on; an older
  host shows "—" except for the selected process.
- Process table: the **GPU** column can be sorted too. Rows without a GPU or memory value always go
  last, in both directions.
- The main window is resizable. The dashboard scales with the window width (60–175 %); extra height
  first lets the disks row grow until every disk has a full row, the rest goes to the process table
  (more rows). The size is remembered. On a screen too small for the dashboard it now opens scaled down
  instead of in a scroll view.

### Changed
- Disks card: disks other than the startup disk are titled by their volume name with the model next
  to it ("DATA1 Samsung SSD 990 PRO 4TB · 4.00 TB"), so two identical drives can be told apart. Disks
  that do not fit are reached by scrolling over the card ("↓2 · scroll") instead of being cut off with
  "+N more".

## [0.9.2] - 2026-11-08 (build 106)

### Changed
- Menu bar: the CPU/GPU ring, the CPU history and the temperature are now one status item instead of
  three, so they sit close together (about 5 pt apart, no macOS gap between items) and read as one app.
  The item is 98 pt wide instead of 118 pt plus two system gaps. One click target and one tooltip with
  all three values.

## [0.9.1] - 2026-11-08 (build 105)

### Changed
- Menu bar: the CPU icon shows 5 columns of whole-Mac CPU (10 s average each, last 50 s, oldest
  left), like the temperature icon, instead of one column per core. On a 32-core Mac it shrinks from
  132 to 22 pt. With a process selected, its share of the whole Mac is drawn in its color.
- GPU card: the subtitle shows how much unified memory the GPU holds and how much of it is active
  ("80 cores · holds 8.2 GB (3.7 GB active)") instead of "memory → Memory card". This is memory, not
  the GPU load shown above it.

### Removed
- "GPU · who uses it" card: the two footnote lines about individual GPU cores and GPU queue time (the
  process table footnote still explains queue time).

## [0.9.0] - 2026-11-08 (build 104)

### Added
- **Process focus:** clicking a process in the table switches the CPU, GPU, Memory and Cores cards to
  that process; a banner above the cards names it. CPU: average over the selected window in % of one
  core (as in Activity Monitor), share of the whole CPU, busiest core, a "now" ring and a 10-minute
  trend. GPU: queue time over the window and over the last second, share of the attributed GPU time and
  a trend. Memory: physical footprint (Activity Monitor's Memory column), share of physical memory and a
  trend. Cores: the process's average per core group. Clicking the row again or "All processes"
  returns to the whole Mac. The trend starts at the selection (CPU is seeded from the 60 s sparkline).
  Memory is readable for processes of the signed-in user; system/root processes show why it is missing.
- **Sampling rate** next to "average": 4, 2 or 1 Hz (default 4, stored as `sampleHz` in the app
  defaults). It sets how often this Mac reads CPU counters, sensors, GPU and memory, refreshes the
  window and the menu bar, and feeds the pull API. The scheduler breakdown (thermo-trace) keeps its
  250 ms frames, so process and per-core attribution and the 1/5/10/30 s windows stay exact. A remote
  host shows its own rate (the control is read-only there).
- Disks card: from 3 disks two columns with compact rows (name, size, bar, used % · free · SSD
  temperature); up to 6 disks fit, more are counted as "+N more".

### Changed
- 1-second readings (pull API `samples`) are weighted by the time each sample covers, so averages are
  the same at 4, 2 and 1 Hz. New optional field `covered` (seconds sampled in that second, normally 1);
  minute rows weight seconds by it (by `n`/4 for older peers). At 2 Hz and 1 Hz `n` is 2 or 1 and the
  per-second maxima are the maxima of 2 or 1 samples (at 1 Hz the max equals the average of that second).
  Minute averages are unchanged. Home Hub needs no change: it reads `t`, the averages and maxima and
  ignores `n`.
- New optional wire fields: `sampleHz` in the shared snapshot (the source's rate; older sources mean 4)
  and `memoryBytes` in a shared process row (only for processes the client selected).
- Lower CPU and memory use. SMC sensors (~300 keys on a Studio) are read in a rotating sweep: each read
  refreshes 1/8 of the keys plus the four hottest keys of each temperature group and all fan/SSD keys,
  so every key is at most 2 s old; the four previously hottest keys are fresh, while a newly hottest key
  can lag until its next slice (~1.3 ms instead of ~8 ms CPU per read). Wake and rate changes force a
  full sweep. Hidden or covered panels drop their frame raster. Rounded boxes are plain CoreGraphics paths and the selected-process color is resolved once per frame.
  With all windows hidden and nothing selected, the per-core/process render is skipped. The fallback
  process-scan buffer exists only while the breakdown is unavailable, and freed malloc pages are
  returned to the system every 30 s.

## [0.8.1] - 2026-11-08 (build 103)

### Added
- `thermo update` brings the main window back after the restart when it was open before the update,
  and reports the outcome like an update started from the window; `--open` (also `update apply
  --open`) does that always. Otherwise the app still restarts in the background, as at login. The app
  keeps `mainWindowOpen` in its defaults for this.

## [0.8.0] - 2026-11-08 (build 102)

### Changed
- Connection accounts window: a table of accounts (created, devices, connected now) with Change
  password and Remove per account and "+ Add account"; each account expands into the devices signed in
  with it (one service account can serve several devices), with "last seen" and a per-device Sign out
  that revokes only that device's token. The form below appears only for "New account" or "Change
  password – <name>" (username locked). The fingerprint has a Copy button. Thermo now records the last
  sign-in/reconnect per token (config.json `tokenSeen`, written at most once a minute per token).
- Redesigned desktop widgets in the 0.8 style: Overview (CPU / GPU / Memory rings and temperature
  pills, like the Mac tile in Home Hub), CPU and GPU (average, "now" ring, 10-minute sparkline; GPU
  shows its top consumers), new Memory and Disks widgets, and updated Fleet, Big numbers, Processes
  (with a GPU column) and Power. The separate Temperature widget is gone; existing Temperature widgets
  show CPU. Widget cache additions are optional, so 0.7.x hosts still render (missing details show "—").
- Redesigned main window (1200 pt): CPU, GPU and Memory cards with a big average over the selected
  window, a "now" ring (last 1 s) and a 10-minute chart; a Cores card with one sub-card per core type;
  "GPU · who uses it" (GPU time per process); Memory answers used / GPU holds / of which active / apps
  and system / available / GPU can still take / swap, with pressure and RAM temperature; a Disks card
  per physical device; the process table gains a "GPU" column. One averaging-window switch (1/5/10/30 s)
  drives every rolling number. The core detail opens as a bubble inside the window; fan speeds are in
  the footer. The "GPU detail" button is gone (GPU is now on the main window).
- The update icon (and the app menu item) asks before installing: "Je k dispozici nová verze … —
  přeješ si teď aktualizovat?" with **Ano** / **Zrušit**. Cancel leaves the icon in the "update
  available" state. `thermo update` still never asks.
- After an update started from the window, the relaunched Thermo reopens the main window and shows
  "Thermo aktualizováno na …" instead of staying hidden in the background.

### Added
- Per-process GPU-time attribution (IOKit AGXDeviceUserClient, no sudo; not yet verified against
  Activity Monitor), ten-minute utilization and memory trends (10 s points), detailed unified-memory
  accounting and physical-disk capacity breakdowns with optional SSD temperatures (Docs/DATA-0.8.md).
  Sharing carries them as backward-compatible optional fields.
- Glass design: on macOS 26+ the cards of every window are Liquid Glass (`NSGlassEffectView`) over a
  translucent window that blurs the desktop, the push buttons use the glass bezel, and desktop
  widgets are a single glass pane. Before macOS 26 a translucent material is used instead. Light and
  dark mode follow macOS. `defaults write cz.sgdovin.Thermo glassDisabled -bool YES` restores the
  opaque look.
- The app version and build ("Thermo 0.7.2 (build 101)") in the bottom-right corner of the main window.

## [0.7.2] - 2026-11-08 (build 101)

### Changed
- RAM, swap and GPU memory (GPU memory / GPU allocated) are shown in binary GB (2^30 bytes) under a
  "GB" label everywhere, like Activity Monitor and Home Hub: widgets, `thermo sensors`, `minutes` and
  `samples` switch from decimal GB, the main window from the "GiB" label. Disk sizes stay decimal.

### Fixed
- Memory "used" (`memUsed` in readings and minute rows, the main window, widgets, `thermo sensors`)
  now counts like Activity Monitor's "Memory Used": app memory (anonymous pages − purgeable) + wired +
  compressed. The old active + wired + compressed − purgeable missed anonymous pages on the inactive
  queue, so a loaded but idle model was not counted (studio: 122 GiB reported while the GPU had
  150 GiB allocated; now ≈ 193 GiB), and it counted file cache on the active queue. Field name, byte
  units and range are unchanged, so this is a fix, not a reinterpretation. Minute rows written before
  this build keep the old values, so memory charts change once (usually up; down on a host with a
  large active file cache). Until every Mac runs this build, the fleet widgets and Home Hub mix both
  definitions.

## [0.7.1] - 2026-11-08 (build 100)

### Added
- Update icon in the top-right corner of the main window: shows idle, checking (rotating), update
  available (accent + badge, tooltip "Aktualizovat na X (build N)"), updating and error (tooltip
  with the reason). Clicking it checks for an update and, if one is offered, installs it right away.

### Changed
- The icon and the "Zkontrolovat aktualizace… / Aktualizovat na …" menu item share one code path
  and no longer show confirmation or instruction dialogs; "up to date" and refusal reasons appear as
  a brief non-modal message.
- `thermo update` (and `update apply`) installs a newer build without asking, also on a terminal;
  `--yes` is still accepted and changes nothing. `thermo update check` stays read-only.
- Docs: not backing up the release signing key is recorded as an explicit owner decision.

## [0.7.0] - 2026-11-07 (build 99)

### Added
- `thermo` command-line interface with subcommands (`status`, `doctor`, `version`, `sensors`, `disks`,
  `minutes`, `samples`, `hosts …`, `accounts …`, `sharing …`, `update …`), `--json` output, documented
  exit codes and `thermo help <command>`. Arguments are strict per command (typos exit 2). All legacy
  flags keep working.
- Signed self-update on a single `stable` channel: `thermo update check|apply|rollback|status`,
  "Check for Updates…/Update to …" in the app menu. The feed's `stable.json` is one Ed25519-signed
  envelope (manifest bytes + signatures). Downloads are streamed with byte caps and deadlines.
- One update coordinator holds the update lock from the check to the final health check
  (competitors exit 5). App and root helpers form one journaled transaction: the app is exchanged
  with an atomic `RENAME_SWAP`, recovery is idempotent, and the app is rolled back automatically
  (helpers included) when the new build fails its health check. A rollback whose result cannot be
  verified exits 16 and is retried by `thermo update status`. Failed or rolled-back builds are
  quarantined; replayed older feeds are refused.
- Root-owned update installer `thermo-update-root`, installed by `Tools/install-local.sh`. It
  verifies the signed manifest with root-owned keys and is the only code an update runs as root.
  It journals its helper operations and keeps a store of verified pairs, so a root installer killed
  at any point leaves the old pair restorable. Helper-changing updates require a narrow sudoers
  rule for exactly that binary (offered by `install-local.sh`) and check it with `sudo -k -n` before
  any change, so a cached sudo ticket never counts; otherwise exit 11 and nothing is changed.
- `Tools/install-local.sh` asks every question and checks every prerequisite first, then runs the
  local install as one journaled transaction on the update engine (atomic app exchange, one root
  step that also raises the downgrade floor, a durable backup of the previous root installer, trust
  keys, collector script and sudoers rule that every undo restores together with the helpers,
  recovery on the next run, status and app start, final-state verification including the root
  files). Collector health is checked before and
  after every update (stopped collectors are restarted, or the update refuses with exit 17).
- Reproducible root helpers, a build receipt with the source revision, and `Tools/publish-release.sh`,
  which writes the static Caddy feed layout, refuses stale or unsigned-key builds, and validates the
  release with the client's own code before writing it.
- Pull API: the `ready` reply carries optional `appVersion` and `appBuild`.

## [0.6.0] - 2026-11-07 (builds 97–98)

### Added
- Pull API readings and minute rows carry GPU memory, GPU allocated memory, memory pressure and swap
  (optional fields; older clients ignore them).

## [0.5.2] - 2026-11-07 (builds 91–96)

Last version before Semantic Versioning was adopted; the summary is reconstructed from the git history.

### Added
- RAM in widgets and shared with peers (91), connection accounts with username/password login (93),
  pull API with 1 s readings, minute rows on disk and disk space (95).

### Fixed
- Signed-out peers no longer lock out their address; 0 °C temperatures are dropped (96).
