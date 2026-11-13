#!/bin/zsh
# Tests of Tools/publish-linux-release.sh (Docs/UPDATES.md, "Linux: publishing"): run on the build
# Mac. Works in a throwaway clone of HEAD plus the working tree (tags removed), with throwaway keys
# and fake .deb files (an ar archive with debian-binary and a control.tar.xz, written by Python);
# never touches Build/Feed or the Keychain.
#   Tools/test-publish-linux-release.sh
set -u
ROOT=${0:A:h:h}
W=$(mktemp -d "${TMPDIR:-/tmp}/thermo-publinux-test.XXXXXX");trap 'rm -rf -- "$W"' EXIT
pass=0 fail=0
ok(){ print "ok    $1";pass=$((pass+1)); }
bad(){ print "FAIL  $1";fail=$((fail+1)); }
expect(){ local want=$1 name=$2;shift 2;local out;out=$("$@" 2>&1);local c=$?
 if [[ $want == 0 ]];then (( c == 0 )) && ok "$name" || { bad "$name (exit $c)";print -r -- "$out" | tail -3; }
 else (( c != 0 )) && [[ $out == *$want* ]] && ok "$name" || { bad "$name (exit $c)";print -r -- "$out" | tail -3; };fi; }
git clone -q --no-hardlinks "$ROOT" "$W/r"
rsync -a --exclude .git --exclude target --exclude node_modules --exclude Build --exclude dist "$ROOT/" "$W/r/"
cd "$W/r"
for t in $(git tag -l);do git tag -d "$t" >/dev/null;done
commit(){ git add -A;git -c user.name=t -c user.email=t@example.invalid commit -qm "$1" >/dev/null; }
release(){ echo "$1" > Config/Version.txt;echo "$2" > Config/BuildNumber.txt
 python3 -I -c "import sys;p='CHANGELOG.md';c=open(p).read();i=c.index('\n## [')+1;open(p,'w').write(c[:i]+'## [$1] - 2026-11-13 (build $2)\n\n- test\n\n'+c[i:])"
 commit "release $1"; }
swift Tools/release-key.swift keygen --out "$W/k1" >/dev/null 2>&1
swift Tools/release-key.swift keygen --out "$W/k2" >/dev/null 2>&1
# deb <file> <version-build> [package] [arch]: a minimal Debian package (ar: debian-binary, control.tar.xz, data.tar.xz).
deb(){ python3 -I - "$1" "$2" "${3:-thermo}" "${4:-amd64}" <<'PY'
import io,os,sys,tarfile
out,ver,pkg,arch=sys.argv[1:]
def tar(files):
 b=io.BytesIO()
 with tarfile.open(fileobj=b,mode='w:xz') as t:
  for n,d in files:
   i=tarfile.TarInfo(n);i.size=len(d);t.addfile(i,io.BytesIO(d))
 return b.getvalue()
ctl=f"Package: {pkg}\nVersion: {ver}\nArchitecture: {arch}\nMaintainer: t <t@example.org>\nDescription: test\n".encode()
members=[('debian-binary',b'2.0\n'),('control.tar.xz',tar([('./control',ctl)])),('data.tar.xz',tar([('./usr/bin/x',os.urandom(2048))]))]
with open(out,'wb') as f:
 f.write(b'!<arch>\n')
 for n,d in members:
  f.write(f'{n:<16}{0:<12}{0:<6}{0:<6}{100644:<8}{len(d):<10}`\n'.encode());f.write(d)
  if len(d)%2:f.write(b'\n')
PY
}
receipt(){ printf '{"revision":"%s","dirty":%s,"version":"%s","build":%s,"sha256":"%s","minimumGlibc":"2.36"}' "$2" "$3" "$4" "$5" "$(shasum -a 256 "$1"|cut -d' ' -f1)" > "$1.receipt.json"; }
P=Tools/publish-linux-release.sh F=$W/feed
commit tool
release 9.0.0 9000
deb "$W/a.deb" 9.0.0-9000
expect 0 "dry run publishes the Linux feed layout" $P --deb "$W/a.deb" --dry-run --key-file "$W/k1" --out $F
[[ -f $F/linux/stable.json && -f $F/linux/releases/9000/thermo_9.0.0-9000_amd64.deb && -f $F/linux/releases/9000/stable.json ]] && ok "layout" || bad "layout"
m=$(python3 -I -c "import base64,json;print(json.loads(base64.b64decode(json.load(open('$F/linux/stable.json'))['manifest'])))")
[[ $m == *cz.sgdovin.Thermo.linux* && $m == *linux-x64* && $m == *"'minimumOS': '2.36'"* ]] && ok "manifest product, platform, minimumOS" || bad "manifest: $m"
expect "already publishes build" "same build again is refused" $P --deb "$W/a.deb" --dry-run --key-file "$W/k1" --out $F
release 9.0.1 9001
head -c 4096 /dev/urandom > "$W/not.deb"
expect "not a Debian package" "a non-deb is refused" $P --deb "$W/not.deb" --dry-run --key-file "$W/k1" --out $F
deb "$W/old.deb" 9.0.0-9000
expect "not 'thermo 9.0.1-9001 amd64'" "a package of another version is refused" $P --deb "$W/old.deb" --dry-run --key-file "$W/k1" --out $F
deb "$W/evil.deb" 9.0.1-9001 thermo-evil
expect "not 'thermo 9.0.1-9001 amd64'" "a package of another name is refused" $P --deb "$W/evil.deb" --dry-run --key-file "$W/k1" --out $F
deb "$W/arm.deb" 9.0.1-9001 thermo arm64
expect "not 'thermo 9.0.1-9001 amd64'" "another architecture is refused" $P --deb "$W/arm.deb" --dry-run --key-file "$W/k1" --out $F
deb "$W/b.deb" 9.0.1-9001
expect "no signing key is trusted" "a key the previous release does not trust is refused" $P --deb "$W/b.deb" --dry-run --key-file "$W/k2" --out $F
receipt "$W/b.deb" 0000000000000000000000000000000000000000 true 9.0.1 9001
expect "built from" "a dev receipt is refused without --dry-run" $P --deb "$W/b.deb" --key-file "$W/k1" --out $F
expect 0 "a dev receipt (dirty, other revision) only warns in a dry run" $P --deb "$W/b.deb" --dry-run --key-file "$W/k1" --out $F
release 9.0.2 9002
deb "$W/c.deb" 9.0.2-9002;receipt "$W/c.deb" "$(git rev-parse HEAD)" false 9.0.2 9002;echo x >> "$W/c.deb"
expect "no longer matches its receipt" "a receipt SHA-256 mismatch is refused even in a dry run" $P --deb "$W/c.deb" --dry-run --key-file "$W/k1" --out $F
deb "$W/d.deb" 9.0.2-9002;receipt "$W/d.deb" "$(git rev-parse HEAD)" false 9.0.2 9002
expect "no signing key (" "a throwaway key is refused without --dry-run" $P --deb "$W/d.deb" --key-file "$W/k1" --out $F
expect "--dry-run end-to-end tests only" "--config-keys needs --dry-run" $P --deb "$W/d.deb" --config-keys --key-file "$W/k1" --out $F
deb "$W/e.deb" 9.0.2-9002
expect "no build receipt" "no receipt is refused without --dry-run" $P --deb "$W/e.deb" --key-file "$W/k1" --out $F
expect 0 "--config-keys dry run" $P --deb "$W/d.deb" --dry-run --config-keys --key-file "$W/k1" --out $F
keys=$(python3 -I -c "import base64,json;print(json.loads(base64.b64decode(json.load(open('$F/linux/stable.json'))['manifest']))['keys'])")
[[ $keys == *K4xcCRQdJx7m3HaO8tKTDYRrFQEGio5Tfi6CdUvjTjo=* ]] && ok "--config-keys lists Config keys" || bad "--config-keys keys: $keys"
expect "does not verify" "the staged release is refused with keys that did not sign it" ports/target/debug/thermo update _validate-feed --envelope $F/linux/stable.json --keys Config/UpdatePublicKeys.txt
swift Tools/release-key.swift pubkey --key-file "$W/k1" > "$W/k1.pub" 2>/dev/null
expect "expected 1" "a staged Linux release is checked against the expected build" ports/target/debug/thermo update _validate-feed --envelope $F/linux/stable.json --keys "$W/k1.pub" --expect-build 1
expect 0 "the staged Linux release and its package validate with the signing key" ports/target/debug/thermo update _validate-feed --envelope $F/linux/stable.json --keys "$W/k1.pub" --archive $F/linux/releases/9002/thermo_9.0.2-9002_amd64.deb --expect-build 9002
print "\n$pass passed, $fail failed"
(( fail == 0 ))
