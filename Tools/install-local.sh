#!/bin/zsh
set -eu
APP="${1:-${0:A:h:h}/Build/Thermo.app}"
codesign --verify --deep --strict "$APP"
# Root code is installed in a root-owned directory, never executed from an
# administrator-writable application bundle. This does not alter sudo policy.
TRACE_HASH=$(shasum -a 256 "$APP/Contents/Helpers/thermo-trace" | cut -d ' ' -f1)
AGENT_HASH=$(shasum -a 256 "$APP/Contents/Helpers/thermo-agent" | cut -d ' ' -f1)
if [[ "${THERMO_HELPER_PREINSTALLED:-0}" != 1 ]];then
 ROOT_BODY=$(cat "$APP/Contents/Resources/install-collector.sh")
 sudo -n /bin/zsh -f -c "$ROOT_BODY" thermo-collector "$APP/Contents/Helpers/thermo-trace" "$TRACE_HASH" "$APP/Contents/Helpers/thermo-agent" "$AGENT_HASH" "$(id -u)"
 # Root-owned update installer + trusted update keys + root copy of install-collector.sh
 # (Docs/UPDATES.md, "Root installer"). Updates only ever run this fixed root-owned binary.
 if [[ -x "$APP/Contents/Helpers/thermo-update-root" ]];then
  KEYS_TMP=$(mktemp -t thermo-update-keys)
  { print "# Trusted Thermo update keys, installed by install-local.sh from $APP"
    plutil -extract ThermoUpdatePublicKeys json -o - "$APP/Contents/Info.plist" 2>/dev/null | /usr/bin/python3 -c 'import json,sys;[print(k) for k in json.load(sys.stdin)]' || true; } > "$KEYS_TMP"
  # Updates that replace the collector helpers need `sudo -k -n thermo-update-root` to work by
  # rule (Docs/UPDATES.md). THERMO_INSTALL_SUDOERS=1 installs the narrow rule, 0 leaves sudoers
  # alone; unset asks on a terminal.
  SUDOERS_USER=-
  SUDOERS_CHOICE=${THERMO_INSTALL_SUDOERS:-ask}
  if [[ $SUDOERS_CHOICE == ask && -t 0 && -t 1 ]];then
   if read -q "?Allow Thermo updates to replace the collector helpers without a password (sudoers rule for thermo-update-root only)? [y/N] ";then SUDOERS_CHOICE=1;else SUDOERS_CHOICE=0;fi;print
  fi
  [[ $SUDOERS_CHOICE == 1 ]] && SUDOERS_USER=$(id -un)
  sudo -n /bin/zsh -f -c "$(cat "$APP/Contents/Resources/install-update-root.sh")" thermo-update-root-install \
   "$APP/Contents/Helpers/thermo-update-root" "$(shasum -a 256 "$APP/Contents/Helpers/thermo-update-root" | cut -d ' ' -f1)" \
   "$KEYS_TMP" "$(shasum -a 256 "$KEYS_TMP" | cut -d ' ' -f1)" \
   "$APP/Contents/Resources/install-collector.sh" "$(shasum -a 256 "$APP/Contents/Resources/install-collector.sh" | cut -d ' ' -f1)" \
   "$SUDOERS_USER"
  rm -f "$KEYS_TMP"
 fi
fi
[[ "$(shasum -a 256 /Library/PrivilegedHelperTools/cz.sgdovin.Thermo/thermo-trace | cut -d ' ' -f1)" == "$TRACE_HASH" ]]
[[ "$(shasum -a 256 /Library/PrivilegedHelperTools/cz.sgdovin.Thermo/thermo-agent | cut -d ' ' -f1)" == "$AGENT_HASH" ]]
LABEL=cz.sgdovin.Thermo
AGENT="$HOME/Library/LaunchAgents/$LABEL.plist"
launchctl bootout "gui/$(id -u)/$LABEL" 2>/dev/null || true
pkill -x Thermo 2>/dev/null || true
if [[ -d /Applications/Thermo.app ]];then
 mkdir -p "$HOME/Library/Caches/ThermoBuildTests"
 rm -rf -- "$HOME/Library/Caches/ThermoBuildTests/Thermo-previous.app"
 ditto /Applications/Thermo.app "$HOME/Library/Caches/ThermoBuildTests/Thermo-previous.app"
fi
STAGED="/Applications/.Thermo-stage-$$.app"
ditto "$APP" "$STAGED"
codesign --verify --deep --strict "$STAGED"
if [[ -d /Applications/Thermo.app ]];then mv /Applications/Thermo.app "$HOME/Library/Caches/ThermoBuildTests/Thermo-replaced-$(date +%s).app";fi
mv "$STAGED" /Applications/Thermo.app
# Terminate only our old extension: WidgetKit can otherwise retain code mapped
# from the previous app bundle while the configuration UI shows new metadata.
while IFS= read -r WIDGET_PID;do kill -TERM "$WIDGET_PID" 2>/dev/null || true;done < <(pgrep -f "^/Applications/Thermo[.]app/Contents/PlugIns/ThermoWidgets[.]appex/Contents/MacOS/ThermoWidgets([[:space:]]|$)" || true)
mkdir -p "$HOME/Library/LaunchAgents"
cat > "$AGENT" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>cz.sgdovin.Thermo</string>
<key>ProgramArguments</key><array><string>/Applications/Thermo.app/Contents/MacOS/Thermo</string><string>--background</string><string>--no-widgets</string></array>
<key>RunAtLoad</key><true/>
<key>KeepAlive</key><false/>
<key>ProcessType</key><string>Interactive</string>
<key>LimitLoadToSessionType</key><string>Aqua</string>
</dict></plist>
PLIST
chmod 600 "$AGENT"
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f /Applications/Thermo.app
if [[ "${THERMO_INSTALL_DEFER_START:-0}" != 1 ]];then
launchctl enable "gui/$(id -u)/$LABEL"
# Bootstrap right after bootout can fail once with error 5; retry after a moment.
launchctl bootstrap "gui/$(id -u)" "$AGENT" || { sleep 1; launchctl bootstrap "gui/$(id -u)" "$AGENT"; }
# RunAtLoad may be deferred by launchd on a headless Mac; explicitly start the
# job after an installation, then verify it instead of treating registration as launch.
launchctl kickstart "gui/$(id -u)/$LABEL"
fi
codesign --verify --deep --strict /Applications/Thermo.app

# Bound installer recovery copies to the two most recent replacements.
setopt nullglob
backups=("$HOME/Library/Caches/ThermoBuildTests"/Thermo-replaced-<->.app(Nom))
if (( ${#backups} > 2 ));then
 for old in "${backups[@]:2}";do rm -rf -- "$old";done
fi

# Optional `thermo` command on PATH (Docs/CLI.md): a symlink to the launcher inside the bundle,
# only into user-writable directories (no sudo). THERMO_INSTALL_CLI=1 installs, 0 skips; unset asks
# on a terminal and skips otherwise. THERMO_CLI_DIR picks the directory.
CLI_TARGET=/Applications/Thermo.app/Contents/Resources/thermo
CLI_CHOICE=${THERMO_INSTALL_CLI:-ask}
if [[ $CLI_CHOICE == ask && -t 0 && -t 1 ]];then
 if read -q "?Install the 'thermo' command on PATH? [y/N] ";then CLI_CHOICE=1;else CLI_CHOICE=0;fi;print
fi
if [[ $CLI_CHOICE == 1 && -x $CLI_TARGET ]];then
 CLI_DONE=0
 for d in ${THERMO_CLI_DIR:-} /opt/homebrew/bin /usr/local/bin "$HOME/.local/bin";do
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
