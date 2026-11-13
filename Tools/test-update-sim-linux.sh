#!/bin/sh
# The Linux update simulation (Docs/UPDATES.md, "Linux: testing"). Run on Debian/Ubuntu as a normal
# user (needs cargo and dpkg-deb); touches nothing outside its temporary simulation roots:
#   Tools/test-update-sim-linux.sh [<case name substring>]
set -eu
cd "$(dirname "$0")/../ports"
command -v dpkg-deb >/dev/null || { echo "test-update-sim-linux: dpkg-deb not found (run on Debian/Ubuntu)" >&2; exit 2; }
if [ "$(id -u)" = 0 ]; then echo "test-update-sim-linux: run as a normal user, not root" >&2; exit 2; fi
# The real CLI is installed into each simulation root: the updater keeps a copy of it as its
# recovery runner (review round 1, finding 2).
cargo build -q --release -p thermo-cli --bin thermo
export THERMO_SIM_CLI="${CARGO_TARGET_DIR:-$PWD/target}/release/thermo"
exec cargo run -q --release -p thermo-linux --example linux-update-sim -- "$@"
