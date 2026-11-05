# Pre-implementation review: root collector agent

The design is sound overall: fixed exec target, UID-pinned socket, no RPC, and no sudoers changes. There are two blocking issues, plus one simplification I recommend.

## Blocking issues

**1. Per-UID jobs conflict with an exclusive kernel trace facility.**
If thermo-trace uses ktrace/kdebug or a similar private tracing ABI, only one tracer can own it system-wide. With two authorized UIDs, the second job's child will either fail or disturb the first one's trace. That contradicts "never resets tracing for other users." Pick one of these before coding:
- **(a) One shared daemon (recommended).** It would allow a root-owned list of numeric UIDs, use one socket per UID, and run at most one active child globally. A second client gets a clear "busy" status at the socket.
- **(b) Per-UID jobs with a global lock.** Before exec, take an `flock` on `/var/run/cz.sgdovin.Thermo/trace.lock`. A losing child exits with a distinct code, and the GUI shows "collector in use."

Also confirm that the 25.6/27.2 ABI guard fails closed, meaning it exits without touching trace state, on any other OS build.

**2. Root telemetry scope for UID 501.**
Any process running as 501 can read the stream, not just Thermo.app. That matches the current sudo-n exposure, so it is not a regression. However, if thermo-trace reports other users' processes, it is root-level visibility granted to 501, and the install consent text should say so. Without a Team ID, a code-signature check of the peer through `LOCAL_PEERTOKEN` is weak (ad-hoc signatures can be forged), so don't rely on it. Treat UID as the trust boundary and document that.

## Recommended simplification: launchd socket activation

Declare the socket in the plist instead of binding it yourself:

```xml
<key>Sockets</key><dict><key>Listener</key><dict>
  <key>SockPathName</key><string>/var/run/cz.sgdovin.Thermo/501.sock</string>
  <key>SockPathMode</key><integer>384</integer>   <!-- 0600 -->
  <key>SockPathOwner</key><integer>501</integer>
</dict></dict>
```

The agent then calls `launch_activate_socket("Listener")`, accepts one connection, and runs the child. It exits when the child ends. Benefits:
- Zero idle footprint, instead of the ~1 MB idle daemon.
- No `RunAtLoad` and no `KeepAlive`.
- No unlink/bind/chown race on the socket path.
- launchd re-listens automatically after the agent exits.

Before relying on it, verify on 27.2 that `SockPathOwner` is still honored. If it isn't, keep your manual bind with this sequence: `umask(077)`, then unlink only if `lstat` shows a socket, then bind, then `fchown`.

## Smaller must-fix items

- **SIGPIPE.** Set `SO_NOSIGPIPE` on the accepted socket, or have the child ignore SIGPIPE and treat `EPIPE` as a clean exit. The Quit path depends on this.
- **Stdout buffering.** Use `--binary` with explicit `write()` or `fflush` per frame. Otherwise libc's full buffering on a socket will stall frames.
- **Pin the child's hash.** Validate the thermo-trace SHA-256 at each spawn against a constant compiled into the agent, not only ownership and mode. It is cheap and closes a root-owned-but-replaced binary gap.
- **sudo -S.** Use `sudo -S -p '' -k` and feed the password on stdin only. Never put it in argv or env. Check exit status and give a distinct message for "not an admin." The admin account may differ from the target UID, so resolve the UID with `id -u <user>` on the remote host and pass it explicitly.
- **Background Items notification.** macOS shows a "Background item added" notice for legacy LaunchDaemons. It is harmless, but mention it in the consent UI. `SMAppService.daemon` is not a viable alternative here: it requires interactive approval in System Settings on the remote Mac, and headless setup cannot provide it.
- **Uninstall/upgrade path.** Do `launchctl bootout system/<label>`, then remove the plist and binaries. Upgrade means bootout, atomic replace, then bootstrap. Ship this with the installer, not later.
- **Validate the plist file itself.** Before bootstrap, check that it is root:wheel 0644 and not a symlink, using the same checks as for the binaries.
- **Keep the dev-only fallback opt-in.** Gate the sudo-n fallback behind a debug setting so release builds never silently use it.

## Public alternatives without an Apple Team

None are simpler than this.
- **Narrow sudoers drop-in:** smallest code, but you've excluded sudoers changes.
- **SMAppService:** blocked by the approval requirement above.
- **Privileged XPC / SMJobBless:** needs a Team ID.

Your socket-plus-fixed-exec design, with launchd socket activation, is the right minimal shape. Once you choose between options 1a and 1b, I can start on the C agent.