#!/bin/zsh
set -eu
cd "${0:A:h:h}"
THERMO_VERSION=${THERMO_VERSION:-0.2.0}
THERMO_BUILD=${THERMO_BUILD:-12}
swift build -c release
APP="Build/Thermo.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Helpers" "$APP/Contents/Resources"
cp .build/release/Thermo "$APP/Contents/MacOS/Thermo"
cp .build/release/thermo-trace "$APP/Contents/Helpers/thermo-trace"
/usr/libexec/PlistBuddy -c 'Clear dict' "$APP/Contents/Info.plist" 2>/dev/null || true
cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>Thermo</string>
<key>CFBundleIdentifier</key><string>cz.sgdovin.Thermo</string>
<key>CFBundleName</key><string>Thermo</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$THERMO_VERSION</string>
<key>CFBundleVersion</key><string>$THERMO_BUILD</string>
<key>LSMinimumSystemVersion</key><string>15.0</string>
<key>LSUIElement</key><true/>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
EOF
codesign --force --sign - "$APP/Contents/Helpers/thermo-trace"
codesign --force --sign - "$APP"
codesign --verify --deep --strict "$APP"
echo "$PWD/$APP"
