#!/bin/zsh
# Builds Build/Thermo.app and Build/Thermo.app.receipt.json (Docs/UPDATES.md, "Building a release").
# THERMO_BUILD=N uses that build number; otherwise Config/BuildNumber.txt is incremented (a dev build,
# which leaves the tree dirty and therefore cannot be published).
set -eu
cd "${0:A:h:h}"
SRC_ROOT=$(pwd -P)
THERMO_BUILD=${THERMO_BUILD:-$(python3 -c 'from pathlib import Path; p=Path("Config/BuildNumber.txt"); print(int(p.read_text())+1 if p.exists() else 32)')}
export THERMO_BUILD
printf "%s\n" "$THERMO_BUILD" > Config/BuildNumber.txt
python3 Tools/generate-project.py
# Provenance of what is compiled from here on.
REVISION=$(git rev-parse HEAD)
DIRTY=false;[[ -z "$(git status --porcelain)" ]] || DIRTY=true
TOOLCHAIN="$(swift --version 2>&1 | head -1)"$'\n'"$(xcodebuild -version | tr '\n' ' ' | sed 's/ $//')"
[[ "$TOOLCHAIN" == "$(grep -v '^#' Config/Toolchain.txt)" ]] || print -u2 "build-app: warning: toolchain differs from Config/Toolchain.txt (such a build cannot be published)"
# Reproducible root helpers: no checkout path in the objects (prefix map), no debug map / OSO paths
# in the linked binaries (-S), zeroed archive timestamps. Same commit + toolchain = same bytes,
# so the hashes pinned in the manifest and in thermo-agent do not depend on the checkout.
export ZERO_AR_DATE=1
DERIVED="$SRC_ROOT/Build/Derived"
mkdir -p "$DERIVED"
THERMO_SWIFT_ARGS=(--scratch-path "${THERMO_SPM_SCRATCH:-.build}" -Xcc "-ffile-prefix-map=$SRC_ROOT=/thermo" -Xcc -I"$DERIVED" -Xlinker -S)
THERMO_XCODE_DATA="${THERMO_XCODE_DERIVED_DATA:-$PWD/Build/Xcode}"
THERMO_BIN_DIR=$(swift build -c release "${THERMO_SWIFT_ARGS[@]}" --show-bin-path)
export THERMO_BIN_DIR
swift build -c release "${THERMO_SWIFT_ARGS[@]}" --product thermo-trace
codesign --force --identifier cz.sgdovin.Thermo.trace --sign - "$THERMO_BIN_DIR/thermo-trace"
# The agent pins the trace hash; the header lives in derived output, never in the tracked tree.
HEADER="#define THERMO_TRACE_SHA256 \"$(shasum -a 256 "$THERMO_BIN_DIR/thermo-trace" | cut -d ' ' -f1)\""
[[ -f "$DERIVED/ExpectedHelper.h" && "$(<"$DERIVED/ExpectedHelper.h")" == "$HEADER" ]] || print -r -- "$HEADER" > "$DERIVED/ExpectedHelper.h"
swift build -c release "${THERMO_SWIFT_ARGS[@]}" --product thermo-agent
swift build -c release "${THERMO_SWIFT_ARGS[@]}" --product thermo-askpass
swift build -c release "${THERMO_SWIFT_ARGS[@]}" --product thermo-update-root
xcodebuild -quiet -project ThermoDesktop.xcodeproj -scheme ThermoDesktop -configuration Release -derivedDataPath "$THERMO_XCODE_DATA" build
APP="Build/Thermo.app"
rm -f "$APP.receipt.json"
if [[ -d "$APP" ]];then mv "$APP" "Build/Thermo-previous-$(date +%s).app";fi
ditto "$THERMO_XCODE_DATA/Build/Products/Release/Thermo.app" "$APP"
mkdir -p "$APP/Contents/Helpers" "$APP/Contents/Resources"
cp "$THERMO_BIN_DIR/thermo-trace" "$APP/Contents/Helpers/thermo-trace"
cp "$THERMO_BIN_DIR/thermo-agent" "$THERMO_BIN_DIR/thermo-askpass" "$THERMO_BIN_DIR/thermo-update-root" "$APP/Contents/Helpers/"
codesign --force --sign - "$APP/Contents/Helpers/thermo-agent"
codesign --force --sign - "$APP/Contents/Helpers/thermo-askpass"
codesign --force --identifier cz.sgdovin.Thermo.update-root --sign - "$APP/Contents/Helpers/thermo-update-root"
cp Tools/install-local.sh Tools/install-collector.sh Tools/install-update-root.sh Tools/bootstrap-remote.sh Tools/thermo "$APP/Contents/Resources/"
/usr/libexec/PlistBuddy -c "Add :ThermoSourceRevision string $REVISION" -c "Add :ThermoSourceDirty bool $DIRTY" "$APP/Contents/Info.plist"
codesign --force --entitlements Config/Widget.entitlements --sign - "$APP/Contents/PlugIns/ThermoWidgets.appex"
codesign --force --preserve-metadata=entitlements,flags,runtime --sign - "$APP"
codesign --verify --deep --strict "$APP"
python3 -I Tools/build-receipt.py "$APP" --toolchain "$TOOLCHAIN" > "$APP.receipt.json"
echo "$PWD/$APP"

# Xcode's intermediate product must not compete with the installed WidgetKit extension.
/usr/bin/pluginkit -r "$THERMO_XCODE_DATA/Build/Products/Release/Thermo.app/Contents/PlugIns/ThermoWidgets.appex" 2>/dev/null || true
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -u "$THERMO_XCODE_DATA/Build/Products/Release/Thermo.app" 2>/dev/null || true
