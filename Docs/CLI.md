# Thermo command line

`thermo` is the app binary (`Thermo.app/Contents/MacOS/Thermo`) driven by subcommands. Without a
subcommand the binary starts the app, so the LaunchAgent (`Thermo --background --no-widgets`), the
test scripts and every legacy flag keep working unchanged.

```
thermo <command> [<subcommand>] [arguments] [options]
thermo help [<command> [<subcommand>]]      thermo <command> --help      thermo --version
```

## Research summary

What comparable tools do, and what Thermo takes from them:

| Tool | Convention | Adopted |
| --- | --- | --- |
| `gh`, `tailscale`, `brew`, `kubectl` | noun → verb subcommands (`gh repo list`, `brew services list`); `help <cmd>` and `<cmd> --help` | `thermo hosts list`, `thermo help update` |
| `gh` | `--json` for machine output, human tables by default; non-zero exit when a check fails | `--json` on every read command |
| `tailscale status`, `brew doctor`, `flutter doctor` | one-screen status + a doctor that prints fixes and exits non-zero on failures | `thermo status`, `thermo doctor` |
| `tailscale update`, `brew upgrade` | `update` checks and installs, asks for confirmation, `--yes` for scripts, `--dry-run`/tracks (stable/unstable) | `thermo update [check|apply|rollback]`, `--yes`, `--simulate` (a single channel, stable) |
| `softwareupdate -l`, `git diff --exit-code` | "something to do" reported via a dedicated exit code, distinct from errors | `update check` exits **10** when a build is available |
| `launchctl`, `systemctl` | inspect service state rather than guess it | `status`/`doctor` read `launchctl print gui/<uid>/cz.sgdovin.Thermo` |
| BSD `sysexits.h`, POSIX utilities | 0 ok, 1 failure, 2 usage | same, plus Thermo-specific codes ≥ 10 for update outcomes |
| `brew`, `gh` install | a command on `PATH` without root: Homebrew's prefix is user-writable | symlink into `/opt/homebrew/bin`, `/usr/local/bin` (if writable) or `~/.local/bin` |

Rules followed: secrets are never taken from arguments (passwords come from stdin or a no-echo
prompt); commands that change pairing state refuse while the app runs (exit 5) instead of racing it;
interactive confirmation only on a terminal, `--yes` otherwise (no prompt from a background process),
except `thermo update`/`update apply`, which never prompt: installing the offered build is the
command's purpose, and `update check` is the read-only variant;
arguments are strict: each command accepts exactly the positional arguments, flags and options of
its usage line (`thermo help <command>`), so a typo such as `thermo update chekc` is a usage error
(exit 2) before anything touches the network or the installation.

## Installing the `thermo` command

The bundle contains a tiny launcher, `Thermo.app/Contents/Resources/thermo`, that resolves its own
location and `exec`s `../MacOS/Thermo`. It is a script rather than a direct symlink to the binary so
the binary always runs from inside its bundle (Info.plist version and embedded update keys).

`Tools/install-local.sh` offers to link it (no sudo):

- `THERMO_INSTALL_CLI=1` links it, `0` skips; unset asks on a terminal and skips otherwise (remote installs).
- The first user-writable directory of `$THERMO_CLI_DIR`, `/opt/homebrew/bin`, `/usr/local/bin`,
  `~/.local/bin` is used; an existing non-symlink `thermo` is never replaced.

Manually: `ln -s /Applications/Thermo.app/Contents/Resources/thermo /opt/homebrew/bin/thermo`.
The link survives updates because the bundle path does not change.

## Commands

| Command | Description |
| --- | --- |
| `thermo status [--json]` | Installed version/build, this binary, LaunchAgent state and pid, collector helpers vs app, sharing, update feed, last check/install, CLI link |
| `thermo doctor [--json]` | Checks app + signature, LaunchAgent plist, agent running, root helpers match, sharing config, update feed + keys, CLI on PATH. Prints fixes. Exit 1 if any check fails (warnings do not fail) |
| `thermo version [--json]` (`--version`) | `Thermo 0.7.0 (build 99)` |
| `thermo sensors [--json]` | One local sensor read (GPU %, GPU memory, allocated, memory, pressure, swap, temperatures). `--json` = legacy `--sensors` output |
| `thermo disks [--json]` | Local disk space as sent to Home Hub |
| `thermo minutes [--last <min>] [--limit <n>] [--json]` | Minute rows stored on this Mac (`~/Library/Application Support/Thermo/History`), default last 15 min |
| `thermo samples --host <id\|name> [--limit <n>] [--json]` | Latest 1 s readings of a paired Mac via the pull API (1 s readings exist only in the collector's memory) |
| `thermo hosts list [--json]` | Paired Macs |
| `thermo hosts add <hostname> --username <u>` | SSH onboarding (password on stdin) = `--add-host` |
| `thermo hosts login <host> --username <u> [--accept-pin <fp>] [--label <l>] [--test]` | Account login = `--login-host` / `--login-test`; exit 3 prints the fingerprint to confirm |
| `thermo hosts remove <id\|name>` | Forget a paired Mac locally (quit Thermo first; its token stays valid on that Mac) |
| `thermo hosts test <id\|name> [--seconds] [--select-pid] [--dump-last] [--subscription-cycle] [--bad-token] [--bad-pin] [--verbose]` | Stream test = `--network-test` |
| `thermo hosts pull-test <id\|name> [--seconds] [--interval]` | Home Hub-style polling test = `--pull-test` |
| `thermo accounts list\|add <u>\|remove <u>` | Connection accounts (`add` reads the password from stdin or a no-echo prompt) |
| `thermo sharing info [--json]` | Sharing state, fingerprint, accounts, peers (`--json` = `--sharing-info`) |
| `thermo sharing enable\|export-invite <file> --hostname <h> [--client-id]\|import-invite <file>\|revoke-legacy` | = `--enable-sharing`, `--export-invite`, `--import-invite`, `--revoke-legacy-pairings` |
| `thermo widgets reload` | = `--reload-widgets` |
| `thermo debug askpass-self-test` | = `--askpass-self-test` |
| `thermo update check [--feed <url>] [--allow-quarantined] [--json]` | Fetch + verify the signed envelope, compare builds |
| `thermo update [apply] [--open] [--feed <url>] [--timeout <s>] [--allow-quarantined] [--no-wait] [--no-detach]` | If a newer build is offered: download, verify, install app + helpers as one transaction, health-check, auto-rollback. **Never asks for confirmation**, also on a terminal (since 0.7.1); `--yes` is still accepted and changes nothing. Since 0.8.1 the restarted app reopens its main window and reports the outcome (like an update from the window) if the window was open before the update; `--open` does that always; otherwise the app restarts in the background, as at login |
| `thermo update rollback [--yes] [--to <build>] [--timeout <s>] [--no-wait] [--no-detach]` | Restore the previous copy; rolling *forward* needs an explicit `--to`; repeating is a no-op |
| `thermo update status [--json]` | Feed, keys, root installer, last check, last transaction, quarantine; recovers an interrupted update |

`<id|name>` accepts the host UUID, its name or its hostname (case-insensitive) as shown by `hosts list`.
Hosts can be addressed in `hosts test/pull-test/remove` and `samples --host`.

`apply` and `rollback` start a coordinator that holds the update lock until the final health check
or rollback (its own launchd job; `--no-detach` runs it in this process, `--no-wait` returns at once).
When the change replaces root helpers, a sudoers rule must allow the root installer without a
password (`sudo -k -n`, so a cached ticket does not count; `Tools/install-local.sh` offers the rule).
Otherwise exit 11 before anything changes.
A second `update`/`rollback` meanwhile exits 5. Details: [UPDATES.md](UPDATES.md).

Testing options (see [UPDATES.md](UPDATES.md#testing-without-touching-the-installation)):
`--simulate --prefix <dir>` installs into `<dir>/Thermo.app`, where `<dir>` must contain the marker
file `.thermo-simulation-root` and must not be or lie in a production location; `--trust-key
<base64|file>` adds a trusted public key (simulation only). Hidden simulation-only hooks:
`--test-fail-health`, `--test-health-hang`, `--test-health-delay <s>`, `--test-no-sudo`,
`--test-sudo-ticket-only`, `--test-sudo-honour-ticket`,
`--test-root-fail-install`, `--test-root-fail-restore`, `--test-root-fail-verify`,
`--test-root-crash <point>`, `--test-no-atomic-swap`, `--test-inject crash-after:<step>|fail:<step>`.

## Legacy flags

All existing flags remain and behave exactly as before (JSON output, exit 2 on failure). App modes:
`--background`, `--no-widgets`, `--smoke-test`, `--lifecycle-test`, `--verbose` start the app.
Mapping of the others: `--sensors` → `sensors --json`, `--disks` → `disks --json`, `--add-host` →
`hosts add`, `--login-host`/`--login-test` → `hosts login [--test]`, `--network-test` → `hosts test`,
`--pull-test` → `hosts pull-test`, `--add-account`/`--remove-account`/`--list-accounts` → `accounts …`,
`--sharing-info`/`--enable-sharing`/`--export-invite`/`--import-invite`/`--revoke-legacy-pairings` →
`sharing …`, `--reload-widgets` → `widgets reload`, `--askpass-self-test` → `debug askpass-self-test`.
Modifiers (`--username`, `--hostname`, `--client-id`, `--label`, `--accept-pin`, `--seconds`,
`--interval`, `--select-pid`, `--dump-last`, `--bad-pin`, `--bad-token`, `--subscription-cycle`) are
options of the corresponding subcommands.

## Output

Human-readable tables by default; `--json` prints one pretty-printed JSON document with sorted keys on
stdout. Errors go to stderr prefixed with `thermo:`. Progress messages of `update apply` go to stdout
only without `--json`.

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | Success (for `update check`: up to date, or nothing installable) |
| 1 | Runtime failure (I/O, network, launchd); `doctor` found a failing check |
| 2 | Usage error or invalid data. Wrapped legacy operations keep their historical 2 for any failure |
| 3 | Action required: confirm a fingerprint (`hosts login`), or `--yes` needed without a terminal / cancelled (`update rollback`) |
| 4 | A test ran and reported a failed check (`hosts pull-test`) |
| 5 | Busy: Thermo is running (pairing changes) or another update, rollback or recovery holds the lock |
| 10 | `update check`: a newer build is available |
| 11 | The change replaces root helpers, but no sudoers rule lets the root installer run without a password (`sudo -k -n thermo-update-root preflight` failed; a cached ticket does not count), or the root installer is not installed; nothing was changed. Rerun `Tools/install-local.sh` and accept the rule |
| 12 | Verification failed: envelope signature, archive size/SHA-256 or byte cap, bundle identity/version/revision/keys, code signature, helper hashes, an inconsistent version or a stale (replayed) feed |
| 13 | The new build failed its health check and was rolled back |
| 14 | The update feed or archive could not be fetched |
| 15 | Updates are not configured (no feed URL or no trusted key) |
| 16 | A rollback or recovery ran but the app or the root helpers could not be verified; it stays pending and `thermo update status` retries it |
| 17 | Degraded: the root collectors are not running and could not be restarted (no sudoers rule); `update apply/rollback` change nothing, `update status` reports it |

`hosts test` keeps its legacy codes (3 = no samples received).

### Windows (`thermo.exe`)

The same codes; where the Mac talks about sudo and root helpers, Windows has the `ThermoCollector`
service, which installs updates ([UPDATES.md](UPDATES.md#windows)):

| Code | Windows meaning |
| --- | --- |
| 10 | `update check`: a newer build is available |
| 11 | The `ThermoCollector` service is not installed, or this account may not use it (not a member of the local group `Thermo Users`; the pipe refuses it). Install Thermo with its MSI, or add the account to the group and sign in again |
| 12 | Verification failed: envelope signature (with the keys in `%ProgramFiles%\Thermo\keys`), product/platform, size/SHA-256 or byte cap of the MSI, untrusted keys file, or a stale (replayed) feed |
| 13 | The new build failed its health check (service on the new build, pipe, version, keys, apps) and the previous package was reinstalled |
| 14 | The feed or the MSI could not be fetched |
| 15 | Not configured: no feed URL or no trusted key installed (and every `update` command on a non-Windows build of the Rust CLI) |
| 16 | A rollback or recovery ran but the installed build could not be verified; it stays pending and `thermo update status` (or the next service start) retries it |
| 17 | Degraded: the service is installed but not running or not answering; `update apply/rollback/check` change nothing. An administrator's `thermo update status` still recovers an interrupted update with the service down |

Windows commands: `thermo update [apply] [--open] [--yes] [--feed <url>] [--timeout <s>]
[--allow-quarantined] [--allow-no-rollback] [--no-wait] [--no-detach]`, `thermo update check [--feed
<url>] [--allow-quarantined]`, `thermo update rollback [--yes] [--to <build>] [--timeout <s>]
[--allow-no-rollback] [--no-wait] [--no-detach]`, `thermo update status`, all with `--json` and
`--simulate --prefix <dir>`. Differences from the Mac: no `--trust-key` (the simulation root's
`ProgramFiles\Thermo\keys\UpdatePublicKeys.txt` is the trust anchor, as the installed keys are for the
service); `--no-detach` is accepted and changes nothing (the installer always runs in the service);
`--allow-no-rollback` installs although no verified package of the installed build is kept (the first
update after a manual MSI install seeds one from the feed); `rollback` chooses among the packages the
service keeps (at most 3) instead of a single previous copy, with the same roll-forward rule. Hidden:
`update _validate-feed` (every OS; publish-windows-release.sh), `update _sim-app` (simulation),
test hooks `--test-inject`, `--test-fail-health`, `--test-health-delay` (simulation only).
`thermo update status` (Windows) shows **Running now** — the service's update lock, a runner start,
or a runner it started that has not published its result while its process lives (also before it
takes the lock), named as "run <id>: runner pid <pid> since <time>" — and **Pending recovery**, both
from one read under the update lock; `--json` has them as `busy`, `activity` and `pending`. The app's update center starts a
round only when both are "no"; as administrator, `status` recovers a pending transaction (UPDATES.md,
"When this PC stays busy"). No exit code changed.

#### `Thermo.exe --process-action` (the app's one-action elevated helper, not `thermo.exe`)

The process menu starts the **installed** `Thermo.exe` through UAC with exactly
`--process-action <quit|forceQuit|suspend|resume> --pid <n> --birth <µs>` (Docs/WINDOWS-INSTALL.md,
"Administrator actions in the process menu"). It runs before the app starts anything, acts at most once
and exits with its own codes, which are **not** the `thermo.exe` codes above:

| Code | Meaning |
| --- | --- |
| 0 | Done (End Task: the close request was posted to the process's windows) |
| 2 | Usage: not exactly the three options, an unknown action, PID ≤ 1 or a start time that is 0 or has bit 63 set |
| 3 | Gone: no process with that PID and start time (also one that exited while its object stayed open) |
| 4 | Refused: a protected name, Thermo itself (incl. the updater's runner and recovery copies) or a process Windows marks critical — checked on the live list before any privilege and again on the action's own handle |
| 5 | No window: End Task found no window of the process to close (nothing was done; Force End ends it) |
| 6 | Denied with SeDebugPrivilege enabled: a protected process, or its access rules refuse even an administrator |
| 7 | Failed (including a failed privilege call followed by a refusal) |
| 8 | Denied, and the approving administrator's token does not hold SeDebugPrivilege ("Debug programs" policy) |
| 9 | Unverified: the process list or the image name could not be read, so nothing was done (fail closed) |

### Linux (`/usr/bin/thermo`, headless v1)

The same command tree and codes ([LINUX-INSTALL.md](LINUX-INSTALL.md)). `status` and `doctor` read
systemd (`thermo.service`, `thermo-update.path`), `/run/thermo/status.json` and dpkg; `sensors` and
`disks` read the Linux collector in-process (`sensors --json` has the Mac keys plus a `linux`
section); `update …` is the dpkg updater ([UPDATES.md](UPDATES.md#linux)). Commands that read or
change the daemon's private data (`accounts`, `sharing`, `hosts`, `samples`, `minutes`) need `sudo`:
as root the CLI becomes the `thermo` user before touching any file; another user gets exit 1 with a
hint. Pairing changes that write `config.json` exit 5 while `thermo.service` runs (it holds
`instance.lock`, like the app on the Mac and Windows).

| Code | Linux meaning |
| --- | --- |
| 10 | `update check`: a newer build is available |
| 11 | `update apply/rollback` need root: rerun with `sudo`; nothing was changed (`update status` as a normal user only reports a pending transaction; as root it recovers it) |
| 12 | Verification failed: envelope signature (with `/usr/share/thermo/keys/UpdatePublicKeys.txt`), product/platform/package/architecture, size/SHA-256 or byte cap of the `.deb`, its control fields, or a stale (replayed) feed |
| 13 | The new build failed its health check (dpkg version, `thermo.service` running it, fresh status from the service's pid, keys) and the previous package was reinstalled |
| 14 | The feed or the package could not be fetched (https through `/usr/bin/curl`) |
| 15 | Not configured: no feed URL or no valid trusted key file (root-owned, not group/other-writable) |
| 16 | A rollback or recovery ran but the installed build could not be verified; it stays pending, `sudo thermo update status` retries it |
| 17 | not used on Linux (a stopped `thermo.service` does not block an update: the update starts it) |

Linux commands: `thermo update [apply] [--feed <url>] [--timeout <s>] [--allow-quarantined]
[--allow-no-rollback] [--unattended]`, `thermo update check [--feed <url>] [--allow-quarantined]`,
`thermo update rollback --yes [--to <build>] [--timeout <s>] [--allow-no-rollback]`, `thermo update
status`, all with `--json` and `--simulate --prefix <dir>` (hooks `--test-inject`, `--test-fail-health`).
`--unattended` marks the run that `thermo-update.service` starts for another computer's request.
`--open`, `--no-wait` and `--no-detach` are accepted and change nothing (the transaction runs in the
calling process, shielded from SIGHUP/SIGINT/SIGTERM). Not available on Linux (exit 2): `hosts add`
(SSH onboarding), `widgets reload`, `debug askpass-self-test`, the hidden Mac/Windows-only `update
_install-local`, `_run`, `_sim-app`. `update _validate-feed` accepts Linux envelopes on every OS
(`Tools/publish-linux-release.sh`).

## Examples

```sh
thermo status
thermo doctor || echo "fix the items above"
thermo sensors --json | jq .memPressure
thermo minutes --last 60 --json | jq 'map(.cpuMax) | max'
thermo samples --host mini --limit 10
thermo hosts login mini.home.sgdovin.xyz --username homehub           # prints fingerprint, exit 3
printf '%s\n' "$PW" | thermo hosts login mini.home.sgdovin.xyz --username homehub --accept-pin <fp>
thermo update check; [ $? -eq 10 ] && thermo update      # check is read-only; update installs without asking
thermo update rollback --yes
```
