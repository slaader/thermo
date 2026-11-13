# Thermo for Linux — install, use, upgrade, remove (headless v1)

One Debian package, `thermo_<version>-<build>_amd64.deb`, built by `ports/installer/linux/build-deb.sh`
with plain `dpkg-deb`. Thermo for Linux v1 is **headless**: no window or tray icon. The host is viewed
from the Thermo apps on macOS and Windows (and polled by Home Hub) over the same TLS share protocol on
TCP 49286; on the host itself there is the `thermo` command line. Debian 12+/Ubuntu 22.04+ (glibc ≥
2.34), systemd, amd64. A desktop GUI, eBPF per-core attribution and arm64 are later phases
([Reports/ports/phase4-linux-headless.md](../Reports/ports/phase4-linux-headless.md)).

## What gets installed

| Path | What |
| --- | --- |
| `/usr/bin/thermo` | the CLI (Docs/CLI.md, "Linux") |
| `/usr/libexec/thermo/thermod` | the daemon |
| `/usr/lib/systemd/system/thermo.service` | the daemon's unit (enabled and started on install) |
| `/usr/lib/systemd/system/thermo-update.path`, `thermo-update.service` | the remote-update trigger and the root oneshot it may start |
| `/etc/systemd/system/thermo-recover.service`, `.timer` | written by the updater (not package files) only while an update is unfinished: recover it at boot, every 5 min and when the update unit fails |
| `/usr/lib/sysusers.d/thermo.conf` | the system user and group `thermo` |
| `/usr/share/thermo/keys/UpdatePublicKeys.txt` | the update trust anchor (package-managed) |
| `/usr/share/thermo/update-feed.txt` | the default feed: `Config/UpdateFeedURL.txt` + `/linux/` |
| `/etc/thermo/update.conf` | conffile: `feed =` override, `remote-updates = yes/no` |
| `/var/lib/thermo/` (thermo, 0750) | `Sharing/` (accounts, device tokens, TLS identity; 0700), `History/` (minute files, 8 UTC days), `update-request` |
| `/run/thermo/status.json` (0644) | the daemon's status, read by `thermo status` and the update health check |
| `/var/lib/thermo-update/` (root) | the updater: journal, policy, last check/run, log (0644), `store/`, `incoming/`, `bin/thermo-recover` (0700; the recovery runner, a copy of the CLI from before the last update), `recovery-needed` and `ownership.json` (only while an update is unfinished; the latter records what its last `dpkg -i` left installed) |

Dependencies: `libc6 (>= 2.34)` (the highest non-weak glibc symbol version of the binaries), `systemd`,
`curl` (https feeds).

## Install

```sh
sudo apt install ./thermo_0.18.0-121_amd64.deb      # or: sudo dpkg -i …; apt resolves curl
thermo status                                       # any user
thermo doctor                                       # checks + fixes; exit 1 if one fails
sudo thermo accounts add homehub                    # password from stdin or a no-echo prompt
```

Then on a Mac: `thermo hosts login <linux-host> --username homehub` prints the TLS fingerprint (exit
3); compare it with `thermo status` on the Linux host and rerun with `--accept-pin <fingerprint>`, or
add the host in Thermo → Settings → Hosts. Home Hub signs in the same way.

The firewall is not changed by the package (there is no standard Debian firewall API). If one is
active, allow TCP 49286 from the LAN, e.g. `sudo ufw allow from 192.168.0.0/16 to any port 49286
proto tcp`. The share server itself refuses every peer that is not on a private or link-local
address.

## The daemon (`thermo.service`)

`thermod` runs as the dedicated system user **`thermo`** (no login shell, no capabilities) and does
three things: samples the host (1 Hz, 4 Hz while a viewer watches live), keeps the minute history
and the 1 s readings ring for the pull API, and serves the share protocol (accounts and device
tokens, live snapshots at 250 ms / 30 s / pull-only, per-core history, `samples`/`minutes`/`disks`,
remote `update`). Remote quit (`signal`) is **not** served on Linux v1: there is no logged-in user
whose processes it would be about, and Macs and Windows do not offer it for Linux hosts.

Hardening (`systemd-analyze security thermo.service`: exposure 2.0 "OK"): `ProtectSystem=strict`,
`ProtectHome=read-only` (so `statvfs` still sees a separate `/home`), `PrivateTmp`, `PrivateDevices`,
`NoNewPrivileges`, empty `CapabilityBoundingSet`, `RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6`,
`RestrictNamespaces`, `MemoryDenyWriteExecute`, `SystemCallFilter=@system-service ~@privileged
@resources`, `ProtectKernel{Tunables,Modules,Logs}`, `ProtectControlGroups`, `ProtectClock`,
`UMask=0077`. What it deliberately keeps: every process visible in `/proc` (per-process CPU and
memory — no `ProtectProc=invisible`, no `ProcSubset=pid`) and network access. Every reading is a
world-readable file; the privilege of each source is listed in the phase report. In an Incus/LXC
container the container manager's own drop-in (`/run/systemd/system/service.d/zzz-lxc-service.conf`)
relaxes some of these (`NoNewPrivileges`, `ProtectKernelTunables`, `ProtectControlGroups`); on a
real host the unit applies as written.

Options (`systemctl edit thermo.service`, then an `ExecStart=` override): `--hz 1|2|4` (live rate,
default 4), `--idle-hz 1|2|4` (default 1), `--no-share`, `--bind <addr:port>`, `--extended-sources`
(power/extended source names for Macs ≥ 0.15).

CPU hot-plug (offlining a CPU, `chcpu`, a container's CPU set changing): the daemon follows the CPUs
`/proc/stat` lists, rebuilds the core groups, and starts a new session with fresh per-core history
on every change of that set — also when other CPUs replace the same number of CPUs (viewers see
the new set after one sample).

Processes keep their identity (pid + start time) across `exec()`, as on the Mac; their name and
executable follow the program they run now (a changed `comm` or executable link is noticed at the
next scan; otherwise names and details are read again at least every 10 s), their user is the
effective uid (`ps` USER).

Power: CPU-package power comes from RAPL `package-N` zones only, and only where the counter is
readable (root-only since Linux 5.10, so normally not for the daemon); the platform zone `psys` and
the child zones are shown separately and never added to it.

Logs: `journalctl -u thermo.service`. Overhead measured on the test host (Ryzen 9 7900, 4 vCPU
container): 0.22 % of one core idle (1 Hz), 0.78 % with a live 4 Hz viewer, 5.3 MB RSS.

## Accounts and private data

The daemon's data in `/var/lib/thermo` belongs to `thermo` and is private. Commands that read or change
it — `accounts …`, `sharing …`, `hosts …`, `samples`, `minutes` — run with `sudo`: as root the CLI first
**becomes the `thermo` user** (groups, gid, uid, irreversibly) and only then touches a file, so
everything it writes is the daemon's and it never acts there with more rights than the daemon has. Any
other user gets a "run it with sudo" error (exit 1). `thermo status`, `doctor`, `sensors`, `disks`,
`version` and `update check` need no privileges.

Accounts are picked up by the running daemon (a removed or re-created account's tokens are dropped
within 15 s). Pairing changes that write `config.json` (`hosts login` without `--test`, `hosts remove`,
`sharing enable/import-invite/revoke-legacy`) refuse with exit 5 while the daemon runs, as they do
while the Mac or Windows app runs: stop it first (`sudo systemctl stop thermo`). A headless host rarely
needs paired hosts of its own; `hosts login --test` works at any time.

## Updates

`sudo thermo update` installs a newer signed build (dpkg, health check, automatic rollback);
`thermo update check` (any user) only asks (exit 10 = available). Another computer's "Update all"
reaches this host through the daemon and the `thermo-update.path` → `thermo-update.service` oneshot,
which installs only a validly signed newer build from the system feed; `remote-updates = no` in
`/etc/thermo/update.conf` turns that off. Keep that file readable (0644, as installed): one the
daemon cannot read or parse refuses remote updates altogether, and `thermo doctor` says why. Details:
[UPDATES.md](UPDATES.md#linux).

Manual upgrade with a newer `.deb`: `sudo apt install ./thermo_<newer>.deb` (keeps accounts, identity,
history and your `update.conf`).

## Remove

```sh
sudo apt remove thermo     # stops and disables the units; keeps /var/lib/thermo, the user, update.conf;
                           # an unfinished update is cancelled, never completed by reinstalling
sudo apt purge thermo      # also removes /var/lib/thermo, /var/lib/thermo-update, /etc/thermo, the user and group
```

A removal is always deliberate (the updater itself never removes the package): if an update was
unfinished, its recovery sees dpkg's "removed" state and cancels instead of reinstalling. The same
holds for an update or recovery that is running at that moment: it ends `cancelled` — also when you
install a package again right away (another build or the same one): the old run never rolls back,
claims or later "recovers" your install.

**Pre-release builds:** Thermo for Linux has not been released yet. Development packages built
before the first public release (up to round 3 of the phase-4 review) used other recovery-unit
layouts; purge them (`sudo apt purge thermo`) before installing the first public package. There is
no migration from them.

After a purge the host has a new identity (TLS fingerprint and host id) when installed again; Macs
must sign in again.

## Build the package

On Debian/Ubuntu with Rust (stable ≥ 1.89), `build-essential`, `dpkg-dev`:

```sh
ports/installer/linux/build-deb.sh                        # clean tree: release package + receipt
ports/installer/linux/build-deb.sh --dev --keys <pub.txt>  # local test package (dirty tree, throwaway keys)
```

The output is `Build/linux/thermo_<version>-<build>_amd64.deb` plus `.receipt.json` (revision, dirty,
version, build, SHA-256, minimum glibc), which `Tools/publish-linux-release.sh` checks. The build is
reproducible in the same environment (`SOURCE_DATE_EPOCH` = commit time, path prefixes remapped).
Build on the oldest supported distribution (Debian 12) to keep the glibc floor low; the build on
Debian 13 needs glibc 2.34 because the newer symbols Rust's std uses are weak.
