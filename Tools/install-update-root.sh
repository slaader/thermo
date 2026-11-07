#!/bin/zsh -f
# Installs the root-owned update installer (Docs/UPDATES.md, "Root installer"). Run as root by
# Tools/install-local.sh, exactly like install-collector.sh (a trusted local install the user starts):
#   install-update-root.sh <thermo-update-root> <sha256> <update-keys.txt> <sha256> <install-collector.sh> <sha256>
# Copies the three files into root-owned staging, verifies their SHA-256 and the binary's signature,
# then moves them into /Library/PrivilegedHelperTools/cz.sgdovin.Thermo/ (root:wheel; binary and
# script 0755, keys 0644). Updates never change these files; only this script does.
set -eu
trap 'exit 43' ZERR
BIN=$1 BIN_SHA=$2 KEYS=$3 KEYS_SHA=$4 SCRIPT=$5 SCRIPT_SHA=$6
for H in $BIN_SHA $KEYS_SHA $SCRIPT_SHA;do
 case $H in *[!0-9a-f]*) exit 2;; esac
 [ ${#H} -eq 64 ] || exit 2
done
ROOT=/Library/PrivilegedHelperTools/cz.sgdovin.Thermo
[ ! -L /Library/PrivilegedHelperTools ] && [ ! -L "$ROOT" ] || exit 2
mkdir -p "$ROOT"
chown root:wheel "$ROOT";chmod -N "$ROOT" 2>/dev/null || true;chmod 755 "$ROOT"
STAGE=$(mktemp -d "$ROOT/.update-root.XXXXXXXX")
trap 'rm -rf -- "$STAGE"' EXIT
chmod 700 "$STAGE"
/usr/bin/install -o root -g wheel -m 755 "$BIN" "$STAGE/thermo-update-root"
/usr/bin/install -o root -g wheel -m 644 "$KEYS" "$STAGE/update-keys.txt"
/usr/bin/install -o root -g wheel -m 755 "$SCRIPT" "$STAGE/install-collector.sh"
[ "$(shasum -a 256 "$STAGE/thermo-update-root" | cut -d ' ' -f1)" = "$BIN_SHA" ] || exit 2
[ "$(shasum -a 256 "$STAGE/update-keys.txt" | cut -d ' ' -f1)" = "$KEYS_SHA" ] || exit 2
[ "$(shasum -a 256 "$STAGE/install-collector.sh" | cut -d ' ' -f1)" = "$SCRIPT_SHA" ] || exit 2
/usr/bin/codesign --verify --strict "$STAGE/thermo-update-root"
for NAME in thermo-update-root update-keys.txt install-collector.sh;do
 [ ! -L "$ROOT/$NAME" ] || exit 2
 mv -f "$STAGE/$NAME" "$ROOT/$NAME"
done
mkdir -p "$ROOT/update";chown root:wheel "$ROOT/update";chmod 700 "$ROOT/update"
"$ROOT/thermo-update-root" preflight >/dev/null
