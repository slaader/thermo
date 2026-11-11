#!/bin/zsh
# Sign and stage a Windows release on the build Mac (Docs/UPDATES.md, "Windows: publishing").
#
#   Tools/publish-windows-release.sh --msi <Thermo.msi> [--out <feed dir>] [--dry-run]
#                                    [--keychain[:<account>] | --key-file <file>]… [--base-url <url>]
#                                    [--minimum-os <major.minor.build>] [--config-keys]
#
# The MSI is built on the PC (ports/installer/build-msi.ps1, later CI) from the same commit; this
# script never builds it. It writes the Windows half of the static feed (default <out> = Build/Feed):
#   <out>/windows/releases/<build>/Thermo-<version>-<build>-windows-x64.msi   immutable
#   <out>/windows/releases/<build>/stable.json                                 immutable copy of the envelope
#   <out>/windows/stable.json                                                  the only mutable file (written last)
# Never uploads or pushes; prints the rsync commands. Refuses unless:
#   - the tree is clean and Config/Version.txt is a final semver (single stable channel);
#   - the version AND build are strictly greater than every v* tag except v<version> itself when it
#     points at HEAD (one release = one tag for every platform), and than <out>/windows/stable.json and
#     every <out>/windows/releases/<build>; releases/<build> does not exist yet (artefacts are immutable);
#   - CHANGELOG.md has a "## [<version>]" entry (its body becomes the release notes);
#   - the file is a Windows Installer package (OLE compound file), at most 256 MiB, and — without
#     --dry-run — its receipt <msi>.receipt.json names HEAD, a clean tree, this version and build and
#     the MSI's SHA-256 (provenance; written by the PC build);
#   - the manifest's keys are exactly Config/UpdatePublicKeys.txt (the keys the MSI installs as
#     keys\UpdatePublicKeys.txt; the service's health check compares them after the install), at least
#     one signing key is among them, and (when a Windows release exists) at least one signing key is
#     trusted by that release, so installed PCs can verify it (two-key overlap during rotation);
#   - without --dry-run every signing key is listed in Config/UpdatePublicKeys.txt;
#   - the Rust client's own validation (`thermo update _validate-feed`, built from this tree) accepts
#     the staged envelope and package with the new keys and with the previous release's keys.
# Without --dry-run it then creates the annotated tag v<version> locally if it does not exist yet.
# Default key: --keychain (login Keychain, account ed25519), the same mechanism as publish-release.sh
# (Tools/release-key.swift). --dry-run accepts throwaway --key-file keys and a missing receipt.
# --config-keys (dry run only, end-to-end tests against an installed build that temporarily trusts a
# throwaway key): the manifest lists Config/UpdatePublicKeys.txt — what the MSI installs — although the
# envelope is signed with the throwaway key; validation then uses the signing keys.
set -eu
cd "${0:A:h:h}"
OUT= DRY=0 MSI= BASE_URL= MIN_OS=10.0.19041 CONFIG_KEYS=0
KEYS=()
while (( $# ));do
 case $1 in
  --out) OUT=$2;shift 2;; --dry-run) DRY=1;shift;; --msi) MSI=$2;shift 2;; --base-url) BASE_URL=${2%/};shift 2;;
  --minimum-os) MIN_OS=$2;shift 2;; --config-keys) CONFIG_KEYS=1;shift;;
  --key-file) KEYS+=(--key-file "${2:A}");shift 2;; --keychain|--keychain:*) KEYS+=($1);shift;;
  *) print -u2 "publish-windows-release: unknown argument $1";exit 2;;
 esac
done
die(){ print -u2 "publish-windows-release: $*";exit 1; }
(( ! CONFIG_KEYS || DRY )) || die "--config-keys is for --dry-run end-to-end tests only"
[[ -n $MSI ]] || die "--msi <Thermo.msi> is required (built on the PC from this commit)"
[[ -f $MSI ]] || die "$MSI does not exist"
MSI=${MSI:A}
(( ${#KEYS} )) || KEYS=(--keychain)
OUT=${OUT:-$PWD/Build/Feed};mkdir -p "$OUT/windows";OUT=${OUT:A};WOUT=$OUT/windows
VERSION=$(<Config/Version.txt);VERSION=${VERSION//[[:space:]]/}
BUILD=$(<Config/BuildNumber.txt);BUILD=${BUILD//[[:space:]]/}
[[ $BUILD == <-> ]] || die "Config/BuildNumber.txt is not a number"
[[ $MIN_OS =~ '^[0-9]+(\.[0-9]+){0,2}$' ]] || die "--minimum-os must be major[.minor[.build]]"

semver(){ python3 -I - "$@" <<'PY'
import re,sys
R=re.compile(r'(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-((?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*)(?:\.(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*))*))?$')
def key(v):
 m=R.match(v)
 if not m:return None
 pre=m.group(4)
 ids=[(0,int(x),'') if x.isdigit() else (1,0,x) for x in pre.split('.')] if pre else []
 return (int(m.group(1)),int(m.group(2)),int(m.group(3)),0 if pre else 1,ids)
op=sys.argv[1]
if op=='valid':sys.exit(0 if key(sys.argv[2]) else 1)
if op=='pre':sys.exit(0 if key(sys.argv[2])[3]==0 else 1)
if op=='lt':sys.exit(0 if key(sys.argv[2])<key(sys.argv[3]) else 1)
if op=='msi':
 k=key(sys.argv[2]);b=int(sys.argv[3])
 sys.exit(0 if k[0]<=255 and k[1]<=255 and 1<=b<=65535 else 1)
PY
}
semver valid "$VERSION" || die "Config/Version.txt is not semver: $VERSION"
semver pre "$VERSION" && die "prerelease $VERSION: Thermo has a single stable channel; publish final versions only"
semver msi "$VERSION" "$BUILD" || die "$VERSION (build $BUILD) does not fit an MSI ProductVersion (major.minor ≤ 255, build ≤ 65535)"

[[ -z "$(git status --porcelain)" ]] || die "working tree is not clean; commit first"
HEAD=$(git rev-parse HEAD)

NOTES=$(awk -v v="$VERSION" 'index($0,"## ["v"]")==1{on=1;next} on&&/^## /{exit} on{print}' CHANGELOG.md)
[[ -n ${NOTES//[[:space:]]/} ]] || die "CHANGELOG.md has no '## [$VERSION]' entry"

# Strictly increasing against every other tag (the release's own tag may already exist at HEAD:
# the Mac half of the same release creates it) …
TAG=v$VERSION
if git rev-parse -q --verify "refs/tags/$TAG" >/dev/null;then
 [[ $(git rev-list -n1 "$TAG") == $HEAD ]] || die "tag $TAG already exists on another commit: bump Config/Version.txt"
fi
for t in $(git tag -l 'v*');do
 [[ $t == $TAG ]] && continue
 semver valid "${t#v}" || continue
 semver lt "${t#v}" "$VERSION" || die "version not bumped: $VERSION is not newer than existing tag $t"
 TB=$(git show "$t:Config/BuildNumber.txt" 2>/dev/null | tr -d '[:space:]' || true)
 if [[ $TB == <-> ]] && (( TB >= BUILD ));then die "build not bumped: $BUILD is not newer than build $TB of $t";fi
done
# … and against the Windows feed (entry point and every immutable release).
manifest_of(){ python3 -I -c 'import base64,json,sys;print(base64.b64decode(json.load(open(sys.argv[1]))["manifest"]).decode())' "$1"; }
jget(){ python3 -I -c 'import json,sys;v=json.load(sys.stdin)[sys.argv[1]];print(v)' "$1"; }
PREV_KEYS=()
if [[ -f $WOUT/stable.json ]];then
 PREV=$(manifest_of "$WOUT/stable.json") || die "$WOUT/stable.json is not a signed envelope"
 [[ $(print -r -- "$PREV" | jget product) == cz.sgdovin.Thermo.windows ]] || die "$WOUT/stable.json is not a Windows manifest"
 OLD_BUILD=$(print -r -- "$PREV" | jget build)
 OLD_VERSION=$(print -r -- "$PREV" | jget version)
 (( OLD_BUILD < BUILD )) || die "$WOUT already publishes build $OLD_BUILD (≥ $BUILD)"
 semver lt "$OLD_VERSION" "$VERSION" || die "$WOUT already publishes $OLD_VERSION (≥ $VERSION)"
 PREV_KEYS=(${(f)"$(print -r -- "$PREV" | python3 -I -c 'import json,sys;[print(k) for k in json.load(sys.stdin)["keys"]]')"})
fi
setopt nullglob
for d in "$WOUT"/releases/<->(/);do (( ${d:t} < BUILD )) || die "$d exists: build $BUILD is not newer than every published Windows release (artefacts are immutable)";done
REL="$WOUT/releases/$BUILD"

# The package: a Windows Installer file within the cap, and (unless --dry-run) its provenance.
SIZE=$(stat -f %z "$MSI")
(( SIZE > 0 && SIZE <= 268435456 )) || die "$MSI is $SIZE bytes (limit 256 MiB)"
[[ $(head -c 8 "$MSI" | xxd -p) == d0cf11e0a1b11ae1 ]] || die "$MSI is not a Windows Installer package (no OLE compound-file header)"
SHA=$(shasum -a 256 "$MSI" | cut -d' ' -f1)
RECEIPT="$MSI.receipt.json"
if [[ -f $RECEIPT ]];then
 rj(){ python3 -I -c 'import json,sys;v=json.load(open(sys.argv[1]))[sys.argv[2]];print(str(v).lower() if isinstance(v,bool) else v)' "$RECEIPT" "$1"; }
 # Provenance: strict for a real release; a dry run (throwaway keys, local test MSIs built with
 # build-msi.ps1 -Dev) only warns. The SHA-256 must always match.
 prov(){ if (( DRY ));then print -u2 "publish-windows-release: warning (dry run): $*";else die "$*";fi; }
 [[ $(rj revision) == $HEAD ]] || prov "$MSI was built from $(rj revision), not HEAD $HEAD (stale package?)"
 [[ $(rj dirty) == false ]] || prov "$MSI was built from a dirty tree"
 [[ $(rj version) == $VERSION && $(rj build) == $BUILD ]] || prov "$MSI is $(rj version) (build $(rj build)), not $VERSION (build $BUILD)"
 [[ $(rj sha256) == $SHA ]] || die "$MSI no longer matches its receipt (SHA-256)"
elif (( DRY ));then
 print -u2 "publish-windows-release: warning: no receipt $RECEIPT (accepted with --dry-run only)"
else
 die "no build receipt $RECEIPT (revision, dirty, version, build, sha256 from the PC build)"
fi

# Keys: the manifest names exactly the committed key set; a signing key must be in it.
CONFIG=(${(f)"$(grep -v '^#' Config/UpdatePublicKeys.txt | sed '/^[[:space:]]*$/d' || true)"})
(( ${#CONFIG} )) || die "Config/UpdatePublicKeys.txt lists no key: installed PCs could never update again"
SIGNERS=()
for ((i=1;i<=${#KEYS};i++));do
 if [[ ${KEYS[i]} == --key-file ]];then SIGNERS+=("$(swift Tools/release-key.swift pubkey --key-file "${KEYS[i+1]}")");((i++))
 else ACC=${KEYS[i]#--keychain};ACC=${ACC#:};SIGNERS+=("$(swift Tools/release-key.swift pubkey --keychain --account "${ACC:-ed25519}")");fi
done
EMBEDS=0;for k in $SIGNERS;do (( ${CONFIG[(Ie)$k]} )) && EMBEDS=1;done
VALIDATE_KEYS=()
if (( ! EMBEDS && CONFIG_KEYS ));then
 print -u2 "publish-windows-release: dry run (--config-keys): manifest keys = Config/UpdatePublicKeys.txt, signed with throwaway key(s)"
 MANIFEST_KEYS=($CONFIG);VALIDATE_KEYS=($SIGNERS)
elif (( ! EMBEDS ));then
 (( DRY )) || die "no signing key (${(j:, :)SIGNERS}) is in Config/UpdatePublicKeys.txt"
 print -u2 "publish-windows-release: dry run: the manifest names the throwaway signing key(s) instead of Config/UpdatePublicKeys.txt"
 MANIFEST_KEYS=($SIGNERS)
else
 MANIFEST_KEYS=($CONFIG)
fi
if (( ${#PREV_KEYS} ));then
 OVERLAP=0;for k in $SIGNERS;do (( ${PREV_KEYS[(Ie)$k]} )) && OVERLAP=1;done
 (( OVERLAP )) || die "no signing key is trusted by the published Windows release (${(j:, :)PREV_KEYS}); installed PCs would reject this release"
fi
if (( ! DRY ));then for k in $SIGNERS;do (( ${CONFIG[(Ie)$k]} )) || die "signing key $k is not in Config/UpdatePublicKeys.txt";done;fi

[[ -z $BASE_URL || $BASE_URL == https://* ]] || die "--base-url must be an https:// URL (clients accept only https or feed-relative URLs)"
STAGE=$(mktemp -d "$WOUT/.publish.XXXXXXXX");trap 'rm -rf -- "$STAGE"' EXIT
NAME="Thermo-$VERSION-$BUILD-windows-x64.msi"
cp "$MSI" "$STAGE/$NAME"
URL=${BASE_URL:+$BASE_URL/}releases/$BUILD/$NAME
print -l -- "${MANIFEST_KEYS[@]}" > "$STAGE/keys-manifest.txt"
PKG="$STAGE/$NAME" SHA=$SHA SIZE=$SIZE VERSION=$VERSION BUILD=$BUILD MIN_OS=$MIN_OS URL=$URL NOTES=$NOTES HEAD=$HEAD KEYS_FILE="$STAGE/keys-manifest.txt" python3 -I - > "$STAGE/manifest.json" <<'PY'
import json,os,datetime
e=os.environ
keys=[l.strip() for l in open(e['KEYS_FILE']) if l.strip()]
m={'schema':2,'product':'cz.sgdovin.Thermo.windows','platform':'windows-x64','channel':'stable',
   'version':e['VERSION'],'build':int(e['BUILD']),'minimumOS':e['MIN_OS'],'url':e['URL'],
   'sha256':e['SHA'],'size':int(e['SIZE']),'keys':keys,'source':{'revision':e['HEAD'],'dirty':False},
   'notes':e['NOTES'].strip(),'publishedAt':datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')}
print(json.dumps(m,indent=2,sort_keys=True,ensure_ascii=False))
PY
swift Tools/release-key.swift seal "$STAGE/manifest.json" "${KEYS[@]}" > "$STAGE/stable.json"

# Validate with the Rust client's own code before writing any artefact: with the keys the release
# installs and with the keys installed PCs (the previous Windows release) trust.
print -u2 "Building the Rust client for validation (cargo, this Mac)…"
cargo build -q --manifest-path ports/Cargo.toml -p thermo-cli --bin thermo || die "cannot build the Rust client (thermo) for validation"
CLIENT=ports/target/debug/thermo
VALIDATE=("$CLIENT" update _validate-feed --envelope "$STAGE/stable.json" --archive "$STAGE/$NAME" --expect-build "$BUILD")
if (( ${#VALIDATE_KEYS} ));then print -l -- "${VALIDATE_KEYS[@]}" > "$STAGE/keys-validate.txt";else cp "$STAGE/keys-manifest.txt" "$STAGE/keys-validate.txt";fi
"${VALIDATE[@]}" --keys "$STAGE/keys-validate.txt" >/dev/null || die "the Windows client rejects this release (see above); nothing was published"
if (( ${#PREV_KEYS} ));then
 print -l -- "${PREV_KEYS[@]}" > "$STAGE/keys-prev.txt"
 "${VALIDATE[@]}" --keys "$STAGE/keys-prev.txt" >/dev/null || die "the release does not verify with the previous Windows release's keys; nothing was published"
fi
mkdir -p "$WOUT/releases"
mkdir "$REL" || die "$REL appeared meanwhile"
mv "$STAGE/$NAME" "$REL/$NAME"
cp "$STAGE/stable.json" "$REL/stable.json"
chmod 0644 "$REL/$NAME" "$REL/stable.json"
mv -f "$STAGE/stable.json" "$WOUT/stable.json" # entry point last (rename is atomic)
chmod 0644 "$WOUT/stable.json"

if (( DRY ));then
 print "Dry run: would create tag $TAG at ${HEAD[1,12]} (if missing)"
elif git rev-parse -q --verify "refs/tags/$TAG" >/dev/null;then
 print "Tag $TAG already at HEAD"
else
 git tag -a "$TAG" -m "Thermo $VERSION (build $BUILD)" && print "Created local tag $TAG (not pushed)"
fi
print "Windows release $VERSION (build $BUILD) → $WOUT"
print "  releases/$BUILD/$NAME  releases/$BUILD/stable.json  stable.json"
print "Upload (immutable release first, entry point last; Docs/UPDATES.md):"
print "  rsync -av --ignore-existing '$WOUT/releases/' mini_server:local-ai/runtime/thermo-updates/windows/releases/"
print "  rsync -av --delay-updates '$WOUT/stable.json' mini_server:local-ai/runtime/thermo-updates/windows/stable.json"
