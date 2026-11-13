#!/bin/bash
# Build the Thermo for Linux package (headless v1) with plain dpkg-deb (Docs/LINUX-INSTALL.md):
#
#   ports/installer/linux/build-deb.sh [--out <dir>] [--keys <file>] [--feed <url>] [--dev]
#                                      [--no-build] [--target-dir <dir>]
#
# Runs on Debian/Ubuntu (amd64; arm64 later) from a checkout. Produces
#   <out>/thermo_<version>-<build>_<arch>.deb               (default <out> = Build/linux)
#   <out>/thermo_<version>-<build>_<arch>.deb.receipt.json  (revision, dirty, version, build, sha256)
# The version and build are Config/Version.txt and Config/BuildNumber.txt (one numbering for every
# platform). Refuses a dirty tree unless --dev (the receipt then says dirty: true, and the publisher
# accepts it only with --dry-run). --keys: the update trust anchor the package installs (default
# Config/UpdatePublicKeys.txt; throwaway keys only for local tests). --feed: the default feed
# (default: Config/UpdateFeedURL.txt + "/linux/").
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../../.."
ROOT=$PWD
die() { echo "build-deb: $*" >&2; exit 1; }
OUT=$ROOT/Build/linux KEYS=$ROOT/Config/UpdatePublicKeys.txt FEED= DEV=0 BUILD_BIN=1 TARGET_DIR=
while (($#)); do
  case $1 in
    --out) OUT=$(realpath -m "$2"); shift 2 ;;
    --keys) KEYS=$(realpath "$2"); shift 2 ;;
    --feed) FEED=$2; shift 2 ;;
    --dev) DEV=1; shift ;;
    --no-build) BUILD_BIN=0; shift ;;
    --target-dir) TARGET_DIR=$(realpath -m "$2"); shift 2 ;;
    *) die "unknown argument $1" ;;
  esac
done
command -v dpkg-deb >/dev/null || die "dpkg-deb not found (build on Debian/Ubuntu)"
VERSION=$(tr -d '[:space:]' < Config/Version.txt)
BUILD=$(tr -d '[:space:]' < Config/BuildNumber.txt)
[[ $VERSION =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "Config/Version.txt is not final semver: $VERSION"
[[ $BUILD =~ ^[0-9]+$ ]] || die "Config/BuildNumber.txt is not a number: $BUILD"
ARCH=$(dpkg --print-architecture)
case $ARCH in amd64) ;; arm64) echo "build-deb: warning: arm64 is not a published platform yet" >&2 ;; *) die "unsupported architecture $ARCH" ;; esac
REVISION=$(git rev-parse HEAD 2>/dev/null || echo 0000000000000000000000000000000000000000)
DIRTY=false
if [[ -n "$(git status --porcelain 2>/dev/null || echo unknown)" ]]; then
  ((DEV)) || die "working tree is not clean; commit first (or --dev for a local test package)"
  DIRTY=true
fi
if [[ -z $FEED ]]; then
  BASE=$(grep -v '^#' Config/UpdateFeedURL.txt | sed '/^[[:space:]]*$/d' | head -1 | tr -d '[:space:]')
  [[ -n $BASE ]] && FEED=${BASE%/}/linux/
fi
[[ -z $FEED || $FEED == https://* || $FEED == file://* ]] || die "--feed must be https:// or file://"
grep -v '^#' "$KEYS" | grep -q '[^[:space:]]' || die "$KEYS lists no key"

# Reproducible: commit time for every mtime, no checkout paths in the binaries.
export SOURCE_DATE_EPOCH=$(git log -1 --format=%ct 2>/dev/null || date +%s)
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$ROOT=/thermo --remap-path-prefix=$HOME/.cargo=/cargo"
TARGET_DIR=${TARGET_DIR:-$ROOT/ports/target}
if ((BUILD_BIN)); then
  cargo build --release --locked --manifest-path ports/Cargo.toml --target-dir "$TARGET_DIR" \
    -p thermo-linux --bin thermod -p thermo-cli --bin thermo
fi
BIN=$TARGET_DIR/release
for b in thermo thermod; do [[ -x $BIN/$b ]] || die "$BIN/$b missing"; done
"$BIN/thermo" --version | grep -q "($BUILD)\|build $BUILD" || die "$BIN/thermo is not build $BUILD (stale binaries? drop --no-build)"

STAGE=$(mktemp -d); trap 'rm -rf -- "$STAGE"' EXIT
P=$STAGE/pkg
L=$ROOT/ports/installer/linux
install -d -m 0755 "$P"/DEBIAN "$P"/usr/bin "$P"/usr/libexec/thermo "$P"/usr/lib/systemd/system \
  "$P"/usr/lib/sysusers.d "$P"/usr/share/thermo/keys "$P"/usr/share/doc/thermo \
  "$P"/usr/share/man/man1 "$P"/usr/share/man/man8 "$P"/etc/thermo
install -m 0755 "$BIN/thermo" "$P/usr/bin/thermo"
install -m 0755 "$BIN/thermod" "$P/usr/libexec/thermo/thermod"
# The recovery units are not package files: the updater writes them while an update is
# unfinished (review round 2, finding 8).
install -m 0644 "$L"/systemd/thermo.service "$L"/systemd/thermo-update.service "$L"/systemd/thermo-update.path \
  "$P/usr/lib/systemd/system/"
install -m 0644 "$L/sysusers.conf" "$P/usr/lib/sysusers.d/thermo.conf"
grep -v '^#' "$KEYS" | sed '/^[[:space:]]*$/d' > "$STAGE/keys.txt"
install -m 0644 "$STAGE/keys.txt" "$P/usr/share/thermo/keys/UpdatePublicKeys.txt"
if [[ -n $FEED ]]; then printf '%s\n' "$FEED" > "$STAGE/feed.txt"; install -m 0644 "$STAGE/feed.txt" "$P/usr/share/thermo/update-feed.txt"; fi
install -m 0644 "$L/update.conf" "$P/etc/thermo/update.conf"
printf '/etc/thermo/update.conf\n' > "$P/DEBIAN/conffiles"
install -m 0755 "$L"/debian/postinst "$L"/debian/prerm "$L"/debian/postrm "$P/DEBIAN/"
# The updater installs a lower build directly with dpkg -i and never removes the package (rollback,
# recovery): Thermo packages never ship a preinst, which could refuse that downgrade.
[[ ! -e "$P/DEBIAN/preinst" ]] || die "Thermo packages never ship a preinst (it could refuse a downgrade)"
# Justified lintian overrides (each explained in the file).
install -d -m 0755 "$P/usr/share/lintian/overrides"
install -m 0644 "$L/debian/lintian-overrides" "$P/usr/share/lintian/overrides/thermo"

# Documentation: copyright, Debian changelog (this release's CHANGELOG entry), README, man pages.
cat > "$P/usr/share/doc/thermo/copyright" <<COPY
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: thermo
Source: Thermo repository, revision $REVISION

Files: *
Copyright: 2025-2026 Thermo authors
License: proprietary
 All rights reserved. Third-party Rust crates are under their own licenses (MIT/Apache-2.0,
 ISC for ring); see ports/Cargo.lock in the source revision.
COPY
NOTES=$(awk -v v="$VERSION" 'index($0,"## ["v"]")==1{on=1;next} on&&/^## /{exit} on{print}' CHANGELOG.md | sed '/^[[:space:]]*$/d' | head -40)
[[ -n $NOTES ]] || NOTES=$(awk '/^## \[Unreleased\]/{on=1;next} on&&/^## /{exit} on{print}' CHANGELOG.md | sed '/^[[:space:]]*$/d' | head -40)
[[ -n $NOTES ]] || NOTES="- Thermo $VERSION (build $BUILD)."
{
  echo "thermo ($VERSION-$BUILD) stable; urgency=medium"
  echo
  # Debian changelog entries: "  * " bullets, wrapped at 78 columns.
  printf '%s\n' "$NOTES" | while IFS= read -r line; do
    case $line in
      "- "*) printf '%s\n' "${line#- }" | fold -s -w 72 | sed -e '1s/^/  * /' -e '2,$s/^/    /' ;;
      *) printf '%s\n' "$line" | fold -s -w 72 | sed 's/^/    /' ;;
    esac
  done
  echo
  echo " -- ${THERMO_DEB_MAINTAINER:-Thermo developers <thermo@example.org>}  $(date -u -R -d "@$SOURCE_DATE_EPOCH")"
} | gzip -9n > "$P/usr/share/doc/thermo/changelog.Debian.gz"
cat > "$STAGE/README.Debian" <<'README'
Thermo for Linux (headless)
===========================

thermo.service runs /usr/libexec/thermo/thermod as the system user "thermo": the collector,
the minute history (/var/lib/thermo/History) and the TLS share server on TCP 49286.

  sudo thermo accounts add <username>     password other computers sign in with
  thermo status / thermo doctor           state and checks
  sudo thermo update                      install a newer signed build (dpkg, health check, rollback)

On a Mac: thermo hosts login <this host> --username <username>, then add the host in Thermo.
Details: Docs/LINUX-INSTALL.md and Docs/UPDATES.md ("Linux") in the source.
README
gzip -9n < "$STAGE/README.Debian" > "$P/usr/share/doc/thermo/README.Debian.gz"
cat > "$STAGE/thermo.1" <<MAN
.TH THERMO 1 "" "Thermo $VERSION" "User Commands"
.SH NAME
thermo \- Thermo command line (status, accounts, updates)
.SH SYNOPSIS
.B thermo
.I command
.RI [ subcommand ] " " [ options ]
.SH DESCRIPTION
Shows the state of the Thermo daemon (\fBthermo status\fR, \fBthermo doctor\fR), manages the
connection accounts other computers sign in with (\fBthermo accounts add|list|remove\fR), reads
local sensors and disks, and installs signed updates (\fBsudo thermo update\fR).
Run \fBthermo help\fR for every command. Exit codes: 0 ok, 1 failure, 2 usage, 5 busy,
10 update available, 11 root required, 12 verification failed, 13 rolled back, 14 feed
unavailable, 15 not configured, 16 rollback incomplete.
.SH SEE ALSO
.BR thermod (8)
MAN
cat > "$STAGE/thermod.8" <<MAN
.TH THERMOD 8 "" "Thermo $VERSION" "System Administration"
.SH NAME
thermod \- Thermo collector and share server (thermo.service)
.SH SYNOPSIS
.B /usr/libexec/thermo/thermod
.RB [ \-\-hz " " 1|2|4 ]
.RB [ \-\-idle\-hz " " 1|2|4 ]
.RB [ \-\-no\-share ]
.SH DESCRIPTION
Samples CPU, processes, memory, disks, hwmon sensors and amdgpu, keeps minute history and serves
it over TLS 1.3 on TCP 49286. Started by systemd as the user \fBthermo\fR.
.SH SEE ALSO
.BR thermo (1)
MAN
gzip -9n < "$STAGE/thermo.1" > "$P/usr/share/man/man1/thermo.1.gz"
gzip -9n < "$STAGE/thermod.8" > "$P/usr/share/man/man8/thermod.8.gz"
chmod 0644 "$P"/usr/share/doc/thermo/* "$P"/usr/share/man/man*/*

# Dependencies: the highest glibc version the binaries *require* (non-weak version needs: Rust's
# std references newer symbols such as pidfd_spawnp weakly and falls back without them), systemd
# (systemd-sysusers, the units), curl (https feeds).
GLIBC=$(for b in "$BIN/thermo" "$BIN/thermod"; do readelf -V --wide "$b" | sed -n '/Version needs/,$p'; done \
  | grep -E 'Name: GLIBC_[0-9.]+ +Flags: none' | grep -o 'GLIBC_[0-9][0-9.]*' | sed 's/GLIBC_//' | sort -uV | tail -1)
[[ -n $GLIBC ]] || die "cannot read the glibc version needs (readelf)"
DEPENDS="libc6 (>= $GLIBC), systemd, curl"
SIZE=$(du -sk --apparent-size --exclude=DEBIAN "$P" | cut -f1)
sed -e "s/@VERSION@/$VERSION-$BUILD/" -e "s/@ARCH@/$ARCH/" -e "s/@SIZE@/$SIZE/" -e "s/@DEPENDS@/$DEPENDS/" \
    -e "s/@MAINTAINER@/${THERMO_DEB_MAINTAINER:-Thermo developers <thermo@example.org>}/" \
    "$L/debian/control.in" > "$P/DEBIAN/control"
(cd "$P" && find . -type f ! -path './DEBIAN/*' -printf '%P\0' | LC_ALL=C sort -z | xargs -0 md5sum) > "$P/DEBIAN/md5sums"
chmod 0644 "$P/DEBIAN/control" "$P/DEBIAN/md5sums" "$P/DEBIAN/conffiles"
find "$P" -exec touch -h -d "@$SOURCE_DATE_EPOCH" {} +

mkdir -p "$OUT"
DEB=$OUT/thermo_${VERSION}-${BUILD}_${ARCH}.deb
dpkg-deb --root-owner-group -Zxz --build "$P" "$DEB" >/dev/null
SHA=$(sha256sum "$DEB" | cut -d' ' -f1)
cat > "$DEB.receipt.json" <<JSON
{"revision":"$REVISION","dirty":$DIRTY,"version":"$VERSION","build":$BUILD,"architecture":"$ARCH","minimumGlibc":"$GLIBC","sha256":"$SHA","size":$(stat -c %s "$DEB")}
JSON
echo "$DEB"
echo "  $VERSION (build $BUILD), $ARCH, glibc >= $GLIBC, $(stat -c %s "$DEB") bytes, sha256 $SHA${DIRTY:+, dirty=$DIRTY}"
