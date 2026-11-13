# Updates

Thermo updates itself from a signed feed: `thermo update` on the command line, or
**Zkontrolovat aktualizace… / Aktualizovat na …** in the app menu. Thermo is a private tool for
three home Macs, so there is exactly **one channel (`stable`)** and no prereleases. Versions:
[VERSIONING.md](VERSIONING.md). Commands and exit codes: [CLI.md](CLI.md).

## Threat model

The app is ad-hoc signed (no Developer ID, no notarization), so neither Gatekeeper nor a code-signing
identity can authenticate an update. Trust comes from an **Ed25519 release key** instead.

| Actor | Can | Cannot |
| --- | --- | --- |
| Network / feed host (LAN, tailnet, a compromised mini_server or Caddy) | withhold updates; serve garbage (rejected; byte caps stop oversize responses); replay an older signed release (refused: builds must increase, and a feed that goes back below a build it already offered is `stale-feed`) | install anything not signed with a trusted key |
| **Same-user attacker** (malware running as the logged-in user) | everything the user can do: change `/Applications/Thermo.app` (admin users can write there), the LaunchAgent, `defaults` (feed URL), the update state under `~/Library/Caches`, and run `thermo update`. User-level integrity of Thermo cannot be defended against this attacker, and the updater does not try. | get **root** through the update path. Root only ever runs the root-owned `thermo-update-root`, which accepts nothing but a helper pair from a manifest it verifies itself with **root-owned** keys (build ≥ the highest it installed), or a pair from its **root-owned** store of verified pairs (at most the active one and the three newest). No script or binary from the downloaded bundle, the backup copy or any other user-writable path is executed as root, including in the printed manual command. Even if that attacker may run `sudo -n thermo-update-root`, the worst outcomes are reinstalling a validly signed helper pair or switching back to one of those kept verified pairs (all of them were signed or ran verified), and breaking the collector (denial of service). |
| Holder of the release private key | sign a release; installed Macs install it, **including its root helpers** (root on every Mac at its next update) | — hence the key lives in the Keychain, with an encrypted offline backup and a rotation procedure ([Signing key](#signing-key)) |
| Root / the build Mac | anything | out of scope |
| **A paired Mac or account consumer** (holds a token for this Mac's share server; since 0.14) | ask this Mac to run its own update now (`update` request), at most once per 20 s; learn its installed version and what it answered | choose the version, the feed URL or the keys (the request carries only a nonce); install anything the Mac would not install from a click; downgrade it; get past `remoteUpdates` = off |

Notes:

- If the user has **unrestricted passwordless sudo**, a same-user attacker is already root; the root
  installer then adds nothing. Recommended instead: no general `NOPASSWD`, only the narrow rule for the
  root installer that helper-changing updates require ([Root installer](#root-installer)).
- The first installation (`Tools/install-local.sh`, run by the user in a terminal with sudo) is the
  trust anchor. It installs the root installer, its keys and the collector from a locally built app.

## Feed layout and envelope

The feed is a static directory with immutable artefacts and a single small mutable entry point:

```
<feed>/stable.json                                  signed envelope of the current release (mutable, tiny)
<feed>/releases/<build>/Thermo-<version>-<build>.zip   immutable
<feed>/releases/<build>/stable.json                 immutable copy of that release's envelope
```

`stable.json` is one JSON **envelope** that carries the exact manifest bytes and their signatures, so
manifest and signature can never be replaced separately or out of order:

```json
{
  "format": "cz.sgdovin.Thermo.update-envelope",
  "version": 1,
  "manifest": "<base64 of the exact manifest bytes>",
  "signatures": [ { "key": "<public key, base64>", "signature": "<Ed25519 over the manifest bytes, base64>" } ]
}
```

The client verifies the signatures over the decoded bytes. At least one must come from a key it
trusts, and up to 4 signatures are allowed (two-key rotation). Only then does it parse the manifest:

```json
{
  "schema": 2, "product": "cz.sgdovin.Thermo", "channel": "stable",
  "version": "0.7.1", "build": 100, "minimumOS": "15.0",
  "url": "releases/100/Thermo-0.7.1-100.zip", "sha256": "…", "size": 5242880,
  "helpers": { "traceSha256": "…", "agentSha256": "…" },
  "keys": [ "<every update key the packaged app embeds>" ],
  "source": { "revision": "<git SHA>", "dirty": false },
  "notes": "### Added\n- …", "publishedAt": "2026-11-08T12:00:00Z"
}
```

The client rejects:

- a bad signature, an unknown schema or product, a channel other than `stable`, a version that is
  not final semver, or a dirty source;
- a `url` that is not a relative path inside the feed (no `..`) or an absolute `https://` URL;
- an archive over 512 MB, or a higher build with a lower version.

Unknown fields are ignored. Limits: envelope ≤ 128 KiB, manifest ≤ 64 KiB, notes ≤ 16 KiB.

## Hosting (Caddy on mini_server)

Server directory on mini_server: `/Users/sgdovin/local-ai/runtime/thermo-updates/` (the macOS system volume is read-only, so `/srv` is not usable), owned by sgdovin, served read-only by the ingress Caddy (`/Library/Application Support/HomeHubIngress/Caddyfile`, LaunchDaemon `com.sgdovin.home-hub-ingress`, `admin off` ⇒ config changes need `sudo launchctl kickstart -k system/com.sgdovin.home-hub-ingress`):

```caddyfile
mini-server.home.sgdovin.xyz {
	handle_path /thermo/updates/* {
		@outside not remote_ip private_ranges 100.64.0.0/10
		respond @outside 403
		root * /Users/sgdovin/local-ai/runtime/thermo-updates
		@entry path /stable.json
		header @entry Cache-Control "no-cache"
		@releases path /releases/*
		header @releases Cache-Control "public, max-age=31536000, immutable"
		file_server
	}
}
```

Feed URL for the Macs: `https://mini-server.home.sgdovin.xyz/thermo/updates` (into
`Config/UpdateFeedURL.txt` before building, or per Mac: `defaults write cz.sgdovin.Thermo updateFeedURL <url>`).
TLS is nice to have but not relied on; the signature is.

Upload order, from the build Mac (publish-release.sh prints these lines):

```sh
rsync -av --ignore-existing Build/Feed/releases/ mini_server:local-ai/runtime/thermo-updates/releases/  # immutable: never overwrite
rsync -av --delay-updates  Build/Feed/stable.json mini_server:local-ai/runtime/thermo-updates/stable.json  # last; rsync renames atomically
thermo update check        # on any Mac: exit 10 = the new build is visible
```

Keep `Build/Feed` (or rsync it back first). publish-release.sh compares a new release against the
`stable.json` and `releases/*` already in the output directory.

## Client flow

### Coordinator and lock

`thermo update apply` (or the menu item):

1. Probes `~/Library/Caches/cz.sgdovin.Thermo/Updates/update.lock`; if it is held, exit 5.
2. Checks the feed and shows the release notes. Asks for confirmation (`--yes` without a terminal).
3. Starts the **coordinator** (`Thermo update _run`), by default as its own launchd job
   `cz.sgdovin.Thermo.updater.<run id>`, so it survives the bootout of the LaunchAgent it replaces.
   `--no-detach` runs it in the CLI process instead.

The coordinator acquires the lock (non-blocking) and holds it from the check through the final
health check or rollback. A competing invocation gets exit 5. Labels are unique, so nobody ever
boots out another run's job. The CLI waits for `Updates/runs/<run id>.json` unless `--no-wait`.
A finished coordinator unloads its own job. A crashed one is restarted by launchd
(`KeepAlive.SuccessfulExit = false`) and then **only recovers**; it gives up after 4 attempts
(`recovery_failed`, exit 16).

Inside the coordinator:

1. **Recovery** of an interrupted transaction (see below), before anything else. If it cannot be
   completed, the update stops with exit 16.
2. **Check**: fetch `stable.json` (≤ 128 KiB, 30 s), verify, evaluate. The offered build must be the
   one the user confirmed.
3. **Download** `releases/<build>/…zip` into `Updates/staged/<build>/`. The download is streamed;
   an announced or actual size above the signed size cancels it, there is an overall deadline, and
   partial files are deleted. Then size and SHA-256 are verified.
4. **Unpack** with `ditto -x -k` (the archive must contain only `Thermo.app`) and verify the bundle:
   identifier, version/build, `ThermoSourceRevision`, embedded update keys equal to the manifest's
   `keys` (never empty), `codesign --verify --deep --strict`, helper hashes, and the presence of
   `thermo-update-root`.
5. **Root authorisation, by rule only.** A transaction that changes helpers needs root for the
   install *and* for a possible rollback. The supported configuration is a sudoers rule that allows
   exactly `/Library/PrivilegedHelperTools/cz.sgdovin.Thermo/thermo-update-root` without a password
   ([Root installer](#root-installer); `Tools/install-local.sh` installs it). Every privileged call
   runs `sudo -k -n …/thermo-update-root …`; `-k` makes sudo ignore cached credentials, so a call
   succeeds only through that rule.
   - The coordinator runs `sudo -k -n … preflight` itself **before any change**. A cached ticket
     cannot make it pass, so authorisation cannot expire between the install and a rollback (a ticket
     would expire after about 5 minutes, and a failing start with `--timeout 600` takes longer).
   - The check also runs when the new helpers are already active but the installed app needs the
     old ones: matching hashes are not enough.
   - Without the rule the update exits **11** and nothing changes. The CLI runs the same check
     before it starts the coordinator. The fix is to rerun `Tools/install-local.sh` and accept the
     rule (`THERMO_INSTALL_SUDOERS=1`), or `Tools/install-local.sh` if the root installer is missing.
   - There is deliberately no "install the helpers first" command: it would leave a half state that
     an unprivileged rerun could not roll back.
6. **Transaction** (below), then the result. Terminal policy is applied by `Updater.finalize`
   (`UpdatePolicy.apply`): after normal completion, after recovery, and again at every coordinator
   start, so a crash cannot lose it. A build that failed its health check is quarantined as soon as
   that is known (also while the rollback is still pending); a finished manual rollback quarantines
   the build rolled back from; a finished install clears the build's quarantine and raises the
   stale-feed floor.

### Transaction and journal

App and helpers are **one recoverable transaction**. Every participant is on the same file system,
which is checked before the first change:

- `dest`: `/Applications/Thermo.app`;
- `candidate`: the verified new bundle in `Updates/txn/<id>/Thermo.app`;
- `previous`: `~/Library/Caches/ThermoBuildTests/Thermo-previous.app`;
- `Updates/failed/`: failed builds kept for diagnosis (the last two).

`Updates/state.json` is the journal. It is written atomically before or after each step: temporary
file, fsync, rename, fsync of the directory. Every forward phase must be on disk before the next
step runs; a failed write (disk full) aborts into an undo. In particular, the previous copy is never
rotated and nothing is cleaned up without a durable `committing` record. If the terminal record
cannot be written, the transaction stays pending (its files are kept) and the next run finishes it
from the journal on disk.

| Phase | Step |
| --- | --- |
| `prepared` | journal written (from/to builds, paths, helper pairs before/after) |
| `agent_stopped` | `launchctl bootout gui/<uid>/cz.sgdovin.Thermo`; other Thermo GUI processes stopped (CLI processes are left alone) |
| `helpers_applying` → `helpers_applied` | root installer: `install-helpers` (keeps the old pair root-owned) |
| `swapping` → `swapped` | `renamex_np(candidate, dest, RENAME_SWAP)`: **atomic exchange**, so `dest` always holds a complete app. If the volume cannot swap, a journaled 3-rename fallback that recovery can repair is used. |
| `started` | LaunchAgent bootstrapped and kickstarted, then the health check |
| `committing` → `done` (`installed`) | the replaced app (now in `candidate`) becomes `Thermo-previous.app` (old previous copy is discarded) |
| `undoing` … → `done` | on failure: swap back, `restore-helpers` to the old pair, move the failed copy aside, start the agent, health-check the old build |

Results:

| Result | Meaning | Exit |
| --- | --- | --- |
| `installed`, `restored` | done | 0 |
| `rolled_back` | health check failed, old build restored and healthy | 13 |
| `aborted` | a step failed or was interrupted before commit; old build restored | 1 |
| `rollback_incomplete` | the app is back, but the old helpers or the old (restored) build could not be verified; always **pending**, so status and startup recovery retry it until it succeeds | 16 |

`rollback_incomplete` stays **pending** with the exact manual command in the message.

Recovery runs at the start of every `apply`/`rollback`, on `thermo update status`, and when the app
starts with a pending journal and a free lock. It inspects the bundles (Info.plist builds) instead
of trusting the last journaled phase:

- an interrupted 3-rename exchange is repaired first;
- a transaction that had reached `committing` is finished, and so is one whose bundles show a
  finished commit rotation even if the journal lags behind;
- anything earlier is undone.

Every step is idempotent: the swap-back happens only if `dest` holds the new build, and
`restore-helpers` is a no-op when the pair is already active. Recovery can be retried after a crash
at any point, including during recovery itself. The unit tests crash after every step (both
exchange kinds, plus crashes during recovery) and inject failures at every step (disk full, failed
renames, a journal that becomes unwritable at any phase, failed helper restore). They judge by the
journal on disk and check that an app is always at `dest` after recovery and that the installed
build and the helpers match.

### Health check

Every subprocess has a hard deadline and runs in its own process group, which is killed (TERM, then
KILL) on timeout; a timeout counts as a failure and leads to rollback. Output is read from a pipe
while the process runs: at most 1 MiB is kept and the rest is discarded. Checks:

- Info.plist build;
- `codesign --verify` (120 s);
- `Thermo version --json` reports the build (≤ 30 s);
- both root collectors (`launchctl print system/cz.sgdovin.Thermo.{trace,power}.<uid>`) are running,
  whether or not this transaction changed the helpers;
- `launchctl print` shows the agent running from the new bundle within `--timeout` seconds
  (default 60);
- the same pid is still alive 5 s later.

### Collector health before a transaction

Matching helper hashes say nothing about whether the collectors run. Before an update or rollback
changes anything, the coordinator therefore checks both collector LaunchDaemons:

- If they are stopped and the sudoers rule allows it, it restarts them with
  `thermo-update-root restore-helpers <active pair>`, which reinstalls the active pair from the
  root-owned directory.
- Otherwise the Mac is **degraded**: the update refuses with exit **17** and changes nothing.

`thermo update status` shows `Collectors: DEGRADED …` and exits 17; `thermo doctor` shows it too.

### Quarantine, stale feed, rollback

- A build that failed its health check, or that was rolled back manually, is **quarantined**
  (`Updates/policy.json`) and not offered again until a newer build is published.
  `--allow-quarantined` retries it on purpose.
- `highestSeenBuild` in the same file is the client-side security floor: a verified envelope offering
  a lower build is refused as `stale-feed` (exit 12).
- `thermo update rollback` swaps `/Applications/Thermo.app` with `Thermo-previous.app` as the same
  kind of transaction (helpers via `restore-helpers`). It targets a specific build:
  - the confirmed `from`/`to` builds are checked again under the lock;
  - when the previous copy is **newer** than the installed build (i.e. after an earlier rollback),
    it refuses unless `--to <build>` names it;
  - `--to` equal to the installed build is a no-op.

  A retried rollback can therefore never silently roll forward.

Logs: `~/Library/Logs/Thermo/update.log` (simulation: `<prefix>/.thermo-updates/update.log`).

## Root installer

`/Library/PrivilegedHelperTools/cz.sgdovin.Thermo/` (root:wheel 0755) contains:

| File | Mode | Installed by |
| --- | --- | --- |
| `thermo-trace`, `thermo-agent` | 0755 | install-collector.sh (the collector) |
| `thermo-update-root` | 0755 | install-local.sh → `update _install-local` → install-bootstrap.sh (the one root step) |
| `update-keys.txt` | 0644 | same; the app's embedded `ThermoUpdatePublicKeys` at install time |
| `install-collector.sh` | 0755 | same; a root-owned copy |
| `update/` | 0700 | thermo-update-root: `journal.json`, `pairs/` (store of verified pairs), `floor`, `lock`, staging |

`thermo-update-root` refuses to run unless every path component is root-owned and not group/other
writable. Its commands:

- `install-helpers --envelope F --trace F --agent F --trace-sha H --agent-sha H --uid N`:
  1. verifies the envelope with `update-keys.txt`;
  2. requires the hashes to equal the signed manifest's;
  3. refuses a build below `floor`;
  4. copies both candidates into root-owned staging without following symlinks (regular files only,
     ≤ 32 MiB) and checks their SHA-256;
  5. raises `floor` to the accepted build **durably, before anything is replaced** (file fsync,
     rename, directory fsync), so no interruption can lose it;
  6. runs one journaled operation (below) with the root-owned `install-collector.sh`, which replaces
     the daemons and verifies that both run (and restores the old pair itself on failure).

  If the pair is already active it is a no-op **only if both collectors are actually running**.
  Otherwise, e.g. after `install-collector.sh` was killed between booting the collectors out and
  replacing the binaries, it reinstalls the active pair from the root-owned directory as a journaled
  operation, which restarts them.
- `restore-helpers --trace-sha H --agent-sha H --uid N`: a no-op if the pair is active and both
  collectors run. If the pair is active but the collectors are down, it reinstalls it, as above.
  Otherwise it installs that pair from the root-owned store of verified pairs (same journaled
  operation), or exits 5.
- `bootstrap-helpers --trace F --agent F --trace-sha H --agent-sha H --uid N --build B --collector F`:
  the local install's helper step for a trusted local bundle, with no signed manifest. It raises the
  floor durably to `B` under the root lock before anything is replaced (never lowering it) and runs
  the same journaled operation, so the previous pair stays in the store. It is accepted **only from
  a root-owned staged copy** of the binary, run by the root bootstrap script: if the executing binary
  (kernel path via `proc_pidpath`) is the one the sudoers rule allows
  (`/Library/PrivilegedHelperTools/cz.sgdovin.Thermo/thermo-update-root`), it refuses, and so does
  `--collector`. The rule therefore never grants an unsigned helper install.
- `preflight` and `status`.

Exit codes: 0 ok, 2 usage, 3 refused, 4 collector install/verification failed, 5 pair not
available, 6 busy.

**Journaled helper operations.** `update/journal.json` (written durably) holds the verified pair ids
(newest first) and at most one pending operation. Each operation:

1. records itself as pending (op, `from` = active pair, whether the collector runs with it, `want`);
2. if `from` is verified, copies it into `update/pairs/<trace>-<agent>/` (a `.tmp` directory,
   fsync'd, then renamed);
3. installs;
4. commits: `want` (stored as well) and `from` become the newest verified pairs;
5. prunes, keeping the active pair and the three newest verified pairs.

A root installer killed at any of these points leaves the previously verified pair in the store and
its id in the verified list or the pending record. The next operation folds a crashed pending
record back into the verified list. After a crash, the active pair counts as verified only if it is
a known pair, so a half-installed mixed pair never does. A failure deletes nothing. The old single
`update/previous/` directory is migrated into the store. The simulation tests kill the root
installer at every point (pending record, snapshot copy, snapshot rename, after the collectors were
booted out and before any binary changed, between the two helper files, after the install, after
the commit, during pruning), during both install and restore. The simulated collectors keep a
persistent running/stopped state (`<sim root>/daemons`), so a crash after the bootout really leaves
them stopped.

**Changing the root installer or its keys always takes a manual `Tools/install-local.sh` run** (with
sudo) on each Mac. Updates never modify them.

**Sudoers rule (required for helper-changing updates).** `Tools/install-local.sh` asks about it
before changing anything (`THERMO_INSTALL_SUDOERS=1` installs it without asking, `0` leaves sudoers
alone). The one root step (install-bootstrap.sh) writes `/etc/sudoers.d/thermo-update`:

```
# Thermo updates (Docs/UPDATES.md): only the root-owned update installer, without a password.
sgdovin ALL=(root) NOPASSWD: /Library/PrivilegedHelperTools/cz.sgdovin.Thermo/thermo-update-root
```

It is written for the invoking user only (checked against `SUDO_UID`), to a dotted temporary name
(which sudo ignores), root:wheel 0440, validated with `visudo -c -f`, renamed into place, and
validated again with `visudo -c` (removed if that fails).
`Tools/install-bootstrap.sh --print-sudoers <user>` prints the rule without root. `thermo doctor`
shows whether `sudo -k -n …/thermo-update-root preflight` works. Without the rule, updates that keep
the helpers still work; updates that change them exit 11 and change nothing.

## Local install

`Tools/install-local.sh [<Thermo.app>]` is the trust anchor: the user runs it with sudo available.
It is a thin wrapper:

1. **Every question first** (sudoers rule, `thermo` on PATH). Then the prerequisites are checked:
   the app's signature, the bundle, the sudoers rule (`visudo -c -f`), and that `sudo -n true` works
   (otherwise exit 11). Nothing changes before this point.
2. It runs the bundle's own `Thermo update _install-local --app <bundle>` in the terminal. This is
   **one journaled transaction on the same engine as updates** (`UpdateTransaction`, journal
   `Updates/state.json`, under the update lock):
   - **Candidate**: a staged copy of the bundle in `Updates/txn/<id>/`.
   - **Helper step** (always run, forced): the ONE root invocation,
     `sudo -n /bin/zsh -f -c "<install-bootstrap.sh>"`. It installs the helpers through the staged
     `thermo-update-root bootstrap-helpers` (journaled store; the floor rises to the bundle's build
     first), then the root installer, keys and collector script, then the optional sudoers rule
     (validated before and in place).
     - Before the first root file changes, the complete previous root state goes into one
       root-owned backup directory, `update/rootfiles.prev`, tagged with the transaction id. It holds
       `thermo-update-root`, `update-keys.txt`, `install-collector.sh`, the sudoers rule, and "absent"
       markers for missing ones. It is written in a temporary directory, synced, and renamed into
       place.
     - The files are then replaced one by one (copy and rename each).
     - If the bootstrap fails cooperatively, it restores the previous helpers (always, also after a
       failed `bootstrap-helpers`) and that root state itself. That is only the second line of
       defence.
     - Before running the root step, the user side durably writes a `root-step-attempt` marker in
       the transaction directory; `root-step-skipped` records that sudo refused it before anything
       ran.
   - **App**: exchanged with `RENAME_SWAP`; a first install moves in with `RENAME_EXCL`. So
     `/Applications/Thermo.app` is never missing, except during the journaled two-rename fallback
     on volumes without swap support, which recovery repairs. Old and new bundles are identified
     by **inode**, so reinstalling the same build number is recoverable too.
   - **Undo** (any failed step, failed health check, crash or kill, also of the bootstrap shell
     in the middle of the root-file replacement): swap the app back and restore the **whole**
     previous root state, so root files, keys and helpers always match the app that ends up
     installed.
     - Once the root step may have run, the only accepted undo is `install-bootstrap.sh --restore
       --txn <id>`, run with the terminal's sudo. It puts back the complete backed-up set (root
       installer, trust keys, collector script, sudoers rule) and then the previous helper pair
       (from the store, through a staged root-owned copy of the bundle's `thermo-update-root`, so it
       works where no root installer exists yet). It is idempotent.
     - The undo counts as done only when helpers, collectors **and root files** match the state
       recorded before the transaction (`rootFilesBefore` in the journal).
     - Without the terminal's sudo (e.g. recovery at app start) the helpers can be restored by rule,
       but not the root files. The transaction then stays pending (exit 16) until `install-local`
       runs again and recovers first.
     - A first install that fails leaves no app, and its root installer and keys are removed again.
   - **Health**: the new build, the collectors running, the agent running (unless
     `THERMO_INSTALL_DEFER_START=1`).
   - **Final-state check** before reporting `installed` or a restore: the app at the destination
     (inode and version), the helper pair, the collectors and, for local installs, the root files.
     After an install, the root installer, collector script and trusted keys must be the installed
     app's. After an undo, they must be exactly the previous ones. A mismatch is reported as
     `rollback_incomplete` (exit 16).
   - **Recovery** of an interrupted local install runs on the next `install-local`, on
     `thermo update status` and at app start (with the sudoers rule), exactly like an update.
     Local installs do not touch the update policy (quarantine, stale-feed floor).
3. On success, the optional `thermo` link on PATH.

`THERMO_INSTALL_SIMULATE=<dir>` (marked with `.thermo-simulation-root`) runs the same transaction
without sudo, launchd, LaunchServices or process kills. It uses the update simulation layout:
`<dir>/Thermo.app`, `<dir>/root`, `<dir>/sudoers.d`, `<dir>/.thermo-updates`. Test options go in
`THERMO_INSTALL_TEST_ARGS`:
- `--test-bootstrap-fail validate|after-helpers|kill-after-helpers|root-files|kill-after-root-file-1|-2|-3|sudoers|kill-after-sudoers`
- `--test-root-crash <point>`
- `--test-inject crash-after:<step>|fail:<step>`
- `--test-no-sudo`, `--test-fail-health`, `--test-no-atomic-swap`

The simulation tests inject each of these:
- every bootstrap failure, including a SIGKILL of the bootstrap shell;
- a root-installer crash at every helper boundary (the reviewer's `install-trace` and `installed`);
- no sudo, and a failed health check;
- failed renames, atomic and two-step (the gap between the two renames);
- a coordinator kill after every transaction step;
- every step of a first install;
- a SIGKILL after each root-file rename and after the sudoers write. These use an app whose trust
  keys (K2), `thermo-update-root` and collector script really differ and whose helpers are the
  same. A failed health check and coordinator kills after a completed root step are covered too.
  After recovery the root installer, keys, collector script and sudoers rule are the previous ones,
  a K2-signed helper update is refused, and a K1-signed one (the installed app's key) verifies.
  After a successful install the reverse holds.

After recovery (by `thermo update status` or by the next install) they check that the app,
helpers and collectors are the previous ones, or the new ones only if the commit had already
passed its health check. Whenever the old build ends up installed, the root files and sudoers must
be the previous ones; the floor must never drop, and a retry must work.
`THERMO_HELPER_PREINSTALLED=1` (`--no-root-step`) skips the root step (bootstrap-remote.sh installs
the collector itself).

## GUI

`UpdateMonitor` checks 2 minutes after launch and every 4 hours, but only when a feed and a key are
configured. At launch it also starts a recovery coordinator if a transaction is pending and nobody
holds the lock.

**Update icon** (since 0.7.1), in the top-right corner of the main window. It is an SF Symbol that
shows the state, with details in the tooltip:

| State | Icon | Tooltip |
| --- | --- | --- |
| idle | `arrow.triangle.2.circlepath`, grey | "Zkontrolovat aktualizace" |
| checking | same, rotating | "Kontroluji aktualizace…" |
| update available | `arrow.down.circle.fill`, accent colour + red badge | "Aktualizovat na 0.7.2 (build 101)" |
| updating | `arrow.triangle.2.circlepath`, accent, rotating | "Aktualizuji na …" |
| error | `exclamationmark.arrow.triangle.2.circlepath`, red | "Chyba aktualizace: <reason>" |

**Clicking it** (or choosing the app menu item **Zkontrolovat aktualizace…** /
**Aktualizovat na 0.7.2 (build 101)…**, or **Aktualizovat Macy…** in Settings → Hosts) opens the
**update center** (since 0.16, `Sources/ThermoApp/UpdateCenter.swift`; logic in
`ThermoCore/UpdatePlan.swift`). It is a popover at the icon (the main window is opened first if it is
closed). It checks this Mac's feed right away and lists one line per Mac:

| line | when | ticked by default |
| --- | --- | --- |
| this Mac, "update to X" | the feed offers a newer build it will install | yes |
| this Mac, "up to date" / refusal reason / "check failed" / "not set up" | otherwise (quarantined builds and stale feeds are never shown as up to date) | not selectable |
| another Mac, "available: X" | connected, Thermo ≥ 0.14, and its build (from the connection's `ready` reply) is older than the feed build | yes |
| another Mac, "up to date" | same or newer build | not selectable |
| Thermo for Windows / Linux, or any host while this Mac's check failed | it has its own feed, so its build cannot be compared | selectable, not ticked |
| "older than 0.14" | it would drop the connection on the request | not selectable |
| "offline" | no snapshot for 80 s | not selectable |

The platform comes from `HostInfo.os` of the host's snapshots (`HostPlatform.classify`): a Mac sends
`ProcessInfo.operatingSystemVersionString` ("Version 27.2 (Build …)"). The button reads **Aktualizovat**
for one ticked line, **Aktualizovat vše (n)** when every line that needs an update is ticked (optional
extras such as a Windows host do not change that), and **Aktualizovat vybrané (n)** otherwise. While the
center is open its lines are rebuilt every second, so a host that connects or reports a new build appears
without reopening it.

**Update** runs a round: every ticked host first gets the share request `update` (see *Unattended
installs* below; 45 s timeout, each line shows "asking…" and then the reply), and only when all have
answered, this Mac installs (`UpdateMonitor.installNow`, logged as `gui: install of <version> (update
center)`) through the same coordinator as `thermo update`. Thermo restarts, and a failed start rolls back
automatically. A host that answered `started` turns into "updated to X" once it reconnects with a newer
build; that line is kept for 10 minutes if the center is reopened meanwhile. Closing the popover does not
stop a round. Just before the coordinator starts, the GUI
  stores `reopenMainAfterUpdate` (a timestamp), `reopenMainRunID` (the run id) and `reopenMainBuild`
  (the expected build) in its defaults. An app launched while the mark is under 30 minutes old,
  although started as a `--background` LaunchAgent, reopens the main window and works out the outcome
  on its own queue (up to 10 min, never blocking feed checks): the marked run's result file when it
  wrote one; otherwise, once no transaction is pending and no update holds the lock (an interrupted
  coordinator finished by a recovery run), whether the expected build is the one running. Only then
  it clears the mark and says "Thermo aktualizováno na …" or "Aktualizace se nedokončila (…); Thermo
  běží ve verzi …". A candidate killed by a rollback leaves the mark for the restored app, which
  reopens the window and reports the failure. Without an outcome the mark stays until it expires. A failed start clears the mark. `thermo update` never asks and
  never reopens the window.

Until 0.15 a click asked "Je k dispozici nová verze … Ano / Zrušit" for this Mac alone and **Update All
Macs** was a separate menu item with a summary alert; both are replaced by the center.

`Thermo --render-update-center <dir>` (test hook) draws the center offscreen for fixed situations into
`<dir>/update-center-*.png` and exits; it runs before the instance lock and touches nothing.

Errors (check failed, update not installed) set the error state and show the same kind of brief
message. Every state change is logged to `~/Library/Logs/Thermo/update.log` as
`gui: update control <state>`.

### Unattended installs (since 0.14)

Two ways start the same install without the confirmation dialog (`UpdateMonitor.installUnattended`,
logged as `gui: unattended install of <version> (<why>)`). Both use this Mac's own feed, keys,
downgrade and quarantine rules; a build that failed its health check is quarantined and is not offered
again, so neither can loop. The main window is reopened after the restart only if it was open.

- **Automatic install**: Settings → General → "Install new versions automatically" (`autoUpdate`,
  off by default). The scheduled check (2 minutes after launch, then every 4 hours) installs what it
  finds. A check started by a click still asks.
- **Update All Macs**, since 0.16 the update center above (update icon, app menu, Settings → Hosts).
  The Mac where it is used sends the request `update` to every ticked host over the existing share
  connection, shows on each line what it answered, and then updates itself last, because its own
  restart would end the round. The asked Mac answers with `UpdateReply.state` (a bare `busy` message
  from the 20 s throttle is shown as `busy`):

  | state | meaning |
  | --- | --- |
  | `started` | a newer build is offered and the install has started (`offered` names it) |
  | `upToDate` | nothing newer |
  | `busy` | a check or install is running, or another request came less than 20 s ago |
  | `refused` | the feed offers something this Mac will not install (`message`: quarantined, stale feed, …) |
  | `disabled` | "Let my other computers start an update here" is off (`remoteUpdates`, on by default) |
  | `unconfigured` | no feed or no trusted key |
  | `failed` | the check failed (`message`) |

  Every reply also carries `installedVersion` and `installedBuild`. The request is answered for any
  authenticated session (a paired Mac or an account consumer such as Home Hub). A Thermo older than
  0.14 (build 113) does not know the request and drops the connection, so a Mac whose `ready` reply
  reports an older build is not asked and is listed as "update it once on that Mac". The first 0.14
  therefore has to be installed on each Mac the old way.

  `Thermo --ask-update <hostID> [--force]` sends the request to one saved host and prints the reply as
  JSON. It is a test hook, and it really starts that Mac's update when one is offered.

## Building a release

`Tools/build-app.sh` (with `THERMO_BUILD=<committed build>` for a release) produces
`Build/Thermo.app` and `Build/Thermo.app.receipt.json`:

- **Reproducible helpers.**
  - `ExpectedHelper.h` (the trace hash pinned into `thermo-agent`) is generated into
    `Build/Derived/`, never into the tracked tree. Without it the agent refuses to run the collector.
  - Helpers are built with `-ffile-prefix-map=<checkout>=/thermo` and `-Xlinker -S` (no debug map /
    object paths), and `ZERO_AR_DATE=1`.
  - Same commit plus the same toolchain (`Config/Toolchain.txt`) gives byte-identical helpers in
    any checkout; this was verified with two clones at different paths.
  - A release is built once, and those exact bytes go to all Macs.
- **Provenance.** Info.plist gets `ThermoSourceRevision` (git SHA) and `ThermoSourceDirty`. The
  receipt binds revision, dirty flag, version/build, the app's CDHash (which covers Info.plist,
  executable and, through sealed resources, every nested binary), the helper and update-installer
  hashes, the embedded keys and the toolchain. `Tools/build-receipt.py --check` re-verifies an app
  against its receipt.

## Publishing (build Mac)

```sh
# bump Config/Version.txt + Config/BuildNumber.txt, add the CHANGELOG entry, commit
Tools/publish-release.sh                          # builds, signs with the Keychain key → Build/Feed
Tools/publish-release.sh --app Build/Thermo.app   # package an existing build (receipt must match HEAD)
```

publish-release.sh refuses:

- a dirty tree or a prerelease;
- a version or build not strictly greater than every `v*` tag, the feed's `stable.json` and every
  `releases/<build>` (artefacts are immutable);
- a missing CHANGELOG entry;
- a receipt that does not match HEAD, is dirty, used another toolchain or no longer matches the
  app; an Info.plist revision other than HEAD;
- an app that embeds **no** key, a key set different from `Config/UpdatePublicKeys.txt`, or none of
  the signing keys;
- (if a release exists) a release signed by no key that the previous release trusts;
- without `--dry-run`, any signing key that is not in `Config/UpdatePublicKeys.txt`.

It writes the release into a private staging directory and validates it with the **client's own
code**: the published app runs `Thermo update _validate-feed` over the staged envelope and archive,
with the new app's keys and with the previous release's keys. That is the same envelope, manifest
(schema, product, channel, final semver, URL, hashes, keys, size limits) and archive validation
installed Macs perform. Nothing is published if it fails, and a non-https `--base-url` is refused up
front. Then it publishes `releases/<build>/`, and replaces `stable.json`
last (atomic rename). It then creates the local tag `vX.Y.Z` (not with `--dry-run`). It never
uploads or pushes.

## Signing key

**Setup (once, build Mac):**

```sh
swift Tools/release-key.swift keygen --keychain        # login Keychain, account ed25519; prints the public key
echo '<public key>' >> Config/UpdatePublicKeys.txt     # commit; builds embed it
```

**Owner decision (2026-11-08): the signing key is NOT backed up.** The key exists only in the login
Keychain of the build Mac (studio, account `ed25519`, public key
`K4xcCRQdJx7m3HaO8tKTDYRrFQEGio5Tfi6CdUvjTjo=`). If it is lost, the owner accepts the recovery
cost: generate a new key and reinstall a build that embeds it with `Tools/install-local.sh` on each
Mac (see "Loss without a backup" below). This is deliberate, not an open TODO. The backup procedure
below remains available should the decision change.

**Encrypted offline backup (optional; see the owner decision above):**

```sh
swift Tools/release-key.swift export --keychain \
  | /usr/bin/openssl enc -aes-256-cbc -pbkdf2 -iter 600000 -salt -out thermo-release-key-$(date +%Y%m%d).enc
```

`export` refuses to write to a terminal, so the key goes only through the pipe. Copy the `.enc`
file to two offline media (e.g. a USB stick in a drawer and a second one off-site). Keep the
passphrase separately in the password manager. Never commit or sync the file unencrypted.

**Tested recovery (immediately after making the backup, then yearly).** This only decrypts and
derives the public key, and writes nothing:

```sh
/usr/bin/openssl enc -d -aes-256-cbc -pbkdf2 -iter 600000 -in thermo-release-key-YYYYMMDD.enc \
  | swift Tools/release-key.swift pubkey --stdin       # must print the key in Config/UpdatePublicKeys.txt
```

**Restore on a new or reinstalled build Mac:**

```sh
/usr/bin/openssl enc -d -aes-256-cbc -pbkdf2 -iter 600000 -in thermo-release-key-YYYYMMDD.enc \
  | swift Tools/release-key.swift import               # prints the public key; compare with Config/UpdatePublicKeys.txt
```

**Rotation with two-key overlap (old K1 → new K2):**

1. `swift Tools/release-key.swift keygen --keychain --account ed25519-next` → K2. Back it up and
   test the backup as above.
2. Add K2 to `Config/UpdatePublicKeys.txt` (now K1 + K2), commit, and publish release N signed by
   **both** keys: `Tools/publish-release.sh --keychain --keychain:ed25519-next`. Macs that trust K1
   accept it; release N embeds K1 + K2.
3. Once every Mac runs ≥ N, run `Tools/install-local.sh` with build N on each Mac. That replaces the
   root-owned `update-keys.txt`; until then, keep signing with both keys so the root installer
   (which still trusts only K1) accepts helper changes.
4. Remove K1 from `Config/UpdatePublicKeys.txt` and publish N+1 signed by K2 only
   (`--keychain:ed25519-next`). publish-release.sh checks that K2 is trusted by release N.
5. Make K2 the default account:
   `swift Tools/release-key.swift export --account ed25519-next | swift Tools/release-key.swift import --account ed25519 --force`.
   Then delete the `ed25519-next` item and, after a grace period, the K1 backups.

**Compromise of K1:** do the rotation immediately, but do not dual-sign longer than needed. The
fastest way to stop trusting K1 is a K2-only build installed with `Tools/install-local.sh` on all
three Macs (this also replaces the root keys). Until then, whoever controls the feed and holds K1
can push releases.

**Loss without a backup (the accepted path, see the owner decision above):** installed Macs can no
longer be updated from the feed. Generate a new key (`keygen --keychain`), put its public key in
`Config/UpdatePublicKeys.txt`, build, and install that build with `Tools/install-local.sh` on each
Mac; this also replaces the root installer's trusted keys.

## Home Hub

Since 0.7.0 the pull API's `ready` reply contains optional `appVersion` (semver) and `appBuild`.
Home Hub can compare them with the feed's `stable.json` to show "update available" per Mac. Older
Thermo builds omit the fields.

## Testing without touching the installation

`--simulate --prefix <dir>` works only on a dedicated directory:

- `<dir>` must contain the marker file `.thermo-simulation-root`;
- it must not be or lie inside `/Applications`, `/System`, `/Library`, `/usr`, `~/Library`,
  `~/Applications` (compared by inode, so symlinks and firmlinks are caught), nor be `/` or `~`;
- `<dir>/Thermo.app` must not be a symlink to the installed app.

The simulated layout:

- the app is `<dir>/Thermo.app`;
- state, journal, staging and log are in `<dir>/.thermo-updates`;
- the previous copy is in `<dir>/.thermo-backup`;
- `<dir>/root` stands in for the root directory: the coordinator runs `thermo-update-root
  --sim-root <dir>/root` without sudo (refused as root).

launchd, LaunchServices, WidgetKit and process kills are skipped. `--trust-key <base64|file>` adds a
test key. Hidden hooks (simulation only): `--test-fail-health`, `--test-health-hang`,
`--test-health-delay <s>`, `--test-no-sudo` (no sudoers rule: every privileged call fails),
`--test-sudo-ticket-only` (no rule, only a cached ticket that expires after the helper install),
`--test-sudo-honour-ticket` (emulates the old `sudo -n` behaviour to show why a ticket is not enough),
`--test-root-fail-install`, `--test-root-fail-restore`, `--test-root-fail-verify`, `--test-root-crash <point>`,
`--test-no-atomic-swap`, `--test-inject crash-after:<step>|fail:<step>|fail:journal-write@<phase>`.

```sh
swift test -c release                     # unit tests incl. the transaction fault-injection matrix
THERMO_BUILD=$(cat Config/BuildNumber.txt) Tools/build-app.sh
python3 -I Tools/test-update-sim.py       # publish → check → apply → rollback, crashes, busy, CLI, prefix safety
```

Manual example:

```sh
T=$(mktemp -d); swift Tools/release-key.swift keygen --out $T/test.key > $T/test.pub
mkdir $T/p && touch $T/p/.thermo-simulation-root && ditto <older Thermo.app> $T/p/Thermo.app
thermo update check --simulate --prefix $T/p --feed file://<feed dir> --trust-key $T/test.pub      # exit 10
thermo update apply --yes --simulate --prefix $T/p --feed file://<feed dir> --trust-key $T/test.pub
thermo update rollback --yes --simulate --prefix $T/p
```

## Windows

Thermo for Windows (`ports/`, Docs/PORTS.md) updates from the same kind of signed feed with the same
rules: one `stable` channel, Ed25519 release keys, builds strictly increasing, stale-feed floor,
byte caps, quarantine, health check and automatic rollback. What changes is who installs: there is
no sudo and no root installer; the **`ThermoCollector` service (LocalSystem) is the root installer**.
Code: `ports/crates/thermo-service/src/update/` (service, runner, transaction, store), the user side
in `update::client` (shared by `thermo update` and the app), the manifest in
`ports/crates/thermo-wire/src/updates_windows.rs`.

### Threat model (Windows)

| Actor | Can | Cannot |
| --- | --- | --- |
| Network / feed host | withhold updates; serve garbage (rejected; caps cut off oversize responses); replay an older signed release (refused: builds must increase; a feed going below a build it already offered is `stale-feed`) | make the service install anything not signed with a key in `%ProgramFiles%\Thermo\keys\UpdatePublicKeys.txt` |
| **Same-user attacker** (malware as the logged-in user, member of `Thermo Users`) | everything the user can do: change the feed URL, the user cache `%LOCALAPPDATA%\Thermo\Updates`, the app's settings; send any update request over the pipe; stream any bytes as a package | get **SYSTEM** through the update path. The service never opens a path the user names: the package arrives as bytes over the pipe and is written into the SYSTEM-only store while it is hashed, with the signed size as the cap; it is verified there (signature with the admin-only keys, product, platform, size, SHA-256, build > installed) and installed from there. Nothing user-writable is executed as SYSTEM: the runner is a copy of the service's own admin-only image, `msiexec` is `%SystemRoot%\System32\msiexec.exe`. The worst outcomes: installing a validly signed newer build, a rollback to a verified package the service kept, or denial of service (busy lock, quitting the app) |
| A user **not** in `Thermo Users` | nothing: the pipe's DACL refuses them (`thermo update` exits 11) | — |
| An administrator | anything (can replace `%ProgramFiles%\Thermo`, the keys, the service) | out of scope |
| Holder of the release private key | sign a release; every PC installs it **as SYSTEM** (MSI custom actions) | hence the key stays in the build Mac's Keychain ([Signing key](#signing-key)); the same key signs Mac and Windows releases |
| A paired host or account consumer | ask this PC to run its own update (`update` request, ≤ 1 per 20 s); learn its version | choose the version, feed or keys; get past `remoteUpdates` = off |

Cross-platform confusion is structural: the Windows manifest has its own `product`
(`cz.sgdovin.Thermo.windows`) and a required `platform` (`windows-x64`) and no `helpers`, so a Mac
(which decodes `helpers` as required and checks the product) refuses it, and the Windows client
refuses a Mac manifest.

### Feed and manifest (Windows)

Default feed: `Config/UpdateFeedURL.txt` + `/windows/` (today
`https://mini-server.home.sgdovin.xyz/thermo/updates/windows/`); per user it can be overridden in
Settings → Updates (`updateFeedURL` in `%APPDATA%\cz.sgdovin.Thermo\settings.json`) or with `--feed`.

```
<feed>/windows/stable.json                                              mutable entry point (signed envelope)
<feed>/windows/releases/<build>/Thermo-<version>-<build>-windows-x64.msi   immutable
<feed>/windows/releases/<build>/stable.json                             immutable copy of that release's envelope
```

```json
{ "schema": 2, "product": "cz.sgdovin.Thermo.windows", "platform": "windows-x64", "channel": "stable",
  "version": "0.16.0", "build": 117, "minimumOS": "10.0.19041",
  "url": "releases/117/Thermo-0.16.0-117-windows-x64.msi", "sha256": "…", "size": 12345678,
  "keys": ["<Config/UpdatePublicKeys.txt>"], "source": {"revision": "<git SHA>", "dirty": false},
  "notes": "…", "publishedAt": "…" }
```

Same envelope (`cz.sgdovin.Thermo.update-envelope` v1, 1–4 signatures, ≤ 128 KiB, manifest ≤ 64 KiB,
notes ≤ 16 KiB). The client also rejects a URL that is not a feed-relative `.msi` path or an
https URL, a package over 256 MiB, and a version/build that does not fit an MSI ProductVersion
(`major.minor.build`, phase 3a: major and minor ≤ 255, build ≤ 65535). URLs are relative to the feed
root, also inside the immutable copies.

### Flow (Windows)

`thermo update` / the app's update control (user side, `%LOCALAPPDATA%\Thermo\Updates`):

1. `status` over the pipe; an interrupted transaction is **recovered first**; a running one = exit 5.
2. Fetch `stable.json` (≤ 128 KiB, 30 s) and send it to the service (`check`): the service verifies it
   with its keys, evaluates it against the installed build and its policy (and raises the stale-feed
   floor), and answers.
3. **Rollback package.** If the store has no verified package of the *installed* build (the first
   update after a manual MSI install), the client fetches `releases/<installed>/stable.json` and its
   MSI and uploads it as a `seed`; the service verifies it like an offer (same build and version as
   installed). Without one the update refuses (exit 1) unless `--allow-no-rollback`.
4. Download the MSI into `staged\<build>\` (streamed, signed size as cap, deadline), check size and
   SHA-256 (exit 12).
5. Upload: `begin` (takes the update lock for this connection, re-verifies the envelope, the offer
   must still be the confirmed build), `chunk`s (≤ 1 MiB each; a byte beyond the signed size cancels
   the upload), `commit` (size and SHA-256 of what the service wrote; the package moves into
   `store\<build>\`). The service then writes `runs\<id>.request.json` and starts the **runner**.
6. Wait for `runs\<id>.json` across the service restart (`--no-wait` returns at once).

Service side, `%ProgramData%\Thermo\Updates` (owner Administrators, protected DACL SYSTEM +
Administrators, taken over and checked without following reparse points like the service log, the
handle kept open without share-delete; `%ProgramData%\Thermo` gets the log directory's DACL). A
foreign-owned or linked `Updates`, or a planted entry inside it (junction, foreign tree, hard-linked
file), is removed before use; nothing is written into the store — not even its own log — until the
store, its directories and the log leaf have been secured and checked (diagnostics of that step go to
the service log):

```
lock  state.json (journal)  policy.json (quarantine, highest seen build)
runs\<id>.json  runs\<id>.request.json  store\<build>\{Thermo-…msi, envelope.json, meta.json}  store\active
incoming\  bin\thermo-update-runner-<id>.exe  logs\update.log  logs\msiexec-<id>-<step>.log
```

The **runner** is `bin\thermo-update-runner-<id>.exe --update-runner --run <id>`, a copy of the
service binary made by the service, started detached (it survives the MSI stopping the service, as
the Mac coordinator survives the bootout of the agent). It takes the lock (bounded retry; a
competitor gets `busy`, exit 5), recovers an interrupted transaction first, re-checks the request
under the lock (installed build unchanged, packages re-verified with the keys), and runs the
transaction.

### Transaction and journal (Windows)

`state.json` is written durably (temporary file, flush, rename) before or after every step; a failed
forward write aborts into an undo. Recovery judges by what is **installed** (the MSI's record
`HKLM\SOFTWARE\Thermo` `Version`/`Build`, else the installed binary's `thermo-service.exe
--print-version`) instead of the last phase, so every step is
idempotent.

| Phase | Step |
| --- | --- |
| `prepared` | journal written: from/to (version, build), both packages in the store, keys each installs |
| `apps_stopped` | the connected apps are listed and their sessions **journaled durably first**; only then does the runner ask the service to tell **exactly those instances** to quit (`UpdateQuit`). An instance is its pipe registration, pid, session and process creation time, never a pid alone: an app that registers with a recycled pid — in another session — is not told on the strength of the saved entry. An app that connected meanwhile is not told, but found by the next listing and journaled before it is (at most three rounds). Each saves the reopen mark if its main window is open and exits; stragglers are terminated after 15 s (pid, creation time and image path checked). A crash right after a quit is delivered still restarts every session told, once. Only an app whose session is in the durable journal is ever told: in a forward run a failed journal write stops the update; in an undo, apps of sessions that could not be journaled are left running |
| `installing` → `installed` | `msiexec /i <store copy> /qn /norestart /l*v <log> THERMO_UPDATE=1 MSIRESTARTMANAGERCONTROL=Disable` (exit 0 or 3010; 1618 = retried for 5 min). The MSI stops `ThermoCollector`, replaces the files, starts it. Restart Manager is off: the runner stops and restarts the apps itself; with it on, the real PC's Windows Installer service terminated during the nested removal of the old product (exit 1601) while RM tried to close a waiting console `thermo`. Executables a user process still runs (`bin\thermo.exe` of the waiting CLI, an app the service cannot reach) are first moved aside (`*.exe.update-<run>.old`, a running image may be renamed), put back if msiexec fails, deleted afterwards or at reboot, and repaired at the next runner start |
| `uninstalling` → `uninstalled` | only for a **downgrade** the package refuses (see below). Right before the uninstall, the protected entry point `%ProgramData%\Thermo\Updates\bin\thermo-update-recover.exe` is staged (a byte-for-byte copy of the runner image, checked) and a boot-time task `\Thermo\UpdateRecovery` (SYSTEM, at start-up, highest privileges) is registered that runs it with `--update-recover`: until the reinstall there is no service to recover at boot. **Without that backstop the product is not removed**: if the image cannot be staged or `schtasks /Create` cannot start, times out or exits non-zero, the fallback stops before `msiexec /x`, the installed build and its service stay, and the run fails (`the boot-time recovery could not be set up …`). The task is removed when no transaction is pending; a failed removal is logged and retried by the next run |
| `started` | the service is running (started if the MSI left it stopped); the apps are restarted in their sessions (`WTSQueryUserToken` + `CreateProcessAsUserW`: `Thermo.exe --background --after-update <run>`). The instances started are journaled (`launched`: pid + creation time) with this phase, so an undo by a later runner (after a crash, with the service gone) still stops them: pid, creation time and image are checked before it terminates one, and an instance whose image was already moved aside is left running |
| `committing` → `done` (`installed`) | the new package becomes the store's active one; at most 3 packages are kept (the active one, the ones of this transaction, the newest others) |
| `undoing` … `undo_started` → `done` | stop the apps, put `from` back (`undo_installing`, and for a downgrade `undo_uninstalling` → `undo_uninstalled`), start the service and the apps, health-check `from` |

**Every use of a package is verified first** — forward, undo and recovery alike: it must be the
store's package of exactly the expected build and version, its size and SHA-256 must match the
recorded metadata, and the stored envelope's manifest must agree with that metadata. The file is held
with write and delete sharing denied from that check until `msiexec` has read it. A package that does
not verify is never handed to `msiexec` and never leads to the uninstall fallback: an undo or recovery
then stays pending as `rollback_incomplete` (exit 16) and is retried by `thermo update status`. When
that `status` had to start the recovery itself (no service answering) and the recovery could not bring
a working service back, `status` exits with the recovery's own code (16), not with the missing pipe's 17.

**Health of the apps:** an app session that was stopped must get its app back: a replacement that
cannot even be started (`CreateProcessAsUserW` fails) fails the health check (forward → rollback,
undo → `rollback_incomplete`). A session whose user has signed out meanwhile (`WTSQueryUserToken`:
no token) is skipped.

Results and exit codes are the Mac's: `installed`/`restored` 0, `rolled_back` 13, `aborted` 1,
`rollback_incomplete` 16 (always pending: `thermo update status` and service start retry it).
Policy (`policy.json`) is changed only under its own cross-process lock (`policy.lock`): a check
evaluates and raises the stale-feed floor in one locked read-modify-write, so a lower offer saved last
can never lower it and a finalization cannot drop a quarantine; an unreadable `policy.json` is an
error (the check fails), never silently replaced by defaults, and a failed write fails the check.
The rules are the Mac's `UpdatePolicy.apply`, applied by the runner after every transaction and again
at every start: a build that failed its health check is quarantined; a finished manual rollback
quarantines the build rolled back from and (unlike the Mac) releases the restored, health-checked
build, so an explicit roll-forward with `--to` does not leave the installed build quarantined; a
finished install releases it and raises the floor.

**MSI downgrades.** The phase 3a package (`ports/installer/wix/main.wxs`) has
`MajorUpgrade DowngradeErrorMessage=…` and no `AllowDowngrades`, so `msiexec /i <older.msi>` over a
newer product fails (1603) and changes nothing. The runner therefore first tries `/i` (a package
authored with `AllowDowngrades="yes"` would replace the newer product in one transaction) and, when
the older build is still not installed, removes the installed product (`msiexec /x {ProductCode}` for
every product with the package's UpgradeCode, `THERMO_UPDATE=1 THERMO_KEEP_GROUP=1`) and installs
the older package on a clean slate. Both halves are journaled; recovery reinstalls whatever is
missing. Because the MSI's uninstall hook removes the `Thermo Users` group it created, the runner
saves the group's members before the uninstall and re-adds them after the next install.
`REINSTALLMODE=amus` (same-version repair) is not used: the updater never reinstalls the installed
build.

**Recovery** runs at the start of every `apply`/`rollback` (both run the same recover-first step
before choosing what to install or which build to restore), on `thermo update status`, when the app
starts (if nobody holds the lock), and when the service starts — as the first thing the service does,
before anything of the new build can fail, so a build that does not come up and is restarted by the
SCM recovery actions still recovers. If no service runs at all — a broken build was installed and the
runner died (exit 17), or the downgrade fallback's uninstall removed the product and its service
(exit 11) — an **administrator's** `thermo update status` (a CLI kept outside the install directory)
starts the recovery itself from the protected entry point, else the newest runner copy, else
the installed service binary; all admin-only images. With no CLI left at all, an administrator runs
`%ProgramData%\Thermo\Updates\bin\thermo-update-recover.exe --update-recover` directly, and the
boot-time task does the same at the next start-up. **An administrator does not run that recovery
itself:** only LocalSystem may start the stopped apps in their users' sessions (`WTSQueryUserToken`
needs SeTcbPrivilege; an administrator gets error 1314). Both the `status` fallback and the direct entry
point therefore register a one-off task `\Thermo\UpdateRecoveryNow-<id>` (SYSTEM, one per run, so
a second hand-off never replaces a queued one) running
`thermo-update-recover.exe --update-recover --update-run <id>`, start it with `schtasks /Run`, and wait
for that run's own result. The handed run marks itself started (`runs\<id>.accepted`, holding its
pid and process creation time), waits while another runner holds the update lock, and always goes through the locked runner, so it publishes a result even when the boot
task or the restored service finished the transaction meanwhile (`nothing_to_do`, 0). It removes its
task after publishing; the caller removes it when `/Run` fails. A crash between the two can leave a
stale one-shot task behind: it never triggers again, and a later run of it only answers `nothing_to_do`.
While a handed run is in flight — its marked process is alive (pid + creation time), or it was handed
less than 90 s ago — `thermo update status` does not start another one, however long it waits behind
another runner. A handed run that **died** before its result (the marked process is gone, or it never
started within 90 s) is handed to SYSTEM again under the same id by its waiting caller (the entry point
and `status` alike; a fresh request without test hooks, at most 3 times), so the caller still gets that
run's result without another command or a reboot; a retry that finds the result already published only
removes its task. After the result the run's task and its marker are removed. Only if the task cannot be set
up does the administrator recover alone: the product and service are restored, but a stopped app cannot
be restarted, so the recovery stays pending (`rollback_incomplete`, 16; 1314 is never treated as
"signed out") until the restored service's own recovery (`thermo update status`, service start) or the
boot task completes it.

### Manual Task Scheduler check (Windows)

The simulation models Task Scheduler (JSON task records; "SYSTEM" is an environment marker), so it does
not establish native behaviour. `Tools/check-task-scheduler-windows.ps1` checks that with harmless probe
tasks in their own folder `\ThermoTaskCheck\` (never `\Thermo\`, the store, the service or an installed
Thermo), deleting them at the end. It **creates and runs real SYSTEM tasks**: run it only on a
disposable or explicitly approved machine, elevated, with `-IUnderstandThisCreatesSystemTasks`; it
refuses where `ThermoCollector` is installed unless `-AllowInstalledThermo` is given too. It covers:

1. the stored action's parsing (an image path with spaces, the updater's `--update-recover --update-run
   <id>` shape), working-directory independence, LocalSystem (S-1-5-18) with SeTcbPrivilege, and the
   folder's and task's security descriptors; **manually**, as an ordinary user, `schtasks /Change` of
   the task and creating a task in `\Thermo\` must be denied;
2. `/Create` and `/Run` acknowledgement versus the actual start, `/Run` of a task whose image is
   missing (acknowledged, but nothing starts — the reason the caller judges by the handed run's own
   marker), the stored one-shot settings (start boundary in the past, battery/idle conditions, time
   limit, multiple-instances policy), and that an abandoned one-shot does not start again by itself;
3. two per-run tasks started concurrently, and a second `/Run` of a running task (IgnoreNew: one start);
4. `/Delete`, `/Query` and `/Delete` of a missing task (the exit codes `task_delete` relies on), and a
   probe that "accepts" and dies: the scheduler does not restart it (finding 15's precondition).

Not covered by the script: a machine restart (whether an abandoned past one-shot runs after it), the
ordinary-user denial (manual, printed by the script) and the updater end to end. Results go to
`<work>\results.csv`; exit 0 = every automatic check passed.

### Health check (Windows)

Within `--timeout` (default 60 s): the service is running (SCM), the pipe answers and `status`
reports exactly the expected version and build, the installed `keys\UpdatePublicKeys.txt` equals the
manifest's `keys` (a release can never leave a PC unable to update), and 5 s later the same service
pid still runs and still answers; restarted apps are still alive. Any failure → undo.

### App (Windows)

**Update center (since build 121, the Mac's 0.16 semantics).** The update icon at the right of the
main window's title bar (a dot while a newer version is known), the tray menu item **Zkontrolovat
aktualizace… / Aktualizovat na …**, Settings → Updates → the same button and Settings → Hosts →
**Aktualizovat počítače… / Update Computers…** open the update center (`ports/app/src-tauri/src/center.rs`,
plan in `thermo_core::update_plan`, page `ports/app/ui/src/center.ts`): a panel under the icon (the main
window opens first). It checks this PC's feed (`<feed>/windows/`) and lists this PC and every paired
host with its Thermo version, exactly as the Mac table above, with one difference that follows from the
per-platform feeds: **only a host of the same platform is compared with the feed**. On Windows another
Windows host is "available"/"up to date" against `windows/`, while a Mac (or Linux) host reads its own
feed, so it is listed as "Thermo for Mac · checks its own update feed", selectable but not ticked (the
Mac's `UpdatePlan.peer` takes the local platform too, default Mac, unchanged there). The button reads
**Update / Update Selected (n) / Update All (n)** (All = every host that needs it). A round asks the
ticked hosts first (share request `update`, 45 s, "asking…" then the reply), then installs on this PC
through the Windows updater, only the build and SHA-256 its own check found, after which the service
quits and restarts the app. A host that answered `started` turns into "updated to X" once it
reconnects with a newer build (kept 10 minutes across reopening). The panel refreshes once a second.
It replaces the Yes/No message box for this PC. Before build 121 the check asked **Ano** in a
confirmation box for this PC alone.

**Who decides that an update is running** (review rounds 1–5; simplified in round 4). The
ThermoCollector service is the only authority on update activity on this PC, and its status is **one
read taken under its update lock** (`update::activity::snapshot`): while it reads, no runner can start
a transaction or change the journal, so the activity and the journal it reports belong together. It
answers `busy` while the lock is held, while a runner start is in progress in the service (counted
from before the upload or rollback lock is released), while a runner that was started has not
published its result and its process (pid + creation time, its record) is alive — also before that
runner took the lock — and for 90 s after a run was handed to the SYSTEM task; it names that activity
("run <id>: runner pid <pid> since <time>"). `pending` is the journal read under the same lock. A
runner acts only once its own record names it: whoever starts it writes the record and fails the
start if it cannot, and a runner whose record does not appear within 30 s ends without acting — so a
runner the status does not count never acts (review round 5). Every `apply` already asks the service
first (busy = exit 5, pending = recovered first), whoever calls it: the app, `thermo update`, or
another user's session.

The app adds only an in-process guard, so that its own operations do not overlap: an update-center
round holds it from its start until it handed this PC's install to the service (or ended); the
scheduled check with its automatic install, an inbound `update` request and the center's own feed
check (waiting up to 60 s for it, then saying so) hold it until their check or `apply` call returned.
While a round asks the other hosts, the scheduled check skips its turn and an inbound request is
answered `busy`. The guard is never held after its owner returned and never outlives the app, so
nothing in the app can stay "busy": restarting Thermo changes nothing either, because nothing is
assumed at start.

A round **that includes this PC** starts only when the service **answers** that nothing is running or
pending here (a build without a local updater has nothing to wait for). Otherwise the panel says why
and does not start: another operation of Thermo is running; an update, rollback or recovery is
running or pending (try again when it has finished); or the service cannot be asked — then a running
update cannot be ruled out, and the text says how to get out of it (below). A round **without this PC**
needs no such answer when the service cannot be asked: nothing is to be installed here, so it runs and
the panel shows one line, "This PC's update service is not answering; this PC is not part of this
round." It still does not start while the service answers that an update of this PC is running or
pending (that update quits Thermo when it installs). So this PC never installs before the asked hosts
answered, a round with this PC never starts while an update of this PC is under way, and at most one
local install runs.

**Known limitation:** an install that someone else starts *during* a round — `thermo update` in a
terminal, Thermo in another user's session — is not prevented. The service runs it like any other,
and its runner quits this Thermo before `msiexec` as for every install, which ends the round's panel.
The round's own order is unaffected (it installs this PC last, through the service, which refuses a
second install while one runs), and the hosts already asked update on their own. Preventing it would
need a lease on the service for the length of a round; there is none, deliberately.

The displayed state ("Updating to …", the result) is only display. A started run's result is shown when
it arrives (`thermo update status` shows it otherwise); a lost answer to the install request (the
connection breaks after the request was sent) is shown as an error that says the run may have
started, and `thermo update apply` adds the same to its unchanged exit code.

**When this PC stays busy** — the panel, an inbound reply or `thermo update apply` (exit 5) keep saying
that an update is running or pending, or that the service cannot be asked:

1. `thermo update status` shows "Running now" — what runs: the lock, or "run <id>: runner pid <pid>
   since <time>" — "Pending recovery" and the last transaction; the updater log (its path is shown;
   administrators can read it) has the run's steps. A runner finishes or is detected as dead by its
   process identity; a dead one leaves either a pending journal (2) or nothing (then nothing is
   running and the next round starts). An install normally finishes within minutes.
2. Pending: run `thermo update status` **as administrator** — it recovers the interrupted transaction,
   also when the service does not run (the protected recovery entry point; exit 16 = still pending,
   retried by the next status or service start). Recovery is the only way to clear a pending journal;
   nothing in the app can.
3. The service cannot be asked (exit 17 or 11): start it (Services → ThermoCollector, or
   `sc start ThermoCollector` as administrator), or repair Thermo with its MSI; then 1–2. Settings that
   cannot be used (an update feed URL that is not `https://` or `file://`; the panel quotes it):
   correct or clear it in Settings → Updates.
4. A runner that stays alive without progress — "Running now" names the same run and pid for a long
   time and the updater log has no new step for that run (a hung installer, a suspended process):
   **restart Windows.** Do not end processes by hand, delete anything under
   `%ProgramData%\Thermo\Updates`, restart only Thermo or the service, or repair Thermo while it is
   busy — none of them stops a runner or an installer that can still act. A restart ends every runner
   and installer process of that run; for the transaction that is a crash at some step, which it is
   built to recover from: the lock is free, the run's record names no living process, and a pending
   journal is recovered by the service when it starts (or by `thermo update status` as administrator,
   2). Then check that `thermo update status` shows "Running now: no" and "Pending recovery: no"; only
   then does a round with this PC start again.

Settings → Updates also has "Instalovat nové verze
automaticky" (`autoUpdate`, off; the scheduled check 2 minutes after start and every 4 hours then
installs without asking, `gui: unattended install of … (automatic)`), "Moje ostatní počítače tu smí
spustit aktualizaci" (`remoteUpdates`, on) and the feed URL. The update center of a Mac or another
PC is answered with the Mac's `UpdateReply` states (`started`, `upToDate`, `busy`, `refused`,
`disabled`, `unconfigured`, `failed`); the share server answers at most one request per 20 s. The
restarted app (`--after-update <run>`) reopens its main window when the reopen mark says it was open
(`thermo update --open` sets the mark too) and reports the outcome.

### Publishing (Windows, build Mac)

```sh
# the MSI is built on the PC from the release commit (ports/installer/build-msi.ps1), with its receipt
Tools/publish-windows-release.sh --msi Thermo-0.16.0-117.msi            # Keychain key → Build/Feed/windows
Tools/publish-windows-release.sh --msi … --dry-run --key-file test.key  # throwaway key, receipt optional
```

It refuses a dirty tree, a prerelease, a version/build not strictly greater than every other `v*`
tag (the release's own tag may already exist at HEAD: one release = all platforms), the Windows
`stable.json` and every `windows/releases/<build>`; a missing CHANGELOG entry; a file that is not an
MSI or exceeds 256 MiB; without `--dry-run` a missing or mismatched receipt
`<msi>.receipt.json` = `{"revision", "dirty": false, "version", "build", "sha256"}`; a signing key not
in `Config/UpdatePublicKeys.txt` or not trusted by the previous Windows release. The manifest's
`keys` are `Config/UpdatePublicKeys.txt`. Before writing anything it validates the staged release
with the Rust client's own code (`thermo update _validate-feed`, built from this tree), with the new
keys and the previous release's keys. It never uploads; it prints the rsync lines for
`mini_server:local-ai/runtime/thermo-updates/windows/`. `--config-keys` (dry run only) is for an end-to-end
test against a real installed build that temporarily trusts a throwaway key: the manifest then lists
`Config/UpdatePublicKeys.txt` (what the MSI installs, so the health check's key comparison passes)
while the envelope is signed with the throwaway key.

`thermo status` shows the update state in one line (feed, keys, last check, pending recovery,
quarantine; `--json`: `update`), `thermo doctor` checks it: an incomplete rollback fails, a service
that does not answer or a missing feed or key warns.

Note (2026-11): the test PC resolves names through public DNS and cannot resolve
`mini-server.home.sgdovin.xyz`, so the default feed there exits 14 until its DNS or `updateFeedURL`
changes.

### Testing without touching the installation (Windows)

`thermo update … --simulate --prefix <dir>` works only on a dedicated directory: it must carry
`.thermo-simulation-root`, must not be or lie inside `%ProgramFiles%`, `%ProgramFiles(x86)%`,
`%ProgramData%`, `%SystemRoot%`, `%APPDATA%`, `%LOCALAPPDATA%` (compared after resolving links), nor be
a drive root or the profile, and its layout directories must not be links. The simulated layout:
`<dir>\ProgramFiles\Thermo` (product: `version.json`, keys, a copy of `thermo-service.exe` and
`bin\thermo.exe`), `<dir>\ProgramData\Thermo\Updates` (the store, with the real ACL code), `<dir>\User`
(the user cache and `settings.json`), `<dir>\scm\service.json` (the simulated service), and the pipe
`\\.\pipe\thermo-collector-sim-<hash of dir>` — a simulation service refuses the real pipe name. A
simulated package (`update::sim`) is signed, stored and verified like an MSI; only the final
"msiexec" differs (it writes the product files and restarts the simulated service). Hidden hooks
(simulation service only): `--test-inject crash-after:<step>|fail:<step>|fail:journal-write[@<phase>]`,
`--test-fail-health`, `--test-health-delay <s>`.

```powershell
powershell -ExecutionPolicy Bypass -File Tools\test-update-sim-windows.ps1   # every case; -Filter <substring>
```

`ports/crates/thermo-service/examples/update-sim.rs` runs, each in its own marked root, with its own
simulated service, a `file://` feed and throwaway keys: check; the happy path (seed, upload, runner,
app quit / restart / window reopened); signature, tampering, product, platform, Mac manifest,
envelope and signature-count caps, prerelease, dirty build (exit 12); stale feed; size and hash
mismatch, also streamed by a hostile pipe client; byte cap (client cut-off and a hostile overflow);
MSI failure (1603); health failure (service does not start, wrong build reported, wrong keys) →
rollback (13) + quarantine; a package that refuses the downgrade (uninstall + reinstall); a crash
after every journal step (forward and undo) recovered by `thermo update status` or by the service
itself; recovery at service start; the runner killed during the health check; the rollback command
(both MSI paths, roll-forward rules, a crash inside the downgrade fallback); busy (exit 5); no
rollback package; unattended installs; the remote `update` request through a real share server
(started, then throttled); prefix safety; and the phase 3 review cases (a junction at `Updates` and a foreign-owned `Updates`
with a hard-linked log, a crash after the downgrade uninstall recovered by `status` and by the protected
entry point, recovery/undo with a modified or unregistered retained package, an app that cannot be
launched and a signed-out session, a crash right after the apps were told to quit, a confirmed offer
replaced while the dialog is open, `rollback` right after a crash; round 2: the downgrade-uninstall
recovery with a recorded app session, by `status` and by the entry point, done as the simulated SYSTEM;
an administrator's recovery whose SYSTEM hand-off fails (16, pending, then completed by the service);
round 3: a hand-off queued while the boot task finishes the transaction, by the entry point and by
`status` (each gets its own result promptly, the app back once, its task removed; test hook
`scm\task-hold`); round 4: the handed process dying right after accepting and during the recovery
(hook `scm\handed-crash`), by the entry point and by `status` (handed again, own result, task and
marker gone), and a live handed run held behind another runner's lock for 100 s (not replaced);
Task Scheduler failing to start, timing out or refusing, and an entry point that cannot be staged — no
uninstall, product and service kept — and a registered task checked for SYSTEM, start-up, exact image
and arguments, and removal). The simulation models identity: only the simulated service and the
simulated Task Scheduler (`<sim>\scm\tasks\*.json`, never a real task; fault hook `scm\task-fault`)
start "SYSTEM" processes (`THERMO_SIM_SYSTEM`), and a simulated app launch by anyone else fails with
1314 as the real `WTSQueryUserToken` does. A simulated uninstall removes the
service and CLI binaries and the service registration (`scm\not-installed`, exit 11) as the real MSI
does; a simulated install puts them back from `<dir>\payload`, and both move aside a still-running
`bin\thermo.exe` exactly like the real path (an app the crashed runner restarted and nobody could stop). The unit tests of `update::txn` crash after every step in
both modes, with and without an unhealthy build and a refused downgrade, also inside recovery, and
inject failures at every step including journal writes; they also cover an app that connects in a
second session between the listing and the quit (every app told is journaled first, each session
restarted once) and an undo whose journal cannot be written (an app of an unjournaled session is never
told), each also with the listed app replaced by one in another session with its recycled pid (never
told on the saved entry). `update::apps` has the same replacement test against the service's real
registry (Windows).

## Linux

Thermo for Linux (headless v1, [LINUX-INSTALL.md](LINUX-INSTALL.md)) updates from the same kind of
signed feed with the same rules: one `stable` channel, the same Ed25519 release keys, builds strictly
increasing, stale-feed floor, byte caps, quarantine, health check and automatic rollback, the same
journaled transaction (`thermo_service::update::txn`, shared with Windows). What changes is the
installer: **`dpkg` run by root**. Code: `ports/crates/thermo-linux/src/update/` (`config`, `store`,
`effects`, `run`), the manifest in `ports/crates/thermo-wire/src/updates_linux.rs`.

### Threat model (Linux)

| Actor | Can | Cannot |
| --- | --- | --- |
| Network / feed host | withhold updates; serve garbage (rejected; caps cut off oversize responses); replay an older signed release (refused: builds must increase, `stale-feed`) | make root install anything not signed with a key in `/usr/share/thermo/keys/UpdatePublicKeys.txt` (root-owned, not group/other-writable — checked) |
| The daemon's user `thermo` (or whoever took over the daemon) | everything the daemon can: read the feed, write `/var/lib/thermo/update-request`, which makes `thermo-update.path` start `thermo-update.service` | choose what root does: the oneshot runs `/usr/bin/thermo update apply --unattended`, which uses only the system feed (`/etc/thermo/update.conf`, `/usr/share/thermo/update-feed.txt`) and the package's keys, never reads the request file, and installs only a validly signed, newer, non-quarantined build. The trigger is rate-limited (`TriggerLimitBurst=3` per 60 s) and the update lock serializes runs. Worst case: installing the offered signed build earlier, or denial of service |
| Another local user | run `thermo update check`, read the daemon's status and the updater's public state (journal, policy, last check/run; 0644) | install, roll back or recover: those need root (exit 11, nothing changed); read the kept packages (`store/` is root 0700) or the daemon's private data (`/var/lib/thermo`, thermo-only) |
| An administrator (sudo) | anything (`sudo thermo update`, editing `update.conf`, installing any `.deb`) | out of scope |
| Holder of the release private key | sign a release; every host installs it **as root** (maintainer scripts) | hence the key stays in the build Mac's Keychain ([Signing key](#signing-key)); the same key signs Mac, Windows and Linux releases |
| A paired host or account consumer | ask this host to run its own update (`update` request, ≤ 1 per 20 s, answered by the daemon); learn its version | choose the version, feed or keys; get past `remote-updates = no` |

**Nothing user-writable is executed as root.** `/usr/bin/thermo` is root-owned; it downloads into
`/var/lib/thermo-update/incoming` (root 0700) with the signed size as the cap, verifies size, SHA-256
and the package's own `Package`/`Version`/`Architecture` (`dpkg-deb -f`), moves it into the store
(root 0700), re-verifies it there before every use, and hands exactly that file to `/usr/bin/dpkg -i
--force-confold`. Every command is an absolute path with a cleared environment (`PATH`, `LANG`,
`DEBIAN_FRONTEND` only) and stdin from `/dev/null`; https downloads use `/usr/bin/curl -q` (no
`.curlrc`), https only, also for redirects. While a transaction runs the process ignores SIGHUP,
SIGINT and SIGTERM, so a dropped SSH session cannot leave dpkg half done.

Cross-platform confusion is structural: product `cz.sgdovin.Thermo.linux`, platform `linux-x64`,
`package: thermo`, `architecture: amd64`, a `.deb` URL; a Mac or Windows manifest never decodes as
Linux and the other way round (tests in `updates_linux.rs`).

### Feed and manifest (Linux)

Default feed: `Config/UpdateFeedURL.txt` + `/linux/` (today
`https://mini-server.home.sgdovin.xyz/thermo/updates/linux/`), installed as
`/usr/share/thermo/update-feed.txt`; `feed = <url>` in `/etc/thermo/update.conf` (a conffile, kept
across upgrades) overrides it, `--feed` overrides both for one command. `https://` or `file://`.
An invalid `--feed` is a usage error (2) at once; an invalid feed from either file only disables
what needs a feed — `check`, `apply` and remote requests refuse with exit 2 and the reason, `thermo
doctor` fails it — and never recovery, which uses only the journal and the retained packages
(review round 2, finding 11).

```
<feed>/linux/stable.json                                  signed envelope (the only mutable file)
<feed>/linux/releases/<build>/thermo_<v>-<build>_amd64.deb immutable
<feed>/linux/releases/<build>/stable.json                 immutable copy (seeds the rollback store)
```

```json
{ "schema": 2, "product": "cz.sgdovin.Thermo.linux", "platform": "linux-x64", "channel": "stable",
  "version": "0.18.0", "build": 121, "minimumOS": "2.34", "package": "thermo", "architecture": "amd64",
  "url": "releases/121/thermo_0.18.0-121_amd64.deb", "sha256": "…", "size": 2088272,
  "keys": ["…"], "source": {"revision": "<git SHA>", "dirty": false}, "notes": "…",
  "publishedAt": "2026-11-13T12:00:00Z" }
```

`minimumOS` is the lowest **glibc** the binaries need (the highest non-weak `GLIBC_x.y` version
need, from the build receipt), compared with `gnu_get_libc_version()`; an older system gets
`requires-newer-glibc`. The package cap is 128 MiB. The Debian version is `<semver>-<build>`, which
dpkg orders exactly as Thermo does.

### Flow (Linux)

* `thermo update check` (any user): fetch the envelope (64 KiB cap), verify with the installed keys,
  evaluate (exit 10 available, 0 nothing to do, 12 inconsistent or stale). As root it also records
  `last-check.json` and raises the stale-feed floor (locked read-modify-write of `policy.json`).
* `sudo thermo update` / `update apply`: not root → exit 11, nothing changed. Take `update.lock`
  (held → 5), recover an interrupted transaction first, check, make sure the store has a verified
  package of the **installed** build (else download `releases/<installed>/stable.json` and its
  `.deb`; without one the update is refused unless `--allow-no-rollback`), download and store the
  new package, then run the transaction. `--allow-quarantined` retries a quarantined build. A
  retained package whose bytes no longer match its metadata is replaced by the feed's verified copy
  (moved aside, the new one renamed in, the old one removed), and the installed build's retained
  bytes are re-verified before the update counts as rollback-safe (review round 1, finding 1).
* `sudo thermo update rollback [--to <build>] --yes`: reinstall a kept package (newest below the
  installed build; rolling forward needs `--to`); a finished manual rollback quarantines the build
  rolled back from.
* `thermo update status`: feed, keys, glibc, last check and run, pending journal, kept packages
  (root only), quarantine; as root it first recovers an interrupted transaction (exit 16 while a
  rollback stays incomplete).
* **Opt-out** (`remote-updates` in `/etc/thermo/update.conf`): `yes` (default when the key or the
  file is absent) or `no`. A file that exists but cannot be read or parsed — permissions the daemon
  lacks, larger than 64 KiB, not UTF-8, a value that is neither yes nor no — refuses remote updates
  (fail closed; `disabled` with the reason). The root `thermo update apply --unattended` started by
  `thermo-update.service` reads the file itself and installs nothing when remote updates are off;
  a manual `sudo thermo update` is not affected (review round 1, finding 4).
* **Remote** (another computer's "Update all"): the daemon checks the feed itself (unprivileged)
  and answers `upToDate`, `refused` (quarantined, stale, downgrade, glibc), `disabled`
  (`remote-updates = no`), `unconfigured`, `busy` (the update lock is held) or — for an installable
  newer build — writes `/var/lib/thermo/update-request` and answers `started`. `thermo-update.path`
  (`PathChanged=`) starts `thermo-update.service` (root oneshot, `TimeoutStartSec=20min`), which runs
  `thermo update apply --unattended` from scratch. The daemon is restarted by the package and the
  viewer reconnects to the new build.

### Recovery of an interrupted update (Linux)

Recovery must not depend on the build being installed, on the daemon, or on `/usr/bin/thermo` (an
interrupted unpack or a broken new package may take any of them away). Before a transaction changes
anything, the root updater

1. copies the current, root-owned `/usr/bin/thermo` (checked: regular file, uid 0, not
   group/other-writable) to `/var/lib/thermo-update/bin/thermo-recover` (directory 0700), outside
   the files dpkg manages, and
2. writes `/var/lib/thermo-update/recovery-needed` durably (run id).

The marker is removed only when the journal is terminal **and** its policy is saved.

**Registration owned by the updater, not by the package** (review round 2, finding 8). Before the
marker, the updater writes `/etc/systemd/system/thermo-recover.service` and
`thermo-recover.timer`, links the timer into `timers.target.wants`, reloads systemd and starts the
timer; it removes them again together with the marker. They are not dpkg files, so no package
version a transaction installs (including an older one that predates them) can delete them. `thermo-recover.service` (root oneshot,
`ConditionPathExists=` the marker, `ConditionFileIsExecutable=` the runner) runs
`thermo-recover update _recover`:

* at boot (`OnBootSec=1min`) and every 5 minutes (`thermo-recover.timer`; without the marker the
  conditions fail and no process starts);
* at once when `thermo-update.service` (a remote request's run) fails or is killed (`OnFailure=`).

The runner ignores SIGTERM while it works, so a shutdown waits for a running recovery (the
health check is bounded by 60 s); a recovery interrupted anyway is simply continued at the next boot.

**The dpkg state decides** (review round 3). The updater never removes the package — a rollback,
an undo and a recovery are each a plain `dpkg -i` of a retained package — so a package that dpkg
reports as not installed, with only its configuration files left (`rc`), or with a removal requested
(desired `deinstall`/`purge`) was removed **deliberately**. Recovery then cancels the unfinished
update: the journal is set aside as `journal.cancelled.json`, the marker and the recovery units are
removed, the result is `cancelled`, and nothing is reinstalled — also when the removal ran an older
package's scripts or happened with any environment. Half-installed, unpacked, half-configured and
trigger-pending states, and an installed version other than the journal's, are the updater's own
unfinished work: recovery restores. A dpkg that cannot be asked leaves the recovery pending. The
install step itself refuses to reinstall a removed package, so a run whose package is removed while
it runs (an `apt remove` during its health check) never undoes the removal. The same rule is applied
again when an update, a rollback or a recovery returns unfinished: a removal made meanwhile cancels
it in that same run (result `cancelled`). Without that, its journal was written back as
`rollback_incomplete` after the `prerm` had set it aside, with nothing left to recover it — and a
later reinstall by hand was then "recovered" to the old build (seen on real dpkg).

**dpkg's frontend lock** (review round 4, finding 16). Every `dpkg -i` of the updater (forward,
rollback, undo, recovery) runs under `/var/lib/dpkg/lock-frontend`, the fcntl lock apt and dpkg take
for a whole package operation. The updater takes it **before** it reads the package's state and
holds it until dpkg has exited, and runs dpkg with `DPKG_FRONTEND_LOCKED=1` (dpkg(1): the frontend
already holds it). A removal therefore either finished before the check (which sees it: nothing is
installed, the run is cancelled) or waits until the install is done (`apt` reports the lock held by
`thermo`, or waits with `-o DPkg::Lock::Timeout=…`) and then takes effect, and the run notices it
afterwards. Before, the state was read first and dpkg took its lock only when it started, so a
removal that finished in between — a preempted or delayed `dpkg` child — was reinstalled. The
updater waits up to 300 s for the lock while another package operation runs. It is a classic POSIX
record lock, like apt's, held only in the updater's own process.

**Only this run's own package** (review round 4, finding 17). Under that lock, right before its
`dpkg -i` and again as soon as dpkg has exited, the updater records in
`/var/lib/thermo-update/ownership.json` what the package is: dpkg's status and version and the
identity (inode, modification and change times, size) of dpkg's file list `/var/lib/dpkg/info/thermo.list`.
dpkg writes that file anew on every unpack, even of the identical package, and deletes it on
removal (`--configure` leaves it alone; verified on Debian 13). So any removal and any install by
someone else change it, also a reinstall of the very same build. A run acts on the package only
while it is exactly what the run started from (before its first `dpkg -i`) or what its last
`dpkg -i` left. If that dpkg was interrupted together with the run, the package may also be in an
unfinished state, or at the build from before or the one being installed. This is checked:
* under the lock before every `dpkg -i` (forward, undo, recovery);
* at every poll of a health check, which stops at once instead of waiting out its deadline;
* before the undo, and before the commit;
* when a recovery starts.

If the package is not the run's own any more, the run is **cancelled**: no undo, no commit,
nothing installed or rolled back over the administrator's package, and no policy change (no
quarantine). Its journal is set aside as `journal.cancelled.json`, and the marker, the units and
the ownership record are removed. Before this, a removal during a health check followed by a
prompt reinstall was forgotten. The run rolled back over the administrator's build, committed
their reinstall as its own, or wrote a pending journal back that "recovered" it later. One narrow
window remains: if a run is killed between its dpkg finishing and the record being written, and
someone then installs exactly the build it was installing before the recovery runs, the recovery
takes that build for its own.

`prerm remove` needs no flag and no lock for this. As a documented best-effort courtesy it disarms
a pending recovery at once (sets an unfinished journal aside, removes the marker and units, stops
the timer); if it does not get to (an older package's script, a failure), the recovery cancels at
its next check, within 5 minutes or at boot. Purge removes all of `/var/lib/thermo-update` and the
units.

Removed in round 3 (they existed only to tell the updater's own removal from an administrator's):
the uninstall + reinstall downgrade fallback on Linux, the `THERMO_UPDATE_TRANSACTION` flag on the
updater's dpkg runs, and the `prerm` cancellation under `flock`.

A transaction writes its journal before its first effect, so a marker **without** a journal file (a
crash between the two) means nothing was changed: recovery clears it. A journal that exists but
cannot be read or parsed may describe a half-done change: recovery keeps the marker, reports
`recovery_failed` (16) and blocks further updates until an administrator inspects it (fail closed;
review round 2, finding 9). Simulation hook: `--test-inject crash-after:marker`.

`update _recover` only recovers: it takes the update lock (held = a live run that finishes its own
transaction; exit 0), waits while dpkg's frontend lock is held (the journal stays pending, retried),
restores or finishes the journaled transaction, applies its terminal policy, clears the marker, and
never checks a feed or installs anything new. A root `thermo update status`, `apply` or `rollback`
still recovers first as before. While a transaction is pending, the daemon answers a remote `update`
with `busy` ("an interrupted update is being recovered first") and touches the request file, so
the root oneshot recovers before it does anything else; it never says `upToDate` because dpkg
already lists the offered build (review round 1, finding 2).

### Transaction and health check (Linux)

The Windows transaction and journal (`txn::Transaction`, `journal.json` in
`/var/lib/thermo-update`), with Linux effects: there are no app instances to stop (headless);
`install` = `dpkg -i --force-confold <store>/<build>/thermo_….deb` (the package's `postinst` runs
`systemd-sysusers`, `daemon-reload` and `deb-systemd-invoke restart thermo.service`);
`start_service` = `systemctl start thermo.service`. **There is no uninstall** (review round 3): dpkg
installs a lower version directly (its `downgrade` force is on by default; it only warns
"downgrading"), so a rollback, an undo and a recovery are always a plain `dpkg -i` of the retained
package, and the Linux updater never removes the package (`Effects::uninstall_fallback` is false;
the shared transaction's uninstall + reinstall fallback is for MSIs that refuse a downgrade). What
could refuse such a `dpkg -i` is the target package's own `preinst`: Thermo's packages ship none
(`build-deb.sh` refuses to build one; `tests/packaging.rs` checks it and that the upgrade/downgrade
branches of the other scripts succeed). A downgrade target that does ship a `preinst` is refused in
the transaction's package verification — journaled, before dpkg runs — and the run ends `aborted`
(1) with the installed build untouched. Recovery waits while dpkg's frontend lock is held
(apt running). Every phase is durable before the next step; recovery inspects what dpkg reports as
installed, so every step is idempotent.

**Terminal policy.** The journal's terminal record is durable before the policy (quarantine, release,
stale-feed floor) is written. Every later `check`, `apply`, `rollback` and recovery first applies the
last journal's policy again under the policy lock (idempotent; an unprivileged check or the daemon
applies it in memory), so a crash between the two writes or a failed policy write never lets a
failed or rolled-back build be offered again. A policy that cannot be saved is reported in the run
result, and no new transaction starts (exit 1) until it can, so the journal is never replaced while
it is the only evidence (review round 1, finding 3). Simulation hooks: `--test-inject
crash-after:policy`, `--test-inject fail:policy-write`.

**Health check** (default 60 s, `--timeout`): dpkg reports exactly the new `<version>-<build>` as
installed (`ii`); `thermo.service` is `active/running`; `/run/thermo/status.json` comes from the
service's `MainPID`, names the new version and build and is at most 10 s old; the installed keys
file equals the manifest's keys. After the first pass it checks again 3 s later with the same pid (a
crash loop does not pass). A failure undoes the transaction (reinstall the kept previous package,
health-check it) and quarantines the build (exit 13).

### Publishing (Linux, build Mac)

```sh
# on Debian 12 (or CI), from the release commit (clean tree):
ports/installer/linux/build-deb.sh                     # Build/linux/thermo_<v>-<b>_amd64.deb + .receipt.json
# on the build Mac, same commit:
Tools/publish-linux-release.sh --deb thermo_<v>-<b>_amd64.deb   # signs with the Keychain key
Tools/publish-linux-release.sh --deb … --dry-run --key-file <throwaway> --out <dir>
Tools/test-publish-linux-release.sh                    # 20 refusal/acceptance cases, throwaway clone
```

The publisher mirrors the Windows one: clean tree, final semver, version and build strictly greater
than every tag and the Linux feed, a `## [version]` CHANGELOG entry, the file is a Debian package
(`!<arch>` + `debian-binary` 2.0) whose control file is `thermo <version>-<build> amd64`, the
receipt (revision = HEAD, clean, version, build, SHA-256, `minimumGlibc`), manifest keys =
`Config/UpdatePublicKeys.txt` with signer overlap against the previous Linux release, and the Rust
client's own `thermo update _validate-feed` accepts the staged release before anything is written.
It never uploads; it prints the two rsync commands (`linux/releases/` first, `linux/stable.json` last).

### Testing without touching the installation (Linux)

`--simulate --prefix <dir>` (dedicated directory with `.thermo-simulation-root`, not `/`, `$HOME` or
inside a system location): the whole layout lives under `<dir>/sys` — the keys, `update.conf`, the
updater's state and store, the daemon's status file. "dpkg" is `dpkg-deb -x` into `<dir>/sys` plus a
recorded version (maintainer scripts never run), "systemd" is the package's own
`usr/libexec/thermo/thermod --simulate-root <dir>/sys` started detached as the calling user. Hooks
(simulation only): `--test-inject crash-after:<step>|fail:<step>`, `--test-fail-health`.

```sh
Tools/test-update-sim-linux.sh            # on Debian/Ubuntu as a normal user; [<case substring>]
```

`ports/crates/thermo-linux/examples/linux-update-sim.rs` builds synthetic packages with `dpkg-deb`
(their `thermod` is a shell script: healthy, reporting a wrong build, crashing), signs a `file://`
feed with throwaway keys and runs, each in its own root: check codes; the happy path with seeding
the rollback package, a manual rollback (quarantine) and an explicit roll-forward; health failures
(wrong build, crash on start, keys differing from the manifest) → rolled back (13) and quarantined;
refusals before any change (untrusted signer, SHA-256, byte cap, a package whose control file lies, a
Windows manifest; feed missing 14, no keys 15); stale feed (12); no rollback package (refused, then
`--allow-no-rollback`); the update lock (5); the remote request (`upToDate`, `started` + request file,
`disabled`); a crash after every step (journal, stop-apps, install, start, health, commit,
undo-install, undo-start) recovered by `update status`; prefix rules; and a real `apply` as a normal
user (11, nothing changed).

Round 1 cases (`Reports/ports/review-phase4-linux-sol.md`): an update interrupted after `install`
and after `undo-install`, with the new daemon and the new CLI both unable to run, recovered only by
running the recovery service's own `ExecStart` (mapped into the simulation root) once its
conditions hold — the "boot" — and a remote request meanwhile answered `busy`, not
`upToDate`; a crash between the terminal journal and the policy write, after a failed health check
and after a manual rollback, and a failed policy write, each keeping the quarantine; a damaged
retained rollback package repaired from the feed before an unhealthy update that then rolls back
(13); an unreadable, oversized, non-UTF-8 or invalid-valued `update.conf` refusing remote requests,
and `--unattended` honouring `remote-updates = no` while a manual apply still installs. The wrapper
builds the real `thermo` CLI (`THERMO_SIM_CLI`) and installs it into every simulation root, so the
recovery runner is the real binary. Round 2 cases: an orphan marker (crash after it, before the
first journal) cleared by the entry point, corrupt and unreadable journals keeping it; recovery with
an invalid default or `update.conf` feed; the boot cases read the updater's own units generated in
the simulation root's `/etc/systemd/system`. Round 3: a rollback target that ships a `preinst` is
refused, journaled, with dpkg untouched (it replaces round 2's "survives the uninstall fallback"
case: the updater no longer removes the package); a deliberate removal (`rc` and purged) while an
update is pending, after a rollback to an older package, and under update-lock contention, each
staying removed through the registered "boot" entry point and a later apply; a removal during an
update's health check and during a recovery's (with the `prerm`'s cleanup lost, and done meanwhile)
cancelled by that run, with no journal written back and a later reinstall left alone; and the
unfinished dpkg states `iU`, `iF`, `iH` restored. Round 4: a removal racing an install (forward and
recovery, remove and purge) with a test barrier right before the run's "dpkg" (after its state
check; simulation only: `<root>/.thermo-sim-hold-dpkg`) and the harness taking the root's
`lock-frontend` as apt does — install first: the removal must wait, then stays; removal first: the
run waits, then is cancelled without installing. A removal during the update's health check
followed by a reinstall of another build (polled), or of the same build before the next poll, and
during a recovery's health check with another build: each run `cancelled`, the administrator's
build left alone, no journal written back, and nothing on a later status or timer run. (The
simulation's partial-state cases write what a dpkg killed with its run leaves: the unfinished
status and an ownership record without the state after dpkg.)

Found by the simulation: the transaction ignores SIGHUP/SIGINT/SIGTERM and ignored signals survive
`exec`, so a daemon it started could not be stopped by the next restart — the simulated daemon is now
started with default dispositions (`effects::start_sim_daemon` and the driver's initial install),
a daemon that ignores SIGTERM is killed, and a recorded pid is signalled only while its command line
still names that simulation root (pids are recycled). The real daemon is started by systemd and
never inherits them.

Verified for real on the Debian 13 test container (2026-11-13, throwaway keys, `file://` feed under
`/srv/thermo-feed`): a remote `update` from the Mac installed 0.17.1 (120) → 0.18.0 (121) through
`thermo-update.path` in ~12 s (seeded 120, dpkg, health check, commit); `sudo thermo update rollback
--yes` restored 120 and quarantined 121; `sudo thermo update` then refused 121; `--allow-quarantined`
installed it again.
