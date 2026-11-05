#!/bin/zsh
# Run as the installing account: sudo /bin/zsh Tools/uninstall-collector.sh
set -eu
TARGET_UID=${SUDO_UID:-0}
[[ "$TARGET_UID" -ge 500 ]] || exit 2
LABEL=cz.sgdovin.Thermo.trace.$TARGET_UID
ROOT=/Library/PrivilegedHelperTools/cz.sgdovin.Thermo
launchctl bootout "system/$LABEL" >/dev/null 2>&1 || true
rm -f "/Library/LaunchDaemons/$LABEL.plist" "$ROOT/run/$TARGET_UID.sock"
# Shared binaries belong to any remaining authorized per-user installations.
if ! /bin/zsh -f -c 'setopt nullglob; jobs=(/Library/LaunchDaemons/cz.sgdovin.Thermo.trace.*.plist); (( ${#jobs} > 0 ))';then
 rm -f "$ROOT/thermo-agent" "$ROOT/thermo-trace" "$ROOT/run/trace.lock"
 rmdir "$ROOT/run" "$ROOT" 2>/dev/null || true
fi
