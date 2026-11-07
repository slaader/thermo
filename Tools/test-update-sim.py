#!/usr/bin/env python3
"""Simulated end-to-end tests of the signed self-update (Docs/UPDATES.md, "Testing").

  python3 -I Tools/test-update-sim.py [-k <substring>]

Needs Build/Thermo.app built by Tools/build-app.sh. Uses a throwaway key and a temporary clone
of HEAD (for publish-release.sh), a file:// feed, and marked simulation prefixes under a temp
directory. It never touches /Applications, the installed Thermo, its LaunchAgent/LaunchDaemons,
sudo or the network; the only launchd jobs it creates are simulation coordinators
(cz.sgdovin.Thermo.updater-sim.<run id>), which remove themselves.
"""
import base64, hashlib, json, os, plistlib, shutil, subprocess, sys, tempfile, time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
APP = ROOT / 'Build/Thermo.app'
THERMO = str(APP / 'Contents/MacOS/Thermo')
ONLY = sys.argv[sys.argv.index('-k') + 1] if '-k' in sys.argv else None
WORK = Path(tempfile.mkdtemp(prefix='thermo-update-sim-'))
CRASH_POINTS = ["journal", "stop-agent", "helpers", "swap", "swap-1", "swap-2", "start-agent", "health", "commit-1", "commit-2", "commit-3",
                "undo-stop-agent", "undo-swap", "undo-swap-1", "undo-swap-2", "undo-helpers", "undo-move-failed", "undo-start-agent"]
passed, failed = [], []


def run(args, cwd=None, timeout=600, env=None, input=None):
    return subprocess.run([str(a) for a in args], cwd=cwd, capture_output=True, text=True, timeout=timeout, env=env, input=input)


def sha(p):
    return hashlib.sha256(Path(p).read_bytes()).hexdigest()


def build_of(app):
    try:
        with open(Path(app) / 'Contents/Info.plist', 'rb') as f:
            return int(plistlib.load(f)['CFBundleVersion'])
    except (FileNotFoundError, KeyError, ValueError):
        return None


def check(cond, what):
    if not cond:
        raise AssertionError(what)


def case(name):
    def wrap(f):
        if ONLY and ONLY not in name and not name.startswith('publish: release'):  # the release is the client tests' fixture
            return f
        start = time.time()
        try:
            f()
            passed.append(name)
            print(f'ok    {name} ({time.time() - start:.1f} s)', flush=True)
        except Exception as e:  # noqa: BLE001 - report every failure and continue
            failed.append(name)
            print(f'FAIL  {name}: {e}', flush=True)
        return f
    return wrap


# ---------------------------------------------------------------- fixtures
check(APP.is_dir(), 'Build/Thermo.app missing: run Tools/build-app.sh first')
TOOLCHAIN = '\n'.join(l for l in (ROOT / 'Config/Toolchain.txt').read_text().splitlines() if not l.startswith('#'))
KEY, OTHER = WORK / 'test.key', WORK / 'other.key'
PUB = run(['swift', ROOT / 'Tools/release-key.swift', 'keygen', '--out', KEY]).stdout.strip()
OTHER_PUB = run(['swift', ROOT / 'Tools/release-key.swift', 'keygen', '--out', OTHER]).stdout.strip()
PUBFILE = WORK / 'test.pub'
PUBFILE.write_text(PUB + '\n')
REPO = WORK / 'repo'
run(['git', 'clone', '-q', '--no-hardlinks', ROOT, REPO])
OLD_REV = run(['git', 'rev-parse', 'HEAD'], cwd=REPO).stdout.strip()
(REPO / 'Config/UpdatePublicKeys.txt').write_text('# test key\n' + PUB + '\n')
(REPO / 'Config/Version.txt').write_text('0.7.1\n')
(REPO / 'Config/BuildNumber.txt').write_text('100\n')
cl = (REPO / 'CHANGELOG.md').read_text()
i = cl.index('\n## [') + 1
(REPO / 'CHANGELOG.md').write_text(cl[:i] + '## [0.7.1] - 2026-11-08 (build 100)\n\n### Fixed\n- Simulated release.\n\n' + cl[i:])
run(['git', '-c', 'user.name=t', '-c', 'user.email=t@example.invalid', 'commit', '-qam', 'test release 0.7.1'], cwd=REPO)
NEW_REV = run(['git', 'rev-parse', 'HEAD'], cwd=REPO).stdout.strip()


def forge(dst, version, build, revision, keys, helper_tag=None, receipt=True):
    """A copy of Build/Thermo.app relabelled as another release (re-signed ad hoc, fresh receipt)."""
    dst = Path(dst)
    shutil.rmtree(dst.parent, ignore_errors=True)
    dst.parent.mkdir(parents=True)
    run(['ditto', APP, dst])
    with open(dst / 'Contents/Info.plist', 'rb') as f:
        info = plistlib.load(f)
    info.update(CFBundleShortVersionString=version, CFBundleVersion=str(build), ThermoSourceRevision=revision, ThermoSourceDirty=False, ThermoUpdatePublicKeys=keys)
    with open(dst / 'Contents/Info.plist', 'wb') as f:
        plistlib.dump(info, f)
    if helper_tag:  # different, validly signed helper bytes → the update needs the root step
        for h in ('thermo-trace', 'thermo-agent'):
            run(['codesign', '--force', '--identifier', f'cz.sgdovin.Thermo.{h}.{helper_tag}', '--sign', '-', dst / 'Contents/Helpers' / h])
    r = run(['codesign', '--force', '--preserve-metadata=entitlements,flags,runtime', '--sign', '-', dst])
    check(r.returncode == 0, r.stderr)
    check(run(['codesign', '--verify', '--deep', '--strict', dst]).returncode == 0, 'forged app does not verify')
    if receipt:
        r = run(['python3', '-I', ROOT / 'Tools/build-receipt.py', dst, '--toolchain', TOOLCHAIN])
        Path(str(dst) + '.receipt.json').write_text(r.stdout)
    return dst


OLD = forge(WORK / 'apps/old/Thermo.app', '0.7.0', 99, OLD_REV, [PUB])
NEW = forge(WORK / 'apps/new/Thermo.app', '0.7.1', 100, NEW_REV, [PUB], helper_tag='v100')
FEED = WORK / 'feed'


def publish(app, *extra, out=FEED):
    return run(['zsh', REPO / 'Tools/publish-release.sh', '--dry-run', '--app', app, '--out', out, *(extra or ('--key-file', KEY))], cwd=REPO)


# ---------------------------------------------------------------- publishing
@case('publish: stale --app provenance is rejected')
def _():
    stale = forge(WORK / 'apps/stale/Thermo.app', '0.7.1', 100, OLD_REV, [PUB])
    r = publish(stale)
    check(r.returncode != 0 and 'not HEAD' in r.stderr, r.stderr)
    check(not (FEED / 'stable.json').exists(), 'feed written')


@case('publish: app changed after its receipt is rejected')
def _():
    mod = forge(WORK / 'apps/mod/Thermo.app', '0.7.1', 100, NEW_REV, [PUB])
    with open(mod / 'Contents/Info.plist', 'rb') as f:
        info = plistlib.load(f)
    info['Tampered'] = True
    with open(mod / 'Contents/Info.plist', 'wb') as f:
        plistlib.dump(info, f)
    run(['codesign', '--force', '--preserve-metadata=entitlements,flags,runtime', '--sign', '-', mod])
    r = publish(mod)
    check(r.returncode != 0 and 'no longer matches its build receipt' in r.stderr, r.stderr)


@case('publish: missing embedded update key is rejected')
def _():
    r = publish(forge(WORK / 'apps/nokey/Thermo.app', '0.7.1', 100, NEW_REV, []))
    check(r.returncode != 0 and 'embeds no update public key' in r.stderr, r.stderr)


@case('publish: app not embedding the signing key is rejected')
def _():
    r = publish(NEW, '--key-file', OTHER)
    check(r.returncode != 0 and 'does not embed any signing key' in r.stderr, r.stderr)
    r = publish(forge(WORK / 'apps/otherkey/Thermo.app', '0.7.1', 100, NEW_REV, [OTHER_PUB]), '--key-file', OTHER)
    check(r.returncode != 0 and 'differ from Config/UpdatePublicKeys.txt' in r.stderr, r.stderr)


@case('publish: release writes the Caddy feed layout')
def _():
    r = publish(NEW)
    check(r.returncode == 0, r.stderr + r.stdout)
    rel = FEED / 'releases/100'
    check((rel / 'Thermo-0.7.1-100.zip').is_file() and (rel / 'stable.json').is_file() and (FEED / 'stable.json').is_file(), 'layout')
    check((rel / 'stable.json').read_bytes() == (FEED / 'stable.json').read_bytes(), 'immutable copy differs')
    m = json.loads(base64.b64decode(json.loads((FEED / 'stable.json').read_text())['manifest']))
    check(m['build'] == 100 and m['url'] == 'releases/100/Thermo-0.7.1-100.zip' and m['keys'] == [PUB] and m['source'] == {'revision': NEW_REV, 'dirty': False}, m)
    check(m['helpers']['traceSha256'] == sha(NEW / 'Contents/Helpers/thermo-trace'), 'helper hash')


@case('publish: same build again is rejected (strictly increasing, immutable)')
def _():
    r = publish(NEW)
    check(r.returncode != 0 and 'already publishes build 100' in r.stderr, r.stderr)


# ---------------------------------------------------------------- client simulation
P0 = WORK / 'p0'
P0.mkdir()
(P0 / '.thermo-simulation-root').touch()
run(['ditto', OLD, P0 / 'Thermo.app'])
run(['ditto', forge(WORK / 'apps/older/Thermo.app', '0.6.0', 98, OLD_REV, [PUB]), P0 / '.thermo-backup/Thermo-previous.app'])
NEW_HELPERS = (sha(NEW / 'Contents/Helpers/thermo-trace'), sha(NEW / 'Contents/Helpers/thermo-agent'))
OLD_HELPERS = (sha(OLD / 'Contents/Helpers/thermo-trace'), sha(OLD / 'Contents/Helpers/thermo-agent'))
_n = [0]


def fresh(feed=FEED):
    _n[0] += 1
    p = WORK / f'p{_n[0]}'
    run(['ditto', P0, p])
    return p, ['--simulate', '--prefix', p, '--feed', f'file://{feed}', '--trust-key', PUBFILE]


def thermo(*args, timeout=600):
    return run([THERMO, *args], timeout=timeout)


def helpers(p):
    try:
        return (sha(p / 'root/thermo-trace'), sha(p / 'root/thermo-agent'))
    except FileNotFoundError:
        return None


def state(p):
    try:
        return json.loads((p / '.thermo-updates/state.json').read_text())
    except FileNotFoundError:
        return None


def consistent(p, label):
    b = build_of(p / 'Thermo.app')
    check(b in (99, 100), f'{label}: Thermo.app build {b}')
    want = NEW_HELPERS if b == 100 else OLD_HELPERS
    check(helpers(p) in (None, want) if b == 99 else helpers(p) == want, f'{label}: helpers {helpers(p)} do not match build {b}')
    s = state(p)
    check(s is None or s['phase'] == 'done', f'{label}: journal still pending: {s and s["phase"]} {s and s.get("message")}')
    return b


@case('check: newer build available (exit 10)')
def _():
    p, sim = fresh()
    r = thermo('update', 'check', *sim, '--json')
    check(r.returncode == 10 and json.loads(r.stdout)['status'] == 'available', r.stdout + r.stderr)


@case('apply → rollback → quarantine → explicit roll forward')
def _():
    p, sim = fresh()
    r = thermo('update', 'apply', '--yes', '--no-detach', *sim)
    check(r.returncode == 0, r.stdout + r.stderr)
    check(build_of(p / 'Thermo.app') == 100 and build_of(p / '.thermo-backup/Thermo-previous.app') == 99, 'swap')
    check(helpers(p) == NEW_HELPERS, 'root step did not install the new helpers')
    check(thermo('update', 'check', *sim).returncode == 0, 'not up to date after install')
    r = thermo('update', 'rollback', '--yes', '--no-detach', *sim[:3])
    check(r.returncode == 0 and build_of(p / 'Thermo.app') == 99 and build_of(p / '.thermo-backup/Thermo-previous.app') == 100, r.stdout + r.stderr)
    check(helpers(p) == OLD_HELPERS, 'helpers not restored on rollback')
    r = thermo('update', 'check', *sim, '--json')
    check(r.returncode == 0 and json.loads(r.stdout)['status'] == 'quarantined', 'rolled-back build offered again: ' + r.stdout)
    r = thermo('update', 'rollback', '--yes', *sim[:3])
    check(r.returncode == 3 and 'newer than the installed' in r.stderr, 'retried rollback must not roll forward silently: ' + r.stderr)
    r = thermo('update', 'rollback', '--yes', '--to', '99', *sim[:3])
    check(r.returncode == 0 and 'already installed' in r.stdout, r.stdout + r.stderr)
    r = thermo('update', 'rollback', '--yes', '--no-detach', '--to', '100', *sim[:3])
    check(r.returncode == 0 and build_of(p / 'Thermo.app') == 100 and helpers(p) == NEW_HELPERS, r.stdout + r.stderr)
    consistent(p, 'roll forward')


@case('health failure rolls back app and helpers (exit 13) and quarantines')
def _():
    p, sim = fresh()
    r = thermo('update', 'apply', '--yes', '--no-detach', '--test-fail-health', *sim)
    check(r.returncode == 13, r.stdout + r.stderr)
    check(consistent(p, 'health') == 99 and helpers(p) == OLD_HELPERS, 'not restored')
    check(json.loads(thermo('update', 'check', *sim, '--json').stdout)['status'] == 'quarantined', 'not quarantined')
    check(any(p.glob('.thermo-updates/failed/Thermo-100-*.app')), 'failed copy not kept')


@case('hung health command is killed and rolled back')
def _():
    p, sim = fresh()
    t = time.time()
    r = thermo('update', 'apply', '--yes', '--no-detach', '--test-health-hang', '--timeout', '5', *sim)
    check(r.returncode == 13 and 'did not finish within 5 s' in r.stdout, r.stdout + r.stderr)
    check(time.time() - t < 60, 'took too long')
    check(consistent(p, 'hang') == 99, 'not rolled back')
    check(run(['pgrep', '-f', 'sleep 7777']).returncode != 0, 'hung health subprocess survived')


@case('helper restore failure ⇒ rollback_incomplete (exit 16), retried by status')
def _():
    p, sim = fresh()
    r = thermo('update', 'apply', '--yes', '--no-detach', '--test-fail-health', '--test-root-fail-restore', *sim)
    check(r.returncode == 16 and 'rollback_incomplete' in r.stdout, r.stdout + r.stderr)
    check(build_of(p / 'Thermo.app') == 99 and state(p)['phase'] != 'done', 'app must be restored, journal pending')
    r = thermo('update', 'status', *sim[:3], '--json')
    check(r.returncode == 0 and json.loads(r.stdout)['recovery']['result'] == 'recovered', r.stdout + r.stderr)
    check(consistent(p, 'retry') == 99 and helpers(p) == OLD_HELPERS, 'retry did not finish')


@case('helper install failure aborts before the swap')
def _():
    p, sim = fresh()
    r = thermo('update', 'apply', '--yes', '--no-detach', '--test-root-fail-install', *sim)
    check(r.returncode == 1 and 'aborted' in r.stdout, r.stdout + r.stderr)
    check(consistent(p, 'install-fail') == 99 and helpers(p) == OLD_HELPERS, 'state')


@case('no sudo: exit 11 before any change, manual command names only the root-owned installer')
def _():
    p, sim = fresh()
    r = thermo('update', 'apply', '--yes', '--no-detach', '--test-no-sudo', *sim)
    check(r.returncode == 11, r.stdout + r.stderr)
    check('sudo /Library/PrivilegedHelperTools/cz.sgdovin.Thermo/thermo-update-root install-helpers' in r.stdout, r.stdout)
    check('install-collector.sh' not in r.stdout and 'zsh' not in r.stdout, 'manual command runs a script')
    check(build_of(p / 'Thermo.app') == 99 and state(p) is None, 'mutated')


@case('manual root step (printed command), then apply; a failed health check still restores the old helpers')
def _():
    import shlex
    p, sim = fresh()
    r = thermo('update', 'apply', '--yes', '--no-detach', '--test-no-sudo', *sim)
    line = next(l.strip() for l in r.stdout.splitlines() if l.strip().startswith('sudo /Library/'))
    args = shlex.split(line)[2:]  # drop "sudo <root installer>"; run the simulated one instead
    m = run([APP / 'Contents/Helpers/thermo-update-root', *args, '--sim-root', p / 'root'])
    check(m.returncode == 0 and helpers(p) == NEW_HELPERS, f'manual step: {m.returncode} {m.stdout}{m.stderr}')
    r = thermo('update', 'apply', '--yes', '--no-detach', '--test-fail-health', *sim)
    check(r.returncode == 13, r.stdout + r.stderr)
    check(consistent(p, 'manual') == 99 and helpers(p) == OLD_HELPERS, f'helpers after rollback: {helpers(p)}')


@case('crash after every step, then recovery (status) leaves a consistent install')
def _():
    for point in CRASH_POINTS:
        p, sim = fresh()
        extra = (['--test-fail-health'] if point.startswith('undo') else []) + (['--test-no-atomic-swap'] if point.endswith(('-1', '-2')) and 'swap' in point else [])
        r = thermo('update', 'apply', '--yes', '--no-detach', '--test-inject', f'crash-after:{point}', *extra, *sim)
        check(r.returncode == 70, f'{point}: expected a simulated crash, got {r.returncode}: {r.stdout}{r.stderr}')
        if not point.endswith(('-1', '-2')):  # only the non-atomic fallback may lack the app mid-exchange
            check((p / 'Thermo.app').is_dir(), f'{point}: no app at the destination after the crash')
        r = thermo('update', 'status', *sim[:3], '--json')
        check(r.returncode == 0, f'{point}: status {r.returncode} {r.stdout}{r.stderr}')
        consistent(p, point)
        # recovery is idempotent
        check(thermo('update', 'status', *sim[:3], '--json').returncode == 0 and state(p)['phase'] == 'done', f'{point}: second status')


@case('failed steps (disk full, failed rename, failed journal writes) recover consistently')
def _():
    for inject, extra in [('fail:swap', []), ('fail:helpers', []), ('fail:undo-swap', ['--test-fail-health']), ('fail:journal-write,crash-after:start-agent', []),
                          ('fail:journal-write,crash-after:undo-swap', ['--test-fail-health']), ('fail:commit-1', []), ('fail:undo-move-failed', ['--test-fail-health'])]:
        p, sim = fresh()
        r = thermo('update', 'apply', '--yes', '--no-detach', '--test-inject', inject, *extra, *sim)
        check((p / 'Thermo.app').is_dir(), f'{inject}: no app')
        check(r.returncode in (0, 1, 13, 16, 70), f'{inject}: exit {r.returncode} {r.stdout}{r.stderr}')
        if state(p) and state(p)['phase'] != 'done' or r.returncode == 70:
            thermo('update', 'status', *sim[:3])
        consistent(p, inject)


@case('root installer refuses tampered envelopes, wrong hashes, downgrades, symlinks and unmarked roots')
def _():
    p, sim = fresh()
    check(thermo('update', 'apply', '--yes', '--no-detach', *sim).returncode == 0, 'install')
    root, rel = p / 'root', NEW
    bin_ = str(APP / 'Contents/Helpers/thermo-update-root')
    env = FEED / 'stable.json'
    t, a = NEW_HELPERS
    uid = str(os.getuid())

    def call(*args, sim_root=root):
        return run([bin_, *args, '--sim-root', sim_root])
    base = ['install-helpers', '--envelope', env, '--trace', rel / 'Contents/Helpers/thermo-trace', '--agent', rel / 'Contents/Helpers/thermo-agent', '--uid', uid]
    r = call(*base, '--trace-sha', t, '--agent-sha', a)
    check(r.returncode == 0 and 'unchanged' in r.stdout, f'idempotent install: {r.returncode} {r.stdout}{r.stderr}')
    r = call(*base, '--trace-sha', a, '--agent-sha', t)
    check(r.returncode == 3 and 'differ from the signed manifest' in r.stderr, r.stderr)
    bad = WORK / 'other-envelope.json'
    m = WORK / 'm-root.json'
    m.write_bytes(base64.b64decode(json.loads(env.read_text())['manifest']))
    bad.write_text(run(['swift', ROOT / 'Tools/release-key.swift', 'seal', m, '--key-file', OTHER]).stdout)
    r = call('install-helpers', '--envelope', bad, '--trace', rel / 'Contents/Helpers/thermo-trace', '--agent', rel / 'Contents/Helpers/thermo-agent', '--uid', uid, '--trace-sha', t, '--agent-sha', a)
    check(r.returncode == 3 and 'signature' in r.stderr, r.stderr)
    # wrong bytes behind the right hashes: restore the old pair first so the install is not a no-op
    check(call('restore-helpers', '--trace-sha', OLD_HELPERS[0], '--agent-sha', OLD_HELPERS[1], '--uid', uid).returncode == 0, 'restore old pair')
    r = call('install-helpers', '--envelope', env, '--trace', OLD / 'Contents/Helpers/thermo-trace', '--agent', rel / 'Contents/Helpers/thermo-agent', '--uid', uid, '--trace-sha', t, '--agent-sha', a)
    check(r.returncode == 3 and 'SHA-256 differs' in r.stderr and helpers(p) == OLD_HELPERS, r.stderr)
    link = WORK / 'trace-link'
    link.symlink_to(rel / 'Contents/Helpers/thermo-trace')
    r = call('install-helpers', '--envelope', env, '--trace', link, '--agent', rel / 'Contents/Helpers/thermo-agent', '--uid', uid, '--trace-sha', t, '--agent-sha', a)
    check(r.returncode == 3 and 'cannot open' in r.stderr, 'symlinked candidate: ' + r.stderr)
    (root / 'update/floor').write_text('101\n')
    r = call(*base, '--trace-sha', t, '--agent-sha', a)
    check(r.returncode == 3 and 'older than helper build 101' in r.stderr, 'downgrade: ' + r.stderr)
    r = call('restore-helpers', '--trace-sha', '0' * 64, '--agent-sha', '1' * 64, '--uid', uid)
    check(r.returncode == 5, f'unknown pair: {r.returncode} {r.stderr}')
    unmarked = WORK / 'unmarked-root'
    unmarked.mkdir()
    r = call('preflight', sim_root=unmarked)
    check(r.returncode == 3 and 'not a simulation root' in r.stderr, r.stderr)
    r = run([bin_, 'preflight'])
    check(r.returncode == 3 and 'must run as root' in r.stderr, 'real mode without root: ' + r.stderr)
    r = run([bin_, 'install-helpers', '--bogus', 'x', '--sim-root', root])
    check(r.returncode == 2, 'usage')


def wait_for(path, text, timeout=120):
    end = time.time() + timeout
    while time.time() < end:
        if path.exists() and text in path.read_text(errors='replace'):
            return
        time.sleep(0.2)
    raise AssertionError(f'timeout waiting for {text!r} in {path}')


@case('busy: second update/rollback during a running coordinator exits 5 and does not disturb it')
def _():
    p, sim = fresh()
    first = subprocess.Popen([THERMO, 'update', 'apply', '--yes', '--no-detach', '--test-health-delay', '8', *map(str, sim)], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    wait_for(p / '.thermo-updates/update.log', 'holding the health check')
    t = time.time()
    r2 = thermo('update', 'apply', '--yes', *sim)
    r3 = thermo('update', 'rollback', '--yes', *sim[:3])
    r4 = thermo('update', 'status', *sim[:3], '--json')
    check(r2.returncode == 5 and r3.returncode == 5, f'apply {r2.returncode} rollback {r3.returncode}: {r2.stderr}{r3.stderr}')
    check(json.loads(r4.stdout)['recovery']['result'] == 'in_progress', 'status must not recover a running transaction: ' + r4.stdout)
    check(time.time() - t < 30, 'busy answer was slow')
    out = first.communicate(timeout=300)[0]
    check(first.returncode == 0 and consistent(p, 'busy') == 100, f'first run disturbed: {first.returncode} {out}')


@case('busy (detached launchd coordinator): competitor exits 5, first finishes, job removes itself')
def _():
    p, sim = fresh()
    first = subprocess.Popen([THERMO, 'update', 'apply', '--yes', '--test-health-delay', '8', *map(str, sim)], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    wait_for(p / '.thermo-updates/update.log', 'holding the health check')
    r2 = thermo('update', 'apply', '--yes', '--no-wait', *sim)
    check(r2.returncode == 5, f'competitor: {r2.returncode} {r2.stdout}{r2.stderr}')
    out = first.communicate(timeout=300)[0]
    check(first.returncode == 0 and consistent(p, 'detached') == 100, f'first: {first.returncode} {out}')
    time.sleep(2)
    jobs = [l for l in run(['launchctl', 'list']).stdout.splitlines() if 'cz.sgdovin.Thermo.updater-sim.' in l]
    check(not jobs, f'coordinator jobs left: {jobs}')


@case('detached coordinator crash: launchd restarts it and it recovers')
def _():
    p, sim = fresh()
    r = thermo('update', 'apply', '--yes', '--test-inject', 'crash-after:swap', *sim, timeout=300)
    check(r.returncode == 0 and 'recovered' in r.stdout, r.stdout + r.stderr)
    consistent(p, 'launchd restart')
    time.sleep(2)
    check(not [l for l in run(['launchctl', 'list']).stdout.splitlines() if 'cz.sgdovin.Thermo.updater-sim.' in l], 'job left behind')


@case('CLI: typos, arity and misplaced options are usage errors (exit 2) before any network access')
def _():
    p, sim = fresh()
    net = ['--feed', 'https://unreachable.invalid/thermo']
    for args in (['update', 'chekc'], ['update', 'apply', 'now'], ['update', 'check', 'extra'], ['update', '--channel', 'beta'], ['update', 'check', '--yes'],
                 ['update', 'rollback', '--test-fail-health'], ['update', 'apply', '--prefix', str(p)], ['update', 'apply', '--trust-key', PUB],
                 ['update', 'status', 'now'], ['update', 'check', '--timeout'], ['version', 'extra'], ['hosts', 'remove'], ['update', '_run', '--mode', 'install', '--bogus']):
        r = thermo(*args, *(net if args[0] == 'update' and '--feed' not in args else []))
        check(r.returncode == 2, f'{args}: exit {r.returncode} {r.stderr}')
    check(build_of(p / 'Thermo.app') == 99 and not (p / '.thermo-updates').exists(), 'mutated')


@case('simulation refuses production locations, symlinks and unmarked prefixes')
def _():
    link = WORK / 'apps-link'
    link.symlink_to('/Applications')
    unmarked = WORK / 'unmarked'
    unmarked.mkdir()
    applink = WORK / 'applink'
    applink.mkdir()
    (applink / '.thermo-simulation-root').touch()
    (applink / 'Thermo.app').symlink_to('/Applications/Thermo.app')
    for prefix in ('/Applications', str(link), '/System/Volumes/Data/Applications', str(Path.home() / 'Library'), str(Path.home()), '/', str(unmarked), str(applink), str(WORK / 'missing')):
        r = thermo('update', 'apply', '--yes', '--no-detach', '--simulate', '--prefix', prefix, '--feed', f'file://{FEED}', '--trust-key', PUBFILE)
        check(r.returncode == 2, f'{prefix}: exit {r.returncode} {r.stderr}')


def tampered_feed(name, mutate):
    f = WORK / name
    shutil.copytree(FEED, f)
    mutate(f)
    return f


@case('envelope tampering and oversize responses are rejected (exit 12)')
def _():
    def resized(f):
        env = json.loads((f / 'stable.json').read_text())
        m = json.loads(base64.b64decode(env['manifest']))
        m['size'] += 1
        env['manifest'] = base64.b64encode(json.dumps(m).encode()).decode()
        (f / 'stable.json').write_text(json.dumps(env))

    def resigned(f):
        m = base64.b64decode(json.loads((f / 'stable.json').read_text())['manifest'])
        (f / 'm.json').write_bytes(m)
        (f / 'stable.json').write_text(run(['swift', ROOT / 'Tools/release-key.swift', 'seal', f / 'm.json', '--key-file', OTHER]).stdout)

    def oversize(f):
        (f / 'stable.json').write_text(' ' * (200 * 1024))
    for name, mutate, text in (('feed-resized', resized, 'signature'), ('feed-otherkey', resigned, 'signature'), ('feed-big', oversize, 'exceeds')):
        p, sim = fresh(tampered_feed(name, mutate))
        r = thermo('update', 'check', *sim)
        check(r.returncode == 12 and text in r.stderr, f'{name}: {r.returncode} {r.stderr}')


@case('archive larger than the signed size is cut off and not installed')
def _():
    def grow(f):
        with open(f / 'releases/100/Thermo-0.7.1-100.zip', 'ab') as z:
            z.write(b'\0' * 4096)
    p, sim = fresh(tampered_feed('feed-grown', grow))
    r = thermo('update', 'apply', '--yes', '--no-detach', *sim)
    check(r.returncode == 12 and 'exceeds' in r.stdout, r.stdout + r.stderr)
    check(build_of(p / 'Thermo.app') == 99 and not list(p.glob('.thermo-updates/staged/*/*.zip')), 'partial download left or app changed')


print(f'\n{len(passed)} passed, {len(failed)} failed' + (f': {", ".join(failed)}' if failed else '') + f'  (work dir {WORK})')
if not failed:
    shutil.rmtree(WORK, ignore_errors=True)
sys.exit(1 if failed else 0)
