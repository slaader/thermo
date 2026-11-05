# Pre-implementation critique: Thermo AddHost/RemoveHost

The overall shape is sound. SSH is used only for bootstrap, steady-state telemetry runs over pinned TLS with a token, nothing secret goes in argv or env, host keys are checked strictly, and there is no automatic RemoteLogin. Below are the concrete problems and some simplifications, roughly by risk.

## 1. Root install TOCTOU (real bug)
The fixed root setup hash-checks `thermo-trace` in `$HOME/Library/Caches/...` and then installs it. That directory is user-writable, so the file can be swapped between the check and the copy. Fix:
- Root copies to a root-owned temp file inside the destination dir: `install -o root -g wheel -m 0755 src /Library/PrivilegedHelperTools/cz.sgdovin.Thermo/.thermo-trace.$$`.
- Hash-verify **that copy**, then `mv -f` it into place atomically.
- The expected SHA256 must come from the client as a validated `[0-9a-f]{64}` argv value. Never read it from a staged file.
- Create the destination dir with `mkdir -p`, then `chown root:wheel` and `chmod 0755`. Refuse if it is a symlink (`[ -L ]`).

## 2. Askpass broker: keep it, simplify the peer check
`proc_pidinfo` PPID plus `proc_pidpath` works, but it is brittle and adds little. Anything that can connect to a 0600 socket inside a 0700 dir already runs as your uid and could attack the app directly, since it is ad-hoc signed and probably not hardened.

Simpler and equivalent:
- 0700 `mkdtemp` dir and 0600 socket.
- `getpeereid` euid check.
- A random 32-byte nonce passed to the helper via env (`THERMO_ASKPASS_NONCE`). The nonce is not the secret.
- **One-shot**: answer once, then unlink and close. Any second request (wrong password, extra keyboard-interactive round) gets an empty or failed reply.

Do **not** match on prompt text. Under keyboard-interactive the server controls the prompt, so the text tells you nothing. The protection comes from strict host-key verification happening before any prompt.

Keep the PID check only if it is already written. Do not use `ssh -f` for this (see 3).

ssh options for the auth run:
- `SSH_ASKPASS_REQUIRE=force`. OpenSSH 8.4+ is fine on current macOS, and `DISPLAY` is not needed.
- `-o BatchMode=no -o NumberOfPasswordPrompts=1`
- `-o PreferredAuthentications=keyboard-interactive,password` when a password was entered, and `publickey` when it is blank.
- ssh runs `closefrom()` at startup, so passing a pipe fd to the helper would not survive. The socket is the right channel.

## 3. ControlMaster: drop `-f` and ControlPersist
Run `ssh -M -N -S <ctl> -o ControlPersist=no ...` as a normal child `Process` without `-f`. Poll `ssh -S <ctl> -O check` until it is ready, or until the process exits with failure.

This gives you:
- The askpass parent is exactly the `Process` pid, with no fork ambiguity.
- Cancel and crash cleanup is just `terminate()` plus `-O exit`.
- No orphaned 60-second master if the app dies.

Use a short path like `/tmp/thermo-<uid>-<rand>/c`, which stays under the 104-byte `sun_path` limit. Later `ssh`/`scp` calls use `-S <ctl> -o ControlMaster=no -o BatchMode=yes`.

## 4. Host key flow
- For keyscan, use `ssh-keyscan -t ed25519 -- host`. Show the SHA256 fingerprint and tell the user how to verify it on the remote Mac: `ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub`.
- On all calls, set `-o HostKeyAlgorithms=ssh-ed25519` so the pinned key type matches.
- Set `-o StrictHostKeyChecking=yes -o UserKnownHostsFile="<app_kh> ~/.ssh/known_hosts"`. ssh accepts multiple files, and they must be quoted as a single `-o` value.
- Set `-o CheckHostIP=no` so IP and name mismatches do not cause surprises.
- Treat a changed key as a hard fail. That is already planned and correct.
- **User `~/.ssh/config`**: the Mini probably relies on it (User, IdentityFile). Don't use `-F none`. Command-line `-o` options take precedence, so set the security-relevant ones explicitly: `StrictHostKeyChecking`, `UserKnownHostsFile`, `PermitLocalCommand=no`, `ForwardAgent=no`, `ClearAllForwardings=yes`. Note that `ProxyCommand` from the user's config would still apply, which is acceptable for a trusted local admin.

## 5. Input validation and quoting
- **Username**: `^[a-z_][a-z0-9_.-]{0,31}$`. Pass it as `-l user`, never as `user@host`.
- **Hostname**: ASCII, `^[A-Za-z0-9.-]+$` with no leading `-`, or a parsed IPv4/IPv6 address. Put `--` before the destination wherever it is supported.
- **Remote command**: ssh joins argv into a single string for the remote shell, so you are inside a shell no matter what. Send exactly:
  `/bin/sh "$HOME/Library/Caches/ThermoInstall/<uuid>/bootstrap.sh" <uuid> <host> <sha256>`
  All values are regex-validated and contain no shell metacharacters. `$HOME` expands remotely, which is intended.
- Upload the script as a file and do not pipe it via `sh -s`, because stdin carries the password.

## 6. Sudo phase
- Remote: `IFS= read -r pw` once, before anything else reads stdin. Then redirect stdin from `/dev/null` for all later commands, so nothing else can consume it.
- Try `sudo -n true` first. If it fails, run `printf '%s\n' "$pw" | sudo -S -k -p '' /bin/sh -c "$ROOT" sh "$helper" "$sha"`. `printf` is a builtin, so the password does not appear in `ps`.
- `unset pw` immediately afterwards.
- A wrong password makes sudo fail with "incorrect password". Map that to the message "account is not admin or password wrong" rather than retrying.
- If the password is blank, use `sudo -n` only, and fail with an actionable message: "helper install needs admin password".
- The login password equals the sudo password only for admin accounts. Say so in the UI.

## 7. Staging and verification
- Use `shasum -a 256` on the remote, against client-supplied hashes for both the zip and the helper.
- `codesign --verify` on an ad-hoc signature only proves self-consistency. The hash check is the real check.
- `ditto -x -k` into the stage, then do an atomic `mv` of the `.app` as the user. That part is fine.
- The `EXIT` trap should `rm -rf` the stage, including the invite, on both success and failure. Delete it on the remote even if the client-side download fails.

## 8. Password memory
`NSSecureTextField.stringValue` produces Swift `String` copies that you cannot reliably zero. Do the best you can:
- Move the value into `[UInt8]` or `Data` once.
- Clear the field and drop references.
- Overwrite the buffer after use.

Don't claim "wiped" anywhere, including docs and the UI.

## 9. Cancellation
One cancel path, run in this order:
1. Set a flag.
2. Terminate the master `Process`.
3. Run `-O exit`.
4. Close and unlink the broker socket.
5. Remove the local temp dir.
6. Best effort: remove the remote stage. Skip this if the master is gone. The remote `EXIT` trap covers it.

If cancel happens mid-sudo, the remote trap must restore the previous service. Make the root step idempotent so a rerun is always safe.

## 10. RemoveHost and revoke
- Revoke-self should authenticate with the token itself and delete only the matching hash, using a constant-time compare. It must be idempotent.
- "Removed locally; remote grant remains until next contact or manual revoke" is acceptable when offline. Consider retrying revoke on the next reachable moment, or not bothering.
- Not stopping the remote collector is correct.

## 11. Smaller items
- The invite filename on the remote must be 0600, inside a 0700 stage directory.
- Validate the downloaded invite size before parsing it.
- The remote GUI stop and restart in the CLI phase is user-visible. Show it in the progress text.
- Replacing the grant for the same UUID is correct. Also cap the total number of grants.

## Recommended simplest safe variant
Keep the design and change four things:
- (a) A one-shot nonce-checked askpass socket, with the PID check optional.
- (b) A non-forking ControlMaster child with `ControlPersist=no`.
- (c) Root copies to a root-owned temp file, hash-checks it, then does an atomic `mv`.
- (d) Password read once remotely, with stdin closed afterwards.

Everything else in the plan is proportionate for a trusted-admin, ad-hoc-signed prototype. I have no objections to the no-blanket-permissions scope.