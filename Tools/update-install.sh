#!/bin/zsh -f
# Thermo detached installer (Docs/UPDATES.md). Shipped inside every bundle as
# Contents/Resources/update-install.sh; `thermo update` copies the NEW bundle's script and starts
# it as its own launchd job (cz.sgdovin.Thermo.updater), so it survives the bootout of the
# cz.sgdovin.Thermo LaunchAgent it replaces.
#
#   update-install.sh install  --app <staged Thermo.app> --prefix <dir> --backup <dir> --updates <dir>
#                              --expected-build N --expected-version V --run-id ID --state <json>
#                              --log <file> [--timeout S] [--keep-pid PID] [--label L] [--simulate]
#   update-install.sh rollback (same options; --expected-* describe the previous copy)
#
# install:  stop agent → keep current app as <backup>/Thermo-previous.app → swap in the staged app
#           → start agent → health check → on failure restore the previous copy automatically.
# rollback: swap <prefix>/Thermo.app and <backup>/Thermo-previous.app (so a second rollback rolls
#           forward again) → restart → health check.
# --simulate never touches launchd, LaunchServices, WidgetKit, running processes or root helpers;
# the health check is then: Info.plist build, code signature and (install) `Thermo version --json`.
# The root helper step (sudo -n) happens in the client before this script starts; only a rollback
# may need to restore the previous helpers, which is attempted with sudo -n and otherwise logged.
set -u
setopt nullglob
MODE=${1:-};shift || true
APP= PREFIX= BACKUP= UPDATES= EXPECTED_BUILD= EXPECTED_VERSION= RUN_ID=manual STATE= LOG=/dev/stderr TIMEOUT=60 KEEP_PID=0 SIMULATE=0 FAIL_HEALTH=0 JOB_LABEL=
while (( $# ));do
 case $1 in
  --app) APP=$2;shift 2;; --prefix) PREFIX=$2;shift 2;; --backup) BACKUP=$2;shift 2;; --updates) UPDATES=$2;shift 2;;
  --expected-build) EXPECTED_BUILD=$2;shift 2;; --expected-version) EXPECTED_VERSION=$2;shift 2;; --run-id) RUN_ID=$2;shift 2;;
  --state) STATE=$2;shift 2;; --log) LOG=$2;shift 2;; --timeout) TIMEOUT=$2;shift 2;; --keep-pid) KEEP_PID=$2;shift 2;;
  --label) JOB_LABEL=$2;shift 2;; --simulate) SIMULATE=1;shift;; --test-fail-health) FAIL_HEALTH=1;shift;;
  *) print -u2 "update-install: unknown argument $1";exit 2;;
 esac
done
[[ $MODE == install || $MODE == rollback ]] || { print -u2 "usage: update-install.sh install|rollback ...";exit 2; }
[[ -n $PREFIX && -n $BACKUP && -n $UPDATES && -n $STATE && $EXPECTED_BUILD == <-> ]] || { print -u2 "update-install: missing arguments";exit 2; }
(( SIMULATE )) || FAIL_HEALTH=0
LABEL=cz.sgdovin.Thermo
UIDN=$(id -u)
DEST="$PREFIX/Thermo.app"
PREVIOUS="$BACKUP/Thermo-previous.app"
HELPERS=/Library/PrivilegedHelperTools/cz.sgdovin.Thermo
FROM_BUILD=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleVersion' "$DEST/Contents/Info.plist" 2>/dev/null || print 0)

log(){ print -r -- "$(date '+%Y-%m-%dT%H:%M:%S%z') [installer $RUN_ID] $*" >> "$LOG"; }
json(){ local s=${1//\\/\\\\};s=${s//\"/\\\"};s=${s//$'\n'/ };print -rn -- "\"$s\""; }
state(){ # state <result> <message>
 local tmp="$STATE.tmp.$$"
 print -r -- "{\"runId\":$(json $RUN_ID),\"mode\":$(json $MODE),\"result\":$(json $1),\"from\":$FROM_BUILD,\"to\":$EXPECTED_BUILD,\"version\":$(json $EXPECTED_VERSION),\"simulate\":$([[ $SIMULATE == 1 ]] && print true || print false),\"message\":$(json $2),\"at\":$(json "$(date -u +%Y-%m-%dT%H:%M:%SZ)")}" > "$tmp" && mv -f "$tmp" "$STATE"
 log "state=$1 $2"
}
plist_build(){ /usr/libexec/PlistBuddy -c 'Print :CFBundleVersion' "$1/Contents/Info.plist" 2>/dev/null; }
sha(){ shasum -a 256 "$1" 2>/dev/null | cut -d ' ' -f1; }

stop_agent(){
 (( SIMULATE )) && { log "simulate: skip launchctl bootout / process stop";return 0; }
 launchctl bootout "gui/$UIDN/$LABEL" 2>/dev/null || true
 # Other Thermo GUI instances (not the waiting CLI client) must not keep the old bundle mapped.
 local pid
 for pid in $(pgrep -x Thermo 2>/dev/null);do [[ $pid == $KEEP_PID ]] || kill -TERM $pid 2>/dev/null || true;done
 for _ in {1..20};do pgrep -x Thermo | grep -qvx "$KEEP_PID" || break;sleep 0.25;done
}
start_agent(){
 (( SIMULATE )) && { log "simulate: skip WidgetKit, LaunchServices and launchctl";return 0; }
 local pid
 while IFS= read -r pid;do kill -TERM "$pid" 2>/dev/null || true;done < <(pgrep -f "^$DEST/Contents/PlugIns/ThermoWidgets[.]appex/Contents/MacOS/ThermoWidgets([[:space:]]|$)" || true)
 local agent="$HOME/Library/LaunchAgents/$LABEL.plist"
 if [[ ! -f $agent ]];then
  mkdir -p "$HOME/Library/LaunchAgents"
  cat > "$agent" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>$LABEL</string>
<key>ProgramArguments</key><array><string>$DEST/Contents/MacOS/Thermo</string><string>--background</string><string>--no-widgets</string></array>
<key>RunAtLoad</key><true/>
<key>KeepAlive</key><false/>
<key>ProcessType</key><string>Interactive</string>
<key>LimitLoadToSessionType</key><string>Aqua</string>
</dict></plist>
PLIST
  chmod 600 "$agent"
 fi
 /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$DEST" 2>/dev/null || true
 launchctl enable "gui/$UIDN/$LABEL" 2>/dev/null || true
 launchctl bootstrap "gui/$UIDN" "$agent" 2>/dev/null || { sleep 1;launchctl bootstrap "gui/$UIDN" "$agent" 2>/dev/null || true; }
 launchctl kickstart "gui/$UIDN/$LABEL" 2>/dev/null || true
}
# health <expected build> <run the binary's `version --json`: 0|1>
health(){
 local want=$1 exec_check=$2 got
 got=$(plist_build "$DEST")
 [[ $got == $want ]] || { log "health: Info.plist build $got != $want";return 1; }
 codesign --verify --deep --strict "$DEST" 2>>"$LOG" || { log "health: codesign --verify failed";return 1; }
 if (( exec_check ));then
  local out
  out=$("$DEST/Contents/MacOS/Thermo" version --json 2>>"$LOG") || { log "health: version command failed";return 1; }
  [[ $out == *"\"build\" : $want"* || $out == *"\"build\":$want"* ]] || { log "health: binary reports $out";return 1; }
 fi
 (( FAIL_HEALTH )) && { log "health: failure injected (--test-fail-health)";return 1; }
 (( SIMULATE )) && return 0
 local deadline=$(( SECONDS + TIMEOUT )) pid= program=
 while (( SECONDS < deadline ));do
  local info
  info=$(launchctl print "gui/$UIDN/$LABEL" 2>/dev/null) || info=
  if [[ $info == *"state = running"* ]];then
   pid=${${(M)${(f)info}:#*pid = *}##*pid = }
   pid=${pid%%[^0-9]*}
   [[ -n $pid ]] && break
  fi
  sleep 0.5
 done
 [[ -n $pid ]] || { log "health: agent not running within ${TIMEOUT}s";return 1; }
 program=$(ps -o comm= -p "$pid" 2>/dev/null)
 [[ $program == "$DEST/Contents/MacOS/Thermo" ]] || { log "health: agent pid $pid runs '$program'";return 1; }
 sleep 5 # must survive start-up (instance lock, config load, sensors)
 kill -0 "$pid" 2>/dev/null || { log "health: agent pid $pid exited during start-up";return 1; }
 log "health: build $want, agent pid $pid running"
 return 0
}
# Root helpers must match the app that ends up installed (rollback only; install did it up front).
restore_helpers(){
 local app=$1
 (( SIMULATE )) && return 0
 local th=$(sha "$app/Contents/Helpers/thermo-trace") ah=$(sha "$app/Contents/Helpers/thermo-agent")
 [[ $(sha $HELPERS/thermo-trace) == $th && $(sha $HELPERS/thermo-agent) == $ah ]] && return 0
 if sudo -n /bin/zsh -f -c "$(cat "$app/Contents/Resources/install-collector.sh")" thermo-collector "$app/Contents/Helpers/thermo-trace" "$th" "$app/Contents/Helpers/thermo-agent" "$ah" "$UIDN" >>"$LOG" 2>&1;then
  log "helpers restored for $(plist_build "$app")";return 0
 fi
 HELPER_HINT="collector helpers differ; run: sudo /bin/zsh -f '$app/Contents/Resources/install-collector.sh' '$app/Contents/Helpers/thermo-trace' $th '$app/Contents/Helpers/thermo-agent' $ah $UIDN"
 log "$HELPER_HINT";return 1
}
HELPER_HINT=

mkdir -p "$BACKUP" "$UPDATES"
state running "$MODE started"
log "$MODE: prefix=$PREFIX from=$FROM_BUILD to=$EXPECTED_BUILD simulate=$SIMULATE"

if [[ $MODE == install ]];then
 [[ -d $APP ]] || { state failed "staged app missing: $APP";exit 1; }
 [[ $(plist_build "$APP") == $EXPECTED_BUILD ]] || { state failed "staged app is not build $EXPECTED_BUILD";exit 1; }
 codesign --verify --deep --strict "$APP" 2>>"$LOG" || { state failed "staged app signature invalid";exit 1; }
 STAGE="$PREFIX/.Thermo-stage-$$.app"
 rm -rf -- "$STAGE"
 ditto "$APP" "$STAGE" && codesign --verify --deep --strict "$STAGE" 2>>"$LOG" || { rm -rf -- "$STAGE";state failed "could not stage into $PREFIX";exit 1; }
 stop_agent
 HAD_PREVIOUS=0
 if [[ -d $DEST ]];then
  rm -rf -- "$PREVIOUS"
  mv "$DEST" "$PREVIOUS" || { start_agent;state failed "could not move the current app aside";exit 1; }
  HAD_PREVIOUS=1
 fi
 mv "$STAGE" "$DEST" || { [[ $HAD_PREVIOUS == 1 ]] && mv "$PREVIOUS" "$DEST";start_agent;state failed "could not move the new app into place";exit 1; }
 log "swapped: $DEST is build $(plist_build "$DEST"); previous kept at $PREVIOUS"
 start_agent
 if health "$EXPECTED_BUILD" 1;then
  # Keep the staged download only for the installed build.
  for d in "$UPDATES"/<->(/);do [[ ${d:t} == $EXPECTED_BUILD ]] || rm -rf -- "$d";done
  rm -f -- "$UPDATES"/update-install-*.sh(.mmin+60)
  state installed "build $EXPECTED_BUILD ($EXPECTED_VERSION) installed and healthy"
  exit 0
 fi
 # Automatic rollback.
 log "install failed health check; rolling back"
 FAIL_HEALTH=0
 if [[ $HAD_PREVIOUS != 1 ]];then state failed "new build unhealthy and there is no previous copy";exit 1;fi
 PREV_BUILD=$(plist_build "$PREVIOUS")
 stop_agent
 FAILED="$UPDATES/failed-$EXPECTED_BUILD-$(date +%s).app"
 mv "$DEST" "$FAILED"
 mv "$PREVIOUS" "$DEST"
 restore_helpers "$DEST" || true
 start_agent
 if health "$PREV_BUILD" 0;then
  state rolled_back "build $EXPECTED_BUILD failed its health check; restored build $PREV_BUILD (failed copy: $FAILED)${HELPER_HINT:+; $HELPER_HINT}"
  exit 3
 fi
 state rollback_failed "build $EXPECTED_BUILD failed and the restored build $PREV_BUILD is not healthy either; see $LOG"
 exit 4
fi

# rollback: swap current and previous.
[[ -d $PREVIOUS ]] || { state failed "no previous copy at $PREVIOUS";exit 1; }
[[ $(plist_build "$PREVIOUS") == $EXPECTED_BUILD ]] || { state failed "previous copy is not build $EXPECTED_BUILD";exit 1; }
codesign --verify --deep --strict "$PREVIOUS" 2>>"$LOG" || { state failed "previous copy signature invalid";exit 1; }
stop_agent
SWAP="$BACKUP/.Thermo-swap-$$.app"
rm -rf -- "$SWAP"
[[ -d $DEST ]] && mv "$DEST" "$SWAP"
mv "$PREVIOUS" "$DEST"
[[ -d $SWAP ]] && mv "$SWAP" "$PREVIOUS"
restore_helpers "$DEST" || true
start_agent
if health "$EXPECTED_BUILD" 0;then
 state restored "restored build $EXPECTED_BUILD; build $FROM_BUILD kept at $PREVIOUS (rollback again to return)${HELPER_HINT:+; $HELPER_HINT}"
 exit 0
fi
state failed "restored build $EXPECTED_BUILD is not healthy; see $LOG"
exit 1
