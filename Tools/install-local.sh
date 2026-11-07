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
