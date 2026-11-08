#!/bin/zsh
# Local install of a built Thermo.app (Docs/UPDATES.md, "Local install").
#
#   Tools/install-local.sh [<Thermo.app>]
#
# Order, so that a failure can never pair new root helpers with the old app:
#   1. every question first (sudoers rule, `thermo` on PATH), then all prerequisites are checked
#      (signature, files, sudoers rule syntax, sudo usable without a prompt); nothing changes before;
#   2. the app is staged and swapped into place, the replaced copy is kept;
#   3. ONE root step (Tools/install-bootstrap.sh via a single `sudo -n`): helpers through
#      thermo-update-root's journaled store (floor raised to this build), root installer, keys,
#      optional sudoers rule — all-or-nothing, it restores the previous root state itself;
#   4. if the root step fails, the app swap is undone and the previous app is started again;
#   5. LaunchAgent, LaunchServices, `thermo` link.
# Root code is installed in a root-owned directory, never executed from the app bundle.
#
# Environment: THERMO_INSTALL_SUDOERS=1|0 (narrow NOPASSWD rule for thermo-update-root; unset asks on
# a terminal), THERMO_INSTALL_CLI=1|0, THERMO_CLI_DIR, THERMO_HELPER_PREINSTALLED=1 (root step done
# elsewhere, e.g. bootstrap-remote.sh), THERMO_INSTALL_DEFER_START=1.
# THERMO_INSTALL_SIMULATE=<dir> (a directory containing .thermo-simulation-root): installs into
# <dir>/Applications, <dir>/root, <dir>/sudoers.d without sudo, launchd, LaunchServices or process
# kills; THERMO_BOOTSTRAP_FAIL=<root-unavailable|validate|after-helpers|root-files|sudoers> injects a
# failure (simulation only).
set -eu
APP="${1:-${0:A:h:h}/Build/Thermo.app}";APP=${APP:A}
die(){ print -u2 "install-local: $*";exit 1; }
SIM=${THERMO_INSTALL_SIMULATE:-}
if [[ -n $SIM ]];then
 SIM=${SIM:A}
 [[ -f $SIM/.thermo-simulation-root && ! -L $SIM ]] || die "$SIM is not a simulation directory (touch $SIM/.thermo-simulation-root)"
 APPS=$SIM/Applications CACHES=$SIM/Caches LAUNCH_AGENTS=$SIM/LaunchAgents ROOT=$SIM/root
 mkdir -p "$APPS" "$CACHES" "$LAUNCH_AGENTS"
else
 unset THERMO_BOOTSTRAP_FAIL
 APPS=/Applications CACHES=$HOME/Library/Caches/ThermoBuildTests LAUNCH_AGENTS=$HOME/Library/LaunchAgents
 ROOT=/Library/PrivilegedHelperTools/cz.sgdovin.Thermo
fi
DEST=$APPS/Thermo.app LABEL=cz.sgdovin.Thermo
real(){ [[ -n $SIM ]] || "$@"; } # launchd, LaunchServices and process kills only for a real install

# 1. Questions first.
SUDOERS_USER=-
SUDOERS_CHOICE=${THERMO_INSTALL_SUDOERS:-ask}
if [[ $SUDOERS_CHOICE == ask && -t 0 && -t 1 ]];then
 if read -q "?Allow Thermo updates to replace the collector helpers without a password (sudoers rule for thermo-update-root only)? [y/N] ";then SUDOERS_CHOICE=1;else SUDOERS_CHOICE=0;fi;print
fi
[[ $SUDOERS_CHOICE == 1 ]] && SUDOERS_USER=$(id -un)
CLI_CHOICE=${THERMO_INSTALL_CLI:-ask}
if [[ $CLI_CHOICE == ask && -t 0 && -t 1 ]];then
 if read -q "?Install the 'thermo' command on PATH? [y/N] ";then CLI_CHOICE=1;else CLI_CHOICE=0;fi;print
fi

# 2. Prerequisites (nothing changes before all of them pass).
codesign --verify --deep --strict "$APP" || die "$APP: signature invalid"
for f in Helpers/thermo-trace Helpers/thermo-agent Helpers/thermo-update-root Resources/install-collector.sh Resources/install-bootstrap.sh;do
 [[ -f $APP/Contents/$f ]] || die "$APP has no Contents/$f"
done
sha(){ shasum -a 256 "$1" | cut -d ' ' -f1; }
TRACE_HASH=$(sha "$APP/Contents/Helpers/thermo-trace") AGENT_HASH=$(sha "$APP/Contents/Helpers/thermo-agent")
BUILD=$(plutil -extract CFBundleVersion raw -o - "$APP/Contents/Info.plist")
[[ $BUILD == <-> ]] || die "$APP has no numeric CFBundleVersion"
TMPD=$(mktemp -d -t thermo-install)
STAGED=
trap 'rm -rf -- "$TMPD";[[ -n $STAGED ]] && rm -rf -- "$STAGED"' EXIT
KEYS_TMP=$TMPD/update-keys.txt
{ print "# Trusted Thermo update keys, installed by install-local.sh from $APP"
  plutil -extract ThermoUpdatePublicKeys json -o - "$APP/Contents/Info.plist" 2>/dev/null | /usr/bin/python3 -c 'import json,sys;[print(k) for k in json.load(sys.stdin)]' || true; } > "$KEYS_TMP"
if [[ $SUDOERS_USER != - ]];then
 /bin/zsh -f "$APP/Contents/Resources/install-bootstrap.sh" --print-sudoers "$SUDOERS_USER" > "$TMPD/rule" || die "cannot build the sudoers rule for $SUDOERS_USER"
 chmod 0440 "$TMPD/rule";/usr/sbin/visudo -c -q -f "$TMPD/rule" || die "the sudoers rule does not validate"
fi
ROOT_STEP=1;[[ ${THERMO_HELPER_PREINSTALLED:-0} == 1 ]] && ROOT_STEP=0
if (( ROOT_STEP )) && [[ -z $SIM ]];then
 sudo -n true 2>/dev/null || die "sudo needs a password: run 'sudo -v' first, then rerun (nothing was changed)"
fi
STAGED="$APPS/.Thermo-stage-$$.app"
ditto "$APP" "$STAGED" && codesign --verify --deep --strict "$STAGED" || die "cannot stage the app in $APPS (nothing was changed)"

# 3. Swap the app; keep the replaced copy for a rollback.
real launchctl bootout "gui/$(id -u)/$LABEL" 2>/dev/null || true
real pkill -x Thermo 2>/dev/null || true
mkdir -p "$CACHES"
REPLACED=
if [[ -d $DEST ]];then
 rm -rf -- "$CACHES/Thermo-previous.app"
 ditto "$DEST" "$CACHES/Thermo-previous.app"
 REPLACED="$CACHES/Thermo-replaced-$(date +%s)-$$.app"
 mv "$DEST" "$REPLACED"
fi
mv "$STAGED" "$DEST";STAGED=

start_agent(){
 local agent="$LAUNCH_AGENTS/$LABEL.plist"
 mkdir -p "$LAUNCH_AGENTS"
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
 [[ -n $SIM ]] && return 0
 # Terminate only our old extension: WidgetKit can otherwise retain code mapped
 # from the previous app bundle while the configuration UI shows new metadata.
 while IFS= read -r WIDGET_PID;do kill -TERM "$WIDGET_PID" 2>/dev/null || true;done < <(pgrep -f "^$DEST/Contents/PlugIns/ThermoWidgets[.]appex/Contents/MacOS/ThermoWidgets([[:space:]]|$)" || true)
 /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$DEST"
 [[ ${THERMO_INSTALL_DEFER_START:-0} == 1 ]] && return 0
 launchctl enable "gui/$(id -u)/$LABEL"
 # Bootstrap right after bootout can fail once with error 5; retry after a moment.
 launchctl bootstrap "gui/$(id -u)" "$agent" || { sleep 1; launchctl bootstrap "gui/$(id -u)" "$agent"; }
 # RunAtLoad may be deferred by launchd on a headless Mac; explicitly start the
 # job after an installation, then verify it instead of treating registration as launch.
 launchctl kickstart "gui/$(id -u)/$LABEL"
}

# 4. The one root step; on failure undo the app swap (the root step restored its own state).
if (( ROOT_STEP ));then
 ARGS=(--bundle "$APP" --trace-sha $TRACE_HASH --agent-sha $AGENT_HASH --update-root-sha "$(sha "$APP/Contents/Helpers/thermo-update-root")"
       --collector-sha "$(sha "$APP/Contents/Resources/install-collector.sh")" --keys "$KEYS_TMP" --keys-sha "$(sha "$KEYS_TMP")"
       --build $BUILD --uid "$(id -u)" --sudoers-user "$SUDOERS_USER")
 RC=0
 if [[ -n $SIM ]];then
  if [[ ${THERMO_BOOTSTRAP_FAIL:-} == root-unavailable ]];then print -u2 "install-local: injected: root step unavailable (simulation)";RC=1
  else /bin/zsh -f "$APP/Contents/Resources/install-bootstrap.sh" "${ARGS[@]}" --sim "$SIM" || RC=$?
  fi
 else
  sudo -n /bin/zsh -f -c "$(cat "$APP/Contents/Resources/install-bootstrap.sh")" thermo-bootstrap "${ARGS[@]}" || RC=$?
 fi
 if (( RC ));then
  rm -rf -- "$DEST"
  if [[ -n $REPLACED ]];then mv "$REPLACED" "$DEST";start_agent || true;fi
  if (( RC == 4 ));then die "root step failed AND could not restore the previous collector helpers (see above); the previous app is back"
  fi
  die "root step failed (exit $RC); nothing was changed: the previous app and root helpers are back in place"
 fi
 [[ $(sha "$ROOT/thermo-trace") == $TRACE_HASH && $(sha "$ROOT/thermo-agent") == $AGENT_HASH ]] || die "installed helpers do not match $APP"
fi

# 5. LaunchAgent, LaunchServices.
start_agent
codesign --verify --deep --strict "$DEST"

# Bound installer recovery copies to the two most recent replacements.
setopt nullglob
backups=("$CACHES"/Thermo-replaced-*.app(Nom))
if (( ${#backups} > 2 ));then
 for old in "${backups[@]:2}";do rm -rf -- "$old";done
fi

# Optional `thermo` command on PATH (Docs/CLI.md): a symlink to the launcher inside the bundle,
# only into user-writable directories (no sudo). THERMO_CLI_DIR picks the directory.
CLI_TARGET=$DEST/Contents/Resources/thermo
if [[ $CLI_CHOICE == 1 && -x $CLI_TARGET ]];then
 CLI_DONE=0
 DIRS=(${THERMO_CLI_DIR:-} /opt/homebrew/bin /usr/local/bin "$HOME/.local/bin")
 [[ -n $SIM ]] && DIRS=("$SIM/bin") && mkdir -p "$SIM/bin"
 for d in $DIRS;do
  [[ -n $d ]] || continue
  [[ $d == "$HOME/.local/bin" ]] && mkdir -p "$d"
  [[ -d $d && -w $d ]] || continue
  if [[ -e $d/thermo && ! -L $d/thermo ]];then print -u2 "Not replacing $d/thermo (not a symlink)";continue;fi
  ln -sfn "$CLI_TARGET" "$d/thermo";CLI_DONE=1
  print "thermo -> $CLI_TARGET ($d)"
  [[ ":$PATH:" == *":$d:"* ]] || print "Add $d to PATH to use it."
  break
 done
 (( CLI_DONE )) || print -u2 "No user-writable PATH directory found; see Docs/CLI.md."
fi
