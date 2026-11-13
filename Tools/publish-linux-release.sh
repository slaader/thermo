#!/bin/zsh
# Sign and stage a Linux release on the build Mac (Docs/UPDATES.md, "Linux: publishing").
#
#   Tools/publish-linux-release.sh --deb <thermo_<v>-<b>_amd64.deb> [--out <feed dir>] [--dry-run]
#                                  [--keychain[:<account>] | --key-file <file>]… [--base-url <url>]
#                                  [--config-keys]
#
# The .deb is built on Debian/Ubuntu (ports/installer/linux/build-deb.sh, later CI) from the same
# commit; this script never builds it. It writes the Linux half of the static feed (default <out> =
# Build/Feed):
#   <out>/linux/releases/<build>/thermo_<version>-<build>_amd64.deb   immutable
#   <out>/linux/releases/<build>/stable.json                          immutable copy of the envelope
#   <out>/linux/stable.json                                           the only mutable file (written last)
# Never uploads or pushes; prints the rsync commands. Refuses unless:
#   - the tree is clean and Config/Version.txt is a final semver (single stable channel);
#   - the version AND build are strictly greater than every v* tag except v<version> itself when it
#     points at HEAD (one release = one tag for every platform), and than <out>/linux/stable.json and
#     every <out>/linux/releases/<build>; releases/<build> does not exist yet (artefacts are immutable);
#   - CHANGELOG.md has a "## [<version>]" entry (its body becomes the release notes);
#   - the file is a Debian package (ar archive starting with debian-binary 2.0) of at most 128 MiB
#     whose control file says Package: thermo, Version: <version>-<build>, Architecture: amd64, and
#     — without --dry-run — its receipt <deb>.receipt.json names HEAD, a clean tree, this version and
#     build and the package's SHA-256 (provenance; written by build-deb.sh); minimumOS (the glibc the
#     binaries need) comes from the receipt;
#   - the manifest's keys are exactly Config/UpdatePublicKeys.txt (the keys the package installs as
#     /usr/share/thermo/keys/UpdatePublicKeys.txt; the updater's health check compares them after
#     the install), at least one signing key is among them, and (when a Linux release exists) at
#     least one signing key is trusted by that release (two-key overlap during rotation);
#   - without --dry-run every signing key is listed in Config/UpdatePublicKeys.txt;
#   - the Rust client's own validation (`thermo update _validate-feed`, built from this tree) accepts
#     the staged envelope and package with the new keys and with the previous release's keys.
# Without --dry-run it then creates the annotated tag v<version> locally if it does not exist yet.
# --dry-run accepts throwaway --key-file keys, a missing receipt (minimumOS 2.36 then) and a dev
# receipt (warnings). --config-keys (dry run only): the manifest lists Config/UpdatePublicKeys.txt
# although the envelope is signed with the throwaway key; validation then uses the signing keys.
set -eu
cd "${0:A:h:h}"
OUT= DRY=0 DEB= BASE_URL= MIN_OS= CONFIG_KEYS=0
KEYS=()
while (( $# ));do
 case $1 in
  --out) OUT=$2;shift 2;; --dry-run) DRY=1;shift;; --deb) DEB=$2;shift 2;; --base-url) BASE_URL=${2%/};shift 2;;
  --config-keys) CONFIG_KEYS=1;shift;;
  --key-file) KEYS+=(--key-file "${2:A}");shift 2;; --keychain|--keychain:*) KEYS+=($1);shift;;
  *) print -u2 "publish-linux-release: unknown argument $1";exit 2;;
 esac
done
die(){ print -u2 "publish-linux-release: $*";exit 1; }
(( ! CONFIG_KEYS || DRY )) || die "--config-keys is for --dry-run end-to-end tests only"
[[ -n $DEB ]] || die "--deb <thermo_<version>-<build>_amd64.deb> is required (built on Linux from this commit)"
[[ -f $DEB ]] || die "$DEB does not exist"
DEB=${DEB:A}
(( ${#KEYS} )) || KEYS=(--keychain)
OUT=${OUT:-$PWD/Build/Feed};mkdir -p "$OUT/linux";OUT=${OUT:A};WOUT=$OUT/linux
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
# … and against the Linux feed (entry point and every immutable release).
manifest_of(){ python3 -I -c 'import base64,json,sys;print(base64.b64decode(json.load(open(sys.argv[1]))["manifest"]).decode())' "$1"; }
jget(){ python3 -I -c 'import json,sys;v=json.load(sys.stdin)[sys.argv[1]];print(v)' "$1"; }
PREV_KEYS=()
if [[ -f $WOUT/stable.json ]];then
 PREV=$(manifest_of "$WOUT/stable.json") || die "$WOUT/stable.json is not a signed envelope"
 [[ $(print -r -- "$PREV" | jget product) == cz.sgdovin.Thermo.linux ]] || die "$WOUT/stable.json is not a Linux manifest"
 OLD_BUILD=$(print -r -- "$PREV" | jget build)
 OLD_VERSION=$(print -r -- "$PREV" | jget version)
 (( OLD_BUILD < BUILD )) || die "$WOUT already publishes build $OLD_BUILD (≥ $BUILD)"
 semver lt "$OLD_VERSION" "$VERSION" || die "$WOUT already publishes $OLD_VERSION (≥ $VERSION)"
 PREV_KEYS=(${(f)"$(print -r -- "$PREV" | python3 -I -c 'import json,sys;[print(k) for k in json.load(sys.stdin)["keys"]]')"})
fi
setopt nullglob
for d in "$WOUT"/releases/<->(/);do (( ${d:t} < BUILD )) || die "$d exists: build $BUILD is not newer than every published Linux release (artefacts are immutable)";done
REL="$WOUT/releases/$BUILD"

# The package: a Debian package within the cap whose control file is this release, and (unless
# --dry-run) its provenance.
SIZE=$(stat -f %z "$DEB")
(( SIZE > 0 && SIZE <= 134217728 )) || die "$DEB is $SIZE bytes (limit 128 MiB)"
CONTROL=$(python3 -I - "$DEB" <<'PY'
import io,lzma,sys,tarfile
d=open(sys.argv[1],'rb').read()
if d[:8]!=b'!<arch>\n':sys.exit('not an ar archive')
i=8;members={}
while i+60<=len(d):
 h=d[i:i+60];name=h[:16].decode().strip().rstrip('/');size=int(h[48:58]);data=d[i+60:i+60+size]
 members.setdefault('order',[]).append(name);members[name]=data;i+=60+size+(size&1)
o=members.get('order',[])
if not o or o[0]!='debian-binary' or members['debian-binary'].strip()!=b'2.0':sys.exit('no debian-binary 2.0 member first')
c=[n for n in o if n.startswith('control.tar')]
if not c:sys.exit('no control.tar member')
raw=members[c[0]]
if c[0].endswith('.zst'):sys.exit('control.tar.zst is not readable here: build with -Zxz (build-deb.sh does)')
t=tarfile.open(fileobj=io.BytesIO(raw))
f=next((m for m in t.getmembers() if m.name.lstrip('./')=='control'),None)
if f is None:sys.exit('no control file')
fields={}
for l in t.extractfile(f).read().decode().splitlines():
 if ':' in l and not l.startswith(' '):k,v=l.split(':',1);fields[k.strip()]=v.strip()
print('%s %s %s'%(fields.get('Package'),fields.get('Version'),fields.get('Architecture')))
PY
) || die "$DEB is not a Debian package ($CONTROL)"
[[ $CONTROL == "thermo $VERSION-$BUILD amd64" ]] || die "$DEB is '$CONTROL', not 'thermo $VERSION-$BUILD amd64'"
SHA=$(shasum -a 256 "$DEB" | cut -d' ' -f1)
RECEIPT="$DEB.receipt.json"
if [[ -f $RECEIPT ]];then
 rj(){ python3 -I -c 'import json,sys;v=json.load(open(sys.argv[1])).get(sys.argv[2],"");print(str(v).lower() if isinstance(v,bool) else v)' "$RECEIPT" "$1"; }
 # Provenance: strict for a real release; a dry run (throwaway keys, local --dev packages) only warns.
 prov(){ if (( DRY ));then print -u2 "publish-linux-release: warning (dry run): $*";else die "$*";fi; }
 [[ $(rj revision) == $HEAD ]] || prov "$DEB was built from $(rj revision), not HEAD $HEAD (stale package?)"
 [[ $(rj dirty) == false ]] || prov "$DEB was built from a dirty tree"
 [[ $(rj version) == $VERSION && $(rj build) == $BUILD ]] || prov "$DEB is $(rj version) (build $(rj build)), not $VERSION (build $BUILD)"
 [[ $(rj sha256) == $SHA ]] || die "$DEB no longer matches its receipt (SHA-256)"
 MIN_OS=$(rj minimumGlibc)
elif (( DRY ));then
 print -u2 "publish-linux-release: warning: no receipt $RECEIPT (accepted with --dry-run only; minimumOS 2.36)"
else
 die "no build receipt $RECEIPT (revision, dirty, version, build, sha256, minimumGlibc from build-deb.sh)"
fi
MIN_OS=${MIN_OS:-2.36}
[[ $MIN_OS =~ '^[0-9]+\.[0-9]+$' ]] || die "minimumGlibc '$MIN_OS' in the receipt is not major.minor"

# Keys: the manifest names exactly the committed key set; a signing key must be in it.
CONFIG=(${(f)"$(grep -v '^#' Config/UpdatePublicKeys.txt | sed '/^[[:space:]]*$/d' || true)"})
(( ${#CONFIG} )) || die "Config/UpdatePublicKeys.txt lists no key: installed computers could never update again"
SIGNERS=()
for ((i=1;i<=${#KEYS};i++));do
 if [[ ${KEYS[i]} == --key-file ]];then SIGNERS+=("$(swift Tools/release-key.swift pubkey --key-file "${KEYS[i+1]}")");((i++))
 else ACC=${KEYS[i]#--keychain};ACC=${ACC#:};SIGNERS+=("$(swift Tools/release-key.swift pubkey --keychain --account "${ACC:-ed25519}")");fi
done
EMBEDS=0;for k in $SIGNERS;do (( ${CONFIG[(Ie)$k]} )) && EMBEDS=1;done
VALIDATE_KEYS=()
if (( ! EMBEDS && CONFIG_KEYS ));then
 print -u2 "publish-linux-release: dry run (--config-keys): manifest keys = Config/UpdatePublicKeys.txt, signed with throwaway key(s)"
 MANIFEST_KEYS=($CONFIG);VALIDATE_KEYS=($SIGNERS)
elif (( ! EMBEDS ));then
 (( DRY )) || die "no signing key (${(j:, :)SIGNERS}) is in Config/UpdatePublicKeys.txt"
 print -u2 "publish-linux-release: dry run: the manifest names the throwaway signing key(s) instead of Config/UpdatePublicKeys.txt"
 MANIFEST_KEYS=($SIGNERS)
else
 MANIFEST_KEYS=($CONFIG)
fi
if (( ${#PREV_KEYS} ));then
 OVERLAP=0;for k in $SIGNERS;do (( ${PREV_KEYS[(Ie)$k]} )) && OVERLAP=1;done
 (( OVERLAP )) || die "no signing key is trusted by the published Linux release (${(j:, :)PREV_KEYS}); installed computers would reject this release"
fi
if (( ! DRY ));then for k in $SIGNERS;do (( ${CONFIG[(Ie)$k]} )) || die "signing key $k is not in Config/UpdatePublicKeys.txt";done;fi

[[ -z $BASE_URL || $BASE_URL == https://* ]] || die "--base-url must be an https:// URL (clients accept only https or feed-relative URLs)"
STAGE=$(mktemp -d "$WOUT/.publish.XXXXXXXX");trap 'rm -rf -- "$STAGE"' EXIT
NAME="thermo_$VERSION-${BUILD}_amd64.deb"
cp "$DEB" "$STAGE/$NAME"
URL=${BASE_URL:+$BASE_URL/}releases/$BUILD/$NAME
print -l -- "${MANIFEST_KEYS[@]}" > "$STAGE/keys-manifest.txt"
PKG="$STAGE/$NAME" SHA=$SHA SIZE=$SIZE VERSION=$VERSION BUILD=$BUILD MIN_OS=$MIN_OS URL=$URL NOTES=$NOTES HEAD=$HEAD KEYS_FILE="$STAGE/keys-manifest.txt" python3 -I - > "$STAGE/manifest.json" <<'PY'
import json,os,datetime
e=os.environ
keys=[l.strip() for l in open(e['KEYS_FILE']) if l.strip()]
m={'schema':2,'product':'cz.sgdovin.Thermo.linux','platform':'linux-x64','channel':'stable',
   'version':e['VERSION'],'build':int(e['BUILD']),'minimumOS':e['MIN_OS'],'package':'thermo','architecture':'amd64','url':e['URL'],
   'sha256':e['SHA'],'size':int(e['SIZE']),'keys':keys,'source':{'revision':e['HEAD'],'dirty':False},
   'notes':e['NOTES'].strip(),'publishedAt':datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')}
print(json.dumps(m,indent=2,sort_keys=True,ensure_ascii=False))
PY
swift Tools/release-key.swift seal "$STAGE/manifest.json" "${KEYS[@]}" > "$STAGE/stable.json"

# Validate with the Rust client's own code before writing any artefact: with the keys the release
# installs and with the keys installed computers (the previous Linux release) trust.
print -u2 "Building the Rust client for validation (cargo, this Mac)…"
cargo build -q --manifest-path ports/Cargo.toml -p thermo-cli --bin thermo || die "cannot build the Rust client (thermo) for validation"
CLIENT=ports/target/debug/thermo
VALIDATE=("$CLIENT" update _validate-feed --envelope "$STAGE/stable.json" --archive "$STAGE/$NAME" --expect-build "$BUILD")
if (( ${#VALIDATE_KEYS} ));then print -l -- "${VALIDATE_KEYS[@]}" > "$STAGE/keys-validate.txt";else cp "$STAGE/keys-manifest.txt" "$STAGE/keys-validate.txt";fi
"${VALIDATE[@]}" --keys "$STAGE/keys-validate.txt" >/dev/null || die "the Linux client rejects this release (see above); nothing was published"
if (( ${#PREV_KEYS} ));then
 print -l -- "${PREV_KEYS[@]}" > "$STAGE/keys-prev.txt"
 "${VALIDATE[@]}" --keys "$STAGE/keys-prev.txt" >/dev/null || die "the release does not verify with the previous Linux release's keys; nothing was published"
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
print "Linux release $VERSION (build $BUILD) → $WOUT"
print "  releases/$BUILD/$NAME  releases/$BUILD/stable.json  stable.json"
print "Upload (immutable release first, entry point last; Docs/UPDATES.md):"
print "  rsync -av --ignore-existing '$WOUT/releases/' mini_server:local-ai/runtime/thermo-updates/linux/releases/"
print "  rsync -av --delay-updates '$WOUT/stable.json' mini_server:local-ai/runtime/thermo-updates/linux/stable.json"
