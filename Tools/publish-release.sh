#!/bin/zsh
# Build, package and sign a Thermo release for the update feed (Docs/UPDATES.md).
#
#   Tools/publish-release.sh [--channel stable|beta] [--out <dir>] [--dry-run]
#                            [--key-file <file>] [--app <Thermo.app>] [--base-url <url>]
#
# Writes <out>/<channel>/{manifest.json,manifest.sig,Thermo-<version>-<build>.zip}. Never uploads.
# Refuses unless: the tree is clean, Config/Version.txt is semver and newer than every v* tag
# (or its tag already points at HEAD), the build is newer than the last tagged build and than
# the manifest already in <out>, CHANGELOG.md has a "## [<version>]" entry, and prereleases go
# to beta only. Without --dry-run it then creates the annotated tag v<version> locally (no push).
# --dry-run: same checks and outputs, no tag; the signing key may be a throwaway --key-file that
# is not listed in Config/UpdatePublicKeys.txt.
# --app: package an existing build instead of running Tools/build-app.sh (its Info.plist must
# match Config/Version.txt and Config/BuildNumber.txt).
set -eu
cd "${0:A:h:h}"
CHANNEL=stable OUT= DRY=0 KEY_FILE= APP= BASE_URL=
while (( $# ));do
 case $1 in
  --channel) CHANNEL=$2;shift 2;; --out) OUT=$2;shift 2;; --dry-run) DRY=1;shift;;
  --key-file) KEY_FILE=$2;shift 2;; --app) APP=$2;shift 2;; --base-url) BASE_URL=${2%/};shift 2;;
  *) print -u2 "publish-release: unknown argument $1";exit 2;;
 esac
done
die(){ print -u2 "publish-release: $*";exit 1; }
[[ $CHANNEL == stable || $CHANNEL == beta ]] || die "--channel must be stable or beta"
OUT=${OUT:-$PWD/Build/Releases}
VERSION=$(<Config/Version.txt);VERSION=${VERSION//[[:space:]]/}
BUILD=$(<Config/BuildNumber.txt);BUILD=${BUILD//[[:space:]]/}
[[ $BUILD == <-> ]] || die "Config/BuildNumber.txt is not a number"

semver(){ python3 - "$@" <<'PY'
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
if semver pre "$VERSION" && [[ $CHANNEL == stable ]];then die "prerelease $VERSION may only be published to beta";fi

# Clean tree: the release must be reproducible from the tagged commit.
[[ -z "$(git status --porcelain)" ]] || die "working tree is not clean; commit first"
HEAD=$(git rev-parse HEAD)

# CHANGELOG entry (Keep a Changelog: "## [0.7.0] - 2026-11-07"); its body becomes the notes.
NOTES=$(awk -v v="$VERSION" 'index($0,"## ["v"]")==1{on=1;next} on&&/^## /{exit} on{print}' CHANGELOG.md)
[[ -n ${NOTES//[[:space:]]/} ]] || die "CHANGELOG.md has no '## [$VERSION]' entry"

# Version must be bumped against every existing tag.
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
DEST="$OUT/$CHANNEL"
if [[ -f $DEST/manifest.json ]];then
 OLD_BUILD=$(plutil -extract build raw -o - "$DEST/manifest.json")
 OLD_VERSION=$(plutil -extract version raw -o - "$DEST/manifest.json")
 (( OLD_BUILD < BUILD )) || die "$DEST already publishes build $OLD_BUILD (≥ $BUILD)"
 semver lt "$OLD_VERSION" "$VERSION" || die "$DEST already publishes $OLD_VERSION (≥ $VERSION)"
fi

# Build (without auto-incrementing the build number) or take the given app.
if [[ -z $APP ]];then
 THERMO_BUILD=$BUILD Tools/build-app.sh >/dev/null
 APP=$PWD/Build/Thermo.app
 [[ -z "$(git status --porcelain)" ]] || die "the build modified tracked files (e.g. ExpectedHelper.h); commit them and rerun"
fi
APP=${APP:A}
[[ $(plutil -extract CFBundleShortVersionString raw -o - "$APP/Contents/Info.plist") == $VERSION ]] || die "$APP is not version $VERSION"
[[ $(plutil -extract CFBundleVersion raw -o - "$APP/Contents/Info.plist") == $BUILD ]] || die "$APP is not build $BUILD"
codesign --verify --deep --strict "$APP"
[[ -f $APP/Contents/Resources/update-install.sh ]] || die "$APP has no update-install.sh"

mkdir -p "$DEST"
ZIP_NAME="Thermo-$VERSION-$BUILD.zip"
rm -f "$DEST/$ZIP_NAME"
ditto -c -k --keepParent "$APP" "$DEST/$ZIP_NAME"
URL=${BASE_URL:+$BASE_URL/}$ZIP_NAME
MIN_OS=$(plutil -extract LSMinimumSystemVersion raw -o - "$APP/Contents/Info.plist")
TMP_MANIFEST="$DEST/.manifest.json.$$"
ZIP="$DEST/$ZIP_NAME" APP="$APP" CHANNEL=$CHANNEL VERSION=$VERSION BUILD=$BUILD MIN_OS=$MIN_OS URL=$URL NOTES=$NOTES python3 - > "$TMP_MANIFEST" <<'PY'
import hashlib,json,os,datetime
e=os.environ
def sha(p):
 h=hashlib.sha256()
 with open(p,'rb') as f:
  for b in iter(lambda:f.read(1<<20),b''):h.update(b)
 return h.hexdigest()
m={'schema':1,'channel':e['CHANNEL'],'version':e['VERSION'],'build':int(e['BUILD']),'minimumOS':e['MIN_OS'],'url':e['URL'],
   'sha256':sha(e['ZIP']),'size':os.path.getsize(e['ZIP']),
   'helpers':{'traceSha256':sha(e['APP']+'/Contents/Helpers/thermo-trace'),'agentSha256':sha(e['APP']+'/Contents/Helpers/thermo-agent')},
   'notes':e['NOTES'].strip(),'publishedAt':datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')}
print(json.dumps(m,indent=2,sort_keys=True,ensure_ascii=False))
PY

# Sign the exact manifest bytes.
KEY_ARGS=(--keychain);[[ -n $KEY_FILE ]] && KEY_ARGS=(--key-file "$KEY_FILE")
PUB=$(swift Tools/release-key.swift pubkey "${KEY_ARGS[@]}")
swift Tools/release-key.swift sign "$TMP_MANIFEST" "${KEY_ARGS[@]}" > "$DEST/.manifest.sig.$$"
swift Tools/release-key.swift verify "$TMP_MANIFEST" "$DEST/.manifest.sig.$$" "$PUB" >/dev/null
if ! grep -qxF "$PUB" Config/UpdatePublicKeys.txt;then
 (( DRY )) || die "the signing key is not in Config/UpdatePublicKeys.txt: installed apps would reject this release"
 print -u2 "publish-release: warning: signing key $PUB is not embedded (dry run; use 'thermo update check --trust-key')"
fi
if ! plutil -extract ThermoUpdatePublicKeys xml1 -o - "$APP/Contents/Info.plist" | grep -qF "$PUB";then
 print -u2 "publish-release: warning: this build does not embed the signing key; a later build must, or its updates will be rejected"
fi
# Manifest and signature replace the previous ones together (zip first, then sig, then manifest).
mv -f "$DEST/.manifest.sig.$$" "$DEST/manifest.sig"
mv -f "$TMP_MANIFEST" "$DEST/manifest.json"

if (( DRY ));then
 print "Dry run: would create tag $TAG at ${HEAD[1,12]}"
elif git rev-parse -q --verify "refs/tags/$TAG" >/dev/null;then
 print "Tag $TAG already at HEAD"
else
 git tag -a "$TAG" -m "Thermo $VERSION (build $BUILD)" && print "Created local tag $TAG (not pushed)"
fi
print "Release $VERSION (build $BUILD) → $DEST"
print "  manifest.json  manifest.sig  $ZIP_NAME"
print "Upload these three files to the feed (Docs/UPDATES.md); upload the zip before manifest.sig and manifest.json."
