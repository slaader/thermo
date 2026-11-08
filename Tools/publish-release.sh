#!/bin/zsh
# Build, package and sign a Thermo release into a feed directory (Docs/UPDATES.md, "Publishing").
#
#   Tools/publish-release.sh [--out <feed dir>] [--app <Thermo.app>] [--dry-run]
#                            [--keychain[:<account>] | --key-file <file>]… [--base-url <url>]
#
# Writes the static feed layout served by Caddy (default <out> = Build/Feed):
#   <out>/releases/<build>/Thermo-<version>-<build>.zip   immutable
#   <out>/releases/<build>/stable.json                     immutable copy of the signed envelope
#   <out>/stable.json                                      the only mutable file (written last)
# Never uploads; prints the rsync commands. Refuses unless:
#   - the tree is clean and Config/Version.txt is a final semver (single channel: no prereleases);
#   - version AND build are strictly greater than every v* tag and than <out>/stable.json and every
#     <out>/releases/<build>; releases/<build> does not exist yet (artefacts are immutable);
#   - CHANGELOG.md has a "## [<version>]" entry (its body becomes the release notes);
#   - the app's build receipt (<app>.receipt.json) matches HEAD, is not dirty, matches the app
#     (CDHash, helpers), was made with the toolchain in Config/Toolchain.txt, and Info.plist carries
#     the same ThermoSourceRevision (so --app cannot publish stale code);
#   - the app embeds update keys equal to Config/UpdatePublicKeys.txt, at least one signing key is
#     embedded in the app, and (when a previous release exists) at least one signing key is trusted
#     by the previous release, so installed Macs can verify it (two-key overlap during rotation);
#   - without --dry-run every signing key is listed in Config/UpdatePublicKeys.txt.
# Without --dry-run it then creates the annotated tag v<version> locally (no push).
# Default key: --keychain (login Keychain, account ed25519). --dry-run accepts throwaway --key-file keys.
set -eu
cd "${0:A:h:h}"
OUT= DRY=0 APP= BASE_URL=
KEYS=()
while (( $# ));do
 case $1 in
  --out) OUT=$2;shift 2;; --dry-run) DRY=1;shift;; --app) APP=$2;shift 2;; --base-url) BASE_URL=${2%/};shift 2;;
  --key-file) KEYS+=(--key-file "${2:A}");shift 2;; --keychain|--keychain:*) KEYS+=($1);shift;;
  *) print -u2 "publish-release: unknown argument $1";exit 2;;
 esac
done
die(){ print -u2 "publish-release: $*";exit 1; }
(( ${#KEYS} )) || KEYS=(--keychain)
OUT=${OUT:-$PWD/Build/Feed};mkdir -p "$OUT";OUT=${OUT:A}
VERSION=$(<Config/Version.txt);VERSION=${VERSION//[[:space:]]/}
BUILD=$(<Config/BuildNumber.txt);BUILD=${BUILD//[[:space:]]/}
[[ $BUILD == <-> ]] || die "Config/BuildNumber.txt is not a number"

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
PY
}
semver valid "$VERSION" || die "Config/Version.txt is not semver: $VERSION"
semver pre "$VERSION" && die "prerelease $VERSION: Thermo has a single stable channel; publish final versions only"

# Clean tree: the release must be reproducible from the tagged commit.
[[ -z "$(git status --porcelain)" ]] || die "working tree is not clean; commit first"
HEAD=$(git rev-parse HEAD)

NOTES=$(awk -v v="$VERSION" 'index($0,"## ["v"]")==1{on=1;next} on&&/^## /{exit} on{print}' CHANGELOG.md)
[[ -n ${NOTES//[[:space:]]/} ]] || die "CHANGELOG.md has no '## [$VERSION]' entry"

# Strictly increasing version and build against every tag …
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
# … and against the feed directory (entry point and every immutable release).
manifest_of(){ python3 -I -c 'import base64,json,sys;print(base64.b64decode(json.load(open(sys.argv[1]))["manifest"]).decode())' "$1"; }
PREV_KEYS=()
if [[ -f $OUT/stable.json ]];then
 PREV=$(manifest_of "$OUT/stable.json") || die "$OUT/stable.json is not a signed envelope"
 OLD_BUILD=$(print -r -- "$PREV" | plutil -extract build raw -o - -)
 OLD_VERSION=$(print -r -- "$PREV" | plutil -extract version raw -o - -)
 (( OLD_BUILD < BUILD )) || die "$OUT already publishes build $OLD_BUILD (≥ $BUILD)"
 semver lt "$OLD_VERSION" "$VERSION" || die "$OUT already publishes $OLD_VERSION (≥ $VERSION)"
 PREV_KEYS=(${(f)"$(print -r -- "$PREV" | python3 -I -c 'import json,sys;[print(k) for k in json.load(sys.stdin)["keys"]]')"})
fi
setopt nullglob
for d in "$OUT"/releases/<->(/);do (( ${d:t} < BUILD )) || die "$d exists: build $BUILD is not newer than every published release (artefacts are immutable)";done
REL="$OUT/releases/$BUILD"

# Build (with the committed build number) or take the given app; either way it must carry a
# receipt for exactly HEAD.
if [[ -z $APP ]];then
 THERMO_BUILD=$BUILD Tools/build-app.sh >/dev/null
 APP=$PWD/Build/Thermo.app
 [[ -z "$(git status --porcelain)" ]] || die "the build modified tracked files; commit them and rerun"
fi
APP=${APP:A}
RECEIPT="$APP.receipt.json"
[[ -f $RECEIPT ]] || die "no build receipt $RECEIPT (build with Tools/build-app.sh)"
python3 -I Tools/build-receipt.py --check "$APP" "$RECEIPT" || die "$APP no longer matches its build receipt"
rj(){ python3 -I -c 'import json,sys;v=json.load(open(sys.argv[1]))[sys.argv[2]];print(str(v).lower() if isinstance(v,bool) else v)' "$RECEIPT" "$1"; }
[[ $(rj revision) == $HEAD ]] || die "$APP was built from $(rj revision), not HEAD $HEAD (stale --app?)"
[[ $(rj dirty) == false ]] || die "$APP was built from a dirty tree"
[[ "$(rj toolchain)" == "$(grep -v '^#' Config/Toolchain.txt)" ]] || die "$APP was built with another toolchain than Config/Toolchain.txt"
[[ $(plutil -extract ThermoSourceRevision raw -o - "$APP/Contents/Info.plist") == $HEAD ]] || die "$APP Info.plist revision is not HEAD"
[[ $(plutil -extract CFBundleShortVersionString raw -o - "$APP/Contents/Info.plist") == $VERSION ]] || die "$APP is not version $VERSION"
[[ $(plutil -extract CFBundleVersion raw -o - "$APP/Contents/Info.plist") == $BUILD ]] || die "$APP is not build $BUILD"
codesign --verify --deep --strict "$APP"
[[ -x $APP/Contents/Helpers/thermo-update-root ]] || die "$APP has no thermo-update-root"

# Keys: the app must embed exactly the committed key set, and it must contain a signing key.
EMBEDDED=(${(f)"$(plutil -extract ThermoUpdatePublicKeys json -o - "$APP/Contents/Info.plist" 2>/dev/null | python3 -I -c 'import json,sys;[print(k) for k in json.load(sys.stdin)]' || true)"})
CONFIG=(${(f)"$(grep -v '^#' Config/UpdatePublicKeys.txt | sed '/^[[:space:]]*$/d' || true)"})
(( ${#EMBEDDED} )) || die "$APP embeds no update public key: installed builds could never update again (add the key to Config/UpdatePublicKeys.txt and rebuild)"
[[ "${(oj:\n:)EMBEDDED}" == "${(oj:\n:)CONFIG}" ]] || die "$APP embeds keys that differ from Config/UpdatePublicKeys.txt"
SIGNERS=()
for ((i=1;i<=${#KEYS};i++));do
 if [[ ${KEYS[i]} == --key-file ]];then SIGNERS+=("$(swift Tools/release-key.swift pubkey --key-file "${KEYS[i+1]}")");((i++))
 else ACC=${KEYS[i]#--keychain};ACC=${ACC#:};SIGNERS+=("$(swift Tools/release-key.swift pubkey --keychain --account "${ACC:-ed25519}")");fi
done
EMBEDS_SIGNER=0;for k in $SIGNERS;do (( ${EMBEDDED[(Ie)$k]} )) && EMBEDS_SIGNER=1;done
(( EMBEDS_SIGNER )) || die "$APP does not embed any signing key (${(j:, :)SIGNERS}); during a rotation sign with both keys"
if (( ${#PREV_KEYS} ));then
 OVERLAP=0;for k in $SIGNERS;do (( ${PREV_KEYS[(Ie)$k]} )) && OVERLAP=1;done
 (( OVERLAP )) || die "no signing key is trusted by the published release (${(j:, :)PREV_KEYS}); installed Macs would reject this release"
fi
if (( ! DRY ));then for k in $SIGNERS;do (( ${CONFIG[(Ie)$k]} )) || die "signing key $k is not in Config/UpdatePublicKeys.txt";done;fi

[[ -z $BASE_URL || $BASE_URL == https://* ]] || die "--base-url must be an https:// URL (clients accept only https or feed-relative URLs)"
# Package into a private staging directory, then publish into place.
STAGE=$(mktemp -d "$OUT/.publish.XXXXXXXX");trap 'rm -rf -- "$STAGE"' EXIT
ZIP_NAME="Thermo-$VERSION-$BUILD.zip"
ditto -c -k --keepParent "$APP" "$STAGE/$ZIP_NAME"
URL=${BASE_URL:+$BASE_URL/}releases/$BUILD/$ZIP_NAME
MIN_OS=$(plutil -extract LSMinimumSystemVersion raw -o - "$APP/Contents/Info.plist")
ZIP="$STAGE/$ZIP_NAME" RECEIPT=$RECEIPT VERSION=$VERSION BUILD=$BUILD MIN_OS=$MIN_OS URL=$URL NOTES=$NOTES HEAD=$HEAD python3 -I - > "$STAGE/manifest.json" <<'PY'
import hashlib,json,os,datetime
e=os.environ
r=json.load(open(e['RECEIPT']))
h=hashlib.sha256()
with open(e['ZIP'],'rb') as f:
 for b in iter(lambda:f.read(1<<20),b''):h.update(b)
m={'schema':2,'product':'cz.sgdovin.Thermo','channel':'stable','version':e['VERSION'],'build':int(e['BUILD']),'minimumOS':e['MIN_OS'],'url':e['URL'],
   'sha256':h.hexdigest(),'size':os.path.getsize(e['ZIP']),
   'helpers':{'traceSha256':r['helpers']['traceSha256'],'agentSha256':r['helpers']['agentSha256']},
   'keys':r['keys'],'source':{'revision':e['HEAD'],'dirty':False},
   'notes':e['NOTES'].strip(),'publishedAt':datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')}
print(json.dumps(m,indent=2,sort_keys=True,ensure_ascii=False))
PY
swift Tools/release-key.swift seal "$STAGE/manifest.json" "${KEYS[@]}" > "$STAGE/stable.json"
# Validate with the client's own code (the app being published), before writing any artefact:
# with the keys the NEW app embeds and with the keys installed Macs (the previous release) trust.
print -l -- "${EMBEDDED[@]}" > "$STAGE/keys-new.txt"
VALIDATE=("$APP/Contents/MacOS/Thermo" update _validate-feed --envelope "$STAGE/stable.json" --archive "$STAGE/$ZIP_NAME" --expect-build "$BUILD")
"${VALIDATE[@]}" --keys "$STAGE/keys-new.txt" >/dev/null || die "the client rejects this release (see above); nothing was published"
if (( ${#PREV_KEYS} ));then
 print -l -- "${PREV_KEYS[@]}" > "$STAGE/keys-prev.txt"
 "${VALIDATE[@]}" --keys "$STAGE/keys-prev.txt" >/dev/null || die "the release does not verify with the previous release's keys; nothing was published"
fi
mkdir -p "$OUT/releases"
mkdir "$REL" || die "$REL appeared meanwhile"
mv "$STAGE/$ZIP_NAME" "$REL/$ZIP_NAME"
cp "$STAGE/stable.json" "$REL/stable.json"
chmod 0644 "$REL/$ZIP_NAME" "$REL/stable.json"
mv -f "$STAGE/stable.json" "$OUT/stable.json" # entry point last (rename is atomic)
chmod 0644 "$OUT/stable.json"

if (( DRY ));then
 print "Dry run: would create tag $TAG at ${HEAD[1,12]}"
elif git rev-parse -q --verify "refs/tags/$TAG" >/dev/null;then
 print "Tag $TAG already at HEAD"
else
 git tag -a "$TAG" -m "Thermo $VERSION (build $BUILD)" && print "Created local tag $TAG (not pushed)"
fi
print "Release $VERSION (build $BUILD) → $OUT"
print "  releases/$BUILD/$ZIP_NAME  releases/$BUILD/stable.json  stable.json"
print "Upload (immutable release first, entry point last; Docs/UPDATES.md):"
print "  rsync -av --ignore-existing '$OUT/releases/' mini_server:local-ai/runtime/thermo-updates/releases/"
print "  rsync -av --delay-updates '$OUT/stable.json' mini_server:local-ai/runtime/thermo-updates/stable.json"
