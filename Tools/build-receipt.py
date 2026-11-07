#!/usr/bin/env python3
"""Build receipt for a Thermo.app (Docs/UPDATES.md, "Building a release").

  Tools/build-receipt.py <Thermo.app> --toolchain <text>        → receipt JSON on stdout
  Tools/build-receipt.py --check <Thermo.app> <receipt.json>    → exit 0 if the app still matches

The receipt binds the source revision (git SHA + dirty flag, also sealed into Info.plist), the
version/build, the app's code directory hash (CDHash, which covers Info.plist, the executable and,
through the sealed resources, every nested binary), the SHA-256 of the root helpers and of the
update installer, the embedded update keys and the toolchain. publish-release.sh requires a receipt
that matches HEAD and the app being published.
"""
import hashlib, json, plistlib, subprocess, sys, datetime

def sha(p):
    h = hashlib.sha256()
    with open(p, 'rb') as f:
        for b in iter(lambda: f.read(1 << 20), b''):
            h.update(b)
    return h.hexdigest()

def cdhash(app):
    out = subprocess.run(['/usr/bin/codesign', '-d', '--verbose=4', app], capture_output=True, text=True).stderr
    for line in out.splitlines():
        if line.startswith('CDHash='):
            return line.split('=', 1)[1].strip()
    raise SystemExit('build-receipt: no CDHash for ' + app)

def describe(app):
    with open(app + '/Contents/Info.plist', 'rb') as f:
        info = plistlib.load(f)
    h = app + '/Contents/Helpers/'
    return {
        'schema': 1,
        'revision': info.get('ThermoSourceRevision', ''),
        'dirty': bool(info.get('ThermoSourceDirty', True)),
        'version': info.get('CFBundleShortVersionString', ''),
        'build': int(info.get('CFBundleVersion', '0')),
        'cdhash': cdhash(app),
        'helpers': {'traceSha256': sha(h + 'thermo-trace'), 'agentSha256': sha(h + 'thermo-agent'),
                    'updateRootSha256': sha(h + 'thermo-update-root')},
        'keys': list(info.get('ThermoUpdatePublicKeys', [])),
    }

if len(sys.argv) == 4 and sys.argv[1] == '--check':
    with open(sys.argv[3]) as f:
        receipt = json.load(f)
    now = describe(sys.argv[2])
    bad = [k for k in now if receipt.get(k) != now[k]]
    if bad:
        print('build-receipt: app differs from its receipt in: ' + ', '.join(bad), file=sys.stderr)
        sys.exit(1)
    sys.exit(0)
if len(sys.argv) == 4 and sys.argv[2] == '--toolchain':
    r = describe(sys.argv[1])
    r['toolchain'] = sys.argv[3]
    r['builtAt'] = datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')
    print(json.dumps(r, indent=2, sort_keys=True))
    sys.exit(0)
print(__doc__, file=sys.stderr)
sys.exit(2)
