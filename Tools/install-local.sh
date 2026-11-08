#!/bin/zsh
# Local install of a built Thermo.app (Docs/UPDATES.md, "Local install").
#
#   Tools/install-local.sh [<Thermo.app>]
#
# A thin wrapper: it asks every question and checks the prerequisites first (nothing changes before),
# then runs the bundle's own `Thermo update _install-local`, which performs the install as ONE
# journaled transaction on the same engine as updates:
#   - the app goes into /Applications with an atomic exchange (RENAME_SWAP; RENAME_EXCL on a first
#     install), so /Applications/Thermo.app is never missing;
#   - the one root step (install-bootstrap.sh via a single `sudo -n`: helpers through thermo-update-root's
#     journaled store with the floor raised, root installer, keys, optional sudoers rule) is a journaled
#     transaction step;
#   - any failure, crash or kill restores the previous app AND helpers (recovery also runs on the next
#     install-local, `thermo update status` and app start), and the final state (app, helper pair,
#     collectors) is verified before success or "restored" is reported.
# Finally, on success, the optional `thermo` link on PATH.
#
# Environment: THERMO_INSTALL_SUDOERS=1|0 (narrow NOPASSWD rule for thermo-update-root; unset asks on
# a terminal), THERMO_INSTALL_CLI=1|0, THERMO_CLI_DIR, THERMO_HELPER_PREINSTALLED=1 (no root step:
# bootstrap-remote.sh installed the collector), THERMO_INSTALL_DEFER_START=1 (LaunchAgent written, not
# started). THERMO_INSTALL_SIMULATE=<dir> (containing .thermo-simulation-root): install into <dir>
# (Thermo.app, root/, sudoers.d/) without sudo, launchd, LaunchServices or process kills;
# THERMO_INSTALL_TEST_ARGS: extra simulation-only options (--test-inject, --test-root-crash,
# --test-bootstrap-fail, --test-no-sudo, --test-fail-health, …).
set -eu
APP="${1:-${0:A:h:h}/Build/Thermo.app}";APP=${APP:A}
die(){ print -u2 "install-local: $*";exit ${2:-1}; }
SIM=${THERMO_INSTALL_SIMULATE:-}
[[ -z $SIM ]] && unset THERMO_INSTALL_TEST_ARGS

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
[[ -x $APP/Contents/MacOS/Thermo && -f $APP/Contents/Resources/install-bootstrap.sh ]] || die "$APP is not a complete Thermo.app"
if [[ $SUDOERS_USER != - ]];then
 RULE=$(mktemp -t thermo-sudoers);trap 'rm -f -- "$RULE"' EXIT
 /bin/zsh -f "$APP/Contents/Resources/install-bootstrap.sh" --print-sudoers "$SUDOERS_USER" > "$RULE" || die "cannot build the sudoers rule for $SUDOERS_USER"
 chmod 0440 "$RULE";/usr/sbin/visudo -c -q -f "$RULE" || die "the sudoers rule does not validate"
fi
ARGS=(update _install-local --app "$APP" --sudoers-user "$SUDOERS_USER" --yes)
[[ ${THERMO_HELPER_PREINSTALLED:-0} == 1 ]] && ARGS+=(--no-root-step)
[[ ${THERMO_INSTALL_DEFER_START:-0} == 1 ]] && ARGS+=(--no-start)
if [[ -n $SIM ]];then
 SIM=${SIM:A};ARGS+=(--simulate --prefix "$SIM" ${=THERMO_INSTALL_TEST_ARGS:-})
 DEST=$SIM/Thermo.app
else
 DEST=/Applications/Thermo.app
 if [[ ${THERMO_HELPER_PREINSTALLED:-0} != 1 ]];then
  sudo -n true 2>/dev/null || die "sudo needs a password: run 'sudo -v' first, then rerun (nothing was changed)" 11
 fi
fi

# 3. The transaction (journaled; recovers an earlier interrupted install or update first).
"$APP/Contents/MacOS/Thermo" "${ARGS[@]}" || exit $?

# 4. Optional `thermo` command on PATH (Docs/CLI.md): a symlink to the launcher inside the bundle,
# only into user-writable directories (no sudo). THERMO_CLI_DIR picks the directory.
CLI_TARGET=$DEST/Contents/Resources/thermo
if [[ $CLI_CHOICE == 1 && -x $CLI_TARGET ]];then
 CLI_DONE=0
 DIRS=(${THERMO_CLI_DIR:-} /opt/homebrew/bin /usr/local/bin "$HOME/.local/bin")
 [[ -n $SIM ]] && { DIRS=("$SIM/bin");mkdir -p "$SIM/bin"; }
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
