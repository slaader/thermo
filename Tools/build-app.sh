#!/bin/zsh
set -eu
cd "${0:A:h:h}"
THERMO_BUILD=${THERMO_BUILD:-$(python3 -c 'from pathlib import Path; p=Path("Config/BuildNumber.txt"); print(int(p.read_text())+1 if p.exists() else 32)')}
export THERMO_BUILD
printf "%s\n" "$THERMO_BUILD" > Config/BuildNumber.txt
python3 Tools/generate-project.py
THERMO_SWIFT_ARGS=(--scratch-path "${THERMO_SPM_SCRATCH:-.build}")
THERMO_XCODE_DATA="${THERMO_XCODE_DERIVED_DATA:-$PWD/Build/Xcode}"
THERMO_BIN_DIR=$(swift build -c release "${THERMO_SWIFT_ARGS[@]}" --show-bin-path)
export THERMO_BIN_DIR
swift build -c release "${THERMO_SWIFT_ARGS[@]}" --product thermo-trace
codesign --force --identifier cz.sgdovin.Thermo.trace --sign - "$THERMO_BIN_DIR/thermo-trace"
python3 - <<'PYHASH'
from pathlib import Path
import hashlib, os
p=Path(os.environ["THERMO_BIN_DIR"])/"thermo-trace"
Path("Sources/ThermoAgent/ExpectedHelper.h").write_text('#define THERMO_TRACE_SHA256 "'+hashlib.sha256(p.read_bytes()).hexdigest()+'"\n')
PYHASH
swift build -c release "${THERMO_SWIFT_ARGS[@]}" --product thermo-agent
swift build -c release "${THERMO_SWIFT_ARGS[@]}" --product thermo-askpass
xcodebuild -quiet -project ThermoDesktop.xcodeproj -scheme ThermoDesktop -configuration Release -derivedDataPath "$THERMO_XCODE_DATA" build
APP="Build/Thermo.app"
if [[ -d "$APP" ]];then mv "$APP" "Build/Thermo-previous-$(date +%s).app";fi
ditto "$THERMO_XCODE_DATA/Build/Products/Release/Thermo.app" "$APP"
mkdir -p "$APP/Contents/Helpers" "$APP/Contents/Resources"
cp "$THERMO_BIN_DIR/thermo-trace" "$APP/Contents/Helpers/thermo-trace"
cp "$THERMO_BIN_DIR/thermo-agent" "$THERMO_BIN_DIR/thermo-askpass" "$APP/Contents/Helpers/"
codesign --force --sign - "$APP/Contents/Helpers/thermo-agent"
codesign --force --sign - "$APP/Contents/Helpers/thermo-askpass"
cp App/Assets/AppIcon.icns "$APP/Contents/Resources/"
cp Tools/install-local.sh Tools/install-collector.sh Tools/bootstrap-remote.sh "$APP/Contents/Resources/"
codesign --force --entitlements Config/Widget.entitlements --sign - "$APP/Contents/PlugIns/ThermoWidgets.appex"
codesign --force --preserve-metadata=entitlements,flags,runtime --sign - "$APP"
codesign --verify --deep --strict "$APP"
echo "$PWD/$APP"

# Xcode's intermediate product must not compete with the installed WidgetKit extension.
/usr/bin/pluginkit -r "$THERMO_XCODE_DATA/Build/Products/Release/Thermo.app/Contents/PlugIns/ThermoWidgets.appex" 2>/dev/null || true
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -u "$THERMO_XCODE_DATA/Build/Products/Release/Thermo.app" 2>/dev/null || true
