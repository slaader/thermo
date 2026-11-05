#!/bin/zsh -f
set -eu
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
[ ! -L /Library/PrivilegedHelperTools ] && [ ! -L "$ROOT" ] && [ ! -L "$SOCKETS" ] || exit 2
for MODE in trace power;do [ ! -L "/Library/LaunchDaemons/cz.sgdovin.Thermo.$MODE.$TARGET_UID.plist" ] || exit 2;done
mkdir -p "$ROOT" "$SOCKETS"
chown root:wheel "$ROOT" "$SOCKETS"
chmod -N "$ROOT" "$SOCKETS" 2>/dev/null || true
chmod 755 "$ROOT" "$SOCKETS"
# Preserve the preceding installation until both services are ready.
BACKUP=$(mktemp -d "$ROOT/.rollback.XXXXXXXX")
chmod 700 "$BACKUP"
COMMITTED=0
CHANGED=0
cleanup(){
 local RESULT=$?
 trap - ZERR
 set +e
 if (( !COMMITTED && CHANGED ));then
  for MODE in trace power;do
   local LABEL=cz.sgdovin.Thermo.$MODE.$TARGET_UID
   local PID=$(launchctl print "system/$LABEL" 2>/dev/null | /usr/bin/awk '/^[[:space:]]*pid = /{print $3;exit}')
   launchctl bootout "system/$LABEL" >/dev/null 2>&1
   if [[ "$PID" == <-> ]];then for attempt in {1..60};do kill -0 "$PID" 2>/dev/null || break;sleep 0.1;done;fi
  done
  rm -f "$SOCKETS/$TARGET_UID.sock" "$SOCKETS/$TARGET_UID-power.sock"
  for NAME in thermo-trace thermo-agent;do
   if [[ -f "$BACKUP/$NAME" ]];then mv -f "$BACKUP/$NAME" "$ROOT/$NAME";else rm -f "$ROOT/$NAME";fi
  done
  for MODE in trace power;do
   local LABEL=cz.sgdovin.Thermo.$MODE.$TARGET_UID
   if [[ -f "$BACKUP/$MODE.plist" ]];then mv -f "$BACKUP/$MODE.plist" "/Library/LaunchDaemons/$LABEL.plist";else rm -f "/Library/LaunchDaemons/$LABEL.plist";fi
   if [[ -f "$BACKUP/$MODE.disabled" ]];then launchctl disable "system/$LABEL" >/dev/null 2>&1;else launchctl enable "system/$LABEL" >/dev/null 2>&1;fi
   if [[ -f "$BACKUP/$MODE.loaded" ]];then launchctl bootstrap system "/Library/LaunchDaemons/$LABEL.plist" >/dev/null 2>&1;fi
  done
 fi
 rm -f -- "${TRACE_TMP:-}" "${AGENT_TMP:-}" "${PLIST_TMP:-}"
 rm -rf -- "$BACKUP"
 return $RESULT
}
trap cleanup EXIT
for NAME in thermo-trace thermo-agent;do
 [ ! -L "$ROOT/$NAME" ] || exit 2
 if [[ -f "$ROOT/$NAME" ]];then cp -p "$ROOT/$NAME" "$BACKUP/$NAME";fi
done
for MODE in trace power;do
 LABEL=cz.sgdovin.Thermo.$MODE.$TARGET_UID
 if [[ -f "/Library/LaunchDaemons/$LABEL.plist" ]];then cp -p "/Library/LaunchDaemons/$LABEL.plist" "$BACKUP/$MODE.plist";fi
 if launchctl print "system/$LABEL" >/dev/null 2>&1;then touch "$BACKUP/$MODE.loaded";fi
 if launchctl print-disabled system | /usr/bin/awk -v key="\"$LABEL\"" 'index($0,key) && $NF=="true"{found=1} END{exit !found}';then touch "$BACKUP/$MODE.disabled";fi
done

TRACE_TMP=$(mktemp "$ROOT/.trace.XXXXXXXX")
AGENT_TMP=$(mktemp "$ROOT/.agent.XXXXXXXX")
/usr/bin/install -o root -g wheel -m 600 "$HELPER" "$TRACE_TMP"
/usr/bin/install -o root -g wheel -m 600 "$AGENT" "$AGENT_TMP"
[ "$(shasum -a 256 "$TRACE_TMP" | cut -d ' ' -f1)" = "$EXPECTED_HELPER" ] || exit 2
[ "$(shasum -a 256 "$AGENT_TMP" | cut -d ' ' -f1)" = "$EXPECTED_AGENT" ] || exit 2
/usr/bin/codesign --verify --strict "$TRACE_TMP"
/usr/bin/codesign --verify --strict "$AGENT_TMP"
# Both modes use the same root-owned binary. Wait for both old processes.
CHANGED=1
for MODE in trace power;do
 LABEL=cz.sgdovin.Thermo.$MODE.$TARGET_UID
 OLD_PID=$(launchctl print "system/$LABEL" 2>/dev/null | /usr/bin/awk '/^[[:space:]]*pid = /{print $3;exit}')
 launchctl bootout "system/$LABEL" >/dev/null 2>&1 || true
 if [[ "$OLD_PID" == <-> ]] && (( OLD_PID>1 ));then
  for attempt in {1..60};do kill -0 "$OLD_PID" 2>/dev/null || break;sleep 0.1;done
  if kill -0 "$OLD_PID" 2>/dev/null;then exit 43;fi
 fi
done
rm -f "$SOCKETS/$TARGET_UID.sock" "$SOCKETS/$TARGET_UID-power.sock"
chmod 755 "$TRACE_TMP" "$AGENT_TMP"
mv -f "$TRACE_TMP" "$ROOT/thermo-trace"
mv -f "$AGENT_TMP" "$ROOT/thermo-agent"
for MODE in trace power;do
 LABEL=cz.sgdovin.Thermo.$MODE.$TARGET_UID
 PLIST=/Library/LaunchDaemons/$LABEL.plist
 PLIST_TMP=$(mktemp /Library/LaunchDaemons/.thermo.XXXXXXXX)
 EXTRA=''
 if [[ "$MODE" == power ]];then EXTRA='<string>--power</string>';fi
 cat > "$PLIST_TMP" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>$LABEL</string>
<key>ProgramArguments</key><array><string>$ROOT/thermo-agent</string><string>--uid</string><string>$TARGET_UID</string>$EXTRA</array>
<key>RunAtLoad</key><true/><key>KeepAlive</key><true/>
<key>AbandonProcessGroup</key><false/>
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
done
for attempt in {1..50};do
 if [[ -S "$SOCKETS/$TARGET_UID.sock" && -S "$SOCKETS/$TARGET_UID-power.sock" ]] && [[ "$(stat -f '%u:%Lp' "$SOCKETS/$TARGET_UID.sock")" == "$TARGET_UID:600" && "$(stat -f '%u:%Lp' "$SOCKETS/$TARGET_UID-power.sock")" == "$TARGET_UID:600" ]];then
  TRACE_PID=$(launchctl print "system/cz.sgdovin.Thermo.trace.$TARGET_UID" 2>/dev/null | /usr/bin/awk '/^[[:space:]]*pid = /{print $3;exit}')
  POWER_PID=$(launchctl print "system/cz.sgdovin.Thermo.power.$TARGET_UID" 2>/dev/null | /usr/bin/awk '/^[[:space:]]*pid = /{print $3;exit}')
  if [[ "$TRACE_PID" == <-> && "$POWER_PID" == <-> ]] && kill -0 "$TRACE_PID" 2>/dev/null && kill -0 "$POWER_PID" 2>/dev/null;then
   COMMITTED=1
setopt nullglob
for other in /Library/LaunchDaemons/cz.sgdovin.Thermo.{trace,power}.*.plist;do
 other_label=${other:t:r}
 [[ "$other_label" == cz.sgdovin.Thermo.trace.$TARGET_UID || "$other_label" == cz.sgdovin.Thermo.power.$TARGET_UID ]] && continue
 launchctl kickstart -k "system/$other_label" >/dev/null 2>&1 || true
done
   exit 0
  fi
 fi
 sleep 0.1
done
exit 43
