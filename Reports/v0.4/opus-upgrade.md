**No remaining material blocker (no P0/P1).**

The fixes address the race:

- **Bootout wait:** `OLD_PID` is captured before bootout and polled for up to 6s before the moves and bootstrap. The old agent's worst case is a 3s child wait plus SIGKILL, and launchd's `ExitTimeOut` is 5s, so 6s covers it. If the process is still alive, the script fails closed with exit 43.
- **Inode-guarded unlink:** Comparing `st_dev` and `st_ino` against the bound socket stops an old process from deleting the new daemon's socket. The `run/` directory is root-owned 755, so there is no window for an attacker to swap the path between `bind` and `lstat`.

Minor items, all optional:

1. **zsh dependency:** The script relies on zsh-only features (`<->`, `{1..60}`, `setopt`, `:t:r`, `ZERR`). Make sure the shebang or invocation is explicitly `/bin/zsh`. Under `sh` it would misparse silently.
2. **Plain `kickstart` after `bootstrap`:** This is redundant because `RunAtLoad` already starts the job. If it ever returns non-zero, `ZERR` would turn a successful install into exit 43. Consider adding `|| true`.
3. **PID reuse during the 6s wait:** In theory a reused PID could cause a false exit 43. This is negligible in practice and fails safe.
4. **`kickstart -k` on other users' agents:** This kills any active sessions they have. That is acceptable, but worth documenting.

Ship it.