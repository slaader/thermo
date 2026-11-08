#!/bin/zsh -f
# Installs the root-owned update installer (Docs/UPDATES.md, "Root installer"). Run as root by
# Tools/install-local.sh, exactly like install-collector.sh (a trusted local install the user starts):
#   install-update-root.sh <thermo-update-root> <sha256> <update-keys.txt> <sha256> <install-collector.sh> <sha256> [<user>|-]
#   install-update-root.sh --print-sudoers <user>        (no root needed: prints the sudoers rule only)
# With <user>, it also installs /etc/sudoers.d/thermo-update: a NOPASSWD rule for exactly
# /Library/PrivilegedHelperTools/cz.sgdovin.Thermo/thermo-update-root (root:wheel 0440, validated
# with visudo -c before and after it is moved into place). Helper-changing updates require this rule.
# Copies the three files into root-owned staging, verifies their SHA-256 and the binary's signature,
# then moves them into /Library/PrivilegedHelperTools/cz.sgdovin.Thermo/ (root:wheel; binary and
# script 0755, keys 0644). Updates never change these files; only this script does.
set -eu
ROOT=/Library/PrivilegedHelperTools/cz.sgdovin.Thermo
sudoers_rule(){
 case $1 in ''|*[!A-Za-z0-9_-]*) return 2;; esac
 print -r -- "# Thermo updates (Docs/UPDATES.md): only the root-owned update installer, without a password."
 print -r -- "$1 ALL=(root) NOPASSWD: $ROOT/thermo-update-root"
}
if [[ ${1:-} == --print-sudoers ]];then sudoers_rule "${2:-}";exit;fi
trap 'exit 43' ZERR
BIN=$1 BIN_SHA=$2 KEYS=$3 KEYS_SHA=$4 SCRIPT=$5 SCRIPT_SHA=$6 GRANT_USER=${7:--}
[[ $GRANT_USER == - ]] || sudoers_rule "$GRANT_USER" >/dev/null || exit 2   # validate before changing anything
for H in $BIN_SHA $KEYS_SHA $SCRIPT_SHA;do
 case $H in *[!0-9a-f]*) exit 2;; esac
 [ ${#H} -eq 64 ] || exit 2
done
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
if [[ $GRANT_USER != - ]];then
 [ "$(id -u "$GRANT_USER")" = "${SUDO_UID:-x}" ] || exit 2   # only for the user running the install
 RULES=/private/etc/sudoers.d
 [ ! -L "$RULES" ] && [ ! -L "$RULES/thermo-update" ] || exit 2
 RULE_TMP=$(mktemp "$RULES/.thermo-update.XXXXXXXX")         # sudo ignores names containing a dot
 sudoers_rule "$GRANT_USER" > "$RULE_TMP"
 chown root:wheel "$RULE_TMP";chmod 0440 "$RULE_TMP"
 /usr/sbin/visudo -c -q -f "$RULE_TMP" || { rm -f "$RULE_TMP";exit 2; }
 mv -f "$RULE_TMP" "$RULES/thermo-update"
 /usr/sbin/visudo -c -q || { rm -f "$RULES/thermo-update";exit 2; }
fi
