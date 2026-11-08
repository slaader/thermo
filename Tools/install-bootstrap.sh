#!/bin/zsh -f
# The ONE root step of a local install (Docs/UPDATES.md, "Local install"). Tools/install-local.sh runs it
# once with `sudo -n /bin/zsh -f -c "<this script>"` from the trusted local bundle (the user starts the
# install; this is the trust anchor). It is all-or-nothing:
#   1. validate everything and stage the bundle's files root-owned (hashes, signatures, sudoers rule
#      checked with visudo -c -f) — nothing is changed before this succeeded;
#   2. helpers: the staged thermo-update-root runs `bootstrap-helpers` (journaled, the previous pair
#      stays in the root-owned store, the floor rises durably to the bundle's build first);
#   3. root files: thermo-update-root, update-keys.txt, install-collector.sh (previous copies kept);
#   4. optional sudoers rule /etc/sudoers.d/thermo-update (0440, validated again in place).
# Any failure after step 2 restores the previous helpers (restore-helpers from the store), the
# previous root files and the previous sudoers state, then exits 1.
#
#   install-bootstrap.sh --bundle <Thermo.app> --trace-sha H --agent-sha H --update-root-sha H
#                        --collector-sha H --keys <file> --keys-sha H --build N --uid N
#                        [--sudoers-user <user>|-] [--txn <id>] [--sim <simulation dir>]
#   install-bootstrap.sh --restore --bundle <Thermo.app> --update-root-sha H --collector-sha H
#                        --trace-sha H --agent-sha H --uid N [--txn <id>] [--sim <dir>]
#                        (makes the given pair active again from the root-owned store, using a staged
#                        root-owned copy of the bundle's thermo-update-root; used by the local install
#                        transaction to undo its helper step, also when no root installer exists yet)
#   install-bootstrap.sh --print-sudoers <user>        (no root needed: prints the sudoers rule)
#
# --sim <dir> (not as root; <dir> must contain .thermo-simulation-root): <dir>/root stands in for
# /Library/PrivilegedHelperTools/cz.sgdovin.Thermo and <dir>/sudoers.d for /etc/sudoers.d; no
# ownership changes, no launchd. THERMO_BOOTSTRAP_FAIL=<validate|after-helpers|kill-after-helpers|
# root-files|kill-after-root-file-1|-2|-3|sudoers|kill-after-sudoers> injects a failure (simulation
# only; kill-* SIGKILLs this shell, so none of its own rollback runs).
# --txn <id> tags the durable root-file backup (update/rootfiles.prev) with the outer transaction;
# `--restore --txn <id>` puts that complete previous set back (root installer, keys, collector
# script, sudoers state) and then the helper pair, idempotently.
# The local install transaction (thermo update _install-local) journals this step and restores the
# helpers itself whenever this script fails or dies, so the internal rollback is a second line.
set -u
REAL_ROOT=/Library/PrivilegedHelperTools/cz.sgdovin.Thermo
sudoers_rule(){
 case $1 in ''|*[!A-Za-z0-9_-]*) return 2;; esac
 print -r -- "# Thermo updates (Docs/UPDATES.md): only the root-owned update installer, without a password."
 print -r -- "$1 ALL=(root) NOPASSWD: $REAL_ROOT/thermo-update-root"
}
if [[ ${1:-} == --print-sudoers ]];then sudoers_rule "${2:-}";exit;fi
die(){ print -u2 "install-bootstrap: $*";exit ${2:-1}; }
BUNDLE= TRACE_SHA= AGENT_SHA= UR_SHA= COL_SHA= KEYS= KEYS_SHA= BUILD= TUID= GRANT=- SIM= RESTORE=0 TXN=-
while (( $# ));do
 case $1 in
  --restore) RESTORE=1;shift;continue;;
  --bundle) BUNDLE=$2;; --trace-sha) TRACE_SHA=$2;; --agent-sha) AGENT_SHA=$2;; --update-root-sha) UR_SHA=$2;;
  --collector-sha) COL_SHA=$2;; --keys) KEYS=$2;; --keys-sha) KEYS_SHA=$2;; --build) BUILD=$2;; --uid) TUID=$2;;
  --sudoers-user) GRANT=$2;; --sim) SIM=$2;; --txn) TXN=$2;;
  *) die "unknown argument $1" 2;;
 esac
 shift 2 || die "missing value" 2
done
HASHES=("$UR_SHA" "$COL_SHA");(( RESTORE )) || HASHES+=("$KEYS_SHA" "$TRACE_SHA" "$AGENT_SHA")
# --restore with "-" for both pair hashes: root files and sudoers only (first install, no previous helpers)
(( RESTORE )) && { [[ $TRACE_SHA == - && $AGENT_SHA == - ]] || HASHES+=("$TRACE_SHA" "$AGENT_SHA"); }
for H in $HASHES;do [[ ${#H} == 64 && $H != *[^0-9a-f]* ]] || die "bad or missing sha256" 2;done
(( RESTORE )) && BUILD=1
[[ $TXN == - || ( ${#TXN} -le 64 && $TXN != *[^A-Za-z0-9-]* ) ]] || die "bad --txn" 2
[[ $BUILD == <1-10000000> && $TUID == <500-2147483647> && -d $BUNDLE ]] || die "bad --build/--uid/--bundle" 2
[[ $GRANT == - ]] || sudoers_rule "$GRANT" >/dev/null || die "bad --sudoers-user" 2
FAIL=
if [[ -n $SIM ]];then
 (( EUID != 0 )) || die "--sim is refused as root" 3
 [[ -f $SIM/.thermo-simulation-root && ! -L $SIM ]] || die "$SIM is not a simulation directory" 3
 ROOT=$SIM/root RULES=$SIM/sudoers.d FAIL=${THERMO_BOOTSTRAP_FAIL:-}
 mkdir -p "$ROOT" "$RULES";chmod 700 "$ROOT";: > "$ROOT/.thermo-simulation-root"
 SIMARGS=(--sim-root "$ROOT")
 own(){ chmod $2 "$1"; }
else
 (( EUID == 0 )) || die "must run as root (via Tools/install-local.sh)" 3
 [[ ${SUDO_UID:-} == $TUID ]] || die "--uid must be the invoking user" 3
 ROOT=$REAL_ROOT RULES=/private/etc/sudoers.d
 [[ ! -L /Library/PrivilegedHelperTools && ! -L $ROOT && ! -L $RULES ]] || die "symlinked root directory" 3
 mkdir -p "$ROOT";chown root:wheel "$ROOT";chmod -N "$ROOT" 2>/dev/null;chmod 755 "$ROOT"
 SIMARGS=()
 own(){ chown root:wheel "$1";chmod $2 "$1"; }
fi
[[ $GRANT == - ]] || [[ -n $SIM ]] || [[ $(id -u "$GRANT") == $TUID ]] || die "--sudoers-user must be the invoking user" 3
inject(){ [[ $FAIL == $1 ]] && { print -u2 "install-bootstrap: injected failure at $1 (simulation)";return 0; };return 1; }

# 1. Validate and stage (no change yet).
STAGE=$(mktemp -d "$ROOT/.bootstrap.XXXXXXXX") || die "cannot create staging in $ROOT"
own "$STAGE" 700
trap 'rm -rf -- "$STAGE"' EXIT
stage(){ # stage <source> <name> <sha> <mode>
 cp "$1" "$STAGE/$2" 2>/dev/null && own "$STAGE/$2" $4 && [[ $(shasum -a 256 "$STAGE/$2" | cut -d ' ' -f1) == $3 ]] || die "$2: copy or SHA-256 check failed" 3
}
# Root files + sudoers backup of the transaction that replaces them (one directory, written
# completely and synced before it is renamed into place, before the first root file changes).
PREVD=$ROOT/update/rootfiles.prev
ROOTFILES=(thermo-update-root update-keys.txt install-collector.sh)
sync_all(){ /bin/sync; }
# Puts the backed-up set (root installer, keys, collector script, sudoers state) back if the backup
# belongs to transaction $1. Idempotent: copies from the backup every time, never moves it.
restore_rootfiles(){
 [[ -d $PREVD && -f $PREVD/txn && $(<$PREVD/txn) == $1 ]] || return 0
 local f
 for f in $ROOTFILES;do
  if [[ -f $PREVD/$f ]];then cp -p "$PREVD/$f" "$ROOT/.$f.restore" && mv -f "$ROOT/.$f.restore" "$ROOT/$f" || return 1
  elif [[ -f $PREVD/$f.absent ]];then rm -f "$ROOT/$f"
  fi
 done
 if [[ -f $PREVD/sudoers ]];then
  [[ ! -L $RULES/thermo-update ]] || return 1
  cp -p "$PREVD/sudoers" "$RULES/.thermo-update.restore" && own "$RULES/.thermo-update.restore" 440 && mv -f "$RULES/.thermo-update.restore" "$RULES/thermo-update" || return 1
 elif [[ -f $PREVD/sudoers.absent ]];then rm -f "$RULES/thermo-update"
 fi
 sync_all
 print -u2 "install-bootstrap: root files and sudoers of transaction $1 restored"
}
if (( RESTORE ));then
 restore_rootfiles "$TXN" || die "could not restore the root files of transaction $TXN" 4
 stage "$BUNDLE/Contents/Helpers/thermo-update-root" thermo-update-root $UR_SHA 755
 stage "$BUNDLE/Contents/Resources/install-collector.sh" install-collector.sh $COL_SHA 755
 /usr/bin/codesign --verify --strict "$STAGE/thermo-update-root" 2>/dev/null || die "thermo-update-root: signature invalid" 3
 [[ $TRACE_SHA == - ]] && exit 0
 "$STAGE/thermo-update-root" restore-helpers --trace-sha $TRACE_SHA --agent-sha $AGENT_SHA --uid $TUID --collector "$STAGE/install-collector.sh" "${SIMARGS[@]}" >&2
 exit $?
fi
stage "$BUNDLE/Contents/Helpers/thermo-trace" thermo-trace $TRACE_SHA 700
stage "$BUNDLE/Contents/Helpers/thermo-agent" thermo-agent $AGENT_SHA 700
stage "$BUNDLE/Contents/Helpers/thermo-update-root" thermo-update-root $UR_SHA 755
stage "$BUNDLE/Contents/Resources/install-collector.sh" install-collector.sh $COL_SHA 755
stage "$KEYS" update-keys.txt $KEYS_SHA 644
for f in thermo-trace thermo-agent thermo-update-root;do /usr/bin/codesign --verify --strict "$STAGE/$f" 2>/dev/null || die "$f: signature invalid" 3;done
if [[ $GRANT != - ]];then
 sudoers_rule "$GRANT" > "$STAGE/.sudoers" && own "$STAGE/.sudoers" 440
 /usr/sbin/visudo -c -q -f "$STAGE/.sudoers" || die "generated sudoers rule does not validate" 3
fi
inject validate && die "validation failed (injected)" 3
UR=("$STAGE/thermo-update-root")
active(){ [[ -f $ROOT/thermo-trace && -f $ROOT/thermo-agent ]] && print "$(shasum -a 256 "$ROOT/thermo-trace" | cut -d ' ' -f1) $(shasum -a 256 "$ROOT/thermo-agent" | cut -d ' ' -f1)"; }
PREV=$(active)
HELPERS_CHANGED=0 FILES_CHANGED=0 RULE_CHANGED=0
rollback(){
 print -u2 "install-bootstrap: $1; restoring the previous state"
 local ok=1
 if (( FILES_CHANGED || RULE_CHANGED ));then restore_rootfiles "$BACKUP_TXN" || ok=0;fi
 if (( HELPERS_CHANGED )) && [[ -n $PREV ]];then
  THERMO_SIM_ROOT_CRASH= "${UR[@]}" restore-helpers --trace-sha ${PREV% *} --agent-sha ${PREV#* } --uid $TUID --collector "$STAGE/install-collector.sh" "${SIMARGS[@]}" >&2 || ok=0
 fi
 (( ok )) || die "ROLLBACK INCOMPLETE: the previous collector helpers could not be restored; rerun Tools/install-local.sh with the previous app" 4
 exit 1
}

# 2. Helpers (journaled by thermo-update-root; the floor rises first).
if ! "${UR[@]}" bootstrap-helpers --trace "$STAGE/thermo-trace" --agent "$STAGE/thermo-agent" --trace-sha $TRACE_SHA --agent-sha $AGENT_SHA \
 --uid $TUID --build $BUILD --collector "$STAGE/install-collector.sh" "${SIMARGS[@]}" >&2;then
 # A failed or killed helper step may have left a mixed pair or stopped collectors: always restore.
 HELPERS_CHANGED=1
 rollback "helper installation failed"
fi
[[ $(active) == "$PREV" ]] || HELPERS_CHANGED=1
inject after-helpers && rollback "failure after the helper installation (injected)"
inject kill-after-helpers && kill -KILL $$

# 3. Root-owned update installer, keys, collector script — after a durable backup of the complete
#    previous set (and the sudoers state) tagged with the transaction id, so a kill anywhere below
#    is undone to "all old" by `--restore --txn <id>` (the local install transaction always calls it).
mkdir -p "$ROOT/update";own "$ROOT/update" 700
BACKUP_TXN=$TXN;[[ $BACKUP_TXN == - ]] && BACKUP_TXN=bootstrap-$$
NEWD=$ROOT/update/.rootfiles.prev.$$
rm -rf -- "$NEWD";mkdir "$NEWD" && own "$NEWD" 700 || rollback "cannot create the root-file backup"
for f in $ROOTFILES;do
 [[ ! -L $ROOT/$f ]] || rollback "$ROOT/$f is a symlink"
 if [[ -f $ROOT/$f ]];then cp -p "$ROOT/$f" "$NEWD/$f" || rollback "cannot back up $f";else : > "$NEWD/$f.absent";fi
done
if [[ $GRANT != - ]];then
 [[ ! -L $RULES/thermo-update ]] || rollback "$RULES/thermo-update is a symlink"
 if [[ -f $RULES/thermo-update ]];then cp -p "$RULES/thermo-update" "$NEWD/sudoers" || rollback "cannot back up the sudoers rule";else : > "$NEWD/sudoers.absent";fi
fi
print -r -- "$BACKUP_TXN" > "$NEWD/txn"
sync_all
rm -rf -- "$PREVD.old";[[ -d $PREVD ]] && mv "$PREVD" "$PREVD.old";mv "$NEWD" "$PREVD" || rollback "cannot commit the root-file backup"
rm -rf -- "$PREVD.old";sync_all
FILES_CHANGED=1
n=0
for f in $ROOTFILES;do
 # Copy (staged copies stay for a rollback, which runs the staged thermo-update-root), then rename.
 cp -p "$STAGE/$f" "$ROOT/.$f.new" && mv -f "$ROOT/.$f.new" "$ROOT/$f" || { rm -f "$ROOT/.$f.new";rollback "cannot install $f"; }
 n=$((n+1))
 inject root-files && rollback "failure while installing the root files (injected)"
 inject kill-after-root-file-$n && kill -KILL $$
done

# 4. Sudoers rule (validated before; validated again in place; backed up above).
if [[ $GRANT != - ]];then
 RULE_CHANGED=1
 mv -f "$STAGE/.sudoers" "$RULES/thermo-update" || rollback "cannot install the sudoers rule"
 inject sudoers && rollback "sudoers write failed (injected)"
 inject kill-after-sudoers && kill -KILL $$
 if [[ -n $SIM ]];then /usr/sbin/visudo -c -q -f "$RULES/thermo-update" || rollback "sudoers rule does not validate in place"
 else /usr/sbin/visudo -c -q || rollback "sudoers no longer validates"
 fi
fi
"$ROOT/thermo-update-root" preflight "${SIMARGS[@]}" >/dev/null || rollback "the installed root installer does not pass its preflight"
print -u2 "install-bootstrap: helpers, root installer$([[ $GRANT == - ]] || print ', sudoers rule') and floor ≥ $BUILD installed"
