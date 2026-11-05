set -eu
TASK=$1
CLIENT=$2
HOST=$3
ZIP_SHA=$4
TRACE_SHA=$5
AGENT_SHA=$6
case "$TASK$CLIENT" in *[!a-fA-F0-9-]*) exit 2;; esac
[ ${#TASK} -eq 36 ] && [ ${#CLIENT} -eq 36 ] || exit 2
case "$HOST" in ''|-*|*[!a-zA-Z0-9.:-]*) exit 2;; esac
case "$ZIP_SHA$TRACE_SHA$AGENT_SHA" in *[!0-9a-f]*) exit 2;; esac
[ ${#ZIP_SHA} -eq 64 ] && [ ${#TRACE_SHA} -eq 64 ] && [ ${#AGENT_SHA} -eq 64 ] || exit 2
IFS= read -r pw || pw=''
exec < /dev/null
STAGE="$HOME/Library/Caches/ThermoInstall/$TASK"
APP="$STAGE/Thermo.app"
UID_NUMBER=$(id -u)
restore(){
 unset pw
 if [ -f "$HOME/Library/LaunchAgents/cz.sgdovin.Thermo.plist" ];then
  launchctl bootstrap "gui/$UID_NUMBER" "$HOME/Library/LaunchAgents/cz.sgdovin.Thermo.plist" >/dev/null 2>&1 || true
  launchctl kickstart "gui/$UID_NUMBER/cz.sgdovin.Thermo" >/dev/null 2>&1 || true
 fi
 rm -rf "$STAGE"
}
trap restore EXIT
[ -d "$STAGE" ] && [ ! -L "$STAGE" ] || exit 2
chmod 700 "$STAGE"
[ "$(shasum -a 256 "$STAGE/Thermo.zip" | cut -d ' ' -f1)" = "$ZIP_SHA" ] || exit 2
ditto -x -k "$STAGE/Thermo.zip" "$STAGE"
codesign --verify --deep --strict "$APP"
ROOT_BODY=$(cat <<'THERMO_ROOT_END'
@@ROOT_INSTALLER@@
THERMO_ROOT_END
)
if sudo -n true >/dev/null 2>&1;then
 sudo -n /bin/zsh -f -c "$ROOT_BODY" thermo-collector "$APP/Contents/Helpers/thermo-trace" "$TRACE_SHA" "$APP/Contents/Helpers/thermo-agent" "$AGENT_SHA" "$UID_NUMBER" >&2
elif [ -n "$pw" ];then
 if printf '%s\n' "$pw" | sudo -S -k -p '' /bin/zsh -f -c "$ROOT_BODY" thermo-collector "$APP/Contents/Helpers/thermo-trace" "$TRACE_SHA" "$APP/Contents/Helpers/thermo-agent" "$AGENT_SHA" "$UID_NUMBER" >&2;then :;else
  root_result=$?
  [ "$root_result" -eq 1 ] && exit 42
  exit "$root_result"
 fi
else
 exit 42
fi
unset pw
THERMO_HELPER_PREINSTALLED=1 THERMO_INSTALL_DEFER_START=1 /bin/zsh "$APP/Contents/Resources/install-local.sh" "$APP" >&2
/Applications/Thermo.app/Contents/MacOS/Thermo --enable-sharing
/Applications/Thermo.app/Contents/MacOS/Thermo --export-invite "$STAGE/invite.json" --hostname "$HOST" --client-id "$CLIENT"
chmod 600 "$STAGE/invite.json"
# stdout is an encrypted SSH response consumed in memory by Thermo, never a log.
cat "$STAGE/invite.json"
