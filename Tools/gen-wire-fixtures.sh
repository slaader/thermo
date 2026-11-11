#!/bin/sh
# Golden wire fixtures for the Rust port (ports/crates/thermo-wire/tests/fixtures).
#
#   Tools/gen-wire-fixtures.sh                 build the Swift fixture tool and regenerate the fixtures
#   Tools/gen-wire-fixtures.sh --build-only    only build Build/wire-fixtures/thermo-wire-fixtures
#   Tools/gen-wire-fixtures.sh --verify <dir>  let Swift decode + validate Rust-written files in <dir>
#
# The tool is Tools/wire-fixtures/main.swift compiled with Sources/ThermoCore/*.swift as module
# "ThermoCore" (so internal helpers such as UpdateManifest.validURL are reachable). Sources/ is not
# modified. The Rust test `swift_interop` runs the verify step automatically when the binary exists.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
out="$root/Build/wire-fixtures"
bin="$out/thermo-wire-fixtures"
fixtures="$root/ports/crates/thermo-wire/tests/fixtures"
mkdir -p "$out"
newest=$(ls -t "$root"/Sources/ThermoCore/*.swift "$root/Tools/wire-fixtures/main.swift" | head -1)
if [ ! -x "$bin" ] || [ "$newest" -nt "$bin" ]; then
  xcrun swiftc -O -module-name ThermoCore -o "$bin" "$root"/Sources/ThermoCore/*.swift "$root/Tools/wire-fixtures/main.swift"
fi
case "${1:-}" in
  --build-only) echo "$bin" ;;
  --verify) exec "$bin" verify "$2" ;;
  "") rm -rf "$fixtures"; mkdir -p "$fixtures"; "$bin" generate "$fixtures" ;;
  *) echo "usage: $0 [--build-only | --verify <dir>]" >&2; exit 2 ;;
esac
