#!/bin/zsh
# Tests of Tools/publish-windows-release.sh (Docs/UPDATES.md, "Windows: publishing"): run on the build
# Mac. Works in a throwaway clone of HEAD plus the working tree (tags removed), with a throwaway key
# and a fake MSI (an OLE header and padding); never touches Build/Feed or the Keychain.
#   Tools/test-publish-windows-release.sh
set -u
ROOT=${0:A:h:h}
W=$(mktemp -d "${TMPDIR:-/tmp}/thermo-pubwin-test.XXXXXX");trap 'rm -rf -- "$W"' EXIT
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
 python3 -I -c "import sys;p='CHANGELOG.md';c=open(p).read();i=c.index('\n## [')+1;open(p,'w').write(c[:i]+'## [$1] - 2026-11-11 (build $2)\n\n- test\n\n'+c[i:])"
 commit "release $1"; }
swift Tools/release-key.swift keygen --out "$W/k1" >/dev/null 2>&1
swift Tools/release-key.swift keygen --out "$W/k2" >/dev/null 2>&1
msi(){ { printf '\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1';head -c 4096 /dev/urandom; } > "$1"; }
receipt(){ printf '{"revision":"%s","dirty":%s,"version":"%s","build":%s,"sha256":"%s"}' "$2" "$3" "$4" "$5" "$(shasum -a 256 "$1"|cut -d' ' -f1)" > "$1.receipt.json"; }
P=Tools/publish-windows-release.sh F=$W/feed
commit tool
release 9.0.0 9000
msi "$W/a.msi"
expect 0 "dry run publishes the Windows feed layout" $P --msi "$W/a.msi" --dry-run --key-file "$W/k1" --out $F
[[ -f $F/windows/stable.json && -f $F/windows/releases/9000/Thermo-9.0.0-9000-windows-x64.msi ]] && ok "layout" || bad "layout"
expect "already publishes build" "same build again is refused" $P --msi "$W/a.msi" --dry-run --key-file "$W/k1" --out $F
release 9.0.1 9001
head -c 4096 /dev/urandom > "$W/not.msi"
expect "not a Windows Installer package" "a non-MSI is refused" $P --msi "$W/not.msi" --dry-run --key-file "$W/k1" --out $F
expect "no signing key is trusted" "a key the previous release does not trust is refused" $P --msi "$W/a.msi" --dry-run --key-file "$W/k2" --out $F
msi "$W/b.msi";receipt "$W/b.msi" 0000000000000000000000000000000000000000 true 9.0.1 9001
expect "built from" "a dev receipt is refused without --dry-run" $P --msi "$W/b.msi" --key-file "$W/k1" --out $F
expect 0 "a dev receipt (dirty, other revision) only warns in a dry run" $P --msi "$W/b.msi" --dry-run --key-file "$W/k1" --out $F
release 9.0.2 9002
msi "$W/c.msi";receipt "$W/c.msi" "$(git rev-parse HEAD)" false 9.0.2 9002;echo x >> "$W/c.msi"
expect "no longer matches its receipt" "a receipt SHA-256 mismatch is refused even in a dry run" $P --msi "$W/c.msi" --dry-run --key-file "$W/k1" --out $F
msi "$W/d.msi";receipt "$W/d.msi" "$(git rev-parse HEAD)" false 9.0.2 9002
expect "no signing key (" "a throwaway key is refused without --dry-run" $P --msi "$W/d.msi" --key-file "$W/k1" --out $F
expect "--dry-run end-to-end tests only" "--config-keys needs --dry-run" $P --msi "$W/d.msi" --config-keys --key-file "$W/k1" --out $F
expect "no build receipt" "no receipt is refused without --dry-run" $P --msi "$W/a.msi" --key-file "$W/k1" --out $F
expect 0 "--config-keys dry run" $P --msi "$W/d.msi" --dry-run --config-keys --key-file "$W/k1" --out $F
keys=$(python3 -I -c "import base64,json;print(json.loads(base64.b64decode(json.load(open('$F/windows/stable.json'))['manifest']))['keys'])")
[[ $keys == *K4xcCRQdJx7m3HaO8tKTDYRrFQEGio5Tfi6CdUvjTjo=* ]] && ok "--config-keys lists Config keys" || bad "--config-keys keys: $keys"
expect "does not verify" "the staged release is refused with keys that did not sign it" ports/target/debug/thermo update _validate-feed --envelope $F/windows/stable.json --keys Config/UpdatePublicKeys.txt
print "\n$pass passed, $fail failed"
(( fail == 0 ))
