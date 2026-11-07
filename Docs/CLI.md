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
| `tailscale update`, `brew upgrade` | `update` checks and installs, asks for confirmation, `--yes` for scripts, `--dry-run`/tracks (stable/unstable) | `thermo update [check|apply|rollback]`, `--yes`, `--channel stable|beta`, `--simulate` |
| `softwareupdate -l`, `git diff --exit-code` | "something to do" reported via a dedicated exit code, distinct from errors | `update check` exits **10** when a build is available |
| `launchctl`, `systemctl` | inspect service state rather than guess it | `status`/`doctor` read `launchctl print gui/<uid>/cz.sgdovin.Thermo` |
| BSD `sysexits.h`, POSIX utilities | 0 ok, 1 failure, 2 usage | same, plus Thermo-specific codes ≥ 10 for update outcomes |
| `brew`, `gh` install | a command on `PATH` without root: Homebrew's prefix is user-writable | symlink into `/opt/homebrew/bin`, `/usr/local/bin` (if writable) or `~/.local/bin` |

Rules followed: secrets are never taken from arguments (passwords come from stdin or a no-echo
prompt); commands that change pairing state refuse while the app runs (exit 5) instead of racing it;
interactive confirmation only on a terminal, `--yes` otherwise (no prompt from a background process).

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
| `thermo update check [--feed <url>] [--channel stable\|beta] [--json]` | Fetch + verify the signed manifest, compare builds |
| `thermo update [apply] [--yes] [--no-wait] [--timeout <s>]` | Download, verify, install, health-check, auto-rollback |
| `thermo update rollback [--yes]` | Swap back to the previous copy (again = roll forward) |
| `thermo update status [--json]` | Feed, channel, keys, last check, last install result, log path |

`<id|name>` accepts the host UUID, its name or its hostname (case-insensitive) as shown by `hosts list`.
Hosts can be addressed in `hosts test/pull-test/remove` and `samples --host`.

Testing options of `update` (see [UPDATES.md](UPDATES.md)): `--simulate --prefix <dir>` installs into
`<dir>/Thermo.app` without launchd, LaunchServices, WidgetKit, process kills or sudo;
`--trust-key <base64|file>` adds a trusted public key (only with `--simulate` when installing);
`--no-detach` runs the installer inline; `--test-fail-health` forces a failed health check (simulation only).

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
| 3 | Action required: confirm a fingerprint (`hosts login`), or `--yes` needed without a terminal / cancelled |
| 4 | A test ran and reported a failed check (`hosts pull-test`) |
| 5 | Busy: Thermo is running (pairing changes) or another update holds the lock |
| 10 | `update check`: a newer build is available |
| 11 | Update needs the root helper step and `sudo -n` was not possible; the exact command is printed |
| 12 | Verification failed: signature, archive size/SHA-256, bundle identity/version, code signature, helper hashes, or an inconsistent/wrong-channel manifest |
| 13 | The new build failed its health check and was rolled back |
| 14 | The update feed or archive could not be fetched |
| 15 | Updates are not configured (no feed URL or no trusted key) |

`hosts test` keeps its legacy codes (3 = no samples received).

## Examples

```sh
thermo status
thermo doctor || echo "fix the items above"
thermo sensors --json | jq .memPressure
thermo minutes --last 60 --json | jq 'map(.cpuMax) | max'
thermo samples --host mini --limit 10
thermo hosts login mini.home.sgdovin.xyz --username homehub           # prints fingerprint, exit 3
printf '%s\n' "$PW" | thermo hosts login mini.home.sgdovin.xyz --username homehub --accept-pin <fp>
thermo update check; [ $? -eq 10 ] && thermo update --yes
thermo update rollback --yes
```
