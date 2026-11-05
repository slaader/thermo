set -eu
# Distinguish installer failure from sudo authentication failure.
trap 'exit 43' ZERR
HELPER=$1
EXPECTED_HELPER=$2
AGENT=$3
EXPECTED_AGENT=$4
TARGET_UID=$5
case "$EXPECTED_HELPER$EXPECTED_AGENT" in *[!0-9a-f]*) exit 2;; esac
[ ${#EXPECTED_HELPER} -eq 64 ] && [ ${#EXPECTED_AGENT} -eq 64 ] || exit 2
case "$TARGET_UID" in ''|*[!0-9]*) exit 2;; esac
[ "$TARGET_UID" -ge 500 ] && [ "$TARGET_UID" -le 2147483647 ] && [ "${SUDO_UID:-0}" -eq "$TARGET_UID" ] || exit 2
ROOT=/Library/PrivilegedHelperTools/cz.sgdovin.Thermo
SOCKETS=$ROOT/run
LABEL=cz.sgdovin.Thermo.trace.$TARGET_UID
PLIST=/Library/LaunchDaemons/$LABEL.plist
[ ! -L /Library/PrivilegedHelperTools ] && [ ! -L "$ROOT" ] && [ ! -L "$SOCKETS" ] && [ ! -L "$PLIST" ] || exit 2
mkdir -p "$ROOT" "$SOCKETS"
chown root:wheel "$ROOT" "$SOCKETS"
chmod -N "$ROOT" "$SOCKETS" 2>/dev/null || true
chmod 755 "$ROOT" "$SOCKETS"
trap 'rm -f -- "${TRACE_TMP:-}" "${AGENT_TMP:-}" "${PLIST_TMP:-}"' EXIT
TRACE_TMP=$(mktemp "$ROOT/.trace.XXXXXXXX")
AGENT_TMP=$(mktemp "$ROOT/.agent.XXXXXXXX")
PLIST_TMP=$(mktemp /Library/LaunchDaemons/.thermo.XXXXXXXX)
# Keep copies private until they match the client-supplied digests. A swapped
# source symlink must never make privileged file contents readable as a temp file.
/usr/bin/install -o root -g wheel -m 600 "$HELPER" "$TRACE_TMP"
/usr/bin/install -o root -g wheel -m 600 "$AGENT" "$AGENT_TMP"
[ "$(shasum -a 256 "$TRACE_TMP" | cut -d ' ' -f1)" = "$EXPECTED_HELPER" ] || exit 2
[ "$(shasum -a 256 "$AGENT_TMP" | cut -d ' ' -f1)" = "$EXPECTED_AGENT" ] || exit 2
/usr/bin/codesign --verify --strict "$TRACE_TMP"
/usr/bin/codesign --verify --strict "$AGENT_TMP"
OLD_PID=$(launchctl print "system/$LABEL" 2>/dev/null | /usr/bin/awk '/^[[:space:]]*pid = /{print $3;exit}')
launchctl bootout "system/$LABEL" >/dev/null 2>&1 || true
# bootout removes the job before its process necessarily finishes cleanup.
# Let the old daemon release ktrace and its socket before replacing the job.
if [[ "$OLD_PID" == <-> ]] && (( OLD_PID>1 ));then
 for attempt in {1..60};do
  kill -0 "$OLD_PID" 2>/dev/null || break
  sleep 0.1
 done
 if kill -0 "$OLD_PID" 2>/dev/null;then exit 43;fi
fi
chmod 755 "$TRACE_TMP" "$AGENT_TMP"
mv -f "$TRACE_TMP" "$ROOT/thermo-trace"
mv -f "$AGENT_TMP" "$ROOT/thermo-agent"
cat > "$PLIST_TMP" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>$LABEL</string>
<key>ProgramArguments</key><array><string>$ROOT/thermo-agent</string><string>--uid</string><string>$TARGET_UID</string></array>
<key>RunAtLoad</key><true/><key>KeepAlive</key><true/>
<key>ThrottleInterval</key><integer>5</integer>
<key>ExitTimeOut</key><integer>5</integer>
</dict></plist>
PLIST
chown root:wheel "$PLIST_TMP";chmod 644 "$PLIST_TMP"
plutil -lint "$PLIST_TMP" >/dev/null
mv -f "$PLIST_TMP" "$PLIST"
[ "$(stat -f '%u:%Lp' "$PLIST")" = '0:644' ] && [ ! -L "$PLIST" ] || exit 2
launchctl enable "system/$LABEL"
launchctl bootstrap system "$PLIST"
launchctl kickstart "system/$LABEL" >/dev/null 2>&1 || true

# Shared binaries changed; refresh every already installed per-user agent.
setopt nullglob
for other in /Library/LaunchDaemons/cz.sgdovin.Thermo.trace.*.plist;do
 other_label=${other:t:r}
 [[ "$other_label" == "$LABEL" ]] && continue
 launchctl kickstart -k "system/$other_label" >/dev/null 2>&1 || true
done

# Confirm that the service actually bound the authorized user's socket.
for attempt in {1..50};do
 if [[ -S "$SOCKETS/$TARGET_UID.sock" ]] && [[ "$(stat -f '%u:%Lp' "$SOCKETS/$TARGET_UID.sock")" == "$TARGET_UID:600" ]];then exit 0;fi
 sleep 0.1
done
exit 43
